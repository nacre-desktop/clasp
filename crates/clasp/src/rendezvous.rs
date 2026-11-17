// SPDX-License-Identifier: GPL-3.0-only
//! One owner per Wayland display; the only reply is compositor-confirmed readiness.
use smithay_client_toolkit::reexports::calloop::{
    Interest, LoopHandle, Mode, PostAction, generic::Generic,
};
use std::{
    cell::Cell,
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
            net::{UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
const CAP: usize = 16;

pub struct Rendezvous {
    _dir: File,
    _lock: File,
    path: PathBuf,
    listener: Option<UnixListener>,
    callers: Vec<UnixStream>,
    closing: bool,
    peer: Cell<libc::pid_t>,
}
impl Rendezvous {
    pub fn open() -> io::Result<Self> {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").ok_or(io::ErrorKind::InvalidInput)?;
        let display = std::env::var("WAYLAND_DISPLAY").map_err(|_| io::ErrorKind::InvalidInput)?;
        Self::at(Path::new(&runtime), &display)
    }
    fn at(runtime: &Path, display: &str) -> io::Result<Self> {
        // Reject separators rather than mapping distinct display names to one key.
        if display.is_empty()
            || display.len() > 64
            || !display
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            || display == "."
            || display == ".."
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let directory = |path: &Path| {
            OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(path)
        };
        if !runtime.is_absolute() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let root = directory(runtime)?;
        private_directory(&root)?;
        let root_path = PathBuf::from(format!("/proc/self/fd/{}", root.as_raw_fd()));
        let path = root_path.join("clasp");
        match std::fs::DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e),
        }
        let dir = directory(&path)?;
        private_directory(&dir)?;
        let base = PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()));
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(base.join(format!("{display}.lock")))?;
        let mut result = Self {
            _dir: dir,
            _lock: lock,
            path: base.join(format!("{display}.sock")),
            listener: None,
            callers: Vec::new(),
            closing: false,
            peer: Cell::new(0),
        };
        if unsafe { libc::flock(result._lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() != Some(libc::EWOULDBLOCK) {
                return Err(e);
            }
            return Ok(result);
        }
        match std::fs::remove_file(&result.path) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        let listener = UnixListener::bind(&result.path)?;
        // The containing directory already excludes every other UID.
        std::fs::set_permissions(&result.path, std::fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        result.listener = Some(listener);
        Ok(result)
    }
    pub fn is_owner(&self) -> bool {
        self.listener.is_some()
    }
    /// A connection ends an idle dispatch; poll() still accepts and answers it.
    pub fn wake_on_connect<D>(
        &self,
        handle: &LoopHandle<'_, D>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        if let Some(listener) = &self.listener {
            let source = Generic::new(listener.try_clone()?, Interest::READ, Mode::Level);
            handle.insert_source(source, |_, _, _| Ok(PostAction::Continue))?;
        }
        Ok(())
    }
    pub fn wait_or_retry(self, deadline: Instant) -> io::Result<Self> {
        self.retry_with(deadline, Self::open)
    }
    fn retry_with(
        self,
        deadline: Instant,
        open: impl FnOnce() -> io::Result<Self>,
    ) -> io::Result<Self> {
        match self.wait_for(deadline.saturating_duration_since(Instant::now())) {
            Ok(()) => Ok(self),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset
                ) =>
            {
                // Closing a listener resets unaccepted connections. Either
                // disconnect can precede final Wayland teardown. Wait for
                // its flock to disappear before the single ownership retry.
                loop {
                    if unsafe { libc::flock(self._lock.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) }
                        == 0
                    {
                        unsafe {
                            libc::flock(self._lock.as_raw_fd(), libc::LOCK_UN);
                        }
                        break;
                    }
                    // A replacement may win the flock before us. Its socket
                    // credentials distinguish it from the outgoing owner.
                    if let Ok(stream) = connect(&self.path)
                        && credentials(&stream)?.pid != self.peer.get()
                    {
                        break;
                    }
                    if Instant::now() >= deadline {
                        return Err(io::ErrorKind::TimedOut.into());
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                drop(self);
                let next = open()?;
                if !next.is_owner() {
                    next.wait_for(deadline.saturating_duration_since(Instant::now()))?;
                }
                Ok(next)
            }
            Err(e) => Err(e),
        }
    }
    pub fn stop(&mut self) {
        self.closing = true;
        self.callers.clear();
    }
    fn wait_for(&self, budget: Duration) -> io::Result<()> {
        let deadline = Instant::now() + budget;
        let mut stream = loop {
            match connect(&self.path) {
                Ok(s) => break s,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    ) && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(10))
                }
                Err(e) => return Err(e),
            }
        };
        let cred = credentials(&stream)?;
        self.peer.set(cred.pid);
        let remaining = || {
            deadline
                .checked_duration_since(Instant::now())
                .filter(|d| !d.is_zero())
                .ok_or(io::ErrorKind::TimedOut)
        };
        stream.set_read_timeout(Some(remaining()?))?;
        let mut byte = [0];
        stream.read_exact(&mut byte)?;
        if byte != *b"L" {
            return Err(io::ErrorKind::InvalidData.into());
        }
        // The protocol is exactly one byte followed by close, never a status stream.
        stream.set_read_timeout(Some(remaining()?))?;
        if stream.read(&mut byte)? != 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }
    pub fn poll(&mut self, locked: bool) {
        let Some(listener) = &self.listener else {
            return;
        };
        // Bound both work per tick and retained clients. No caller can block rendering.
        for _ in 0..CAP {
            let Ok((stream, _)) = listener.accept() else {
                break;
            };
            if !self.closing && self.callers.len() < CAP && stream.set_nonblocking(true).is_ok() {
                self.callers.push(stream);
            }
        }
        self.callers.retain_mut(|stream| {
            if locked {
                let _ = stream.write_all(b"L");
                return false;
            }
            matches!(stream.read(&mut [0]), Err(e) if e.kind() == io::ErrorKind::WouldBlock)
        });
    }
}
fn credentials(stream: &UnixStream) -> io::Result<libc::ucred> {
    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
    let mut size = std::mem::size_of_val(&cred) as libc::socklen_t;
    if unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut size,
        )
    } != 0
        || cred.uid != unsafe { libc::getuid() }
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(cred)
}

