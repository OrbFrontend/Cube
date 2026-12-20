//! The local socket under `serve`, as each OS has it: a Unix socket, or a
//! named pipe on Windows. The same few calls on both: `bind`, `Listener::accept`,
//! and a `Stream` to read and write from two threads at once and to `close`
//! from a third. Only this user may connect: anything that does can act as you.

use std::time::Duration;

/// A client that doesn't read for this long is dropped.
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
/// How long `accept` waits for a client before it says there is none.
const ACCEPT_WAIT: Duration = Duration::from_millis(50);

#[cfg(test)]
pub use imp::connect;
pub use imp::{Bound, Listener, Stream, bind};

/// Why `bind` failed.
pub enum BindError {
    /// Someone has it: another Cube.
    Taken,
    Io(std::io::Error),
}

impl From<std::io::Error> for BindError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

#[cfg(unix)]
mod imp {
    use std::io::{self, Read, Write};
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};

    use super::{ACCEPT_WAIT, BindError, WRITE_TIMEOUT};

    pub struct Listener(UnixListener);

    /// The socket's file. Dropping it removes the file, unless another Cube
    /// has put its own there since.
    pub struct Bound {
        path: PathBuf,
        ino: u64,
    }

    impl Drop for Bound {
        fn drop(&mut self) {
            if std::fs::metadata(&self.path).is_ok_and(|m| m.ino() == self.ino) {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }

    /// Listen at `path`. A file a killed Cube left there is replaced.
    pub fn bind(path: &Path) -> Result<(Listener, Bound), BindError> {
        if UnixStream::connect(path).is_ok() {
            return Err(BindError::Taken);
        }
        // The folder is closed to others first, so no one else reaches the
        // socket before it is closed too.
        let dir = path.parent().expect("in Cube's folder");
        std::fs::create_dir_all(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        let _ = std::fs::remove_file(path);
        let listener = UnixListener::bind(path)?;
        let ino = std::fs::metadata(path)?.ino();
        // Polled, so the thread taking connections sees Cube stop serving.
        listener.set_nonblocking(true)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        Ok((Listener(listener), Bound { path: path.into(), ino }))
    }

    impl Listener {
        /// The next client; None when none came for `ACCEPT_WAIT`, or it left.
        pub fn accept(&mut self) -> io::Result<Option<Stream>> {
            match self.0.accept() {
                Ok((s, _)) => {
                    // A client that hung up already, like another Cube's
                    // `bind` checking for this one: macOS won't set up its
                    // socket (EINVAL). No one to serve, and nothing wrong.
                    if s.set_nonblocking(false).and_then(|()| s.set_write_timeout(Some(WRITE_TIMEOUT))).is_err() {
                        return Ok(None);
                    }
                    Ok(Some(Stream(s)))
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(ACCEPT_WAIT);
                    Ok(None)
                }
                Err(e) => Err(e),
            }
        }
    }

    pub struct Stream(UnixStream);

    impl Stream {
        /// The same connection, for another thread.
        pub fn another(&self) -> io::Result<Self> {
            self.0.try_clone().map(Self)
        }

        /// End the connection, whoever is reading or writing.
        pub fn close(&self) {
            let _ = self.0.shutdown(std::net::Shutdown::Both);
        }

        /// The process at the other end.
        pub fn peer_pid(&self) -> Option<i32> {
            use std::os::fd::AsRawFd;
            #[cfg(target_os = "macos")]
            {
                let mut pid: libc::pid_t = 0;
                let mut len = size_of::<libc::pid_t>() as libc::socklen_t;
                let r = unsafe { libc::getsockopt(self.0.as_raw_fd(), libc::SOL_LOCAL, libc::LOCAL_PEERPID, (&raw mut pid).cast(), &mut len) };
                (r == 0 && pid > 0).then_some(pid)
            }
            #[cfg(target_os = "linux")]
            {
                let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
                let mut len = size_of::<libc::ucred>() as libc::socklen_t;
                let r = unsafe { libc::getsockopt(self.0.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut cred).cast(), &mut len) };
                (r == 0 && cred.pid > 0).then_some(cred.pid)
            }
        }
    }

    impl Read for Stream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read(buf)
        }
    }

    impl Write for Stream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[cfg(test)]
    pub fn connect(path: &Path) -> io::Result<Stream> {
        UnixStream::connect(path).map(Stream)
    }
}

#[cfg(windows)]
mod imp {
    //! Overlapped throughout: on a plain pipe handle, a read that waits for
    //! the client holds up every write to it.

