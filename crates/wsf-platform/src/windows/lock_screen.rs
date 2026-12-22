//! The Windows side of [`crate::lock_screen`]: the client in the user's `wsf`,
//! the service, its helper, and installing both.

use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    ERROR_CANCELLED, ERROR_NO_DATA, ERROR_NO_MORE_FILES, ERROR_PIPE_CONNECTED,
    ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_NOT_ACTIVE, HANDLE, HLOCAL, LocalFree, NO_ERROR,
    WAIT_TIMEOUT,
};
use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT};
use windows::Win32::Security::{
    CreateRestrictedToken, DISABLE_MAX_PRIVILEGE, DuplicateTokenEx, IsWellKnownSid,
    OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
    SecurityImpersonation, SetTokenInformation, TOKEN_ALL_ACCESS, TokenPrimary, TokenSessionId,
    WinLocalSystemSid,
};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_READ_ATTRIBUTES, FILE_WRITE_DATA, PIPE_ACCESS_INBOUND,
    READ_CONTROL, SECURITY_IDENTIFICATION, SYNCHRONIZE,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientSessionId,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::RemoteDesktop::{
    ProcessIdToSessionId, WTS_CURRENT_SESSION, WTSGetActiveConsoleSessionId, WTSQueryUserToken,
};
use windows::Win32::System::Services::{
    ChangeServiceConfig2W, ChangeServiceConfigW, CloseServiceHandle, ControlService,
    CreateServiceW, DeleteService, OpenSCManagerW, OpenServiceW, QueryServiceStatus,
    RegisterServiceCtrlHandlerExW, SC_ACTION, SC_ACTION_RESTART, SC_HANDLE, SC_MANAGER_ALL_ACCESS,
    SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP, SERVICE_ALL_ACCESS, SERVICE_AUTO_START,
    SERVICE_CONFIG, SERVICE_CONFIG_DESCRIPTION, SERVICE_CONFIG_FAILURE_ACTIONS,
    SERVICE_CONFIG_REQUIRED_PRIVILEGES_INFO, SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_SHUTDOWN,
    SERVICE_CONTROL_STOP, SERVICE_DESCRIPTIONW, SERVICE_ERROR_NORMAL, SERVICE_FAILURE_ACTIONSW,
    SERVICE_REQUIRED_PRIVILEGES_INFOW, SERVICE_RUNNING, SERVICE_STATUS,
    SERVICE_STATUS_CURRENT_STATE, SERVICE_STOPPED, SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS,
    SetServiceStatus, StartServiceCtrlDispatcherW, StartServiceW,
};
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, CreateEventW, CreateProcessAsUserW, GetCurrentProcess,
    GetCurrentProcessId, GetExitCodeProcess, INFINITE, OpenProcessToken, PROCESS_INFORMATION,
    ResumeThread, STARTUPINFOW, SetEvent, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{
    FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS,
    SHELLEXECUTEINFOW, SHGetKnownFolderPath, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::core::{HSTRING, PCWSTR, PWSTR, w};
use wsf_core::kvm::{Held, InjectEvent};
use wsf_core::{Error, Result};

use super::{input_desktop, session_locked};
use crate::ipc::{Descriptor, Owned, ProcessUser};
use crate::lock_screen::{Change, FRAME, VERSION, decode, encode, may_type};

/// The service's name; the app's uninstaller knows [`FOLDER`].
const SERVICE: PCWSTR = w!("WorkstationFabricLockScreen");
const TITLE: PCWSTR = w!("Workstation Fabric lock screen");
const DESCRIPTION: &str = "Lets a device that may control this PC type on its lock screen. \
     Remove it in the settings of Workstation Fabric.";
/// In Program Files, where only administrators write.
const FOLDER: &str = "Workstation Fabric Lock Screen";
const PROGRAM: &str = "wsf.exe";
const VERSION_FILE: &str = "version";
/// All the service needs: to see who is signed in and to start its helper in
/// that session. Windows takes the others away from it.
const PRIVILEGES: &str =
    "SeAssignPrimaryTokenPrivilege\0SeIncreaseQuotaPrivilege\0SeTcbPrivilege\0\0";
/// How long the service may take to stop before its files are replaced.
const STOPS_WITHIN: Duration = Duration::from_secs(15);

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn folder() -> io::Result<PathBuf> {
    // The folder Windows knows, not `%ProgramFiles%`: whoever starts an
    // elevated program chooses its variables.
    // SAFETY: a constant folder; the string is freed below.
    let path = unsafe { SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None) }?;
    // SAFETY: a NUL-terminated string from the call above.
    let text = unsafe { path.to_string() };
    // SAFETY: allocated for this caller by SHGetKnownFolderPath.
    unsafe { windows::Win32::System::Com::CoTaskMemFree(Some(path.0.cast())) };
    Ok(PathBuf::from(text.map_err(io::Error::other)?).join(FOLDER))
}

