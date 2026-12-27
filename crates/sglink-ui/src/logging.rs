// SPDX-License-Identifier: AGPL-3.0-or-later
//! 桌面客户端文件日志（WP18a）：把运行日志写到**安装目录的 `logs/`** 下，方便用户
//! 安装后实机验证时把日志目录整体发给开发。
//!
//! - 目录选择（每个候选都要「建目录 + 打开当天日志文件」都成功才采用，失败继续下一个）：
//!   1. 环境变量 `SGLINK_LOG_DIR`（调试/测试注入；正常安装不设置）
//!   2. **可执行文件所在目录/logs**（Windows `%LOCALAPPDATA%\SgLink\logs`、
//!      Linux/zip 解压目录；macOS `SgLink.app/Contents/MacOS/logs` 就是 exe 同级）
//!   3. 仅 macOS `SgLink.app/Contents/Resources/logs`（`Contents/MacOS` 不可写时）
//!   4. 平台兜底：macOS `~/Library/Logs/SgLink`、Windows `%LOCALAPPDATA%\SgLink\logs`、
//!      Linux `$XDG_STATE_HOME/sglink/logs` → `~/.local/state/sglink/logs`
//!   5. 最后 `<临时目录>/SgLink/logs`
//! - 文件名：`sglink-ui-YYYYMMDD.log`（**本地日期**，追加写；不轮转、不覆盖）。
//! - 每行同时写 stderr（保留原有控制台/`eprintln!` 习惯）与文件；写文件失败只丢这一行，
//!   不 panic、不影响业务。
//! - **绝不打印连接码 / 密码 / token**：需要展示时用 [`redact_code`]；设备 ID 可用
//!   [`redact_device_id`] 脱敏成前 3 位 + `***`。
//! - 安装 `std::panic::set_hook`：panic 的 message + location 先写入日志，再调用默认 hook
//!   （保留原有崩溃输出）。
//!
//! 用法：`main()` 第一行调用 [`init`]（幂等，多次调用不会重复打开文件），之后用
//! `sglink_ui::log_info!/log_warn!/log_error!` 或 [`log`] 记录。

use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, Once, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Local, LocalResult, NaiveDate, TimeZone as _, Utc};

/// 覆盖日志目录的环境变量（调试/测试用；正常安装不设置）。
pub const ENV_LOG_DIR: &str = "SGLINK_LOG_DIR";
/// 日志子目录名（安装目录 / 平台日志目录下都叫 `logs`）。
pub const LOG_DIR_NAME: &str = "logs";
/// 日志文件名前缀（完整名：`sglink-ui-YYYYMMDD.log`）。
pub const LOG_FILE_PREFIX: &str = "sglink-ui-";
/// 日志文件名后缀。
pub const LOG_FILE_SUFFIX: &str = ".log";

/// 日志级别（写入文件时是固定的 5 字符标签，便于 grep / 对齐）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
}

impl Level {
    /// 写进日志行的级别标签。
    pub fn label(self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
        }
    }
}

/// 已打开的日志文件（进程内唯一）。
#[derive(Debug)]
struct Logger {
    path: PathBuf,
    file: Mutex<File>,
}

/// 进程内唯一的 logger：`None` = 没有可用目录（只写 stderr）。
static LOGGER: OnceLock<Option<Logger>> = OnceLock::new();
/// panic hook 只安装一次。
static PANIC_HOOK: Once = Once::new();
/// panic hook 内部写日志的重入保护（日志本身 panic 时不再递归）。
static PANIC_LOGGING: AtomicBool = AtomicBool::new(false);

/// 初始化文件日志（幂等）：第一个可写候选目录 → `sglink-ui-YYYYMMDD.log`（追加）。
///
/// 幂等：同一进程内重复调用不会重复打开文件；即使首次失败也不再重试（进程生命周期内
/// 只尝试一次，避免每次写日志都探测目录）。失败时只写 stderr，不影响启动。
pub fn init() {
    let _ = try_init(candidate_dirs(&EnvPaths::current()));
}

/// 当前是否已成功启用文件日志（供 UI / 启动日志判断）。
pub fn is_file_logging() -> bool {
    log_path().is_some()
}

