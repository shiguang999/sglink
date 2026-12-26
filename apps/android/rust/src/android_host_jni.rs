// SPDX-License-Identifier: AGPL-3.0-or-later
// Android 被控端（Host）的 JNI 探针与授权发起器（由 `android_host.rs` 的 `jni` 子模块 `include!` 内联，仅 `target_os = "android"`）。
//
// 内容（WP10d → WP10e → WP10g）：HostProbe DEX 加载 / 授权 Intent Parcel 往返 / HostAgent 拉起与结果读取。
// 纯函数摘要（`json_field` / `summarize_capture_state`）在父模块 `android_host.rs`，这里 `use super::…`。
use super::{json_field, summarize_capture_state};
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

/// 被控端 HostAgent 的类名（`apps/android/host/src/.../AgentActivity.java`，由 Gradle 编进
/// APK 的 classes.dex；Manifest 里是 `com.sglink.hostprobe.AgentActivity`）。
const AGENT_CLASS: &str = "com.sglink.hostprobe.AgentActivity";
/// 单次抓取的最大帧数（与 `AgentActivity.MAX_FRAMES` 一致，超出在 Rust 侧截断）。
pub const HOST_MAX_FRAMES: i32 = 120;
/// 相邻帧的默认最小间隔（毫秒；与 `AgentActivity` 的 interval_ms 默认值一致）。
pub const HOST_DEFAULT_INTERVAL_MS: i32 = 80;

/// WP10e（task-53）：拉起透明 `AgentActivity`（设备上已安装的 app ClassLoader 里的类）。
///
/// `AgentActivity` 自己 `startActivityForResult(createScreenCaptureIntent(), …)`，在它自己的
/// `onActivityResult` 里 `getMediaProjection(resultCode, data)` → `registerCallback` →
/// `VirtualDisplay` + `ImageReader` 抓一帧 → `filesDir/host_frame.png` + `filesDir/host_capture.json`。
/// 返回只表示 `startActivity` 已被系统接受（调用方随后读状态文件看结果）。
pub fn start_host_capture(app: &AndroidApp) -> Result<(), String> {
    launch_agent(
        app,
        &[
            ("frames", 1),
            ("interval_ms", HOST_DEFAULT_INTERVAL_MS),
            ("save_all", 0),
        ],
        "",
        "frames=1",
    )
}

/// WP10g（task-58）：拉起 HostAgent 抓 `frames` 帧（1..=HOST_MAX_FRAMES）。
///
/// 额外 Intent extras（`putExtra`）：`frames` / `interval_ms`（相邻帧最小间隔，0 = 尽快）/ `save_all`
/// （1 = 每帧都存 `files/host_frames/frame_XX.png`，默认只存首帧 `host_frame.png`）。
/// 返回只表示 `startActivity` 已派发；随后读 `host_capture.json` 看帧数/fps/耗时。
pub fn start_host_sequence(
    app: &AndroidApp,
    frames: i32,
    interval_ms: i32,
    save_all: bool,
) -> Result<(), String> {
    let frames = frames.clamp(1, HOST_MAX_FRAMES);
    let interval_ms = interval_ms.clamp(0, 5000);
    let save_all = i32::from(save_all);
    launch_agent(
        app,
        &[
            ("frames", frames),
            ("interval_ms", interval_ms),
            ("save_all", save_all),
        ],
        "",
        &format!("frames={frames} interval_ms={interval_ms} save_all={save_all}"),
    )
}

/// WP10g（task-58）MediaCodec 探针：`VirtualDisplay` 直接输出到 `MediaCodec.createInputSurface()`（H.264）
/// → drain 输出统计 → `files/host_capture.json`（`mode=avc`）。`duration_ms` 到点收尾。
///
/// WP10h（task-59）：`save_stream=true` 时把每包编码输出（AVCC 长度前缀 → Annex-B 起始码）
/// 追加写入 `files/host_encoded.h264`，状态文件增 `encoded_path`/`encoded_bytes`/`nal_count`/
/// `has_sps_pps`，供 `adb exec-out run-as … cat` 取回宿主用 OpenH264 解码验证。
pub fn start_host_encoder_probe(
    app: &AndroidApp,
    duration_ms: i32,
    save_stream: bool,
) -> Result<(), String> {
    let duration_ms = duration_ms.clamp(100, 60_000);
    let save_stream = i32::from(save_stream);
    launch_agent(
        app,
        &[
            ("duration_ms", duration_ms),
            ("bitrate", 4_000_000),
            ("fps", 30),
            ("save_stream", save_stream),
        ],
        "avc",
        &format!(
            "encoder=avc duration_ms={duration_ms} bitrate=4000000 fps=30 save_stream={save_stream}"
        ),
    )
}

