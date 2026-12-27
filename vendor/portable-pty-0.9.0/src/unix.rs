//! Working with pseudo-terminals

use crate::{Child, CommandBuilder, MasterPty, PtyPair, PtySize, PtySystem, SlavePty};
use anyhow::{bail, Error};
use filedescriptor::FileDescriptor;
use libc::{self, winsize};
use std::cell::RefCell;
use std::ffi::OsStr;
use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::io::{AsRawFd, FromRawFd};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::{io, mem, ptr};

pub use std::os::unix::io::RawFd;

#[derive(Default)]
pub struct UnixPtySystem {}

// macOS can report either sign of ENXIO when PTYs open concurrently.
fn retry_macos_openpty(
    mut open: impl FnMut() -> io::Result<()>,
    fixture: bool,
    mut wait: impl FnMut(std::time::Duration),
) -> io::Result<()> {
    let (initial_ms, retries) = if fixture { (20, 8) } else { (1, 4) };
    for attempt in 0..retries {
        let Err(error) = open() else { return Ok(()) };
        let code = error.raw_os_error();
        if code != Some(libc::ENXIO) && code != Some(-libc::ENXIO) {
            return Err(error);
        }
        wait(std::time::Duration::from_millis(initial_ms << attempt));
    }
    open()
}

fn openpty(size: PtySize) -> anyhow::Result<(UnixMasterPty, UnixSlavePty)> {
    let mut master: RawFd = -1;
    let mut slave: RawFd = -1;

    let mut size = winsize {
        ws_row: size.rows,
        ws_col: size.cols,
        ws_xpixel: size.pixel_width,
        ws_ypixel: size.pixel_height,
    };

    let mut open = || {
        let result = unsafe {
            // BSDish systems may require mut pointers to some args
            #[allow(clippy::unnecessary_mut_passed)]
            libc::openpty(
                &mut master,
                &mut slave,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut size,
            )
        };
        if result == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    };
    let result = if cfg!(target_os = "macos") {
        retry_macos_openpty(open, cfg!(feature = "fixture-backoff"), std::thread::sleep)
    } else {
        open()
    };
    if let Err(error) = result {
        bail!("failed to openpty: {:?}", error);
    }

    let tty_name = tty_name(slave);

    let master = UnixMasterPty {
        fd: PtyFd(unsafe { FileDescriptor::from_raw_fd(master) }),
        took_writer: RefCell::new(false),
        tty_name,
    };
    let slave = UnixSlavePty {
        fd: PtyFd(unsafe { FileDescriptor::from_raw_fd(slave) }),
    };

    // Ensure that these descriptors will get closed when we execute
    // the child process.  This is done after constructing the Pty
    // instances so that we ensure that the Ptys get drop()'d if
    // the cloexec() functions fail (unlikely!).
    cloexec(master.fd.as_raw_fd())?;
    cloexec(slave.fd.as_raw_fd())?;

    Ok((master, slave))
}

impl PtySystem for UnixPtySystem {
    fn openpty(&self, size: PtySize) -> anyhow::Result<PtyPair> {
        let (master, slave) = openpty(size)?;
        Ok(PtyPair {
            master: Box::new(master),
            slave: Box::new(slave),
        })
    }
}

struct PtyFd(pub FileDescriptor);
impl std::ops::Deref for PtyFd {
    type Target = FileDescriptor;
    fn deref(&self) -> &FileDescriptor {
        &self.0
    }
}
impl std::ops::DerefMut for PtyFd {
    fn deref_mut(&mut self) -> &mut FileDescriptor {
        &mut self.0
    }
}

impl Read for PtyFd {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, io::Error> {
        match self.0.read(buf) {
            Err(ref e) if e.raw_os_error() == Some(libc::EIO) => {
                // EIO indicates that the slave pty has been closed.
                // Treat this as EOF so that std::io::Read::read_to_string
                // and similar functions gracefully terminate when they
                // encounter this condition
                Ok(0)
            }
            x => x,
        }
    }
}

fn tty_name(fd: RawFd) -> Option<PathBuf> {
    let mut buf = vec![0 as std::ffi::c_char; 128];

    loop {
        let res = unsafe { libc::ttyname_r(fd, buf.as_mut_ptr(), buf.len()) };

        if res == libc::ERANGE {
            if buf.len() > 64 * 1024 {
                // on macOS, if the buf is "too big", ttyname_r can
                // return ERANGE, even though that is supposed to
                // indicate buf is "too small".
                return None;
            }
            buf.resize(buf.len() * 2, 0 as std::ffi::c_char);
            continue;
        }

        return if res == 0 {
            let cstr = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) };
            let osstr = OsStr::from_bytes(cstr.to_bytes());
            Some(PathBuf::from(osstr))
        } else {
            None
        };
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
const FIRST_INHERITED_FD: libc::c_int = 3;
#[cfg(target_os = "macos")]
const MAX_FD_SWEEP: libc::rlim_t = 1_048_576;

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
thread_local! {
    // Read only in the parent; the child receives the captured value.
    static FORCE_FD_FALLBACK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn descriptor_sweep_limit() -> io::Result<libc::c_int> {
    // Linux enumerates the child's live descriptor table on fallback.
    #[cfg(target_os = "linux")]
    {
        Ok(0)
    }

    #[cfg(target_os = "macos")]
    {
        // Lowering either process limit leaves existing high descriptors open.
        let bound = macos_descriptor_limit()?;
        // Fail spawn rather than leave a partial sweep or an unbounded loop.
        if bound > MAX_FD_SWEEP {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        Ok(bound as libc::c_int)
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        unbounded_descriptor_sweep_limit()
    }
}

/// The bound for a Unix with no way here to find every open descriptor.
///
/// Neither process limit bounds the descriptors already open: lowering the
/// soft or the hard `RLIMIT_NOFILE` leaves a higher descriptor open, so a walk
/// up to either limit can miss one and hand it to the executed program. Linux
/// and macOS take their bound or their list from the kernel instead. Without
/// an equivalent, the spawn is refused rather than run with a partial sweep.
/// Compiled into tests everywhere so Linux and macOS hosts pin the refusal.
#[cfg(any(test, not(any(target_os = "linux", target_os = "macos"))))]
fn unbounded_descriptor_sweep_limit() -> io::Result<libc::c_int> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "spawning in a pty is not supported on this Unix: there is no complete way to keep \
         inherited descriptors out of the child",
    ))
}