/// 当天日志文件路径；文件日志不可用时返回 `None`（此时只有 stderr）。
pub fn log_path() -> Option<PathBuf> {
    LOGGER
        .get()
        .and_then(Option::as_ref)
        .map(|logger| logger.path.clone())
}

/// 日志目录（会尝试创建）；不可用时返回 `None`。
pub fn log_dir() -> Option<PathBuf> {
    candidate_dirs(&EnvPaths::current())
        .into_iter()
        .find(|dir| ensure_dir(dir))
}

/// 供 UI 显示：`logs` 目录；不可用时给出明确文案（不伪装成可用）。
pub fn log_dir_label() -> String {
    log_dir().map_or_else(
        || "未启用（仅 stderr）".to_string(),
        |dir| dir.display().to_string(),
    )
}

/// 供启动日志显示：当天日志文件；不可用时给出明确文案。
pub fn log_target_label() -> String {
    log_path().map_or_else(
        || "未启用（仅 stderr）".to_string(),
        |path| path.display().to_string(),
    )
}

/// 写一条日志：`<本地时间> <级别> <内容>`，同时写 stderr 与当天日志文件。
///
/// 不 panic：stderr / 文件写失败（磁盘满、只读、锁中毒）都只丢掉这一行。
pub fn log(level: Level, message: impl AsRef<str>) {
    let message = message.as_ref();
    // 单行化：避免多行内容破坏「一行一条」的结构（换行替换成空格）。
    let message = if message.contains(['\n', '\r']) {
        message.replace(['\n', '\r'], " ")
    } else {
        message.to_string()
    };
    let line = format!("{} {:<5} {}\n", timestamp(), level.label(), message);

    // stderr：保持原来 eprintln! 的可见性（GUI 进程没有控制台时写入会静默失败）。
    let _ = std::io::stderr().write_all(line.as_bytes());

    if let Some(logger) = LOGGER.get().and_then(Option::as_ref)
        && let Ok(mut file) = logger.file.lock()
    {
        let _ = file.write_all(line.as_bytes());
        // 每行 flush：用户「把日志目录打包发过来」时，最后几行不会留在缓冲里。
        let _ = file.flush();
    }
}

/// 脱敏连接码 / 密码 / token：非空一律返回 `***`（空串返回空串，便于文案拼接）。
///
/// 日志里**不允许**出现真实连接码；需要提到它时用本函数。
pub fn redact_code(value: &str) -> String {
    if value.is_empty() {
        String::new()
    } else {
        "***".to_string()
    }
}

/// 脱敏设备 ID：保留前 3 个字符 + `***`（便于用户对照设备，又不泄露完整 ID）。
///
/// 少于 3 个字符时整串隐藏。
pub fn redact_device_id(value: &str) -> String {
    let prefix: String = value.chars().take(3).collect();
    if prefix.chars().count() < 3 {
        "***".to_string()
    } else {
        format!("{prefix}***")
    }
}

/// 真正初始化：返回这次调用是否完成了初始化（已初始化过 → `false`）。
///
/// `dirs` 是候选目录（测试可注入），顺序即优先级。
fn try_init(dirs: Vec<PathBuf>) -> bool {
    let mut initialized_here = false;
    LOGGER.get_or_init(|| {
        initialized_here = true;
        let file_name = default_log_file_name();
        open_log_file(&dirs, &file_name).map(|(path, file)| Logger {
            path,
            file: Mutex::new(file),
        })
    });
    install_panic_hook();
    initialized_here
}

/// 逐个候选目录尝试：建目录 → 打开当天日志文件；第一个成功的返回。
fn open_log_file(dirs: &[PathBuf], file_name: &str) -> Option<(PathBuf, File)> {
    for dir in dirs {
        if !ensure_dir(dir) {
            continue;
        }
        let path = dir.join(file_name);
        let opened = OpenOptions::new().create(true).append(true).open(&path);
        if let Ok(file) = opened {
            return Some((path, file));
        }
    }
    None
}

/// 目录可用 = 能创建且确实是目录（路径上是个普通文件时 `create_dir_all` 会失败）。
fn ensure_dir(dir: &Path) -> bool {
    std::fs::create_dir_all(dir).is_ok() && dir.is_dir()
}

