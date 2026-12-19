//! The local-IPC transport.
//!
//! A blocking, thread-per-connection transport with the same surface on every
//! OS: a [`CtlListener`] that `accept()`s [`CtlStream`]s (server), and
//! [`connect`] (client). No tokio — the server runs an accept thread + a
//! reader/writer thread per connection, matching kettle's thread-based model.
//!
//! - **Unix:** a `UnixListener` at a filesystem path, mode `0600`.
//! - **Windows:** a byte-mode named pipe (`\\.\pipe\kettle-ctl-<pid>`) created
//!   with `CreateNamedPipeW` (protected owner/SYSTEM/admin DACL) and
//!   `PIPE_UNLIMITED_INSTANCES`. Both accepted server handles and client
//!   handles use overlapped I/O so blocked writes can honor deadlines and
//!   cancellation.
//!
//! Hand-rolled over the `interprocess` crate (supply-chain leanness; the needed
//! subset is small and matches the windows-sys precedent in the bin crate).

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[cfg(unix)]
#[doc(hidden)]
pub struct UnixStream {
    stream: std::os::unix::net::UnixStream,
    write_gate: std::sync::Arc<std::sync::Mutex<()>>,
}

#[cfg(unix)]
impl UnixStream {
    fn new(stream: std::os::unix::net::UnixStream) -> io::Result<Self> {
        // Keep the shared open-file description nonblocking for its entire
        // lifetime. Read/Write below restore blocking semantics in userspace;
        // unlike a temporary fcntl toggle, a clone can never observe a
        // transient mode change.
        stream.set_nonblocking(true)?;
        Ok(Self {
            stream,
            write_gate: std::sync::Arc::new(std::sync::Mutex::new(())),
        })
    }

    fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            stream: self.stream.try_clone()?,
            write_gate: self.write_gate.clone(),
        })
    }
}

#[cfg(windows)]
struct ServerInstance(std::sync::Arc<std::sync::Mutex<usize>>);

#[cfg(windows)]
impl ServerInstance {
    fn acquire(live: &std::sync::Arc<std::sync::Mutex<usize>>) -> std::sync::Arc<Self> {
        let guard = std::sync::Arc::new(Self(std::sync::Arc::clone(live)));
        *live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) += 1;
        guard
    }
}

#[cfg(windows)]
#[doc(hidden)]
pub struct WindowsStream {
    server_instance: Option<std::sync::Arc<ServerInstance>>,
    file: std::mem::ManuallyDrop<std::fs::File>,
    server_end: bool,
}

#[cfg(windows)]
impl Drop for WindowsStream {
    fn drop(&mut self) {
        if let Some(instance) = self.server_instance.take() {
            let live_count = std::sync::Arc::clone(&instance.0);
            let mut live = live_count
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // Close the pipe handle under the count lock so `CtlListener::accept`
            // cannot observe `*live == 0` while the handle is still open or
            // `*live > 0` after the final handle closes.
            // SAFETY: `self.file` is never accessed again after `drop`.
            unsafe { std::mem::ManuallyDrop::drop(&mut self.file) };
            if std::sync::Arc::into_inner(instance).is_some() {
                *live -= 1;
            }
        } else {
            // SAFETY: `self.file` is never accessed again after `drop`.
            unsafe { std::mem::ManuallyDrop::drop(&mut self.file) };
        }
    }
}

/// Client-connect retry policy shared by both platform `connect` impls so they
/// stay in lockstep. A missing endpoint (`NotFound`) means a dead server and is
/// never retried. Transient failures (the server is mid-accept or swapping
/// instances) get `CONNECT_RETRIES` attempts, `CONNECT_BACKOFF` apart, so the
/// worst case is about `CONNECT_RETRIES * CONNECT_BACKOFF` before giving up.
const CONNECT_RETRIES: u32 = 50;
const CONNECT_BACKOFF: std::time::Duration = std::time::Duration::from_millis(20);

/// One accepted connection — a bidirectional byte stream. `Read`/`Write` go to
/// the peer; [`try_clone`](CtlStream::try_clone) splits read/write across the
/// per-connection reader + writer threads.
pub enum CtlStream {
    #[cfg(unix)]
    Unix(UnixStream),
    #[cfg(windows)]
    Windows(WindowsStream),
}

impl Read for CtlStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            #[cfg(unix)]
            CtlStream::Unix(stream) => unix_blocking_read(&stream.stream, buf),
            #[cfg(windows)]
            CtlStream::Windows(stream) => windows_io::read(&stream.file, buf),
        }
    }
}

impl Write for CtlStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            #[cfg(unix)]
            CtlStream::Unix(stream) => {
                let _gate = stream
                    .write_gate
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                unix_blocking_write(&stream.stream, buf)
            }
            #[cfg(windows)]
            CtlStream::Windows(stream) => windows_io::write(&stream.file, buf, None, None),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            #[cfg(unix)]
            CtlStream::Unix(stream) => {
                let mut socket = &stream.stream;
                socket.flush()
            }
            #[cfg(windows)]
            CtlStream::Windows(_) => {
                // A named pipe is a byte stream, not durable storage.
                // FlushFileBuffers on its server end waits until the client
                // drains every buffered byte, bypassing all write deadlines.
                Ok(())
            }
        }
    }
}

impl CtlStream {
    /// Clone the underlying handle so one half can read while the other writes.
    pub fn try_clone(&self) -> io::Result<CtlStream> {
        match self {
            #[cfg(unix)]
            CtlStream::Unix(s) => Ok(CtlStream::Unix(s.try_clone()?)),
            #[cfg(windows)]
            CtlStream::Windows(stream) => Ok(CtlStream::Windows(WindowsStream {
                server_instance: stream.server_instance.clone(),
                file: std::mem::ManuallyDrop::new(stream.file.try_clone()?),
                server_end: stream.server_end,
            })),
        }
    }

    /// Write an entire protocol frame without allowing a blocked local peer to
    /// outlive the request's deadline. On Windows, both accepted and client
    /// pipe handles use overlapped I/O so cancellation can target the exact
    /// pending operation.
    /// Unix connections are nonblocking for their entire lifetime, with
    /// blocking-compatible `Read`/`Write` wrappers for ordinary callers. A
    /// connection-wide gate keeps complete bounded writes serialized across
    /// [`try_clone`](CtlStream::try_clone) siblings without toggling flags on
    /// their shared open-file description. This retains the fd-level
    /// nonblocking behavior macOS AF_UNIX requires.
    pub fn write_all_until(
        &mut self,
        buf: &[u8],
        deadline: Instant,
        cancelled: Option<&AtomicBool>,
    ) -> io::Result<()> {
        self.write_all_until_counted(buf, deadline, cancelled).1
    }