#[cfg(target_os = "macos")]
fn macos_descriptor_limit() -> io::Result<libc::rlim_t> {
    let mut per_process: libc::c_int = 0;
    let mut len = mem::size_of::<libc::c_int>();
    let rc = unsafe {
        libc::sysctlbyname(
            b"kern.maxfilesperproc\0".as_ptr().cast(),
            (&mut per_process as *mut libc::c_int).cast(),
            &mut len,
            ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    if len != mem::size_of::<libc::c_int>() || per_process <= FIRST_INHERITED_FD {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    Ok(per_process as libc::rlim_t)
}

/// Room for the child's descriptor list on macOS. A shell normally inherits a
/// few dozen descriptors; a list that fills this falls back to the sweep.
#[cfg(target_os = "macos")]
const FD_LIST_CAPACITY: usize = 4096;

/// Whether this kernel's descriptor list is complete for any buffer that it
/// does not fill. Darwin 20 (macOS 11) walks open descriptors in order and
/// stops only at the buffer's end; older kernels scanned descriptor numbers
/// below the buffer's entry count, so a higher open descriptor was silently
/// left out. See `proc_fdlist_internal` in XNU's `bsd/kern/proc_info.c`.
#[cfg(target_os = "macos")]
fn kernel_lists_every_open_fd() -> bool {
    static LISTS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *LISTS.get_or_init(|| {
        let mut release = [0_u8; 64];
        let mut len = release.len();
        let name = b"kern.osrelease\0";
        // SAFETY: `name` is NUL-terminated, `release` has `len` writable
        // bytes, and no new value is set. This runs in the parent.
        let rc = unsafe {
            libc::sysctlbyname(
                name.as_ptr().cast(),
                release.as_mut_ptr().cast(),
                &mut len,
                ptr::null_mut(),
                0,
            )
        };
        rc == 0 && darwin_major(&release[..len.min(release.len())]) >= 20
    })
}

/// Major version from a `kern.osrelease` string such as `25.6.0`.
#[cfg(any(target_os = "macos", test))]
fn darwin_major(release: &[u8]) -> u32 {
    release
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .fold(0_u32, |major, &digit| {
            major
                .saturating_mul(10)
                .saturating_add(u32::from(digit - b'0'))
        })
}

/// Parent-owned space the forked child fills with its open descriptors.
///
/// The pre_exec hook must not allocate, so the parent sizes the buffer before
/// `fork` and the child writes into its own copy-on-write view of it.
#[derive(Clone, Copy)]
struct FdListScratch {
    #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
    force_fallback: bool,
    #[cfg(target_os = "macos")]
    addr: usize,
    #[cfg(target_os = "macos")]
    capacity: usize,
}

/// Prevent leaked descriptors from surviving into the executed program.
///
/// Cocoa can leak descriptors on macOS, and gnome/mutter shell extensions can
/// do the same on Linux. Marking them close-on-exec preserves Rust's private
/// exec-error channel until it has reported a failed exec to the parent.
fn mark_random_fds_cloexec(max_fd: libc::c_int, scratch: FdListScratch) -> io::Result<()> {
    #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
    let force_fallback = scratch.force_fallback;
    #[cfg(all(not(test), any(target_os = "linux", target_os = "macos")))]
    let force_fallback = false;
    #[cfg(target_os = "macos")]
    {
        if !force_fallback && mark_listed_fds_cloexec(scratch)? {
            return Ok(());
        }
        // An unreadable or possibly truncated list still needs the sweep
        // below or inherited descriptors would escape.
    }
    #[cfg(not(target_os = "macos"))]
    let _ = scratch;

    #[cfg(target_os = "linux")]
    {
        // A raw syscall avoids imposing a newer glibc symbol requirement on
        // binaries that still run on older Linux distributions.
        let _ = max_fd;
        if !force_fallback {
            if unsafe {
                libc::syscall(
                    libc::SYS_close_range,
                    FIRST_INHERITED_FD as libc::c_uint,
                    libc::c_uint::MAX,
                    libc::CLOSE_RANGE_CLOEXEC,
                )
            } == 0
            {
                return Ok(());
            }
            let error = io::Error::last_os_error();
            if !matches!(
                error.raw_os_error(),
                Some(libc::ENOSYS | libc::EINVAL | libc::EPERM)
            ) {
                return Err(error);
            }
        }
        mark_proc_fds_cloexec()
    }

    #[cfg(target_os = "macos")]
    {
        let mut fd = FIRST_INHERITED_FD;
        while fd < max_fd {
            mark_fd_cloexec(fd)?;
            fd += 1;
        }
        Ok(())
    }

    // `descriptor_sweep_limit` already refused the spawn in the parent. Should
    // a child ever get here, it must not reach `exec` with a partial sweep.
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = max_fd;
        Err(io::Error::from_raw_os_error(libc::ENOSYS))
    }
}

// Only direct syscalls and errno-backed errors are allowed in child helpers.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn mark_fd_cloexec(fd: RawFd) -> io::Result<()> {
    loop {
        if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::EBADF) => return Ok(()), // Holes in a descriptor sweep.
            Some(libc::EINTR) => continue,
            _ => return Err(error),
        }
    }
}