/// The version of the installed copy: empty when it cannot be read, `None`
/// when there is none.
pub fn installed() -> Option<String> {
    let folder = folder().ok()?;
    if !folder.join(PROGRAM).is_file() {
        return None;
    }
    let version = std::fs::read_to_string(folder.join(VERSION_FILE));
    Some(version.unwrap_or_default().trim().to_owned())
}

// ---- The client: the user's `wsf` ----

/// Events that wait for the pipe. The oldest are typed first; more are lost.
const QUEUE: usize = 256;
/// Between two tries to reach the helper.
const RETRY: Duration = Duration::from_secs(1);

/// Hands input to the helper. A thread does the writing, so a helper that
/// hangs holds up nothing here.
#[derive(Debug, Default)]
pub(super) struct Client {
    tx: Option<SyncSender<[u8; FRAME]>>,
    /// Keys and buttons that were pressed or released while another desktop had
    /// the input. A release may be lost then: that of the key that unlocked the
    /// screen comes when the helper types no more.
    elsewhere: Held,
}

impl Client {
    pub(super) fn send(&mut self, event: &InjectEvent) -> Result<()> {
        match *event {
            InjectEvent::Key { usage, .. } => _ = self.elsewhere.key(usage, true),
            InjectEvent::Button { button, .. } => _ = self.elsewhere.button(button, true),
            _ => {}
        }
        if session_locked(WTS_CURRENT_SESSION) != Some(true) {
            return Err(Error::Injection(
                "Windows asks for an administrator or shows another page of its own, which only \
                 this PC's keyboard and mouse reach"
                    .into(),
            ));
        }
        if !folder().is_ok_and(|f| f.join(PROGRAM).is_file()) {
            return Err(Error::Injection(
                "Windows takes no input from this program at the lock screen; the app's \
                 settings can install a service for that"
                    .into(),
            ));
        }
        let tx = match &self.tx {
            Some(tx) => tx,
            None => {
                let (tx, rx) = sync_channel(QUEUE);
                std::thread::Builder::new()
                    .name("wsf-lock-screen".into())
                    .spawn(move || write(&rx))?;
                self.tx.insert(tx)
            }
        };
        tx.try_send(encode(event)).map_err(|e| {
            if matches!(e, TrySendError::Disconnected(_)) {
                self.tx = None;
            }
            Error::Injection("the lock screen's service does not answer".into())
        })
    }

    /// The input is on the user's desktop again: the releases that may be
    /// missing here.
    pub(super) fn back(&mut self) -> Vec<InjectEvent> {
        self.elsewhere.release()
    }
}

fn write(rx: &Receiver<[u8; FRAME]>) {
    let mut pipe: Option<File> = None;
    let mut tried: Option<Instant> = None;
    for frame in rx {
        // Twice: a pipe that was opened at an earlier lock may have lost its
        // other end since.
        for _ in 0..2 {
            if pipe.is_none() && tried.is_none_or(|at| at.elapsed() >= RETRY) {
                tried = Some(Instant::now());
                pipe = connect()
                    .inspect_err(|e| tracing::warn!("cannot reach the lock screen's service: {e}"))
                    .ok();
            }
            let Some(open) = &mut pipe else { break };
            if open.write_all(&frame).is_ok() {
                break;
            }
            (pipe, tried) = (None, None);
        }
    }
}

fn pipe_name(session: u32) -> String {
    format!(r"\\.\pipe\wsf-lock-screen-{session}")
}

