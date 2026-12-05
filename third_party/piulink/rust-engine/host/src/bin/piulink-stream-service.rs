#[cfg(not(windows))]
fn main() {
    eprintln!("piulink-stream-service is only used by the Windows Host backend.");
    std::process::exit(1);
}

#[cfg(windows)]
use std::{
    ffi::{OsStr, OsString},
    io,
    mem::size_of,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};
#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::*,
    Security::{
        Authorization::*, DuplicateTokenEx, SecurityImpersonation, SetTokenInformation,
        TokenPrimary, TokenUIAccess, SECURITY_ATTRIBUTES, TOKEN_ALL_ACCESS,
    },
    System::{Environment::*, JobObjects::*, RemoteDesktop::*, Services::*, Threading::*},
};

#[cfg(windows)]
#[path = "../owned_vdd_broker.rs"]
mod owned_vdd_broker;
#[cfg(windows)]
use owned_vdd_broker::{OwnedDisplayBroker, OwnedDisplayPipe};
#[cfg(windows)]
#[path = "../service_sunshine_conflict.rs"]
mod sunshine_conflict;

#[cfg(windows)]
static STOP: AtomicBool = AtomicBool::new(false);
#[cfg(windows)]
static ALLOW_SINGLE_ACTIVE_WTS: AtomicBool = AtomicBool::new(false);

#[cfg(windows)]
fn select_session(
    console: u32,
    allow_single_active_wts: bool,
    fallback: impl FnOnce() -> Option<u32>,
) -> Option<u32> {
    match console {
        0 => None,
        u32::MAX if allow_single_active_wts => fallback(),
        u32::MAX => None,
        attached => Some(attached),
    }
}

#[cfg(windows)]
fn unique_active_session(sessions: &[WTS_SESSION_INFOW]) -> Option<u32> {
    let mut active = sessions.iter().filter(|session| {
        session.State == WTSActive && session.SessionId != 0 && session.SessionId != u32::MAX
    });
    let candidate = active.next()?;
    active.next().is_none().then_some(candidate.SessionId)
}

#[cfg(windows)]
fn enumerate_active_session() -> Option<u32> {
    let mut sessions = null_mut();
    let mut count = 0;
    let enumerated = unsafe {
        WTSEnumerateSessionsW(WTS_CURRENT_SERVER_HANDLE, 0, 1, &mut sessions, &mut count)
    };
    if enumerated == 0 || sessions.is_null() {
        return None;
    }
    // WTS owns the array until WTSFreeMemory. Selection only copies a session ID.
    let selected =
        unique_active_session(unsafe { std::slice::from_raw_parts(sessions, count as usize) });
    unsafe { WTSFreeMemory(sessions.cast()) };
    selected
}

#[cfg(windows)]
fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}
#[cfg(windows)]
fn checked(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
#[cfg(windows)]
struct Environment(*mut std::ffi::c_void);
#[cfg(windows)]
impl Drop for Environment {
    fn drop(&mut self) {
        unsafe {
            DestroyEnvironmentBlock(self.0);
        }
    }
}

#[cfg(windows)]
fn launch_in_session(
    token: &OwnedHandle,
    executable: &Path,
    arguments: &str,
    flags: u32,
) -> io::Result<(OwnedHandle, OwnedHandle)> {
    let app = wide(executable.as_os_str());
    let cwd = wide(executable.parent().unwrap().as_os_str());
    let mut command = OsString::from("\"");
    command.push(executable.as_os_str());
    command.push("\" ");
    command.push(arguments);
    let mut args = wide(&command);
    let mut desktop = wide(OsStr::new("winsta0\\default"));
    unsafe {
        let mut env = null_mut();
        checked(CreateEnvironmentBlock(&mut env, token.as_raw_handle(), 0))?;
        let environment = Environment(env);
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            lpDesktop: desktop.as_mut_ptr(),
            ..Default::default()
        };
        let mut info = PROCESS_INFORMATION::default();
        checked(CreateProcessAsUserW(
            token.as_raw_handle(),
            app.as_ptr(),
            args.as_mut_ptr(),
            null(),
            null(),
            0,
            flags | CREATE_UNICODE_ENVIRONMENT,
            environment.0,
            cwd.as_ptr(),
            &startup,
            &mut info,
        ))?;
        Ok((
            OwnedHandle::from_raw_handle(info.hProcess),
            OwnedHandle::from_raw_handle(info.hThread),
        ))
    }
}