    /// [`write_all_until`](CtlStream::write_all_until), also reporting how many
    /// bytes reached the peer on success. On failure, the count is a
    /// conservative upper bound on bytes that may have reached the peer;
    /// zero guarantees that this frame never touched the wire.
    ///
    /// A caller that must know whether an exchange *started* cannot infer it
    /// from the error: a deadline or a cancellation can land before the first
    /// byte goes out, in which case the peer never learned of the request at
    /// all and the connection is still in step.
    pub fn write_all_until_counted(
        &mut self,
        mut buf: &[u8],
        deadline: Instant,
        cancelled: Option<&AtomicBool>,
    ) -> (usize, io::Result<()>) {
        let mut written_total = 0usize;
        #[cfg(unix)]
        let write_gate = {
            let CtlStream::Unix(stream) = &*self;
            stream.write_gate.clone()
        };
        #[cfg(unix)]
        let write_guard = match lock_write_gate_until(&write_gate, deadline, cancelled) {
            Ok(guard) => guard,
            // The gate was never taken, so this frame put nothing on the wire.
            Err(error) => return (0, Err(error)),
        };

        let result = (|| {
            while !buf.is_empty() {
                check_write_state(deadline, cancelled)?;
                let written = match self {
                    #[cfg(unix)]
                    CtlStream::Unix(stream) => {
                        use std::os::fd::AsRawFd as _;

                        loop {
                            let flags = libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL;
                            // SAFETY: the stream owns this fd and `buf` is readable
                            // for its full length during the call.
                            let result = unsafe {
                                libc::send(
                                    stream.stream.as_raw_fd(),
                                    buf.as_ptr().cast(),
                                    buf.len(),
                                    flags,
                                )
                            };
                            if result >= 0 {
                                break result as usize;
                            }
                            let error = io::Error::last_os_error();
                            match error.kind() {
                                io::ErrorKind::Interrupted => continue,
                                io::ErrorKind::WouldBlock => {
                                    wait_unix_writable(&stream.stream, deadline, cancelled)?;
                                }
                                _ => return Err(error),
                            }
                        }
                    }
                    #[cfg(windows)]
                    CtlStream::Windows(stream) => {
                        match windows_io::write(&stream.file, buf, Some(deadline), cancelled) {
                            Ok(written) => written,
                            Err(error) => {
                                // A failed pending pipe write may have delivered
                                // bytes before cancellation. Only a successful
                                // completion proves its exact byte count.
                                written_total += buf.len().min(u32::MAX as usize);
                                return Err(error);
                            }
                        }
                    }
                };
                if written == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "failed to write the control frame",
                    ));
                }
                written_total += written;
                buf = &buf[written..];
            }
            Ok(())
        })();

        #[cfg(unix)]
        drop(write_guard);
        (written_total, result)
    }

    /// Wait until at least one byte can be read, the peer closes, or `timeout`
    /// elapses. This is deliberately a readiness primitive rather than a
    /// socket read timeout: the Windows transport is a named-pipe `File`, and
    /// both client implementations need the same bounded-frame behavior.
    pub fn wait_readable(&self, timeout: std::time::Duration) -> io::Result<bool> {
        match self {
            #[cfg(unix)]
            CtlStream::Unix(stream) => {
                use std::os::fd::AsRawFd as _;

                let started = std::time::Instant::now();
                loop {
                    let remaining = timeout.saturating_sub(started.elapsed());
                    let millis = remaining
                        .as_millis()
                        .saturating_add(u128::from(remaining.subsec_nanos() > 0))
                        .min(i32::MAX as u128) as i32;
                    let mut poll_fd = libc::pollfd {
                        fd: stream.stream.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    // SAFETY: `poll_fd` is a valid one-element poll array and
                    // the stream owns its fd for the duration of the call.
                    let result = unsafe { libc::poll(&mut poll_fd, 1, millis) };
                    if result > 0 {
                        return Ok(true);
                    }
                    if result == 0 {
                        return Ok(false);
                    }
                    let error = io::Error::last_os_error();
                    if error.kind() != io::ErrorKind::Interrupted {
                        return Err(error);
                    }
                    if started.elapsed() >= timeout {
                        return Ok(false);
                    }
                }
            }
            #[cfg(windows)]
            CtlStream::Windows(stream) => {
                use std::os::windows::io::AsRawHandle as _;

                let deadline = std::time::Instant::now() + timeout;
                loop {
                    let mut available = 0u32;
                    // SAFETY: the file owns a valid named-pipe handle; the
                    // null buffer form queries available bytes without reading.
                    let ok = unsafe {
                        windows_sys::Win32::System::Pipes::PeekNamedPipe(
                            stream.file.as_raw_handle() as _,
                            std::ptr::null_mut(),
                            0,
                            std::ptr::null_mut(),
                            &mut available,
                            std::ptr::null_mut(),
                        )
                    };
                    if ok == 0 {
                        let error = io::Error::last_os_error();
                        return if windows_io::peer_closed(&error) {
                            Ok(true)
                        } else {
                            Err(error)
                        };
                    }
                    if available > 0 {
                        return Ok(true);
                    }
                    let now = std::time::Instant::now();
                    if now >= deadline {
                        return Ok(false);
                    }
                    std::thread::sleep(
                        deadline
                            .saturating_duration_since(now)
                            .min(std::time::Duration::from_millis(10)),
                    );
                }
            }
        }
    }

    /// Verify that the local transport peer has the same effective user as this
    /// process. Filesystem permissions (Unix mode bits) or the pipe DACL remain
    /// the first boundary. Peer credentials close the race where a socket path is
    /// inherited by or passed to another local account. They also close the gap
    /// left by the protected Windows pipe DACL, which admits the whole
    /// Builtin-Administrators group for recovery, not only the process owner.
    ///
    /// On Windows, the accepted side resolves the connected client's PID at the
    /// kernel level and compares primary-token user SIDs. The client side reads
    /// the pipe object's owner SID before any protocol bytes are sent. Pipe
    /// instances are created with this process's exact token-user SID as owner,
    /// even from an elevated process, where Windows would otherwise default the
    /// owner to the Administrators group.
    pub fn peer_is_same_user(&self) -> io::Result<bool> {
        match self {
            #[cfg(any(target_os = "linux", target_os = "android"))]
            CtlStream::Unix(stream) => {
                use std::os::fd::AsRawFd as _;
                // SAFETY: ucred contains only integer fields, so an all-zero value is valid.
                let mut credentials: libc::ucred = unsafe { std::mem::zeroed() };
                let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
                // SAFETY: `credentials` and `len` are valid writable buffers and
                // the stream fd remains alive for the duration of the call.
                let rc = unsafe {
                    libc::getsockopt(
                        stream.stream.as_raw_fd(),
                        libc::SOL_SOCKET,
                        libc::SO_PEERCRED,
                        std::ptr::addr_of_mut!(credentials).cast(),
                        &mut len,
                    )
                };
                if rc != 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(credentials.uid == rustix::process::geteuid().as_raw())
            }
            #[cfg(any(
                target_os = "macos",
                target_os = "freebsd",
                target_os = "openbsd",
                target_os = "netbsd",
                target_os = "dragonfly"
            ))]
            CtlStream::Unix(stream) => {
                use std::os::fd::AsRawFd as _;
                let mut uid: libc::uid_t = 0;
                let mut gid: libc::gid_t = 0;
                // SAFETY: uid/gid are valid output pointers and the stream fd
                // remains alive for the call.
                let rc = unsafe { libc::getpeereid(stream.stream.as_raw_fd(), &mut uid, &mut gid) };
                if rc != 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(uid == rustix::process::geteuid().as_raw())
            }
            #[cfg(all(
                unix,
                not(any(
                    target_os = "linux",
                    target_os = "android",
                    target_os = "macos",
                    target_os = "freebsd",
                    target_os = "openbsd",
                    target_os = "netbsd",
                    target_os = "dragonfly"
                ))
            ))]
            CtlStream::Unix(_) => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "peer credentials are unavailable on this Unix target",
            )),
            #[cfg(windows)]
            CtlStream::Windows(stream) if stream.server_end => {
                windows_security::client_is_same_user(&stream.file)
            }
            #[cfg(windows)]
            CtlStream::Windows(stream) => {
                windows_security::pipe_owned_by_current_user(&stream.file)
            }
        }
    }

    /// The pid the kernel reports for the other end: the connecting process
    /// for an accepted connection, the server for a client. Linux reports the
    /// process that connected; macOS the last process to use the peer socket;
    /// Windows the process that opened the pipe end. A pid alone names no
    /// process instance, so callers pair it with a start time.
    pub fn peer_pid(&self) -> io::Result<u32> {
        match self {
            #[cfg(unix)]
            CtlStream::Unix(stream) => {
                use std::os::fd::AsRawFd as _;
                let pid = unix_peer_pid(stream.stream.as_raw_fd())?;
                u32::try_from(pid)
                    .ok()
                    .filter(|pid| *pid != 0)
                    .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid peer pid"))
            }
            #[cfg(windows)]
            CtlStream::Windows(stream) => {
                windows_security::pipe_peer_pid(&stream.file, stream.server_end)
            }
        }
    }

    /// Has the peer hung up? Non-destructive and non-blocking (a zero-byte
    /// send on Unix, a peek on Windows). Lets `wait_for`'s poll loop notice a
    /// vanished client instead of pinning one of the MAX_CONNECTIONS slots,
    /// and hammering the UI thread
    /// with probes, for up to the full timeout. This does NOT violate the
    /// one-thread sequential read→write rule: the caller IS the connection
    /// thread, with no other I/O outstanding on the handle. Errs toward "alive"
    /// on anything ambiguous (a false `dead` would cut short a legitimate wait).
    pub fn peer_disconnected(&self) -> bool {
        match self {
            #[cfg(unix)]
            CtlStream::Unix(s) => {
                use std::os::unix::io::AsRawFd;
                // Receive EOF (and macOS POLLHUP) can mean shutdown(Write).
                // A zero-byte send probes the response direction without
                // consuming requests, adding wire bytes, or raising SIGPIPE.
                // SAFETY: the fd is live, and a zero length needs no buffer.
                let n = unsafe {
                    libc::send(
                        s.stream.as_raw_fd(),
                        std::ptr::null(),
                        0,
                        libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
                    )
                };
                if n >= 0 {
                    return false;
                }
                !matches!(
                    io::Error::last_os_error().kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                )
            }
            #[cfg(windows)]
            CtlStream::Windows(stream) => {
                use std::os::windows::io::AsRawHandle;
                let mut avail: u32 = 0;
                // SAFETY: a valid pipe handle we own; a null buffer with zero
                // length is the documented query-only form of PeekNamedPipe.
                let ok = unsafe {
                    windows_sys::Win32::System::Pipes::PeekNamedPipe(
                        stream.file.as_raw_handle() as _,
                        std::ptr::null_mut(),
                        0,
                        std::ptr::null_mut(),
                        &mut avail,
                        std::ptr::null_mut(),
                    )
                };
                if ok != 0 {
                    return false;
                }
                // Only definitive hangup codes count as dead.
                const ERROR_BROKEN_PIPE: u32 = 109;
                const ERROR_PIPE_NOT_CONNECTED: u32 = 233;
                const ERROR_INVALID_HANDLE: u32 = 6;
                matches!(
                    // SAFETY: GetLastError reads only the calling thread's error state.
                    unsafe { windows_sys::Win32::Foundation::GetLastError() },
                    ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED | ERROR_INVALID_HANDLE
                )
            }
        }
    }
}

fn check_write_state(deadline: Instant, cancelled: Option<&AtomicBool>) -> io::Result<()> {
    if cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "control write was cancelled",
        ));
    }
    if Instant::now() >= deadline {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "control write timed out",
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn lock_write_gate_until<'a>(
    gate: &'a std::sync::Mutex<()>,
    deadline: Instant,
    cancelled: Option<&AtomicBool>,
) -> io::Result<std::sync::MutexGuard<'a, ()>> {
    use std::sync::TryLockError;

    loop {
        check_write_state(deadline, cancelled)?;
        match gate.try_lock() {
            Ok(guard) => return Ok(guard),
            Err(TryLockError::Poisoned(error)) => return Ok(error.into_inner()),
            Err(TryLockError::WouldBlock) => {
                // Concurrent complete-frame writes are rare. A short bounded
                // sleep avoids a hot spin while preserving the caller's
                // deadline and prompt cancellation semantics.
                let remaining = deadline.saturating_duration_since(Instant::now());
                std::thread::sleep(remaining.min(Duration::from_millis(1)));
            }
        }
    }
}