fn own_session() -> io::Result<u32> {
    let mut session = 0;
    // SAFETY: this process's id and a valid out pointer.
    unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) }?;
    Ok(session)
}

/// Opens the pipe to write only, and only if the system made it: what is
/// written there is a password.
fn connect() -> io::Result<File> {
    connect_to(&pipe_name(own_session()?))
}

fn connect_to(name: &str) -> io::Result<File> {
    let pipe = OpenOptions::new()
        .access_mode((FILE_WRITE_DATA | FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE).0)
        // The other end may see who this is, not act as them.
        .security_qos_flags(SECURITY_IDENTIFICATION.0)
        .open(name)?;
    if made_by_the_system(&pipe)? {
        Ok(pipe)
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "another program has taken the name of its pipe",
        ))
    }
}

/// Nobody but the system can give the system as the owner of something.
fn made_by_the_system(pipe: &File) -> io::Result<bool> {
    let mut owner = PSID::default();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: an open handle and valid out pointers; `owner` points into the
    // descriptor, which is freed below.
    let status = unsafe {
        GetSecurityInfo(
            HANDLE(pipe.as_raw_handle()),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            None,
            None,
            Some(&mut descriptor),
        )
    };
    status.ok()?;
    // SAFETY: a SID inside the descriptor from above.
    let system = !owner.is_invalid() && unsafe { IsWellKnownSid(owner, WinLocalSystemSid) }.into();
    // SAFETY: allocated by GetSecurityInfo with LocalAlloc.
    unsafe { LocalFree(Some(HLOCAL(descriptor.0))) };
    Ok(system)
}

// ---- The helper: the system, in the user's session ----

/// Serves the pipe of this session to programs of the user `sid`, on the
/// desktop of the password page, where the service starts it. Returns only
/// with an error.
pub fn helper(sid: &str) -> io::Result<()> {
    super::dpi_aware();
    let session = own_session()?;
    // The user may write and see whose pipe it is, not make another instance.
    // The label keeps out what runs below the user's own level, as browsers'
    // pages do.
    let access = format!("O:SYG:SYD:P(A;;GA;;;SY)(A;;0x120182;;;{sid})S:(ML;;NW;;;ME)");
    let mut pipe = create(&pipe_name(session), &access)?;
    loop {
        let handle = HANDLE(pipe.as_raw_handle());
        // SAFETY: the pipe above, waiting without an overlapped structure.
        if let Err(e) = unsafe { ConnectNamedPipe(handle, None) }
            && e.code() != ERROR_PIPE_CONNECTED.to_hresult()
            // It came and went already.
            && e.code() != ERROR_NO_DATA.to_hresult()
        {
            return Err(e.into());
        }
        let mut from = u32::MAX;
        // SAFETY: a connected pipe and a valid out pointer.
        let known = unsafe { GetNamedPipeClientSessionId(handle, &mut from) };
        // Also the user's programs in another session stay out.
        if known.is_ok() && from == session {
            type_for(&mut pipe, session);
        }
        // SAFETY: the pipe above; a client that is gone already is fine.
        let _ = unsafe { DisconnectNamedPipe(handle) };
    }
}

/// The one instance of the pipe `name`, to read from. Fails if there is one.
fn create(name: &str, access: &str) -> io::Result<File> {
    let name = wide(name);
    let descriptor = Descriptor::new(access)?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.as_ptr(),
        bInheritHandle: false.into(),
    };
    // SAFETY: a NUL-terminated name and attributes whose descriptor outlives
    // the call.
    let pipe = unsafe {
        CreateNamedPipeW(
            PCWSTR(name.as_ptr()),
            PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            0,
            4096,
            0,
            Some(&attributes),
        )
    };
    if pipe.is_invalid() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a handle this function owns; `File` closes it.
    Ok(unsafe { File::from_raw_handle(pipe.0) })
}