#[cfg(target_os = "linux")]
fn mark_proc_fds_cloexec() -> io::Result<()> {
    // No parent snapshot: another thread could open a descriptor before fork.
    let directory = unsafe {
        libc::open(
            b"/proc/self/fd\0".as_ptr().cast(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if directory < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut buffer = [0_u8; 4096];
    let result = loop {
        let count = unsafe {
            libc::syscall(
                libc::SYS_getdents64,
                directory,
                buffer.as_mut_ptr(),
                buffer.len(),
            )
        };
        if count < 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            break Err(error);
        }
        if count == 0 {
            break Ok(());
        }
        let Some(records) = buffer.get(..count as usize) else {
            break Err(io::Error::from_raw_os_error(libc::EIO));
        };
        if let Err(error) = for_each_proc_fd(records, |fd| {
            if fd >= FIRST_INHERITED_FD && fd != directory {
                mark_fd_cloexec(fd)?;
            }
            Ok(())
        }) {
            break Err(error);
        }
    };
    // Preserve a read/parser error across close. Never retry close on Linux.
    let closed = unsafe { libc::close(directory) };
    result?;
    if closed != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Parse linux_dirent64 without aligned loads or trusting record/name lengths.
/// Compiled on other test hosts too, to keep portable coverage of the wire ABI.
#[cfg(any(target_os = "linux", test))]
fn for_each_proc_fd(
    mut records: &[u8],
    mut visit: impl FnMut(RawFd) -> io::Result<()>,
) -> io::Result<()> {
    const NAME_OFFSET: usize = 19; // u64 ino, i64 off, u16 reclen, u8 type.
    while !records.is_empty() {
        if records.len() <= NAME_OFFSET {
            return Err(io::Error::from_raw_os_error(libc::EIO));
        }
        let len = u16::from_ne_bytes([records[16], records[17]]) as usize;
        if len <= NAME_OFFSET || len > records.len() {
            return Err(io::Error::from_raw_os_error(libc::EIO));
        }
        let name = &records[NAME_OFFSET..len];
        let end = name
            .iter()
            .position(|&byte| byte == 0)
            .ok_or_else(|| io::Error::from_raw_os_error(libc::EIO))?;
        let name = &name[..end];
        if name != b"." && name != b".." {
            if name.is_empty() {
                return Err(io::Error::from_raw_os_error(libc::EIO));
            }
            let mut fd: RawFd = 0;
            for &byte in name {
                if !byte.is_ascii_digit() {
                    return Err(io::Error::from_raw_os_error(libc::EIO));
                }
                fd = fd
                    .checked_mul(10)
                    .and_then(|n| n.checked_add((byte - b'0').into()))
                    .ok_or_else(|| io::Error::from_raw_os_error(libc::EIO))?;
            }
            visit(fd)?;
        }
        records = &records[len..];
    }
    Ok(())
}

/// Number of descriptor entries the kernel wrote into `scratch` for the
/// calling process, or `None` when the list is unreadable or may be truncated.
///
/// macOS has no `close_range`. The sweep costs one `fcntl` per descriptor
/// number up to kern.maxfilesperproc, independent of process limits. A shell
/// started under Node-based tools can inherit a 1,048,576 limit, making every
/// pane spawn wait about 100 ms. The kernel's list makes the cost proportional to
/// the descriptors actually open. See `proc_pidinfo` and `PROC_PIDLISTFDS` in
/// XNU's `bsd/kern/proc_info.c`.
#[cfg(target_os = "macos")]
fn list_open_fds(scratch: FdListScratch) -> Option<usize> {
    use std::convert::TryFrom;

    let entry = mem::size_of::<libc::proc_fdinfo>();
    let bytes = libc::c_int::try_from(scratch.capacity * entry).ok()?;
    // SAFETY: `scratch.addr` points at `scratch.capacity` initialized
    // `proc_fdinfo` entries that outlive this call; the kernel writes at most
    // `bytes` into them. `proc_pidinfo` is a direct system-call wrapper, so it
    // is safe between `fork` and `exec`.
    let filled = unsafe {
        libc::proc_pidinfo(
            libc::getpid(),
            libc::PROC_PIDLISTFDS,
            0,
            scratch.addr as *mut libc::c_void,
            bytes,
        )
    };
    // A completely full buffer cannot be told apart from a truncated list.
    if filled <= 0 || filled >= bytes {
        return None;
    }
    Some(filled as usize / entry)
}

/// Marks each listed descriptor from `FIRST_INHERITED_FD` up close-on-exec.
/// Returns false when the list could not be read in full.
#[cfg(target_os = "macos")]
fn mark_listed_fds_cloexec(scratch: FdListScratch) -> io::Result<bool> {
    let Some(count) = list_open_fds(scratch) else {
        return Ok(false);
    };
    // SAFETY: `list_open_fds` confirmed the kernel initialized `count` whole
    // entries at `scratch.addr`.
    let listed =
        unsafe { std::slice::from_raw_parts(scratch.addr as *const libc::proc_fdinfo, count) };
    for info in listed {
        if info.proc_fd >= FIRST_INHERITED_FD {
            // SAFETY: fcntl on a descriptor number has no memory effects; a
            // descriptor closed since the list was taken just returns EBADF.
            mark_fd_cloexec(info.proc_fd)?;
        }
    }
    Ok(true)
}

impl PtyFd {
    fn resize(&self, size: PtySize) -> Result<(), Error> {
        let ws_size = winsize {
            ws_row: size.rows,
            ws_col: size.cols,
            ws_xpixel: size.pixel_width,
            ws_ypixel: size.pixel_height,
        };

        if unsafe {
            libc::ioctl(
                self.0.as_raw_fd(),
                libc::TIOCSWINSZ as _,
                &ws_size as *const _,
            )
        } != 0
        {
            bail!(
                "failed to ioctl(TIOCSWINSZ): {:?}",
                io::Error::last_os_error()
            );
        }

        Ok(())
    }

    fn get_size(&self) -> Result<PtySize, Error> {
        let mut size: winsize = unsafe { mem::zeroed() };
        if unsafe {
            libc::ioctl(
                self.0.as_raw_fd(),
                libc::TIOCGWINSZ as _,
                &mut size as *mut _,
            )
        } != 0
        {
            bail!(
                "failed to ioctl(TIOCGWINSZ): {:?}",
                io::Error::last_os_error()
            );
        }
        Ok(PtySize {
            rows: size.ws_row,
            cols: size.ws_col,
            pixel_width: size.ws_xpixel,
            pixel_height: size.ws_ypixel,
        })
    }

    fn spawn_command(&self, builder: CommandBuilder) -> anyhow::Result<std::process::Child> {
        // Refuse before the command is resolved, so that a program that also
        // cannot be found still reports why nothing can be spawned here.
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        descriptor_sweep_limit()?;

        let configured_umask = builder.umask;

        let mut cmd = builder.as_command()?;
        let controlling_tty = builder.get_controlling_tty();
        // Resolve the bound in the parent because POSIX does not require
        // getrlimit or sysctlbyname to be async-signal-safe on every Unix.
        let max_fd = descriptor_sweep_limit()?;
        #[cfg(target_os = "macos")]
        let mut fd_list = vec![
            libc::proc_fdinfo {
                proc_fd: 0,
                proc_fdtype: 0,
            };
            FD_LIST_CAPACITY
        ];
        // `fd_list` outlives `cmd.spawn()` below, which returns only after the
        // child has reached `exec` or failed. A zero capacity keeps kernels
        // whose list can skip descriptors on the sweep.
        let scratch = FdListScratch {
            #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
            force_fallback: FORCE_FD_FALLBACK.with(|force| force.get()),
            #[cfg(target_os = "macos")]
            addr: fd_list.as_mut_ptr() as usize,
            #[cfg(target_os = "macos")]
            capacity: if kernel_lists_every_open_fd() {
                fd_list.len()
            } else {
                0
            },
        };

        unsafe {
            cmd.stdin(self.as_stdio()?)
                .stdout(self.as_stdio()?)
                .stderr(self.as_stdio()?)
                .pre_exec(move || {
                    // Clean up a few things before we exec the program
                    // Clear out any potentially problematic signal
                    // dispositions that we might have inherited
                    for signo in &[
                        libc::SIGCHLD,
                        libc::SIGHUP,
                        libc::SIGINT,
                        libc::SIGQUIT,
                        libc::SIGTERM,
                        libc::SIGALRM,
                        libc::SIGPIPE,
                    ] {
                        libc::signal(*signo, libc::SIG_DFL);
                    }

                    let empty_set: libc::sigset_t = std::mem::zeroed();
                    libc::sigprocmask(libc::SIG_SETMASK, &empty_set, std::ptr::null_mut());

                    // Establish ourselves as a session leader.
                    if libc::setsid() == -1 {
                        return Err(io::Error::last_os_error());
                    }

                    // Clippy wants us to explicitly cast TIOCSCTTY using
                    // type::from(), but the size and potentially signedness
                    // are system dependent, which is why we're using `as _`.
                    // Suppress this lint for this section of code.
                    #[allow(clippy::cast_lossless)]
                    if controlling_tty {
                        // Set the pty as the controlling terminal.
                        // Failure to do this means that delivery of
                        // SIGWINCH won't happen when we resize the
                        // terminal, among other undesirable effects.
                        if libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                            return Err(io::Error::last_os_error());
                        }
                    }

                    mark_random_fds_cloexec(max_fd, scratch)?;

                    if let Some(mask) = configured_umask {
                        libc::umask(mask);
                    }

                    Ok(())
                })
        };

        let mut child = cmd.spawn()?;

        // Ensure that we close out the slave fds that Child retains;
        // they are not what we need (we need the master side to reference
        // them) and won't work in the usual way anyway.
        // In practice these are None, but it seems best to be move them
        // out in case the behavior of Command changes in the future.
        child.stdin.take();
        child.stdout.take();
        child.stderr.take();

        Ok(child)
    }
}

/// Represents the master end of a pty.
/// The file descriptor will be closed when the Pty is dropped.
struct UnixMasterPty {
    fd: PtyFd,
    took_writer: RefCell<bool>,
    tty_name: Option<PathBuf>,
}

/// Represents the slave end of a pty.
/// The file descriptor will be closed when the Pty is dropped.
struct UnixSlavePty {
    fd: PtyFd,
}

/// Helper function to set the close-on-exec flag for a raw descriptor
fn cloexec(fd: RawFd) -> Result<(), Error> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags == -1 {
        bail!(
            "fcntl to read flags failed: {:?}",
            io::Error::last_os_error()
        );
    }
    let result = unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) };
    if result == -1 {
        bail!(
            "fcntl to set CLOEXEC failed: {:?}",
            io::Error::last_os_error()
        );
    }
    Ok(())
}