#[cfg(unix)]
fn unix_blocking_read(
    stream: &std::os::unix::net::UnixStream,
    buf: &mut [u8],
) -> io::Result<usize> {
    if buf.is_empty() {
        return Ok(0);
    }
    loop {
        let mut socket = stream;
        match socket.read(buf) {
            Ok(read) => return Ok(read),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                wait_unix_event(stream, libc::POLLIN)?;
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(unix)]
fn unix_blocking_write(stream: &std::os::unix::net::UnixStream, buf: &[u8]) -> io::Result<usize> {
    if buf.is_empty() {
        return Ok(0);
    }
    loop {
        let mut socket = stream;
        match socket.write(buf) {
            Ok(written) => return Ok(written),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                wait_unix_event(stream, libc::POLLOUT)?;
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(unix)]
fn wait_unix_event(
    stream: &std::os::unix::net::UnixStream,
    events: libc::c_short,
) -> io::Result<()> {
    use std::os::fd::AsRawFd as _;

    loop {
        let mut poll_fd = libc::pollfd {
            fd: stream.as_raw_fd(),
            events,
            revents: 0,
        };
        // SAFETY: `poll_fd` is a valid one-element array and the stream owns
        // its fd for the duration of the call. A negative timeout blocks like
        // the public std::io Read/Write contract these wrappers preserve.
        let result = unsafe { libc::poll(&mut poll_fd, 1, -1) };
        if result > 0 {
            return Ok(());
        }
        if result == 0 {
            continue;
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

#[cfg(unix)]
fn wait_unix_writable(
    stream: &std::os::unix::net::UnixStream,
    deadline: Instant,
    cancelled: Option<&AtomicBool>,
) -> io::Result<()> {
    use std::os::fd::AsRawFd as _;

    loop {
        check_write_state(deadline, cancelled)?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        let wait = if cancelled.is_some() {
            remaining.min(Duration::from_millis(50))
        } else {
            remaining
        };
        let millis = duration_millis_ceil(wait).min(i32::MAX as u128) as i32;
        let mut poll_fd = libc::pollfd {
            fd: stream.as_raw_fd(),
            events: libc::POLLOUT,
            revents: 0,
        };
        // SAFETY: `poll_fd` is a valid one-element array and the stream owns
        // its fd for the duration of the call.
        let result = unsafe { libc::poll(&mut poll_fd, 1, millis) };
        if result > 0 {
            return Ok(());
        }
        if result == 0 {
            continue;
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

fn duration_millis_ceil(duration: Duration) -> u128 {
    duration
        .as_nanos()
        .saturating_add(999_999)
        .saturating_div(1_000_000)
}

#[cfg(windows)]
mod windows_io {
    use super::*;
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_NOT_FOUND,
        ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, HANDLE, WAIT_FAILED, WAIT_OBJECT_0,
        WAIT_TIMEOUT,
    };
    use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows_sys::Win32::System::Pipes::ConnectNamedPipe;
    use windows_sys::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};

    struct Event(HANDLE);

    impl Event {
        fn new() -> io::Result<Self> {
            // SAFETY: null security attributes/name create an unnamed,
            // non-inheritable event owned by this process.
            let handle = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
            if handle.is_null() {
                Err(io::Error::last_os_error())
            } else {
                Ok(Self(handle))
            }
        }
    }

    impl Drop for Event {
        fn drop(&mut self) {
            // SAFETY: Event exclusively owns this valid handle.
            unsafe { CloseHandle(self.0) };
        }
    }

    pub(super) fn connect(handle: HANDLE) -> io::Result<()> {
        let event = Event::new()?;
        let mut overlapped = OVERLAPPED {
            hEvent: event.0,
            ..Default::default()
        };
        // SAFETY: `handle` is an overlapped server pipe and `overlapped` plus
        // its event remain alive through completion.
        let connected = unsafe { ConnectNamedPipe(handle, &mut overlapped) };
        if connected != 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error() {
            // The client won the CreateNamedPipe -> ConnectNamedPipe race.
            Some(code) if code == ERROR_PIPE_CONNECTED as i32 => return Ok(()),
            Some(code) if code == ERROR_IO_PENDING as i32 => {}
            _ => return Err(error),
        }
        // SAFETY: event owns this live event handle throughout the wait.
        match unsafe { WaitForSingleObject(event.0, INFINITE) } {
            WAIT_OBJECT_0 => {
                completed_result(handle, &mut overlapped, false)?;
                Ok(())
            }
            WAIT_FAILED => Err(io::Error::last_os_error()),
            other => Err(io::Error::other(format!(
                "unexpected overlapped connect wait result {other}"
            ))),
        }
    }

    /// Whether a failed [`connect`] means only that its client already left:
    /// the instance then needs DisconnectNamedPipe before it can wait for
    /// another client, and is otherwise sound.
    pub(super) fn client_left(error: &io::Error) -> bool {
        error.raw_os_error().is_some_and(|code| {
            [ERROR_NO_DATA, ERROR_BROKEN_PIPE, ERROR_PIPE_NOT_CONNECTED]
                .iter()
                .any(|&left| code == left as i32)
        })
    }

    pub(super) fn peer_closed(error: &io::Error) -> bool {
        matches!(
            error.raw_os_error(),
            Some(code)
                if code == ERROR_BROKEN_PIPE as i32 || code == ERROR_PIPE_NOT_CONNECTED as i32
        )
    }

    pub(super) fn read(file: &std::fs::File, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let len = buf.len().min(u32::MAX as usize) as u32;
        let result = run(file, None, None, |handle, overlapped| {
            // SAFETY: buffer and OVERLAPPED remain alive until `run` observes
            // completion, including after cancellation.
            unsafe {
                ReadFile(
                    handle,
                    buf.as_mut_ptr(),
                    len,
                    std::ptr::null_mut(),
                    overlapped,
                )
            }
        });
        match result {
            // Named pipes report an orderly peer close as a Win32 error. At
            // the Read boundary this is EOF, matching synchronous File reads
            // and the cross-platform `Read::read` contract.
            Err(error) if peer_closed(&error) => Ok(0),
            result => result,
        }
    }

    pub(super) fn write(
        file: &std::fs::File,
        buf: &[u8],
        deadline: Option<Instant>,
        cancelled: Option<&AtomicBool>,
    ) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let len = buf.len().min(u32::MAX as usize) as u32;
        run(file, deadline, cancelled, |handle, overlapped| {
            // SAFETY: buffer and OVERLAPPED remain alive until `run` observes
            // completion, including after cancellation.
            unsafe { WriteFile(handle, buf.as_ptr(), len, std::ptr::null_mut(), overlapped) }
        })
    }

    fn run(
        file: &std::fs::File,
        deadline: Option<Instant>,
        cancelled: Option<&AtomicBool>,
        start: impl FnOnce(HANDLE, *mut OVERLAPPED) -> i32,
    ) -> io::Result<usize> {
        let event = Event::new()?;
        let mut overlapped = OVERLAPPED {
            hEvent: event.0,
            ..Default::default()
        };
        let handle = file.as_raw_handle() as HANDLE;
        let started = start(handle, &mut overlapped);
        if started == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                return Err(error);
            }
        }

        if started != 0 {
            return completed_result(handle, &mut overlapped, false);
        }

        let stopped = loop {
            let reason = stop_reason(deadline, cancelled);
            if let Some(reason) = reason {
                // A completion can race this cancellation. Either way, wait
                // for the kernel to stop touching OVERLAPPED before it drops.
                // ERROR_NOT_FOUND means the operation already completed.
                // SAFETY: file keeps handle open and overlapped identifies the pending
                // operation; the completion drain below retains its buffers after cancellation.
                let cancelled_ok = unsafe { CancelIoEx(handle, &overlapped) };
                if cancelled_ok == 0 {
                    let error = io::Error::last_os_error();
                    if error.raw_os_error() != Some(ERROR_NOT_FOUND as i32) {
                        break Err(error);
                    }
                }
                break Err(reason);
            }

            let wait_ms = match deadline {
                None if cancelled.is_none() => INFINITE,
                Some(deadline) => duration_millis(
                    deadline
                        .saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(50)),
                ),
                None => 50,
            };
            // SAFETY: event owns this live event handle throughout the wait.
            match unsafe { WaitForSingleObject(event.0, wait_ms) } {
                WAIT_OBJECT_0 => break Ok(()),
                WAIT_TIMEOUT => continue,
                WAIT_FAILED => break Err(io::Error::last_os_error()),
                other => {
                    break Err(io::Error::other(format!(
                        "unexpected overlapped wait result {}",
                        other
                    )));
                }
            }
        };

        if let Err(error) = stopped {
            // Even when waiting itself fails, attempt cancellation and then
            // block until the kernel has stopped referencing `overlapped`.
            // Returning before this drain would leave kernel I/O pointing at
            // stack storage that is about to be freed.
            // SAFETY: file keeps handle open and overlapped stays allocated
            // until the following blocking completion drain returns.
            unsafe { CancelIoEx(handle, &overlapped) };
            return completed_result(handle, &mut overlapped, true).or(Err(error));
        }
        completed_result(handle, &mut overlapped, false)
    }

    fn completed_result(
        handle: HANDLE,
        overlapped: &mut OVERLAPPED,
        wait: bool,
    ) -> io::Result<usize> {
        let mut transferred = 0u32;
        let completed =
            // SAFETY: the handle and OVERLAPPED belong to the active operation;
            // callers keep all referenced buffers alive through this call.
            unsafe { GetOverlappedResult(handle, overlapped, &mut transferred, i32::from(wait)) };
        if completed == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(transferred as usize)
        }
    }

    fn stop_reason(deadline: Option<Instant>, cancelled: Option<&AtomicBool>) -> Option<io::Error> {
        if cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            return Some(io::Error::new(
                io::ErrorKind::Interrupted,
                "control write was cancelled",
            ));
        }
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return Some(io::Error::new(
                io::ErrorKind::TimedOut,
                "control write timed out",
            ));
        }
        None
    }

    #[cfg(test)]
    #[test]
    fn completed_write_survives_cancellation_racing_completion() {
        let endpoint = super::tests::test_endpoint("completed-write-cancel");
        let listener = CtlListener::bind(&endpoint).expect("bind");
        let (release, released) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let mut stream = listener.accept().expect("accept");
            let mut bytes = [0; 5];
            stream.read_exact(&mut bytes).expect("read completed write");
            assert_eq!(&bytes, b"frame");
            released.recv().expect("release peer");
        });
        let CtlStream::Windows(stream) = super::connect(&endpoint).expect("connect");
        let cancelled = AtomicBool::new(false);
        let result = run(
            &stream.file,
            Some(Instant::now() + Duration::from_secs(5)),
            Some(&cancelled),
            |handle, overlapped| {
                // Complete real I/O before letting the wait observe cancellation,
                // reproducing an already-completed ERROR_IO_PENDING operation.
                // SAFETY: handle and overlapped belong to run's active operation;
                // the five-byte static buffer outlives the completion drain below.
                let started = unsafe {
                    WriteFile(
                        handle,
                        b"frame".as_ptr(),
                        5,
                        std::ptr::null_mut(),
                        overlapped,
                    )
                };
                if started == 0 {
                    assert_eq!(
                        io::Error::last_os_error().raw_os_error(),
                        Some(ERROR_IO_PENDING as i32)
                    );
                }
                assert_eq!(
                    // SAFETY: run owns this OVERLAPPED and the buffer is static.
                    completed_result(handle, unsafe { &mut *overlapped }, true).unwrap(),
                    5
                );
                cancelled.store(true, Ordering::Release);
                // SAFETY: SetLastError changes only the calling thread's error state.
                unsafe { windows_sys::Win32::Foundation::SetLastError(ERROR_IO_PENDING) };
                0
            },
        );
        release.send(()).expect("release server");
        server.join().expect("server thread");
        assert_eq!(result.expect("preserve the completed write"), 5);
    }

    fn duration_millis(duration: Duration) -> u32 {
        duration_millis_ceil(duration).clamp(1, u32::MAX as u128) as u32
    }
}