fn private_directory(dir: &File) -> io::Result<()> {
    let meta = dir.metadata()?;
    if meta.uid() != unsafe { libc::getuid() } || meta.mode() & 0o7777 != 0o700 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

// UnixStream::connect can block on a full listen backlog. Never let that evade
// the caller's deadline: retry nonblocking connects within wait_for's budget.
fn connect(path: &Path) -> io::Result<UnixStream> {
    use std::os::unix::ffi::OsStrExt;
    let bytes = path.as_os_str().as_bytes();
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    if bytes.len() >= address.sun_path.len() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    address.sun_family = libc::AF_UNIX as _;
    for (out, byte) in address.sun_path.iter_mut().zip(bytes) {
        *out = *byte as _;
    }
    let fd = unsafe {
        libc::socket(
            libc::AF_UNIX,
            libc::SOCK_STREAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
            0,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let stream = unsafe { UnixStream::from_raw_fd(fd) };
    if unsafe {
        libc::connect(
            fd,
            (&address as *const libc::sockaddr_un).cast(),
            std::mem::size_of_val(&address) as _,
        )
    } != 0
    {
        let error = io::Error::last_os_error();
        return Err(if error.kind() == io::ErrorKind::WouldBlock {
            io::ErrorKind::ConnectionRefused.into()
        } else {
            error
        });
    }
    stream.set_nonblocking(false)?;
    Ok(stream)
}

impl Drop for Rendezvous {
    fn drop(&mut self) {
        if self.is_owner() {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Runtime(PathBuf);
    impl Runtime {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "clasp-rendezvous-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&path)
                .unwrap();
            Self(path)
        }
        fn open(&self) -> Rendezvous {
            Rendezvous::at(&self.0, "wayland-1").unwrap()
        }
    }
    impl Drop for Runtime {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }
    /// A waiting caller that retries ownership once the current owner goes away.
    fn retrying_caller(runtime: &Runtime) -> std::thread::JoinHandle<io::Result<Rendezvous>> {
        let caller = runtime.open();
        let path = runtime.0.clone();
        std::thread::spawn(move || {
            caller.retry_with(Instant::now() + Duration::from_secs(2), || {
                Rendezvous::at(&path, "wayland-1")
            })
        })
    }
    /// The retrying caller owns the display and answers a late caller only once locked.
    fn assert_took_over(waiter: std::thread::JoinHandle<io::Result<Rendezvous>>) {
        let mut replacement = waiter.join().unwrap().unwrap();
        assert!(replacement.is_owner());
        let mut late = UnixStream::connect(&replacement.path).unwrap();
        late.set_nonblocking(true).unwrap();
        replacement.poll(false);
        assert_eq!(
            late.read(&mut [0]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        replacement.poll(true);
        let mut byte = [0];
        late.read_exact(&mut byte).unwrap();
        assert_eq!(byte, *b"L");
    }
    #[test]
    fn real_socket_reply_eof_garbage_and_timeout() {
        for (reply, delay) in [
            (Some(b'L'), 0),
            (Some(b'L'), 30),
            (None, 0),
            (Some(b'X'), 0),
            (None, 150),
        ] {
            let runtime = Runtime::new();
            let mut owner = runtime.open();
            let caller = runtime.open();
            assert!(!caller.is_owner());
            let listener = owner.listener.take().unwrap();
            listener.set_nonblocking(false).unwrap();
            let server = std::thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                std::thread::sleep(Duration::from_millis(delay));
                if let Some(byte) = reply {
                    let _ = socket.write_all(&[byte]);
                }
            });
            assert_eq!(
                caller.wait_for(Duration::from_millis(100)).is_ok(),
                reply == Some(b'L')
            );
            server.join().unwrap();
        }
    }
    #[test]
    fn owner_exit_and_unlock_retry_ownership_without_reporting_ready() {
        for unlocking in [false, true] {
            let runtime = Runtime::new();
            let mut owner = runtime.open();
            let waiter = retrying_caller(&runtime);
            let deadline = Instant::now() + Duration::from_secs(1);
            while owner.callers.is_empty() {
                owner.poll(false);
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            if unlocking {
                owner.stop();
                owner.poll(true); // An unlock decision permanently disables replies.
                assert!(!waiter.is_finished());
            }
            drop(owner);
            assert_took_over(waiter);
        }
    }
    #[test]
    fn unaccepted_connection_retries_owner_exit_without_readiness() {
        let runtime = Runtime::new();
        let owner = runtime.open();
        let waiter = retrying_caller(&runtime);
        // Observe a queued connection without accepting it: listener close
        // produces ECONNRESET, whereas closing an accepted stream gives EOF.
        let mut pending = libc::pollfd {
            fd: owner.listener.as_ref().unwrap().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        assert_eq!(unsafe { libc::poll(&mut pending, 1, 1000) }, 1);
        assert_ne!(pending.revents & libc::POLLIN, 0);
        drop(owner);
        assert_took_over(waiter);
    }
    #[test]
    fn stop_closes_pending_and_late_callers_without_readiness() {
        let runtime = Runtime::new();
        let mut owner = runtime.open();
        let mut pending = UnixStream::connect(&owner.path).unwrap();
        owner.poll(false);
        owner.stop();
        assert_eq!(pending.read(&mut [0]).unwrap(), 0);
        let mut late = UnixStream::connect(&owner.path).unwrap();
        owner.poll(true);
        assert_eq!(late.read(&mut [0]).unwrap(), 0);
    }
    #[test]
    fn full_backlog_still_times_out() {
        let runtime = Runtime::new();
        let owner = runtime.open();
        let caller = runtime.open();
        // Set this test listener's backlog explicitly; SOMAXCONN varies by host.
        assert_eq!(
            unsafe { libc::listen(owner.listener.as_ref().unwrap().as_raw_fd(), 1) },
            0
        );
        let mut streams = Vec::new();
        while let Ok(stream) = connect(&owner.path) {
            streams.push(stream);
            assert!(streams.len() < 4);
        }
        let start = Instant::now();
        assert!(caller.wait_for(Duration::from_millis(50)).is_err());
        assert!(start.elapsed() < Duration::from_secs(1));
    }
    #[test]
    fn stale_socket_is_replaced_only_with_free_flock() {
        let runtime = Runtime::new();
        let mut owner = runtime.open();
        let path = runtime.0.join("clasp/wayland-1.sock");
        let stale = owner.listener.take().unwrap();
        drop(stale);
        drop(owner);
        assert!(path.exists());
        // Parallel tests spawn children: fork can briefly retain a CLOEXEC fd
        // until exec, so wait for those inherited references to close as well.
        let deadline = Instant::now() + Duration::from_secs(1);
        let owner = loop {
            let candidate = runtime.open();
            if candidate.is_owner() {
                break candidate;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        };
        drop(owner);
        assert!(!path.exists());
    }
    #[test]
    fn unsafe_display_directory_mode_owner_and_symlink_refused() {
        let runtime = Runtime::new();
        for display in ["", "..", "../wayland-1", "/run/wayland-1", "a/b"] {
            assert!(Rendezvous::at(&runtime.0, display).is_err());
        }
        drop(runtime.open());
        let path = runtime.0.join("clasp");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(Rendezvous::at(&runtime.0, "wayland-1").is_err());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        if unsafe { libc::getuid() } == 0 {
            use std::os::unix::ffi::OsStrExt;
            let cpath = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
            assert_eq!(unsafe { libc::chown(cpath.as_ptr(), 1, 1) }, 0);
            assert!(Rendezvous::at(&runtime.0, "wayland-1").is_err());
            assert_eq!(unsafe { libc::chown(cpath.as_ptr(), 0, 0) }, 0);
        }
        std::fs::remove_dir_all(&path).unwrap();
        std::os::unix::fs::symlink(&runtime.0, &path).unwrap();
        assert!(Rendezvous::at(&runtime.0, "wayland-1").is_err());
    }
    #[test]
    fn connection_wakes_an_idle_loop_and_gets_ready_once_locked() {
        use smithay_client_toolkit::reexports::calloop::EventLoop;
        let runtime = Runtime::new();
        let mut owner = runtime.open();
        let mut event_loop: EventLoop<()> = EventLoop::try_new().unwrap();
        owner.wake_on_connect(&event_loop.handle()).unwrap();
        let path = owner.path.clone();
        let caller = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            let mut byte = [0];
            UnixStream::connect(path)
                .unwrap()
                .read_exact(&mut byte)
                .unwrap();
            byte
        });
        // lock::run's iteration while locked: dispatch, then poll.
        let start = Instant::now();
        event_loop
            .dispatch(Duration::from_secs(10), &mut ())
            .unwrap();
        owner.poll(true);
        assert!(start.elapsed() < Duration::from_secs(1));
        assert_eq!(caller.join().unwrap(), *b"L");
        // Accepted, so the level-triggered source sleeps again.
        let start = Instant::now();
        event_loop
            .dispatch(Duration::from_millis(100), &mut ())
            .unwrap();
        assert!(start.elapsed() >= Duration::from_millis(90));
    }
    #[test]
    fn connections_are_capped_and_only_locked_gets_reply() {
        let runtime = Runtime::new();
        let mut owner = runtime.open();
        let mut streams: Vec<_> = (0..CAP + 1)
            .map(|_| UnixStream::connect(&owner.path).unwrap())
            .collect();
        for stream in &streams {
            stream.set_nonblocking(true).unwrap();
        }
        owner.poll(false);
        owner.poll(false);
        assert_eq!(owner.callers.len(), CAP);
        let mut byte = [0];
        for stream in &mut streams[..CAP] {
            assert_eq!(
                stream.read(&mut byte).unwrap_err().kind(),
                io::ErrorKind::WouldBlock
            );
        }
        assert_eq!(streams[CAP].read(&mut byte).unwrap(), 0);
        owner.poll(true);
        for stream in &mut streams[..CAP] {
            stream.read_exact(&mut byte).unwrap();
            assert_eq!(byte, *b"L");
        }
        let mut late = UnixStream::connect(&owner.path).unwrap();
        owner.poll(true);
        late.read_exact(&mut byte).unwrap();
        assert_eq!(byte, *b"L");
        assert!(owner.callers.is_empty());
    }
}