#[cfg(windows)]
fn token_with_ui_access(token: &OwnedHandle) -> io::Result<OwnedHandle> {
    let mut duplicated = null_mut();
    checked(unsafe {
        DuplicateTokenEx(
            token.as_raw_handle(),
            TOKEN_ALL_ACCESS,
            null(),
            SecurityImpersonation,
            TokenPrimary,
            &mut duplicated,
        )
    })?;
    let duplicated = unsafe { OwnedHandle::from_raw_handle(duplicated) };
    let ui_access: u32 = 1;
    checked(unsafe {
        SetTokenInformation(
            duplicated.as_raw_handle(),
            TokenUIAccess,
            (&ui_access as *const u32).cast(),
            size_of::<u32>() as u32,
        )
    })?;
    Ok(duplicated)
}

#[cfg(windows)]
const GRACEFUL_STOP_MS: u32 = 20_000;

#[cfg(windows)]
fn await_graceful_exit(signal: impl FnOnce() -> bool, wait: impl FnOnce(u32) -> bool) -> bool {
    signal() && wait(GRACEFUL_STOP_MS)
}

#[cfg(windows)]
struct Worker {
    session: u32,
    token: OwnedHandle,
    stop_event: OwnedHandle,
    child: Option<Child>,
    display_broker: Option<OwnedDisplayBroker>,
}

#[cfg(windows)]
struct Child {
    process: OwnedHandle,
    job: OwnedHandle,
}

#[cfg(windows)]
impl Child {
    fn start(token: &OwnedHandle, arguments: &str) -> io::Result<Self> {
        let executable = std::env::current_exe()?.with_file_name("piulink-stream-host.exe");
        unsafe {
            let raw_job = CreateJobObjectW(null(), null());
            if raw_job.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = OwnedHandle::from_raw_handle(raw_job);
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            checked(SetInformationJobObject(
                raw_job,
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of_val(&limits) as u32,
            ))?;
            let (process, thread) = launch_in_session(
                token,
                &executable,
                arguments,
                CREATE_SUSPENDED | CREATE_NO_WINDOW,
            )?;
            if let Err(e) = checked(AssignProcessToJobObject(raw_job, process.as_raw_handle())) {
                TerminateProcess(process.as_raw_handle(), 1);
                return Err(e);
            }
            if ResumeThread(thread.as_raw_handle()) == u32::MAX {
                return Err(io::Error::last_os_error());
            }
            Ok(Self { process, job })
        }
    }
}
#[cfg(windows)]
impl Drop for Child {
    fn drop(&mut self) {
        unsafe {
            TerminateJobObject(self.job.as_raw_handle(), 0);
            WaitForSingleObject(self.process.as_raw_handle(), 5000);
        }
    }
}
#[cfg(windows)]
impl Worker {
    fn start(session: u32) -> io::Result<Self> {
        let mut raw = null_mut();
        checked(unsafe { WTSQueryUserToken(session, &mut raw) })?;
        let token = unsafe { OwnedHandle::from_raw_handle(raw) };
        let id = uuid::Uuid::new_v4();
        let name = wide(OsStr::new(&format!("Global\\PiuLinkRustStop-{id}")));
        // Session 0 owns and signals the event. The worker can wait and verify its owner.
        let dacl = wide(OsStr::new("O:SYD:P(A;;GA;;;SY)(A;;0x00120000;;;IU)"));
        let mut descriptor = null_mut();
        checked(unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                dacl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            )
        })?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        unsafe { SetLastError(0) };
        let event = unsafe { CreateEventW(&attributes, 1, 0, name.as_ptr()) };
        let status = unsafe { GetLastError() };
        unsafe { LocalFree(descriptor) };
        if event.is_null() {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let stop_event = unsafe { OwnedHandle::from_raw_handle(event) };
        if status == ERROR_ALREADY_EXISTS {
            return Err(io::Error::from(io::ErrorKind::AlreadyExists));
        }
        // Create the first pipe instance before revealing the worker generation ID.
        let display_pipe = OwnedDisplayPipe::bind(&id.to_string(), &token);
        let ui_token = match token_with_ui_access(&token) {
            Ok(elevated_ui) => Some(elevated_ui),
            Err(error) => {
                eprintln!(
                    "PiuLink service: could not enable TokenUIAccess for interactive host worker ({error}); elevated prompts may block remote input"
                );
                None
            }
        };
        let child = Child::start(
            ui_token.as_ref().unwrap_or(&token),
            &format!("--installed --service-stop {id}"),
        )?;
        // A broker bind error disables device operations for this generation.
        let display_broker = display_pipe
            .and_then(|pipe| pipe.serve(&child.process))
            .ok();
        Ok(Self {
            session,
            token,
            stop_event,
            child: Some(child),
            display_broker,
        })
    }

    fn exited(&self) -> bool {
        let child = self.child.as_ref().unwrap();
        unsafe { WaitForSingleObject(child.process.as_raw_handle(), 0) != WAIT_TIMEOUT }
    }

    fn launch_tray(&self) -> io::Result<()> {
        let service = std::env::current_exe()?;
        let install_root = service
            .parent()
            .and_then(Path::parent)
            .ok_or(io::ErrorKind::NotFound)?;
        // The UI runs with the signed-in user's token and owns its own lifetime.
        let executable = install_root.join("PiuLink.Host.exe");
        launch_in_session(&self.token, &executable, "--sign-in", 0)?;
        Ok(())
    }
}