/// 环境/平台输入（抽出来便于单测，不直接读 env）。
#[derive(Debug, Default)]
struct EnvPaths {
    log_dir: Option<PathBuf>,
    exe: Option<PathBuf>,
    home: Option<PathBuf>,
    // 只有对应平台会读：Windows 用 LOCALAPPDATA，Linux 用 XDG_STATE_HOME。
    // 字段在所有平台保留，测试才能用同一份 EnvPaths 构造各平台候选。
    #[allow(dead_code)]
    local_app_data: Option<PathBuf>,
    #[allow(dead_code)]
    xdg_state_home: Option<PathBuf>,
    temp: Option<PathBuf>,
}

impl EnvPaths {
    /// 真实进程环境（`HOME` 在 Windows 上可能缺失时回退 `USERPROFILE`）。
    fn current() -> Self {
        Self {
            log_dir: std::env::var_os(ENV_LOG_DIR).map(PathBuf::from),
            exe: std::env::current_exe().ok(),
            home: std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(PathBuf::from),
            local_app_data: std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
            xdg_state_home: std::env::var_os("XDG_STATE_HOME").map(PathBuf::from),
            temp: Some(std::env::temp_dir()),
        }
    }
}

/// 按优先级生成候选目录（保持顺序、去重）。
fn candidate_dirs(env: &EnvPaths) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    if let Some(dir) = &env.log_dir {
        out.push(dir.clone());
    }
    if let Some(exe) = &env.exe {
        out.extend(exe_candidates(exe));
    }
    out.extend(platform_fallback_candidates(env));
    if let Some(temp) = &env.temp {
        out.push(temp.join("SgLink").join(LOG_DIR_NAME));
    }
    out.dedup();
    out
}

/// exe 附近的日志目录：exe 同级 `logs/`，macOS app bundle 再加 `Contents/Resources/logs`。
fn exe_candidates(exe: &Path) -> Vec<PathBuf> {
    let Some(exe_dir) = exe.parent() else {
        return Vec::new();
    };
    let mut out = vec![exe_dir.join(LOG_DIR_NAME)];
    // macOS：`SgLink.app/Contents/MacOS/sglink-ui` → `.../Contents/Resources/logs`。
    // （`Contents/MacOS/logs` 已由上一行覆盖；签名/只读安装时写不进去，才落到 Resources。）
    if exe_dir.file_name().is_some_and(|name| name == "MacOS")
        && let Some(contents) = exe_dir.parent()
        && contents.file_name().is_some_and(|name| name == "Contents")
    {
        out.push(contents.join("Resources").join(LOG_DIR_NAME));
    }
    out
}

/// 平台兜底目录（安装目录不可写时）：
/// - macOS：`~/Library/Logs/SgLink`
/// - Windows：`%LOCALAPPDATA%\SgLink\logs`
/// - Linux/其它 Unix：`$XDG_STATE_HOME/sglink/logs` → `~/.local/state/sglink/logs`
fn platform_fallback_candidates(env: &EnvPaths) -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        env.home
            .iter()
            .map(|home| home.join("Library").join("Logs").join("SgLink"))
            .collect()
    }
    #[cfg(windows)]
    {
        let mut out = Vec::new();
        if let Some(local) = &env.local_app_data {
            out.push(local.join("SgLink").join(LOG_DIR_NAME));
        }
        if let Some(home) = &env.home {
            out.push(
                home.join("AppData")
                    .join("Local")
                    .join("SgLink")
                    .join(LOG_DIR_NAME),
            );
        }
        out
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let mut out = Vec::new();
        if let Some(state) = &env.xdg_state_home {
            out.push(state.join("sglink").join(LOG_DIR_NAME));
        }
        if let Some(home) = &env.home {
            out.push(
                home.join(".local")
                    .join("state")
                    .join("sglink")
                    .join(LOG_DIR_NAME),
            );
        }
        out
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = env;
        Vec::new()
    }
}

/// 当天日志文件名：`sglink-ui-YYYYMMDD.log`（本地日期）。
fn default_log_file_name() -> String {
    today_local_date().map_or_else(
        || format!("{LOG_FILE_PREFIX}undated{LOG_FILE_SUFFIX}"),
        log_file_name,
    )
}