impl SlavePty for UnixSlavePty {
    fn spawn_command(
        &self,
        builder: CommandBuilder,
    ) -> Result<Box<dyn Child + Send + Sync>, Error> {
        Ok(Box::new(self.fd.spawn_command(builder)?))
    }
}

impl MasterPty for UnixMasterPty {
    fn resize(&self, size: PtySize) -> Result<(), Error> {
        self.fd.resize(size)
    }

    fn get_size(&self) -> Result<PtySize, Error> {
        self.fd.get_size()
    }

    fn try_clone_reader(&self) -> Result<Box<dyn Read + Send>, Error> {
        let fd = PtyFd(self.fd.try_clone()?);
        Ok(Box::new(fd))
    }

    fn take_writer(&self) -> Result<Box<dyn Write + Send>, Error> {
        if *self.took_writer.borrow() {
            anyhow::bail!("cannot take writer more than once");
        }
        *self.took_writer.borrow_mut() = true;
        let fd = PtyFd(self.fd.try_clone()?);
        Ok(Box::new(UnixMasterWriter { fd }))
    }

    fn as_raw_fd(&self) -> Option<RawFd> {
        Some(self.fd.0.as_raw_fd())
    }

    fn tty_name(&self) -> Option<PathBuf> {
        self.tty_name.clone()
    }