#[cfg(windows)]
impl Drop for Worker {
    fn drop(&mut self) {
        drop(self.display_broker.take());
        let Some(child) = self.child.take() else {
            return;
        };
        let mut code = 1;
        let exited = await_graceful_exit(
            || unsafe { SetEvent(self.stop_event.as_raw_handle()) != 0 },
            |ms| unsafe { WaitForSingleObject(child.process.as_raw_handle(), ms) == WAIT_OBJECT_0 },
        );
        let clean = exited
            && unsafe { GetExitCodeProcess(child.process.as_raw_handle(), &mut code) } != 0
            && code == 0;
        drop(child); // Reap the job, including any remaining capture or application processes.
        if !clean {
            // Use the original account even if another console user is now active.
            if let Ok(repair) = Child::start(&self.token, "--recover-worker-state") {
                unsafe { WaitForSingleObject(repair.process.as_raw_handle(), 4000) };
            }
        }
    }
}
#[cfg(windows)]
unsafe extern "system" fn control(
    code: u32,
    _: u32,
    _: *mut std::ffi::c_void,
    _: *mut std::ffi::c_void,
) -> u32 {
    match code {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => STOP.store(true, Ordering::Release),
        SERVICE_CONTROL_INTERROGATE => {}
        _ => return ERROR_CALL_NOT_IMPLEMENTED,
    }
    NO_ERROR
}
#[cfg(windows)]
unsafe extern "system" fn service_main(_: u32, _: *mut *mut u16) {
    let name = wide(OsStr::new("PiuLinkRustStream"));
    let handle = unsafe { RegisterServiceCtrlHandlerExW(name.as_ptr(), Some(control), null_mut()) };
    if handle.is_null() {
        return;
    }
    let report = |state, controls, hint| {
        let status = SERVICE_STATUS {
            dwServiceType: SERVICE_WIN32_OWN_PROCESS,
            dwCurrentState: state,
            dwControlsAccepted: controls,
            dwWaitHint: hint,
            ..Default::default()
        };
        unsafe { SetServiceStatus(handle, &status) }
    };
    report(
        SERVICE_RUNNING,
        SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN,
        0,
    );
    owned_vdd_broker::heal_failed_mttvdd_on_startup();
    let mut worker: Option<Worker> = None;
    let mut tray_session = None;
    let mut retry = std::time::Instant::now();
    let allow_single_active_wts = ALLOW_SINGLE_ACTIVE_WTS.load(Ordering::Acquire);
    while !STOP.load(Ordering::Acquire) {
        let console = unsafe { WTSGetActiveConsoleSessionId() };
        let session = select_session(console, allow_single_active_wts, enumerate_active_session);
        if worker
            .as_ref()
            .is_some_and(|w| Some(w.session) != session || w.exited())
        {
            worker.take();
        }
        if let Some(session) =
            session.filter(|_| worker.is_none() && std::time::Instant::now() >= retry)
        {
            // PiuLink Rust Host uses its dedicated 48984-49010 port block and can run
            // side-by-side with an independent Sunshine installation on 47984-48010.
            worker = Worker::start(session).ok();
            retry = std::time::Instant::now() + Duration::from_secs(5);
        }
        if let Some(worker) = worker.as_ref().filter(|w| Some(w.session) != tray_session) {
            // Worker recovery must never reopen a tray the user has closed.
            tray_session = Some(worker.session);
            let _ = worker.launch_tray();
        }
        thread::sleep(Duration::from_millis(250));
    }
    report(SERVICE_STOP_PENDING, 0, GRACEFUL_STOP_MS + 15_000);
    drop(worker);
    report(SERVICE_STOPPED, 0, 0);
}
#[cfg(windows)]
fn main() -> io::Result<()> {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--check-sunshine-conflict")
    {
        println!("clear");
        return Ok(());
    }
    ALLOW_SINGLE_ACTIVE_WTS.store(
        std::env::args_os()
            .skip(1)
            .any(|arg| arg == "--allow-single-active-wts"),
        Ordering::Release,
    );
    let mut name = wide(OsStr::new("PiuLinkRustStream"));
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: name.as_mut_ptr(),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW::default(),
    ];
    checked(unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) })
}

