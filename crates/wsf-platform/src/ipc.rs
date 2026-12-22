//! Transport of the local control channel (`wsf_core::control`): a stream
//! that only the OS user running the service can open.
//!
//! - macOS and Linux: the Unix socket `<home>/control.sock`, mode 0600. The
//!   service refuses a client whose peer uid is not the socket's owner; the
//!   client refuses a service whose peer uid is not its own.
//! - Windows: the named pipe [`wsf_core::control::pipe_name`], whose DACL
//!   grants access to the current user's SID only, with remote clients
//!   rejected. The first instance must be new, so a name someone else holds
//!   fails the service. Each side compares the other process's token user
//!   with its own before anything is sent.
//!
//! [`listen`] must be called while holding the home's lock (`Node::start`
//! takes it), so a socket left in the home is stale.

pub use imp::{ClientStream, Listener, ServerStream, connect, listen};
#[cfg(windows)]
pub(crate) use imp::{Descriptor, Owned, ProcessUser};

#[cfg(unix)]
mod imp {
    use std::fs;
    use std::io;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::{Path, PathBuf};

    use tokio::net::{UnixListener, UnixStream};
    use tracing::warn;

    pub type ServerStream = UnixStream;
    pub type ClientStream = UnixStream;

    const SOCKET: &str = "control.sock";
    /// Bytes in `sockaddr_un.sun_path`, the closing NUL included.
    const SUN_PATH: usize = if cfg!(target_os = "linux") { 108 } else { 104 };

    pub struct Listener {
        inner: UnixListener,
        path: PathBuf,
        owner: u32,
    }

    fn socket_path(home: &Path) -> io::Result<PathBuf> {
        let path = home.join(SOCKET);
        if path.as_os_str().len() >= SUN_PATH {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "the control socket path {} is longer than the {} bytes a Unix socket allows; use a shorter --home",
                    path.display(),
                    SUN_PATH - 1
                ),
            ));
        }
        Ok(path)
    }

    pub fn listen(home: &Path) -> io::Result<Listener> {
        let path = socket_path(home)?;
        match fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let inner = UnixListener::bind(&path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        let owner = fs::metadata(&path)?.uid();
        Ok(Listener { inner, path, owner })
    }

    impl Listener {
        /// The next client of the socket's owner; others are closed. Errors
        /// of one connection (too many open files and the like) are logged
        /// and waited out.
        pub async fn accept(&mut self) -> io::Result<ServerStream> {
            loop {
                let stream = match self.inner.accept().await {
                    Ok((stream, _)) => stream,
                    Err(e) => {
                        warn!("cannot accept a control client: {e}");
                        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                        continue;
                    }
                };
                match stream.peer_cred() {
                    Ok(cred) if cred.uid() == self.owner => return Ok(stream),
                    Ok(cred) => warn!(uid = cred.uid(), "refused a control client of another user"),
                    Err(e) => warn!("refused a control client: {e}"),
                }
            }
        }
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.path);
        }
    }

    pub async fn connect(home: &Path) -> io::Result<ClientStream> {
        let stream = UnixStream::connect(socket_path(home)?).await?;
        // SAFETY: getuid has no preconditions and cannot fail.
        let me = unsafe { libc::getuid() };
        let server = stream.peer_cred()?.uid();
        if server != me {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("the control socket is served by user {server}, not by this user"),
            ));
        }
        Ok(stream)
    }
}

#[cfg(windows)]
mod imp {
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;
    use std::time::Duration;

