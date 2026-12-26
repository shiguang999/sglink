// SPDX-License-Identifier: AGPL-3.0-or-later
//! Android **被控端（Host）** 的 JNI 探针与授权请求发起器（仅 `target_os = "android"` 编译）。
//!
//! 背景：本 App 是 `NativeActivity`（Gradle `hasCode=false`，Slint 的 Java 辅助类在内存 DEX 里），
//! `android-activity` 0.6 没有 `onActivityResult` 桥。这里验证两条最小路径：
//!
//! 1. **类加载**：把 `apps/android/host/src/.../HostProbe.java` 编译出的 DEX（经 `include_bytes!`
//!    内嵌）用 `InMemoryDexClassLoader` 挂到 application ClassLoader 之下加载，再用
//!    `Class.forName(name, true, loader)`。这样 `android.media.projection.*` 等系统类由
//!    系统 ClassLoader 解析（NativeActivity 线程的 `FindClass` 只搜调用栈上的加载器）。
//! 2. **授权请求**：`MediaProjectionManager.createScreenCaptureIntent()` 拿到 Intent，经 Parcel
//!    序列化成 `byte[]` 回传；Rust 侧用 `Intent.CREATOR.createFromParcel` 读回 →
//!    `Activity.startActivityForResult(intent, REQUEST_CODE_SCREEN_CAPTURE)`。
//!    返回的结果要在 `onActivityResult` 里处理 —— **`android-activity` 0.6 没有这个回调**
//!    （`MainEvent` 只有生命周期/输入/窗口事件），所以只到「弹出系统授权对话框」为止。
//!
//! 所有 JNI 局部引用都包在 `attach_current_thread` 的局部帧里（每次 JNI 会话推一个 32 槽的局部帧，
//! 会话结束自动回收；单次调用创建的局部引用在 32 个以内）。

// slint 重新导出了 android-activity 的 AndroidApp（crate 本身没有直接依赖 android-activity）。
use jni::Env;
use jni::JValue;
use jni::jni_sig;
use jni::jni_str;
use jni::objects::{JByteArray, JClass, JClassLoader, JObject, JString};
use jni::refs::Global;
use jni::vm::JavaVM;
use slint::android::AndroidApp;

/// 探测用 Java 辅助类（`scripts/android-host-probe.sh` 编译，见 `apps/android/host/`）。
const PROBE_DEX: &[u8] = include_bytes!("../../host/build/android-host-probe.dex");
/// DEX 内的类名（Java 点分）。
const PROBE_CLASS: &str = "com.sglink.hostprobe.HostProbe";

/// 授权请求的 `requestCode`（与 onActivityResult 约定一致；当前无回调处理方）。
pub const REQUEST_CODE_SCREEN_CAPTURE: i32 = 0x5147;

fn log_info(msg: &str) {
    log_line(4, msg); // ANDROID_LOG_INFO
}

/// 通过 `liblog` 的 `__android_log_print` 输出。
fn log_line(prio: i32, msg: &str) {
    #[link(name = "log")]
    unsafe extern "C" {
        fn __android_log_print(prio: i32, tag: *const i8, fmt: *const i8, ...) -> i32;
    }
    let tag = b"SgLinkHostProbe\0";
    let fmt = b"%s\0";
    let text = format!("{msg}\0");
    // SAFETY: 所有指针都指向以 NUL 结尾的字节串，格式串只有一个 %s。
    unsafe {
        __android_log_print(
            prio,
            tag.as_ptr().cast::<i8>(),
            fmt.as_ptr().cast::<i8>(),
            text.as_ptr().cast::<i8>(),
        );
    }
}

