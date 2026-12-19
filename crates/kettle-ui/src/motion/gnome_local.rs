//! GNOME's own animation switch, `org.gnome.desktop.interface
//! enable-animations`, read with `gsettings` in a GNOME session whose
//! Settings portal gives no answer: there is none, or it exports neither
//! `reduced-motion` nor GNOME's key. Finding `gsettings` and each read run
//! on the watch's own thread. A read is bounded in time and output, and its
//! child is killed and reaped when it overruns or the watch is dropped.
//! Dropping the watch never waits on the filesystem: it stops the thread and
//! waits for it only briefly, and a thread held in a lookup or a spawn ends
//! on its own once that returns, starting no child.

use std::ffi::OsStr;
use std::io::Read as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::Reading;

/// How long one read may take before it is killed; the first read's time
/// includes finding `gsettings`.
const TIMEOUT: Duration = Duration::from_secs(2);
/// How long dropping the watch waits for its thread before leaving it to
/// end on its own.
const JOIN: Duration = Duration::from_millis(500);
/// How often the switch is read again, so a change applies live.
const REFRESH: Duration = Duration::from_secs(30);
/// More output than `true` or `false` is not an answer.
const MAX_OUTPUT: usize = 64;
/// How long the read waits between looks at the child.
const POLL: Duration = Duration::from_millis(5);

const PENDING: u8 = 0;
const UNAVAILABLE: u8 = 1;
const OFF: u8 = 2;
const ON: u8 = 3;

/// Whether `XDG_CURRENT_DESKTOP` names GNOME or a desktop that keeps its
/// animation switch in GNOME's schema (GNOME Classic and Flashback, Ubuntu's
/// `ubuntu:GNOME`, Unity).
pub(crate) fn gnome_like(desktop: Option<&OsStr>) -> bool {
    desktop.and_then(OsStr::to_str).is_some_and(|desktop| {
        desktop.split(':').any(|name| {
            let name = name.trim().to_ascii_lowercase();
            name.starts_with("gnome") || name == "unity"
        })
    })
}

/// One item for each absolute entry of `path` (`PATH`), in order: its
/// `gsettings` if this process may run it, `None` if not. Each entry is
/// looked at only when the caller asks for its item, so the caller can stop
/// between entries; relative entries are skipped, and so is a file it may
/// not run, so one earlier in `PATH` cannot hide a working one.
pub(crate) fn gsettings_candidates(
    path: Option<&OsStr>,
) -> impl Iterator<Item = Option<PathBuf>> + use<> {
    let dirs: Vec<PathBuf> =
        path.map_or_else(Vec::new, |path| std::env::split_paths(path).collect());
    dirs.into_iter()
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("gsettings"))
        .map(|file| {
            (std::fs::metadata(&file).is_ok_and(|meta| meta.is_file()) && runnable(&file))
                .then_some(file)
        })
}