#[cfg(windows)]
#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: u32, state: WTS_CONNECTSTATE_CLASS) -> WTS_SESSION_INFOW {
        WTS_SESSION_INFOW {
            SessionId: id,
            pWinStationName: null_mut(),
            State: state,
        }
    }

    #[test]
    fn attached_console_never_uses_the_fallback() {
        assert_eq!(
            select_session(3, true, || panic!("WTS fallback used")),
            Some(3)
        );
        assert_eq!(
            select_session(3, false, || panic!("WTS fallback used")),
            Some(3)
        );
    }

    #[test]
    fn no_console_requires_opt_in_and_zero_is_never_interactive() {
        assert_eq!(
            select_session(u32::MAX, false, || panic!("WTS fallback used")),
            None
        );
        assert_eq!(
            select_session(0, true, || panic!("WTS fallback used")),
            None
        );
    }

    #[test]
    fn fallback_uses_only_the_unique_active_nonzero_session() {
        let sessions = [
            session(0, WTSActive),
            session(u32::MAX, WTSActive),
            session(2, WTSDisconnected),
            session(3, WTSConnected),
            session(4, WTSListen),
            session(1, WTSActive),
        ];
        assert_eq!(
            select_session(u32::MAX, true, || unique_active_session(&sessions)),
            Some(1)
        );
        assert_eq!(unique_active_session(&sessions[..5]), None);
    }

    #[test]
    fn fallback_refuses_ambiguous_or_unavailable_sessions() {
        let sessions = [session(2, WTSActive), session(1, WTSActive)];
        assert_eq!(
            select_session(u32::MAX, true, || unique_active_session(&sessions)),
            None
        );
        assert_eq!(select_session(u32::MAX, true, || None), None);
    }
}