/// 当前进程的 JVM 句柄（android-activity 0.6 的 `vm_as_ptr`），把当前线程挂到 JVM，
/// 并在一个局部帧里执行 `f`（每次会话创建的局部引用都随帧回收）。
fn with_env<T>(
    app: &AndroidApp,
    f: impl FnOnce(&mut Env) -> Result<T, String>,
) -> Result<T, String> {
    // SAFETY: app 在本次调用期间存活；vm_as_ptr 返回进程级 JavaVM 指针（全局共享）。
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) };
    let mut error: Option<String> = None;
    let out = vm.attach_current_thread(|env| {
        f(env).map_err(|e| {
            error = Some(e);
            jni::errors::Error::UninitializedJavaVM // 占位：具体错误文本在 `error` 里，下面优先使用。
        })
    });
    match out {
        Ok(v) => Ok(v),
        Err(e) => Err(error.unwrap_or_else(|| format!("attach_current_thread: {e}"))),
    }
}

/// 把内嵌的 DEX 加载成 ClassLoader：`activity.getClassLoader()` 作 parent 的
/// `InMemoryDexClassLoader(ByteBuffer, ClassLoader)`（与 Slint 的 `get_helper_class_loader` 同法）。
fn load_probe_loader(
    env: &mut Env,
    app: &AndroidApp,
) -> Result<Global<JClassLoader<'static>>, String> {
    // SAFETY: activity_as_ptr 是不 owned 的 JNI 全局引用，只在 app 存活期间有效。
    let raw = app.activity_as_ptr() as jni::sys::jobject;
    let activity = unsafe { env.as_cast_raw::<Global<JObject>>(&raw) }
        .map_err(|e| format!("activity_as_ptr: {e}"))?;

    let parent_res = env
        .call_method(
            activity.as_ref(),
            jni_str!("getClassLoader"),
            jni_sig!("()Ljava/lang/ClassLoader;"),
            &[],
        )
        .map_err(|e| format!("activity.getClassLoader: {e}"))?;
    let parent: JObject = parent_res
        .l()
        .map_err(|e| format!("activity.getClassLoader 返回非对象: {e}"))?;

    let loader_cls = env
        .find_class(jni_str!("dalvik/system/InMemoryDexClassLoader"))
        .map_err(|e| format!("find InMemoryDexClassLoader: {e}"))?;
    // SAFETY: PROBE_DEX 是 'static 且不会被修改；ByteBuffer 只在本次构造中使用。
    let dex_buf =
        unsafe { env.new_direct_byte_buffer(PROBE_DEX.as_ptr().cast_mut(), PROBE_DEX.len()) }
            .map_err(|e| format!("newDirectByteBuffer: {e}"))?;
    let loader = env
        .new_object(
            &loader_cls,
            jni_sig!("(Ljava/nio/ByteBuffer;Ljava/lang/ClassLoader;)V"),
            &[JValue::from(&dex_buf), JValue::from(&parent)],
        )
        .map_err(|e| format!("new InMemoryDexClassLoader: {e}"))?;
    env.new_cast_global_ref::<JClassLoader>(&loader)
        .map_err(|e| format!("new_global_ref(loader): {e}"))
}

/// 在给定 ClassLoader 下加载探针类（`Class.forName(name, true, loader)`）。
fn find_probe_class<'local>(
    env: &mut Env<'local>,
    loader: &Global<JClassLoader<'static>>,
) -> Result<JClass<'local>, String> {
    let class_cls = env
        .find_class(jni_str!("java/lang/Class"))
        .map_err(|e| format!("find java.lang.Class: {e}"))?;
    let name = env
        .new_string(PROBE_CLASS)
        .map_err(|e| format!("new_string class name: {e}"))?;
    let loader_obj: &JObject = loader.as_ref();
    let val = env
        .call_static_method(
            &class_cls,
            jni_str!("forName"),
            jni_sig!("(Ljava/lang/String;ZLjava/lang/ClassLoader;)Ljava/lang/Class;"),
            &[
                JValue::from(&name),
                JValue::Bool(true),
                JValue::from(loader_obj),
            ],
        )
        .map_err(|e| format!("Class.forName({PROBE_CLASS}): {e}"))?;
    env.new_cast_local_ref::<JClass>(&val.l().map_err(|e| format!("Class.forName 非对象: {e}"))?)
        .map_err(|e| format!("cast JClass: {e}"))
}