/// Whether this process may execute `file`, as the kernel decides it for
/// the effective user: the owner's bits for the owner, whatever the group's
/// and others' say.
fn runnable(file: &std::path::Path) -> bool {
    use std::os::unix::ffi::OsStrExt as _;
    let Ok(file) = std::ffi::CString::new(file.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: file is a NUL-terminated path that outlives the call, which
    // reads it and writes nothing.
    unsafe { libc::faccessat(libc::AT_FDCWD, file.as_ptr(), libc::X_OK, libc::AT_EACCESS) == 0 }
}

/// The `gsettings` command that reads the switch.
pub(crate) fn gsettings_get(program: PathBuf) -> Command {
    let mut command = Command::new(program);
    command.args(["get", "org.gnome.desktop.interface", "enable-animations"]);
    command
}

fn parse(output: &[u8]) -> Option<bool> {
    match std::str::from_utf8(output).ok()?.trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn stopped(stop: &mpsc::Receiver<()>) -> bool {
    !matches!(stop.try_recv(), Err(mpsc::TryRecvError::Empty))
}

fn ready(pipe: &std::process::ChildStdout) -> std::io::Result<bool> {
    use std::os::fd::AsRawFd as _;
    loop {
        let mut poll = libc::pollfd {
            fd: pipe.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: poll is writable storage for one pollfd, and pipe keeps its
        // descriptor open during the call.
        let result = unsafe { libc::poll(&mut poll, 1, 0) };
        if result >= 0 {
            return Ok(result != 0);
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// What one read came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Read {
    /// The command ran: `Some` for a `true` or `false` answer from a
    /// successful run, `None` for anything else or one cut short.
    Ran(Option<bool>),
    /// The command could not be started: a missing interpreter, a file the
    /// kernel refuses to run, or any other spawn error.
    Unstartable,
    /// The deadline had passed or the stop had come, so nothing started.
    Late,
}

/// Run `command` and read the switch from its output. Once `deadline`
/// passes or `stop` says to, a child it has started is killed and reaped,
/// and past either it starts none. Nothing here blocks on the child.
pub(crate) fn read(command: &mut Command, deadline: Instant, stop: &mpsc::Receiver<()>) -> Read {
    if Instant::now() >= deadline || stopped(stop) {
        return Read::Late;
    }
    let Ok(mut child) = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return Read::Unstartable;
    };
    let mut output = Vec::new();
    let answer = child.stdout.take().and_then(|mut pipe| {
        let mut buffer = [0; MAX_OUTPUT + 1];
        let mut status = None;
        loop {
            if Instant::now() >= deadline || stopped(stop) {
                return None;
            }
            if ready(&pipe).ok()? {
                let count = match pipe.read(&mut buffer) {
                    Ok(count) => count,
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => return None,
                };
                if count != 0 {
                    if output.len() + count > MAX_OUTPUT {
                        return None;
                    }
                    output.extend_from_slice(&buffer[..count]);
                    continue;
                }
            }
            if let Some(status) = status {
                return Some(status);
            }
            status = child.try_wait().ok()?;
            if status.is_none() {
                let rest = deadline.saturating_duration_since(Instant::now());
                if !matches!(
                    stop.recv_timeout(POLL.min(rest)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ) {
                    return None;
                }
            }
        }
    });
    Read::Ran(match answer {
        Some(status) if status.success() => parse(&output),
        Some(_) => None,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            None
        }
    })
}

/// GNOME's switch as its own thread last read it, again every `REFRESH`.
/// A failed read before any answer leaves it unavailable; a failed read
/// after one keeps that answer. The first answer is pending for at most
/// `TIMEOUT` from the start, even while the thread is held in the
/// filesystem.
pub(crate) struct LocalWatch {
    state: Arc<AtomicU8>,
    pending_until: Instant,
    stop: Option<mpsc::Sender<()>>,
    /// Disconnects when the thread ends.
    done: Option<mpsc::Receiver<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl LocalWatch {
    /// Nothing to read: not a GNOME session.
    pub(crate) fn unavailable() -> Self {
        Self {
            state: Arc::new(AtomicU8::new(UNAVAILABLE)),
            pending_until: Instant::now(),
            stop: None,
            done: None,
            thread: None,
        }
    }

    /// Read the switch on a thread with the commands `candidates` yields
    /// there, so finding `gsettings` stays off the caller's thread too; an
    /// item may be `None`, a place that had none. A read tries them in
    /// order, moving on from one that cannot be started, and checks its
    /// deadline and stop before asking for each item, so a lookup held past
    /// either is the last; the first that runs is kept for the refreshes
    /// until it cannot be started either, and then the search runs again.
    /// With no candidate, or no thread, the switch is unavailable. `wake`
    /// runs when the reading changes.
    pub(crate) fn start<C, I>(candidates: C, wake: kettle_core::Waker) -> Self
    where
        C: FnMut() -> I + Send + 'static,
        I: IntoIterator,
        I::Item: Into<Option<Command>>,
    {
        Self::start_with(candidates, wake, REFRESH, TIMEOUT)
    }

    fn start_with<C, I>(
        mut candidates: C,
        wake: kettle_core::Waker,
        refresh: Duration,
        timeout: Duration,
    ) -> Self
    where
        C: FnMut() -> I + Send + 'static,
        I: IntoIterator,
        I::Item: Into<Option<Command>>,
    {
        let started = Instant::now();
        let state = Arc::new(AtomicU8::new(PENDING));
        let worker_state = state.clone();
        let (stop, stopped) = mpsc::channel();
        let (finished, done) = mpsc::channel::<()>();
        let publish = move |value: u8| {
            if worker_state.swap(value, Ordering::AcqRel) != value {
                wake();
            }
        };
        let thread = std::thread::Builder::new()
            .name("kettle-gnome-motion".into())
            .spawn(move || {
                let _finished = finished;
                let mut deadline = started + timeout;
                let mut kept: Option<Command> = None;
                let mut answered = false;
                loop {
                    let answer = 'read: {
                        if let Some(command) = kept.as_mut() {
                            match read(command, deadline, &stopped) {
                                Read::Ran(answer) => break 'read answer,
                                Read::Late => break 'read None,
                                Read::Unstartable => kept = None,
                            }
                        }
                        let mut search = candidates().into_iter();
                        loop {
                            if Instant::now() >= deadline || self::stopped(&stopped) {
                                break 'read None;
                            }
                            let Some(item) = search.next() else {
                                break 'read None;
                            };
                            let Some(mut command) = item.into() else {
                                continue;
                            };
                            match read(&mut command, deadline, &stopped) {
                                Read::Ran(answer) => {
                                    kept = Some(command);
                                    break 'read answer;
                                }
                                Read::Late => break 'read None,
                                Read::Unstartable => {}
                            }
                        }
                    };
                    match answer {
                        Some(enabled) => {
                            answered = true;
                            publish(if enabled { ON } else { OFF });
                        }
                        None if !answered => publish(UNAVAILABLE),
                        None => {}
                    }
                    if !matches!(
                        stopped.recv_timeout(refresh),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ) {
                        return;
                    }
                    deadline = Instant::now() + timeout;
                }
            });
        match thread {
            Ok(thread) => Self {
                state,
                pending_until: started + timeout,
                stop: Some(stop),
                done: Some(done),
                thread: Some(thread),
            },
            Err(error) => {
                log::debug!("GNOME animation setting reader unavailable: {error}");
                Self::unavailable()
            }
        }
    }

    pub(crate) fn reading(&self) -> Reading<bool> {
        match self.state.load(Ordering::Acquire) {
            PENDING if Instant::now() < self.pending_until => Reading::Pending,
            OFF => Reading::Value(false),
            ON => Reading::Value(true),
            _ => Reading::Unavailable,
        }
    }

    /// Deadline when an unanswered first read stops counting as pending.
    pub(crate) fn pending_until(&self, now: Instant) -> Option<Instant> {
        (self.state.load(Ordering::Acquire) == PENDING && now < self.pending_until)
            .then_some(self.pending_until)
    }
}

impl Drop for LocalWatch {
    fn drop(&mut self) {
        // Closing the channel stops a read in progress (its child is killed
        // and reaped) or the wait for the next one, within a poll. A thread
        // held in a lookup or a spawn instead is left to end on its own: it
        // starts no child after the stop and kills and reaps one it has.
        drop(self.stop.take());
        if let (Some(thread), Some(done)) = (self.thread.take(), self.done.take())
            && !matches!(
                done.recv_timeout(JOIN),
                Err(mpsc::RecvTimeoutError::Timeout)
            )
        {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
#[path = "gnome_local_tests.rs"]
mod tests;