    fn process_group_leader(&self) -> Option<libc::pid_t> {
        match unsafe { libc::tcgetpgrp(self.fd.0.as_raw_fd()) } {
            pid if pid > 0 => Some(pid),
            _ => None,
        }
    }

    fn get_termios(&self) -> Option<nix::sys::termios::Termios> {
        nix::sys::termios::tcgetattr(self.fd.0.as_fd()).ok()
    }
}

/// Owns the duplicate master file descriptor used for PTY input.
/// Dropping the writer closes only this descriptor and never synthesizes input.
struct UnixMasterWriter {
    fd: PtyFd,
}

impl Write for UnixMasterWriter {
    fn write(&mut self, buf: &[u8]) -> Result<usize, io::Error> {
        self.fd.write(buf)
    }
    fn flush(&mut self) -> Result<(), io::Error> {
        self.fd.flush()
    }
}

#[cfg(test)]
mod tests {
    // Every spawn is refused on a Unix other than Linux and macOS, so the
    // tests that spawn are not built there, and the helpers and imports only
    // they use are allowed to go unused.
    #![cfg_attr(
        not(any(target_os = "linux", target_os = "macos")),
        allow(dead_code, unused_imports)
    )]

    use super::*;
    use std::fs::{File, OpenOptions};
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    #[test]
    fn macos_retries_only_transient_pty_open_failures() {
        for (fixture, errors, waits, last) in [
            (false, &[-libc::ENXIO, libc::ENXIO][..], &[1, 2][..], None),
            (false, &[libc::EACCES], &[], Some(libc::EACCES)),
            (
                true,
                &[libc::ENXIO, libc::EACCES],
                &[20],
                Some(libc::EACCES),
            ),
            (false, &[-libc::ENXIO; 5], &[1, 2, 4, 8], Some(-libc::ENXIO)),
            (true, &[libc::ENXIO; 5], &[20, 40, 80, 160, 320], None),
            (
                true,
                &[-libc::ENXIO; 9],
                &[20, 40, 80, 160, 320, 640, 1280, 2560],
                Some(-libc::ENXIO),
            ),
        ] {
            let mut calls = 0;
            let mut delays = Vec::new();
            let result = retry_macos_openpty(
                || {
                    calls += 1;
                    match errors.get(calls - 1) {
                        Some(&code) => Err(io::Error::from_raw_os_error(code)),
                        None => Ok(()),
                    }
                },
                fixture,
                |delay| delays.push(delay.as_millis()),
            );
            assert_eq!(calls, waits.len() + 1);
            assert_eq!(delays, waits);
            assert_eq!(result.err().and_then(|e| e.raw_os_error()), last);
        }
    }

    const INHERITED_FD_ENV: &str = "PORTABLE_PTY_TEST_INHERITED_FD";

    #[test]
    #[ignore = "run as a subprocess by inherited_descriptor_is_closed_on_exec"]
    fn inherited_descriptor_probe() {
        let fd = std::env::var(INHERITED_FD_ENV)
            .expect("inherited descriptor number")
            .parse::<libc::c_int>()
            .expect("numeric inherited descriptor");

        assert_eq!(
            unsafe { libc::fcntl(fd, libc::F_GETFD) },
            -1,
            "descriptor {} survived exec",
            fd
        );
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::EBADF));
    }

    /// A walk bounded by either `RLIMIT_NOFILE` value misses a descriptor
    /// left open above a limit that was lowered afterwards. A Unix with
    /// nothing better must refuse the spawn instead of returning such a bound.
    /// This pins the function the generic branch of `descriptor_sweep_limit`
    /// returns; that the branch calls it is checked only by the spawn test
    /// below, on such a Unix.
    #[test]
    fn a_unix_without_a_complete_descriptor_sweep_gets_no_bound() {
        let error = unbounded_descriptor_sweep_limit()
            .expect_err("a limit-bounded sweep can miss an open descriptor");
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    }

    /// Never run on Kettle's own platforms: on such a Unix it checks that the
    /// caller gets `Unsupported` and no child. A program that cannot be found
    /// gets it too, which holds only while the refusal comes before the
    /// command is resolved; a child's own `ENOSYS` would also read as
    /// `Unsupported`, so `/bin/sh` alone could not tell the two apart.
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    #[test]
    fn spawning_is_refused_without_a_complete_descriptor_sweep() -> anyhow::Result<()> {
        let (_master, slave) = openpty(PtySize::default())?;
        // A program that cannot be found is refused for the same reason.
        for program in ["/bin/sh", "/portable-pty-test-program-does-not-exist"] {
            let mut command = CommandBuilder::new(program);
            command.args(["-c", "exit 0"]);
            let error = match slave.spawn_command(command) {
                Ok(mut child) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    anyhow::bail!("a child was spawned with a partial descriptor sweep");
                }
                Err(error) => error,
            };
            assert_eq!(
                error.downcast_ref::<io::Error>().map(io::Error::kind),
                Some(io::ErrorKind::Unsupported),
                "unexpected spawn error for {}: {:#}",
                program,
                error
            );
        }
        Ok(())
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn inherited_descriptor_is_closed_on_exec() -> anyhow::Result<()> {
        // A moderately high number avoids a false failure if process startup
        // reuses a recently closed descriptor before the probe can inspect it.
        assert_leaked_descriptor_is_closed_on_exec(64)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn descriptor_above_lowered_soft_limit_is_closed_on_exec() -> anyhow::Result<()> {
        run_lowered_limit_probe(false, false)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn fallback_closes_descriptor_above_lowered_soft_limit() -> anyhow::Result<()> {
        run_lowered_limit_probe(true, false)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn fallback_closes_descriptor_above_lowered_hard_limit() -> anyhow::Result<()> {
        run_lowered_limit_probe(true, true)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn run_lowered_limit_probe(force_fallback: bool, lower_hard: bool) -> anyhow::Result<()> {
        // Limits are process-wide, so never lower them in the main harness.
        let output = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "unix::tests::lowered_limit_probe",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(
                "PORTABLE_PTY_TEST_FD_FALLBACK",
                if force_fallback { "1" } else { "0" },
            )
            .env(
                "PORTABLE_PTY_TEST_LOWER_HARD_LIMIT",
                if lower_hard { "1" } else { "0" },
            )
            .output()?;
        assert!(
            output.status.success(),
            "lowered-limit probe failed: {}\n{}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    #[ignore = "run in a subprocess to isolate RLIMIT_NOFILE changes"]
    fn lowered_limit_probe() -> anyhow::Result<()> {
        let mut original = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        assert_eq!(
            unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut original) },
            0
        );
        let mut limits = original;
        #[cfg(target_os = "macos")]
        let platform_ceiling = macos_descriptor_limit()?;
        #[cfg(not(target_os = "macos"))]
        let platform_ceiling = libc::RLIM_INFINITY;
        limits.rlim_cur = regression_soft_limit(original.rlim_max, platform_ceiling);
        assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limits) }, 0);
        let target = 5_000.min(usable_descriptor_limit() - 1);
        assert!(target >= 64, "descriptor limit too low for regression");
        let source = File::open("/dev/null")?;
        assert_eq!(unsafe { libc::dup2(source.as_raw_fd(), target) }, target);
        let leaked = unsafe { FileDescriptor::from_raw_fd(target) };
        assert_eq!(unsafe { libc::fcntl(target, libc::F_GETFD) }, 0);
        limits.rlim_cur = target.min(1_024) as libc::rlim_t;
        if std::env::var("PORTABLE_PTY_TEST_LOWER_HARD_LIMIT").as_deref() == Ok("1") {
            limits.rlim_max = limits.rlim_cur;
        }
        assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limits) }, 0);
        FORCE_FD_FALLBACK.with(|force| {
            force.set(std::env::var("PORTABLE_PTY_TEST_FD_FALLBACK").as_deref() == Ok("1"));
        });
        eprintln!(
            "probing fd {target} above soft limit {} (hard limit {})",
            limits.rlim_cur, limits.rlim_max
        );
        assert_descriptor_is_closed_on_exec(target)?;
        drop(leaked);
        Ok(())
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn regression_soft_limit(hard: libc::rlim_t, platform_ceiling: libc::rlim_t) -> libc::rlim_t {
        hard.min(65_536).min(platform_ceiling)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn regression_soft_limit_respects_macos_ceiling() {
        assert_eq!(regression_soft_limit(libc::RLIM_INFINITY, 10_240), 10_240);
        assert_eq!(regression_soft_limit(4_096, 10_240), 4_096);
        assert_eq!(regression_soft_limit(libc::RLIM_INFINITY, 131_072), 65_536);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn descriptor_near_the_usable_limit_is_closed_on_exec() -> anyhow::Result<()> {
        // The macOS path lists open descriptors instead of sweeping numbers,
        // so the highest usable number must still be found and marked.
        let target = usable_descriptor_limit().min(65_536) - 1;
        if target < 64 {
            eprintln!("skipped: descriptor limit {} is too low", target + 1);
            return Ok(());
        }
        assert_leaked_descriptor_is_closed_on_exec(target)
    }

    /// The soft limit, and on macOS also `kern.maxfilesperproc`, which XNU
    /// enforces on `F_DUPFD` whatever the soft limit says and which scales
    /// with installed memory.
    fn usable_descriptor_limit() -> libc::c_int {
        let mut limits = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        assert_eq!(
            unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limits) },
            0,
            "getrlimit: {}",
            io::Error::last_os_error()
        );
        let soft = limits.rlim_cur.min(libc::c_int::MAX as libc::rlim_t) as libc::c_int;
        #[cfg(target_os = "macos")]
        let soft = soft.min(macos_descriptor_limit().expect("kern.maxfilesperproc") as libc::c_int);
        soft
    }

    #[test]
    fn darwin_major_reads_the_leading_number() {
        assert_eq!(darwin_major(b"25.6.0"), 25);
        assert_eq!(darwin_major(b"20.1.0\0"), 20);
        assert_eq!(darwin_major(b"19.6.0"), 19);
        assert_eq!(darwin_major(b""), 0);
        assert_eq!(darwin_major(b"x"), 0);
    }

    fn dirent64(name: &[u8]) -> Vec<u8> {
        // Synthetic linux_dirent64, including a NUL and alignment padding.
        let mut record = vec![0; (19 + name.len() + 1).next_multiple_of(8)];
        let len = record.len() as u16;
        record[16..18].copy_from_slice(&len.to_ne_bytes());
        record[18] = 10; // DT_LNK, as in /proc/self/fd.
        record[19..19 + name.len()].copy_from_slice(name);
        record
    }

    #[test]
    fn getdents64_parser_visits_numeric_names_and_skips_dot_entries() -> io::Result<()> {
        // Start at an unaligned address to reject reliance on struct casts.
        let mut records = vec![0xff];
        for name in [b".".as_slice(), b"..", b"0", b"5000", b"2147483647"] {
            records.extend(dirent64(name));
        }
        let mut fds = Vec::new();
        for_each_proc_fd(&records[1..], |fd| {
            fds.push(fd);
            Ok(())
        })?;
        assert_eq!(fds, [0, 5000, 2_147_483_647]);
        Ok(())
    }

    #[test]
    fn getdents64_parser_rejects_incomplete_or_invalid_records() {
        let valid = dirent64(b"5000");
        for end in 1..valid.len() {
            assert_eq!(
                for_each_proc_fd(&valid[..end], |_| Ok(()))
                    .unwrap_err()
                    .raw_os_error(),
                Some(libc::EIO),
                "truncated at byte {end}"
            );
        }
        for len in [0_u16, 19, 4096] {
            let mut invalid = valid.clone();
            invalid[16..18].copy_from_slice(&len.to_ne_bytes());
            assert!(for_each_proc_fd(&invalid, |_| Ok(())).is_err());
        }
        let mut no_nul = valid.clone();
        no_nul[19..].fill(b'1');
        assert!(for_each_proc_fd(&no_nul, |_| Ok(())).is_err());
        for name in [b"".as_slice(), b"-1", b"5x", b"2147483648"] {
            assert!(for_each_proc_fd(&dirent64(name), |_| Ok(())).is_err());
        }
        assert_eq!(
            for_each_proc_fd(&valid, |_| Err(io::Error::from_raw_os_error(libc::EPERM)))
                .unwrap_err()
                .raw_os_error(),
            Some(libc::EPERM)
        );
    }

    fn assert_leaked_descriptor_is_closed_on_exec(min_fd: libc::c_int) -> anyhow::Result<()> {
        let source = File::open("/dev/null")?;
        let leaked_fd = unsafe { libc::fcntl(source.as_raw_fd(), libc::F_DUPFD, min_fd) };
        assert!(
            leaked_fd >= min_fd,
            "duplicate test descriptor: {}",
            io::Error::last_os_error()
        );
        let leaked = unsafe { FileDescriptor::from_raw_fd(leaked_fd) };
        let descriptor_flags = unsafe { libc::fcntl(leaked_fd, libc::F_GETFD) };
        assert!(descriptor_flags >= 0, "read descriptor flags");
        assert_eq!(descriptor_flags & libc::FD_CLOEXEC, 0);

        assert_descriptor_is_closed_on_exec(leaked_fd)?;
        drop(leaked);
        Ok(())
    }

    fn assert_descriptor_is_closed_on_exec(leaked_fd: libc::c_int) -> anyhow::Result<()> {
        let (master, slave) = openpty(PtySize::default())?;
        let mut command = CommandBuilder::new(std::env::current_exe()?);
        command.args([
            "--ignored",
            "inherited_descriptor_probe",
            "--nocapture",
            "--test-threads=1",
        ]);
        command.env(INHERITED_FD_ENV, leaked_fd.to_string());
        let mut child = slave.spawn_command(command)?;
        drop(slave);

        let status = child.wait()?;
        if !status.success() {
            let mut output = String::new();
            master.try_clone_reader()?.read_to_string(&mut output)?;
            eprintln!("descriptor probe output: {output}");
        }
        assert!(status.success(), "descriptor probe failed: {}", status);
        Ok(())
    }

    /// A caller that checked its directory must not have the child relocated
    /// to HOME when the directory disappears before the spawn.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_missing_required_cwd_fails_the_spawn() -> anyhow::Result<()> {
        let missing = std::env::temp_dir().join(format!(
            "portable-pty-spawn-missing-cwd-{}",
            std::process::id()
        ));
        assert!(!missing.exists());
        let (_master, slave) = openpty(PtySize::default())?;
        let mut command = CommandBuilder::new("/bin/sh");
        command.args(["-c", "exit 0"]);
        command.cwd(&missing);
        command.set_require_cwd(true);
        assert!(
            slave.spawn_command(command).is_err(),
            "the child started somewhere other than its required directory"
        );
        Ok(())
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn kernel_descriptor_list_tracks_an_open_descriptor() -> anyhow::Result<()> {
        assert!(
            kernel_lists_every_open_fd(),
            "macOS 11 or later is required"
        );
        // Other test threads open and close descriptors concurrently, so this
        // checks only a probe far above the busy low numbers, where a close
        // is not immediately reused. Half the limit stays clear of the
        // near-limit test running beside it.
        let far = (usable_descriptor_limit() / 2).min(1_000);
        if far < 64 {
            eprintln!("skipped: descriptor limit {} is too low", far * 2);
            return Ok(());
        }
        let source = File::open("/dev/null")?;
        let probe = unsafe { libc::fcntl(source.as_raw_fd(), libc::F_DUPFD, far) };
        assert!(
            probe >= far,
            "duplicate test descriptor: {}",
            io::Error::last_os_error()
        );
        let mut list = vec![
            libc::proc_fdinfo {
                proc_fd: 0,
                proc_fdtype: 0,
            };
            FD_LIST_CAPACITY
        ];
        let scratch = FdListScratch {
            force_fallback: false,
            addr: list.as_mut_ptr() as usize,
            capacity: list.len(),
        };
        // The kernel writes through `scratch.addr`, so each check reads a
        // fresh slice from that pointer instead of borrowing `list`.
        let lists_probe = || {
            let count = list_open_fds(scratch).expect("descriptor list");
            unsafe { std::slice::from_raw_parts(scratch.addr as *const libc::proc_fdinfo, count) }
                .iter()
                .any(|info| info.proc_fd == probe)
        };

        assert!(lists_probe(), "open descriptor {} missing", probe);
        assert_eq!(unsafe { libc::close(probe) }, 0);
        assert!(!lists_probe(), "closed descriptor {} still listed", probe);
        drop(list);
        Ok(())
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_full_descriptor_list_falls_back_to_the_sweep() {
        // Standard input, output, and error alone fill a one-entry buffer, so
        // the list reports possible truncation instead of a partial answer.
        let mut list = [libc::proc_fdinfo {
            proc_fd: 0,
            proc_fdtype: 0,
        }];
        let scratch = FdListScratch {
            force_fallback: false,
            addr: list.as_mut_ptr() as usize,
            capacity: list.len(),
        };
        assert_eq!(list_open_fds(scratch), None);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn exec_failure_for_nonexistent_interpreter_is_reported() -> anyhow::Result<()> {
        const MISSING_INTERPRETER: &str = "/portable-pty-test-interpreter-does-not-exist";
        assert!(!std::path::Path::new(MISSING_INTERPRETER).exists());

        let script = std::env::temp_dir().join(format!(
            "portable-pty-missing-interpreter-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&script);
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&script)?;
        writeln!(file, "#!{MISSING_INTERPRETER}")?;
        drop(file);
        let mut permissions = std::fs::metadata(&script)?.permissions();
        permissions.set_mode(0o700);
        std::fs::set_permissions(&script, permissions)?;

        let (_master, slave) = openpty(PtySize::default())?;
        // CommandBuilder rejects an absent program before fork, so a missing
        // shebang interpreter is needed to make exec itself return ENOENT.
        let result = slave.spawn_command(CommandBuilder::new(&script));
        let _ = std::fs::remove_file(&script);

        let error = match result {
            Ok(mut child) => {
                let _ = child.kill();
                let _ = child.wait();
                anyhow::bail!("spawn reported success after exec failed");
            }
            Err(error) => error,
        };
        assert_eq!(
            error
                .downcast_ref::<io::Error>()
                .and_then(io::Error::raw_os_error),
            Some(libc::ENOENT),
            "unexpected spawn error: {:#}",
            error
        );
        Ok(())
    }

    #[test]
    fn pre_exec_descriptor_sweep_has_no_allocating_source_shapes() {
        // This vendored crate cannot depend on Kettle's test-support crate;
        // its one trailing test module makes this local split sufficient.
        let source = include_str!("unix.rs")
            .split_once("\n#[cfg(test)]\nmod tests {")
            .expect("trailing tests module")
            .0;
        let hook = source
            .split_once(".pre_exec(move || {")
            .expect("pre_exec hook")
            .1
            .split_once("                    Ok(())")
            .expect("end of pre_exec hook")
            .0;
        let sweep_name = if source.contains("fn mark_random_fds_cloexec") {
            "fn mark_random_fds_cloexec"
        } else {
            "fn close_random_fds"
        };
        let sweep = source
            .split_once(sweep_name)
            .expect("descriptor sweep helper")
            .1
            .split_once("\n}\n\nimpl PtyFd")
            .expect("end of descriptor sweep helper")
            .0;
        // The macOS descriptor list runs in the same child, so it must stay
        // inside the guarded span.
        for helper in ["fn list_open_fds", "fn mark_listed_fds_cloexec"] {
            assert!(sweep.contains(helper), "{} left the guarded span", helper);
        }

        // Holding the allocator across fork is not a deterministic test setup,
        // so guard the hook and its fd sweep against known allocating APIs.
        for forbidden in [
            "std::fs", "read_dir", "Vec", "String", "OsString", "vec!", "format!", ".collect",
            "Box",
        ] {
            assert!(!hook.contains(forbidden), "pre_exec uses {}", forbidden);
            assert!(!sweep.contains(forbidden), "fd sweep uses {}", forbidden);
        }
        assert!(
            hook.contains("libc::SIGPIPE"),
            "pre_exec must reset SIGPIPE to SIG_DFL"
        );
    }

    fn read_until(
        reader: &mut dyn Read,
        expected: &[u8],
        timeout: Duration,
    ) -> io::Result<Vec<u8>> {
        let deadline = Instant::now() + timeout;
        let mut output = Vec::new();
        let mut buf = [0; 256];

        loop {
            match reader.read(&mut buf) {
                Ok(0) => {}
                Ok(len) => {
                    output.extend_from_slice(&buf[..len]);
                    if output
                        .windows(expected.len())
                        .any(|window| window == expected)
                    {
                        return Ok(output);
                    }
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) => {}
                Err(error) => return Err(error),
            }

            if Instant::now() >= deadline {
                return Ok(output);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn dropping_writer_does_not_submit_partial_line() -> anyhow::Result<()> {
        let (master, slave) = openpty(PtySize::default())?;
        let master_fd = master.fd.as_raw_fd();
        let flags = unsafe { libc::fcntl(master_fd, libc::F_GETFL) };
        assert!(
            flags >= 0,
            "read master status flags: {}",
            io::Error::last_os_error()
        );
        assert_eq!(
            unsafe { libc::fcntl(master_fd, libc::F_SETFL, flags | libc::O_NONBLOCK) },
            0,
            "make test PTY nonblocking: {}",
            io::Error::last_os_error()
        );

        let mut reader = master.try_clone_reader()?;
        let marker =
            std::env::temp_dir().join(format!("portable-pty-drop-writer-{}", std::process::id()));
        let _ = std::fs::remove_file(&marker);
        let mut command = CommandBuilder::new("/bin/sh");
        command.args([
            "-c",
            "printf 'READY\\n'; IFS= read -r line; eval \"$line\"; printf 'EXECUTED:\\n'",
        ]);
        command.env("PTY_DROP_MARKER", marker.as_os_str());
        let mut child = slave.spawn_command(command)?;
        drop(slave);

        let ready = read_until(&mut *reader, b"READY", Duration::from_secs(2))?;
        assert!(
            ready
                .windows(b"READY".len())
                .any(|window| window == b"READY"),
            "test child did not become ready; output={:?}",
            String::from_utf8_lossy(&ready)
        );

        let partial_line = b"touch \"$PTY_DROP_MARKER\"";
        let mut writer = master.take_writer()?;
        writer.write_all(partial_line)?;
        drop(writer);

        let after_drop = read_until(&mut *reader, b"EXECUTED:", Duration::from_millis(300))?;
        let executed = after_drop
            .windows(b"EXECUTED:".len())
            .any(|window| window == b"EXECUTED:");
        let marker_created = marker.exists();

        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_file(&marker);

        assert!(
            !executed && !marker_created,
            "dropping the writer executed the partial line; marker_created={marker_created}, output={:?}",
            String::from_utf8_lossy(&after_drop)
        );
        Ok(())
    }
}