/// 探针步骤 1：`HostProbe` 在 application ClassLoader 下加载成功，且 `probe()` 返回系统类名。
pub fn run_class_loader_probe(app: &AndroidApp) -> Result<(), String> {
    log_info("probe start: load HostProbe DEX via InMemoryDexClassLoader");
    with_env(app, |env| {
        let loader = load_probe_loader(env, app)?;
        let cls = find_probe_class(env, &loader)?;
        let found = env
            .call_static_method(
                &cls,
                jni_str!("probe"),
                jni_sig!("()Ljava/lang/String;"),
                &[],
            )
            .map_err(|e| format!("HostProbe.probe: {e}"))?
            .l()
            .map_err(|e| format!("HostProbe.probe 非对象: {e}"))?;
        let js = env
            .new_cast_local_ref::<JString>(&found)
            .map_err(|e| format!("cast String: {e}"))?;
        let found = js
            .try_to_string(env)
            .map_err(|e| format!("probe string: {e}"))?;
        log_info(&format!("probe= {found}"));
        if found != "android.media.projection.MediaProjectionManager" {
            return Err(format!(
                "unexpected MediaProjectionManager class name: {found}"
            ));
        }
        Ok(())
    })
}

/// 探针步骤 2：`HostProbe.captureIntent(context)` → Parcel 序列化 Intent → Rust 读回 →
/// `Activity.startActivityForResult`。成功只表示系统授权对话框已弹出；结果回调暂缺。
pub fn request_screen_capture(app: &AndroidApp) -> Result<(), String> {
    with_env(app, |env| {
        let loader = load_probe_loader(env, app)?;
        let cls = find_probe_class(env, &loader)?;

        // --- 1) HostProbe.captureIntent(Context) → byte[] ---
        let raw = app.activity_as_ptr() as jni::sys::jobject;
        let context = unsafe { env.as_cast_raw::<Global<JObject>>(&raw) }
            .map_err(|e| format!("activity_as_ptr: {e}"))?;
        let bytes_val = env
            .call_static_method(
                &cls,
                jni_str!("captureIntent"),
                jni_sig!("(Landroid/content/Context;)[B"),
                &[JValue::from(context.as_ref())],
            )
            .map_err(|e| format!("captureIntent(): {e}"))?;
        if bytes_val.is_null() {
            return Err("createScreenCaptureIntent() 返回 null（系统不支持或服务不可用）".into());
        }
        let byte_arr = env
            .new_cast_local_ref::<JByteArray>(
                &bytes_val
                    .l()
                    .map_err(|e| format!("captureIntent 非对象: {e}"))?,
            )
            .map_err(|e| format!("cast byte[]: {e}"))?;
        let bytes = env
            .convert_byte_array(&byte_arr)
            .map_err(|e| format!("convert_byte_array: {e}"))?;
        log_info(&format!(
            "createScreenCaptureIntent -> Intent marshalled {} bytes",
            bytes.len()
        ));

        // --- 2) Intent.CREATOR.createFromParcel(Parcel) 读回 ---
        let intent_cls = env
            .find_class(jni_str!("android/content/Intent"))
            .map_err(|e| format!("find android.content.Intent: {e}"))?;
        let parcel_cls = env
            .find_class(jni_str!("android/os/Parcel"))
            .map_err(|e| format!("find android.os.Parcel: {e}"))?;
        let parcel = env
            .call_static_method(
                &parcel_cls,
                jni_str!("obtain"),
                jni_sig!("()Landroid/os/Parcel;"),
                &[],
            )
            .map_err(|e| format!("Parcel.obtain(): {e}"))?
            .l()
            .map_err(|e| format!("Parcel.obtain 非对象: {e}"))?;
        env.call_method(
            &parcel,
            jni_str!("unmarshall"),
            jni_sig!("([BII)V"),
            &[
                JValue::from(&byte_arr),
                JValue::from(0i32),
                JValue::from(bytes.len() as i32),
            ],
        )
        .map_err(|e| format!("Parcel.unmarshall: {e}"))?;
        env.call_method(
            &parcel,
            jni_str!("setDataPosition"),
            jni_sig!("(I)V"),
            &[JValue::from(0i32)],
        )
        .map_err(|e| format!("Parcel.setDataPosition: {e}"))?;

        let creator_val = env
            .get_static_field(
                &intent_cls,
                jni_str!("CREATOR"),
                jni_sig!("Landroid/os/Parcelable$Creator;"),
            )
            .map_err(|e| format!("get Intent.CREATOR: {e}"))?;
        let creator = creator_val
            .l()
            .map_err(|e| format!("Intent.CREATOR 非对象: {e}"))?;
        let creator_cls = env
            .get_object_class(&creator)
            .map_err(|e| format!("creator class: {e}"))?;
        let intent = env
            .call_method(
                &creator,
                jni_str!("createFromParcel"),
                jni_sig!("(Landroid/os/Parcel;)Ljava/lang/Object;"),
                &[JValue::from(&parcel)],
            )
            .map_err(|e| format!("createFromParcel: {e}"))?
            .l()
            .map_err(|e| format!("createFromParcel 非对象: {e}"))?;
        let action_val = env
            .call_method(
                &intent,
                jni_str!("getAction"),
                jni_sig!("()Ljava/lang/String;"),
                &[],
            )
            .map_err(|e| format!("Intent.getAction: {e}"))?;
        let action = if action_val.is_null() {
            String::from("(null)")
        } else {
            let a = action_val.l().map_err(|e| format!("getAction: {e}"))?;
            let js = env
                .new_cast_local_ref::<JString>(&a)
                .map_err(|e| format!("action cast: {e}"))?;
            js.try_to_string(env).unwrap_or_default()
        };
        log_info(&format!(
            "Intent unmarshalled: action={action} (creator={})",
            env.call_method(
                &creator_cls,
                jni_str!("getName"),
                jni_sig!("()Ljava/lang/String;"),
                &[]
            )
            .ok()
            .and_then(|v| v.l().ok())
            .and_then(|o| env.new_cast_local_ref::<JString>(&o).ok())
            .and_then(|s| s.try_to_string(env).ok())
            .unwrap_or_default()
        ));

        // --- 3) activity.startActivityForResult(intent, REQUEST_CODE_SCREEN_CAPTURE) ---
        env.call_method(
            context.as_ref(),
            jni_str!("startActivityForResult"),
            jni_sig!("(Landroid/content/Intent;I)V"),
            &[
                JValue::from(&intent),
                JValue::from(REQUEST_CODE_SCREEN_CAPTURE),
            ],
        )
        .map_err(|e| format!("startActivityForResult: {e}"))?;
        log_info(&format!(
            "startActivityForResult(MediaProjection consent intent, requestCode={REQUEST_CODE_SCREEN_CAPTURE}) dispatched"
        ));
        Ok(())
    })
}

/// 探针步骤 3（只读）：当前应用的无障碍服务是否被启用（预期为空：没有 AccessibilityService 声明）。
pub fn enabled_accessibility_services(app: &AndroidApp) -> Result<String, String> {
    with_env(app, |env| {
        let loader = load_probe_loader(env, app)?;
        let cls = find_probe_class(env, &loader)?;
        let raw = app.activity_as_ptr() as jni::sys::jobject;
        let activity = unsafe { env.as_cast_raw::<Global<JObject>>(&raw) }
            .map_err(|e| format!("activity_as_ptr: {e}"))?;
        let val = env
            .call_static_method(
                &cls,
                jni_str!("requestedSetup"),
                jni_sig!("(Landroid/app/Activity;)Ljava/lang/String;"),
                &[JValue::from(activity.as_ref())],
            )
            .map_err(|e| format!("requestedSetup: {e}"))?
            .l()
            .map_err(|e| format!("requestedSetup 非对象: {e}"))?;
        let js = env
            .new_cast_local_ref::<JString>(&val)
            .map_err(|e| format!("cast String: {e}"))?;
        js.try_to_string(env)
            .map_err(|e| format!("String.try_to_string: {e}"))
    })
}