#[cfg(windows)]
mod windows_security {
    use super::*;
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        GetSecurityInfo, SDDL_REVISION_1, SE_KERNEL_OBJECT,
    };
    use windows_sys::Win32::Security::{
        EqualSid, GetTokenInformation, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
        TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::System::Pipes::{
        GetNamedPipeClientProcessId, GetNamedPipeServerProcessId,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    struct OwnedHandle(HANDLE);

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            // SAFETY: this value exclusively owns the valid kernel handle.
            unsafe { CloseHandle(self.0) };
        }
    }

    struct TokenUserSid {
        _buffer: Vec<u64>,
        sid: PSID,
    }

    pub(super) struct LocalSecurityDescriptor(PSECURITY_DESCRIPTOR);

    impl LocalSecurityDescriptor {
        pub(super) fn as_ptr(&self) -> PSECURITY_DESCRIPTOR {
            self.0
        }
    }

    impl Drop for LocalSecurityDescriptor {
        fn drop(&mut self) {
            // SAFETY: Windows allocated this descriptor with LocalAlloc.
            unsafe { LocalFree(self.0.cast()) };
        }
    }

    fn token_user_sid(process: HANDLE) -> io::Result<TokenUserSid> {
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: `process` is a valid process or pseudo-handle and `token` is
        // a valid output pointer.
        if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = OwnedHandle(token);

        let mut len = 0u32;
        // SAFETY: this is the documented size-query form.
        unsafe { GetTokenInformation(token.0, TokenUser, std::ptr::null_mut(), 0, &mut len) };
        if len == 0 {
            return Err(io::Error::last_os_error());
        }
        let words = (len as usize).div_ceil(std::mem::size_of::<u64>());
        let mut buffer = vec![0u64; words];
        // SAFETY: the aligned buffer contains at least `len` writable bytes.
        if unsafe {
            GetTokenInformation(
                token.0,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                len,
                &mut len,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a successful TokenUser query populated a TOKEN_USER header
        // whose SID points into `buffer`, retained by TokenUserSid.
        let sid = unsafe { (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        Ok(TokenUserSid {
            _buffer: buffer,
            sid,
        })
    }

    fn current_user_sid() -> io::Result<TokenUserSid> {
        // SAFETY: GetCurrentProcess returns a valid pseudo-handle.
        token_user_sid(unsafe { GetCurrentProcess() })
    }

    fn process_is_current_user(process: HANDLE) -> io::Result<bool> {
        let peer = token_user_sid(process)?;
        let current = current_user_sid()?;
        // SAFETY: both SID pointers remain anchored in live buffers.
        Ok(unsafe { EqualSid(peer.sid, current.sid) } != 0)
    }

    /// Build a protected named-pipe descriptor whose owner is the exact token
    /// user, not the token's possibly group-valued default owner. This keeps an
    /// elevated Kettle interoperable with its unelevated same-user clients
    /// without making "owned by Administrators" acceptable provenance.
    pub(super) fn pipe_security_descriptor() -> io::Result<LocalSecurityDescriptor> {
        struct LocalString(windows_sys::core::PWSTR);

        impl Drop for LocalString {
            fn drop(&mut self) {
                // SAFETY: ConvertSidToStringSidW allocated this with LocalAlloc.
                unsafe { LocalFree(self.0.cast()) };
            }
        }

        let current = current_user_sid()?;
        let mut sid_string = std::ptr::null_mut();
        // SAFETY: `current.sid` is valid and sid_string is an output pointer.
        if unsafe { ConvertSidToStringSidW(current.sid, &mut sid_string) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let sid_string = LocalString(sid_string);
        // SAFETY: ConvertSidToStringSidW returned a NUL-terminated UTF-16
        // allocation retained by sid_string for the entire scan.
        let len = unsafe {
            let mut len = 0usize;
            while *sid_string.0.add(len) != 0 {
                len += 1;
            }
            len
        };
        // SAFETY: the API returned a NUL-terminated UTF-16 SID string.
        let sid = String::from_utf16(unsafe { std::slice::from_raw_parts(sid_string.0, len) })
            .map_err(io::Error::other)?;
        let sddl = format!("O:{sid}D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;OW)");
        let wide: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: `wide` is NUL-terminated and descriptor is a valid output.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(LocalSecurityDescriptor(descriptor))
    }

    /// The pid at the other end of a connected pipe handle: the client for a
    /// server end, the server for a client end.
    pub(super) fn pipe_peer_pid(file: &std::fs::File, server_end: bool) -> io::Result<u32> {
        let mut pid = 0u32;
        let handle = file.as_raw_handle() as HANDLE;
        // SAFETY: `file` owns a connected named-pipe handle and `pid` is a
        // valid out-parameter for the call.
        let ok = unsafe {
            if server_end {
                GetNamedPipeClientProcessId(handle, &mut pid)
            } else {
                GetNamedPipeServerProcessId(handle, &mut pid)
            }
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        if pid == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid peer pid",
            ));
        }
        Ok(pid)
    }

    pub(super) fn client_is_same_user(file: &std::fs::File) -> io::Result<bool> {
        let client_pid = pipe_peer_pid(file, true)?;
        // SAFETY: the PID came from the pipe kernel object.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, client_pid) };
        if process.is_null() {
            return Err(io::Error::last_os_error());
        }
        let process = OwnedHandle(process);
        process_is_current_user(process.0)
    }

    pub(super) fn pipe_owned_by_current_user(file: &std::fs::File) -> io::Result<bool> {
        let mut owner: PSID = std::ptr::null_mut();
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: the client handle is valid and all output pointers live for
        // the call. Named-pipe security descriptors are kernel-object security.
        let status = unsafe {
            GetSecurityInfo(
                file.as_raw_handle() as HANDLE,
                SE_KERNEL_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &mut owner,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut descriptor,
            )
        };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let descriptor = LocalSecurityDescriptor(descriptor);
        let current = current_user_sid()?;
        // SAFETY: owner points into the retained security descriptor and
        // current retains its token SID buffer; null owner short-circuits.
        let matches = !owner.is_null() && unsafe { EqualSid(owner, current.sid) } != 0;
        drop(descriptor);
        Ok(matches)
    }
}

// ===================== Unix =====================

#[cfg(unix)]
mod imp {
    use super::*;
    use std::ffi::CString;
    use std::fs::File;
    use std::os::fd::AsRawFd as _;
    use std::os::unix::ffi::OsStrExt as _;
    use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _, PermissionsExt};
    use std::os::unix::net::UnixListener;

    /// A server listener bound to `endpoint` (a socket path on Unix).
    pub struct CtlListener {
        inner: UnixListener,
        directory: File,
        name: CString,
    }

    impl CtlListener {
        pub fn bind(endpoint: &str) -> io::Result<Self> {
            let path = std::path::Path::new(endpoint);
            let parent = path
                .parent()
                .filter(|path| !path.as_os_str().is_empty())
                .unwrap_or_else(|| std::path::Path::new("."));
            let name = path.file_name().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "socket path has no filename")
            })?;
            let name = CString::new(name.as_bytes()).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidInput, "socket filename contains NUL")
            })?;
            crate::ensure_owned_dir(parent)?;
            let directory = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(parent)?;
            let metadata = directory.metadata()?;
            if !crate::unix_dir_is_safe_for_endpoint(
                metadata.is_dir(),
                metadata.uid(),
                metadata.mode(),
            ) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "unsafe socket directory",
                ));
            }
            remove_owned_socket(&directory, &name)?;
            let inner = UnixListener::bind(endpoint)?;
            std::fs::set_permissions(endpoint, std::fs::Permissions::from_mode(0o600))?;
            Ok(Self {
                inner,
                directory,
                name,
            })
        }

        pub fn accept(&self) -> io::Result<CtlStream> {
            let (stream, _addr) = self.inner.accept()?;
            Ok(CtlStream::Unix(UnixStream::new(stream)?))
        }
    }

    impl Drop for CtlListener {
        fn drop(&mut self) {
            // Remove the socket file so the registry never points at a dead one.
            let _ = remove_owned_socket(&self.directory, &self.name);
        }
    }

    fn remove_owned_socket(directory: &File, name: &std::ffi::CStr) -> io::Result<()> {
        // Resolve cleanup through the validated directory even if its pathname changes.
        // SAFETY: stat contains only integer fields, which admit all-zero bits.
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: directory stays open, name is NUL-terminated, and stat is
        // an exclusive writable output buffer throughout fstatat.
        if unsafe {
            libc::fstatat(
                directory.as_raw_fd(),
                name.as_ptr(),
                &mut stat,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } != 0
        {
            let error = io::Error::last_os_error();
            return if error.kind() == io::ErrorKind::NotFound {
                Ok(())
            } else {
                Err(error)
            };
        }
        if stat.st_mode & libc::S_IFMT != libc::S_IFSOCK
            || stat.st_uid != rustix::process::geteuid().as_raw()
        {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "endpoint is not an owned socket",
            ));
        }
        // SAFETY: the descriptor and single-component name are valid for this call.
        if unsafe { libc::unlinkat(directory.as_raw_fd(), name.as_ptr(), 0) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Connect a client to `endpoint`. Retry briefly on a transient failure such
    /// as `ConnectionRefused` (the server may be mid-accept or swapping the
    /// socket), like the Windows named-pipe `connect`, so a transient failure
    /// doesn't make `client::discover` give up on a live server. `NotFound` (the
    /// socket file is gone) means a dead server, so bail at once instead of
    /// spending the retry budget.
    pub fn connect(endpoint: &str) -> io::Result<CtlStream> {
        let deadline = Instant::now() + super::CONNECT_RETRIES * super::CONNECT_BACKOFF;
        let mut last = None;
        for _ in 0..super::CONNECT_RETRIES {
            if Instant::now() >= deadline {
                break;
            }
            match connect_once(endpoint, deadline) {
                Ok(s) => return Ok(CtlStream::Unix(super::UnixStream::new(s)?)),
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(e),
                Err(e) if e.kind() == io::ErrorKind::TimedOut => return Err(e),
                Err(e) => {
                    last = Some(e);
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    std::thread::sleep(super::CONNECT_BACKOFF.min(remaining));
                }
            }
        }
        Err(last.unwrap_or_else(|| {
            io::Error::new(io::ErrorKind::TimedOut, "unix socket connect timed out")
        }))
    }

    fn connect_once(
        endpoint: &str,
        deadline: Instant,
    ) -> io::Result<std::os::unix::net::UnixStream> {
        use std::os::fd::{AsRawFd as _, FromRawFd as _};
        use std::os::unix::net::UnixStream;

        // SAFETY: a zeroed sockaddr_un is valid storage for this address.
        let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
        let path = endpoint.as_bytes();
        if path.is_empty() || path.contains(&0) || path.len() >= address.sun_path.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid unix socket path",
            ));
        }
        address.sun_family = libc::AF_UNIX as libc::sa_family_t;
        for (dest, &byte) in address.sun_path.iter_mut().zip(path) {
            *dest = byte as libc::c_char;
        }
        let len =
            (std::mem::offset_of!(libc::sockaddr_un, sun_path) + path.len() + 1) as libc::socklen_t;
        #[cfg(any(
            target_vendor = "apple",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd",
            target_os = "dragonfly"
        ))]
        {
            address.sun_len = len as u8;
        }

        #[cfg(any(target_os = "linux", target_os = "android"))]
        let flags = libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK;
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let flags = 0;
        // SAFETY: socket has no pointer arguments and returns a new owned fd.
        let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM | flags, 0) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fd was just created and ownership is transferred once.
        let stream = unsafe { UnixStream::from_raw_fd(fd) };
        stream.set_nonblocking(true)?;
        // SAFETY: the stream owns this fd; F_SETFD takes an integer flag.
        if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: address contains a bounded, NUL-terminated pathname and
        // remains alive for this call; the socket is already nonblocking.
        if unsafe { libc::connect(stream.as_raw_fd(), std::ptr::addr_of!(address).cast(), len) }
            == 0
        {
            return Ok(stream);
        }
        let error = io::Error::last_os_error();
        // Linux's full-backlog EAGAIN did not start a connection: retry on a
        // fresh socket rather than treating writable readiness as success.
        if error.raw_os_error() != Some(libc::EINPROGRESS) {
            return Err(error);
        }
        wait_unix_writable(&stream, deadline, None)?;
        if let Some(error) = stream.take_error()? {
            return Err(error);
        }
        Ok(stream)
    }
}