/// Types what one client sends until it goes, then releases what it held.
fn type_for(pipe: &mut impl Read, session: u32) {
    let mut held = Held::default();
    let mut frame = [0; FRAME];
    let type_it = |event: &InjectEvent| {
        if on_password_page(session, event) {
            let _ = super::inject(event);
        }
    };
    while pipe.read_exact(&mut frame).is_ok()
        && let Some(event) = decode(&frame)
    {
        match event {
            InjectEvent::Key { usage, down } => _ = held.key(usage, down),
            InjectEvent::Button { button, down } => _ = held.button(button, down),
            _ => {}
        }
        type_it(&event);
    }
    held.release().iter().for_each(type_it);
}

/// Asked again for every event: the screen may be unlocked by the one before.
fn on_password_page(session: u32, event: &InjectEvent) -> bool {
    let locked = session_locked(session);
    let desktop = input_desktop();
    // The pointer alone answers no question, and moves often.
    let question = match event {
        InjectEvent::MoveTo { .. } => Some(false),
        _ => question_waits(session),
    };
    may_type(locked, desktop.as_deref(), question)
}

/// Whether Windows asks for an administrator in `session`: its program for
/// that runs until the question is answered. `None`: cannot tell.
fn question_waits(session: u32) -> Option<bool> {
    // SAFETY: plain call; the handle is closed by `Owned`.
    let list = Owned(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }.ok()?);
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: an open snapshot and an entry whose size is set.
    unsafe { Process32FirstW(list.0, &mut entry) }.ok()?;
    loop {
        let len = entry.szExeFile.iter().position(|c| *c == 0);
        let name = String::from_utf16_lossy(&entry.szExeFile[..len.unwrap_or(0)]);
        if name.eq_ignore_ascii_case("consent.exe") {
            let mut of = session;
            // SAFETY: a valid out pointer. If it fails, `of` still says that
            // it is this session, which types nothing.
            let _ = unsafe { ProcessIdToSessionId(entry.th32ProcessID, &mut of) };
            if of == session {
                return Some(true);
            }
        }
        // SAFETY: as above.
        if let Err(e) = unsafe { Process32NextW(list.0, &mut entry) } {
            let end = e.code() == ERROR_NO_MORE_FILES.to_hresult();
            return end.then_some(false);
        }
    }
}

// ---- The service ----

/// Set when the service has to stop.
static STOP: OnceLock<usize> = OnceLock::new();

fn stop_event() -> Option<HANDLE> {
    STOP.get().map(|raw| HANDLE(*raw as *mut c_void))
}

/// Runs as the service, when Windows starts it as one, until it is stopped.
pub fn serve() -> io::Result<()> {
    // SAFETY: an event of this process that is never closed.
    let event = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }?;
    let _ = STOP.set(event.0 as usize);
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: PWSTR(SERVICE.0.cast_mut()),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW::default(),
    ];
    // SAFETY: a table with its empty last entry, valid until the call returns,
    // which is when the service has stopped.
    unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) }?;
    Ok(())
}

unsafe extern "system" fn control(control: u32, _: u32, _: *mut c_void, _: *mut c_void) -> u32 {
    match control {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            if let Some(event) = stop_event() {
                // SAFETY: the event of `serve`, never closed.
                let _ = unsafe { SetEvent(event) };
            }
            NO_ERROR.0
        }
        SERVICE_CONTROL_INTERROGATE => NO_ERROR.0,
        _ => windows::Win32::Foundation::ERROR_CALL_NOT_IMPLEMENTED.0,
    }
}

unsafe extern "system" fn service_main(_: u32, _: *mut PWSTR) {
    // SAFETY: the handler is a plain function without a context.
    let Ok(status) = (unsafe { RegisterServiceCtrlHandlerExW(SERVICE, Some(control), None) })
    else {
        return;
    };
    let tell = |state: SERVICE_STATUS_CURRENT_STATE| {
        let now = SERVICE_STATUS {
            dwServiceType: SERVICE_WIN32_OWN_PROCESS,
            dwCurrentState: state,
            dwControlsAccepted: SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN,
            ..Default::default()
        };
        // SAFETY: the handle of this service and a status valid for the call.
        let _ = unsafe { SetServiceStatus(status, &now) };
    };
    tell(SERVICE_RUNNING);
    if let Some(stop) = stop_event() {
        watch(stop);
    }
    tell(SERVICE_STOPPED);
}