/// 通用入口：`ComponentName(pkg, AgentActivity)` → `Intent.makeMainActivity` → `putExtra` × N → `startActivity`。
fn launch_agent(
    app: &AndroidApp,
    extras: &[(&str, i32)],
    encoder: &str,
    summary: &str,
) -> Result<(), String> {
    log_info(&format!(
        "start_host_capture: launch com.sglink.hostprobe.AgentActivity ({summary})"
    ));
    with_env(app, |env| {
        let raw = app.activity_as_ptr() as jni::sys::jobject;
        // SAFETY: activity_as_ptr 在 app 存活期间有效（与 load_probe_loader 相同）。
        let context = unsafe { env.as_cast_raw::<Global<JObject>>(&raw) }
            .map_err(|e| format!("activity_as_ptr: {e}"))?;

        let intent_cls = env
            .find_class(jni_str!("android/content/Intent"))
            .map_err(|e| format!("find android.content.Intent: {e}"))?;
        let agent_name = env
            .new_string(AGENT_CLASS)
            .map_err(|e| format!("new_string(AgentActivity): {e}"))?;
        // 注意：jni 0.22 的 `new_object(&JClass, …)` 会把 `&JClass` 当作「类名字符串」去 FindClass
        // （Desc<JClass> for T: AsRef<JNIStr>），结果报 `<init> not found`。所以 Intent 不用构造器，
        // 改调静态工厂 `Intent.makeMainActivity(ComponentName(pkg, class))`（不查 Activity 是否已注册）。
        let component_cls = env
            .find_class(jni_str!("android/content/ComponentName"))
            .map_err(|e| format!("find android.content.ComponentName: {e}"))?;
        // ComponentName 的包名 = 本应用包名（`context.getPackageName()`，模拟器上是 com.sglink.android）。
        let pkg_obj = env
            .call_method(
                context.as_ref(),
                jni_str!("getPackageName"),
                jni_sig!("()Ljava/lang/String;"),
                &[],
            )
            .map_err(|e| format!("getPackageName: {e}"))?
            .l()
            .map_err(|e| format!("getPackageName 非对象: {e}"))?;
        let pkg_name = env
            .new_cast_local_ref::<JString>(&pkg_obj)
            .map_err(|e| format!("cast package name: {e}"))?;
        let component = env
            .new_object(
                &component_cls,
                jni_sig!("(Ljava/lang/String;Ljava/lang/String;)V"),
                &[JValue::from(&pkg_name), JValue::from(&agent_name)],
            )
            .map_err(|e| format!("new ComponentName(pkg, AgentActivity): {e}"))?;
        let intent = env
            .call_static_method(
                &intent_cls,
                jni_str!("makeMainActivity"),
                jni_sig!("(Landroid/content/ComponentName;)Landroid/content/Intent;"),
                &[JValue::from(&component)],
            )
            .map_err(|e| format!("Intent.makeMainActivity: {e}"))?
            .l()
            .map_err(|e| format!("Intent.makeMainActivity 非对象: {e}"))?;
        // WP10g：Intent.putExtra(String, int) 携带 duration_ms / bitrate / fps；encoder 非空时再放字符串。
        for (key, value) in extras {
            let jkey = env
                .new_string(key)
                .map_err(|e| format!("new_string({key}): {e}"))?;
            env.call_method(
                &intent,
                jni_str!("putExtra"),
                jni_sig!("(Ljava/lang/String;I)Landroid/content/Intent;"),
                &[JValue::from(&jkey), JValue::from(*value)],
            )
            .map_err(|e| format!("Intent.putExtra({key}, {value}): {e}"))?;
        }
        if !encoder.is_empty() {
            let jkey = env
                .new_string("encoder")
                .map_err(|e| format!("new_string(encoder): {e}"))?;
            let jval = env
                .new_string(encoder)
                .map_err(|e| format!("new_string({encoder}): {e}"))?;
            env.call_method(
                &intent,
                jni_str!("putExtra"),
                jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;"),
                &[JValue::from(&jkey), JValue::from(&jval)],
            )
            .map_err(|e| format!("Intent.putExtra(encoder, {encoder}): {e}"))?;
        }
        let call = env.call_method(
            context.as_ref(),
            jni_str!("startActivity"),
            jni_sig!("(Landroid/content/Intent;)V"),
            &[JValue::from(&intent)],
        );
        if let Err(e) = &call {
            // JNI 调用带异常时返回默认值（void → ()），必须显式检查异常。
            log_info(&format!("startActivity(AgentActivity) Err: {e}"));
            env.exception_describe();
            env.exception_clear();
            return Err(format!("startActivity(AgentActivity): {e}"));
        }
        if env.exception_check() {
            log_info("startActivity(AgentActivity) threw a Java exception");
            env.exception_describe();
            env.exception_clear();
            return Err(
                "startActivity(AgentActivity): Java exception (see SgLinkHostProbe log above)"
                    .into(),
            );
        }
        log_info("startActivity(AgentActivity) dispatched");
        Ok(())
    })
}