// ===================== Windows =====================

#[cfg(windows)]
mod imp {
    use super::*;
    use std::cell::Cell;
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX,
    };
    use windows_sys::Win32::System::Pipes::{
        CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
        PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };

    const PIPE_BUF: u32 = 64 * 1024;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Create one overlapped named-pipe instance for `name_w`. Its exact owner is
    /// the creator's token-user SID, and a protected DACL grants full access to
    /// that owner, SYSTEM, and administrators. `first` adds
    /// `FILE_FLAG_FIRST_PIPE_INSTANCE`, so creating the first instance fails
    /// (ERROR_ACCESS_DENIED) if the name is already taken. This is the squatting
    /// guard. If a malicious local process pre-created the pipe to intercept the
    /// server's clients, `bind` surfaces the error instead of adopting the
    /// attacker-owned instance.
    fn create_instance(name_w: &[u16], first: bool) -> io::Result<HANDLE> {
        let open_mode = PIPE_ACCESS_DUPLEX
            | FILE_FLAG_OVERLAPPED
            | if first {
                FILE_FLAG_FIRST_PIPE_INSTANCE
            } else {
                0
            };
        let descriptor = super::windows_security::pipe_security_descriptor()?;
        let attrs = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.as_ptr(),
            bInheritHandle: 0,
        };
        // SAFETY: `name_w` is a valid NUL-terminated wide string and attrs owns
        // a valid security descriptor for this call. The returned pipe handle
        // is owned by us.
        let h = unsafe {
            CreateNamedPipeW(
                name_w.as_ptr(),
                open_mode,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                PIPE_BUF,
                PIPE_BUF,
                0,
                &attrs,
            )
        };
        if h == INVALID_HANDLE_VALUE || h.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(h)
    }

    /// A server listener owning a pending named-pipe instance. There is always
    /// exactly one instance waiting for `ConnectNamedPipe`, so a client never
    /// races a window where no instance exists. `pending` uses `Cell` for the
    /// single-threaded interior mutability `accept(&self)` needs.
    pub struct CtlListener {
        name_w: Vec<u16>,
        pending: Cell<HANDLE>,
        live_instances: std::sync::Arc<std::sync::Mutex<usize>>,
    }

    // SAFETY: pending is solely owned and Windows pipe handles have no thread
    // affinity. Cell keeps this listener !Sync; accept transfers each connected
    // handle to one File, and Drop closes only the pending instance.
    unsafe impl Send for CtlListener {}

    impl CtlListener {
        pub fn bind(endpoint: &str) -> io::Result<Self> {
            let name_w = wide(endpoint);
            // FIRST instance: fails if the name is squatted (the security guard).
            let pending = create_instance(&name_w, true)?;
            Ok(Self {
                name_w,
                pending: Cell::new(pending),
                live_instances: std::sync::Arc::new(std::sync::Mutex::new(0)),
            })
        }

        pub fn accept(&self) -> io::Result<CtlStream> {
            // Retry-bounded, so clients that keep coming and going cannot
            // hold the accept loop here forever.
            for _ in 0..16 {
                // Ensure a pending instance exists (a prior accept may have left
                // none if creating the next one failed).
                let mut handle = self.pending.get();
                if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                    // Hold the lock across `create_instance` so the final
                    // accepted stream cannot close its handle while `first` is `false`.
                    let live = self
                        .live_instances
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    handle = create_instance(&self.name_w, *live == 0)?;
                    self.pending.set(handle);
                    drop(live);
                }
                // Wait through an explicit OVERLAPPED operation. Passing null
                // here on an overlapped handle can falsely report completion.
                match super::windows_io::connect(handle) {
                    Ok(()) => {}
                    Err(error) if super::windows_io::client_left(&error) => {
                        // Its client came and went before ConnectNamedPipe.
                        // Disconnecting readies the same instance for the
                        // next client, so the name keeps an instance
                        // throughout: a client opening it meanwhile finds it
                        // busy and waits, where a missing name reads as a
                        // dead server.
                        // SAFETY: `handle` is the pending instance this
                        // listener owns.
                        unsafe { DisconnectNamedPipe(handle) };
                        continue;
                    }
                    // Anything else failed here, not at a client: the
                    // instance, and any client on it, stay for the next
                    // accept().
                    Err(error) => return Err(error),
                }
                // Connected. Create the NEXT pending instance; if that fails,
                // STILL return this (valid) client and leave `pending` invalid so
                // the next accept() recreates it, or reports why it cannot —
                // don't abandon a live client.
                match create_instance(&self.name_w, false) {
                    Ok(next) => self.pending.set(next),
                    Err(_) => self.pending.set(INVALID_HANDLE_VALUE),
                }
                // SAFETY: we own `handle` and transfer ownership to the File.
                let file = unsafe { std::fs::File::from_raw_handle(handle as *mut _) };
                let server_instance = ServerInstance::acquire(&self.live_instances);
                return Ok(CtlStream::Windows(WindowsStream {
                    server_instance: Some(server_instance),
                    file: std::mem::ManuallyDrop::new(file),
                    server_end: true,
                }));
            }
            Err(io::Error::other("accept retries exhausted"))
        }
    }

    impl Drop for CtlListener {
        fn drop(&mut self) {
            let h = self.pending.get();
            if h.is_null() || h == INVALID_HANDLE_VALUE {
                return; // no live pending instance (accept left none)
            }
            // SAFETY: the pending handle is one we own and no longer use.
            unsafe {
                CloseHandle(h);
            }
        }
    }

    /// Connect a client to `endpoint` (a `\\.\pipe\…` name). std opens a named
    /// pipe natively; retry briefly on a transient busy while the server swaps
    /// instances. Mirrors the Unix early-out: `NotFound` (the pipe doesn't
    /// exist) is definitive — a dead server — so bail at once rather than
    /// spinning the full retry budget (~1s) per dead registry entry, which
    /// would otherwise make `client::discover` hang scanning stale entries.
    pub fn connect(endpoint: &str) -> io::Result<CtlStream> {
        use std::fs::OpenOptions;
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OVERLAPPED, SECURITY_ANONYMOUS, SECURITY_SQOS_PRESENT,
        };

        let mut last = None;
        for _ in 0..super::CONNECT_RETRIES {
            match OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS)
                .open(endpoint)
            {
                Ok(file) => {
                    return Ok(CtlStream::Windows(WindowsStream {
                        server_instance: None,
                        file: std::mem::ManuallyDrop::new(file),
                        server_end: false,
                    }));
                }
                // A missing pipe = a dead server: no point retrying. (A pipe
                // that exists but is momentarily busy reports ERROR_PIPE_BUSY,
                // not NotFound, and is still retried below.)
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(e),
                Err(e) => {
                    last = Some(e);
                    std::thread::sleep(super::CONNECT_BACKOFF);
                }
            }
        }
        Err(last.unwrap_or_else(|| io::Error::other("pipe connect failed")))
    }
}