/// Keeps one helper for whoever is signed in at the PC's own screen.
// ponytail: looks once a second; session notifications if the delay matters.
fn watch(stop: HANDLE) {
    let mut helper: Option<Helper> = None;
    // SAFETY: the event of `serve`, never closed.
    while unsafe { WaitForSingleObject(stop, 1000) } == WAIT_TIMEOUT {
        let user = console_user();
        if helper
            .as_ref()
            .is_some_and(|h| !h.runs() || user.as_ref() != Some(&h.of))
        {
            helper = None;
        }
        if let (None, Some(user)) = (&helper, user) {
            helper = Helper::start(user).ok();
        }
    }
}

/// The session at the PC's own screen and the SID of its user.
fn console_user() -> Option<(u32, String)> {
    // SAFETY: plain call; `u32::MAX` while there is no such session.
    let session = unsafe { WTSGetActiveConsoleSessionId() };
    let mut token = HANDLE::default();
    // SAFETY: a valid out pointer; fails while nobody is signed in.
    unsafe { WTSQueryUserToken(session, &mut token) }.ok()?;
    let token = Owned(token);
    let sid = ProcessUser::of_token(token.0).ok()?.sid_string().ok()?;
    Some((session, sid))
}

/// A running helper; dropping it ends the process.
struct Helper {
    of: (u32, String),
    process: Owned,
    /// Closing it ends what runs in it, also when the service dies.
    _job: Owned,
}

impl Helper {
    fn runs(&self) -> bool {
        // SAFETY: the process handle is open.
        let state = unsafe { WaitForSingleObject(self.process.0, 0) };
        state == WAIT_TIMEOUT
    }

    /// Starts this program as the system in the user's session, on the desktop
    /// of the password page, without the privileges of the system.
    fn start(of: (u32, String)) -> io::Result<Helper> {
        let mut own = HANDLE::default();
        // SAFETY: this process's pseudo handle and a valid out pointer.
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut own) }?;
        let own = Owned(own);
        let mut there = HANDLE::default();
        // SAFETY: an open token and a valid out pointer.
        unsafe {
            DuplicateTokenEx(
                own.0,
                TOKEN_ALL_ACCESS,
                None,
                SecurityImpersonation,
                TokenPrimary,
                &mut there,
            )
        }?;
        let there = Owned(there);
        // SAFETY: the session's id is the u32 this class takes.
        unsafe {
            SetTokenInformation(
                there.0,
                TokenSessionId,
                (&raw const of.0).cast(),
                size_of::<u32>() as u32,
            )
        }?;
        let mut bare = HANDLE::default();
        // SAFETY: an open token and a valid out pointer.
        unsafe {
            CreateRestrictedToken(there.0, DISABLE_MAX_PRIVILEGE, None, None, None, &mut bare)
        }?;
        let bare = Owned(bare);

        // SAFETY: a new job without a name; closed by `Owned`.
        let job = Owned(unsafe { CreateJobObjectW(None, PCWSTR::null()) }?);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: the structure this class takes, with its size.
        unsafe {
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )
        }?;

        let program = std::env::current_exe()?;
        let mut line: Vec<u16> = [0x22].into(); // "
        line.extend(program.as_os_str().encode_wide());
        line.extend(wide(&format!("\" lock-screen helper {}", of.1)));
        let mut desktop = wide(r"winsta0\winlogon");
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            lpDesktop: PWSTR(desktop.as_mut_ptr()),
            ..Default::default()
        };
        let mut started = PROCESS_INFORMATION::default();
        // SAFETY: NUL-terminated strings, the command line writable, and
        // structures that outlive the call. No handle is inherited.
        unsafe {
            CreateProcessAsUserW(
                Some(bare.0),
                &HSTRING::from(program.as_path()),
                Some(PWSTR(line.as_mut_ptr())),
                None,
                None,
                false,
                CREATE_NO_WINDOW | CREATE_SUSPENDED,
                None,
                PCWSTR::null(),
                &startup,
                &mut started,
            )
        }?;
        let thread = Owned(started.hThread);
        let helper = Helper {
            of,
            process: Owned(started.hProcess),
            _job: job,
        };
        // SAFETY: open handles. A helper that is not in the job never runs.
        unsafe {
            if let Err(e) = AssignProcessToJobObject(helper._job.0, helper.process.0) {
                let _ = windows::Win32::System::Threading::TerminateProcess(helper.process.0, 1);
                return Err(e.into());
            }
            ResumeThread(thread.0);
        }
        Ok(helper)
    }
}