/// 由日期生成日志文件名（`2026-12-27` → `sglink-ui-20261227.log`）。
fn log_file_name(date: NaiveDate) -> String {
    format!(
        "{LOG_FILE_PREFIX}{}{LOG_FILE_SUFFIX}",
        date.format("%Y%m%d")
    )
}

/// 本地日期；时区取不到时回退 UTC 日期（不 panic）。
fn today_local_date() -> Option<NaiveDate> {
    local_now()
        .map(|now| now.date_naive())
        .or_else(|| utc_now().map(|now| now.date_naive()))
}

/// 当前本地时间（非 panic 路径：`timestamp_opt` 而非 `Local::now()`）。
fn local_now() -> Option<DateTime<Local>> {
    let (secs, nanos) = now_parts()?;
    match Local.timestamp_opt(secs, nanos) {
        LocalResult::Single(now) | LocalResult::Ambiguous(now, _) => Some(now),
        LocalResult::None => None,
    }
}

/// 当前 UTC 时间（时区数据异常时的回退）。
fn utc_now() -> Option<DateTime<Utc>> {
    let (secs, nanos) = now_parts()?;
    match Utc.timestamp_opt(secs, nanos) {
        LocalResult::Single(now) => Some(now),
        _ => None,
    }
}

/// 自 Unix 纪元起的秒/纳秒（系统时间早于纪元时返回 `None`）。
fn now_parts() -> Option<(i64, u32)> {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    Some((
        i64::try_from(elapsed.as_secs()).ok()?,
        elapsed.subsec_nanos(),
    ))
}

/// 日志行时间戳（本地时间，毫秒精度）；本地时间取不到时用 UTC（带 `Z`）。
fn timestamp() -> String {
    if let Some(now) = local_now() {
        now.format("%Y-%m-%d %H:%M:%S%.3f").to_string()
    } else if let Some(now) = utc_now() {
        format!("{}Z", now.format("%Y-%m-%dT%H:%M:%S%.3f"))
    } else {
        "0000-00-00 00:00:00.000".to_string()
    }
}

/// 安装 panic hook：message + location 写日志 → 再调用默认 hook（保留崩溃输出）。
fn install_panic_hook() {
    PANIC_HOOK.call_once(|| {
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            // 重入保护：日志本身在 panic（几乎不可能）时不再递归写日志。
            if !PANIC_LOGGING.swap(true, Ordering::SeqCst) {
                let location = info
                    .location()
                    .map(|location| {
                        format!(
                            "{}:{}:{}",
                            location.file(),
                            location.line(),
                            location.column()
                        )
                    })
                    .unwrap_or_else(|| "位置未知".to_string());
                log(
                    Level::Error,
                    format!("[panic] {} @ {location}", panic_message(info)),
                );
                PANIC_LOGGING.store(false, Ordering::SeqCst);
            }
            default_hook(info);
        }));
    });
}

/// panic payload 转字符串（`panic!("…")` 与 `panic!("{}", …)` 两种 payload）。
fn panic_message(info: &std::panic::PanicHookInfo<'_>) -> String {
    let payload = info.payload();
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "非字符串 panic payload".to_string()
    }
}

/// 写一条 INFO 日志（同时写 stderr 与文件）。
#[macro_export]
macro_rules! log_info {
    ($($arg:tt)*) => {
        $crate::logging::log($crate::logging::Level::Info, format!($($arg)*))
    };
}

/// 写一条 WARN 日志（同时写 stderr 与文件）。
#[macro_export]
macro_rules! log_warn {
    ($($arg:tt)*) => {
        $crate::logging::log($crate::logging::Level::Warn, format!($($arg)*))
    };
}