    use tokio::net::windows::named_pipe::{
        ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
    };
    use tracing::warn;
    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, ERROR_PIPE_BUSY, HANDLE, HLOCAL, LocalFree,
    };
    use windows::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SDDL_REVISION_1,
    };
    use windows::Win32::Security::{
        EqualSid, GetTokenInformation, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
        TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows::Win32::System::Pipes::{GetNamedPipeClientProcessId, GetNamedPipeServerProcessId};
    use windows::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::core::{PCWSTR, PWSTR};
    use wsf_core::control::pipe_name;

    pub type ServerStream = NamedPipeServer;
    pub type ClientStream = NamedPipeClient;

    /// A handle closed on drop.
    pub(crate) struct Owned(pub(crate) HANDLE);

    impl Drop for Owned {
        fn drop(&mut self) {
            // SAFETY: a handle this module opened, closed only here.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    /// The user a process runs as: its token's `TOKEN_USER`, which holds the
    /// SID. `u64`s keep the buffer aligned for the structure.
    pub(crate) struct ProcessUser(Vec<u64>);

    impl ProcessUser {
        /// `None`: this process.
        fn of(pid: Option<u32>) -> io::Result<ProcessUser> {
            let _process;
            let handle = match pid {
                // SAFETY: returns a pseudo handle that needs no closing.
                None => unsafe { GetCurrentProcess() },
                Some(pid) => {
                    // SAFETY: plain call; the handle is closed by `Owned`.
                    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }?;
                    _process = Owned(h);
                    h
                }
            };
            let mut token = HANDLE::default();
            // SAFETY: `handle` is a valid process handle, `token` a valid out pointer.
            unsafe { OpenProcessToken(handle, TOKEN_QUERY, &mut token) }?;
            let token = Owned(token);
            ProcessUser::of_token(token.0)
        }

        /// The user of an open token.
        pub(crate) fn of_token(token: HANDLE) -> io::Result<ProcessUser> {
            let mut len = 0u32;
            // SAFETY: a size query without a buffer; it fails with
            // ERROR_INSUFFICIENT_BUFFER and sets `len`.
            let _ = unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut len) };
            let mut buf = vec![0u64; (len as usize).div_ceil(8).max(1)];
            // SAFETY: `buf` holds at least `len` bytes, aligned for TOKEN_USER.
            unsafe {
                GetTokenInformation(
                    token,
                    TokenUser,
                    Some(buf.as_mut_ptr().cast()),
                    len,
                    &mut len,
                )
            }?;
            Ok(ProcessUser(buf))
        }

        fn sid(&self) -> PSID {
            // SAFETY: the buffer holds a TOKEN_USER written by
            // GetTokenInformation; its SID points into the same buffer.
            unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
        }

        fn same(&self, other: &ProcessUser) -> bool {
            // SAFETY: both SIDs are valid while their buffers live.
            unsafe { EqualSid(self.sid(), other.sid()) }.is_ok()
        }

        pub(crate) fn sid_string(&self) -> io::Result<String> {
            let mut text = PWSTR::null();
            // SAFETY: a valid SID and out pointer; the string is freed below.
            unsafe { ConvertSidToStringSidW(self.sid(), &mut text) }?;
            // SAFETY: a NUL-terminated string from ConvertSidToStringSidW.
            let sid = unsafe { text.to_string() };
            // SAFETY: allocated by ConvertSidToStringSidW with LocalAlloc.
            unsafe { LocalFree(Some(HLOCAL(text.0.cast()))) };
            sid.map_err(io::Error::other)
        }
    }

    /// The user of the process at the other end of a pipe.
    fn peer_user(pipe: &impl AsRawHandle, of_server: bool) -> io::Result<ProcessUser> {
        let handle = HANDLE(pipe.as_raw_handle());
        let mut pid = 0;
        // SAFETY: `handle` is an open pipe handle, `pid` a valid out pointer.
        unsafe {
            if of_server {
                GetNamedPipeServerProcessId(handle, &mut pid)
            } else {
                GetNamedPipeClientProcessId(handle, &mut pid)
            }
        }?;
        ProcessUser::of(Some(pid))
    }

    /// A security descriptor built from SDDL, freed on drop.
    pub(crate) struct Descriptor(PSECURITY_DESCRIPTOR);

    // SAFETY: the descriptor is a LocalAlloc block that is only read (by
    // CreateNamedPipe) after it is built, and freed once on drop.
    unsafe impl Send for Descriptor {}
    // SAFETY: as for `Send`: nothing writes to it.
    unsafe impl Sync for Descriptor {}

    impl Descriptor {
        pub(crate) fn new(sddl: &str) -> io::Result<Descriptor> {
            let wide: Vec<u16> = sddl.encode_utf16().chain([0]).collect();
            let mut sd = PSECURITY_DESCRIPTOR::default();
            // SAFETY: a NUL-terminated SDDL string and a valid out pointer;
            // the descriptor is freed on drop.
            unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    PCWSTR(wide.as_ptr()),
                    SDDL_REVISION_1,
                    &mut sd,
                    None,
                )
            }?;
            Ok(Descriptor(sd))
        }

        /// Valid while this lives.
        pub(crate) fn as_ptr(&self) -> *mut core::ffi::c_void {
            self.0.0
        }
    }

    impl Drop for Descriptor {
        fn drop(&mut self) {
            // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
            unsafe { LocalFree(Some(HLOCAL(self.0.0))) };
        }
    }

    pub struct Listener {
        name: String,
        descriptor: Descriptor,
        user: ProcessUser,
        /// The instance waiting for the next client.
        next: NamedPipeServer,
    }

    fn create(name: &str, descriptor: &Descriptor, first: bool) -> io::Result<NamedPipeServer> {
        let mut attrs = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0.0,
            bInheritHandle: false.into(),
        };
        // SAFETY: `attrs` is a valid SECURITY_ATTRIBUTES whose descriptor
        // outlives the call; CreateNamedPipe copies what it needs.
        unsafe {
            ServerOptions::new()
                .first_pipe_instance(first)
                .reject_remote_clients(true)
                .create_with_security_attributes_raw(name, (&raw mut attrs).cast())
        }
    }

    pub fn listen(home: &Path) -> io::Result<Listener> {
        let name = pipe_name(home)?;
        let user = ProcessUser::of(None)?;
        let sddl = format!("D:P(A;;GA;;;{})", user.sid_string()?);
        let descriptor = Descriptor::new(&sddl)?;
        let next = create(&name, &descriptor, true).map_err(|e| {
            if e.raw_os_error() == Some(ERROR_ACCESS_DENIED.0 as i32) {
                io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("the control pipe {name} already exists: another process serves it"),
                )
            } else {
                e
            }
        })?;
        Ok(Listener {
            name,
            descriptor,
            user,
            next,
        })
    }

    impl Listener {
        /// The next client of this user; others are closed. An instance whose
        /// connection fails is replaced and the wait goes on; only failing to
        /// create a pipe instance is an error.
        pub async fn accept(&mut self) -> io::Result<ServerStream> {
            loop {
                if let Err(e) = self.next.connect().await {
                    warn!("cannot accept a control client: {e}");
                    self.next = create(&self.name, &self.descriptor, false)?;
                    continue;
                }
                let fresh = create(&self.name, &self.descriptor, false)?;
                let client = std::mem::replace(&mut self.next, fresh);
                match peer_user(&client, false) {
                    Ok(peer) if peer.same(&self.user) => return Ok(client),
                    Ok(_) => warn!("refused a control client of another user"),
                    Err(e) => warn!("refused a control client: {e}"),
                }
            }
        }
    }

    pub async fn connect(home: &Path) -> io::Result<ClientStream> {
        let name = pipe_name(home)?;
        let mut busy = 0;
        let client = loop {
            match ClientOptions::new().open(&name) {
                Ok(client) => break client,
                // Between two instances of the service; brief.
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32) && busy < 40 => {
                    busy += 1;
                }
                Err(e) => return Err(e),
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        if !peer_user(&client, true)?.same(&ProcessUser::of(None)?) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("the control pipe {name} is served by a process of another user"),
            ));
        }
        Ok(client)
    }
}