// ---- Installing ----

/// A handle of the service manager, closed on drop.
struct Service(SC_HANDLE);

impl Drop for Service {
    fn drop(&mut self) {
        // SAFETY: opened by this module and closed only here.
        let _ = unsafe { CloseServiceHandle(self.0) };
    }
}

/// Asks for an administrator and installs, updates or removes the service
/// with that, through the `wsf.exe` beside this program. Waits for the answer.
pub fn change(change: Change) -> std::result::Result<(), String> {
    let program = std::env::current_exe().map_err(|e| e.to_string())?;
    let program = HSTRING::from(program.with_file_name(PROGRAM).as_path());
    let verb = match change {
        Change::Install | Change::Update => "install",
        Change::Remove => "remove",
    };
    let parameters = HSTRING::from(format!("lock-screen {verb}"));
    let mut ask = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(program.as_ptr()),
        lpParameters: PCWSTR(parameters.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    // SAFETY: the size is set and the strings outlive the call.
    unsafe { ShellExecuteExW(&mut ask) }.map_err(|e| {
        if e.code() == ERROR_CANCELLED.to_hresult() {
            "Windows' question was answered with No.".to_owned()
        } else {
            format!("Windows did not start it: {e}")
        }
    })?;
    let process = Owned(ask.hProcess);
    let mut code = 1;
    // SAFETY: a process handle that the mask above asked for.
    unsafe {
        WaitForSingleObject(process.0, INFINITE);
        GetExitCodeProcess(process.0, &mut code)
    }
    .map_err(|e| e.to_string())?;
    if code == 0 {
        return Ok(());
    }
    Err(format!(
        "It failed. Run \u{201c}wsf lock-screen {verb}\u{201d} in a terminal of an administrator to see why."
    ))
}

/// Does it, in a process of an administrator.
pub fn apply(change: Change) -> io::Result<()> {
    let folder = folder()?;
    // SAFETY: the local service manager; the handle is closed by `Service`.
    let manager =
        Service(unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_ALL_ACCESS) }?);
    let service = open(&manager)?;
    if let Some(service) = &service {
        stop(service)?;
    }
    if change == Change::Remove {
        if let Some(service) = service {
            // SAFETY: an open handle with the right to delete.
            unsafe { DeleteService(service.0) }?;
        }
        return patiently(|| match std::fs::remove_dir_all(&folder) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        });
    }
    let (program, new) = (folder.join(PROGRAM), folder.join("wsf.new"));
    let replaced = std::fs::create_dir_all(&folder)
        .and_then(|()| std::fs::copy(std::env::current_exe()?, &new))
        .and_then(|_| patiently(|| std::fs::rename(&new, &program)));
    if let Err(e) = replaced {
        // The one that was there goes on.
        if let Some(service) = &service {
            // SAFETY: an open handle; no arguments.
            let _ = unsafe { StartServiceW(service.0, None) };
        }
        return Err(e);
    }
    let service = register(&manager, service, &program)?;
    std::fs::write(folder.join(VERSION_FILE), VERSION)?;
    // SAFETY: an open handle; no arguments.
    unsafe { StartServiceW(service.0, None) }?;
    Ok(())
}

/// Tries again while a program that just ended still holds its file.
fn patiently(act: impl Fn() -> io::Result<()>) -> io::Result<()> {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        match act() {
            Err(_) if Instant::now() < until => std::thread::sleep(Duration::from_millis(100)),
            done => return done,
        }
    }
}