/// 写一条 ERROR 日志（同时写 stderr 与文件）。
#[macro_export]
macro_rules! log_error {
    ($($arg:tt)*) => {
        $crate::logging::log($crate::logging::Level::Error, format!($($arg)*))
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "sglink-ui-logging-{}-{tag}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn candidates_put_the_env_override_first_and_the_exe_logs_dir_next() {
        // 用**平台正确的绝对路径**：Windows 上 `/tmp`、`/opt` 只是 rooted path，
        // `is_absolute()` 为 false（CI windows-latest 因此失败过），必须用 `C:\...`。
        #[cfg(windows)]
        let (env_log_dir, exe, exe_logs) = (
            PathBuf::from(r"C:\sglink-override-logs"),
            PathBuf::from(r"C:\opt\SgLink\sglink-ui"),
            PathBuf::from(r"C:\opt\SgLink\logs"),
        );
        #[cfg(not(windows))]
        let (env_log_dir, exe, exe_logs) = (
            PathBuf::from("/tmp/sglink-override-logs"),
            PathBuf::from("/opt/SgLink/sglink-ui"),
            PathBuf::from("/opt/SgLink/logs"),
        );
        let env = EnvPaths {
            log_dir: Some(env_log_dir.clone()),
            exe: Some(exe),
            ..EnvPaths::default()
        };
        let dirs = candidate_dirs(&env);
        // 没有 HOME / LOCALAPPDATA / 临时目录时，候选就是「env → exe 同级 logs」。
        assert_eq!(dirs, vec![env_log_dir, exe_logs]);
        assert!(dirs.iter().all(|dir| dir.is_absolute()));
    }

    #[test]
    fn candidates_end_with_the_temp_directory_when_nothing_else_is_usable() {
        let env = EnvPaths {
            temp: Some(PathBuf::from("/tmp")),
            ..EnvPaths::default()
        };
        let dirs = candidate_dirs(&env);
        assert_eq!(dirs, vec![PathBuf::from("/tmp/SgLink/logs")]);
    }

    #[test]
    fn macos_app_bundle_uses_contents_macos_then_contents_resources() {
        let dirs = exe_candidates(Path::new(
            "/Applications/SgLink.app/Contents/MacOS/sglink-ui",
        ));
        assert_eq!(
            dirs,
            vec![
                PathBuf::from("/Applications/SgLink.app/Contents/MacOS/logs"),
                PathBuf::from("/Applications/SgLink.app/Contents/Resources/logs"),
            ]
        );
        // 非 bundle：只有 exe 同级 logs。
        assert_eq!(
            exe_candidates(Path::new("/opt/SgLink/sglink-ui")),
            vec![PathBuf::from("/opt/SgLink/logs")]
        );
    }

    #[test]
    fn platform_fallback_is_documented_order() {
        let env = EnvPaths {
            home: Some(PathBuf::from("/home/user")),
            local_app_data: Some(PathBuf::from("/home/user/AppData/Local")),
            xdg_state_home: Some(PathBuf::from("/home/user/.local/state-root")),
            ..EnvPaths::default()
        };
        let dirs = platform_fallback_candidates(&env);
        if cfg!(target_os = "macos") {
            assert_eq!(dirs, vec![PathBuf::from("/home/user/Library/Logs/SgLink")]);
        } else if cfg!(windows) {
            assert_eq!(
                dirs[0],
                PathBuf::from("/home/user/AppData/Local/SgLink/logs")
            );
        } else {
            assert_eq!(
                dirs,
                vec![
                    PathBuf::from("/home/user/.local/state-root/sglink/logs"),
                    PathBuf::from("/home/user/.local/state/sglink/logs"),
                ]
            );
        }
    }

    #[test]
    fn open_log_file_skips_candidates_that_cannot_be_created() {
        let dir = temp_dir("fallback");
        // 用一个普通文件占住第一个候选路径 → create_dir_all 失败 → 必须继续下一个。
        let blocked = dir.join("blocked");
        std::fs::write(&blocked, b"not a directory").expect("write blocker");
        let chosen = dir.join("logs");
        let opened = open_log_file(&[blocked.clone(), chosen.clone()], "sglink-ui-test.log");
        let (path, _file) = opened.expect("second candidate must win");
        assert_eq!(path, chosen.join("sglink-ui-test.log"));
        assert!(path.is_file());
        assert!(chosen.is_dir(), "候选目录应被创建");
        assert!(!blocked.is_dir(), "占位文件不是目录");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn log_file_name_is_the_local_date_with_yyyy_mm_dd() {
        let date = NaiveDate::from_ymd_opt(2026, 12, 27).expect("valid date");
        assert_eq!(log_file_name(date), "sglink-ui-20261227.log");
        let today = default_log_file_name();
        assert!(today.starts_with("sglink-ui-"), "{today}");
        assert!(today.ends_with(".log"), "{today}");
        // `sglink-ui-` + 8 位数字 + `.log`
        assert_eq!(
            today.len(),
            LOG_FILE_PREFIX.len() + 8 + LOG_FILE_SUFFIX.len(),
            "{today}"
        );
        assert!(
            today[LOG_FILE_PREFIX.len()..LOG_FILE_PREFIX.len() + 8]
                .bytes()
                .all(|byte| byte.is_ascii_digit()),
            "{today}"
        );
    }

    #[test]
    fn redact_code_hides_the_secret() {
        assert_eq!(redact_code(""), "");
        let secret = "Ab12Cd";
        let redacted = redact_code(secret);
        assert_eq!(redacted, "***");
        assert!(!redacted.contains(secret));
        // 连接码即便出现在拼好的文案里也只留占位符。
        let line = format!("连接码：{}", redact_code(secret));
        assert!(!line.contains(secret), "{line}");
    }

    #[test]
    fn redact_device_id_keeps_only_the_first_three_characters() {
        assert_eq!(redact_device_id("BD93603B6"), "BD9***");
        assert_eq!(redact_device_id("bd93603b6"), "bd9***");
        assert_eq!(redact_device_id("AB"), "***");
        assert_eq!(redact_device_id(""), "***");
        assert!(!redact_device_id("BD93603B6").contains("603B6"));
        // 多字节字符按字符（不是字节）截断，不会切坏 UTF-8。
        assert_eq!(redact_device_id("设备ABC"), "设备A***");
    }

    #[test]
    fn init_is_idempotent_and_appends_single_line_records() {
        let dir = temp_dir("init");
        let blocked = dir.join("blocked");
        std::fs::write(&blocked, b"x").expect("write blocker");
        let logs = dir.join("logs");

        // 第一次：跳过错路径，落到 logs/ 并打开当天文件。
        assert!(try_init(vec![blocked, logs.clone()]));
        let path = log_path().expect("file logging enabled");
        assert_eq!(path.parent(), Some(logs.as_path()));
        assert_eq!(
            path.file_name().and_then(|name| name.to_str()),
            Some(default_log_file_name().as_str())
        );
        assert!(is_file_logging());

        // 第二次：幂等（不重复打开、不改路径、不 panic）。
        assert!(!try_init(vec![dir.join("other")]));
        assert_eq!(log_path(), Some(path.clone()));

        log(Level::Info, "unit-test-line-1");
        log(Level::Warn, "unit-test-line-2");
        // 多行内容被单行化（不破坏「一行一条记录」）。
        log(Level::Error, "多行\n内容\r应被单行化");

        let text = std::fs::read_to_string(&path).expect("read log file");
        // 追加写：内容里三行都在，且带级别标签。
        assert!(text.contains("unit-test-line-1"), "{text}");
        assert!(text.contains("unit-test-line-2"), "{text}");
        assert!(text.contains(" INFO "), "{text}");
        assert!(text.contains(" WARN "), "{text}");
        assert!(text.contains(" ERROR "), "{text}");
        assert!(text.contains("多行 内容 应被单行化"), "{text}");
        assert!(!text.contains("多行\n内容"), "{text}");
        // 每行都是「时间戳 + 级别 + 内容」，且以换行结尾。
        assert!(text.ends_with('\n'), "{text}");

        // panic hook：message + 位置写进日志（catch_unwind 让测试进程继续）。
        let panicked = std::panic::catch_unwind(|| panic!("panic-hook-unit-test"));
        assert!(panicked.is_err(), "catch_unwind 应捕获到 panic");
        let text = std::fs::read_to_string(&path).expect("read log file after panic");
        assert!(text.contains("[panic] panic-hook-unit-test"), "{text}");
        assert!(text.contains("logging.rs"), "应记录 panic 位置：{text}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn redact_helpers_are_stable_for_log_lines() {
        // 连接码即使被拼进日志模板，也只剩占位符（回归保护）。
        let template = format!(
            "连接码 {} / 设备 {}",
            redact_code("ABC234"),
            redact_device_id("246813579")
        );
        assert_eq!(template, "连接码 *** / 设备 246***");
        assert!(!template.contains("ABC234"));
        assert!(!template.contains("813579"));
    }
}