pub use imp::CtlListener;

fn authenticate_connected(
    stream: CtlStream,
    verify: impl FnOnce(&CtlStream) -> io::Result<bool>,
) -> io::Result<CtlStream> {
    match verify(&stream)? {
        true => Ok(stream),
        false => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "control endpoint is not owned by the current user",
        )),
    }
}

/// Connect to a local endpoint and authenticate its server before returning a
/// stream to protocol code. Unix compares peer credentials; Windows verifies
/// the pipe object's exact token-user owner SID. No request bytes are sent when
/// this check fails.
pub fn connect(endpoint: &str) -> io::Result<CtlStream> {
    let stream = imp::connect(endpoint)?;
    authenticate_connected(stream, CtlStream::peer_is_same_user)
}

/// The peer pid of a connected Unix socket. Linux reports the process that
/// connected; macOS the last process to use the peer socket.
#[cfg(unix)]
fn unix_peer_pid(fd: std::os::fd::RawFd) -> io::Result<libc::pid_t> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        // SAFETY: ucred contains only integer fields, so an all-zero value is valid.
        let mut credentials: libc::ucred = unsafe { std::mem::zeroed() };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: `credentials` and `len` are valid writable buffers and the
        // caller keeps `fd` open for the duration of the call.
        let rc = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                std::ptr::addr_of_mut!(credentials).cast(),
                &mut len,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        if len as usize != std::mem::size_of::<libc::ucred>() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "short peer credentials",
            ));
        }
        Ok(credentials.pid)
    }
    #[cfg(target_os = "macos")]
    {
        let mut pid: libc::pid_t = 0;
        let mut len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
        // SAFETY: `pid` and `len` are valid writable buffers and the caller
        // keeps `fd` open for the duration of the call.
        let rc = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_LOCAL,
                libc::LOCAL_PEERPID,
                std::ptr::addr_of_mut!(pid).cast(),
                &mut len,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        if len as usize != std::mem::size_of::<libc::pid_t>() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "short peer pid"));
        }
        Ok(pid)
    }
    #[cfg(not(any(target_os = "linux", target_os = "android", target_os = "macos")))]
    {
        let _ = fd;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "peer pids are unavailable on this Unix target",
        ))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::BufRead as _;

    #[cfg(unix)]
    #[test]
    fn rejected_symlink_parent_preserves_endpoint_contents() {
        let root = kettle_test_support::private_tempdir("kettle-ctl-bind-symlink-");
        let target_dir = root.join("target");
        std::fs::create_dir(&target_dir).unwrap();
        let target = target_dir.join("endpoint.sock");
        std::fs::write(&target, b"keep me").unwrap();
        let link = root.join("link");
        std::os::unix::fs::symlink(&target_dir, &link).unwrap();
        assert!(CtlListener::bind(link.join("endpoint.sock").to_str().unwrap()).is_err());
        assert!(
            target.exists(),
            "a rejected bind must not delete through its symlink parent"
        );
        assert_eq!(std::fs::read(target).unwrap(), b"keep me");
    }

    #[cfg(unix)]
    #[test]
    fn binding_preserves_existing_non_socket_entries() {
        let root = kettle_test_support::private_tempdir("kettle-ctl-bind-file-");
        let endpoint = root.join("endpoint.sock");
        std::fs::write(&endpoint, b"keep me").unwrap();
        assert!(CtlListener::bind(endpoint.to_str().unwrap()).is_err());
        assert!(
            endpoint.exists(),
            "binding must preserve a regular file at the endpoint"
        );
        assert_eq!(std::fs::read(endpoint).unwrap(), b"keep me");
    }

    #[cfg(unix)]
    #[test]
    fn a_half_closed_client_receives_a_delayed_response() {
        let (stream, mut peer) = std::os::unix::net::UnixStream::pair().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut ctl = CtlStream::Unix(UnixStream::new(stream).unwrap());
        let request = b"{\"v\":1,\"id\":1,\"method\":\"get_state\"}\n";
        peer.write_all(request).unwrap();
        peer.shutdown(std::net::Shutdown::Write).unwrap();
        let mut bytes = vec![0; request.len()];
        ctl.read_exact(&mut bytes).unwrap();
        assert_eq!(bytes, request);
        for _ in 0..6 {
            assert!(
                !ctl.peer_disconnected(),
                "receive EOF must not discard a pending response"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        let response = b"{\"v\":1,\"id\":1,\"ok\":true}\n";
        ctl.write_all_until(response, Instant::now() + Duration::from_secs(1), None)
            .unwrap();
        let mut bytes = vec![0; response.len()];
        peer.read_exact(&mut bytes).unwrap();
        assert_eq!(bytes, response);
    }

    #[cfg(unix)]
    #[test]
    fn unix_disconnect_is_detected_behind_unread_pipeline() {
        let (stream, mut peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut ctl = CtlStream::Unix(UnixStream::new(stream).unwrap());
        peer.write_all(b"pipelined").unwrap();
        assert!(!ctl.peer_disconnected());
        drop(peer);
        let deadline = Instant::now() + Duration::from_secs(1);
        while !ctl.peer_disconnected() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(ctl.peer_disconnected(), "unread bytes must not mask hangup");
        let mut bytes = [0; 9];
        ctl.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"pipelined", "hangup checks must not consume input");
    }

    #[test]
    fn millisecond_deadlines_round_up_only_sub_millisecond_remainders() {
        assert_eq!(duration_millis_ceil(Duration::ZERO), 0);
        assert_eq!(duration_millis_ceil(Duration::from_nanos(1)), 1);
        assert_eq!(duration_millis_ceil(Duration::from_millis(1)), 1);
        assert_eq!(duration_millis_ceil(Duration::from_micros(1_001)), 2);
        assert_eq!(duration_millis_ceil(Duration::from_millis(1_500)), 1_500);
    }

    /// The shared open-file description stays nonblocking for its full
    /// lifetime, while the public Read API still blocks until data arrives.
    /// This is the clone-safe macOS contract: no bounded write ever toggles a
    /// flag underneath a sibling reader.
    #[cfg(unix)]
    #[test]
    fn unix_stream_mode_is_stable_while_clone_read_remains_blocking() {
        use std::os::fd::AsRawFd as _;

        fn status_flags(stream: &UnixStream) -> libc::c_int {
            // SAFETY: the stream owns this valid fd for the duration of the call.
            let flags = unsafe { libc::fcntl(stream.stream.as_raw_fd(), libc::F_GETFL) };
            assert!(flags >= 0, "read socket status flags");
            flags
        }

        let (stream, mut peer) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        let stream = UnixStream::new(stream).expect("wrap stream");
        assert_ne!(
            status_flags(&stream) & libc::O_NONBLOCK,
            0,
            "wrapped connection remains nonblocking at the fd level"
        );

        let mut ctl = CtlStream::Unix(stream);
        let mut reader = ctl.try_clone().expect("clone");
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let reader_thread = std::thread::spawn(move || {
            let mut reply = [0_u8; 5];
            done_tx.send(reader.read_exact(&mut reply).map(|()| reply))
        });
        assert!(
            done_rx.recv_timeout(Duration::from_millis(30)).is_err(),
            "blocking-compatible reader returned before data was available"
        );
        peer.write_all(b"reply").expect("write response");
        assert_eq!(
            done_rx
                .recv_timeout(Duration::from_secs(1))
                .expect("reader result")
                .expect("reader success"),
            *b"reply"
        );
        reader_thread
            .join()
            .expect("reader thread")
            .expect("send result");

        ctl.write_all_until(b"probe", Instant::now() + Duration::from_secs(1), None)
            .expect("write should succeed on a fresh, empty-buffer socket pair");
        let CtlStream::Unix(stream) = &ctl;
        assert_ne!(
            status_flags(stream) & libc::O_NONBLOCK,
            0,
            "bounded writes must not change the connection's stable mode"
        );
        let mut probe = [0_u8; 5];
        peer.read_exact(&mut probe).expect("read probe");
        assert_eq!(&probe, b"probe");
    }

    #[cfg(unix)]
    #[test]
    fn bounded_writes_from_clones_are_serialized_as_complete_frames() {
        use std::os::fd::AsRawFd as _;

        let (stream, mut peer) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        let stream = UnixStream::new(stream).expect("wrap stream");
        let bytes: libc::c_int = 4 * 1024;
        // A small buffer forces each frame through multiple send/poll iterations,
        // exposing interleaving without a gate.
        assert_eq!(
            // SAFETY: stream owns this live fd and bytes is an initialized c_int;
            // its address and size are valid for SO_SNDBUF throughout the call.
            unsafe {
                libc::setsockopt(
                    stream.stream.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_SNDBUF,
                    std::ptr::addr_of!(bytes).cast(),
                    std::mem::size_of_val(&bytes) as libc::socklen_t,
                )
            },
            0
        );
        let first = CtlStream::Unix(stream);
        let second = first.try_clone().expect("clone");
        let frame_len = 256 * 1024;
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(3));
        let run_writer =
            move |mut stream: CtlStream, byte: u8, barrier: std::sync::Arc<std::sync::Barrier>| {
                std::thread::spawn(move || {
                    let frame = vec![byte; frame_len];
                    barrier.wait();
                    stream
                        .write_all_until(&frame, Instant::now() + Duration::from_secs(5), None)
                        .expect("write complete frame");
                })
            };
        let writer_a = run_writer(first, b'a', barrier.clone());
        let writer_b = run_writer(second, b'b', barrier.clone());
        barrier.wait();
        let mut received = vec![0_u8; frame_len * 2];
        peer.read_exact(&mut received).expect("read both frames");
        writer_a.join().expect("writer a");
        writer_b.join().expect("writer b");

        let split = received
            .windows(2)
            .position(|pair| pair[0] != pair[1])
            .map_or(received.len(), |index| index + 1);
        assert_eq!(split, frame_len, "exactly one complete frame comes first");
        let a_then_b = received[..split].iter().all(|&byte| byte == b'a')
            && received[split..].iter().all(|&byte| byte == b'b');
        let b_then_a = received[..split].iter().all(|&byte| byte == b'b')
            && received[split..].iter().all(|&byte| byte == b'a');
        assert!(
            a_then_b || b_then_a,
            "clone writers must not interleave frame bytes"
        );
    }

    #[cfg(unix)]
    #[test]
    fn bounded_write_waiting_for_clone_gate_observes_deadline_and_cancellation() {
        let (stream, _peer) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        let stream = UnixStream::new(stream).expect("wrap stream");
        let gate = stream.write_gate.clone();
        let _held = gate.lock().expect("hold clone writer gate");
        let mut ctl = CtlStream::Unix(stream);

        let started = Instant::now();
        let error = ctl
            .write_all_until(b"frame", started + Duration::from_millis(30), None)
            .expect_err("gate wait must observe deadline");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "gate wait outlived its deadline: {:?}",
            started.elapsed()
        );

        let cancelled = std::sync::Arc::new(AtomicBool::new(false));
        let setter = cancelled.clone();
        let canceller = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            setter.store(true, Ordering::Release);
        });
        let started = Instant::now();
        let error = ctl
            .write_all_until(
                b"frame",
                started + Duration::from_secs(15),
                Some(&cancelled),
            )
            .expect_err("gate wait must observe cancellation");
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "gate wait ignored cancellation: {:?}",
            started.elapsed()
        );
        canceller.join().expect("canceller thread");
    }

    pub(crate) fn test_endpoint(tag: &str) -> String {
        let pid = std::process::id();
        #[cfg(unix)]
        return std::env::temp_dir()
            .join(format!("kettle-ctl-{tag}-{pid}.sock"))
            .to_string_lossy()
            .into_owned();
        #[cfg(windows)]
        return format!(r"\\.\pipe\kettle-ctl-{tag}-{pid}");
    }

    /// Loopback: bind a listener, connect a client, round-trip a line both
    /// ways. Runs on all three CI OSes (the Windows leg exercises the named
    /// pipe). Uses a unique endpoint derived from the pid (no clock/rand).
    #[test]
    fn loopback_round_trip() {
        let pid = std::process::id();
        #[cfg(unix)]
        let endpoint = std::env::temp_dir()
            .join(format!("kettle-ctl-test-{pid}.sock"))
            .to_string_lossy()
            .into_owned();
        #[cfg(windows)]
        let endpoint = format!(r"\\.\pipe\kettle-ctl-test-{pid}");

        let listener = CtlListener::bind(&endpoint).expect("bind");
        let ep = endpoint.clone();
        let server = std::thread::spawn(move || {
            let mut conn = listener.accept().expect("accept");
            // Echo one line back, prefixed.
            let mut buf = [0u8; 64];
            let n = conn.read(&mut buf).expect("read");
            let got = String::from_utf8_lossy(&buf[..n]).into_owned();
            conn.write_all(format!("echo:{got}").as_bytes())
                .expect("write");
            conn.flush().ok();
        });

        // No wait is needed. Unix bind is synchronous, and on Windows the first
        // instance exists after bind().
        let mut client = connect(&ep).expect("connect");
        client.write_all(b"ping\n").expect("client write");
        client.flush().ok();
        let mut reply = [0u8; 64];
        let n = client.read(&mut reply).expect("client read");
        let reply = String::from_utf8_lossy(&reply[..n]);
        assert!(reply.starts_with("echo:ping"), "got: {reply:?}");
        server.join().expect("server thread");
    }

    /// A connect to an endpoint that does not exist must fail FAST (a missing
    /// socket / pipe = a dead server), not spin the full retry budget. Both
    /// platform impls early-out on `NotFound`; assert the call returns well
    /// under the worst-case `CONNECT_RETRIES * CONNECT_BACKOFF` budget so a
    /// stale registry entry can't hang `client::discover`.
    #[test]
    fn connect_to_missing_endpoint_fails_fast() {
        let pid = std::process::id();
        #[cfg(unix)]
        let endpoint = std::env::temp_dir()
            .join(format!("kettle-ctl-absent-{pid}.sock"))
            .to_string_lossy()
            .into_owned();
        #[cfg(windows)]
        let endpoint = format!(r"\\.\pipe\kettle-ctl-absent-{pid}");

        let start = std::time::Instant::now();
        let res = connect(&endpoint);
        let elapsed = start.elapsed();
        // Match on the Err directly — CtlStream (the Ok type) isn't Debug, so
        // unwrap_err / is_err+assert_eq would require it.
        match res {
            Err(e) => assert_eq!(
                e.kind(),
                io::ErrorKind::NotFound,
                "a missing endpoint surfaces NotFound"
            ),
            Ok(_) => panic!("connecting to a missing endpoint must fail"),
        }
        // The full retry budget would be CONNECT_RETRIES * CONNECT_BACKOFF
        // (~1s); the early-out should be near-instant. Half the budget leaves
        // generous slack for a loaded CI box.
        let budget = CONNECT_RETRIES * CONNECT_BACKOFF;
        assert!(
            elapsed < budget / 2,
            "early-out took {elapsed:?}, expected well under {:?}",
            budget / 2
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn connect_to_full_unix_backlog_is_bounded() {
        use std::os::fd::AsRawFd as _;
        use std::os::unix::net::{UnixListener, UnixStream};

        let endpoint = test_endpoint("full-backlog");
        let _ = std::fs::remove_file(&endpoint);
        let listener = UnixListener::bind(&endpoint).expect("bind");
        // SAFETY: the listener owns this fd. Linux admits one queued
        // connection with backlog zero; no thread accepts it.
        assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 0) }, 0);
        let queued = UnixStream::connect(&endpoint).expect("fill backlog");
        let (done, completed) = std::sync::mpsc::channel();
        let target = endpoint.clone();
        let connector = std::thread::spawn(move || {
            done.send(connect(&target).map(|_| ()))
                .expect("send result");
        });
        let result =
            completed.recv_timeout(CONNECT_RETRIES * CONNECT_BACKOFF + Duration::from_secs(2));

        // Release even a blocking implementation before asserting failure.
        drop(listener);
        drop(queued);
        let _ = std::fs::remove_file(&endpoint);
        connector.join().expect("connector thread");
        assert!(
            result.expect("connect outlived its retry budget").is_err(),
            "a full backlog must not produce a connected stream"
        );
    }

    /// The REAL server/client usage: each side splits its connection into a
    /// reader thread + a writer thread over `try_clone`d handles, with
    /// concurrent read+write, as the control server does. Guards against a
    /// Windows named-pipe ERROR_NO_DATA where writing on one split handle while
    /// reading on the other closes the pipe.
    #[test]
    fn split_handle_concurrent_read_write() {
        let pid = std::process::id();
        #[cfg(unix)]
        let endpoint = std::env::temp_dir()
            .join(format!("kettle-ctl-split-{pid}.sock"))
            .to_string_lossy()
            .into_owned();
        #[cfg(windows)]
        let endpoint = format!(r"\\.\pipe\kettle-ctl-split-{pid}");

        let listener = CtlListener::bind(&endpoint).expect("bind");
        // Connect the client FIRST — before the server calls accept()
        // (ConnectNamedPipe). On Windows this exercises the ERROR_PIPE_CONNECTED
        // path (client connected to an instance that exists from bind() but has
        // no pending ConnectNamedPipe yet) — the real-world timing a fast
        // `kettle ctl` hits, and the suspected ERROR_NO_DATA trigger.
        let stream = connect(&endpoint).expect("connect");
        let endpoint_for_server = endpoint.clone();
        let server = std::thread::spawn(move || {
            let conn = listener.accept().expect("accept");
            // Mimic the real accept loop: a background thread blocks accepting
            // the NEXT connection (ConnectNamedPipe on instance #2) while we
            // serve conn #1.
            let next_accept = std::thread::spawn(move || {
                let _ = listener.accept();
            });
            // Split: reader thread reads a request line; writer (this thread)
            // writes a response on the OTHER handle while the reader blocks.
            let read_half = conn.try_clone().expect("clone");
            let mut writer = conn;
            let (gtx, grx) = std::sync::mpsc::channel::<String>();
            let rh = std::thread::spawn(move || {
                let mut r = std::io::BufReader::new(read_half);
                let mut line = String::new();
                r.read_line(&mut line).expect("read");
                gtx.send(line.trim_end().to_string()).ok();
            });
            let got = grx.recv().expect("req");
            writer
                .write_all(format!("resp:{got}\n").as_bytes())
                .expect("write resp");
            writer.flush().expect("flush resp");
            rh.join().ok();
            // Release the blocked second accept with one more connection, so
            // its thread ends and drops the listener, removing the socket.
            let _release = connect(&endpoint_for_server).expect("connect to release accept");
            next_accept.join().expect("second accept");
        });

        let read_half = stream.try_clone().expect("client clone");
        let mut writer = stream;
        let mut reader = std::io::BufReader::new(read_half);
        writer.write_all(b"req-1\n").expect("client write");
        writer.flush().ok();
        let mut resp = String::new();
        reader.read_line(&mut resp).expect("client read");
        assert_eq!(resp.trim_end(), "resp:req-1", "got: {resp:?}");
        server.join().expect("server thread");
        #[cfg(unix)]
        assert!(
            !std::path::Path::new(&endpoint).exists(),
            "the listener was dropped, so its socket file is gone"
        );
    }

    /// Exercise the real kernel path (PID resolution + token SID compare on
    /// Windows, `SO_PEERCRED`/`getpeereid` on Unix) end to end. A peer
    /// connecting from this same process is the same user on every supported
    /// OS, so both the server-accepted stream and the connecting client stream
    /// must report `true`. An always-`Ok(true)` stub would also pass; this pins
    /// that the real kernel calls succeed and return the expected answer rather
    /// than erroring or panicking.
    #[test]
    fn peer_is_same_user_reports_true_for_local_loopback() {
        let endpoint = test_endpoint("peer-same-user");
        let listener = CtlListener::bind(&endpoint).expect("bind");
        let server = std::thread::spawn(move || {
            let conn = listener.accept().expect("accept");
            conn.peer_is_same_user().expect("check server-side peer")
        });
        let client = connect(&endpoint).expect("connect");
        assert!(
            client.peer_is_same_user().expect("check client-side peer"),
            "connecting from this same process must report the same user"
        );
        assert!(
            server.join().expect("server thread"),
            "accepting from this same process must report the same user"
        );
    }

    /// Both ends of a same-process connection name this process.
    #[test]
    fn peer_pid_names_the_process_at_each_end() {
        let endpoint = test_endpoint("peer-pid");
        let listener = CtlListener::bind(&endpoint).expect("bind");
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let conn = listener.accept().expect("accept");
            let pid = conn.peer_pid().expect("server-side peer pid");
            // Keep this end open until the client has asked about it.
            let _ = done_rx.recv();
            pid
        });
        let client = connect(&endpoint).expect("connect");
        assert_eq!(
            client.peer_pid().expect("client-side peer pid"),
            std::process::id()
        );
        done_tx.send(()).expect("release the server end");
        assert_eq!(server.join().expect("server thread"), std::process::id());
    }

    #[test]
    fn client_authentication_rejects_before_protocol_bytes_are_sent() {
        let endpoint = test_endpoint("peer-rejected");
        let listener = CtlListener::bind(&endpoint).expect("bind");
        let (accepted_tx, accepted_rx) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let mut conn = listener.accept().expect("accept");
            accepted_tx.send(()).expect("signal accepted peer");
            let mut byte = [0_u8; 1];
            match conn.read(&mut byte) {
                Ok(0) => true,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::BrokenPipe
                            | io::ErrorKind::ConnectionReset
                            | io::ErrorKind::UnexpectedEof
                    ) =>
                {
                    true
                }
                Ok(_) | Err(_) => false,
            }
        });

        // Use the raw platform connector so this test can inject a failed
        // kernel identity decision deterministically on every CI user/OS.
        let stream = imp::connect(&endpoint).expect("raw connect");
        accepted_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("server accepted peer before rejection");
        let result = authenticate_connected(stream, |_| Ok(false));
        match result {
            Err(error) => assert_eq!(error.kind(), io::ErrorKind::PermissionDenied),
            Ok(_) => panic!("a failed server identity check must reject the stream"),
        }
        assert!(
            server.join().expect("server thread"),
            "server received protocol data before client authentication"
        );
    }

    /// An accepted server handle writes more than the pipe/socket buffer to a
    /// client that never reads. Both a deadline and cancellation must interrupt
    /// the pending I/O.
    #[test]
    fn accepted_server_write_observes_deadline_and_cancellation() {
        fn run(
            tag: &str,
            cancelled: Option<std::sync::Arc<AtomicBool>>,
        ) -> (io::ErrorKind, Duration) {
            let endpoint = test_endpoint(tag);
            let listener = CtlListener::bind(&endpoint).expect("bind");
            let (accepted_tx, accepted_rx) = std::sync::mpsc::channel();
            let (result_tx, result_rx) = std::sync::mpsc::channel();
            let server_cancelled = cancelled.clone();
            let server = std::thread::spawn(move || {
                let mut conn = listener.accept().expect("accept");
                #[cfg(unix)]
                {
                    use std::os::fd::AsRawFd as _;

                    let CtlStream::Unix(socket) = &conn;
                    let bytes: libc::c_int = 4 * 1024;
                    assert_eq!(
                        // SAFETY: `socket` owns this valid fd and `bytes` is a
                        // correctly sized SO_SNDBUF value.
                        unsafe {
                            libc::setsockopt(
                                socket.stream.as_raw_fd(),
                                libc::SOL_SOCKET,
                                libc::SO_SNDBUF,
                                std::ptr::addr_of!(bytes).cast(),
                                std::mem::size_of_val(&bytes) as libc::socklen_t,
                            )
                        },
                        0,
                        "shrink accepted socket send buffer"
                    );
                }
                accepted_tx.send(()).expect("signal accepted");
                let payload = vec![b'x'; 8 * 1024 * 1024];
                let started = Instant::now();
                let deadline = if server_cancelled.is_some() {
                    started + Duration::from_secs(5)
                } else {
                    started + Duration::from_millis(40)
                };
                let error = conn
                    .write_all_until(&payload, deadline, server_cancelled.as_deref())
                    .expect_err("accepted server write must stop");
                result_tx
                    .send((error.kind(), started.elapsed()))
                    .expect("send write result");
            });

            let client = connect(&endpoint).expect("connect unread client");
            accepted_rx
                .recv_timeout(Duration::from_secs(1))
                .expect("server accepted unread client");
            let canceller = cancelled.map(|flag| {
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(40));
                    flag.store(true, Ordering::Release);
                })
            });
            let result = result_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("accepted write remained blocked");
            if let Some(canceller) = canceller {
                canceller.join().expect("canceller thread");
            }
            drop(client);
            server.join().expect("server thread");
            result
        }

        let (kind, elapsed) = run("accepted-write-timeout", None);
        assert_eq!(kind, io::ErrorKind::TimedOut);
        assert!(
            elapsed < Duration::from_secs(1),
            "deadline took {elapsed:?}"
        );

        let cancelled = std::sync::Arc::new(AtomicBool::new(false));
        let (kind, elapsed) = run("accepted-write-cancel", Some(cancelled));
        assert_eq!(kind, io::ErrorKind::Interrupted);
        assert!(
            elapsed < Duration::from_secs(1),
            "cancellation took {elapsed:?}"
        );
    }

    #[test]
    fn blocked_write_observes_deadline_and_cancellation() {
        fn stalled_connection(
            tag: &str,
        ) -> (
            CtlStream,
            std::sync::mpsc::Sender<()>,
            std::thread::JoinHandle<()>,
        ) {
            let endpoint = test_endpoint(tag);
            let listener = CtlListener::bind(&endpoint).expect("bind");
            let (release, released) = std::sync::mpsc::channel();
            // A Windows client can connect before the server's pending
            // ConnectNamedPipe completes. Do not let the timed-out client vanish
            // first: accept would see ERROR_NO_DATA, ready the instance again,
            // and wait forever for a second client this fixture never creates.
            let (accepted, wait_for_accept) = std::sync::mpsc::channel();
            let server = std::thread::spawn(move || {
                let _conn = listener.accept().expect("accept");
                accepted.send(()).expect("signal accepted peer");
                released.recv().expect("release stalled peer");
            });
            let stream = connect(&endpoint).expect("connect");
            wait_for_accept
                .recv_timeout(Duration::from_secs(1))
                .expect("server accepted stalled peer");

            #[cfg(unix)]
            {
                use std::os::fd::AsRawFd as _;

                let CtlStream::Unix(socket) = &stream;
                let bytes: libc::c_int = 4 * 1024;
                // SAFETY: the socket owns this valid fd and `bytes` is a
                // correctly sized, readable SO_SNDBUF value.
                let result = unsafe {
                    libc::setsockopt(
                        socket.stream.as_raw_fd(),
                        libc::SOL_SOCKET,
                        libc::SO_SNDBUF,
                        std::ptr::addr_of!(bytes).cast(),
                        std::mem::size_of_val(&bytes) as libc::socklen_t,
                    )
                };
                assert_eq!(result, 0, "shrink test socket send buffer");
            }

            (stream, release, server)
        }

        // Larger than both the Windows PIPE_BUF and ordinary Unix socket send
        // buffers, ensuring the peer's refusal to read creates backpressure.
        let payload = vec![b'x'; 8 * 1024 * 1024];
        let (mut timed, release_timed, timed_server) = stalled_connection("write-timeout");
        let started = Instant::now();
        let (written, result) = timed.write_all_until_counted(
            &payload,
            Instant::now() + Duration::from_millis(30),
            None,
        );
        let error = result.expect_err("blocked write must time out");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(written > 0, "an issued write cannot prove zero delivery");
        assert!(started.elapsed() < Duration::from_secs(5));
        drop(timed);
        release_timed.send(()).expect("release timed peer");
        timed_server.join().expect("server thread");

        let (mut cancellable, release_cancel, cancel_server) = stalled_connection("write-cancel");
        let cancelled = std::sync::Arc::new(AtomicBool::new(false));
        let setter = cancelled.clone();
        let canceller = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            setter.store(true, Ordering::Release);
        });
        let started = Instant::now();
        let error = cancellable
            .write_all_until(
                &payload,
                Instant::now() + Duration::from_secs(15),
                Some(&cancelled),
            )
            .expect_err("blocked write must be cancelled");
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert!(started.elapsed() < Duration::from_secs(5));
        canceller.join().expect("canceller thread");
        drop(cancellable);
        release_cancel.send(()).expect("release cancelled peer");
        cancel_server.join().expect("server thread");
    }
}