#[cfg(not(any(unix, windows)))]
mod imp {
    use std::io;
    use std::path::Path;

    pub type ServerStream = tokio::io::DuplexStream;
    pub type ClientStream = tokio::io::DuplexStream;
    pub struct Listener;

    fn unsupported() -> io::Error {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "no local control channel on this platform",
        )
    }

    pub fn listen(_: &Path) -> io::Result<Listener> {
        Err(unsupported())
    }

    impl Listener {
        pub async fn accept(&mut self) -> io::Result<ServerStream> {
            Err(unsupported())
        }
    }

    pub async fn connect(_: &Path) -> io::Result<ClientStream> {
        Err(unsupported())
    }
}

#[cfg(all(test, any(unix, windows)))]
mod tests {
    use super::*;

    fn temp_home(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("wsf-ipc-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A client of the same user gets through both checks.
    #[tokio::test]
    async fn a_client_of_the_same_user_connects() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let home = temp_home("same-user");
        let mut listener = listen(&home).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(home.join("control.sock"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let (served, client) = tokio::join!(listener.accept(), connect(&home));
        let (mut served, mut client) = (served.unwrap(), client.unwrap());
        client.write_all(b"x").await.unwrap();
        let mut byte = [0];
        served.read_exact(&mut byte).await.unwrap();
        assert_eq!(&byte, b"x");
        drop(listener);
        let _ = std::fs::remove_dir_all(home);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_second_service_on_the_same_pipe_fails() {
        let home = temp_home("second");
        let _first = listen(&home).unwrap();
        let second = listen(&home).err().expect("a second first instance");
        assert_eq!(second.kind(), std::io::ErrorKind::AlreadyExists, "{second}");
        let _ = std::fs::remove_dir_all(home);
    }
}