fn open(manager: &Service) -> io::Result<Option<Service>> {
    // SAFETY: an open manager and a constant name.
    match unsafe { OpenServiceW(manager.0, SERVICE, SERVICE_ALL_ACCESS) } {
        Ok(service) => Ok(Some(Service(service))),
        Err(e) if e.code() == ERROR_SERVICE_DOES_NOT_EXIST.to_hresult() => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Stops it and waits until it says that it has.
fn stop(service: &Service) -> io::Result<()> {
    let mut status = SERVICE_STATUS::default();
    // SAFETY: an open handle and a writable status.
    match unsafe { ControlService(service.0, SERVICE_CONTROL_STOP, &mut status) } {
        Err(e) if e.code() == ERROR_SERVICE_NOT_ACTIVE.to_hresult() => return Ok(()),
        done => done?,
    }
    let until = Instant::now() + STOPS_WITHIN;
    while status.dwCurrentState != SERVICE_STOPPED {
        if Instant::now() > until {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the service does not stop",
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
        // SAFETY: as above.
        unsafe { QueryServiceStatus(service.0, &mut status) }?;
    }
    Ok(())
}

/// Creates the service, or points the one that is there at `program`.
fn register(manager: &Service, there: Option<Service>, program: &Path) -> io::Result<Service> {
    let program = program
        .to_str()
        .ok_or_else(|| io::Error::other("Program Files is not valid Unicode"))?;
    // In quotes: without them Windows would try `C:\Program.exe` first.
    let line = HSTRING::from(format!("\"{program}\" lock-screen serve"));
    let service = match there {
        Some(service) => {
            // SAFETY: an open handle and strings that outlive the call.
            unsafe {
                ChangeServiceConfigW(
                    service.0,
                    SERVICE_WIN32_OWN_PROCESS,
                    SERVICE_AUTO_START,
                    SERVICE_ERROR_NORMAL,
                    &line,
                    PCWSTR::null(),
                    None,
                    PCWSTR::null(),
                    w!("LocalSystem"),
                    PCWSTR::null(),
                    TITLE,
                )
            }?;
            service
        }
        // SAFETY: an open manager and strings that outlive the call. Without
        // an account it runs as LocalSystem.
        None => Service(unsafe {
            CreateServiceW(
                manager.0,
                SERVICE,
                TITLE,
                SERVICE_ALL_ACCESS,
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_AUTO_START,
                SERVICE_ERROR_NORMAL,
                &line,
                PCWSTR::null(),
                None,
                PCWSTR::null(),
                PCWSTR::null(),
                PCWSTR::null(),
            )
        }?),
    };
    let mut text = wide(DESCRIPTION);
    configure(
        &service,
        SERVICE_CONFIG_DESCRIPTION,
        &SERVICE_DESCRIPTIONW {
            lpDescription: PWSTR(text.as_mut_ptr()),
        },
    )?;
    let mut needs: Vec<u16> = PRIVILEGES.encode_utf16().collect();
    configure(
        &service,
        SERVICE_CONFIG_REQUIRED_PRIVILEGES_INFO,
        &SERVICE_REQUIRED_PRIVILEGES_INFOW {
            pmszRequiredPrivileges: PWSTR(needs.as_mut_ptr()),
        },
    )?;
    let mut again = [SC_ACTION {
        Type: SC_ACTION_RESTART,
        Delay: 5000,
    }; 3];
    configure(
        &service,
        SERVICE_CONFIG_FAILURE_ACTIONS,
        &SERVICE_FAILURE_ACTIONSW {
            dwResetPeriod: 24 * 60 * 60,
            cActions: again.len() as u32,
            lpsaActions: again.as_mut_ptr(),
            ..Default::default()
        },
    )?;
    Ok(service)
}

fn configure<T>(service: &Service, what: SERVICE_CONFIG, info: &T) -> io::Result<()> {
    // SAFETY: an open handle and the structure that `what` takes, whose
    // pointers the callers keep alive.
    unsafe { ChangeServiceConfig2W(service.0, what, Some(std::ptr::from_ref(info).cast())) }?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What goes into the pipe is a password. A program of the user can take
    /// the pipe's name while the service does not run.
    #[test]
    fn a_pipe_that_the_system_did_not_make_is_refused() {
        let name = format!(r"\\.\pipe\wsf-lock-screen-test-{}", std::process::id());
        let _fake = create(&name, "D:P(A;;GA;;;WD)").unwrap();
        let refused = connect_to(&name).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied, "{refused}");
        assert_eq!(refused.raw_os_error(), None, "opened, then refused");
    }
}