/// HostAgent 的状态文件（`AgentActivity` 每次抓帧覆盖写入）。
const CAPTURE_STATE_FILE: &str = "host_capture.json";
/// HostAgent 抓到的 PNG（`filesDir/host_frame.png`）。
const CAPTURE_FRAME_FILE: &str = "host_frame.png";

/// 读 `filesDir` 下某个文本文件的字节（不存在/为空/读失败 → Err）。
fn read_files_dir(env: &mut Env, context: &JObject, name: &str) -> Result<Vec<u8>, String> {
    let files_dir = env
        .call_method(
            context,
            jni_str!("getFilesDir"),
            jni_sig!("()Ljava/io/File;"),
            &[],
        )
        .map_err(|e| format!("getFilesDir: {e}"))?
        .l()
        .map_err(|e| format!("getFilesDir 非对象: {e}"))?;
    let jname = env
        .new_string(name)
        .map_err(|e| format!("new_string({name}): {e}"))?;
    let file_cls = env
        .find_class(jni_str!("java/io/File"))
        .map_err(|e| format!("find java.io.File: {e}"))?;
    let file = env
        .new_object(
            &file_cls,
            jni_sig!("(Ljava/io/File;Ljava/lang/String;)V"),
            &[JValue::from(&files_dir), JValue::from(&jname)],
        )
        .map_err(|e| format!("new File(filesDir, {name}): {e}"))?;
    let len = env
        .call_method(&file, jni_str!("length"), jni_sig!("()J"), &[])
        .map_err(|e| format!("File.length: {e}"))?
        .j()
        .map_err(|e| format!("File.length 非 long: {e}"))?;
    if len <= 0 {
        return Err(format!("{name}: 文件不存在或为空（length={len}）"));
    }
    let file_input_cls = env
        .find_class(jni_str!("java/io/FileInputStream"))
        .map_err(|e| format!("find java.io.FileInputStream: {e}"))?;
    let stream = env
        .new_object(
            &file_input_cls,
            jni_sig!("(Ljava/io/File;)V"),
            &[JValue::from(&file)],
        )
        .map_err(|e| format!("new FileInputStream({name}): {e}"))?;
    let mut out = Vec::new();
    let cap = (len as usize).min(64 * 1024);
    let mut read_err: Option<String> = None;
    loop {
        let arr = match env.new_byte_array(cap) {
            Ok(a) => a,
            Err(e) => {
                read_err = Some(format!("new_byte_array: {e}"));
                break;
            }
        };
        match env.call_method(
            &stream,
            jni_str!("read"),
            jni_sig!("([B)I"),
            &[JValue::from(&arr)],
        ) {
            Ok(v) => match v.i() {
                Ok(n) if n > 0 => match env.convert_byte_array(&arr) {
                    Ok(bytes) => {
                        out.extend_from_slice(&bytes[..(n as usize).min(bytes.len())]);
                        if out.len() >= len as usize {
                            break;
                        }
                    }
                    Err(e) => {
                        read_err = Some(format!("convert_byte_array: {e}"));
                        break;
                    }
                },
                Ok(_) => break,
                Err(e) => {
                    read_err = Some(format!("read 非 int: {e}"));
                    break;
                }
            },
            Err(e) => {
                read_err = Some(format!("FileInputStream.read: {e}"));
                break;
            }
        }
    }
    let _ = env.call_method(&stream, jni_str!("close"), jni_sig!("()V"), &[]);
    if let Some(e) = read_err {
        return Err(e);
    }
    if out.is_empty() {
        return Err(format!("{name}: 读取 0 字节"));
    }
    Ok(out)
}

/// WP10e：读取 HostAgent 抓帧结果（只读 `filesDir/host_capture.json` + `host_frame.png` 大小校验）。
pub fn read_host_capture(app: &AndroidApp) -> Result<String, String> {
    let summary = with_env(app, |env| {
        let raw = app.activity_as_ptr() as jni::sys::jobject;
        // SAFETY: activity_as_ptr 在 app 存活期间有效（与其他函数相同）。
        let context = unsafe { env.as_cast_raw::<Global<JObject>>(&raw) }
            .map_err(|e| format!("activity_as_ptr: {e}"))?;
        let json_bytes = read_files_dir(env, context.as_ref(), CAPTURE_STATE_FILE)?;
        let json = String::from_utf8_lossy(&json_bytes).into_owned();
        let frame_len = read_files_dir(env, context.as_ref(), CAPTURE_FRAME_FILE).map(|b| b.len());
        let expected: Option<usize> = json_field(&json, "png_bytes").and_then(|v| v.parse().ok());
        let frame_present = frame_len.map(|l| Some(l) == expected).unwrap_or(false);
        Ok(summarize_capture_state(&json, frame_present))
    })?;
    log_info(&format!("read_host_capture: {summary}"));
    Ok(summary)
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