    use std::io::{self, Read, Write};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use windows::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, HANDLE, HLOCAL,
        INVALID_HANDLE_VALUE, LocalFree, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
    use windows::Win32::Security::{GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile};
    use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
        PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };
    use windows::Win32::System::Threading::{CreateEventW, GetCurrentProcess, OpenProcessToken, SetEvent, WaitForSingleObject};
    use windows::core::{HSTRING, PWSTR};

    use super::{ACCEPT_WAIT, BindError, WRITE_TIMEOUT};

    /// What Windows may hold for a client that isn't reading yet.
    const BUFFER: u32 = 64 << 10;

    fn raw(h: &OwnedHandle) -> HANDLE {
        HANDLE(h.as_raw_handle())
    }

    fn event() -> io::Result<OwnedHandle> {
        let h = unsafe { CreateEventW(None, true, false, None)? };
        Ok(unsafe { OwnedHandle::from_raw_handle(h.0) })
    }

    /// The security descriptor every instance is made with: this user, and no
    /// one else. Without one, Windows lets every account read the pipe. An
    /// AppContainer (Cube's shell sandbox) isn't let in by the user's own entry.
    struct OnlyMe(PSECURITY_DESCRIPTOR);

    // Only read after it is made.
    unsafe impl Send for OnlyMe {}

    impl OnlyMe {
        fn new() -> io::Result<Self> {
            let rule = HSTRING::from(format!("D:P(A;;GA;;;{})", my_sid()?));
            let mut sd = PSECURITY_DESCRIPTOR::default();
            unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(&rule, SDDL_REVISION_1, &mut sd, None)? };
            Ok(Self(sd))
        }
    }

    impl Drop for OnlyMe {
        fn drop(&mut self) {
            unsafe { LocalFree(Some(HLOCAL(self.0.0))) };
        }
    }

    /// This user's security id, as text ("S-1-5-21-…").
    fn my_sid() -> io::Result<String> {
        unsafe {
            let mut token = HANDLE::default();
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
            let token = OwnedHandle::from_raw_handle(token.0);
            let mut len = 0;
            // Asks for the size; this call always "fails".
            let _ = GetTokenInformation(raw(&token), TokenUser, None, 0, &mut len);
            // In u64s, so the TOKEN_USER at its start is aligned.
            let mut buf = vec![0u64; (len as usize).div_ceil(8)];
            GetTokenInformation(raw(&token), TokenUser, Some(buf.as_mut_ptr().cast()), len, &mut len)?;
            let user = &*buf.as_ptr().cast::<TOKEN_USER>();
            let mut text = PWSTR::null();
            ConvertSidToStringSidW(user.User.Sid, &mut text)?;
            let sid = text.to_string();
            LocalFree(Some(HLOCAL(text.0.cast())));
            sid.map_err(io::Error::other)
        }
    }

    /// One more place for a client to connect to.
    fn instance(path: &Path, only_me: &OnlyMe, first: bool) -> io::Result<OwnedHandle> {
        let mut open = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
        if first {
            open |= FILE_FLAG_FIRST_PIPE_INSTANCE;
        }
        let mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
        let sa = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: only_me.0.0, bInheritHandle: false.into() };
        let h = unsafe { CreateNamedPipeW(&HSTRING::from(path), open, mode, PIPE_UNLIMITED_INSTANCES, BUFFER, BUFFER, 0, Some(&sa)) };
        if h == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { OwnedHandle::from_raw_handle(h.0) })
    }

    /// An operation Windows is still working on. `over` must stay where it is
    /// until it ends, so dropping this cancels it and waits for that.
    struct Pending {
        pipe: Arc<OwnedHandle>,
        over: Box<OVERLAPPED>,
        done: OwnedHandle,
        ended: bool,
    }

    // Windows writes to `over` from any thread; this only reads it once it's done.
    unsafe impl Send for Pending {}

    impl Pending {
        fn new(pipe: &Arc<OwnedHandle>) -> io::Result<Self> {
            let done = event()?;
            Ok(Self { pipe: pipe.clone(), over: Box::new(OVERLAPPED { hEvent: raw(&done), ..Default::default() }), done, ended: true })
        }

        /// Start it: `f` makes the call. An operation that fails at once has ended.
        fn start(&mut self, f: impl FnOnce(HANDLE, *mut OVERLAPPED) -> windows::core::Result<()>) -> windows::core::Result<()> {
            self.ended = false;
            match f(raw(&self.pipe), &mut *self.over) {
                Err(e) if e.code() != ERROR_IO_PENDING.to_hresult() => {
                    self.ended = true;
                    Err(e)
                }
                _ => Ok(()),
            }
        }

        /// Whether it ended within `ms`.
        fn wait(&self, ms: u32) -> io::Result<bool> {
            match unsafe { WaitForSingleObject(raw(&self.done), ms) } {
                WAIT_OBJECT_0 => Ok(true),
                WAIT_TIMEOUT => Ok(false),
                _ => Err(io::Error::last_os_error()),
            }
        }

        /// The bytes it moved, once it has ended (waits for that).
        fn result(&mut self) -> windows::core::Result<usize> {
            let mut n = 0;
            let r = unsafe { GetOverlappedResult(raw(&self.pipe), &*self.over, &mut n, true) };
            self.ended = true;
            r.map(|()| n as usize)
        }
    }

    impl Drop for Pending {
        fn drop(&mut self) {
            if !self.ended {
                unsafe { _ = CancelIoEx(raw(&self.pipe), Some(&*self.over)) };
                let _ = self.result();
            }
        }
    }

    pub struct Listener {
        path: PathBuf,
        only_me: OnlyMe,
        /// The instance the next client gets, and the wait for that client.
        next: Pending,
    }

    /// A pipe has no file: it goes with its last handle.
    pub struct Bound;

    pub fn bind(path: &Path) -> Result<(Listener, Bound), BindError> {
        let only_me = OnlyMe::new()?;
        // Windows says "access denied" when the name is taken.
        let first = instance(path, &only_me, true).map_err(|e| match e.raw_os_error() {
            Some(c) if c == ERROR_ACCESS_DENIED.0 as i32 => BindError::Taken,
            _ => BindError::Io(e),
        })?;
        Ok((Listener { path: path.into(), only_me, next: listen(first)? }, Bound))
    }

    /// Start waiting for a client on this instance.
    fn listen(pipe: OwnedHandle) -> io::Result<Pending> {
        let pipe = Arc::new(pipe);
        let mut p = Pending::new(&pipe)?;
        loop {
            match p.start(|h, over| unsafe { ConnectNamedPipe(h, Some(over)) }) {
                Ok(()) => return Ok(p),
                // One came before we asked: there is nothing to wait for.
                Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => {
                    unsafe { SetEvent(raw(&p.done))? };
                    return Ok(p);
                }
                // One came and went.
                Err(e) if e.code() == ERROR_NO_DATA.to_hresult() => unsafe { DisconnectNamedPipe(raw(&pipe))? },
                Err(e) => return Err(e.into()),
            }
        }
    }

    impl Listener {
        /// The next client; None when none came for `ACCEPT_WAIT`, or it left.
        pub fn accept(&mut self) -> io::Result<Option<Stream>> {
            if !self.next.wait(ACCEPT_WAIT.as_millis() as u32)? {
                return Ok(None);
            }
            // The next instance first: were none left, a client would find no
            // pipe at all, and another Cube could take the name.
            let next = listen(instance(&self.path, &self.only_me, false)?)?;
            let mut came = std::mem::replace(&mut self.next, next);
            if !came.ended {
                came.result()?;
            }
            Ok(Some(Stream { pipe: came.pipe.clone() }))
        }
    }

    /// A connection. Both ends of a pipe read and write the same way, so the
    /// tests' client is one too.
    pub struct Stream {
        pipe: Arc<OwnedHandle>,
    }

    impl Stream {
        /// The same connection, for another thread.
        pub fn another(&self) -> io::Result<Self> {
            Ok(Self { pipe: self.pipe.clone() })
        }

        /// End the connection, whoever is reading or writing.
        pub fn close(&self) {
            unsafe {
                let _ = DisconnectNamedPipe(raw(&self.pipe));
                let _ = CancelIoEx(raw(&self.pipe), None);
            }
        }

        /// The process at the other end.
        pub fn peer_pid(&self) -> Option<i32> {
            let mut pid = 0;
            unsafe { GetNamedPipeClientProcessId(raw(&self.pipe), &mut pid) }.ok()?;
            i32::try_from(pid).ok().filter(|p| *p > 0)
        }
    }

    impl Read for Stream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let mut p = Pending::new(&self.pipe)?;
            let gone = |e: &windows::core::Error| [ERROR_BROKEN_PIPE, ERROR_PIPE_NOT_CONNECTED].iter().any(|g| e.code() == g.to_hresult());
            let r = p.start(|h, over| unsafe { ReadFile(h, Some(buf), None, Some(over)) }).and_then(|()| p.result());
            match r {
                Ok(n) => Ok(n),
                // The other end left: the end of what it sent.
                Err(e) if gone(&e) => Ok(0),
                Err(e) => Err(e.into()),
            }
        }
    }

    impl Write for Stream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let mut p = Pending::new(&self.pipe)?;
            p.start(|h, over| unsafe { WriteFile(h, Some(buf), None, Some(over)) })?;
            if !p.wait(WRITE_TIMEOUT.as_millis() as u32)? {
                // Dropping `p` cancels it.
                return Err(io::ErrorKind::TimedOut.into());
            }
            Ok(p.result()?)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[cfg(test)]
    pub fn connect(path: &Path) -> io::Result<Stream> {
        use std::os::windows::fs::OpenOptionsExt;
        let mut open = std::fs::OpenOptions::new();
        open.read(true).write(true).custom_flags(FILE_FLAG_OVERLAPPED.0);
        // Busy for a moment, while Cube makes the place for the next client.
        let busy = |e: &io::Error| e.raw_os_error() == Some(windows::Win32::Foundation::ERROR_PIPE_BUSY.0 as i32);
        let f = (0..100).find_map(|_| match open.open(path) {
            Err(e) if busy(&e) => {
                std::thread::sleep(std::time::Duration::from_millis(10));
                None
            }
            r => Some(r),
        });
        Ok(Stream { pipe: Arc::new(f.unwrap_or(Err(io::ErrorKind::TimedOut.into()))?.into()) })
    }
}
