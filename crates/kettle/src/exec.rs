//! `kettle exec` runs a command under a real PTY with full VT emulation,
//! headlessly (no GPU, no window, no winit), and streams its output to this
//! process's real stdout.
//!
//! This is the non-interactive half of "agents work great with kettle". An AI
//! agent (or any script) gets: a real TTY for the child (so `ls --color`,
//! `python -c`, `git` etc. behave exactly as in a terminal), verbatim output
//! on a real pipe (`kettle exec -- … | grep`), and the child's true exit code
//! propagated as kettle's own. The interactive half is the GUI; the
//! programmatic-control half is `kettle ctl` / `kettle mcp`.
//!
//! Design notes:
//!   - The engine is `kettle_core::Terminal`, which is fully GUI-decoupled: it
//!     owns the PTY + the alacritty VT state machine and ships verbatim output
//!     bytes on a sidechannel. We drive it with a no-op waker, a lossless
//!     bounded output queue, and a lossless event channel. The output queue
//!     backpressures a fast child when stdout is slow instead of growing heap.
//!   - We MUST forward `TermEvent::PtyWrite` (and the other reply-bearing
//!     events) back to the PTY. Those are the child's terminal-query answers
//!     (DA1, DSR cursor-position, text-area size, OSC color queries). Without
//!     them a TUI hangs — and on Windows the ConPTY layer withholds the
//!     child's clean teardown until its startup `ESC[6n` is answered, so
//!     `try_wait` never reports the exit. This is the load-bearing detail.
//!   - On Windows the GUI subsystem is no obstacle: `main` already runs
//!     `attach_parent_console_if_needed()`, which leaves an inherited stdout
//!     pipe untouched, so `kettle exec` under Claude Code / a shell pipe gets a
//!     real pipe on all three std handles.
//!
//! This module is bin-side and deliberately has NO `kettle_ui` / winit
//! dependency — a source-scan drift guard pins that ("headless means
//! headless"). It reuses `kettle_render`'s pure VT-reply helpers only.

#[cfg(any(target_os = "linux", test))]
mod adopted;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use kettle_core::{
    CursorShape, PtyEofProgress, PtyGeometry, PtyOutputSender, PtyReadProgress, PtyReadStatus,
    PtyStdin, TermEvent, Terminal, TerminalCapabilities, Waker, WorkingDirectoryPolicy,
};

/// How long to keep draining output after the child exits before we stop and
/// report the code. Doubles as the ConPTY late-repaint mitigation: ConPTY's
/// screen-differ can emit a final paint after the child is gone. Same order of
/// magnitude as the dev-record reap settle.
const SETTLE: Duration = Duration::from_millis(60);
/// How long an exit event may lead the authoritative child status.
/// `wait_for_exit_code` polls up to this long for a killed child's status
/// during teardown.
const CHILD_EXIT_STATUS_WAIT: Duration = Duration::from_millis(250);
/// How long ConPTY may keep its reader alive after the child is gone before
/// ordinary completion closes the pseudoconsole to obtain a real EOF.
///
/// The close runs off-thread while the output reader remains live, as required
/// by older Windows versions. Quiet is only permission to begin that close;
/// it is never permission to report success with a reader still able to emit.
const CONPTY_DRAIN_GRACE: Duration = Duration::from_millis(750);
/// A command must never report the child's success while its PTY reader could
/// still deliver bytes. Bound the wait so a leaked Unix slave descriptor or a
/// stuck ConPTY close becomes an explicit internal failure rather than either
/// an infinite hang or successful completion with truncated output.
const PTY_EOF_TIMEOUT: Duration = Duration::from_secs(5);
/// Semantic events emitted by the VT parser. A full queue is a fail-command
/// condition because silently dropping a reply request can deadlock the child.
const PTY_EVENT_QUEUE_DEPTH: usize = 1024;
/// Bound each owner-loop output slice so a producer that continuously refills
/// the bounded handoff cannot starve timeout, cancellation, or child reaping.
const OUTPUT_SLICE_MESSAGES: usize = 16;
const OUTPUT_SLICE_BYTES: usize = 1024 * 1024;
/// Rendered stdout commands waiting behind the writer currently in the OS.
/// One additional command may remain on the lifecycle thread, keeping memory
/// bounded while leaving timeout/cancellation checks runnable.
const OUTPUT_WRITER_QUEUE_DEPTH: usize = 4;
/// The longest the lifecycle loop waits between turns while nothing arrives,
/// which bounds how late it notices a timeout, cancellation, or child exit.
const IDLE_TURN: Duration = Duration::from_millis(8);
/// How long a stopped run waits for the stdout writer to confirm its final
/// command. A consumer that is reading accepts it in microseconds on an idle
/// machine, but a loaded one can take tens of milliseconds just to schedule
/// the writer thread: a macOS CI runner took over 70 ms to deliver three short
/// events. Missing the bound drops the JSON exit event and prints a false
/// warning, while the bound only costs time when the consumer has truly
/// stalled, so it is set well above that.
const FINAL_WRITE_GRACE: Duration = Duration::from_millis(250);
/// Apply the same lifecycle fairness to semantic events. The queue remains
/// substantially deeper so a short burst can be absorbed without loss.
const EVENT_SLICE_MESSAGES: usize = 256;
/// Healthy local recording sinks finish well inside this bound. Crossing it is
/// treated as an observable persistence failure instead of extending command
/// completion indefinitely. Imposed stops reuse this grace, adding at most
/// 2 s to the existing stop teardown before detaching a stalled writer.
const RECORD_FINISH_TIMEOUT: Duration = Duration::from_secs(2);

/// Exit code whenever the complete `--timeout` deadline expires (coreutils
/// `timeout(1)` convention). A collected child status does not override an
/// incomplete lossless-output contract.
pub const EXIT_TIMEOUT: i32 = 124;
/// Exit code when stdout cannot accept the complete child stream (`EX_IOERR`).
pub const EXIT_OUTPUT_DELIVERY: i32 = 74;
/// Exit code for an internal kettle error (spawn failure, no PTY, bad args).
pub const EXIT_INTERNAL: i32 = 125;
/// Internal exit status when an MCP request cancels a running headless child.
pub const EXIT_CANCELLED: i32 = 130;

#[derive(Clone, Debug, Eq, PartialEq)]
struct OutputDeliveryError(String);

impl OutputDeliveryError {
    fn unexpected(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl From<std::io::Error> for OutputDeliveryError {
    fn from(error: std::io::Error) -> Self {
        Self(error.to_string())
    }
}

impl std::fmt::Display for OutputDeliveryError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

type OutputResult<T> = Result<T, OutputDeliveryError>;

#[derive(Clone, Copy)]
enum LifecycleStop {
    Cancellation,
    Deadline,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PtyTransportEnd {
    Pending,
    Eof,
    Failed,
    EofTimeout,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PtyDrainFailure {
    Read,
    EofTimeout,
    #[cfg(windows)]
    Containment,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PtyDrainDecision {
    Wait,
    CloseTransport,
    Finished,
    Failed(PtyDrainFailure),
}

fn observed_pty_transport_end(
    channel_disconnected: bool,
    reader_status: PtyReadStatus,
) -> PtyTransportEnd {
    match reader_status {
        // The failure is sticky, but the pump publishes it before its terminal
        // marker can pass chunks already admitted to the parser. Wait for the
        // raw sender to disconnect so those chunks can reach stdout first; the
        // final decision remains failure and can never become success.
        PtyReadStatus::Failed => {
            if channel_disconnected {
                PtyTransportEnd::Failed
            } else {
                PtyTransportEnd::Pending
            }
        }
        PtyReadStatus::EofTimeout => {
            if channel_disconnected {
                PtyTransportEnd::EofTimeout
            } else {
                PtyTransportEnd::Pending
            }
        }
        PtyReadStatus::Eof => {
            if channel_disconnected {
                PtyTransportEnd::Eof
            } else {
                PtyTransportEnd::Pending
            }
        }
        // A sender disappearing without first publishing an orderly EOF is a
        // reader failure too. This catches panic/thread-exit paths in addition
        // to explicit read errors.
        PtyReadStatus::Reading => {
            if channel_disconnected {
                PtyTransportEnd::Failed
            } else {
                PtyTransportEnd::Pending
            }
        }
    }
}

fn latest_pty_activity(
    child_gone_at: Instant,
    delivered_at: Instant,
    source_read_at: Instant,
) -> Instant {
    std::cmp::max(child_gone_at, std::cmp::max(delivered_at, source_read_at))
}

/// Decide whether a child whose process status is already gone has finished
/// producing observable PTY output.
///
/// The platform distinction is intentional. ConPTY can retain its reader
/// handle after the child and final repaint are gone, so Windows needs a
/// bounded quiet fallback. A Unix reader owns the sole raw-output sender and
/// drops it after `read` reaches EOF; elapsed time can bound that wait but can
/// never turn it into success. `transport_idle` keeps that hard bound from
/// overriding bytes already queued for delivery or a busy stdout worker.
fn pty_drain_decision(
    conpty_may_outlive_child: bool,
    transport_end: PtyTransportEnd,
    child_gone_for: Duration,
    transport_quiet_for: Duration,
    transport_idle: bool,
    source_pending_chunks: usize,
) -> PtyDrainDecision {
    match transport_end {
        PtyTransportEnd::Eof => {
            return if !transport_idle {
                // The parser may have published a chunk to the stdout worker
                // before dying without retiring its source-side count. The
                // count can no longer reach zero, but the admitted write is
                // still real work and must drain before the read failure wins.
                PtyDrainDecision::Wait
            } else if source_pending_chunks == 0 {
                PtyDrainDecision::Finished
            } else {
                // The raw sender is gone, so no reader remains that can retire
                // this count. Once downstream output is idle, waiting would
                // hang forever after a reader panic.
                PtyDrainDecision::Failed(PtyDrainFailure::Read)
            };
        }
        PtyTransportEnd::Failed => {
            return if !transport_idle {
                // Failure is sticky, but already-admitted stdout must finish
                // before the lifecycle reports it and exits the process.
                PtyDrainDecision::Wait
            } else {
                // Channel disconnection proves the sole parser is gone. Any
                // remaining source count is irreducible, so fail as soon as
                // downstream delivery is idle rather than waiting forever.
                PtyDrainDecision::Failed(PtyDrainFailure::Read)
            };
        }
        PtyTransportEnd::EofTimeout => {
            return if !transport_idle {
                PtyDrainDecision::Wait
            } else {
                PtyDrainDecision::Failed(PtyDrainFailure::EofTimeout)
            };
        }
        PtyTransportEnd::Pending => {}
    }
    if conpty_may_outlive_child {
        if transport_idle
            && source_pending_chunks == 0
            && transport_quiet_for >= SETTLE + CONPTY_DRAIN_GRACE
        {
            PtyDrainDecision::CloseTransport
        } else {
            PtyDrainDecision::Wait
        }
    } else if transport_idle && source_pending_chunks == 0 && child_gone_for >= PTY_EOF_TIMEOUT {
        PtyDrainDecision::Failed(PtyDrainFailure::EofTimeout)
    } else {
        PtyDrainDecision::Wait
    }
}

/// Production platform selection for PTY completion.
///
/// Keeping `cfg!(windows)` inside this seam lets native tests pin the actual
/// selection instead of testing only a helper with hand-written booleans.
fn native_pty_drain_decision(
    transport_end: PtyTransportEnd,
    child_gone_for: Duration,
    transport_quiet_for: Duration,
    transport_idle: bool,
    source_pending_chunks: usize,
) -> PtyDrainDecision {
    pty_drain_decision(
        cfg!(windows),
        transport_end,
        child_gone_for,
        transport_quiet_for,
        transport_idle,
        source_pending_chunks,
    )
}

fn lifecycle_stop_code(stop: LifecycleStop, _child_exit_code: Option<i32>) -> i32 {
    match stop {
        LifecycleStop::Cancellation => EXIT_CANCELLED,
        // The deadline covers the complete operation, including lossless PTY
        // delivery. A known child status cannot turn an incomplete stream into
        // success once that deadline has expired.
        LifecycleStop::Deadline => EXIT_TIMEOUT,
    }
}

/// How the child's output is rendered to stdout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputMode {
    /// Verbatim PTY bytes (default) — exactly what the child wrote.
    Raw,
    /// ANSI escape sequences stripped — plain text for log assertions.
    StripAnsi,
    /// One JSON object per line: start / output / title / exit events.
    Json,
}

/// Parsed `kettle exec` options.
#[derive(Debug, Clone)]
pub struct ExecOpts {
    pub argv: Vec<String>,
    pub cols: u16,
    pub rows: u16,
    pub cwd: Option<PathBuf>,
    pub timeout: Option<Duration>,
    pub mode: OutputMode,
    /// Asciicast (.cast) record path — verbatim output + resize audit trail.
    pub record: Option<PathBuf>,
    /// Forward this process's stdin to the PTY (set for pipe/file/socket stdin
    /// — see `stdin_is_pipe`).
    pub forward_stdin: bool,
}

pub use kettle_vt::AnsiStripper;

#[cfg(test)]
const MAX_CONTROL_SEQUENCE_BYTES: usize = kettle_vt::control::MAX_CONTROL_SEQUENCE_BYTES;

/// A private handle to this process's standard output for exec and MCP.
///
/// The output worker flushes every command. A duplicate descriptor avoids
/// the global stdout lock and keeps failed writes out of the runtime's
/// exit-time flush.
///
/// Windows keeps the standard handle deliberately: it has no SIGPIPE, and
/// `Stdout` there transcodes to UTF-16 for `WriteConsoleW`. Raw handle writes
/// would emit UTF-8 bytes for the console's active code page to misread
/// whenever stdout is a console rather than a pipe.
#[cfg(unix)]
pub(crate) fn stdout_sink() -> std::io::Result<std::fs::File> {
    use std::os::fd::AsFd as _;
    let sink = std::fs::File::from(std::io::stdout().as_fd().try_clone_to_owned()?);
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd as _;
        // Darwin delivers pipe SIGPIPE process-wide, even if the writer
        // blocks it. Suppress it on this descriptor so EPIPE reaches cleanup.
        // SAFETY: sink owns a live descriptor; F_SETNOSIGPIPE takes an integer.
        if unsafe { libc::fcntl(sink.as_raw_fd(), libc::F_SETNOSIGPIPE, 1) } == -1 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(sink)
}

#[cfg(not(unix))]
pub(crate) fn stdout_sink() -> std::io::Result<std::io::Stdout> {
    Ok(std::io::stdout())
}

/// Run `kettle exec` end to end; returns the process exit code to propagate.
pub fn run_exec(opts: ExecOpts, capture_tail: bool) -> i32 {
    // Only a CLI process installs handlers; concurrent in-process captures must
    // never change the MCP server's process-global signal dispositions.
    #[cfg(unix)]
    let signals = match ExecSignals::register() {
        Ok(signals) => signals,
        Err(error) => {
            let _ = writeln!(
                std::io::stderr(),
                "kettle exec: cannot register cancellation signals: {error}"
            );
            return EXIT_INTERNAL;
        }
    };
    #[cfg(unix)]
    let cancelled = Some(signals.cancelled.as_ref());
    #[cfg(not(unix))]
    let cancelled = None;

    #[cfg(target_os = "linux")]
    adopt_orphaned_descendants();
    #[cfg(target_os = "linux")]
    if capture_tail && let Err(error) = supervisor::cancellation_mask(libc::SIG_UNBLOCK) {
        let _ = writeln!(
            std::io::stderr(),
            "kettle exec: cannot unblock supervisor cancellation: {error}"
        );
        return EXIT_INTERNAL;
    }
    let sink = match stdout_sink() {
        Ok(sink) => sink,
        Err(error) => {
            let _ = writeln!(
                std::io::stderr(),
                "kettle exec: cannot open stdout for the child stream: {error}"
            );
            return EXIT_INTERNAL;
        }
    };
    if capture_tail {
        let mut output = match CaptureOutput::spawn(opts.mode, sink) {
            Ok(output) => output,
            Err(error) => {
                let _ = writeln!(
                    std::io::stderr(),
                    "kettle exec: cannot start capture writer: {error}"
                );
                return EXIT_INTERNAL;
            }
        };
        let code = run_exec_engine(opts, &default_size_probe, &mut output, cancelled, true);
        // Startup failures have no command tree and bypass engine completion.
        // Give their captured diagnostic the same bounded delivery grace.
        if output.tail.is_some()
            && let Err(error) = output.finish(code, Duration::ZERO, OutputFinish::AbandonPending)
        {
            let _ = writeln!(
                std::io::stderr(),
                "kettle exec: cannot write capture tail: {error}"
            );
            return EXIT_OUTPUT_DELIVERY;
        }
        return code;
    }
    let mut output = match WorkerOutput::spawn(opts.mode, sink) {
        Ok(output) => output,
        Err(error) => {
            let _ = writeln!(
                std::io::stderr(),
                "kettle exec: cannot start stdout writer: {error}"
            );
            return EXIT_INTERNAL;
        }
    };
    run_exec_engine(opts, &default_size_probe, &mut output, cancelled, false)
}

/// Whether exited children reap themselves here (SIGCHLD ignored, or
/// `SA_NOCLDWAIT`), as a parent can arrange before starting Kettle. Such a
/// child could vanish and its PID/group be reused before a supervisor sees
/// its exit; callers must refuse to spawn when ownership cannot be retained.
#[cfg(unix)]
pub(crate) fn children_reap_themselves() -> std::io::Result<bool> {
    // SAFETY: an all-zero sigaction is a valid value for the query to fill,
    // and a null new action changes nothing.
    let mut current: libc::sigaction = unsafe { std::mem::zeroed() };
    // SAFETY: as above.
    if unsafe { libc::sigaction(libc::SIGCHLD, std::ptr::null(), &mut current) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(current.sa_sigaction == libc::SIG_IGN || current.sa_flags & libc::SA_NOCLDWAIT != 0)
}

#[cfg(unix)]
struct ExecSignals {
    cancelled: Arc<AtomicBool>,
    registrations: Vec<signal_hook::SigId>,
}

#[cfg(unix)]
impl ExecSignals {
    fn register() -> std::io::Result<Self> {
        let mut signals = Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            registrations: Vec::new(),
        };
        for signal in [libc::SIGTERM, libc::SIGINT] {
            signals.registrations.push(signal_hook::flag::register(
                signal,
                signals.cancelled.clone(),
            )?);
        }
        Ok(signals)
    }
}

#[cfg(unix)]
impl Drop for ExecSignals {
    fn drop(&mut self) {
        for id in self.registrations.drain(..) {
            signal_hook::low_level::unregister(id);
        }
    }
}

#[cfg(any(target_os = "linux", all(test, unix)))]
#[path = "exec_supervisor.rs"]
mod supervisor;

/// Linux isolates orphan adoption per MCP command. macOS (no subreaper) and
/// Windows retain the in-process path and its existing platform containment.
pub fn run_mcp_capture(opts: ExecOpts, cancelled: Option<&AtomicBool>) -> (i32, String) {
    #[cfg(target_os = "linux")]
    {
        supervisor::capture(opts, cancelled)
    }
    #[cfg(not(target_os = "linux"))]
    {
        match cancelled {
            Some(cancelled) => run_exec_capture_cancellable(opts, cancelled),
            None => run_exec_capture(opts),
        }
    }
}

/// Run a command headlessly and CAPTURE its output in-process instead of
/// streaming it to stdout. Used directly by MCP on macOS/Windows; Linux MCP
/// invokes the same engine in a supervising CLI child.
/// Returns `(exit_code, output)`; the output is the tail-capped (1 MiB) child
/// output in the requested mode (strip-ansi recommended for agent assertions).
#[cfg(any(not(target_os = "linux"), test))]
pub fn run_exec_capture(opts: ExecOpts) -> (i32, String) {
    run_exec_capture_inner(opts, None)
}

/// Capture a headless command while observing an MCP cancellation flag. When
/// cancellation is requested, the child is killed, output is settle-drained,
/// and any recorder gets a bounded grace to finalize before returning
/// [`EXIT_CANCELLED`]. A writer that fails or exceeds the grace reports an
/// incomplete trace; a stalled writer is detached.
#[cfg(any(not(target_os = "linux"), test))]
pub fn run_exec_capture_cancellable(opts: ExecOpts, cancelled: &AtomicBool) -> (i32, String) {
    run_exec_capture_inner(opts, Some(cancelled))
}

/// A sink that keeps only the last `cap` bytes, so an unbounded producer cannot
/// exhaust memory. Agents want "what just happened" anyway.
///
/// Trimming to exactly `cap` on every write would be quadratic in the output
/// volume. Once full, each 4-KiB chunk would shift the whole 1-MiB buffer, so a
/// build emitting 100 MiB would move ~25 GiB of memory to keep the last 1 MiB,
/// on the thread draining the PTY. Letting the buffer run to `cap` bytes of
/// slack before compacting makes each shift pay for at least `cap` bytes of
/// input, so the total work is linear. The peak cost is one extra `cap` of
/// memory.
struct TailSink {
    buf: Vec<u8>,
    cap: usize,
}

impl TailSink {
    fn new(cap: usize) -> Self {
        Self {
            buf: Vec::new(),
            cap,
        }
    }

    /// The retained tail, at most `cap` bytes.
    ///
    /// Compaction is lazy, so the buffer can hold more than that between
    /// writes; the excess is always at the FRONT, which is the part being
    /// dropped.
    fn tail(&self) -> &[u8] {
        &self.buf[self.buf.len().saturating_sub(self.cap)..]
    }
}

impl Write for TailSink {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        // A single write at least as large as the cap discards everything held
        // so far, so copy only the part that survives rather than growing the
        // buffer to the size of the write.
        if data.len() >= self.cap {
            self.buf.clear();
            self.buf.extend_from_slice(&data[data.len() - self.cap..]);
            return Ok(data.len());
        }
        self.buf.extend_from_slice(data);
        // Compact only once the slack is used up. `saturating_mul` keeps an
        // enormous cap from wrapping the threshold to something small.
        if self.buf.len() > self.cap.saturating_mul(2) {
            let drop = self.buf.len() - self.cap;
            self.buf.drain(..drop);
        }
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(any(not(target_os = "linux"), test))]
fn run_exec_capture_inner(opts: ExecOpts, cancelled: Option<&AtomicBool>) -> (i32, String) {
    let mut sink = TailSink::new(1024 * 1024);
    let mut output = DirectOutput::new(opts.mode, &mut sink);
    let code = run_exec_engine(opts, &default_size_probe, &mut output, cancelled, true);
    (code, String::from_utf8_lossy(sink.tail()).into_owned())
}

/// Default console-size probe (real terminal dimensions when stdout is a TTY).
pub fn default_size_probe() -> Option<(u16, u16)> {
    terminal_size_cols_rows()
}

#[cfg(test)]
fn production_source() -> String {
    let production = kettle_test_support::production_source(include_str!("exec.rs"));
    assert!(
        !production.contains("fn production_source()"),
        "the production slice retained its own helper"
    );
    assert!(
        !production.contains("#[test]"),
        "the production slice retained a test function"
    );
    assert!(
        !production.contains("#[cfg(test)]"),
        "the production slice retained a test-only item"
    );
    production
}

/// Core run loop, with the stdout sink and size probe injected for testing.
#[cfg(test)]
pub fn run_exec_with(
    opts: ExecOpts,
    _size_probe: &dyn Fn() -> Option<(u16, u16)>,
    sink: &mut dyn Write,
) -> i32 {
    let mut output = DirectOutput::new(opts.mode, sink);
    run_exec_engine(opts, _size_probe, &mut output, None, false)
}

/// Waits for the lifecycle loop's next input instead of sleeping a fixed turn.
///
/// The PTY reader hands the loop one read at a time through a four-slot
/// channel, and a macOS read is only about 1.2 KiB. A fixed 8 ms sleep after
/// each drain therefore capped `kettle exec` near 0.35 MiB/s while the CPU sat
/// idle. `Select::ready_timeout` wakes as soon as output or an event arrives
/// without taking it, so the bounded drains keep ownership of every message,
/// and still returns after `limit` so lifecycle checks keep their cadence.
///
/// `ready_timeout` may wake spuriously, and a disconnected channel is always
/// ready, so a wake that finds both channels empty sleeps out the rest of the
/// turn rather than spinning. `output_closed` drops the output channel once
/// the loop has seen it disconnect.
fn wait_for_lifecycle_input(
    output: &Receiver<Vec<u8>>,
    output_closed: bool,
    events: &Receiver<TermEvent>,
    limit: Duration,
) {
    let started = Instant::now();
    let mut select = crossbeam_channel::Select::new();
    if !output_closed {
        select.recv(output);
    }
    select.recv(events);
    if select.ready_timeout(limit).is_ok() && output.is_empty() && events.is_empty() {
        std::thread::sleep(limit.saturating_sub(started.elapsed()));
    }
}

/// Drain one bounded output slice and report whether a backlog remains.
///
/// A bounded channel alone does not make an unbounded `try_recv` loop fair:
/// the producer can refill each slot as soon as the owner removes it. Both a
/// message and byte budget keep lifecycle checks reachable under that race.
/// `pty_channel_disconnected` is latched when the raw channel reports
/// *disconnected*
/// rather than merely empty.
///
/// That distinction is the whole point. An empty channel is not evidence the
/// PTY has been read to the end — it is equally consistent with the reader
/// thread not having been scheduled yet, which is routine on a loaded machine.
/// A disconnected one IS evidence: the reader owns the only sender and drops it
/// on the way out of its loop, after EOF.
///
/// Treating "empty" as "finished" loses output. A command that writes a little
/// and exits at once can have its status observed and the settle window elapse
/// while its bytes are still in flight. The loop would then finish the recorder
/// and close stdout before they arrive, and because one gate feeds both, stdout
/// and the recorder would lose the same bytes.
fn drain_output_slice(
    receiver: &Receiver<Vec<u8>>,
    recorder: &mut Option<kettle_core::record::Recorder>,
    output: &mut dyn ExecOutput,
    pty_channel_disconnected: &std::cell::Cell<bool>,
    last_pty_output_at: &std::cell::Cell<Instant>,
) -> OutputResult<bool> {
    let mut bytes_drained = 0usize;
    for _ in 0..OUTPUT_SLICE_MESSAGES {
        if bytes_drained >= OUTPUT_SLICE_BYTES {
            break;
        }
        if !output.ready()? {
            return Ok(true);
        }
        let bytes = match receiver.try_recv() {
            Ok(bytes) => bytes,
            Err(crossbeam_channel::TryRecvError::Empty) => return Ok(false),
            Err(crossbeam_channel::TryRecvError::Disconnected) => {
                pty_channel_disconnected.set(true);
                return Ok(false);
            }
        };
        last_pty_output_at.set(Instant::now());
        bytes_drained = bytes_drained.saturating_add(bytes.len());
        record_chunk(recorder, &bytes);
        output.output(bytes)?;
    }
    Ok(!receiver.is_empty() || !output.ready()?)
}

/// Preserve the audit trace during bounded teardown after stdout has stopped
/// accepting commands. These raw chunks are intentionally not republished:
/// timeout/cancellation semantics abandon output the consumer has not accepted
/// rather than letting that consumer delay child reaping.
fn drain_recording_slice(
    receiver: &Receiver<Vec<u8>>,
    recorder: &mut Option<kettle_core::record::Recorder>,
) {
    let mut bytes_drained = 0usize;
    for _ in 0..OUTPUT_SLICE_MESSAGES {
        if bytes_drained >= OUTPUT_SLICE_BYTES {
            break;
        }
        let Ok(bytes) = receiver.try_recv() else {
            break;
        };
        bytes_drained = bytes_drained.saturating_add(bytes.len());
        record_chunk(recorder, &bytes);
    }
}

fn stop_after_output_failure(
    error: OutputDeliveryError,
    term: &Terminal,
    process_tree: &ExecProcessTree,
    raw_output: &Receiver<Vec<u8>>,
    recorder: &mut Option<kettle_core::record::Recorder>,
    output: &mut dyn ExecOutput,
    started: Instant,
) -> i32 {
    crate::ignore_sigpipe();
    let _ = writeln!(
        std::io::stderr(),
        "kettle exec: stdout delivery failed: {error}"
    );
    let contained = process_tree.terminate(term);
    let _ = wait_for_exit_code(term);
    std::thread::sleep(SETTLE);
    drain_recording_slice(raw_output, recorder);
    finish_recording(recorder, RECORD_FINISH_TIMEOUT);
    let code = if contained {
        EXIT_OUTPUT_DELIVERY
    } else {
        let _ = writeln!(
            std::io::stderr(),
            "kettle exec: process-tree teardown was not verified; reporting internal failure"
        );
        EXIT_INTERNAL
    };
    let _ = output.finish(code, started.elapsed(), OutputFinish::AbandonPending);
    code
}

/// Drain one bounded semantic-event slice and report whether work remains.
#[cfg(test)]
fn drain_event_slice<T>(receiver: &Receiver<T>, mut handle: impl FnMut(T)) -> bool {
    drain_event_slice_until(receiver, |event| {
        handle(event);
        true
    })
}

/// Drain semantic events until the budget is spent or `handle` asks to stop.
/// The latter lets an ordered JSON title wait behind a saturated stdout writer
/// without consuming later title events or blocking lifecycle checks.
fn drain_event_slice_until<T>(receiver: &Receiver<T>, mut handle: impl FnMut(T) -> bool) -> bool {
    for _ in 0..EVENT_SLICE_MESSAGES {
        let Ok(event) = receiver.try_recv() else {
            return false;
        };
        if !handle(event) {
            return true;
        }
    }
    !receiver.is_empty()
}

/// Report a failure that happens before the PTY exists.
///
/// The message goes to stderr, and also into the output sink when that sink is
/// a plain byte stream. `run_exec_capture` returns only an exit code and that
/// sink, and the MCP `kettle_run` tool builds its whole reply from those two.
/// Without the message, an agent that mistypes a binary name gets only
/// `exit code: 125`. Command-not-found and a bad working directory are the two
/// most common ways that tool fails, and 125 is documented as an internal
/// error, so the agent would conclude kettle is broken instead of fixing its
/// own argument.
///
/// JSON mode is deliberately left alone. Its stream is a documented sequence
/// that opens with a `start` event, and emitting an `output` event before one
/// would be a worse answer than the missing text.
fn startup_failure(
    mode: OutputMode,
    capturing: bool,
    output: &mut dyn ExecOutput,
    message: String,
) -> i32 {
    let _ = writeln!(std::io::stderr(), "{message}");
    // Only for a capturing caller. Writing it to a terminal's stdout as well
    // would print the same line twice to someone who can already see it.
    if capturing && matches!(mode, OutputMode::Raw | OutputMode::StripAnsi) {
        let _ = output.output(format!("{message}\n").into_bytes());
    }
    EXIT_INTERNAL
}

#[derive(Clone, Copy)]
enum ExecCompletion {
    Recording { code: i32, deadline: Instant },
    Output { code: i32 },
}

fn run_exec_engine(
    opts: ExecOpts,
    size_probe: &dyn Fn() -> Option<(u16, u16)>,
    output: &mut dyn ExecOutput,
    cancelled: Option<&AtomicBool>,
    capturing: bool,
) -> i32 {
    run_exec_engine_with_recording_poll(
        opts,
        size_probe,
        output,
        cancelled,
        capturing,
        poll_recording_finish,
        spawn_pty_writer_arbiter,
    )
}

fn run_exec_engine_with_recording_poll(
    mut opts: ExecOpts,
    _size_probe: &dyn Fn() -> Option<(u16, u16)>,
    output: &mut dyn ExecOutput,
    cancelled: Option<&AtomicBool>,
    capturing: bool,
    mut recording_finished: impl FnMut(&mut Option<kettle_core::record::Recorder>, Instant) -> bool,
    spawn_arbiter: impl FnOnce(
        PtyStdin,
        Receiver<Vec<u8>>,
        Arc<Mutex<()>>,
        Receiver<StdinPumpEvent>,
        Sender<StdinPumpResult>,
    ) -> std::io::Result<()>,
) -> i32 {
    if opts.argv.is_empty() {
        return startup_failure(
            opts.mode,
            capturing,
            output,
            "kettle exec: no command given".to_string(),
        );
    }
    // Core can widen narrow grids; metadata must describe the effective PTY.
    let geometry = PtyGeometry::from_cell_size(opts.cols as usize, opts.rows as usize, 8, 16);
    if geometry.columns > 4096
        || geometry.rows > 4096
        || geometry
            .columns
            .checked_mul(geometry.rows)
            .is_none_or(|cells| cells > 262_144)
    {
        return startup_failure(
            opts.mode,
            capturing,
            output,
            "kettle exec: terminal geometry exceeds the 4096-dimension or 262144-cell limit".into(),
        );
    }
    opts.cols = geometry.columns as u16;
    opts.rows = geometry.rows as u16;

    let cwd = match resolve_exec_cwd(opts.cwd.as_deref()) {
        Ok(cwd) => cwd,
        Err(error) => {
            return startup_failure(
                opts.mode,
                capturing,
                output,
                format!("kettle exec: {error}"),
            );
        }
    };

    let (tx, rx): (Sender<TermEvent>, Receiver<TermEvent>) =
        crossbeam_channel::bounded(PTY_EVENT_QUEUE_DEPTH);
    let (otx, orx): (Sender<Vec<u8>>, Receiver<Vec<u8>>) = crossbeam_channel::bounded(4);
    // Latched once the raw channel reports disconnected rather than empty --
    // see `drain_output_slice`. A `Cell` because the lifecycle loop is single
    // threaded and this is only ever set from inside it.
    let pty_channel_disconnected = std::cell::Cell::new(false);
    let (stdin_tx, stdin_rx) = crossbeam_channel::bounded::<StdinPumpEvent>(4);
    let (pty_reply_tx, pty_reply_rx) = crossbeam_channel::bounded::<Vec<u8>>(64);
    let pty_reply_gate = Arc::new(Mutex::new(()));
    let (stdin_done_tx, stdin_done_rx) = crossbeam_channel::unbounded::<StdinPumpResult>();
    let waker: Waker = std::sync::Arc::new(|| {});

    // Recording is an explicit audit request for `kettle exec`. Establish it
    // before the PTY exists and fail closed if the path cannot be secured; a
    // child must never run after Kettle has silently lost the requested trace.
    let mut recorder = match opts.record.as_ref() {
        Some(path) => match kettle_core::record::Recorder::start(path, opts.cols, opts.rows, false)
        {
            Ok(recorder) => Some(recorder),
            Err(error) => {
                let _ = writeln!(
                    std::io::stderr(),
                    "kettle exec: cannot start --record trace: {error}"
                );
                return EXIT_INTERNAL;
            }
        },
        None => None,
    };

    #[allow(unused_mut)] // mutated only by the Windows ConPTY close handshake
    let mut term = match Terminal::new_with_env_and_output_geometry_capabilities_and_cwd_policy(
        &opts.argv,
        Some(cwd.as_path()),
        // Modest scrollback — exec output streams out immediately, the grid is
        // only used for VT state + query answers.
        2000,
        0,
        geometry,
        false,
        CursorShape::Block,
        None,
        "xterm-256color",
        "truecolor",
        &[],
        false,
        // No shell-integration injection or startup additions — `kettle
        // exec` runs a one-shot non-interactive command, not an interactive
        // shell.
        false,
        &kettle_core::shell_startup::ShellStartup::default(),
        // Headless exec has no clipboard sink. Do not advertise DA1 extension
        // 52 when OSC 52 writes would be deliberately ignored.
        TerminalCapabilities {
            osc52_copy: false,
            osc52_read: true,
            contain_process_tree: true,
            ..TerminalCapabilities::default()
        },
        // The resolved cwd is a contract, whether given or inherited. This
        // policy hands it to the OS with `require_cwd`, so a directory that
        // vanishes after the preflight fails the spawn instead of falling
        // back to HOME.
        WorkingDirectoryPolicy::RejectInvalidExplicit,
        tx,
        waker,
        Some(PtyOutputSender::lossless(otx)),
    ) {
        Ok(t) => t,
        Err(e) => {
            return startup_failure(
                opts.mode,
                capturing,
                output,
                format!("kettle exec: cannot start PTY: {e}"),
            );
        }
    };
    let process_tree = ExecProcessTree::attach(&term);

    // Every PTY write goes through the bounded arbiter, even when this process
    // is not forwarding stdin. A child can flood terminal queries without ever
    // reading their replies; writing those replies on the lifecycle thread
    // would let a full PTY input queue defeat timeout and cancellation.
    let stdin_handle = match term.stdin_handle() {
        Ok(handle) => handle,
        Err(error) => {
            let _ = writeln!(
                std::io::stderr(),
                "kettle exec: cannot prepare PTY writer arbitration: {error}"
            );
            process_tree.terminate(&term);
            let _ = wait_for_exit_code(&term);
            return EXIT_INTERNAL;
        }
    };
    if let Err(error) = spawn_arbiter(
        stdin_handle,
        pty_reply_rx,
        Arc::clone(&pty_reply_gate),
        stdin_rx,
        stdin_done_tx,
    ) {
        let _ = writeln!(
            std::io::stderr(),
            "kettle exec: cannot start PTY writer arbiter: {error}"
        );
        process_tree.terminate(&term);
        let _ = wait_for_exit_code(&term);
        return EXIT_INTERNAL;
    }
    if opts.forward_stdin {
        if let Err(error) = spawn_stdin_reader(stdin_tx) {
            let _ = writeln!(
                std::io::stderr(),
                "kettle exec: cannot start stdin forwarding thread: {error}"
            );
            process_tree.terminate(&term);
            let _ = wait_for_exit_code(&term);
            return EXIT_INTERNAL;
        }
    } else {
        drop(stdin_tx);
    }

    let started = Instant::now();
    let last_pty_output_at = std::cell::Cell::new(started);
    let initial_read_progress = term.pty_read_progress();
    let mut observed_read_generation = initial_read_progress.generation;
    let last_pty_source_activity_at = std::cell::Cell::new(started);
    macro_rules! output_or_stop {
        ($operation:expr) => {
            match $operation {
                Ok(value) => value,
                Err(error) => {
                    return stop_after_output_failure(
                        error,
                        &term,
                        &process_tree,
                        &orx,
                        &mut recorder,
                        output,
                        started,
                    );
                }
            }
        };
    }
    output_or_stop!(output.start(opts.cols, opts.rows));

    let mut child_gone_at: Option<Instant> = None;
    let mut child_exit_code: Option<i32> = None;
    let mut completion: Option<ExecCompletion> = None;
    #[cfg(windows)]
    let mut pty_close_started_at: Option<Instant> = None;
    let mut last_lifecycle_trace = started;
    #[cfg(target_os = "linux")]
    let mut last_adopted_reap = started;
    #[cfg(target_os = "linux")]
    let mut adopted_scan = adopted::AdoptedChildren::new(Path::new("/proc/self/task"));
    // The newest title the child set, held until output is ready to take it.
    let mut pending_title: Option<String> = None;

    loop {
        // Evaluate both externally imposed stop conditions before touching any
        // tracing, output, event, stdin, or child-status work. Those operations
        // are intended to be bounded, but a regression in one of them must
        // never park the deadline/cancellation decision behind downstream
        // pressure.
        let elapsed = started.elapsed();
        let cancellation_requested = cancelled.is_some_and(|flag| flag.load(Ordering::Acquire));
        let timeout_expired = opts.timeout.is_some_and(|limit| elapsed >= limit);
        // Do not reap the direct child merely because a stop became due. On
        // Linux its unreaped identity is the kernel-held anchor proving that
        // the numeric PTY session and process-group ids have not been recycled.
        // The status is collected only after ordinary PTY/output completion;
        // timeout and cancellation have their own fixed exit codes.
        let lifecycle_stop = if cancellation_requested {
            Some(LifecycleStop::Cancellation)
        } else if timeout_expired {
            Some(LifecycleStop::Deadline)
        } else {
            None
        };
        if let Some(stop) = lifecycle_stop {
            let reason = match stop {
                LifecycleStop::Cancellation => "cancellation",
                LifecycleStop::Deadline => "timeout",
            };
            let requested_code = lifecycle_stop_code(stop, child_exit_code);
            log::debug!(
                "kettle exec {reason} reached; starting bounded teardown with exit code \
                 {requested_code}"
            );
            let contained = process_tree.terminate(&term);
            let code = if contained {
                requested_code
            } else {
                let _ = writeln!(
                    std::io::stderr(),
                    "kettle exec: {reason} process-tree teardown was not verified; \
                     reporting internal failure instead of completed {reason}"
                );
                EXIT_INTERNAL
            };
            if matches!(stop, LifecycleStop::Cancellation) {
                // Reap the killed child where the PTY backend exposes its
                // status; this prevents a cancelled long-running MCP tool from
                // leaving a zombie behind while still bounding cancellation
                // latency.
                let _ = wait_for_exit_code(&term);
            }
            std::thread::sleep(SETTLE);
            // Once an imposed stop wins, never consult downstream output
            // readiness again. Preserve the bounded audit tail directly from
            // the raw PTY channel, then apply the explicit abandon contract.
            drain_recording_slice(&orx, &mut recorder);
            finish_recording(&mut recorder, RECORD_FINISH_TIMEOUT);
            if let Err(error) = output.finish(code, started.elapsed(), OutputFinish::AbandonPending)
            {
                crate::ignore_sigpipe();
                let _ = writeln!(
                    std::io::stderr(),
                    "kettle exec: stdout delivery failed: {error}"
                );
                return if contained {
                    EXIT_OUTPUT_DELIVERY
                } else {
                    EXIT_INTERNAL
                };
            }
            log::debug!("kettle exec bounded stop teardown finished");
            return code;
        }

        if let Some(recorder) = recorder.as_mut() {
            report_recording_status(recorder);
        }

        // Ordinary completion is also driven asynchronously. In particular,
        // never join the stdout worker on this lifecycle thread: its final
        // write/flush can become blocked after the child has exited.
        if let Some(state) = completion {
            match state {
                ExecCompletion::Recording { code, deadline } => {
                    if recording_finished(&mut recorder, deadline) {
                        output_or_stop!(output.finish(
                            code,
                            started.elapsed(),
                            OutputFinish::Complete,
                        ));
                        completion = Some(ExecCompletion::Output { code });
                    }
                }
                ExecCompletion::Output { code } => {
                    let _ = output_or_stop!(output.ready());
                    if output_or_stop!(output.completion_ready()) {
                        // Keep the Linux identity anchor until stdout confirms
                        // completion, so a later stop can still contain the tree.
                        let _ = term.child_exit_code();
                        return code;
                    }
                }
            }
            std::thread::sleep(IDLE_TURN);
            continue;
        }

        #[cfg(target_os = "linux")]
        if last_adopted_reap.elapsed() >= ADOPTED_REAP_INTERVAL {
            last_adopted_reap = Instant::now();
            linux_reap_exited_adopted(process_tree.root, &mut adopted_scan);
        }

        let trace_lifecycle = elapsed >= Duration::from_secs(4)
            && last_lifecycle_trace.elapsed() >= Duration::from_millis(250);
        if trace_lifecycle {
            last_lifecycle_trace = Instant::now();
            log::debug!(
                "kettle exec lifecycle turn: elapsed={elapsed:?}, cancelled={cancellation_requested}, \
                 timeout={:?}, timeout_expired={timeout_expired}, child_gone={}",
                opts.timeout,
                child_gone_at.is_some()
            );
        }

        // Drain output first, but keep the slice finite. A continuously
        // refilled queue must not hide timeout/cancellation indefinitely.
        let output_backlog = output_or_stop!(drain_output_slice(
            &orx,
            &mut recorder,
            output,
            &pty_channel_disconnected,
            &last_pty_output_at
        ));
        if trace_lifecycle {
            log::debug!("kettle exec lifecycle output slice returned: backlog={output_backlog}");
        }
        // Service the child's terminal queries + lifecycle events.
        let mut pty_writer_error: Option<String> = None;
        let mut queue_reply = |bytes: &[u8]| {
            let reply = bytes.to_vec();
            // Serialize reply publication with the arbiter's final EOF
            // recheck. Without this gate, the worker can observe an empty
            // channel, lose its timeslice, then inject VEOF after a reply was
            // queued. The lock protects ordering only; poisoning cannot make
            // the unit value inconsistent, so recovery is safe.
            let send_result = {
                let _gate = pty_reply_gate
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                pty_reply_tx.try_send(reply)
            };
            match send_result {
                Ok(()) => {}
                Err(crossbeam_channel::TrySendError::Full(_)) => {
                    pty_writer_error.get_or_insert_with(|| {
                        "PTY reply queue exceeded its 64-message bound".into()
                    });
                }
                Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                    pty_writer_error
                        .get_or_insert_with(|| "PTY writer arbiter stopped unexpectedly".into());
                }
            }
        };
        let mut output_failure = None;
        let event_output_ready = match output.ready() {
            Ok(ready) => ready,
            Err(error) => {
                output_failure = Some(error);
                false
            }
        };
        for event in term.take_clipboard_events() {
            if let TermEvent::ClipboardLoad(_, fmt) = event {
                queue_reply(fmt("").as_bytes());
            }
        }
        // Titles are latched, the newest kept, so a run of them is one title
        // event. Held until output is ready, and counted as backlog until
        // then so completion cannot drop it.
        if let Some(kettle_core::TitleChange::Set(title)) = term.take_title() {
            pending_title = Some(title);
        }
        if event_output_ready
            && let Some(title) = pending_title.take()
            && let Err(error) = output.title(title)
        {
            output_failure = Some(error);
        }
        let event_backlog = if event_output_ready && output_failure.is_none() {
            drain_event_slice_until(&rx, |ev| {
                match ev {
                    TermEvent::PtyWrite(s) => queue_reply(s.as_bytes()),
                    TermEvent::TextAreaSizeRequest(fmt) => {
                        let (pixel_width, pixel_height) = term.pty_pixel_size();
                        let reply = kettle_render::reply_for_text_area_size(
                            pixel_width,
                            pixel_height,
                            &*fmt,
                        );
                        queue_reply(reply.as_bytes());
                    }
                    TermEvent::ColorRequest(idx, fmt) => {
                        if let Some(s) = term.term.lock().ok().and_then(|t| {
                            kettle_render::reply_for_query(
                                idx,
                                &kettle_config::Theme::default(),
                                t.colors(),
                                &*fmt,
                            )
                        }) {
                            queue_reply(s.as_bytes());
                        }
                    }
                    // OSC 52 read: deny (reply empty so the protocol stays
                    // well-formed without leaking a clipboard to a headless child).
                    TermEvent::ClipboardLoad(_, fmt) => queue_reply(fmt("").as_bytes()),
                    _ => {}
                }
                match output.ready() {
                    Ok(ready) => ready,
                    Err(error) => {
                        output_failure = Some(error);
                        false
                    }
                }
            })
        } else {
            !rx.is_empty() || pending_title.is_some()
        };
        if let Some(error) = output_failure {
            return stop_after_output_failure(
                error,
                &term,
                &process_tree,
                &orx,
                &mut recorder,
                output,
                started,
            );
        }
        if trace_lifecycle {
            log::debug!("kettle exec lifecycle event slice returned: backlog={event_backlog}");
        }
        let fatal_pty_error = pty_writer_error.or_else(|| {
            term.has_lost_replies()
                .then(|| "PTY semantic event queue exceeded its 1024-message bound".into())
        });
        let mut stdin_forwarding_error = None;
        while let Ok(result) = stdin_done_rx.try_recv() {
            match result {
                StdinPumpResult::ReadError(error) => {
                    let _ = writeln!(
                        std::io::stderr(),
                        "kettle exec: stdin forwarding ended after a read error: {error}; \
                         keeping the PTY open"
                    );
                }
                StdinPumpResult::ForwardError(error) => {
                    stdin_forwarding_error = Some(error);
                }
                StdinPumpResult::Eof(result) => match result {
                    Ok(true) => {}
                    Ok(false) => {
                        let _ = writeln!(
                            std::io::stderr(),
                            "kettle exec: stdin reached EOF but this PTY has no safe EOF \
                                 signal (noncanonical Unix input or Windows ConPTY); keeping \
                                 the PTY open for terminal replies (use an application delimiter \
                                 or --timeout)"
                        );
                    }
                    Err(error) => {
                        let _ = writeln!(
                            std::io::stderr(),
                            "kettle exec: cannot safely signal child stdin EOF: {error}; \
                                 keeping the PTY open for terminal replies"
                        );
                    }
                },
            }
        }
        if trace_lifecycle {
            log::debug!(
                "kettle exec lifecycle stdin results returned: fatal={}, forwarding={}",
                fatal_pty_error.is_some(),
                stdin_forwarding_error.is_some()
            );
        }
        if let Some(error) = fatal_pty_error {
            let _ = writeln!(
                std::io::stderr(),
                "kettle exec: cannot safely service child PTY events: {error}"
            );
            let _ = process_tree.terminate(&term);
            let _ = wait_for_exit_code(&term);
            std::thread::sleep(SETTLE);
            let _ = output_or_stop!(drain_output_slice(
                &orx,
                &mut recorder,
                output,
                &pty_channel_disconnected,
                &last_pty_output_at
            ));
            finish_recording(&mut recorder, RECORD_FINISH_TIMEOUT);
            let _ = output.finish(
                EXIT_INTERNAL,
                started.elapsed(),
                OutputFinish::AbandonPending,
            );
            return EXIT_INTERNAL;
        }

        // Observe process exit independently of PTY EOF. A background process
        // can inherit the slave and keep the reader alive after the direct
        // child exits, which is exactly when Unix's bounded no-EOF clock must
        // start. On Unix `waitid(WNOWAIT)` preserves the zombie and its numeric
        // identity until stdout and recording have both acknowledged ordinary
        // completion, so a later deadline can still authenticate Linux session
        // teardown. Windows process handles have no reaping identity hazard.
        let observed_child_status: std::io::Result<Option<i32>> = if child_gone_at.is_none() {
            #[cfg(unix)]
            {
                term.child_exit_code_unreaped()
                    .map(|status| status.map(clamp_code))
            }
            #[cfg(windows)]
            {
                Ok(term.child_exit_code().map(clamp_code))
            }
            #[cfg(not(any(unix, windows)))]
            {
                Ok(term.child_exit_code().map(clamp_code))
            }
        } else {
            Ok(None)
        };
        match observed_child_status {
            Ok(Some(code)) => {
                child_gone_at = Some(Instant::now());
                child_exit_code = Some(code);
            }
            Ok(None) => {}
            Err(error) => {
                let _ = writeln!(
                    std::io::stderr(),
                    "kettle exec: cannot observe child exit without losing teardown identity: \
                     {error}"
                );
                let _ = process_tree.terminate(&term);
                let _ = wait_for_exit_code(&term);
                std::thread::sleep(SETTLE);
                drain_recording_slice(&orx, &mut recorder);
                finish_recording(&mut recorder, RECORD_FINISH_TIMEOUT);
                let _ = output.finish(
                    EXIT_INTERNAL,
                    started.elapsed(),
                    OutputFinish::AbandonPending,
                );
                return EXIT_INTERNAL;
            }
        }
        if let Some(error) = stdin_forwarding_error {
            log::debug!("kettle exec checking child after PTY forwarding error");
            if child_gone_at.is_none() {
                let _ = writeln!(
                    std::io::stderr(),
                    "kettle exec: cannot safely write child PTY input: {error}"
                );
                let _ = process_tree.terminate(&term);
                let _ = wait_for_exit_code(&term);
                std::thread::sleep(SETTLE);
                let _ = output_or_stop!(drain_output_slice(
                    &orx,
                    &mut recorder,
                    output,
                    &pty_channel_disconnected,
                    &last_pty_output_at
                ));
                finish_recording(&mut recorder, RECORD_FINISH_TIMEOUT);
                let _ = output.finish(
                    EXIT_INTERNAL,
                    started.elapsed(),
                    OutputFinish::AbandonPending,
                );
                return EXIT_INTERNAL;
            }
            // EIO/BrokenPipe is the normal final write outcome when a
            // short-lived child exits before consuming all piped input. Its
            // authoritative process status wins, but lifecycle handling below
            // must still run this turn.
        }

        if trace_lifecycle {
            log::debug!(
                "kettle exec lifecycle child-status poll returned: exited={}",
                child_gone_at.is_some()
            );
        }
        // Wrap-up needs the PTY to be *finished*, not merely quiet. On Unix the
        // side channel must disconnect *and* the core reader must identify an
        // orderly EOF; an unexpected read failure is an incomplete-output
        // error. Windows retains the bounded ConPTY fallback because its output
        // handle can legitimately outlive the child and final repaint.
        #[allow(unused_mut)] // CloseTransport is native only on Windows
        let (mut pty_drain, pty_drain_generation) = if let Some(gone) = child_gone_at {
            let now = Instant::now();
            let read_progress = term.pty_read_progress();
            if read_progress.generation != observed_read_generation {
                observed_read_generation = read_progress.generation;
                last_pty_source_activity_at.set(now);
            }
            let transport_end =
                observed_pty_transport_end(pty_channel_disconnected.get(), read_progress.status);
            let quiet_since = latest_pty_activity(
                gone,
                last_pty_output_at.get(),
                last_pty_source_activity_at.get(),
            );
            // An accepted stdout command may already be blocked in the OS even
            // when both queues are empty. `drained` observes that outstanding
            // work without joining the writer, so Unix's no-EOF bound and
            // ConPTY's quiet fallback cannot abandon it.
            let output_idle =
                !output_backlog && orx.is_empty() && output_or_stop!(output.drained());
            (
                native_pty_drain_decision(
                    transport_end,
                    now.saturating_duration_since(gone),
                    now.saturating_duration_since(quiet_since),
                    output_idle,
                    read_progress.pending_chunks,
                ),
                Some(read_progress.generation),
            )
        } else {
            (PtyDrainDecision::Wait, None)
        };
        if pty_drain == PtyDrainDecision::CloseTransport {
            #[cfg(windows)]
            {
                if pty_close_started_at.is_none() {
                    match term.process_tree_active_processes() {
                        // The direct child is already gone. Once its Job is
                        // empty, no process remains that can create another
                        // same-console descendant, so closing ConPTY cannot
                        // cut off a later inherited write.
                        Ok(Some(0)) => match term.begin_pty_output_close() {
                            Ok(true) => pty_close_started_at = Some(Instant::now()),
                            Ok(false) => {
                                let _ = writeln!(
                                    std::io::stderr(),
                                    "kettle exec: ConPTY output close was already consumed before EOF"
                                );
                                pty_drain = PtyDrainDecision::Failed(PtyDrainFailure::Read);
                            }
                            Err(error) => {
                                let _ = writeln!(
                                    std::io::stderr(),
                                    "kettle exec: cannot start ConPTY output close: {error}"
                                );
                                pty_drain = PtyDrainDecision::Failed(PtyDrainFailure::Read);
                            }
                        },
                        Ok(Some(_)) => pty_drain = PtyDrainDecision::Wait,
                        Ok(None) => {
                            let _ = writeln!(
                                std::io::stderr(),
                                "kettle exec: ConPTY process-tree containment is unavailable"
                            );
                            pty_drain = PtyDrainDecision::Failed(PtyDrainFailure::Containment);
                        }
                        Err(error) => {
                            let _ = writeln!(
                                std::io::stderr(),
                                "kettle exec: cannot inspect the ConPTY process tree: {error}"
                            );
                            pty_drain = PtyDrainDecision::Failed(PtyDrainFailure::Containment);
                        }
                    }
                }
                if pty_drain == PtyDrainDecision::CloseTransport {
                    pty_drain = PtyDrainDecision::Wait;
                }
            }
            #[cfg(not(windows))]
            unreachable!("only native ConPTY completion closes a quiet transport");
        }
        #[cfg(windows)]
        if pty_drain == PtyDrainDecision::Wait
            && pty_close_started_at.is_some_and(|started| started.elapsed() >= PTY_EOF_TIMEOUT)
        {
            pty_drain = PtyDrainDecision::Failed(PtyDrainFailure::EofTimeout);
        }
        if let PtyDrainDecision::Failed(failure) = pty_drain {
            match failure {
                PtyDrainFailure::Read => {
                    let _ = writeln!(
                        std::io::stderr(),
                        "kettle exec: PTY output reader failed before EOF; output is incomplete"
                    );
                }
                PtyDrainFailure::EofTimeout => {
                    let _ = writeln!(
                        std::io::stderr(),
                        "kettle exec: PTY output did not reach EOF within {}s after the child \
                         exited; output may be incomplete",
                        PTY_EOF_TIMEOUT.as_secs()
                    );
                }
                #[cfg(windows)]
                PtyDrainFailure::Containment => {
                    // The specific Job Object error was emitted at the query
                    // site. Keep common teardown/finalization below.
                }
            }
            let _ = process_tree.terminate(&term);
            let _ = wait_for_exit_code(&term);
            std::thread::sleep(SETTLE);
            drain_recording_slice(&orx, &mut recorder);
            finish_recording(&mut recorder, RECORD_FINISH_TIMEOUT);
            let _ = output.finish(
                EXIT_INTERNAL,
                started.elapsed(),
                OutputFinish::AbandonPending,
            );
            return EXIT_INTERNAL;
        }
        let pty_finished = pty_drain == PtyDrainDecision::Finished;
        if let Some(gone) = child_gone_at
            && gone.elapsed() >= SETTLE
            && orx.is_empty()
            && pty_finished
        {
            // `child_gone_at` is set only by the status observer above, so the
            // code is already authoritative here without consuming the Unix
            // wait status that still anchors Linux teardown.
            let status_ready = child_exit_code.is_some();
            if status_ready {
                // Final drain in case something landed in the settle window.
                // `drained` also waits for every command already admitted to
                // the stdout worker; an empty raw channel alone is insufficient.
                let final_output_backlog = output_or_stop!(drain_output_slice(
                    &orx,
                    &mut recorder,
                    output,
                    &pty_channel_disconnected,
                    &last_pty_output_at
                ));
                if !final_output_backlog && orx.is_empty() && output_or_stop!(output.drained()) {
                    // The first progress snapshot preceded the final raw/output
                    // drains. A ConPTY pump read can race into that interval;
                    // revalidate only after every other completion predicate so
                    // a stale zero-pending snapshot cannot close stdout over a
                    // final repaint hidden in the parser pipeline.
                    let final_progress = term.pty_read_progress();
                    if !pty_completion_snapshot_is_current(pty_drain_generation, final_progress)
                        || event_backlog
                        || !rx.is_empty()
                    {
                        observed_read_generation = final_progress.generation;
                        last_pty_source_activity_at.set(Instant::now());
                        continue;
                    }
                    if let Some(recorder) = recorder.as_mut() {
                        recorder.begin_finish();
                    }
                    completion = Some(ExecCompletion::Recording {
                        code: child_exit_code.unwrap_or(EXIT_INTERNAL),
                        deadline: Instant::now() + RECORD_FINISH_TIMEOUT,
                    });
                    // Give cancellation/deadline one final turn before
                    // returning, even when a direct in-memory sink finished
                    // synchronously.
                    continue;
                }
            }
        }

        let output_blocked = !output_or_stop!(output.ready());
        if (output_backlog || event_backlog) && !output_blocked {
            // Preserve throughput under a real backlog without paying the idle
            // polling delay, now that lifecycle checks have had a turn.
            std::thread::yield_now();
            continue;
        }
        if output_blocked {
            // The stdout writer, not the PTY, is behind: wait for its queue to
            // take the pending command.
            output_or_stop!(output.wait_ready(IDLE_TURN));
        } else {
            wait_for_lifecycle_input(&orx, pty_channel_disconnected.get(), &rx, IDLE_TURN);
        }
    }
}

fn pty_completion_snapshot_is_current(
    decision_generation: Option<u64>,
    final_progress: PtyReadProgress,
) -> bool {
    decision_generation == Some(final_progress.generation)
        && final_progress.status == PtyReadStatus::Eof
        && final_progress.pending_chunks == 0
}

/// Resolve the directory the child starts in.
///
/// Without `--cwd` the child runs where `kettle exec` was started, like any
/// other command runner. That directory is passed to the PTY explicitly
/// because the backend starts a child with no directory in `$HOME`. A current
/// directory that no longer exists fails the run rather than falling back to
/// `$HOME`, a directory the caller never named.
fn resolve_exec_cwd(explicit: Option<&Path>) -> Result<PathBuf, String> {
    match explicit {
        Some(cwd) => usable_directory(cwd).map_err(|error| format!("invalid --cwd: {error}")),
        None => std::env::current_dir()
            .map_err(|error| error.to_string())
            .and_then(|cwd| usable_directory(&cwd))
            .map_err(|error| format!("cannot start in the current directory: {error}; pass --cwd")),
    }
}

fn usable_directory(cwd: &Path) -> Result<PathBuf, String> {
    let metadata = cwd
        .metadata()
        .map_err(|error| format!("{}: {error}", cwd.display()))?;
    if !metadata.is_dir() {
        return Err(format!("{} is not a directory", cwd.display()));
    }
    #[cfg(unix)]
    {
        let path = std::ffi::CString::new(cwd.as_os_str().as_encoded_bytes())
            .map_err(|error| format!("{}: {error}", cwd.display()))?;
        // SAFETY: path is a live NUL-terminated string. X_OK checks directory
        // search permission under the effective credentials used by spawn.
        if unsafe { libc::faccessat(libc::AT_FDCWD, path.as_ptr(), libc::X_OK, libc::AT_EACCESS) }
            != 0
        {
            let error = std::io::Error::last_os_error();
            return Err(format!("{}: {error}", cwd.display()));
        }
    }
    Ok(cwd.to_owned())
}

/// Stop the command's owned process scope for timeout/cancellation.
///
/// Linux uses pidfds and macOS scans the PTY session for separate job
/// control groups. Other Unix targets address the PTY process group. Windows
/// containment is established inside the PTY backend before the suspended
/// primary thread resumes, so the portable child kill reaches its Job Object.
struct ExecProcessTree {
    teardown: std::sync::OnceLock<bool>,
    root: Option<u32>,
    #[cfg(target_os = "linux")]
    session: Option<LinuxSession>,
}

/// Whether every process in `group` is listed and has exited. A member
/// Kettle may not inspect, such as another user's, counts as still running.
/// The group is listed again afterwards: a member could have started another
/// before it exited, and that one must be seen too.
#[cfg(target_os = "macos")]
fn process_group_has_only_exited_members(group: libc::pid_t) -> bool {
    let Some(before) = process_group_members(group).filter(|members| !members.is_empty()) else {
        return false;
    };
    if !before.iter().all(|&pid| member_has_exited(pid)) {
        return false;
    }
    process_group_members(group).is_some_and(|after| after.iter().all(|pid| before.contains(pid)))
}

/// The processes in `group`, or `None` when the list may be incomplete.
#[cfg(target_os = "macos")]
fn process_group_members(group: libc::pid_t) -> Option<Vec<libc::pid_t>> {
    let mut members = [0 as libc::pid_t; 256];
    let size = libc::c_int::try_from(std::mem::size_of_val(&members)).ok()?;
    // SAFETY: `members` is a live buffer of `size` bytes; the call writes at
    // most that many and returns how many pids it wrote.
    let count = unsafe { libc::proc_listpgrppids(group, members.as_mut_ptr().cast(), size) };
    let count = usize::try_from(count).ok()?;
    // A full buffer may have left members out.
    (count < members.len()).then(|| members[..count].to_vec())
}

/// Whether the listed group member `pid` has exited. macOS answers `ESRCH`
/// for a zombie it still lists, and `EPERM` for another user's process.
#[cfg(target_os = "macos")]
fn member_has_exited(pid: libc::pid_t) -> bool {
    /// `pbi_status` of a process that has exited and awaits its parent.
    const SZOMB: u32 = 5;
    let size = std::mem::size_of::<libc::proc_bsdinfo>();
    // SAFETY: an all-zero `proc_bsdinfo` is a valid value of this plain C
    // struct of integers and byte arrays.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    // SAFETY: `info` is a live buffer of exactly `size` bytes for this
    // flavor; the call writes at most that many and returns how many.
    let written = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            std::ptr::from_mut(&mut info).cast(),
            size as libc::c_int,
        )
    };
    if written > 0 {
        return info.pbi_status == SZOMB;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

// The unreaped leader pins the session ID until Terminal::kill.
// Two consecutive empty scans (matching `process_group_has_only_exited_members`)
// ensure a member that forked and exited mid-scan cannot hide its child.
#[cfg(target_os = "macos")]
fn macos_session_empty(root: u32) -> bool {
    let Some(before) = macos_session_exited_members(root) else {
        return false;
    };
    macos_session_exited_members(root)
        .is_some_and(|after| after.iter().all(|pid| before.contains(pid)))
}

#[cfg(target_os = "macos")]
fn macos_kill_session_member(pid: libc::pid_t, session: libc::pid_t) {
    use kettle_ctl::signing::{AuditToken, audit_token};
    type Signal = unsafe extern "C" fn(*mut AuditToken, libc::c_int) -> libc::c_int;

    // Older macOS releases have no token-bound signal. Leave the scan
    // incomplete rather than risk signaling a recycled descendant PID.
    // SAFETY: look up the libproc function in the loaded system libraries.
    let symbol =
        unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"proc_signal_with_audittoken".as_ptr()) };
    if !symbol.is_null()
        && let Ok(mut token) = audit_token(pid as u32)
        // SAFETY: check membership after acquiring the process instance.
        && unsafe { libc::getsid(pid) } == session
    {
        // SAFETY: Signal matches libproc.h. The kernel checks the PID version
        // in this live audit_token_t atomically with delivery.
        unsafe {
            let signal = std::mem::transmute::<*mut libc::c_void, Signal>(symbol);
            signal(&mut token, libc::SIGKILL);
        }
    }
}

#[cfg(target_os = "macos")]
fn macos_session_exited_members(root: u32) -> Option<Vec<libc::pid_t>> {
    // SAFETY: a null buffer requests the number of process IDs.
    let capacity = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if capacity <= 0 {
        return None;
    }
    let mut pids = vec![0 as libc::pid_t; capacity as usize + 32];
    let size = libc::c_int::try_from(std::mem::size_of_val(pids.as_slice())).ok()?;
    // SAFETY: pids is writable for size bytes; the return value counts PIDs.
    let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size) };
    if count <= 0 || count as usize >= pids.len() {
        return None;
    }

    let mut exited = Vec::new();
    let mut empty = true;
    for &pid in &pids[..count as usize] {
        if pid <= 0 || pid as u32 == std::process::id() {
            continue;
        }
        // SAFETY: getsid only queries this positive PID.
        let session = unsafe { libc::getsid(pid) };
        if session < 0 {
            if std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH) {
                empty = false;
            }
            continue;
        }
        if session as u32 != root {
            continue;
        }
        if member_has_exited(pid) {
            exited.push(pid);
            continue;
        }
        empty = false;
        macos_kill_session_member(pid, session);
    }
    empty.then_some(exited)
}

impl ExecProcessTree {
    fn attach(term: &Terminal) -> Self {
        let root = term.child_pid();
        #[cfg(target_os = "linux")]
        let session = root.map(LinuxSession::attach);
        Self {
            teardown: std::sync::OnceLock::new(),
            root,
            #[cfg(target_os = "linux")]
            session,
        }
    }

    /// Stop every process in the owned scope and report whether containment was
    /// proven complete. A timeout/cancellation status is meaningful only when
    /// the command cannot keep running after Kettle returns.
    fn terminate(&self, term: &Terminal) -> bool {
        // Terminal::kill may reap the direct child. After that its numeric PID
        // is no longer ours, so even failed teardown must never signal it again.
        *self.teardown.get_or_init(|| self.terminate_once(term))
    }

    fn terminate_once(&self, term: &Terminal) -> bool {
        // A child whose output cannot drain would otherwise wait in its exit
        // after any signal below while Kettle holds the PTY slave.
        term.release_retained_slave();
        let Some(root) = self.root.or_else(|| term.child_pid()) else {
            let direct = report_failed_termination(term.kill());
            #[cfg(unix)]
            {
                let _ = direct;
                return false;
            }
            #[cfg(not(unix))]
            return direct;
        };

        let mut complete = true;

        #[cfg(target_os = "linux")]
        {
            if let Some(session) = &self.session {
                complete &= session.terminate();
            } else {
                let _ = writeln!(
                    std::io::stderr(),
                    "kettle exec: Linux session containment was not attached; \
                     descendant teardown is unverified"
                );
                complete = false;
            }
            // A descendant that left the session with setsid() is out of the
            // session scan's reach, but it is this process's adopted child.
            complete &= linux_kill_adopted(Some(root), Instant::now() + LINUX_ADOPTED_KILL_TIME);
        }

        #[cfg(all(unix, not(target_os = "linux")))]
        {
            // portable-pty makes the child the leader of its terminal process
            // group on Unix. A negative pid addresses that entire group.
            if let Ok(group) = libc::pid_t::try_from(root) {
                // SAFETY: group is a positive child PID; negating it selects only
                // that child's process group.
                let result = unsafe { libc::kill(-group, libc::SIGKILL) };
                if result != 0 {
                    let error = std::io::Error::last_os_error();
                    // Darwin refuses to signal a group of zombies. The
                    // session scan below must still verify every other group.
                    #[cfg(target_os = "macos")]
                    let exited = error.raw_os_error() == Some(libc::EPERM)
                        && process_group_has_only_exited_members(group);
                    #[cfg(not(target_os = "macos"))]
                    let exited = false;
                    if !exited {
                        if error.raw_os_error() != Some(libc::ESRCH) {
                            let _ = writeln!(
                                std::io::stderr(),
                                "kettle exec: could not terminate PTY process group {group}: {error}"
                            );
                        }
                        complete = false;
                    }
                }
            } else {
                complete = false;
            }
        }

        #[cfg(target_os = "macos")]
        {
            let deadline = Instant::now() + Duration::from_secs(1);
            while !macos_session_empty(root) {
                if Instant::now() >= deadline {
                    complete = false;
                    break;
                }
                std::thread::sleep(IDLE_TURN);
            }
        }

        #[cfg(not(unix))]
        let _ = root;

        log::debug!("kettle exec terminating direct PTY child");
        complete &= report_failed_termination(term.kill());
        log::debug!("kettle exec finished direct PTY child termination");
        complete
    }
}

/// Say so when a child could not be terminated.
///
/// `kettle exec` is about to stop the run and exit. If the kill genuinely
/// failed the child is still running, which the caller — often an automation
/// harness that will move on to the next command — needs to know. An
/// already-exited child is not a failure and is reported as success by the
/// layer below.
fn report_failed_termination(outcome: std::io::Result<()>) -> bool {
    match outcome {
        Ok(()) => true,
        Err(error) => {
            let _ = writeln!(
                std::io::stderr(),
                "kettle exec: could not terminate the child process; it may still be running: \
                 {error}"
            );
            false
        }
    }
}

#[cfg(target_os = "linux")]
const LINUX_PROC_SCAN_TIME: Duration = Duration::from_millis(500);
/// How long timeout teardown waits for adopted descendants to exit after
/// SIGKILL before reporting that containment failed.
#[cfg(target_os = "linux")]
const LINUX_ADOPTED_KILL_TIME: Duration = Duration::from_secs(1);
/// How often a running command's exited adopted descendants are reaped.
#[cfg(target_os = "linux")]
const ADOPTED_REAP_INTERVAL: Duration = Duration::from_millis(250);
#[cfg(target_os = "linux")]
const LINUX_PROC_SCAN_PROCESSES: usize = 16_384;
/// The time one session scan may take. Tests that check the order of
/// teardown steps rather than their speed raise it, so a loaded runner cannot
/// turn a slow scan into an unproven freeze (exit 125).
#[cfg(target_os = "linux")]
fn linux_proc_scan_time() -> Duration {
    #[cfg(test)]
    {
        let millis = tests::LINUX_PROC_SCAN_TIME_FOR_TESTS.load(Ordering::Relaxed);
        if millis > 0 {
            return Duration::from_millis(millis);
        }
    }
    LINUX_PROC_SCAN_TIME
}

#[cfg(target_os = "linux")]
struct LinuxProcScanBudget {
    deadline: Instant,
    processes: usize,
    exhausted: bool,
}

#[cfg(target_os = "linux")]
impl LinuxProcScanBudget {
    fn new() -> Self {
        Self {
            deadline: Instant::now() + linux_proc_scan_time(),
            processes: 0,
            exhausted: false,
        }
    }

    fn process(&mut self) -> bool {
        if self.processes >= LINUX_PROC_SCAN_PROCESSES || Instant::now() >= self.deadline {
            self.exhausted = true;
            return false;
        }
        self.processes += 1;
        true
    }
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct LinuxProcessIdentity {
    pid: u32,
    session: u32,
    start_time: u64,
}

#[cfg(target_os = "linux")]
impl LinuxProcessIdentity {
    fn read(pid: u32) -> std::io::Result<Option<Self>> {
        Ok(LinuxProcessStat::read(pid)?.map(|stat| stat.identity))
    }
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct LinuxProcessStat {
    identity: LinuxProcessIdentity,
    state: u8,
}

#[cfg(target_os = "linux")]
impl LinuxProcessStat {
    fn read(pid: u32) -> std::io::Result<Option<Self>> {
        use std::io::Read as _;
        let bytes = std::fs::File::open(format!("/proc/{pid}/stat")).and_then(|file| {
            let mut bytes = Vec::new();
            file.take(8193).read_to_end(&mut bytes)?;
            Ok(bytes)
        });
        Self::from_stat_read(pid, bytes)
    }

    fn from_stat_read(pid: u32, result: std::io::Result<Vec<u8>>) -> std::io::Result<Option<Self>> {
        let stat = match result {
            Ok(stat) => stat,
            // procfs may return ESRCH if the process exits after open.
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    || error.raw_os_error() == Some(libc::ESRCH) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let (state, session, start_time) = linux_stat_fields(&stat)?;
        let identity = LinuxProcessIdentity {
            pid,
            session,
            start_time,
        };
        Ok(Some(Self { identity, state }))
    }
}

#[cfg(any(target_os = "linux", test))]
fn linux_stat_fields(stat: &[u8]) -> std::io::Result<(u8, u32, u64)> {
    let invalid = || std::io::Error::new(std::io::ErrorKind::InvalidData, "malformed /proc stat");
    if stat.len() > 8192 {
        return Err(invalid());
    }
    let close = stat
        .iter()
        .rposition(|byte| *byte == b')')
        .ok_or_else(invalid)?;
    let tail =
        std::str::from_utf8(stat.get(close + 1..).ok_or_else(invalid)?).map_err(|_| invalid())?;
    let fields: Vec<_> = tail.split_ascii_whitespace().collect();
    Ok((
        *fields
            .first()
            .and_then(|field| field.as_bytes().first())
            .ok_or_else(invalid)?,
        fields
            .get(3)
            .ok_or_else(invalid)?
            .parse()
            .map_err(|_| invalid())?,
        fields
            .get(19)
            .ok_or_else(invalid)?
            .parse()
            .map_err(|_| invalid())?,
    ))
}

#[cfg(target_os = "linux")]
struct LinuxPidHandle {
    identity: LinuxProcessIdentity,
    fd: std::os::fd::OwnedFd,
}

#[cfg(target_os = "linux")]
impl LinuxPidHandle {
    fn open(identity: LinuxProcessIdentity) -> std::io::Result<Option<Self>> {
        use std::os::fd::FromRawFd as _;

        // SAFETY: pidfd_open takes a numeric pid and zero flags, with no pointer
        // arguments; success returns a new owned descriptor.
        let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, identity.pid, 0) };
        if raw < 0 {
            let error = std::io::Error::last_os_error();
            return if error.raw_os_error() == Some(libc::ESRCH) {
                Ok(None)
            } else {
                Err(error)
            };
        }
        // SAFETY: pidfd_open returned a new owned descriptor.
        let fd = unsafe { std::os::fd::OwnedFd::from_raw_fd(raw as libc::c_int) };
        if LinuxProcessIdentity::read(identity.pid)? != Some(identity) {
            return Ok(None);
        }
        Ok(Some(Self { identity, fd }))
    }

    fn signal(&self, signal: libc::c_int) -> std::io::Result<bool> {
        use std::os::fd::AsRawFd as _;

        // SAFETY: fd is a live pidfd, null siginfo requests ordinary signal
        // semantics, and flags must be zero for pidfd_send_signal.
        let result = unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                self.fd.as_raw_fd(),
                signal,
                std::ptr::null::<libc::siginfo_t>(),
                0,
            )
        };
        if result == 0 {
            Ok(true)
        } else {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ESRCH) {
                Ok(false)
            } else {
                Err(error)
            }
        }
    }

    fn stopped_or_gone(&self) -> std::io::Result<bool> {
        let Some(stat) = LinuxProcessStat::read(self.identity.pid)? else {
            return Ok(true);
        };
        if stat.identity != self.identity {
            return Ok(true);
        }
        match stat.state {
            b'T' | b't' | b'X' => Ok(true),
            b'Z' => self.exited_or_gone(),
            _ => Ok(false),
        }
    }

    /// Whether every thread of the process has exited. The pidfd turns
    /// readable only then. The main thread's `Z` state proves less: another
    /// thread can still be running, and can still fork.
    fn exited_or_gone(&self) -> std::io::Result<bool> {
        use std::os::fd::AsRawFd as _;

        let mut poll = libc::pollfd {
            fd: self.fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `poll` is one valid pollfd, and a zero timeout returns at
        // once.
        let ready = unsafe { libc::poll(&raw mut poll, 1, 0) };
        if ready < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(ready > 0)
    }
}

/// Whether this process reaps its orphaned descendants, and if not why,
/// once the command line has tried. Unset in the MCP server, which never does.
#[cfg(target_os = "linux")]
static ADOPTION: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();

/// Make this `kettle exec` process the reaper of its orphaned descendants.
///
/// A descendant that leaves the PTY session with `setsid()` escapes the
/// session teardown. As a child subreaper, this process receives such a
/// descendant when its own parent exits, so a timeout or cancellation can
/// still stop it. Only the command-line path does this: it runs one command
/// per process, so everything adopted here belongs to that command. Linux MCP
/// starts a separate CLI supervisor for each concurrent command instead of
/// adopting orphans in the server.
///
/// When that cannot be set up, a timeout or cancellation reports its teardown
/// as unverified, since an escaped descendant could still be running.
#[cfg(target_os = "linux")]
fn adopt_orphaned_descendants() {
    let _ = ADOPTION.set(enable_orphan_adoption());
}

#[cfg(target_os = "linux")]
fn enable_orphan_adoption() -> Result<(), String> {
    // An ignored SIGCHLD, or SA_NOCLDWAIT, inherited from the launcher makes
    // the kernel reap children as they exit, and a reaped child's PID can be
    // reused before the sweep signals it. The PTY backend resets SIGCHLD in
    // the command before it runs, so this changes nothing for the command.
    // SAFETY: an all-zero sigaction is SIG_DFL with an empty mask and no
    // flags.
    let mut default: libc::sigaction = unsafe { std::mem::zeroed() };
    default.sa_sigaction = libc::SIG_DFL;
    // SAFETY: `default` is a valid sigaction, and the old one is not wanted.
    if unsafe { libc::sigaction(libc::SIGCHLD, &raw const default, std::ptr::null_mut()) } != 0 {
        return Err(format!(
            "cannot reset SIGCHLD: {}",
            std::io::Error::last_os_error()
        ));
    }
    // Adopted children are found in per-thread child lists, which a kernel
    // built without CONFIG_PROC_CHILDREN does not provide.
    std::fs::metadata("/proc/thread-self/children")
        .map_err(|error| format!("cannot read procfs child lists: {error}"))?;
    // SAFETY: PR_SET_CHILD_SUBREAPER takes an integer flag and no pointers.
    if unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) } != 0 {
        return Err(format!(
            "cannot become a child subreaper: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

/// Children of this process that came from the command's tree.
///
/// Every thread's procfs list is read, since a child belongs to the thread
/// that forked it. The PTY child `root` is excluded; its status belongs to the
/// PTY backend. So is any child still in this process's own session: helpers
/// this process starts itself stay there, while the command runs in the PTY's
/// session and an escaped descendant in one it created.
#[cfg(target_os = "linux")]
fn linux_adopted_children(
    scan: &mut adopted::AdoptedChildren,
    root: Option<u32>,
    deadline: Instant,
) -> std::io::Result<adopted::Batch> {
    // A resumed procfs read may contain a PID reaped in an earlier batch.
    // Authenticate child ownership again before using its session or PID.
    // SAFETY: getsid(0) queries this process and takes no pointers.
    let own_session = unsafe { libc::getsid(0) };
    if own_session == -1 {
        return Err(std::io::Error::last_os_error());
    }
    scan.next_batch(root, own_session, deadline, 16_384, |pid| {
        // SAFETY: siginfo_t is plain C data, for which all zero bytes are valid.
        let mut status: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // SAFETY: waitid writes into `status`, initialized storage owned here;
        // WNOWAIT leaves the child to be reaped later.
        if unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &raw mut status,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT | libc::__WALL,
            )
        } != 0
        {
            let error = std::io::Error::last_os_error();
            return if error.raw_os_error() == Some(libc::ECHILD) {
                Ok(-1)
            } else {
                Err(error)
            };
        }
        // SAFETY: getsid takes a PID and no pointers.
        let session = unsafe { libc::getsid(pid) };
        if session == -1 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(session)
        }
    })
}

/// Reap adopted descendants that already exited, so a long command that
/// detaches short-lived helpers does not leave zombies here until it ends.
#[cfg(target_os = "linux")]
fn linux_reap_exited_adopted(root: Option<u32>, scan: &mut adopted::AdoptedChildren) {
    if !matches!(ADOPTION.get(), Some(Ok(()))) {
        return;
    }
    let deadline = Instant::now() + Duration::from_millis(5);
    let children = match linux_adopted_children(scan, root, deadline) {
        Ok(batch) => batch.children,
        Err(_) => {
            *scan = adopted::AdoptedChildren::new(Path::new("/proc/self/task"));
            return;
        }
    };
    for pid in children {
        if Instant::now() >= deadline {
            break;
        }
        // SAFETY: `pid` is this process's child and only this process reaps
        // it; a null status pointer is allowed.
        unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG | libc::__WALL) };
    }
}

/// Kill and reap every descendant adopted during the run, including ones the
/// kills hand down. Returns whether none remains by `deadline`.
///
/// An unreaped child's PID cannot be reused (SIGCHLD was reset so the kernel
/// does not reap for us), so signalling a listed child reaches only that
/// process. Each child killed passes its own children to this process as it
/// exits, so rounds continue until a listing is empty. Where adoption could
/// not be set up, an escaped descendant may be running unseen, so the
/// teardown is not verified.
#[cfg(target_os = "linux")]
fn linux_kill_adopted(root: Option<u32>, deadline: Instant) -> bool {
    linux_kill_adopted_as(ADOPTION.get(), root, deadline)
}

#[cfg(target_os = "linux")]
fn linux_kill_adopted_as(
    adoption: Option<&Result<(), String>>,
    root: Option<u32>,
    deadline: Instant,
) -> bool {
    match adoption {
        None => return true,
        Some(Err(reason)) => {
            let _ = writeln!(
                std::io::stderr(),
                "kettle exec: cannot stop descendants that left the session: {reason}"
            );
            return false;
        }
        Some(Ok(())) => {}
    }
    let timed_out = |remaining: usize| {
        let _ = writeln!(
            std::io::stderr(),
            "kettle exec: adopted descendant teardown is unverified: scan or exit deadline \
             expired ({remaining} known descendant(s) remain)"
        );
        false
    };
    // Killed and not yet reaped. A reaped PID leaves the set, since a later
    // adoptee may be given the same number.
    let mut killed: std::collections::HashSet<libc::pid_t> = std::collections::HashSet::new();
    let mut scan = adopted::AdoptedChildren::new(Path::new("/proc/self/task"));
    let mut sweep_had_children = false;
    loop {
        let batch = match linux_adopted_children(&mut scan, root, deadline) {
            Ok(batch) => batch,
            Err(error) => {
                let _ = writeln!(
                    std::io::stderr(),
                    "kettle exec: cannot list adopted descendants: {error}"
                );
                return false;
            }
        };
        if Instant::now() >= deadline {
            return timed_out(killed.len() + batch.children.len());
        }
        sweep_had_children |= !batch.children.is_empty() || !killed.is_empty();
        if batch.complete {
            if !sweep_had_children && killed.is_empty() {
                return true;
            }
            sweep_had_children = false;
        }
        let children = batch.children;
        for &pid in &children {
            if killed.insert(pid) {
                // SAFETY: see above; `pid` is an unreaped child of this process.
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
            if Instant::now() >= deadline {
                return timed_out(killed.len());
            }
        }
        // SIGKILL cannot be blocked, but a child in uninterruptible sleep
        // exits late, so poll rather than block on any one of them.
        let mut reaped = Vec::new();
        for &pid in &killed {
            // SAFETY: as above; WNOHANG returns at once.
            if unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG | libc::__WALL) }
                != 0
            {
                reaped.push(pid);
            }
            if Instant::now() >= deadline {
                return timed_out(killed.len() - reaped.len());
            }
        }
        for pid in reaped {
            killed.remove(&pid);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[cfg(target_os = "linux")]
struct LinuxSession {
    id: u32,
    process_group: u32,
    root_identity: Option<LinuxProcessIdentity>,
    root: Option<LinuxPidHandle>,
    attach_warning: Option<String>,
}

#[cfg(target_os = "linux")]
impl LinuxSession {
    fn attach(root: u32) -> Self {
        let mut warning = None;
        let identity = match LinuxProcessIdentity::read(root) {
            Ok(identity) => identity,
            Err(error) => {
                warning = Some(format!("cannot read /proc/{root}/stat: {error}"));
                None
            }
        };
        let id = identity.map_or(root, |identity| identity.session);
        let root_handle = match identity {
            Some(identity) => match LinuxPidHandle::open(identity) {
                Ok(Some(handle)) => Some(handle),
                Ok(None) => {
                    warning = Some(format!(
                        "child {root} disappeared before its pidfd could be retained"
                    ));
                    None
                }
                Err(error) => {
                    warning = Some(format!("cannot open pidfd for child {root}: {error}"));
                    None
                }
            },
            None => None,
        };
        Self {
            id,
            process_group: root,
            root_identity: identity,
            root: root_handle,
            attach_warning: warning,
        }
    }

    fn terminate(&self) -> bool {
        let mut budget = LinuxProcScanBudget::new();
        let mut handles = std::collections::HashMap::new();
        let mut incomplete = false;
        if let Some(warning) = &self.attach_warning {
            incomplete = true;
            let _ = writeln!(
                std::io::stderr(),
                "kettle exec: Linux session cleanup is degraded: {warning}"
            );
        }
        let Some(root) = &self.root else {
            let _ = writeln!(
                std::io::stderr(),
                "kettle exec: Linux session cleanup cannot authenticate the original leader; \
                 refusing numeric session/process-group signals"
            );
            return false;
        };
        match root.fd.try_clone() {
            Ok(fd) => {
                handles.insert(
                    root.identity,
                    LinuxPidHandle {
                        identity: root.identity,
                        fd,
                    },
                );
            }
            Err(error) => {
                let _ = writeln!(
                    std::io::stderr(),
                    "kettle exec: could not retain child pidfd for cleanup: {error}; \
                     refusing numeric session/process-group signals"
                );
                return false;
            }
        }

        // Stop the original leader through its pidfd first, then prove that
        // the exact start-time identity remains present. While that stopped
        // process (or its unreaped zombie) exists, Linux cannot recycle its PID
        // as a new session or process-group id. Without this anchor a numeric
        // scan or kill could reach a newly created, unrelated session.
        let root_stopped = match root.signal(libc::SIGSTOP) {
            Ok(signal_delivered) => match linux_wait_for_root_anchor(
                self.root_identity,
                signal_delivered,
                budget.deadline,
                || LinuxProcessStat::read(root.identity.pid),
            ) {
                Ok(anchored) => anchored,
                Err(error) => {
                    let _ = writeln!(
                        std::io::stderr(),
                        "kettle exec: cannot revalidate Linux session leader: {error}"
                    );
                    false
                }
            },
            Err(error) => {
                let _ = writeln!(
                    std::io::stderr(),
                    "kettle exec: cannot stop Linux session leader through pidfd: {error}"
                );
                false
            }
        };
        if !root_stopped {
            let _ = writeln!(
                std::io::stderr(),
                "kettle exec: Linux session cleanup cannot prove the original leader still \
                 anchors its numeric ids; refusing session/process-group signals"
            );
            return false;
        }

        // Cover the PTY's original process group even when procfs or pidfds
        // are unavailable. This cannot reach a member that deliberately made a
        // new group, but it is identity-safe: an existing process group keeps
        // its numeric id reserved until its final member exits.
        if !linux_signal_process_group(self.process_group, libc::SIGSTOP) {
            incomplete = true;
        }

        // Session membership is inherited and cannot be joined by an
        // unrelated process. Unlike ancestry it survives reparenting, and a
        // full /proc scan also sees children created by non-leader threads.
        // Hold pidfds before signaling so numeric PID reuse cannot redirect a
        // stop or kill to a different process.
        let mut stable = false;
        let mut scan_error = None;
        for _ in 0..8 {
            let before = handles.len();
            let scan = linux_session_processes(self.id, 4096, &mut budget, &handles);
            incomplete |= scan.incomplete;
            if let Some(error) = scan.error {
                scan_error.get_or_insert(error);
            }
            for handle in scan.handles {
                if let std::collections::hash_map::Entry::Vacant(entry) =
                    handles.entry(handle.identity)
                {
                    if let Err(error) = handle.signal(libc::SIGSTOP) {
                        incomplete = true;
                        let _ = writeln!(
                            std::io::stderr(),
                            "kettle exec: could not stop Linux session member {}: {error}",
                            handle.identity.pid
                        );
                    }
                    entry.insert(handle);
                }
            }

            // SIGSTOP delivery is asynchronous. Do not call a scan stable
            // until every retained identity is observed stopped (or gone),
            // because a still-running member can fork after the final scan.
            let stop_deadline =
                std::cmp::min(budget.deadline, Instant::now() + Duration::from_millis(100));
            let all_stopped = loop {
                let mut all_stopped = true;
                for handle in handles.values() {
                    match handle.stopped_or_gone() {
                        Ok(true) => {}
                        Ok(false) => all_stopped = false,
                        Err(error) => {
                            incomplete = true;
                            all_stopped = false;
                            let _ = writeln!(
                                std::io::stderr(),
                                "kettle exec: could not confirm Linux session member {} stopped: {error}",
                                handle.identity.pid
                            );
                        }
                    }
                }
                if all_stopped || Instant::now() >= stop_deadline {
                    break all_stopped;
                }
                std::thread::sleep(Duration::from_millis(2));
            };
            if all_stopped && handles.len() == before {
                stable = true;
                break;
            }
            if budget.exhausted {
                break;
            }
        }
        if budget.exhausted || !stable || incomplete {
            let cause = scan_error.map_or_else(String::new, |error| format!(" ({error})"));
            let _ = writeln!(
                std::io::stderr(),
                "kettle exec: Linux process cleanup could not prove the complete session was \
                 frozen{cause}; falling back to the PTY process group, and a member in another \
                 group may still be running"
            );
        }
        for handle in handles.values() {
            match handle.signal(libc::SIGKILL) {
                Ok(_) => {}
                Err(error) => {
                    incomplete = true;
                    let _ = handle.signal(libc::SIGCONT);
                    let _ = writeln!(
                        std::io::stderr(),
                        "kettle exec: could not kill Linux session member {}: {error}",
                        handle.identity.pid
                    );
                }
            }
        }
        if !linux_signal_process_group(self.process_group, libc::SIGKILL) {
            incomplete = true;
        }
        // A killed member hands its children to this process only as it exits,
        // and the adopted-descendant sweep that follows must see them. Wait
        // for every kill to land; an unreaped zombie counts as exited.
        let exit_deadline = Instant::now() + LINUX_ADOPTED_KILL_TIME;
        loop {
            let mut all_exited = true;
            for handle in handles.values() {
                if !handle.exited_or_gone().unwrap_or(false) {
                    all_exited = false;
                }
            }
            if all_exited {
                break;
            }
            if Instant::now() >= exit_deadline {
                incomplete = true;
                let _ = writeln!(
                    std::io::stderr(),
                    "kettle exec: a Linux session member did not exit after SIGKILL"
                );
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        stable && !incomplete
    }
}

#[cfg(target_os = "linux")]
fn linux_signal_process_group(group: u32, signal: libc::c_int) -> bool {
    let Ok(group) = libc::pid_t::try_from(group) else {
        return false;
    };
    // SAFETY: kill takes numeric arguments only; the group fits pid_t and
    // callers supply a POSIX signal for the tracked PTY session.
    let result = unsafe { libc::kill(-group, signal) };
    if result == 0 {
        true
    } else {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            // No member remains in this group. The retained root identity and
            // pidfd-backed session scan provide the ownership proof; an empty
            // fallback scope is already terminated.
            return true;
        }
        let _ = writeln!(
            std::io::stderr(),
            "kettle exec: could not signal Linux PTY process group {group}: {error}"
        );
        false
    }
}

#[cfg(target_os = "linux")]
fn linux_root_anchors_numeric_scope(
    expected: Option<LinuxProcessIdentity>,
    current: Option<LinuxProcessStat>,
) -> bool {
    matches!(
        (expected, current),
        (Some(expected), Some(current))
            if current.identity == expected && matches!(current.state, b'T' | b't' | b'Z' | b'X')
    )
}

#[cfg(target_os = "linux")]
fn linux_wait_for_root_anchor(
    expected: Option<LinuxProcessIdentity>,
    signal_delivered: bool,
    deadline: Instant,
    mut read: impl FnMut() -> std::io::Result<Option<LinuxProcessStat>>,
) -> std::io::Result<bool> {
    // SIGSTOP acknowledgement shares the session scan budget.
    loop {
        let current = read()?;
        // An unreaped zombie reserves its ids even when signaling returns ESRCH.
        if linux_root_anchors_numeric_scope(expected, current) {
            return Ok(true);
        }
        if !signal_delivered
            || current.is_none()
            || current.map(|stat| stat.identity) != expected
            || Instant::now() >= deadline
        {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[cfg(target_os = "linux")]
struct LinuxSessionScan {
    handles: Vec<LinuxPidHandle>,
    incomplete: bool,
    /// The first error that made the scan incomplete, for the warning.
    error: Option<std::io::Error>,
}

#[cfg(target_os = "linux")]
/// Opens a pidfd for each member of `session` that `known` does not already
/// hold. Teardown keeps every member's handle across scan rounds, so
/// reopening known members would hold two descriptors per member and run a
/// session of a few hundred processes into the open-file limit. `limit` caps
/// the known and new handles together.
fn linux_session_processes<S: std::hash::BuildHasher>(
    session: u32,
    limit: usize,
    budget: &mut LinuxProcScanBudget,
    known: &std::collections::HashMap<LinuxProcessIdentity, LinuxPidHandle, S>,
) -> LinuxSessionScan {
    if known.len() >= limit {
        budget.exhausted = true;
        return LinuxSessionScan {
            handles: Vec::new(),
            incomplete: true,
            error: None,
        };
    }
    let processes = match std::fs::read_dir("/proc") {
        Ok(processes) => processes,
        Err(error) => {
            return LinuxSessionScan {
                handles: Vec::new(),
                incomplete: true,
                error: Some(error),
            };
        }
    };
    let own_pid = std::process::id();
    let mut members = Vec::new();
    let mut incomplete = false;
    let mut first_error = None;
    for process in processes {
        let process = match process {
            Ok(process) => process,
            Err(error) => {
                incomplete = true;
                first_error.get_or_insert(error);
                continue;
            }
        };
        if !budget.process() {
            break;
        }
        let Some(pid) = process
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        if pid == own_pid {
            continue;
        }
        let identity = match LinuxProcessIdentity::read(pid) {
            Ok(Some(identity)) => identity,
            Ok(None) => continue,
            Err(error) => {
                incomplete = true;
                first_error.get_or_insert(error);
                continue;
            }
        };
        if identity.session == session && !known.contains_key(&identity) {
            match LinuxPidHandle::open(identity) {
                Ok(Some(handle)) => {
                    members.push(handle);
                    if known.len() + members.len() >= limit {
                        budget.exhausted = true;
                        break;
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    incomplete = true;
                    first_error.get_or_insert(error);
                }
            }
        }
    }
    LinuxSessionScan {
        handles: members,
        incomplete,
        error: first_error,
    }
}

fn record_chunk(recorder: &mut Option<kettle_core::record::Recorder>, bytes: &[u8]) {
    let Some(recorder) = recorder.as_mut() else {
        return;
    };
    recorder.record_output(bytes);
    #[cfg(test)]
    tests::note_recorded_output(bytes);
    report_recording_status(recorder);
}

fn report_recording_status(recorder: &mut kettle_core::record::Recorder) {
    use kettle_core::record::RecordStatus;

    let Some(status) = recorder.take_status_change() else {
        return;
    };
    let reason = match status {
        RecordStatus::LimitReached => "512 MiB session limit reached",
        RecordStatus::Overloaded => "bounded persistence queue filled; the asciicast is incomplete",
        RecordStatus::IoError => "recording I/O failed or finalization exceeded its bound",
        RecordStatus::Recording => return,
    };
    let _ = writeln!(
        std::io::stderr(),
        "kettle exec: asciicast capture stopped ({reason}); the trace is incomplete"
    );
}

fn finish_recording(recorder: &mut Option<kettle_core::record::Recorder>, timeout: Duration) {
    if let Some(mut recorder) = recorder.take() {
        // `finish_with_timeout` polls `is_finished` and joins only an exited
        // worker. A filesystem call that never returns therefore consumes this
        // explicit grace, never the lifecycle thread's remaining lifetime.
        let _ = recorder.finish_with_timeout(timeout);
        report_recording_status(&mut recorder);
    }
}

fn poll_recording_finish(
    recorder: &mut Option<kettle_core::record::Recorder>,
    deadline: Instant,
) -> bool {
    let Some(active) = recorder.as_mut() else {
        return true;
    };
    if active.try_finish() {
        report_recording_status(active);
        recorder.take();
        return true;
    }
    report_recording_status(active);
    if Instant::now() < deadline {
        return false;
    }
    // A zero-duration final poll marks a writer still inside the OS as failed
    // and detaches it. The CLI reports that failure before returning, while a
    // healthy worker is joined only after `is_finished` proved it safe.
    let mut active = recorder.take().expect("recorder was present above");
    let _ = active.finish_with_timeout(Duration::ZERO);
    report_recording_status(&mut active);
    true
}

/// Map a child's raw exit code into the code this process should report.
///
/// On Unix `std::process::exit` only keeps the low 8 bits, and portable-pty
/// folds signal death into the code there, so we mask to 0..=255 — the value we
/// log then matches what the shell would see. On Windows the full 32-bit code
/// is meaningful (children routinely exit with codes outside 0..=255, e.g.
/// `STATUS_ACCESS_VIOLATION` 0xC0000005), so we reinterpret the bits rather
/// than truncating or saturating.
///
/// Saturating would turn 0xC0000005 into 0x7FFFFFFF and destroy the
/// diagnostic. `as i32` preserves every bit, and Windows takes the low 32 bits
/// back off the process exit, so the caller sees the status the child really
/// died with.
fn clamp_code(code: u32) -> i32 {
    #[cfg(unix)]
    {
        (code & 0xff) as i32
    }
    #[cfg(windows)]
    {
        code as i32
    }
    #[cfg(not(any(unix, windows)))]
    {
        (code & 0xff) as i32
    }
}

/// Poll the child's exit status for up to ~250 ms after its VT `Exit` event, to
/// cover the brief window before the OS reaps it. `None` only if it never
/// materializes (then the caller reports a non-zero sentinel, never a false 0).
fn wait_for_exit_code(term: &Terminal) -> Option<u32> {
    let deadline = Instant::now() + CHILD_EXIT_STATUS_WAIT;
    loop {
        if let Some(c) = term.child_exit_code() {
            return Some(c);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Decode the longest valid UTF-8 prefix of `carry` into `out`, retaining a
/// genuinely-incomplete trailing sequence in `carry` for the next call (so a
/// codepoint split across two PTY reads isn't mangled into U+FFFD halves);
/// genuinely-invalid bytes become one U+FFFD.
fn push_utf8_streaming(carry: &mut Vec<u8>, bytes: &[u8], out: &mut String) {
    carry.extend_from_slice(bytes);
    let mut offset = 0;
    loop {
        match std::str::from_utf8(&carry[offset..]) {
            Ok(s) => {
                out.push_str(s);
                offset = carry.len();
                break;
            }
            Err(e) => {
                let valid = e.valid_up_to();
                // SAFETY: from_utf8 validated this prefix.
                out.push_str(unsafe {
                    std::str::from_utf8_unchecked(&carry[offset..offset + valid])
                });
                offset += valid;
                match e.error_len() {
                    None => break,
                    Some(n) => {
                        out.push('\u{FFFD}');
                        offset += n;
                    }
                }
            }
        }
    }
    carry.drain(..offset);
}

#[derive(Clone, Copy)]
enum OutputFinish {
    /// Ordinary completion is lossless: enqueue a final flush after every
    /// admitted command has completed, then poll it from lifecycle turns.
    Complete,
    /// Timeout, cancellation, and fatal teardown must not wait for a stalled
    /// stdout consumer.
    AbandonPending,
}

trait ExecOutput {
    /// Try to publish the one lifecycle-owned pending command.
    fn ready(&mut self) -> OutputResult<bool>;
    /// Wait up to `limit` for a blocked sink to accept its pending command,
    /// instead of sleeping a fixed turn while it catches up. A sink with
    /// nothing to wait on sleeps out the limit.
    fn wait_ready(&mut self, limit: Duration) -> OutputResult<()> {
        std::thread::sleep(limit);
        Ok(())
    }
    /// Whether every command admitted before this call has completed.
    fn drained(&mut self) -> OutputResult<bool> {
        self.ready()
    }
    /// Whether a previously requested complete finish has flushed and joined.
    /// Direct sinks finish synchronously; worker-backed sinks override this.
    fn completion_ready(&mut self) -> OutputResult<bool> {
        Ok(true)
    }
    fn start(&mut self, cols: u16, rows: u16) -> OutputResult<()>;
    fn output(&mut self, bytes: Vec<u8>) -> OutputResult<()>;
    fn title(&mut self, title: String) -> OutputResult<()>;
    fn finish(&mut self, code: i32, duration: Duration, mode: OutputFinish) -> OutputResult<()>;
}

/// Collect the bounded tail synchronously, then deliver it through the same
/// worker acknowledgements as streaming output. The engine retains its tree
/// and keeps checking cancellation/deadlines until that final write completes.
struct CaptureOutput {
    outputter: Outputter,
    tail: Option<TailSink>,
    delivery: WorkerOutput,
}

impl CaptureOutput {
    fn spawn(mode: OutputMode, sink: impl Write + Send + 'static) -> std::io::Result<Self> {
        Ok(Self {
            outputter: Outputter::new(mode),
            tail: Some(TailSink::new(1024 * 1024)),
            delivery: WorkerOutput::spawn(OutputMode::Raw, sink)?,
        })
    }
}

impl ExecOutput for CaptureOutput {
    fn ready(&mut self) -> OutputResult<bool> {
        self.delivery.ready()
    }

    fn completion_ready(&mut self) -> OutputResult<bool> {
        self.delivery.completion_ready()
    }

    fn start(&mut self, cols: u16, rows: u16) -> OutputResult<()> {
        self.outputter
            .start(
                self.tail.as_mut().expect("capture is collecting"),
                cols,
                rows,
            )
            .map_err(Into::into)
    }

    fn output(&mut self, bytes: Vec<u8>) -> OutputResult<()> {
        self.outputter
            .output(self.tail.as_mut().expect("capture is collecting"), &bytes)
            .map_err(Into::into)
    }

    fn title(&mut self, title: String) -> OutputResult<()> {
        self.outputter
            .title(self.tail.as_mut().expect("capture is collecting"), &title)
            .map_err(Into::into)
    }

    fn finish(&mut self, code: i32, duration: Duration, mode: OutputFinish) -> OutputResult<()> {
        if let Some(mut tail) = self.tail.take() {
            self.outputter.finish(&mut tail, code, duration)?;
            // Keep bytes intact until the MCP parent converts to lossy UTF-8,
            // including when trimming split a multibyte sequence.
            self.delivery.output(tail.tail().to_vec())?;
        }
        self.delivery.finish(code, duration, mode)
    }
}

#[cfg(any(not(target_os = "linux"), test))]
struct DirectOutput<'a> {
    outputter: Outputter,
    sink: &'a mut dyn Write,
}

#[cfg(any(not(target_os = "linux"), test))]
impl<'a> DirectOutput<'a> {
    fn new(mode: OutputMode, sink: &'a mut dyn Write) -> Self {
        Self {
            outputter: Outputter::new(mode),
            sink,
        }
    }
}

#[cfg(any(not(target_os = "linux"), test))]
impl ExecOutput for DirectOutput<'_> {
    fn ready(&mut self) -> OutputResult<bool> {
        Ok(true)
    }

    fn start(&mut self, cols: u16, rows: u16) -> OutputResult<()> {
        self.outputter
            .start(self.sink, cols, rows)
            .map_err(Into::into)
    }

    fn output(&mut self, bytes: Vec<u8>) -> OutputResult<()> {
        self.outputter.output(self.sink, &bytes).map_err(Into::into)
    }

    fn title(&mut self, title: String) -> OutputResult<()> {
        self.outputter.title(self.sink, &title).map_err(Into::into)
    }

    fn finish(&mut self, code: i32, duration: Duration, _mode: OutputFinish) -> OutputResult<()> {
        self.outputter
            .finish(self.sink, code, duration)
            .map_err(Into::into)
    }
}

enum OutputCommand {
    Start { cols: u16, rows: u16 },
    Output(Vec<u8>),
    Title(String),
    Finish { code: i32, duration: Duration },
}

/// Own stdout on a dedicated bounded worker so an OS-level `write` cannot park
/// the PTY lifecycle thread. At most the channel plus `pending` are retained;
/// once full, the lifecycle stops draining the lossless PTY output channel and
/// lets bounded backpressure propagate to the child.
struct WorkerOutput {
    mode: OutputMode,
    sender: Option<Sender<OutputCommand>>,
    pending: Option<OutputCommand>,
    outstanding: Arc<AtomicUsize>,
    completion_started: bool,
    worker: Option<std::thread::JoinHandle<()>>,
    outcome_rx: Receiver<OutputResult<()>>,
    outcome: Option<OutputResult<()>>,
}

/// `main` restores the conventional Unix SIGPIPE disposition for ordinary CLI
/// writes. Exec and MCP writers must instead observe `EPIPE` so the lifecycle
/// can stop owned commands before exiting with a numeric failure status.
#[cfg(unix)]
pub(crate) fn block_sigpipe_for_current_thread() -> std::io::Result<()> {
    // SAFETY: sigemptyset/sigaddset initialize and mutate only this local set;
    // pthread_sigmask applies it to the calling writer thread.
    unsafe {
        let mut signals: libc::sigset_t = std::mem::zeroed();
        if libc::sigemptyset(&mut signals) != 0 || libc::sigaddset(&mut signals, libc::SIGPIPE) != 0
        {
            return Err(std::io::Error::last_os_error());
        }
        let error = libc::pthread_sigmask(libc::SIG_BLOCK, &signals, std::ptr::null_mut());
        if error == 0 {
            Ok(())
        } else {
            Err(std::io::Error::from_raw_os_error(error))
        }
    }
}

#[cfg(not(unix))]
pub(crate) fn block_sigpipe_for_current_thread() -> std::io::Result<()> {
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "android"))]
pub(crate) fn consume_pending_sigpipe(error: &std::io::Error) {
    if error.kind() != std::io::ErrorKind::BrokenPipe {
        return;
    }
    // A blocked synchronous SIGPIPE remains pending after write returns EPIPE.
    // Consume it before this thread exits; otherwise pthread teardown can make
    // the default disposition observable after the lifecycle already chose 74.
    // SAFETY: all pointers refer to initialized local signal/timespec values,
    // and SIGPIPE is blocked on this thread before any output write occurs.
    unsafe {
        let mut signals: libc::sigset_t = std::mem::zeroed();
        if libc::sigemptyset(&mut signals) != 0 || libc::sigaddset(&mut signals, libc::SIGPIPE) != 0
        {
            return;
        }
        let timeout = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        loop {
            let signal = libc::sigtimedwait(&signals, std::ptr::null_mut(), &timeout);
            if signal == libc::SIGPIPE {
                return;
            }
            if signal == -1
                && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
            {
                continue;
            }
            return;
        }
    }
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
pub(crate) fn consume_pending_sigpipe(error: &std::io::Error) {
    if error.kind() != std::io::ErrorKind::BrokenPipe {
        return;
    }
    // macOS and the BSDs do not expose sigtimedwait. Check the blocked set
    // first so a synthetic BrokenPipe cannot make sigwait block forever, then
    // synchronously consume a real pending SIGPIPE before this thread exits.
    // SAFETY: all pointers refer to initialized local signal sets/values, and
    // SIGPIPE is blocked on this thread before any output write occurs.
    unsafe {
        let mut signals: libc::sigset_t = std::mem::zeroed();
        if libc::sigemptyset(&mut signals) != 0 || libc::sigaddset(&mut signals, libc::SIGPIPE) != 0
        {
            return;
        }
        let mut pending: libc::sigset_t = std::mem::zeroed();
        if libc::sigpending(&mut pending) != 0 || libc::sigismember(&pending, libc::SIGPIPE) != 1 {
            return;
        }
        let mut signal = 0;
        loop {
            let wait_error = libc::sigwait(&signals, &mut signal);
            if wait_error == 0 {
                return;
            }
            if wait_error != libc::EINTR {
                return;
            }
        }
    }
}

#[cfg(not(unix))]
pub(crate) fn consume_pending_sigpipe(_error: &std::io::Error) {}

/// Retire one command from the stdout worker.
///
/// Failure publication must precede the acknowledgement that drops
/// `outstanding` to zero. The lifecycle samples that counter to decide whether
/// an already-admitted write has drained; publishing in the opposite order
/// creates a window where a failed write looks successfully complete.
fn retire_output_command(
    outstanding: &AtomicUsize,
    result: std::io::Result<()>,
    finished: bool,
    publish_outcome: impl FnOnce(OutputResult<()>),
) -> bool {
    match result {
        Ok(()) => {
            let previous = outstanding.fetch_sub(1, Ordering::AcqRel);
            debug_assert!(previous != 0, "stdout command was not tracked");
            if finished {
                publish_outcome(Ok(()));
            }
            finished
        }
        Err(error) => {
            consume_pending_sigpipe(&error);
            publish_outcome(Err(error.into()));
            let previous = outstanding.fetch_sub(1, Ordering::AcqRel);
            debug_assert!(previous != 0, "stdout command was not tracked");
            true
        }
    }
}

impl WorkerOutput {
    fn spawn(mode: OutputMode, mut sink: impl Write + Send + 'static) -> std::io::Result<Self> {
        let (sender, receiver) = crossbeam_channel::bounded(OUTPUT_WRITER_QUEUE_DEPTH);
        let (outcome_tx, outcome_rx) = crossbeam_channel::bounded(1);
        let outstanding = Arc::new(AtomicUsize::new(0));
        let worker_outstanding = Arc::clone(&outstanding);
        let worker = std::thread::Builder::new()
            .name("kettle-stdout-writer".into())
            .spawn(move || match block_sigpipe_for_current_thread() {
                Err(error) => {
                    let _ = outcome_tx.send(Err(error.into()));
                }
                Ok(()) => {
                    let mut outputter = Outputter::new(mode);
                    loop {
                        let command = match receiver.recv() {
                            Ok(command) => command,
                            Err(_) => {
                                let _ = outcome_tx.send(Err(OutputDeliveryError::unexpected(
                                    "stdout writer command channel closed before completion",
                                )));
                                break;
                            }
                        };
                        let (finished, result) = match command {
                            OutputCommand::Start { cols, rows } => {
                                (false, outputter.start(&mut sink, cols, rows))
                            }
                            OutputCommand::Output(bytes) => {
                                (false, outputter.output(&mut sink, &bytes))
                            }
                            OutputCommand::Title(title) => {
                                (false, outputter.title(&mut sink, &title))
                            }
                            OutputCommand::Finish { code, duration } => {
                                (true, outputter.finish(&mut sink, code, duration))
                            }
                        };
                        if retire_output_command(&worker_outstanding, result, finished, |outcome| {
                            let _ = outcome_tx.send(outcome);
                        }) {
                            break;
                        }
                    }
                }
            })?;
        Ok(Self {
            mode,
            sender: Some(sender),
            pending: None,
            outstanding,
            completion_started: false,
            worker: Some(worker),
            outcome_rx,
            outcome: None,
        })
    }

    fn poll_worker_outcome(&mut self) -> OutputResult<bool> {
        if self.outcome.is_none() {
            match self.outcome_rx.try_recv() {
                Ok(outcome) => self.outcome = Some(outcome),
                Err(crossbeam_channel::TryRecvError::Empty) => {}
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    self.outcome = Some(Err(OutputDeliveryError::unexpected(
                        "stdout writer stopped without reporting an outcome",
                    )));
                }
            }
        }
        match self.outcome.as_ref() {
            Some(Ok(())) => Ok(true),
            Some(Err(error)) => Err(error.clone()),
            None => Ok(false),
        }
    }

    fn dispatch(&mut self, command: OutputCommand) -> OutputResult<bool> {
        debug_assert!(self.pending.is_none());
        if self.poll_worker_outcome()? {
            return Err(OutputDeliveryError::unexpected(
                "stdout writer completed before accepting all output",
            ));
        }
        let Some(sender) = self.sender.as_ref() else {
            return Err(OutputDeliveryError::unexpected(
                "stdout writer is no longer available",
            ));
        };
        self.outstanding.fetch_add(1, Ordering::AcqRel);
        match sender.try_send(command) {
            Ok(()) => Ok(true),
            Err(crossbeam_channel::TrySendError::Full(command)) => {
                self.outstanding.fetch_sub(1, Ordering::AcqRel);
                self.pending = Some(command);
                Ok(false)
            }
            Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                self.outstanding.fetch_sub(1, Ordering::AcqRel);
                match self.poll_worker_outcome() {
                    Err(error) => Err(error),
                    _ => Err(OutputDeliveryError::unexpected(
                        "stdout writer stopped before accepting all output",
                    )),
                }
            }
        }
    }

    fn enqueue(&mut self, command: OutputCommand) -> OutputResult<()> {
        let _ = self.dispatch(command)?;
        Ok(())
    }

    fn finish_complete(&mut self, code: i32, duration: Duration) -> OutputResult<()> {
        debug_assert!(self.pending.is_none());
        debug_assert!(!self.completion_started);
        self.completion_started = true;
        self.enqueue(OutputCommand::Finish { code, duration })
    }

    /// Queue the final command if nothing is stuck ahead of it, then wait up to
    /// `grace` for the worker to confirm it. Returns the dispatch result and
    /// whether every command reached stdout.
    ///
    /// The worker reports success only after it writes and flushes Finish, and
    /// every command queued earlier precedes Finish. Success therefore means
    /// the consumer accepted all output, including the JSON exit event, before
    /// `main` calls `process::exit`. Returning without it would let that event
    /// race process teardown. The `outstanding` counter cannot answer this
    /// either, because it includes Finish itself.
    fn queue_final_write(
        &mut self,
        code: i32,
        duration: Duration,
        grace: Duration,
    ) -> (OutputResult<()>, bool) {
        let dispatch_result = if !self.completion_started && self.pending.is_none() {
            self.enqueue(OutputCommand::Finish { code, duration })
        } else {
            self.poll_worker_outcome().map(|_| ())
        };
        // Finish is in the worker's queue if ordinary completion queued it
        // already or it just fit behind the admitted output. A command still
        // pending on this thread never reached the worker, so waiting could
        // not deliver it.
        let finish_queued = dispatch_result.is_ok() && self.pending.is_none();
        if finish_queued {
            match self.worker_succeeded_within(grace) {
                Ok(delivered) => (dispatch_result, delivered),
                Err(error) => (Err(error), false),
            }
        } else {
            (dispatch_result, false)
        }
    }

    fn worker_succeeded_within(&mut self, limit: Duration) -> OutputResult<bool> {
        if self.outcome.is_none() {
            match self.outcome_rx.recv_timeout(limit) {
                Ok(outcome) => self.outcome = Some(outcome),
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => return Ok(false),
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                    self.outcome = Some(Err(OutputDeliveryError::unexpected(
                        "stdout writer stopped without reporting an outcome",
                    )));
                }
            }
        }
        self.poll_worker_outcome()
    }

    fn finish_abandoning_pending(&mut self, code: i32, duration: Duration) -> OutputResult<()> {
        let (dispatch_result, delivered) =
            self.queue_final_write(code, duration, FINAL_WRITE_GRACE);

        // Say so on stderr rather than only in a debug log. The exit code here
        // is the child's own when it was collected, so a caller that reads only
        // the status cannot otherwise tell a fully delivered run from one whose
        // tail was dropped because the caller's own reader stalled.
        if dispatch_result.is_ok() && !delivered {
            let _ = writeln!(
                std::io::stderr(),
                "kettle exec: stdout was not fully delivered before the run stopped; \
                 the consumer had not accepted all output"
            );
        }

        // Chosen timeout/cancellation contract: commands already accepted by
        // the worker get `FINAL_WRITE_GRACE` to finish, and the lifecycle
        // waits no longer than that. The lifecycle-owned pending command, any raw
        // PTY tail not admitted to stdout, and a final JSON exit event that
        // cannot enter the full queue are abandoned explicitly. `main` then
        // calls `process::exit`, which terminates a writer still blocked in the
        // OS. Ordinary completion polls acknowledgements and the final worker
        // exit from the lifecycle loop, so it remains lossless without hiding
        // a later deadline or cancellation.
        self.pending = None;
        drop(self.sender.take());
        drop(self.worker.take());
        dispatch_result
    }
}

impl ExecOutput for WorkerOutput {
    /// Hands the pending command to the writer as soon as its queue has room.
    /// Any failure puts the command back, and the next `ready` reports it
    /// through `dispatch` exactly as before.
    fn wait_ready(&mut self, limit: Duration) -> OutputResult<()> {
        let Some(command) = self.pending.take() else {
            std::thread::sleep(limit);
            return Ok(());
        };
        let Some(sender) = self.sender.as_ref() else {
            self.pending = Some(command);
            std::thread::sleep(limit);
            return Ok(());
        };
        self.outstanding.fetch_add(1, Ordering::AcqRel);
        match sender.send_timeout(command, limit) {
            Ok(()) => Ok(()),
            Err(
                crossbeam_channel::SendTimeoutError::Timeout(command)
                | crossbeam_channel::SendTimeoutError::Disconnected(command),
            ) => {
                self.outstanding.fetch_sub(1, Ordering::AcqRel);
                self.pending = Some(command);
                Ok(())
            }
        }
    }

    fn ready(&mut self) -> OutputResult<bool> {
        if self.poll_worker_outcome()? {
            return if self.completion_started {
                Ok(true)
            } else {
                Err(OutputDeliveryError::unexpected(
                    "stdout writer completed before the output stream",
                ))
            };
        }
        let Some(command) = self.pending.take() else {
            return Ok(true);
        };
        self.dispatch(command)
    }

    fn drained(&mut self) -> OutputResult<bool> {
        if !self.ready()? {
            return Ok(false);
        }
        // Load before polling the outcome. On failure the worker publishes the
        // error before its release decrement; observing zero here therefore
        // makes that error visible to the following poll rather than allowing
        // one false `Ok(true)` sample between the two operations.
        let outstanding = self.outstanding.load(Ordering::Acquire);
        let _ = self.poll_worker_outcome()?;
        Ok(outstanding == 0)
    }

    fn completion_ready(&mut self) -> OutputResult<bool> {
        if !self.poll_worker_outcome()? {
            return Ok(false);
        }
        let Some(worker) = self.worker.as_ref() else {
            return Ok(true);
        };
        if !worker.is_finished() {
            return Ok(false);
        }
        drop(self.sender.take());
        if self
            .worker
            .take()
            .is_some_and(|worker| worker.join().is_err())
        {
            return Err(OutputDeliveryError::unexpected(
                "stdout writer panicked after reporting completion",
            ));
        }
        Ok(true)
    }

    fn start(&mut self, cols: u16, rows: u16) -> OutputResult<()> {
        if self.mode == OutputMode::Json {
            self.enqueue(OutputCommand::Start { cols, rows })?;
        }
        Ok(())
    }

    fn output(&mut self, bytes: Vec<u8>) -> OutputResult<()> {
        self.enqueue(OutputCommand::Output(bytes))
    }

    fn title(&mut self, title: String) -> OutputResult<()> {
        if self.mode == OutputMode::Json {
            self.enqueue(OutputCommand::Title(title))?;
        }
        Ok(())
    }

    fn finish(&mut self, code: i32, duration: Duration, mode: OutputFinish) -> OutputResult<()> {
        match mode {
            OutputFinish::Complete => self.finish_complete(code, duration),
            OutputFinish::AbandonPending => self.finish_abandoning_pending(code, duration),
        }
    }
}

/// `--json` event shapes, serialized without building a `serde_json::Value`.
///
/// Fields are declared in alphabetical order, the order a `serde_json::Value`
/// map serializes in (serde_json sorts keys unless `preserve_order` is
/// enabled), so every event keeps its exact bytes.
#[derive(serde::Serialize)]
struct JsonStartEvent {
    cols: u16,
    event: &'static str,
    rows: u16,
    v: u8,
}

/// An `output` or `title` event, borrowing its text.
#[derive(serde::Serialize)]
struct JsonDataEvent<'a> {
    data: &'a str,
    event: &'static str,
    v: u8,
}

#[derive(serde::Serialize)]
struct JsonExitEvent {
    code: i32,
    duration_ms: u64,
    event: &'static str,
    v: u8,
}

/// Append `event` to `line` as one newline-terminated JSON line.
///
/// Callers hand the finished line to the sink in one `write_all`. The Unix
/// sink is an unbuffered descriptor, and serializing straight into it takes
/// one `write` per formatter piece, about 30 per event. Each is a syscall and
/// a place where a stop or failure can leave half a JSON line behind.
fn append_json_line(line: &mut Vec<u8>, event: &impl serde::Serialize) -> std::io::Result<()> {
    serde_json::to_writer(&mut *line, event)?;
    line.push(b'\n');
    Ok(())
}

/// Render child output to stdout in the selected mode.
struct Outputter {
    mode: OutputMode,
    stripper: AnsiStripper,
    scratch: Vec<u8>,
    /// Carry for an incomplete multibyte UTF-8 sequence split across reads
    /// (JSON mode, where output is decoded to a string per chunk).
    utf8_carry: Vec<u8>,
    /// Decoded text of a chunk that needed the carry (JSON mode).
    text: String,
    /// The JSON line being assembled. Reused across events, so its capacity
    /// settles at the largest event, which one PTY read bounds.
    line: Vec<u8>,
}

impl Outputter {
    fn new(mode: OutputMode) -> Self {
        Self {
            mode,
            stripper: AnsiStripper::default(),
            scratch: Vec::with_capacity(8192),
            utf8_carry: Vec::new(),
            text: String::new(),
            line: Vec::new(),
        }
    }

    fn start(&mut self, sink: &mut dyn Write, cols: u16, rows: u16) -> std::io::Result<()> {
        if self.mode == OutputMode::Json {
            self.line.clear();
            append_json_line(
                &mut self.line,
                &JsonStartEvent {
                    cols,
                    event: "start",
                    rows,
                    v: 1,
                },
            )?;
            sink.write_all(&self.line)?;
            sink.flush()?;
        }
        Ok(())
    }

    fn output(&mut self, sink: &mut dyn Write, bytes: &[u8]) -> std::io::Result<()> {
        match self.mode {
            OutputMode::Raw => {
                sink.write_all(bytes)?;
                sink.flush()?;
            }
            OutputMode::StripAnsi => {
                self.scratch.clear();
                self.stripper.push(bytes, &mut self.scratch);
                sink.write_all(&self.scratch)?;
                sink.flush()?;
            }
            OutputMode::Json => {
                // Most chunks are complete UTF-8 with nothing carried over, so
                // borrow them instead of copying through the carry.
                let data = match std::str::from_utf8(bytes) {
                    Ok(text) if self.utf8_carry.is_empty() => text,
                    _ => {
                        self.text.clear();
                        push_utf8_streaming(&mut self.utf8_carry, bytes, &mut self.text);
                        self.text.as_str()
                    }
                };
                if data.is_empty() {
                    return Ok(()); // only an incomplete sequence so far — wait for more
                }
                self.line.clear();
                append_json_line(
                    &mut self.line,
                    &JsonDataEvent {
                        data,
                        event: "output",
                        v: 1,
                    },
                )?;
                sink.write_all(&self.line)?;
                sink.flush()?;
            }
        }
        Ok(())
    }

    fn title(&mut self, sink: &mut dyn Write, title: &str) -> std::io::Result<()> {
        if self.mode == OutputMode::Json {
            self.line.clear();
            append_json_line(
                &mut self.line,
                &JsonDataEvent {
                    data: title,
                    event: "title",
                    v: 1,
                },
            )?;
            sink.write_all(&self.line)?;
            sink.flush()?;
        }
        Ok(())
    }

    fn finish(&mut self, sink: &mut dyn Write, code: i32, dur: Duration) -> std::io::Result<()> {
        if self.mode == OutputMode::Json {
            // Flush any trailing incomplete UTF-8 sequence lossily before the
            // exit event, so a stream that ends mid-codepoint doesn't silently
            // drop its final bytes.
            // Both lines go to the sink in one `write_all`.
            self.line.clear();
            if !self.utf8_carry.is_empty() {
                append_json_line(
                    &mut self.line,
                    &JsonDataEvent {
                        data: &String::from_utf8_lossy(&self.utf8_carry),
                        event: "output",
                        v: 1,
                    },
                )?;
                self.utf8_carry.clear();
            }
            append_json_line(
                &mut self.line,
                &JsonExitEvent {
                    code,
                    duration_ms: dur.as_millis() as u64,
                    event: "exit",
                    v: 1,
                },
            )?;
            sink.write_all(&self.line)?;
        }
        sink.flush()
    }
}

enum StdinPumpEvent {
    Data(Vec<u8>),
    Eof,
    ReadError(String),
}

enum StdinPumpResult {
    Eof(Result<bool, String>),
    ReadError(String),
    ForwardError(String),
}

struct PendingWrite {
    bytes: Vec<u8>,
    offset: usize,
}

impl PendingWrite {
    fn new(bytes: Vec<u8>) -> Option<Self> {
        (!bytes.is_empty()).then_some(Self { bytes, offset: 0 })
    }

    fn remaining(&self) -> &[u8] {
        &self.bytes[self.offset..]
    }

    fn advance(&mut self, count: usize) -> bool {
        self.offset += count;
        self.offset == self.bytes.len()
    }
}

fn priority_reply_may_start(
    reply_current: &Option<PendingWrite>,
    stdin_current: &Option<PendingWrite>,
) -> bool {
    reply_current.is_none() && stdin_current.is_none()
}

fn process_stdin_event(
    event: StdinPumpEvent,
    current: &mut Option<PendingWrite>,
    stdin_open: &mut bool,
    eof_pending: &mut bool,
    done: &Sender<StdinPumpResult>,
) {
    match event {
        StdinPumpEvent::Data(bytes) => {
            debug_assert!(current.is_none());
            *current = PendingWrite::new(bytes);
        }
        StdinPumpEvent::Eof => {
            *eof_pending = true;
            *stdin_open = false;
        }
        StdinPumpEvent::ReadError(error) => {
            let _ = done.send(StdinPumpResult::ReadError(error));
            *stdin_open = false;
        }
    }
}

/// Run at most one low-priority EOF step after a final reply recheck.
///
/// The caller's initial empty-channel observation is only a fast path. Reply
/// publication uses the same gate, so an already-admitted reply is either
/// loaded into `reply_current` here or was published after the nonblocking EOF
/// step completed. This cannot give a future child query priority over a VEOF
/// byte the kernel already accepted.
fn try_eof_after_reply_recheck<T>(
    reply_gate: &Mutex<()>,
    replies: &Receiver<Vec<u8>>,
    replies_open: &mut bool,
    reply_current: &mut Option<PendingWrite>,
    eof_step: impl FnOnce() -> T,
) -> Option<T> {
    let _gate = reply_gate.lock().unwrap_or_else(PoisonError::into_inner);
    if reply_current.is_none() && *replies_open {
        match replies.try_recv() {
            Ok(bytes) => *reply_current = PendingWrite::new(bytes),
            Err(crossbeam_channel::TryRecvError::Empty) => {}
            Err(crossbeam_channel::TryRecvError::Disconnected) => {
                *replies_open = false;
            }
        }
    }
    (reply_current.is_none() && replies.is_empty()).then(eof_step)
}

fn spawn_pty_writer_arbiter(
    mut pty_stdin: PtyStdin,
    replies: Receiver<Vec<u8>>,
    reply_gate: Arc<Mutex<()>>,
    stdin_events: Receiver<StdinPumpEvent>,
    done: Sender<StdinPumpResult>,
) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("kettle-pty-writer".into())
        .spawn(move || {
            let mut reply_current = None;
            let mut stdin_current = None;
            let mut replies_open = true;
            let mut stdin_open = true;
            let mut eof_pending = false;
            let never_reply = crossbeam_channel::never::<Vec<u8>>();
            let never_stdin = crossbeam_channel::never::<StdinPumpEvent>();

            loop {
                if priority_reply_may_start(&reply_current, &stdin_current) && replies_open {
                    match replies.try_recv() {
                        Ok(bytes) => reply_current = PendingWrite::new(bytes),
                        Err(crossbeam_channel::TryRecvError::Empty) => {}
                        Err(crossbeam_channel::TryRecvError::Disconnected) => {
                            replies_open = false;
                        }
                    }
                }
                if stdin_current.is_none() && stdin_open {
                    match stdin_events.try_recv() {
                        Ok(event) => process_stdin_event(
                            event,
                            &mut stdin_current,
                            &mut stdin_open,
                            &mut eof_pending,
                            &done,
                        ),
                        Err(crossbeam_channel::TryRecvError::Empty) => {}
                        Err(crossbeam_channel::TryRecvError::Disconnected) => stdin_open = false,
                    }
                }

                if eof_pending
                    && reply_current.is_none()
                    && replies.is_empty()
                    && stdin_current.is_none()
                {
                    // Close the check/write race with reply publication. The
                    // producer holds the same gate only around `try_send`, and
                    // this worker holds it only through one nonblocking VEOF
                    // step, so neither PTY capacity nor a slow child can extend
                    // the critical section.
                    let mut eof_retry_pending = false;
                    if let Some(progress) = try_eof_after_reply_recheck(
                        &reply_gate,
                        &replies,
                        &mut replies_open,
                        &mut reply_current,
                        || pty_stdin.try_signal_eof(),
                    ) {
                        match progress {
                            Ok(PtyEofProgress::Pending) => eof_retry_pending = true,
                            Ok(PtyEofProgress::Signaled) => {
                                let _ = done.send(StdinPumpResult::Eof(Ok(true)));
                            }
                            Ok(PtyEofProgress::Unsupported) => {
                                let _ = done.send(StdinPumpResult::Eof(Ok(false)));
                            }
                            Err(error) => {
                                let _ = done.send(StdinPumpResult::Eof(Err(error.to_string())));
                            }
                        }
                        eof_pending = eof_retry_pending;
                    }
                    if eof_retry_pending {
                        // Retrying immediately would monopolize the worker
                        // while a later terminal reply waits. Yield outside the
                        // publication gate, then re-check the priority channel.
                        std::thread::sleep(Duration::from_millis(1));
                        continue;
                    }
                }

                let write_result = if let Some(reply) = reply_current.as_ref() {
                    Some(pty_stdin.try_write(reply.remaining()))
                } else {
                    stdin_current
                        .as_ref()
                        .map(|stdin| pty_stdin.try_write(stdin.remaining()))
                };
                if let Some(result) = write_result {
                    match result {
                        Ok(0) => {
                            // Unix PTY capacity is temporarily exhausted.
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        Ok(written) if reply_current.is_some() => {
                            if reply_current
                                .as_mut()
                                .is_some_and(|reply| reply.advance(written))
                            {
                                reply_current = None;
                            }
                        }
                        Ok(written) => {
                            if stdin_current
                                .as_mut()
                                .is_some_and(|stdin| stdin.advance(written))
                            {
                                stdin_current = None;
                            }
                        }
                        Err(error) => {
                            let _ = done.send(StdinPumpResult::ForwardError(error.to_string()));
                            break;
                        }
                    }
                    continue;
                }

                if !replies_open && !stdin_open {
                    break;
                }
                let reply_receiver = if replies_open { &replies } else { &never_reply };
                let stdin_receiver = if stdin_open {
                    &stdin_events
                } else {
                    &never_stdin
                };
                crossbeam_channel::select_biased! {
                    recv(reply_receiver) -> message => match message {
                        Ok(bytes) => reply_current = PendingWrite::new(bytes),
                        Err(_) => replies_open = false,
                    },
                    recv(stdin_receiver) -> message => match message {
                        Ok(event) => process_stdin_event(
                            event,
                            &mut stdin_current,
                            &mut stdin_open,
                            &mut eof_pending,
                            &done,
                        ),
                        Err(_) => stdin_open = false,
                    },
                }
            }
        })
        .map(drop)
}

/// Read this process's stdin into bounded 8 KiB messages for the PTY writer
/// arbiter. On Windows, normalize LF/CRLF text to ConPTY's VT Enter (CR).
fn spawn_stdin_reader(events: Sender<StdinPumpEvent>) -> std::io::Result<()> {
    let task = Box::new(move || {
        use std::io::Read;
        let mut stdin = std::io::stdin().lock();
        let mut buf = [0u8; 8192];
        #[cfg(windows)]
        let mut previous_was_cr = false;
        loop {
            match stdin.read(&mut buf) {
                Ok(0) => {
                    let _ = events.send(StdinPumpEvent::Eof);
                    break;
                }
                Ok(n) => {
                    #[cfg(windows)]
                    let bytes = {
                        let mut translated = Vec::with_capacity(n);
                        for &byte in &buf[..n] {
                            if byte == b'\n' {
                                if !previous_was_cr {
                                    translated.push(b'\r');
                                }
                            } else {
                                translated.push(byte);
                            }
                            previous_was_cr = byte == b'\r';
                        }
                        translated
                    };
                    #[cfg(not(windows))]
                    let bytes = buf[..n].to_vec();
                    if events.send(StdinPumpEvent::Data(bytes)).is_err() {
                        break;
                    }
                }
                Err(error) => {
                    let _ = events.send(StdinPumpEvent::ReadError(error.to_string()));
                    break;
                }
            }
        }
    });
    spawn_stdin_pump_task_with(task, |task| {
        std::thread::Builder::new()
            .name("kettle-stdin-pump".into())
            .spawn(task)
            .map(drop)
    })
}

type StdinPumpTask = Box<dyn FnOnce() + Send + 'static>;

fn spawn_stdin_pump_task_with(
    task: StdinPumpTask,
    spawn: impl FnOnce(StdinPumpTask) -> std::io::Result<()>,
) -> std::io::Result<()> {
    spawn(task)
}

/// True when stdin is a pipe/file/socket we should forward to the PTY
/// (`echo y | kettle exec -- …`). On an interactive TTY we do NOT steal stdin
/// (the human is pointed at the GUI), and `/dev/null` stays closed rather than
/// being treated as useful input.
pub fn stdin_is_pipe() -> bool {
    #[cfg(unix)]
    {
        // SAFETY: stat contains only zero-valid integers; fstat writes into
        // exclusive local storage, and an invalid stdin fd returns an error.
        unsafe {
            let mut st: libc::stat = std::mem::zeroed();
            if libc::fstat(0, &mut st) != 0 {
                return false;
            }
            let kind = st.st_mode & libc::S_IFMT;
            kind == libc::S_IFIFO || kind == libc::S_IFREG || kind == libc::S_IFSOCK
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::Storage::FileSystem::GetFileType;
        use windows_sys::Win32::System::Console::{GetStdHandle, STD_INPUT_HANDLE};

        const FILE_TYPE_DISK: u32 = 0x0001;
        const FILE_TYPE_PIPE: u32 = 0x0003;
        // SAFETY: GetStdHandle accepts this standard-handle selector and returns
        // a borrowed handle; this function does not close it.
        let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return false;
        }
        matches!(
            // SAFETY: handle is the non-null, non-sentinel borrowed stdin handle;
            // GetFileType only queries it and reports invalid handles as errors.
            unsafe { GetFileType(handle) },
            FILE_TYPE_DISK | FILE_TYPE_PIPE
        )
    }
    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}

/// Best-effort console size as (cols, rows).
fn terminal_size_cols_rows() -> Option<(u16, u16)> {
    #[cfg(unix)]
    {
        // SAFETY: ioctl with a zeroed winsize on stdout; failure → None.
        unsafe {
            let mut ws: libc::winsize = std::mem::zeroed();
            if libc::ioctl(1, libc::TIOCGWINSZ, &mut ws) == 0 && ws.ws_col > 0 {
                return Some((ws.ws_col, ws.ws_row.max(1)));
            }
        }
        None
    }
    #[cfg(windows)]
    {
        windows_console_size()
    }
    #[cfg(not(any(unix, windows)))]
    {
        None
    }
}

#[cfg(windows)]
fn windows_console_size() -> Option<(u16, u16)> {
    use windows_sys::Win32::System::Console::{
        CONSOLE_SCREEN_BUFFER_INFO, GetConsoleScreenBufferInfo, GetStdHandle, STD_OUTPUT_HANDLE,
    };
    // SAFETY: GetStdHandle returns a borrowed handle; info contains only
    // zero-valid integer fields and is writable for GetConsoleScreenBufferInfo.
    // An invalid or non-console handle makes the query fail.
    unsafe {
        let h = GetStdHandle(STD_OUTPUT_HANDLE);
        if h.is_null() {
            return None;
        }
        let mut info: CONSOLE_SCREEN_BUFFER_INFO = std::mem::zeroed();
        if GetConsoleScreenBufferInfo(h, &mut info) != 0 {
            let cols = (info.srWindow.Right - info.srWindow.Left + 1).max(1) as u16;
            let rows = (info.srWindow.Bottom - info.srWindow.Top + 1).max(1) as u16;
            return Some((cols, rows));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn regression_semantic_reply_loss_survives_queue_recovery() {
        use kettle_core::{EventProxy, TermEvent, event::EventListener as _};
        let (tx, rx) = crossbeam_channel::bounded(1);
        let proxy = EventProxy::new(tx, std::sync::Arc::new(|| {}));
        proxy.send_event(TermEvent::PtyWrite("first".into()));
        proxy.send_event(TermEvent::PtyWrite("lost".into()));
        rx.recv().unwrap();
        proxy.send_event(TermEvent::PtyWrite("recovered".into()));
        assert!(
            proxy.has_lost_replies(),
            "semantic reply loss was forgotten after queue recovery"
        );
    }

    #[allow(dead_code)]
    mod differential {
        use kettle_vt::AnsiStripper as SharedStripper;
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../kettle-vt/src/control/differential.rs"
        ));
    }
    use differential::CheckedStripper as AnsiStripper;

    /// Overrides the Linux session-scan budget in milliseconds; 0 keeps the
    /// production value. See `linux_proc_scan_time`.
    #[cfg(target_os = "linux")]
    pub(super) static LINUX_PROC_SCAN_TIME_FOR_TESTS: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0);

    /// The latest output a recorder in this process took, kept only while a
    /// recorder stop case watches for its marker. Each case runs alone in its
    /// own test process.
    static RECORDED_TAIL: Mutex<Option<Vec<u8>>> = Mutex::new(None);

    pub(super) fn note_recorded_output(bytes: &[u8]) {
        let mut tail = RECORDED_TAIL.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(tail) = tail.as_mut() {
            tail.extend_from_slice(bytes);
            let excess = tail.len().saturating_sub(4096);
            tail.drain(..excess);
        }
    }

    fn recorded_output_contains(needle: &[u8]) -> bool {
        RECORDED_TAIL
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|tail| tail.windows(needle.len()).any(|window| window == needle))
    }

    #[test]
    fn a_blocked_writer_takes_the_pending_command_once_its_queue_has_room() {
        struct GateWriter {
            open: Arc<AtomicBool>,
        }

        impl Write for GateWriter {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                while !self.open.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Ok(bytes.len())
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let open = Arc::new(AtomicBool::new(false));
        let mut output = WorkerOutput::spawn(
            OutputMode::Raw,
            GateWriter {
                open: Arc::clone(&open),
            },
        )
        .unwrap();
        // One write in the OS-facing call, a full queue behind it, and one more
        // held by the lifecycle as pending.
        for _ in 0..=OUTPUT_WRITER_QUEUE_DEPTH + 1 {
            output.output(vec![b'x']).unwrap();
            if output.pending.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(output.pending.is_some(), "the writer queue never filled");
        let admitted = output.outstanding.load(Ordering::Acquire);

        let started = Instant::now();
        output.wait_ready(Duration::from_millis(30)).unwrap();
        assert!(
            started.elapsed() >= Duration::from_millis(25),
            "a full queue must wait out the turn"
        );
        assert!(
            output.pending.is_some(),
            "a timed-out handoff keeps the command"
        );
        assert_eq!(output.outstanding.load(Ordering::Acquire), admitted);

        open.store(true, Ordering::Release);
        output.wait_ready(Duration::from_secs(5)).unwrap();
        assert!(
            output.pending.is_none(),
            "the writer takes the command once it has room"
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while !output.drained().unwrap() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(output.drained().unwrap());
    }

    #[test]
    fn lifecycle_wait_wakes_on_output_instead_of_sleeping_the_turn() {
        let (output_tx, output) = crossbeam_channel::bounded::<Vec<u8>>(4);
        let (_events_tx, events) = crossbeam_channel::bounded::<TermEvent>(4);
        let sender = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            output_tx.send(b"x".to_vec()).unwrap();
            output_tx
        });
        let started = Instant::now();
        wait_for_lifecycle_input(&output, false, &events, Duration::from_secs(5));
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(
            output.try_recv().unwrap(),
            b"x",
            "the wait must not consume output"
        );
        drop(sender.join());
    }

    #[test]
    fn lifecycle_wait_keeps_its_cadence_when_idle() {
        let (_output_tx, output) = crossbeam_channel::bounded::<Vec<u8>>(4);
        let (_events_tx, events) = crossbeam_channel::bounded::<TermEvent>(4);
        let started = Instant::now();
        wait_for_lifecycle_input(&output, false, &events, Duration::from_millis(40));
        assert!(started.elapsed() >= Duration::from_millis(35));
    }

    #[test]
    fn lifecycle_wait_does_not_spin_on_disconnected_channels() {
        let (output_tx, output) = crossbeam_channel::bounded::<Vec<u8>>(4);
        let (events_tx, events) = crossbeam_channel::bounded::<TermEvent>(4);
        drop((output_tx, events_tx));
        for output_closed in [false, true] {
            let started = Instant::now();
            wait_for_lifecycle_input(&output, output_closed, &events, Duration::from_millis(40));
            assert!(
                started.elapsed() >= Duration::from_millis(35),
                "a disconnected channel returned after {:?}",
                started.elapsed()
            );
        }
    }

    fn opts_for(argv: Vec<String>, cwd: Option<PathBuf>) -> ExecOpts {
        ExecOpts {
            argv,
            cols: 80,
            rows: 24,
            cwd,
            timeout: None,
            mode: OutputMode::Raw,
            record: None,
            forward_stdin: false,
        }
    }

    /// A capturing caller must be told *why* a run never started.
    ///
    /// `run_exec_capture` returns an exit code and the sink, and the MCP
    /// `kettle_run` tool builds its whole reply from those two. A command that
    /// cannot be spawned exits 125, which is documented as an internal error.
    /// Without the reason in the capture, an agent that mistyped a binary name
    /// has nothing to act on.
    #[test]
    fn a_capturing_caller_is_told_why_the_command_never_started() {
        let missing = opts_for(vec!["kettle-no-such-binary-8f21c".into()], None);
        let (code, output) = run_exec_capture(missing);
        assert_eq!(code, EXIT_INTERNAL);
        assert!(
            output.contains("cannot start PTY"),
            "the capture must carry the reason, got {output:?}"
        );

        let bad_cwd = opts_for(
            vec!["echo".into()],
            Some("/kettle-no-such-directory-8f21c".into()),
        );
        let (code, output) = run_exec_capture(bad_cwd);
        assert_eq!(code, EXIT_INTERNAL);
        assert!(
            output.contains("invalid --cwd"),
            "a bad working directory must say so, got {output:?}"
        );
    }

    /// The terminal already shows stderr, so stdout must not repeat it.
    #[test]
    fn an_interactive_run_does_not_print_the_reason_twice() {
        let mut sink: Vec<u8> = Vec::new();
        let opts = opts_for(vec!["kettle-no-such-binary-8f21c".into()], None);
        let code = run_exec_with(opts, &|| None, &mut sink);
        assert_eq!(code, EXIT_INTERNAL);
        assert!(
            sink.is_empty(),
            "stdout should stay clean for a caller that can see stderr, got {:?}",
            String::from_utf8_lossy(&sink)
        );
    }
    use super::*;

    /// `--strip-ansi` must not corrupt ordinary text. MCP `kettle_run` strips
    /// by default, so this is the output an agent CLI reads.
    ///
    /// The C1 controls the stripper recognizes (`0x90` DCS, `0x98` SOS, `0x9b`
    /// CSI, `0x9d` OSC, `0x9e` PM, `0x9f` APC) all sit in UTF-8's
    /// `0x80..=0xbf` continuation range. Honoring them anywhere would eat the
    /// middle of characters and emit invalid UTF-8, turning `Ûh` into a lone
    /// `c3`.
    ///
    /// These cases are not exotic. Box-drawing and smart quotes are what a TUI
    /// (tmux, AstroNvim, any agent's status output) emits constantly.
    #[test]
    fn stripping_ansi_does_not_eat_the_middle_of_a_utf8_character() {
        for (label, text) in [
            ("U+00db, whose second byte is 0x9b CSI", "Ûh"),
            ("U+2018, whose third byte is 0x98 SOS", "\u{2018}x"),
            ("U+2590, whose third byte is 0x90 DCS", "\u{2590}y"),
            ("U+009d as OSC vs U+00dd", "Ýz"),
            ("astral plane, four bytes", "\u{1f980}!"),
            ("mixed run", "┌─┐ ‘quoted’ Ünicode └─┘"),
        ] {
            let mut stripper = AnsiStripper::default();
            let mut out = Vec::new();
            stripper.push(text.as_bytes(), &mut out);
            assert_eq!(
                String::from_utf8(out.clone()).as_deref(),
                Ok(text),
                "{label}: plain text must survive stripping byte for byte, got {out:02x?}"
            );
        }
    }

    /// A UTF-8 character INSIDE a control string must not terminate it.
    ///
    /// Tracking continuation bytes only in ground state would let `0x9c`
    /// inside an OSC read as ST. In `ESC ] 0 ; ✳ title BEL X` (`✳` is
    /// `e2 9c b3`), the string would end at the `9c` and leak `b3 title BEL X`
    /// into the output as visible garbage. Titles are exactly where non-ASCII
    /// shows up.
    #[test]
    fn a_utf8_character_inside_a_control_string_does_not_terminate_it() {
        for (label, payload) in [
            ("U+2733 contains 0x9c, which is ST", "\u{2733}"),
            ("U+2590 contains 0x90, which is DCS", "\u{2590}"),
            ("U+2018 contains 0x98, which is SOS", "\u{2018}"),
            ("U+00db contains 0x9b, which is CSI", "\u{00db}"),
        ] {
            let mut input = b"\x1b]0;".to_vec();
            input.extend_from_slice(payload.as_bytes());
            input.extend_from_slice(b" title\x07visible");

            let mut stripper = AnsiStripper::default();
            let mut out = Vec::new();
            stripper.push(&input, &mut out);
            assert_eq!(
                String::from_utf8_lossy(&out),
                "visible",
                "{label}: the whole OSC must be stripped, with nothing leaking"
            );
        }
    }

    /// A malformed lead byte must not shield the bytes after it.
    ///
    /// Counting N continuations unconditionally would swallow whatever
    /// follows, so a real control could be missed and a lead followed by a
    /// lead would desynchronize the parser. A byte that is not `0x80..=0xbf`
    /// ends the shield immediately and is interpreted on its own terms.
    #[test]
    fn a_malformed_lead_byte_does_not_swallow_what_follows() {
        // `e2` promises two continuations; `9b` is one, but `31` is not — so
        // the sequence is malformed and `31` onward must be read normally.
        let mut stripper = AnsiStripper::default();
        let mut out = Vec::new();
        stripper.push(&[0xe2, 0x9b, 0x31, 0x6d, b'X'], &mut out);
        assert!(
            out.ends_with(b"X"),
            "text after a malformed sequence must still be emitted, got {out:02x?}"
        );

        // A lead immediately followed by another lead: the first is abandoned,
        // the second starts a real character.
        let mut stripper = AnsiStripper::default();
        let mut out = Vec::new();
        let mut input = vec![0xe2];
        input.extend_from_slice("é!".as_bytes());
        stripper.push(&input, &mut out);
        assert!(
            String::from_utf8_lossy(&out).ends_with("é!"),
            "the second character must survive, got {out:02x?}"
        );

        // A real 8-bit CSI after a broken lead is still recognised and removed.
        let mut stripper = AnsiStripper::default();
        let mut out = Vec::new();
        stripper.push(&[0xe2, 0x41, 0x9b, b'3', b'1', b'm', b'Z'], &mut out);
        assert!(
            out.ends_with(b"Z") && !out.contains(&b'm'),
            "the CSI must still be stripped after a malformed lead, got {out:02x?}"
        );
    }

    /// A character split across two chunks must still survive — the PTY hands
    /// output over in arbitrary slices, so a lead byte and its continuations
    /// routinely arrive separately.
    #[test]
    fn a_utf8_character_split_across_chunks_survives_stripping() {
        let text = "Û▐‘";
        let bytes = text.as_bytes();
        for split in 1..bytes.len() {
            let mut stripper = AnsiStripper::default();
            let mut out = Vec::new();
            stripper.push(&bytes[..split], &mut out);
            stripper.push(&bytes[split..], &mut out);
            assert_eq!(
                String::from_utf8(out.clone()).as_deref(),
                Ok(text),
                "split at {split} must not corrupt the character straddling it"
            );
        }
    }

    /// The escape sequences it exists to remove must still go — including the
    /// 8-bit C1 forms in ground position, where UTF-8 cannot place them.
    #[test]
    fn stripping_ansi_still_removes_the_sequences_it_is_for() {
        for (label, input, want) in [
            ("CSI SGR", b"\x1b[31mred\x1b[0m".to_vec(), "red"),
            ("OSC title", b"\x1b]0;title\x07after".to_vec(), "after"),
            (
                "8-bit CSI in ground",
                vec![0x9b, b'3', b'1', b'm', b'x'],
                "x",
            ),
            ("8-bit OSC in ground", vec![0x9d, b't', 0x9c, b'y'], "y"),
        ] {
            let mut stripper = AnsiStripper::default();
            let mut out = Vec::new();
            stripper.push(&input, &mut out);
            assert_eq!(
                String::from_utf8_lossy(&out),
                want,
                "{label}: the sequence must still be stripped"
            );
        }
    }

    #[test]
    fn output_slice_bounds_a_continuously_refilled_channel() {
        let (sender, receiver) = crossbeam_channel::unbounded();
        for _ in 0..=OUTPUT_SLICE_MESSAGES {
            sender.send(vec![b'x']).unwrap();
        }
        let mut recorder = None;
        let mut sink = Vec::new();
        let mut output = DirectOutput::new(OutputMode::Raw, &mut sink);
        let eof = std::cell::Cell::new(false);
        let last = std::cell::Cell::new(Instant::now());

        assert!(drain_output_slice(&receiver, &mut recorder, &mut output, &eof, &last).unwrap());
        assert_eq!(receiver.len(), 1);
        assert!(!drain_output_slice(&receiver, &mut recorder, &mut output, &eof, &last).unwrap());
        drop(output);
        assert_eq!(sink.len(), OUTPUT_SLICE_MESSAGES + 1);
    }

    /// An empty channel and a finished PTY are different facts.
    ///
    /// The reader thread owns the only sender, so "disconnected" proves it has
    /// ended; the separately published reader status distinguishes orderly EOF
    /// from an unexpected failure. "Empty" proves neither and is equally
    /// consistent with the reader simply not having run yet, which is routine
    /// on a loaded machine. Conflating them loses the child's output. For a
    /// command that writes a little and exits at once, the exit can be seen
    /// and the settle window elapse while the bytes are still in flight.
    ///
    /// A single gate feeds both stdout and the recorder, so on macOS this
    /// would show up intermittently as `exec_streams_stdout_and_exits_zero`
    /// seeing empty stdout and `exec_record_writes_replayable_asciicast`
    /// writing a header-only trace.
    #[test]
    fn a_quiet_channel_is_not_a_finished_pty() {
        let mut recorder = None;
        let mut sink = Vec::new();
        let mut output = DirectOutput::new(OutputMode::Raw, &mut sink);

        // Sender alive, nothing queued yet: this is the reader that has not
        // been scheduled. It must NOT read as end-of-output.
        let (sender, receiver) = crossbeam_channel::unbounded::<Vec<u8>>();
        let eof = std::cell::Cell::new(false);
        let last = std::cell::Cell::new(Instant::now());
        assert!(!drain_output_slice(&receiver, &mut recorder, &mut output, &eof, &last).unwrap());
        assert!(
            !eof.get(),
            "an empty channel with a live reader must not latch EOF -- that is \
             precisely the moment the output is still in flight"
        );

        // The bytes arrive late, exactly as they did in the race.
        sender.send(b"recmark-9z".to_vec()).unwrap();
        assert!(!drain_output_slice(&receiver, &mut recorder, &mut output, &eof, &last).unwrap());
        assert!(
            !eof.get(),
            "delivering output is not EOF either; the reader may have more"
        );

        // Now the reader exits and drops its sender. THAT is end-of-output.
        drop(sender);
        assert!(!drain_output_slice(&receiver, &mut recorder, &mut output, &eof, &last).unwrap());
        assert!(
            eof.get(),
            "a disconnected channel proves the reader ended; its status still \
             decides whether that end was EOF or failure"
        );

        drop(output);
        assert_eq!(
            sink, b"recmark-9z",
            "and the late bytes still reached stdout rather than being dropped \
             on the way to the conclusion"
        );
    }

    /// On Unix, 810ms of quiet (the ConPTY fallback window) must not count as
    /// completion. A loaded reader that has not run yet would look complete,
    /// even though its sole sender is still alive and the child's bytes are
    /// in flight. That would produce exit 0 with empty stdout and header-only
    /// casts.
    #[test]
    fn unix_elapsed_time_never_turns_missing_eof_into_success() {
        let old_cross_platform_fallback = SETTLE + CONPTY_DRAIN_GRACE;
        assert_eq!(
            pty_drain_decision(
                false,
                PtyTransportEnd::Pending,
                old_cross_platform_fallback,
                old_cross_platform_fallback,
                true,
                0,
            ),
            PtyDrainDecision::Wait,
            "the former 810ms fallback must not claim Unix output is complete"
        );
        assert_eq!(
            pty_drain_decision(
                false,
                PtyTransportEnd::Pending,
                PTY_EOF_TIMEOUT,
                PTY_EOF_TIMEOUT,
                true,
                0,
            ),
            PtyDrainDecision::Failed(PtyDrainFailure::EofTimeout),
            "a genuinely stuck Unix reader must fail closed, not hang forever"
        );
        assert_eq!(
            pty_drain_decision(
                false,
                PtyTransportEnd::Eof,
                Duration::ZERO,
                Duration::ZERO,
                true,
                0,
            ),
            PtyDrainDecision::Finished,
            "an orderly EOF remains immediate completion proof"
        );
        assert_eq!(
            pty_drain_decision(
                false,
                PtyTransportEnd::Eof,
                Duration::ZERO,
                Duration::ZERO,
                true,
                1,
            ),
            PtyDrainDecision::Failed(PtyDrainFailure::Read),
            "a disconnected reader cannot retire parser work it stranded"
        );
    }

    #[test]
    fn unix_eof_timeout_does_not_override_downstream_backpressure() {
        assert_eq!(
            pty_drain_decision(
                false,
                PtyTransportEnd::Pending,
                PTY_EOF_TIMEOUT,
                PTY_EOF_TIMEOUT,
                false,
                0,
            ),
            PtyDrainDecision::Wait,
            "a queued raw chunk or busy stdout worker is delivery work, not a stuck PTY reader"
        );
    }

    #[test]
    fn an_accepted_stdout_command_is_not_idle_until_its_write_returns() {
        struct GateWriter {
            entered: Sender<()>,
            release: Receiver<()>,
        }

        impl Write for GateWriter {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                let _ = self.entered.try_send(());
                self.release
                    .recv_timeout(Duration::from_secs(1))
                    .expect("test releases the blocked stdout write");
                Ok(bytes.len())
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let (entered_tx, entered_rx) = crossbeam_channel::bounded(1);
        let (release_tx, release_rx) = crossbeam_channel::bounded(1);
        let mut output = WorkerOutput::spawn(
            OutputMode::Raw,
            GateWriter {
                entered: entered_tx,
                release: release_rx,
            },
        )
        .unwrap();
        output.output(vec![b'x']).unwrap();
        entered_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("stdout worker entered the OS-facing write");

        assert!(
            !output.drained().unwrap(),
            "an empty command queue does not make its in-flight write idle"
        );
        release_tx.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        while !output.drained().unwrap() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(output.drained().unwrap());
    }

    #[test]
    fn stranded_reader_state_waits_for_an_admitted_stdout_write() {
        struct GateWriter {
            entered: Sender<()>,
            release: Receiver<()>,
        }

        impl Write for GateWriter {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                let _ = self.entered.try_send(());
                self.release
                    .recv_timeout(Duration::from_secs(1))
                    .expect("test releases the blocked stdout write");
                Ok(bytes.len())
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let (entered_tx, entered_rx) = crossbeam_channel::bounded(1);
        let (release_tx, release_rx) = crossbeam_channel::bounded(1);
        let mut output = WorkerOutput::spawn(
            OutputMode::Raw,
            GateWriter {
                entered: entered_tx,
                release: release_rx,
            },
        )
        .unwrap();
        output.output(vec![b'x']).unwrap();
        entered_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("stdout worker entered the OS-facing write");

        for transport_end in [PtyTransportEnd::Eof, PtyTransportEnd::Failed] {
            assert_eq!(
                pty_drain_decision(
                    cfg!(windows),
                    transport_end,
                    Duration::from_secs(60),
                    Duration::from_secs(60),
                    output.drained().unwrap(),
                    1,
                ),
                PtyDrainDecision::Wait,
                "{transport_end:?} with a stranded source count must not abandon an admitted write"
            );
        }

        release_tx.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        while !output.drained().unwrap() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(output.drained().unwrap());
        for transport_end in [PtyTransportEnd::Eof, PtyTransportEnd::Failed] {
            assert_eq!(
                pty_drain_decision(
                    cfg!(windows),
                    transport_end,
                    Duration::from_secs(60),
                    Duration::from_secs(60),
                    true,
                    1,
                ),
                PtyDrainDecision::Failed(PtyDrainFailure::Read),
                "{transport_end:?} must remain a read failure once admitted output drains"
            );
        }
    }

    #[test]
    fn a_failed_stdout_write_is_published_before_its_drain_acknowledgement() {
        let outstanding = AtomicUsize::new(1);
        let mut published = false;
        assert!(retire_output_command(
            &outstanding,
            Err(std::io::Error::other("synthetic stdout failure")),
            false,
            |outcome| {
                assert_eq!(
                    outstanding.load(Ordering::Acquire),
                    1,
                    "the worker must publish its error before it can look drained"
                );
                assert_eq!(
                    outcome,
                    Err(OutputDeliveryError::unexpected("synthetic stdout failure"))
                );
                published = true;
            },
        ));
        assert!(published);
        assert_eq!(outstanding.load(Ordering::Acquire), 0);

        struct FailingWriter;

        impl Write for FailingWriter {
            fn write(&mut self, _bytes: &[u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("synthetic stdout failure"))
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let mut output = WorkerOutput::spawn(OutputMode::Raw, FailingWriter).unwrap();
        output.output(vec![b'x']).unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            match output.drained() {
                Err(error) => {
                    assert_eq!(
                        error,
                        OutputDeliveryError::unexpected("synthetic stdout failure")
                    );
                    break;
                }
                Ok(false) if Instant::now() < deadline => std::thread::yield_now(),
                Ok(false) => panic!("stdout failure was not published within the test deadline"),
                Ok(true) => panic!("a failed stdout write was reported as successfully drained"),
            }
        }
    }

    /// A consumer that accepts every event, slowly enough that a stop which
    /// does not wait for the final write returns before it lands. The delay
    /// sits in `flush`, which the writer calls once per event, so it does not
    /// depend on how many `write` calls an event takes.
    #[derive(Clone)]
    struct SlowReader {
        written: Arc<Mutex<Vec<u8>>>,
        delay: Duration,
    }

    impl SlowReader {
        fn new(delay: Duration) -> Self {
            Self {
                written: Arc::default(),
                delay,
            }
        }

        fn text(&self) -> String {
            String::from_utf8_lossy(&self.written.lock().unwrap()).into_owned()
        }
    }

    impl Write for SlowReader {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.written.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            std::thread::sleep(self.delay);
            Ok(())
        }
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn a_stop_during_recording_finalization_publishes_only_the_stop_code() {
        let temp = kettle_test_support::private_tempdir("kettle-exec-finalization-");
        #[cfg(unix)]
        let argv = vec!["sh".into(), "-c".into(), "exit 0".into()];
        #[cfg(windows)]
        let argv = vec![
            "cmd.exe".into(),
            "/D".into(),
            "/S".into(),
            "/C".into(),
            "exit 0".into(),
        ];
        let mut opts = opts_for(argv, None);
        opts.mode = OutputMode::Json;
        opts.record = Some(temp.path().join("trace.cast"));
        let cancelled = AtomicBool::new(false);
        let reader = SlowReader::new(Duration::ZERO);
        let mut output = WorkerOutput::spawn(OutputMode::Json, reader.clone()).unwrap();
        let mut polled_recording = false;

        let code = run_exec_engine_with_recording_poll(
            opts,
            &|| None,
            &mut output,
            Some(&cancelled),
            false,
            |recorder, _deadline| {
                assert!(recorder.is_some());
                polled_recording = true;
                cancelled.store(true, Ordering::Release);
                false
            },
            spawn_pty_writer_arbiter,
        );

        assert!(polled_recording);
        assert_eq!(code, EXIT_CANCELLED);
        let exit_codes = reader
            .text()
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .filter(|event| event["event"] == "exit")
            .map(|event| event["code"].as_i64().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(exit_codes, [i64::from(EXIT_CANCELLED)]);
    }

    #[test]
    fn a_stopped_run_writes_its_exit_event_before_returning() {
        // `main` calls `process::exit` as soon as the lifecycle returns, so an
        // exit event still queued at that point can be lost. The stop must
        // therefore wait for the writer. The grace here is generous because
        // the test pins that ordering, not how fast a loaded machine
        // schedules the writer; production uses `FINAL_WRITE_GRACE`.
        let reader = SlowReader::new(Duration::from_millis(10));
        let mut output = WorkerOutput::spawn(OutputMode::Json, reader.clone()).unwrap();
        output.start(80, 24).unwrap();
        output.output(b"partial".to_vec()).unwrap();
        let (result, delivered) = output.queue_final_write(
            EXIT_TIMEOUT,
            Duration::from_millis(5),
            Duration::from_secs(30),
        );
        assert_eq!(result, Ok(()));
        assert!(delivered, "the writer confirmed every event");

        let text = reader.text();
        let events: Vec<serde_json::Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).expect("each event is one JSON line"))
            .collect();
        let kinds: Vec<&str> = events
            .iter()
            .map(|event| event["event"].as_str().unwrap())
            .collect();
        assert_eq!(
            kinds,
            ["start", "output", "exit"],
            "a reading consumer lost part of a stopped run: {text}"
        );
        assert_eq!(events[1]["data"], "partial");
        assert_eq!(events[2]["code"], EXIT_TIMEOUT);
    }

    #[test]
    fn a_stop_counts_output_as_delivered_once_the_writer_confirms_it() {
        let grace = Duration::from_secs(5);

        // Nothing printed: the final write is the only command, and it lands.
        let mut quiet =
            WorkerOutput::spawn(OutputMode::Raw, SlowReader::new(Duration::ZERO)).unwrap();
        let (result, delivered) = quiet.queue_final_write(EXIT_TIMEOUT, Duration::ZERO, grace);
        assert_eq!(result, Ok(()));
        assert!(
            delivered,
            "a quiet run's stop must not report dropped output"
        );

        // Ordinary completion already queued Finish when the deadline hit.
        let mut completing =
            WorkerOutput::spawn(OutputMode::Raw, SlowReader::new(Duration::from_millis(20)))
                .unwrap();
        completing.output(b"tail".to_vec()).unwrap();
        completing
            .finish(0, Duration::ZERO, OutputFinish::Complete)
            .unwrap();
        let (result, delivered) = completing.queue_final_write(EXIT_TIMEOUT, Duration::ZERO, grace);
        assert_eq!(result, Ok(()));
        assert!(
            delivered,
            "a completion in flight is delivered once it lands"
        );
    }

    #[test]
    fn an_inflight_json_exit_retains_its_code_after_a_late_stop() {
        struct GateExit {
            entered: Sender<()>,
            release: Option<Receiver<()>>,
            flushed: Sender<()>,
            bytes: Arc<Mutex<Vec<u8>>>,
        }
        impl Write for GateExit {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                if let Some(release) = self.release.take() {
                    self.entered.send(()).unwrap();
                    release.recv_timeout(Duration::from_secs(5)).unwrap();
                }
                self.bytes.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                self.flushed.send(()).unwrap();
                Ok(())
            }
        }
        let (entered_tx, entered_rx) = crossbeam_channel::bounded(1);
        let (release_tx, release_rx) = crossbeam_channel::bounded(1);
        let (flushed_tx, flushed_rx) = crossbeam_channel::bounded(1);
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let mut output = WorkerOutput::spawn(
            OutputMode::Json,
            GateExit {
                entered: entered_tx,
                release: Some(release_rx),
                flushed: flushed_tx,
                bytes: Arc::clone(&bytes),
            },
        )
        .unwrap();
        output
            .finish(7, Duration::ZERO, OutputFinish::Complete)
            .unwrap();
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        // A queued Finish cannot be rewritten while the inherited sink is blocked.
        let stopped = output.queue_final_write(EXIT_TIMEOUT, Duration::ZERO, Duration::ZERO);
        release_tx.send(()).unwrap();
        flushed_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(stopped, (Ok(()), false));
        let event: serde_json::Value = serde_json::from_slice(&bytes.lock().unwrap()).unwrap();
        assert_eq!(event["event"], "exit");
        assert_eq!(event["code"], 7);
        assert_ne!(event["code"], EXIT_TIMEOUT);
    }

    #[test]
    fn a_stalled_consumer_is_reported_once_the_final_write_grace_ends() {
        struct GateWriter {
            entered: Sender<()>,
            release: Receiver<()>,
        }

        impl Write for GateWriter {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                let _ = self.entered.try_send(());
                let _ = self.release.recv_timeout(Duration::from_secs(5));
                Ok(bytes.len())
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let (entered_tx, entered_rx) = crossbeam_channel::bounded(1);
        let (release_tx, release_rx) = crossbeam_channel::bounded(1);
        let mut output = WorkerOutput::spawn(
            OutputMode::Raw,
            GateWriter {
                entered: entered_tx,
                release: release_rx,
            },
        )
        .unwrap();
        output.output(vec![b'x']).unwrap();
        entered_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("stdout worker entered the OS-facing write");

        let grace = Duration::from_millis(50);
        let started = Instant::now();
        let (result, delivered) = output.queue_final_write(EXIT_TIMEOUT, Duration::ZERO, grace);
        let waited = started.elapsed();
        release_tx.send(()).unwrap();

        assert_eq!(result, Ok(()));
        assert!(
            !delivered,
            "a write still blocked in the OS was not delivered"
        );
        assert!(
            waited >= grace,
            "gave up after {waited:?}, before the grace"
        );
        assert!(
            waited < Duration::from_secs(2),
            "a stalled consumer held the stop for {waited:?}"
        );
    }

    #[test]
    fn a_command_still_pending_on_the_lifecycle_is_reported_without_waiting() {
        struct BlockedWriter(Receiver<()>);

        impl Write for BlockedWriter {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                let _ = self.0.recv_timeout(Duration::from_secs(5));
                Ok(bytes.len())
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let (release_tx, release_rx) = crossbeam_channel::bounded::<()>(0);
        let mut output = WorkerOutput::spawn(OutputMode::Raw, BlockedWriter(release_rx)).unwrap();
        // Fill the writer until one command is held on the lifecycle thread:
        // the worker holds at most one in the OS write and the queue the rest.
        let mut sent = 0;
        while output.pending.is_none() {
            assert!(
                sent <= OUTPUT_WRITER_QUEUE_DEPTH + 1,
                "fixture never filled the queue"
            );
            output.output(vec![b'x']).unwrap();
            sent += 1;
        }

        let started = Instant::now();
        let (result, delivered) =
            output.queue_final_write(EXIT_TIMEOUT, Duration::ZERO, Duration::from_secs(5));
        let waited = started.elapsed();
        drop(release_tx);

        assert_eq!(result, Ok(()));
        assert!(!delivered);
        assert!(
            waited < Duration::from_secs(1),
            "waited {waited:?} for a command that never reached the writer"
        );
    }

    #[cfg(unix)]
    #[test]
    fn process_tree_teardown_is_idempotent_after_direct_child_reap() {
        let (tx, _events) = crossbeam_channel::unbounded();
        let term = Terminal::new(
            &["sh".into(), "-c".into(), "exec sleep 300".into()],
            None,
            100,
            80,
            24,
            8,
            16,
            false,
            CursorShape::Block,
            None,
            tx,
            Arc::new(|| {}),
        )
        .expect("regression requires a real PTY");
        let tree = ExecProcessTree::attach(&term);
        assert!(tree.terminate(&term), "first teardown must be verified");
        assert!(wait_for_exit_code(&term).is_some());
        assert!(
            tree.terminate(&term),
            "completed teardown must return its cached result"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_process_tree_teardown_reaps_setpgid_descendant_after_root_exit() {
        use std::os::unix::process::CommandExt as _;

        // SAFETY: probe the system library before spawning an orphan.
        if unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"proc_signal_with_audittoken".as_ptr()) }
            .is_null()
        {
            eprintln!("SKIP: macOS lacks token-based signaling");
            return;
        }
        const PID_ENV: &str = "KETTLE_MACOS_SETPGID_PID";
        if let Some(pid_path) = std::env::var_os(PID_ENV) {
            let child = std::process::Command::new("sleep")
                .arg("30")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .process_group(0)
                .spawn()
                .unwrap();
            std::fs::write(pid_path, child.id().to_string()).unwrap();
            std::process::exit(0);
        }

        struct Cleanup {
            pid: libc::pid_t,
            session: libc::pid_t,
        }
        impl Drop for Cleanup {
            fn drop(&mut self) {
                macos_kill_session_member(self.pid, self.session);
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let pid_path = dir.path().join("pid");
        let exe = std::env::current_exe().unwrap();
        let (tx, _events) = crossbeam_channel::unbounded();
        let term = Terminal::new(
            &[
                "/usr/bin/env".into(),
                format!("{PID_ENV}={}", pid_path.display()),
                exe.to_string_lossy().into_owned(),
                "--exact".into(),
                "exec::tests::macos_process_tree_teardown_reaps_setpgid_descendant_after_root_exit"
                    .into(),
            ],
            None,
            100,
            80,
            24,
            8,
            16,
            false,
            CursorShape::Block,
            None,
            tx,
            Arc::new(|| {}),
        )
        .expect("regression requires a real PTY");
        let tree = ExecProcessTree::attach(&term);
        let root = libc::pid_t::try_from(tree.root.expect("PTY child pid")).unwrap();

        let deadline = Instant::now() + Duration::from_secs(10);
        let grandchild: libc::pid_t = loop {
            if let Ok(text) = std::fs::read_to_string(&pid_path)
                && let Ok(pid) = text.trim().parse::<libc::pid_t>()
                && pid > 1
                && term.child_exit_code_unreaped().ok().flatten() == Some(0)
            {
                break pid;
            }
            assert!(
                Instant::now() < deadline,
                "fixture root did not record grandchild and exit in time"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        let _cleanup = Cleanup {
            pid: grandchild,
            session: root,
        };
        // SAFETY: positive PIDs from the active fixture.
        unsafe {
            assert_eq!(libc::kill(grandchild, 0), 0, "grandchild should be alive");
            assert_eq!(libc::getsid(grandchild), root);
            assert_ne!(libc::getpgid(grandchild), root);
        }

        assert!(
            tree.terminate(&term),
            "teardown must verify same-session setpgid descendant after root exit"
        );
        // SAFETY: signal zero only probes the fixture's positive PID.
        assert_eq!(unsafe { libc::kill(grandchild, 0) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
    }

    #[cfg(unix)]
    #[test]
    fn normal_completion_reserves_pid_until_output_acknowledgement() {
        kettle_test_support::run_alone_in_child(
            "exec::tests::normal_completion_reserves_pid_until_output_acknowledgement",
            || {
                #[cfg(target_os = "linux")]
                adopt_orphaned_descendants();
                for stop in ["ack", "cancel", "timeout", "failure"] {
                    struct CompletionOutput<'a> {
                        pid_file: &'a Path,
                        stop: &'a str,
                        cancelled: &'a AtomicBool,
                        completed: bool,
                    }
                    impl ExecOutput for CompletionOutput<'_> {
                        fn ready(&mut self) -> OutputResult<bool> {
                            Ok(true)
                        }
                        fn start(&mut self, _: u16, _: u16) -> OutputResult<()> {
                            Ok(())
                        }
                        fn output(&mut self, _: Vec<u8>) -> OutputResult<()> {
                            Ok(())
                        }
                        fn title(&mut self, _: String) -> OutputResult<()> {
                            Ok(())
                        }
                        fn finish(
                            &mut self,
                            _: i32,
                            _: Duration,
                            mode: OutputFinish,
                        ) -> OutputResult<()> {
                            if matches!(mode, OutputFinish::Complete) {
                                self.completed = true;
                                let pid: u32 = std::fs::read_to_string(self.pid_file)
                                    .unwrap()
                                    .trim()
                                    .parse()
                                    .unwrap();
                                // SAFETY: this is our own exited PTY child. WNOWAIT
                                // verifies its PID reservation without releasing it.
                                let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
                                // SAFETY: info is writable, pid is our own child,
                                // and WNOWAIT leaves its status reserved.
                                let observed = unsafe {
                                    libc::waitid(
                                        libc::P_PID,
                                        pid as _,
                                        &raw mut info,
                                        libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                                    )
                                };
                                assert_eq!(
                                    observed,
                                    0,
                                    "normal completion reaped before output acknowledgement: {}",
                                    std::io::Error::last_os_error()
                                );
                                // SAFETY: successful waitid initialized the child-status layout.
                                assert_eq!(unsafe { info.si_pid() }, pid as i32);
                                if self.stop == "cancel" {
                                    self.cancelled.store(true, Ordering::Release);
                                }
                            }
                            Ok(())
                        }
                        fn completion_ready(&mut self) -> OutputResult<bool> {
                            if self.stop == "failure" {
                                Err(OutputDeliveryError::unexpected("late output failure"))
                            } else {
                                Ok(self.stop == "ack")
                            }
                        }
                    }
                    let directory = tempfile::tempdir().unwrap();
                    let pid = directory.path().join("pid");
                    let cancelled = AtomicBool::new(false);
                    let mut opts = opts_for(
                        vec![
                            "sh".into(),
                            "-c".into(),
                            "echo $$ > \"$1\"; exit 7".into(),
                            "fixture".into(),
                            pid.to_string_lossy().into_owned(),
                        ],
                        None,
                    );
                    opts.timeout = Some(Duration::from_secs(2));
                    let mut output = CompletionOutput {
                        pid_file: &pid,
                        stop,
                        cancelled: &cancelled,
                        completed: false,
                    };
                    let code = run_exec_engine(opts, &|| None, &mut output, Some(&cancelled), true);
                    assert!(
                        output.completed,
                        "fixture must reach ordinary output completion"
                    );
                    let expected = match stop {
                        "ack" => 7,
                        "cancel" => EXIT_CANCELLED,
                        "timeout" => EXIT_TIMEOUT,
                        _ => EXIT_OUTPUT_DELIVERY,
                    };
                    assert_eq!(code, expected, "{stop} after child exit");
                }
            },
        );
    }

    #[cfg(unix)]
    #[test]
    fn completion_drains_queued_json_titles() {
        struct GatedOutput<'a> {
            direct: DirectOutput<'a>,
            open_at: Instant,
        }

        impl ExecOutput for GatedOutput<'_> {
            fn ready(&mut self) -> OutputResult<bool> {
                Ok(Instant::now() >= self.open_at)
            }

            fn start(&mut self, cols: u16, rows: u16) -> OutputResult<()> {
                self.open_at = Instant::now() + Duration::from_millis(300);
                self.direct.start(cols, rows)
            }

            fn output(&mut self, bytes: Vec<u8>) -> OutputResult<()> {
                self.direct.output(bytes)
            }

            fn title(&mut self, title: String) -> OutputResult<()> {
                self.direct.title(title)
            }

            fn finish(
                &mut self,
                code: i32,
                duration: Duration,
                mode: OutputFinish,
            ) -> OutputResult<()> {
                self.direct.finish(code, duration, mode)
            }
        }

        let count = EVENT_SLICE_MESSAGES * 2 + 1;
        let mut opts = opts_for(
            vec![
                "sh".into(),
                "-c".into(),
                "printf '%s' \"$1\"".into(),
                "kettle-exec-test".into(),
                (0..count).map(|i| format!("\x1b]0;t{i}\x07")).collect(),
            ],
            None,
        );
        opts.mode = OutputMode::Json;
        opts.timeout = Some(Duration::from_secs(5));
        let mut sink = Vec::new();
        let mut output = GatedOutput {
            direct: DirectOutput::new(OutputMode::Json, &mut sink),
            open_at: Instant::now(),
        };

        assert_eq!(run_exec_engine(opts, &|| None, &mut output, None, false), 0);
        let events = String::from_utf8(sink)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .collect::<Vec<_>>();
        let titles = events
            .iter()
            .filter(|event| event["event"] == "title")
            .collect::<Vec<_>>();
        // A run of titles is latched, the newest kept, so it arrives as one
        // or a few events; the last one is never lost to completion.
        assert!(
            (1..=count).contains(&titles.len()),
            "{} titles",
            titles.len()
        );
        assert_eq!(titles.last().unwrap()["data"], format!("t{}", count - 1));
        assert_eq!(events.last().unwrap()["event"], "exit");
    }

    #[test]
    fn final_completion_requires_a_stable_eof_snapshot() {
        let quiet_snapshot = Some(7);
        assert!(pty_completion_snapshot_is_current(
            quiet_snapshot,
            PtyReadProgress {
                status: PtyReadStatus::Eof,
                generation: 7,
                pending_chunks: 0,
            }
        ));
        assert!(!pty_completion_snapshot_is_current(
            quiet_snapshot,
            PtyReadProgress {
                status: PtyReadStatus::Reading,
                generation: 7,
                pending_chunks: 0,
            }
        ));
        assert!(!pty_completion_snapshot_is_current(
            quiet_snapshot,
            PtyReadProgress {
                status: PtyReadStatus::Reading,
                generation: 8,
                pending_chunks: 1,
            }
        ));
        assert!(!pty_completion_snapshot_is_current(
            quiet_snapshot,
            PtyReadProgress {
                status: PtyReadStatus::Reading,
                generation: 7,
                pending_chunks: 1,
            }
        ));
    }

    #[test]
    fn conpty_quiet_only_starts_an_authoritative_transport_close() {
        let boundary = SETTLE + CONPTY_DRAIN_GRACE;
        let base = Instant::now();
        assert_eq!(
            latest_pty_activity(
                base,
                base + Duration::from_millis(1),
                base + Duration::from_millis(2),
            ),
            base + Duration::from_millis(2),
            "a pump read restarts quiet time before lifecycle delivery"
        );
        assert_eq!(
            pty_drain_decision(true, PtyTransportEnd::Pending, boundary, boundary, true, 0,),
            PtyDrainDecision::CloseTransport,
            "quiet permits closing ConPTY, not completing while it can still emit"
        );
        assert_eq!(
            pty_drain_decision(
                true,
                PtyTransportEnd::Pending,
                boundary + Duration::from_millis(1),
                Duration::ZERO,
                true,
                0,
            ),
            PtyDrainDecision::Wait,
            "a late repaint restarts the quiet window instead of inheriting the child-exit timer"
        );
        assert_eq!(
            pty_drain_decision(
                true,
                PtyTransportEnd::Pending,
                boundary * 2,
                boundary,
                false,
                0,
            ),
            PtyDrainDecision::Wait,
            "queued output or a busy writer is not quiet completion"
        );
        assert_eq!(
            pty_drain_decision(
                true,
                PtyTransportEnd::Pending,
                boundary * 2,
                boundary,
                true,
                1,
            ),
            PtyDrainDecision::Wait,
            "a source-read chunk hidden in the parser pipeline is not quiet completion"
        );
    }

    #[test]
    fn an_unexpected_reader_end_is_never_success() {
        assert_eq!(
            observed_pty_transport_end(false, PtyReadStatus::Failed),
            PtyTransportEnd::Pending,
            "failure is sticky, but chunks before its marker still have to drain"
        );
        assert_eq!(
            observed_pty_transport_end(true, PtyReadStatus::Failed),
            PtyTransportEnd::Failed
        );
        assert_eq!(
            pty_drain_decision(
                cfg!(windows),
                PtyTransportEnd::Failed,
                Duration::from_secs(60),
                Duration::from_secs(60),
                false,
                0,
            ),
            PtyDrainDecision::Wait,
            "an occupied stdout writer must finish already admitted bytes before failure"
        );
        assert_eq!(
            pty_drain_decision(
                cfg!(windows),
                PtyTransportEnd::Failed,
                Duration::from_secs(60),
                Duration::from_secs(60),
                true,
                2,
            ),
            PtyDrainDecision::Failed(PtyDrainFailure::Read),
            "a disconnected parser cannot retire its remaining pending count"
        );
        assert_eq!(
            pty_drain_decision(
                cfg!(windows),
                PtyTransportEnd::Failed,
                Duration::from_secs(60),
                Duration::from_secs(60),
                true,
                0,
            ),
            PtyDrainDecision::Failed(PtyDrainFailure::Read)
        );
    }

    #[test]
    fn a_core_eof_timeout_remains_an_eof_timeout_after_output_drains() {
        assert_eq!(
            observed_pty_transport_end(false, PtyReadStatus::EofTimeout),
            PtyTransportEnd::Pending,
            "chunks ordered ahead of the timeout marker must still drain"
        );
        assert_eq!(
            observed_pty_transport_end(true, PtyReadStatus::EofTimeout),
            PtyTransportEnd::EofTimeout
        );
        assert_eq!(
            pty_drain_decision(
                false,
                PtyTransportEnd::EofTimeout,
                Duration::from_secs(5),
                Duration::from_secs(5),
                true,
                0,
            ),
            PtyDrainDecision::Failed(PtyDrainFailure::EofTimeout)
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn native_unix_selection_rejects_the_old_conpty_fallback() {
        let old_boundary = SETTLE + CONPTY_DRAIN_GRACE;
        assert_eq!(
            native_pty_drain_decision(
                PtyTransportEnd::Pending,
                old_boundary,
                old_boundary,
                true,
                0,
            ),
            PtyDrainDecision::Wait,
            "the production platform seam must select Unix EOF semantics"
        );
    }

    #[cfg(windows)]
    #[test]
    fn native_windows_selection_retains_the_conpty_fallback() {
        let boundary = SETTLE + CONPTY_DRAIN_GRACE;
        assert_eq!(
            native_pty_drain_decision(PtyTransportEnd::Pending, boundary, boundary, true, 0,),
            PtyDrainDecision::CloseTransport,
            "the production platform seam must close ConPTY before completion"
        );
    }

    #[test]
    fn a_deadline_cannot_return_a_known_child_success_with_live_output() {
        assert_eq!(
            lifecycle_stop_code(LifecycleStop::Deadline, Some(0)),
            EXIT_TIMEOUT,
            "a successful child status does not complete the lossless PTY delivery contract"
        );
    }

    #[test]
    fn output_slice_applies_an_independent_byte_budget() {
        let (sender, receiver) = crossbeam_channel::unbounded();
        let chunk_len = OUTPUT_SLICE_BYTES / 2 + 1;
        for _ in 0..3 {
            sender.send(vec![b'x'; chunk_len]).unwrap();
        }
        let mut recorder = None;
        let mut sink = Vec::new();
        let mut output = DirectOutput::new(OutputMode::Raw, &mut sink);
        let eof = std::cell::Cell::new(false);
        let last = std::cell::Cell::new(Instant::now());

        assert!(drain_output_slice(&receiver, &mut recorder, &mut output, &eof, &last).unwrap());
        drop(output);
        assert_eq!(sink.len(), chunk_len * 2);
        assert_eq!(receiver.len(), 1);
    }

    #[test]
    fn semantic_event_slice_bounds_a_continuously_refilled_channel() {
        let (sender, receiver) = crossbeam_channel::unbounded();
        for value in 0..=EVENT_SLICE_MESSAGES {
            sender.send(value).unwrap();
        }
        let mut handled = Vec::new();

        assert!(drain_event_slice(&receiver, |event| handled.push(event)));
        assert_eq!(handled.len(), EVENT_SLICE_MESSAGES);
        assert!(!drain_event_slice(&receiver, |event| handled.push(event)));
        assert_eq!(handled.len(), EVENT_SLICE_MESSAGES + 1);
    }

    #[cfg(any(unix, windows))]
    #[derive(Default)]
    struct StopBeforeReadinessOutput {
        finished: Option<i32>,
    }

    #[cfg(any(unix, windows))]
    impl ExecOutput for StopBeforeReadinessOutput {
        fn ready(&mut self) -> OutputResult<bool> {
            panic!("output readiness ran before an imposed lifecycle stop");
        }

        fn start(&mut self, _cols: u16, _rows: u16) -> OutputResult<()> {
            Ok(())
        }

        fn output(&mut self, _bytes: Vec<u8>) -> OutputResult<()> {
            panic!("output was emitted before an imposed lifecycle stop");
        }

        fn title(&mut self, _title: String) -> OutputResult<()> {
            panic!("a title was emitted before an imposed lifecycle stop");
        }

        fn finish(
            &mut self,
            code: i32,
            _duration: Duration,
            mode: OutputFinish,
        ) -> OutputResult<()> {
            assert!(matches!(mode, OutputFinish::AbandonPending));
            self.finished = Some(code);
            Ok(())
        }
    }

    #[cfg(any(unix, windows))]
    fn long_running_stop_test_opts(timeout: Option<Duration>) -> ExecOpts {
        #[cfg(unix)]
        let argv = vec!["sh".into(), "-c".into(), "sleep 30".into()];
        #[cfg(windows)]
        let argv = vec![
            "cmd.exe".into(),
            "/D".into(),
            "/S".into(),
            "/C".into(),
            "ping -n 30 127.0.0.1 >NUL".into(),
        ];
        ExecOpts {
            argv,
            cols: 80,
            rows: 24,
            cwd: None,
            timeout,
            mode: OutputMode::Raw,
            record: None,
            forward_stdin: false,
        }
    }

    #[cfg(any(unix, windows))]
    fn assert_stop_precedes_output_readiness(
        opts: ExecOpts,
        cancelled: Option<&AtomicBool>,
        expected: i32,
    ) {
        let mut output = StopBeforeReadinessOutput::default();
        let code = run_exec_engine(opts, &|| None, &mut output, cancelled, true);
        if code == EXIT_INTERNAL && output.finished.is_none() {
            eprintln!("skipping lifecycle stop ordering test: no PTY");
            return;
        }
        // The imposed stop wins before `ready` either way. Teardown is a
        // separate, deliberately fail-closed contract: Linux may return 125
        // when its bounded pidfd/procfs proof cannot authenticate the complete
        // process scope under scheduler pressure, and claiming 124/130 in that
        // case would be the product bug. Pin both truthful outcomes and require
        // `finish` to publish the exact one the lifecycle chose.
        assert!(
            code == expected || code == EXIT_INTERNAL,
            "an imposed lifecycle stop returned unexpected status {code}"
        );
        assert_eq!(output.finished, Some(code));
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn timeout_is_evaluated_before_output_readiness() {
        assert_stop_precedes_output_readiness(
            long_running_stop_test_opts(Some(Duration::ZERO)),
            None,
            EXIT_TIMEOUT,
        );
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn cancellation_is_evaluated_before_output_readiness() {
        let cancelled = AtomicBool::new(true);
        assert_stop_precedes_output_readiness(
            long_running_stop_test_opts(None),
            Some(&cancelled),
            EXIT_CANCELLED,
        );
    }

    #[test]
    fn empty_stdin_frames_never_enter_the_writer_state_machine() {
        let (done_tx, done_rx) = crossbeam_channel::bounded(1);
        let mut current = None;
        let mut stdin_open = true;
        let mut eof_pending = false;

        process_stdin_event(
            StdinPumpEvent::Data(Vec::new()),
            &mut current,
            &mut stdin_open,
            &mut eof_pending,
            &done_tx,
        );

        assert!(current.is_none());
        assert!(stdin_open);
        assert!(!eof_pending);
        assert!(done_rx.is_empty());
    }

    #[test]
    fn ansi_stripper_handles_sequence_split_across_chunks() {
        // A CSI color sequence split mid-way across two pushes must be fully
        // stripped, with the plain text on both sides preserved.
        let mut s = AnsiStripper::default();
        let mut out = Vec::new();
        s.push(b"a\x1b[3", &mut out); // ESC [ 3 — incomplete, held
        assert_eq!(out, b"a", "text before the escape flushes; escape held");
        s.push(b"1mb", &mut out); // …1 m  → terminator, then 'b'
        assert_eq!(out, b"ab", "completed escape stripped, trailing text kept");
    }

    #[test]
    fn ansi_stripper_osc_and_single_char() {
        let mut s = AnsiStripper::default();
        let mut out = Vec::new();
        // OSC title ending in BEL, then text.
        s.push(b"\x1b]0;hi\x07X", &mut out);
        assert_eq!(out, b"X");
        // OSC ending in ST (ESC \).
        let mut s = AnsiStripper::default();
        let mut out = Vec::new();
        s.push(b"\x1b]8;;http://x\x1b\\Y", &mut out);
        assert_eq!(out, b"Y");
        // Single-char ESC (ESC c full reset).
        let mut s = AnsiStripper::default();
        let mut out = Vec::new();
        s.push(b"\x1bcZ", &mut out);
        assert_eq!(out, b"Z");
    }

    #[test]
    fn ansi_stripper_removes_string_control_payloads_and_c1_forms() {
        let mut stripper = AnsiStripper::default();
        let mut out = Vec::new();
        stripper.push(
            b"a\x1bP1;2|dcs\x1b\\b\x1b_apc\x1b\\c\x1b^pm\x1b\\d\x1bXsos\x1b\\e",
            &mut out,
        );
        assert_eq!(out, b"abcde");

        let mut stripper = AnsiStripper::default();
        let mut out = Vec::new();
        stripper.push(b"a\x90dcs\x9cb\x9dapc\x07c\x9b31md", &mut out);
        assert_eq!(out, b"abcd");
    }

    #[test]
    fn ansi_stripper_cancellation_and_nested_escape_recover_control_sequences() {
        for (label, input, expected) in [
            ("CAN cancels CSI", &b"\x1b[31\x18hello"[..], &b"hello"[..]),
            ("SUB cancels CSI", &b"\x1b[31\x1ahello"[..], &b"hello"[..]),
            (
                "CAN cancels escape intermediate",
                &b"\x1b(\x18hello"[..],
                &b"hello"[..],
            ),
            (
                "SUB cancels escape intermediate",
                &b"\x1b(\x1ahello"[..],
                &b"hello"[..],
            ),
            (
                "CAN cancels DCS",
                &b"\x1bPpayload\x18hello"[..],
                &b"hello"[..],
            ),
            (
                "SUB cancels SOS",
                &b"\x1bXpayload\x1ahello"[..],
                &b"hello"[..],
            ),
            (
                "CAN cancels PM",
                &b"\x1b^payload\x18hello"[..],
                &b"hello"[..],
            ),
            (
                "SUB cancels APC",
                &b"\x1b_payload\x1ahello"[..],
                &b"hello"[..],
            ),
            (
                "CAN cancels after a pending string ESC",
                &b"\x1b^payload\x1b\x18hello"[..],
                &b"hello"[..],
            ),
            (
                "single-character ESC aborts a control string",
                &b"\x1b^payload\x1bchello"[..],
                &b"hello"[..],
            ),
            (
                "single-character ESC aborts OSC too",
                &b"\x1b]0;title\x1bchello"[..],
                &b"hello"[..],
            ),
            (
                "nested CSI replaces a control string",
                &b"\x1b^payload\x1b[31mhello"[..],
                &b"hello"[..],
            ),
            (
                "nested OSC replaces a control string",
                &b"\x1b^payload\x1b]title\x07hello"[..],
                &b"hello"[..],
            ),
        ] {
            for split in 0..=input.len() {
                let mut stripper = AnsiStripper::default();
                let mut out = Vec::new();
                stripper.push(&input[..split], &mut out);
                stripper.push(&input[split..], &mut out);
                assert_eq!(
                    out, expected,
                    "{label} split at byte {split} must preserve the visible suffix"
                );
            }
        }
    }

    #[test]
    fn stripping_keeps_osc_state_across_escape_controls() {
        for control in [0, b'\n', b'\r', b'\t', 0x07, 0x1f, 0x7f] {
            for prefix in [
                b"before\x1b".as_slice(),
                b"before\x1b]old\x1b",
                b"before\x1bPold\x1b",
            ] {
                let mut wire = prefix.to_vec();
                wire.push(control);
                wire.extend_from_slice(b"]0;hidden\x07after");
                let mut expected = b"before".to_vec();
                if control != 0x7f {
                    expected.push(control);
                }
                expected.extend_from_slice(b"after");
                for split in 0..=wire.len() {
                    let mut stripper = AnsiStripper::default();
                    let mut output = Vec::new();
                    stripper.push(&wire[..split], &mut output);
                    stripper.push(&wire[split..], &mut output);
                    assert_eq!(output, expected, "control={control}, split={split}");
                }
            }
        }
    }

    #[test]
    fn stripping_preserves_executable_controls_inside_sequences() {
        for prefix in [b"A\x1b[".as_slice(), b"A\x1b[31", b"A\x1b[1 ", b"A\x1b("] {
            for controls in [
                b"\t".as_slice(),
                b"\n",
                b"\r",
                b"\r\n",
                b"\x00\x07\x08\x0b\x0c\x19\x1c\x1f",
            ] {
                let mut wire = prefix.to_vec();
                wire.extend_from_slice(controls);
                wire.extend_from_slice(b"mB");
                let mut expected = b"A".to_vec();
                expected.extend_from_slice(controls);
                expected.push(b'B');
                for split in 0..=wire.len() {
                    let mut stripper = AnsiStripper::default();
                    let mut output = Vec::new();
                    stripper.push(&wire[..split], &mut output);
                    stripper.push(&wire[split..], &mut output);
                    assert_eq!(output, expected, "wire={wire:?}, split={split}");
                }
            }
        }
    }

    /// Every parser-state sibling crossed with every cancellation/termination
    /// event. Some pairs deliberately do not terminate: BEL is data in a
    /// DCS/APC-style string and executes within CSI and ESC-intermediate
    /// sequences. Raw ST also leaves those sequences open. The expected-state
    /// matrix pins those distinctions.
    #[test]
    fn ansi_stripper_control_events_cover_every_state_cross_product() {
        #[derive(Clone, Copy)]
        enum StateCase {
            Ground,
            Escape,
            EscapeIntermediate,
            Csi,
            OscString,
            DcsApcString,
        }

        impl StateCase {
            fn name(self) -> &'static str {
                match self {
                    Self::Ground => "Ground",
                    Self::Escape => "Escape",
                    Self::EscapeIntermediate => "EscapeIntermediate",
                    Self::Csi => "Csi",
                    Self::OscString => "OSC-string",
                    Self::DcsApcString => "DCS/APC-string",
                }
            }

            fn prefix(self) -> &'static [u8] {
                match self {
                    Self::Ground => b"",
                    Self::Escape => b"\x1b",
                    Self::EscapeIntermediate => b"\x1b(",
                    Self::Csi => b"\x1b[",
                    Self::OscString => b"\x1b]",
                    Self::DcsApcString => b"\x1bP",
                }
            }
        }

        #[derive(Clone, Copy)]
        enum Event {
            Can,
            Sub,
            FreshEscapeDispatch,
            EscBackslash,
            Bel,
            RawSt,
        }

        impl Event {
            fn name(self) -> &'static str {
                match self {
                    Self::Can => "CAN",
                    Self::Sub => "SUB",
                    Self::FreshEscapeDispatch => "fresh ESC + dispatch",
                    Self::EscBackslash => "ESC \\",
                    Self::Bel => "BEL",
                    Self::RawSt => "raw ST 0x9c",
                }
            }

            fn bytes(self) -> &'static [u8] {
                match self {
                    Self::Can => b"\x18",
                    Self::Sub => b"\x1a",
                    Self::FreshEscapeDispatch => b"\x1bc",
                    Self::EscBackslash => b"\x1b\\",
                    Self::Bel => b"\x07",
                    Self::RawSt => b"\x9c",
                }
            }
        }

        fn remains_open(state: StateCase, event: Event) -> bool {
            matches!(
                (state, event),
                (
                    StateCase::EscapeIntermediate | StateCase::Csi,
                    Event::Bel | Event::RawSt
                ) | (StateCase::Escape | StateCase::DcsApcString, Event::Bel)
            )
        }

        fn is_open(state: &kettle_vt::control::State) -> bool {
            !matches!(state, kettle_vt::control::State::Ground)
        }

        let states = [
            StateCase::Ground,
            StateCase::Escape,
            StateCase::EscapeIntermediate,
            StateCase::Csi,
            StateCase::OscString,
            StateCase::DcsApcString,
        ];
        let events = [
            Event::Can,
            Event::Sub,
            Event::FreshEscapeDispatch,
            Event::EscBackslash,
            Event::Bel,
            Event::RawSt,
        ];
        let mut covered = 0;
        for state in states {
            for event in events {
                let bytes = event.bytes();
                for split in 0..=bytes.len() {
                    let mut stripper = AnsiStripper::default();
                    let mut parser = kettle_vt::control::ControlParser::new();
                    let mut out = Vec::new();
                    stripper.push(state.prefix(), &mut out);
                    for &byte in state.prefix().iter().chain(bytes) {
                        parser.advance(byte);
                    }
                    stripper.push(&bytes[..split], &mut out);
                    stripper.push(&bytes[split..], &mut out);

                    assert_eq!(
                        is_open(&parser.state()),
                        remains_open(state, event),
                        "{} x {} split at {split} reached {:?}",
                        state.name(),
                        event.name(),
                        parser.state()
                    );

                    // Finish the deliberately-open combinations, then prove
                    // the parser returns to visible output rather than merely
                    // reaching a superficially plausible enum variant.
                    if is_open(&parser.state()) {
                        stripper.push(b"\x18", &mut out);
                    }
                    stripper.push(b"VISIBLE", &mut out);
                    let control_prefix: &[u8] = match (state, event) {
                        (StateCase::Ground, Event::Can) => b"\x18",
                        (StateCase::Ground, Event::Sub) => b"\x1a",
                        (
                            StateCase::Ground
                            | StateCase::Escape
                            | StateCase::EscapeIntermediate
                            | StateCase::Csi,
                            Event::Bel,
                        ) => b"\x07",
                        _ => b"",
                    };
                    let mut expected = control_prefix.to_vec();
                    expected.extend_from_slice(b"VISIBLE");
                    assert_eq!(
                        out,
                        expected,
                        "{} x {} split at {split} must preserve the visible suffix",
                        state.name(),
                        event.name()
                    );
                }
                covered += 1;
            }
        }
        assert_eq!(covered, 6 * 6, "the full state/event cross product changed");
    }

    #[test]
    fn ansi_stripper_has_constant_memory_and_bounded_resynchronization() {
        assert!(std::mem::size_of::<kettle_vt::AnsiStripper>() <= 32);
        let mut stripper = AnsiStripper::default();
        let mut out = Vec::new();
        stripper.push(b"prefix\x1b]unterminated", &mut out);
        for _ in 0..=(MAX_CONTROL_SEQUENCE_BYTES / 1024) {
            stripper.push(&[b'x'; 1024], &mut out);
        }
        stripper.push(b"tail", &mut out);

        assert!(out.starts_with(b"prefix"));
        assert!(out.ends_with(b"tail"));
        assert!(
            out.len() <= 2048,
            "resynchronization retained too much data"
        );
    }

    /// Valid UTF-8 in must stay valid UTF-8 out, including across the forced
    /// resynchronization that ends an over-long control string.
    ///
    /// The stripper shields UTF-8 continuation bytes so a `0x9c` inside a
    /// character is not mistaken for the 8-bit ST. When the resynchronization
    /// bound falls on a multi-byte lead, the lead is swallowed as the string's
    /// last byte, so its continuation bytes must be swallowed with it. Emitted
    /// alone in ground state, they would leave invalid UTF-8 on stdout.
    ///
    /// The boundary is swept because the payload length that lands a lead byte
    /// exactly on it depends on how the state machine counts.
    ///
    /// All three bounded states are swept, since the control string, `Csi`,
    /// and `EscapeIntermediate` share the same 64-KiB bound.
    #[test]
    fn ansi_stripper_never_emits_orphaned_utf8_continuations_at_the_resync_bound() {
        // Each opener enters a different bounded state, with a filler byte that
        // keeps it there: OSC payload, CSI parameters, ESC intermediates.
        for (label, opener, filler) in [
            ("control string", &b"\x1b]0;"[..], b'x'),
            ("csi parameters", &b"\x1b["[..], b'0'),
            ("escape intermediates", &b"\x1b "[..], b' '),
        ] {
            for offset in -4_isize..=4 {
                let fill = (MAX_CONTROL_SEQUENCE_BYTES as isize + offset) as usize;
                let mut input = Vec::with_capacity(fill + 16);
                input.extend_from_slice(opener);
                input.resize(input.len() + fill, filler);
                // Three-byte lead plus its continuations, one of which is 0x9c.
                input.extend_from_slice("\u{672b}".as_bytes());
                // The resynchronization point moves with `offset`, and it eats
                // whatever bytes it lands on. Pad past that window so the marker is
                // always in ground state by the time it arrives.
                input.extend_from_slice(&[b'z'; 32]);
                input.extend_from_slice(b"tail");

                let mut stripper = AnsiStripper::default();
                let mut out = Vec::new();
                stripper.push(&input, &mut out);
                let text = String::from_utf8(out.clone()).unwrap_or_else(|error| {
                    panic!(
                        "{label}, fill {fill}: stripped output is not valid UTF-8 \
                     ({error}); the last bytes were {:?}",
                        &out[out.len().saturating_sub(16)..]
                    )
                });
                assert!(
                    text.ends_with("tail"),
                    "{label}, fill {fill}: the stream must resynchronize and pass \
                 text through, got {text:?}"
                );
            }
        }

        // And with no 64 KiB involved at all: `ESC` followed directly by a lead
        // byte consumes that byte as a one-character escape, so its
        // continuations must be consumed with it rather than surfacing alone.
        let mut input = Vec::new();
        input.extend_from_slice(b"head\x1b");
        input.extend_from_slice("\u{672b}".as_bytes());
        input.extend_from_slice(b"tail");
        let mut stripper = AnsiStripper::default();
        let mut out = Vec::new();
        stripper.push(&input, &mut out);
        let text = String::from_utf8(out.clone()).unwrap_or_else(|error| {
            panic!(
                "ESC + lead byte: stripped output is not valid UTF-8 ({error}); \
                 bytes were {out:?}"
            )
        });
        assert_eq!(
            text, "headtail",
            "the escaped character is consumed whole, not half"
        );
    }

    /// The capture sink must keep the last `cap` bytes, and must not do
    /// quadratic work to keep them. Its lazy compaction must return the same
    /// tail as trimming to exactly `cap` on every write.
    #[test]
    fn the_capture_sink_keeps_the_tail_without_quadratic_shifting() {
        use std::io::Write as _;

        // Every write size around the cap, plus the exact boundaries.
        for cap in [1usize, 2, 7, 64] {
            for chunk in [1usize, 3, 7, 64, 65, 200] {
                let mut sink = TailSink::new(cap);
                let mut written: Vec<u8> = Vec::new();
                // Enough rounds to compact several times over.
                for round in 0..40u16 {
                    let data: Vec<u8> = (0..chunk).map(|i| (round as usize + i) as u8).collect();
                    assert_eq!(sink.write(&data).unwrap(), data.len());
                    written.extend_from_slice(&data);
                    assert_eq!(
                        sink.tail(),
                        &written[written.len() - cap.min(written.len())..],
                        "cap {cap}, chunk {chunk}, round {round}: wrong tail"
                    );
                    // Lazy compaction is allowed slack, but must stay bounded —
                    // that bound is the whole point of a tail sink.
                    assert!(
                        sink.buf.len() <= cap * 2 + chunk,
                        "cap {cap}, chunk {chunk}: buffer grew to {} bytes",
                        sink.buf.len()
                    );
                }
            }
        }

        // A single write larger than the cap keeps only its own tail, and does
        // not first grow the buffer to the size of that write.
        let mut sink = TailSink::new(8);
        assert_eq!(sink.write(&[b'x'; 4]).unwrap(), 4);
        assert_eq!(sink.write(b"0123456789abcdef").unwrap(), 16);
        assert_eq!(sink.tail(), b"89abcdef");
        assert_eq!(
            sink.buf.len(),
            8,
            "an oversized write must copy only what survives"
        );

        // And a zero-length write changes nothing.
        let before = sink.tail().to_vec();
        assert_eq!(sink.write(b"").unwrap(), 0);
        assert_eq!(sink.tail(), before.as_slice());
    }

    #[test]
    fn ansi_stripper_bare_trailing_escape_dropped() {
        let mut s = AnsiStripper::default();
        let mut out = Vec::new();
        s.push(b"hi\x1b", &mut out);
        assert_eq!(
            out, b"hi",
            "incomplete trailing escape is held, not emitted"
        );
    }

    #[test]
    fn clamp_code_per_platform() {
        // Small codes pass through on every platform.
        assert_eq!(clamp_code(3), 3);
        // Unix masks to the low 8 bits (process::exit + signal folding);
        // Windows passes the full 32-bit code through (reinterpreted as i32).
        #[cfg(unix)]
        {
            assert_eq!(clamp_code(256), 0);
            assert_eq!(clamp_code(3221225786), (3221225786u32 & 0xff) as i32);
        }
        #[cfg(windows)]
        {
            assert_eq!(clamp_code(256), 256);
            // 0xC0000005 (STATUS_ACCESS_VIOLATION) must survive as itself, not
            // saturate to `i32::MAX`. An agent or CI script reads this crash
            // code to tell an access violation from any other failure.
            assert_eq!(clamp_code(0xC000_0005), 0xC000_0005u32 as i32);
            assert_eq!(clamp_code(0xC000_0005) as u32, 0xC000_0005);
            // Every crash-class NTSTATUS round-trips, not just that one.
            for status in [
                0xC000_0005u32,
                0xC000_001D,
                0xC000_0094,
                0xC000_0409,
                0x8000_0003,
            ] {
                assert_eq!(
                    clamp_code(status) as u32,
                    status,
                    "NTSTATUS {status:#010x} must reach the caller intact"
                );
            }
            assert_eq!(clamp_code(3), 3);
        }
    }

    #[test]
    fn empty_argv_is_internal_error() {
        let opts = ExecOpts {
            argv: vec![],
            cols: 80,
            rows: 24,
            cwd: None,
            timeout: None,
            mode: OutputMode::Raw,
            record: None,
            forward_stdin: false,
        };
        let mut sink = Vec::new();
        assert_eq!(run_exec_with(opts, &|| None, &mut sink), EXIT_INTERNAL);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn pty_writer_start_failure_terminates_the_process_tree() {
        let directory = kettle_test_support::private_tempdir("kettle-exec-writer-failure-");
        let pid_file = directory.path().join("descendant.pid");
        let opts = opts_for(
            vec![
                "sh".into(),
                "-c".into(),
                "trap '' HUP; sleep 30 & echo $! > \"$1\"; wait".into(),
                "kettle-exec-test".into(),
                pid_file.to_string_lossy().into_owned(),
            ],
            None,
        );
        let mut sink = Vec::new();
        let mut output = DirectOutput::new(OutputMode::Raw, &mut sink);
        let mut descendant = None;
        let code = run_exec_engine_with_recording_poll(
            opts,
            &|| None,
            &mut output,
            None,
            false,
            poll_recording_finish,
            |_stdin, _replies, _gate, _events, _done| {
                let deadline = Instant::now() + Duration::from_secs(5);
                while descendant.is_none() && Instant::now() < deadline {
                    descendant = std::fs::read_to_string(&pid_file)
                        .ok()
                        .and_then(|text| text.trim().parse::<u32>().ok());
                    if descendant.is_none() {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
                Err(std::io::Error::from_raw_os_error(libc::EAGAIN))
            },
        );
        let pid = descendant.expect("the child must start before the injected failure");
        let has_exited = || {
            #[cfg(target_os = "linux")]
            {
                linux_process_has_exited(pid)
            }
            #[cfg(target_os = "macos")]
            {
                member_has_exited(pid as libc::pid_t)
            }
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        while !has_exited() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let exited = has_exited();
        if !exited {
            // SAFETY: the fixture announced this positive descendant pid.
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGKILL);
            }
        }
        assert_eq!(code, EXIT_INTERNAL);
        assert!(
            exited,
            "descendant {pid} survived PTY writer startup failure"
        );
    }

    #[test]
    fn stdin_pump_thread_spawn_failure_is_propagated_without_running_task() {
        let ran = std::sync::Arc::new(AtomicBool::new(false));
        let task_ran = ran.clone();
        let task: StdinPumpTask = Box::new(move || task_ran.store(true, Ordering::Release));
        let error = spawn_stdin_pump_task_with(task, |_task| {
            Err(std::io::Error::other("synthetic thread exhaustion"))
        })
        .unwrap_err();

        assert_eq!(error.kind(), std::io::ErrorKind::Other);
        assert!(error.to_string().contains("synthetic thread exhaustion"));
        assert!(!ran.load(Ordering::Acquire));
    }

    #[test]
    fn priority_reply_waits_for_a_started_stdin_message() {
        let none = None;
        let pending_stdin = PendingWrite::new(vec![b'u'; 8192]);
        assert!(priority_reply_may_start(&none, &none));
        assert!(
            !priority_reply_may_start(&none, &pending_stdin),
            "a reply arriving after a partial stdin write must wait for that message"
        );
        let pending_reply = PendingWrite::new(b"reply".to_vec());
        assert!(!priority_reply_may_start(&pending_reply, &none));
    }

    #[test]
    fn admitted_reply_preempts_a_pending_eof_retry() {
        let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
        let reply_gate = Mutex::new(());
        let mut replies_open = true;
        let mut reply_current = None;
        let mut writes = Vec::new();

        let first = try_eof_after_reply_recheck(
            &reply_gate,
            &reply_rx,
            &mut replies_open,
            &mut reply_current,
            || {
                writes.push(vec![0x04]);
                PtyEofProgress::Pending
            },
        );
        assert_eq!(first, Some(PtyEofProgress::Pending));

        // Stage the arbiter's stale fast-path observation, then publish a
        // terminal reply through the same admission gate used in production.
        assert!(reply_rx.is_empty());
        {
            let _gate = reply_gate.lock().unwrap_or_else(PoisonError::into_inner);
            reply_tx.try_send(b"\x1b[0n".to_vec()).unwrap();
        }

        let second = try_eof_after_reply_recheck(
            &reply_gate,
            &reply_rx,
            &mut replies_open,
            &mut reply_current,
            || {
                writes.push(vec![0x04]);
                PtyEofProgress::Signaled
            },
        );
        assert_eq!(second, None);
        writes.push(reply_current.take().unwrap().bytes);

        let third = try_eof_after_reply_recheck(
            &reply_gate,
            &reply_rx,
            &mut replies_open,
            &mut reply_current,
            || {
                writes.push(vec![0x04]);
                PtyEofProgress::Signaled
            },
        );
        assert_eq!(third, Some(PtyEofProgress::Signaled));
        assert_eq!(
            writes,
            [b"\x04".to_vec(), b"\x1b[0n".to_vec(), b"\x04".to_vec()]
        );
    }

    #[cfg(unix)]
    #[test]
    fn requested_recording_failure_prevents_the_child_from_starting() {
        let temp = kettle_test_support::private_tempdir("kettle-exec-recording-failure-");
        let record = temp.path().join("active.cast");
        let marker = temp.path().join("child-started");
        let active = kettle_core::record::Recorder::start(&record, 80, 24, false).unwrap();
        let opts = ExecOpts {
            argv: vec![
                "sh".into(),
                "-c".into(),
                "printf started > \"$1\"".into(),
                "kettle-exec-test".into(),
                marker.to_string_lossy().into_owned(),
            ],
            cols: 80,
            rows: 24,
            cwd: None,
            timeout: None,
            mode: OutputMode::Raw,
            record: Some(record),
            forward_stdin: false,
        };
        let mut sink = Vec::new();

        assert_eq!(run_exec_with(opts, &|| None, &mut sink), EXIT_INTERNAL);
        assert!(
            !marker.exists(),
            "child ran without its requested audit trace"
        );
        drop(active);
    }

    #[cfg(target_os = "linux")]
    fn linux_process_has_exited(pid: u32) -> bool {
        LinuxProcessStat::read(pid)
            .unwrap_or_else(|error| panic!("read process state for pid {pid}: {error}"))
            .is_none_or(|stat| matches!(stat.state, b'Z' | b'X' | b'x'))
    }

    /// The pid in `pid_file`, and whether it exits within two seconds. One
    /// that does not is killed, so a failed assertion leaks no fixture.
    #[cfg(target_os = "linux")]
    fn linux_fixture_exited(pid_file: &Path) -> (u32, bool) {
        let pid: u32 = std::fs::read_to_string(pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !linux_process_has_exited(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let exited = exited_before_cleanup(
            || linux_process_has_exited(pid),
            || {
                // SAFETY: kill takes numeric arguments only; pid was published by the
                // test fixture and SIGKILL is a valid signal for its cleanup.
                unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
            },
        );
        (pid, exited)
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn teardown_accepts_unreaped_adopted_children() {
        const FIXTURE: &str = "exec::tests::teardown_accepts_unreaped_adopted_children";
        if invoked_as_fixture(FIXTURE) {
            assert_eq!(
                // SAFETY: only this isolated fixture adopts its orphaned descendants.
                unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) },
                0
            );
            let result = std::panic::catch_unwind(timeout_kills_a_background_session_member);
            // SAFETY: this fixture owns all children; a null status is permitted.
            while unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) } > 0 {}
            if let Err(payload) = result {
                std::panic::resume_unwind(payload);
            }
            return;
        }

        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", FIXTURE, "--nocapture", "--test-threads=1"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "subreaper fixture failed: stdout={}, stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn timeout_kills_a_background_session_member() {
        let temp = tempfile::tempdir().unwrap();
        let pid_file = temp.path().join("detached.pid");
        let opts = ExecOpts {
            argv: vec![
                "sh".into(),
                "-c".into(),
                "sleep 30 & echo $! > \"$1\"; wait".into(),
                "kettle-exec-test".into(),
                pid_file.to_string_lossy().into_owned(),
            ],
            cols: 80,
            rows: 24,
            cwd: None,
            timeout: Some(Duration::from_millis(150)),
            mode: OutputMode::Raw,
            record: None,
            forward_stdin: false,
        };
        let mut sink = Vec::new();

        assert_eq!(run_exec_with(opts, &|| None, &mut sink), EXIT_TIMEOUT);
        let (pid, exited) = linux_fixture_exited(&pid_file);
        assert!(exited, "background session member {pid} survived timeout");
    }

    /// The direct child can exit before the deadline while a background member
    /// of its PTY-created session is reparented and owns a worker which closes
    /// every PTY descriptor. Neither remains reachable from the vanished
    /// root's ancestry, but session membership survives both operations.
    #[cfg(target_os = "linux")]
    #[test]
    fn deadline_after_root_exit_kills_reparented_session_member() {
        let temp = tempfile::tempdir().unwrap();
        let pid_file = temp.path().join("holder.pid");
        let holder_script = temp.path().join("holder.sh");
        std::fs::write(
            &holder_script,
            r#"#!/bin/sh
sh -c 'echo $$ > "$1"; exec </dev/null >/dev/null 2>&1; sleep 30' worker "$1" &
wait
"#,
        )
        .unwrap();
        let opts = ExecOpts {
            argv: vec![
                "sh".into(),
                "-c".into(),
                r#"sh -c 'trap "" HUP; exec sh "$1" "$2"' holder "$1" "$2" &
                   while [ ! -s "$2" ]; do sleep 0.01; done"#
                    .into(),
                "kettle-exec-test".into(),
                holder_script.to_string_lossy().into_owned(),
                pid_file.to_string_lossy().into_owned(),
            ],
            cols: 80,
            rows: 24,
            cwd: None,
            timeout: Some(Duration::from_millis(400)),
            mode: OutputMode::Raw,
            record: None,
            forward_stdin: false,
        };
        let mut sink = Vec::new();

        assert_eq!(run_exec_with(opts, &|| None, &mut sink), EXIT_TIMEOUT);
        let (pid, exited) = linux_fixture_exited(&pid_file);
        assert!(
            exited,
            "descriptor-free reparented session member {pid} survived deadline teardown"
        );
    }

    /// PTY EOF can precede lossless stdout completion. A later operation
    /// deadline must still have the unreaped root identity needed to
    /// authenticate and kill a descriptor-free session member.
    #[cfg(target_os = "linux")]
    #[test]
    fn blocked_stdout_keeps_the_root_anchor_until_deadline_teardown() {
        struct GateWriter {
            entered: Sender<()>,
            release: Receiver<()>,
        }

        impl Write for GateWriter {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                let _ = self.entered.try_send(());
                self.release
                    .recv_timeout(Duration::from_secs(5))
                    .expect("test releases blocked stdout after lifecycle return");
                Ok(bytes.len())
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let temp = tempfile::tempdir().unwrap();
        let pid_file = temp.path().join("holder.pid");
        let (entered_tx, entered_rx) = crossbeam_channel::bounded(1);
        let (release_tx, release_rx) = crossbeam_channel::bounded(1);
        let mut output = WorkerOutput::spawn(
            OutputMode::Raw,
            GateWriter {
                entered: entered_tx,
                release: release_rx,
            },
        )
        .unwrap();
        let opts = ExecOpts {
            argv: vec![
                "sh".into(),
                "-c".into(),
                r#"trap '' HUP
                   sleep 30 </dev/null >/dev/null 2>&1 &
                   echo $! > "$1"
                   printf anchor-output"#
                    .into(),
                "kettle-exec-test".into(),
                pid_file.to_string_lossy().into_owned(),
            ],
            cols: 80,
            rows: 24,
            cwd: None,
            timeout: Some(Duration::from_millis(400)),
            mode: OutputMode::Raw,
            record: None,
            forward_stdin: false,
        };

        let code = run_exec_engine(opts, &|| None, &mut output, None, false);
        assert_eq!(code, EXIT_TIMEOUT);
        entered_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("child output reached the blocked writer");
        release_tx.send(()).unwrap();

        let (pid, exited) = linux_fixture_exited(&pid_file);
        assert!(
            exited,
            "late output deadline lost the root anchor and left session member {pid} alive"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_stat_read_tolerates_exit_after_open() {
        use std::io::Read as _;

        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = child.id();
        let opened = std::fs::File::open(format!("/proc/{pid}/stat"));
        child.kill().unwrap();
        child.wait().unwrap();
        let mut stat = Vec::new();
        let result = opened.unwrap().read_to_end(&mut stat).map(|_| stat);
        assert_eq!(
            result.as_ref().unwrap_err().raw_os_error(),
            Some(libc::ESRCH)
        );
        assert_eq!(LinuxProcessStat::from_stat_read(pid, result).unwrap(), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_stat_read_preserves_non_exit_errors() {
        for errno in [libc::EACCES, libc::EIO] {
            let error =
                LinuxProcessStat::from_stat_read(1, Err(std::io::Error::from_raw_os_error(errno)))
                    .unwrap_err();
            assert_eq!(error.raw_os_error(), Some(errno));
        }
        assert_eq!(
            LinuxProcessStat::from_stat_read(1, Ok(b"malformed".to_vec()))
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::InvalidData,
        );
    }

    /// Teardown keeps every member's pidfd across scan rounds, so a later
    /// round must not open a second one for a member it already holds: two
    /// per member ran a session of ~600 processes into the 1024 open-file
    /// limit, and the run ended "not verified" (125) instead of timed out.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_session_scan_opens_no_second_pidfd_for_a_held_member() {
        struct Reap(std::process::Child);
        impl Drop for Reap {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let sleeper = Reap(
            std::process::Command::new("sleep")
                .arg("60")
                .spawn()
                .expect("spawn a session member"),
        );
        let own = LinuxProcessIdentity::read(std::process::id())
            .expect("read own proc stat")
            .expect("own process still exists");
        let mut budget = LinuxProcScanBudget::new();
        let first = linux_session_processes(
            own.session,
            4096,
            &mut budget,
            &std::collections::HashMap::new(),
        );
        assert!(
            first
                .handles
                .iter()
                .any(|handle| handle.identity.pid == sleeper.0.id()),
            "the first scan finds the member"
        );
        let held: std::collections::HashMap<_, _> = first
            .handles
            .into_iter()
            .map(|handle| (handle.identity, handle))
            .collect();
        let mut budget = LinuxProcScanBudget::new();
        let second = linux_session_processes(own.session, 4096, &mut budget, &held);
        assert!(
            second
                .handles
                .iter()
                .all(|handle| !held.contains_key(&handle.identity)),
            "a held member was opened again"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_process_identity_parser_and_scan_cap_are_pinned() {
        let parsed = LinuxProcessStat::from_stat_read(
            42,
            Ok(
                b"42 (a worker ) name) S 1 2 77 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 999 20"
                    .to_vec(),
            ),
        )
        .expect("parse proc stat with spaces and a close-paren in comm")
        .expect("process stat exists")
        .identity;
        assert_eq!(parsed.pid, 42);
        assert_eq!(parsed.session, 77);
        assert_eq!(parsed.start_time, 999);

        let mut budget = LinuxProcScanBudget::new();
        budget.processes = LINUX_PROC_SCAN_PROCESSES;
        assert!(!budget.process());
        assert!(budget.exhausted);

        let own = LinuxProcessIdentity::read(std::process::id())
            .expect("read own proc stat")
            .expect("own process still exists");
        let mut budget = LinuxProcScanBudget::new();
        let _ = linux_session_processes(
            own.session,
            0,
            &mut budget,
            &std::collections::HashMap::new(),
        );
        assert!(
            budget.exhausted,
            "a local result cap must be reported through the shared budget"
        );

        let expected = LinuxProcessIdentity {
            pid: 42,
            session: 42,
            start_time: 999,
        };
        let stopped = LinuxProcessStat {
            identity: expected,
            state: b'T',
        };
        let zombie = LinuxProcessStat {
            identity: expected,
            state: b'Z',
        };
        let recycled = LinuxProcessStat {
            identity: LinuxProcessIdentity {
                start_time: 1_000,
                ..expected
            },
            state: b'T',
        };
        assert!(linux_root_anchors_numeric_scope(
            Some(expected),
            Some(stopped)
        ));
        assert!(linux_root_anchors_numeric_scope(
            Some(expected),
            Some(zombie)
        ));
        assert!(
            !linux_root_anchors_numeric_scope(Some(expected), None),
            "a vanished leader cannot authenticate a numeric session id"
        );
        assert!(
            !linux_root_anchors_numeric_scope(Some(expected), Some(recycled)),
            "a reused pid with a different start time must fail closed"
        );
        assert!(
            !linux_root_anchors_numeric_scope(None, Some(stopped)),
            "attach failure cannot be upgraded into numeric ownership"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_root_stop_uses_the_remaining_cleanup_budget() {
        let identity = LinuxProcessIdentity {
            pid: 42,
            session: 42,
            start_time: 999,
        };
        let mut reads = 0;
        let anchored = linux_wait_for_root_anchor(
            Some(identity),
            true,
            Instant::now() + Duration::from_secs(2),
            || {
                reads += 1;
                let state = if reads == 1 {
                    std::thread::sleep(Duration::from_millis(150));
                    b'R'
                } else {
                    b'T'
                };
                Ok(Some(LinuxProcessStat { identity, state }))
            },
        )
        .unwrap();
        assert!(
            anchored,
            "stop acknowledgement still had cleanup time available"
        );
        assert_eq!(reads, 2);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_root_stop_retains_fail_closed_checks() {
        let identity = LinuxProcessIdentity {
            pid: 42,
            session: 42,
            start_time: 999,
        };
        let running = LinuxProcessStat {
            identity,
            state: b'R',
        };
        let stopped = LinuxProcessStat {
            state: b'T',
            ..running
        };
        let recycled = LinuxProcessStat {
            identity: LinuxProcessIdentity {
                start_time: 1000,
                ..identity
            },
            ..stopped
        };
        for (expected, delivered, current) in [
            (Some(identity), true, None),
            (Some(identity), true, Some(recycled)),
            (Some(identity), false, Some(running)),
            (None, true, Some(stopped)),
            (None, true, None),
        ] {
            let mut reads = 0;
            assert!(
                !linux_wait_for_root_anchor(
                    expected,
                    delivered,
                    Instant::now() + Duration::from_secs(2),
                    || {
                        reads += 1;
                        assert_eq!(reads, 1, "unowned processes must fail immediately");
                        Ok(current)
                    }
                )
                .unwrap()
            );
        }
        assert!(
            !linux_wait_for_root_anchor(Some(identity), true, Instant::now(), || Ok(Some(running)))
                .unwrap()
        );
        let zombie = LinuxProcessStat {
            state: b'Z',
            ..running
        };
        assert!(
            linux_wait_for_root_anchor(Some(identity), false, Instant::now(), || Ok(Some(zombie)))
                .unwrap()
        );
        let error = linux_wait_for_root_anchor(Some(identity), true, Instant::now(), || {
            Err(std::io::ErrorKind::PermissionDenied.into())
        })
        .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    }

    #[cfg(target_os = "linux")]
    const LINUX_FORK_FIXTURE: &str = "exec::tests::linux_active_fork_session_helper";
    #[cfg(target_os = "linux")]
    const LINUX_FORK_WORKER_FIXTURE: &str = "exec::tests::linux_active_fork_session_worker";

    #[cfg(target_os = "linux")]
    const LEAKED_SLAVE_FIXTURE: &str = "exec::tests::unix_leaked_slave_helper";

    /// Exit the direct child while a descendant still owns the PTY slave. No
    /// reader EOF or parser Exit event can arrive until Kettle tears down that
    /// inherited descriptor, so this is the end-to-end discriminator for the
    /// independent non-reaping process-status observation.
    #[cfg(target_os = "linux")]
    #[test]
    #[allow(clippy::zombie_processes)] // the parent test owns cleanup through exec teardown
    fn unix_leaked_slave_helper() {
        if !invoked_as_fixture(LEAKED_SLAVE_FIXTURE) {
            return;
        }
        use std::os::unix::process::CommandExt as _;

        let mut command = std::process::Command::new("sleep");
        command.arg("30");
        // A same-session descendant is sent SIGHUP when the controlling PTY's
        // leader exits on some Unix kernels. Move this fixture to a new session
        // so it deterministically retains the inherited slave; the parent test
        // owns its explicit cleanup because this is also the documented
        // containment escape that needs an OS-owned supervisor/cgroup.
        // SAFETY: The pre_exec closure calls only setsid and last_os_error,
        // which use no allocation or locks in the post-fork child.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
        let child = command.spawn().expect("spawn inherited-slave descendant");
        println!("LEAKED_SLAVE_PID {}", child.id());
        std::io::stdout().flush().expect("announce leaked slave");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn direct_child_exit_starts_the_bounded_unix_eof_wait() {
        if invoked_as_fixture(LEAKED_SLAVE_FIXTURE) {
            return;
        }
        let helper = std::env::current_exe().expect("resolve unit-test binary");
        let opts = ExecOpts {
            argv: vec![
                helper.to_string_lossy().into_owned(),
                "--exact".into(),
                LEAKED_SLAVE_FIXTURE.into(),
                "--nocapture".into(),
                "--test-threads=1".into(),
            ],
            cols: 80,
            rows: 24,
            cwd: None,
            timeout: None,
            mode: OutputMode::Raw,
            record: None,
            forward_stdin: false,
        };
        let mut sink = Vec::new();
        let code = run_exec_with(opts, &|| None, &mut sink);

        let output = String::from_utf8_lossy(&sink);
        let pid = output
            .split("LEAKED_SLAVE_PID ")
            .nth(1)
            .and_then(|tail| {
                tail.chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
                    .parse::<libc::pid_t>()
                    .ok()
            })
            .unwrap_or_else(|| panic!("fixture did not announce its descendant: {output:?}"));
        // SAFETY: kill with signal 0 only probes the numeric pid published by the fixture.
        if unsafe { libc::kill(pid, 0) } == 0 {
            // The fixture intentionally called setsid, which is the documented
            // escape from Kettle's Unix PTY-session ownership boundary. The
            // result is about reaching the EOF timeout; clean this
            // deliberately unowned process up explicitly.
            // SAFETY: kill takes numeric arguments only; pid was published by
            // this fixture and SIGKILL is a valid cleanup signal.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        assert_eq!(code, EXIT_INTERNAL);
    }

    /// Keep creating session members until teardown freezes this process. A
    /// stable collection of sleepers cannot prove the stop acknowledgement:
    /// the race is a member forking after the final procfs scan.
    #[cfg(target_os = "linux")]
    #[test]
    #[allow(clippy::zombie_processes)] // teardown deliberately kills the whole fixture session
    fn linux_active_fork_session_helper() {
        if !active_fork_fixture_allowed(
            invoked_as_fixture(LINUX_FORK_FIXTURE),
            std::env::var_os("KETTLE_ACTIVE_FORK_FIXTURE").as_deref()
                == Some(std::ffi::OsStr::new("1")),
        ) {
            return;
        }
        if std::env::var_os("KETTLE_ACTIVE_FORK_DELAY").is_some() {
            std::thread::sleep(Duration::from_millis(600));
        }
        use std::os::unix::process::CommandExt as _;

        let helper = std::env::current_exe().expect("resolve active-fork test binary");
        let mut worker = std::process::Command::new(helper)
            .args([
                "--exact",
                LINUX_FORK_WORKER_FIXTURE,
                "--nocapture",
                "--test-threads=1",
            ])
            // A separate process group in the SAME session is the essential
            // discriminator: the PTY group's fallback signals cannot reach
            // this worker, while the procfs session scan must.
            .process_group(0)
            .spawn()
            .expect("spawn active-fork worker in a separate process group");
        let _ = worker.wait();
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[allow(clippy::zombie_processes)] // teardown deliberately kills the whole fixture session
    fn linux_active_fork_session_worker() {
        if !active_fork_fixture_allowed(
            invoked_as_fixture(LINUX_FORK_WORKER_FIXTURE),
            std::env::var_os("KETTLE_ACTIVE_FORK_FIXTURE").as_deref()
                == Some(std::ffi::OsStr::new("1")),
        ) {
            return;
        }
        let mut pids = std::fs::File::create(
            std::env::var_os("KETTLE_ACTIVE_FORK_PIDS").expect("fixture PID path"),
        )
        .expect("create fixture PID log");
        let mut announce = |pid| {
            writeln!(pids, "{pid}").expect("record fixture PID");
            pids.flush().expect("flush fixture PID");
            println!("FORK_PID {pid}");
            let _ = std::io::stdout().flush();
        };
        announce(std::process::id());
        let parent = std::os::unix::process::parent_id();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut children = Vec::new();
        while Instant::now() < deadline
            && std::os::unix::process::parent_id() == parent
            && children.len() < 256
        {
            let child = std::process::Command::new("sleep")
                .arg("30")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("spawn active-fork descendant");
            announce(child.id());
            children.push(child);
            std::thread::sleep(Duration::from_millis(2));
        }
        for mut child in children {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn timeout_freezes_before_the_final_linux_session_scan() {
        if invoked_as_fixture(LINUX_FORK_FIXTURE) {
            return;
        }
        // This checks that teardown freezes the session before its final
        // scan, not how fast a runner scans: allow the scan ten seconds.
        // Raising it only makes other tests' scans more patient.
        LINUX_PROC_SCAN_TIME_FOR_TESTS.store(10_000, Ordering::Relaxed);
        fn recorded_pids(path: &Path) -> Vec<u32> {
            std::fs::read_to_string(path)
                .unwrap_or_default()
                .split_inclusive('\n')
                .filter(|line| line.ends_with('\n'))
                .filter_map(|line| line.trim().parse().ok())
                .collect()
        }
        struct ForkReadyOutput<'a> {
            direct: DirectOutput<'a>,
            pids: &'a Path,
        }
        impl ExecOutput for ForkReadyOutput<'_> {
            fn ready(&mut self) -> OutputResult<bool> {
                self.direct.ready()
            }
            fn start(&mut self, cols: u16, rows: u16) -> OutputResult<()> {
                let deadline = Instant::now() + Duration::from_secs(10);
                while recorded_pids(self.pids).len() < 8 {
                    if Instant::now() >= deadline {
                        return Err(OutputDeliveryError::unexpected(
                            "fork fixture did not become ready",
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                self.direct.start(cols, rows)
            }
            fn output(&mut self, bytes: Vec<u8>) -> OutputResult<()> {
                self.direct.output(bytes)
            }
            fn title(&mut self, title: String) -> OutputResult<()> {
                self.direct.title(title)
            }
            fn finish(
                &mut self,
                code: i32,
                duration: Duration,
                mode: OutputFinish,
            ) -> OutputResult<()> {
                self.direct.finish(code, duration, mode)
            }
        }
        let directory = kettle_test_support::private_tempdir("kettle-active-fork-");
        let pids_path = directory.path().join("pids");
        let helper = std::env::current_exe().expect("resolve the unit-test binary");
        let opts = ExecOpts {
            argv: vec![
                "/usr/bin/env".into(),
                "KETTLE_ACTIVE_FORK_FIXTURE=1".into(),
                "KETTLE_ACTIVE_FORK_DELAY=1".into(),
                format!("KETTLE_ACTIVE_FORK_PIDS={}", pids_path.display()),
                helper.to_string_lossy().into_owned(),
                "--exact".into(),
                LINUX_FORK_FIXTURE.into(),
                "--nocapture".into(),
                "--test-threads=1".into(),
            ],
            cols: 80,
            rows: 24,
            cwd: None,
            timeout: Some(Duration::from_millis(300)),
            mode: OutputMode::Raw,
            record: None,
            forward_stdin: false,
        };
        let mut sink = Vec::new();
        // This tests teardown with an actively forking session, rather than
        // startup speed. Hold only the injected test sink until the fixture
        // is ready, even when the unchanged timeout has already elapsed.
        let mut output = ForkReadyOutput {
            direct: DirectOutput::new(OutputMode::Raw, &mut sink),
            pids: &pids_path,
        };
        assert_eq!(
            run_exec_engine(opts, &|| None, &mut output, None, false),
            EXIT_TIMEOUT
        );
        let pids = recorded_pids(&pids_path);
        assert!(
            pids.len() >= 8,
            "fixture must still be forking when teardown starts; output={sink:?}"
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        while pids.iter().any(|pid| !linux_process_has_exited(*pid)) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let survivors = pids
            .iter()
            .copied()
            .filter(|pid| !linux_process_has_exited(*pid))
            .collect::<Vec<_>>();
        for pid in &survivors {
            // SAFETY: kill takes numeric arguments only; these pids were published
            // by the test fixtures and SIGKILL is a valid cleanup signal.
            unsafe { libc::kill(*pid as libc::pid_t, libc::SIGKILL) };
        }
        assert!(
            survivors.is_empty(),
            "session members created around the final scan survived: {survivors:?}"
        );
    }

    #[cfg(target_os = "macos")]
    const STOPPED_OUTPUT_FIXTURE: &str = "exec::tests::macos_stopped_output_helper";

    /// The child half of the stopped-output timeout test: record its pid,
    /// suspend its terminal's output as Ctrl+S does, write a tail, and exit,
    /// which leaves it waiting in its exit for output nothing can take.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_stopped_output_helper() {
        if !invoked_as_fixture(STOPPED_OUTPUT_FIXTURE) {
            return;
        }
        let pid_file = std::env::var_os("KETTLE_STOPPED_PID_FILE").expect("pid file");
        std::fs::write(pid_file, std::process::id().to_string()).expect("record pid");
        // SAFETY: tcflow takes a descriptor and an action; stdout is open.
        assert_eq!(unsafe { libc::tcflow(1, libc::TCOOFF) }, 0);
        print!("tail");
        std::io::stdout().flush().expect("write the tail");
        std::process::exit(0);
    }

    /// macOS: a child that exits while its output is stopped waits in its
    /// exit while Kettle keeps the PTY slave for its unread output. When the
    /// timeout fires, teardown restarts output and closes that slave, so the
    /// child has finished exiting by the time `kettle exec` reports 124, not
    /// only once the Terminal is dropped afterwards.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_timed_out_child_stuck_on_stopped_output_is_gone_before_exec_reports() {
        struct FinishProbe<'a> {
            direct: DirectOutput<'a>,
            seen: Vec<u8>,
            pid_file: &'a Path,
            state_at_finish: Option<Option<String>>,
        }
        impl ExecOutput for FinishProbe<'_> {
            fn ready(&mut self) -> OutputResult<bool> {
                self.direct.ready()
            }
            fn start(&mut self, cols: u16, rows: u16) -> OutputResult<()> {
                self.direct.start(cols, rows)
            }
            fn output(&mut self, bytes: Vec<u8>) -> OutputResult<()> {
                self.seen.extend_from_slice(&bytes);
                self.direct.output(bytes)
            }
            fn title(&mut self, title: String) -> OutputResult<()> {
                self.direct.title(title)
            }
            fn finish(
                &mut self,
                code: i32,
                duration: Duration,
                mode: OutputFinish,
            ) -> OutputResult<()> {
                // `ps -p` prints nothing and exits 1 once no process has the
                // pid; `E` is a process still in its exit.
                let pid = std::fs::read_to_string(self.pid_file).expect("the child's pid");
                let probe = std::process::Command::new("ps")
                    .args(["-o", "stat=", "-p", pid.trim()])
                    .output()
                    .expect("run ps");
                let stat = String::from_utf8_lossy(&probe.stdout).trim().to_string();
                self.state_at_finish = Some((!stat.is_empty()).then_some(stat));
                self.direct.finish(code, duration, mode)
            }
        }
        let helper = std::env::current_exe().expect("resolve the unit-test binary");
        let directory = kettle_test_support::private_tempdir("kettle-stopped-output-");
        let pid_file = directory.path().join("pid");
        let opts = ExecOpts {
            argv: vec![
                "/usr/bin/env".into(),
                format!("KETTLE_STOPPED_PID_FILE={}", pid_file.display()),
                helper.to_string_lossy().into_owned(),
                "--exact".into(),
                STOPPED_OUTPUT_FIXTURE.into(),
                "--nocapture".into(),
                "--test-threads=1".into(),
            ],
            cols: 80,
            rows: 24,
            cwd: None,
            timeout: Some(Duration::from_secs(2)),
            mode: OutputMode::Raw,
            record: None,
            forward_stdin: false,
        };
        let mut sink = Vec::new();
        let mut output = FinishProbe {
            direct: DirectOutput::new(OutputMode::Raw, &mut sink),
            seen: Vec::new(),
            pid_file: &pid_file,
            state_at_finish: None,
        };
        let code = run_exec_engine(opts, &|| None, &mut output, None, false);
        let state = output
            .state_at_finish
            .clone()
            .expect("exec finished its output");
        assert_eq!(
            code,
            EXIT_TIMEOUT,
            "{:?}",
            String::from_utf8_lossy(&output.seen)
        );
        assert!(
            state.as_deref().is_none_or(|stat| !stat.contains('E')),
            "the child was still in its exit when exec reported: {state:?}"
        );
    }

    /// libtest matches `--exact` against a test's FULL path, so the fixture has
    /// to be named the way libtest names it. The integration helpers in
    /// `tests/exec.rs` sit at their crate root and get away with a bare name;
    /// this one is nested, and a filter that fails to match is silent — libtest
    /// runs nothing and exits 0, which reads as a passing child.
    #[cfg(windows)]
    const DESCENDANT_FIXTURE: &str = "exec::tests::windows_descendant_job_helper";

    /// Whether this test binary was re-executed to act as a fixture rather than
    /// run as part of an ordinary suite. Reading argv is race-free, unlike the
    /// environment-variable guard the integration fixtures use — those are set
    /// on a `Command` by their parent, which `run_exec_with` has no way to do.
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    fn invoked_as_fixture(name: &str) -> bool {
        let mut exact = false;
        let mut named = false;
        for arg in std::env::args().skip(1) {
            exact |= arg == "--exact";
            named |= arg == name;
        }
        exact && named
    }

    /// The child half of `timeout_terminates_a_windows_descendant_job`: own a
    /// grandchild, announce it, then block until Kettle's timeout ends the job.
    ///
    /// This test binary is its own fixture because re-executing it costs
    /// milliseconds. A slow-starting fixture such as `powershell.exe` can
    /// outlast the timeout under test on a loaded hosted runner, so the parent
    /// fires before the fixture names its descendant and the test proves
    /// nothing. A longer timeout only moves that race, because the fixture's
    /// setup and the deadline share one budget.
    #[cfg(windows)]
    #[test]
    fn windows_descendant_job_helper() {
        if !invoked_as_fixture(DESCENDANT_FIXTURE) {
            return;
        }
        let mut descendant = std::process::Command::new("ping.exe")
            .args(["-n", "30", "127.0.0.1"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn the descendant to be job-terminated");
        // Stdout is the whole channel back, so no temp path has to be agreed
        // on and no environment variable has to be mutated mid-suite.
        println!("DESCENDANT_PID {}", descendant.id());
        let _ = std::io::stdout().flush();
        // Kettle's timeout is what should end this. Waiting on the descendant
        // also bounds a stray manual invocation instead of hanging forever.
        let _ = descendant.wait();
    }

    #[cfg(windows)]
    #[test]
    fn timeout_terminates_a_windows_descendant_job() {
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
        };

        // The child binary contains THIS test too. If its filter ever stopped
        // matching, libtest would run the whole suite in the child, reach here,
        // and re-exec again. Refuse to be that child.
        if invoked_as_fixture(DESCENDANT_FIXTURE) {
            return;
        }

        let helper = std::env::current_exe().expect("resolve the unit-test binary");
        let opts = ExecOpts {
            argv: vec![
                helper.to_string_lossy().into_owned(),
                // `--exact` first, then the filter, matching the integration
                // fixtures in `tests/exec.rs`. libtest's parser does not care,
                // but one spelling across the repo is one thing to get right.
                "--exact".into(),
                DESCENDANT_FIXTURE.into(),
                "--nocapture".into(),
                "--test-threads=1".into(),
            ],
            cols: 80,
            rows: 24,
            cwd: None,
            // The fixture announces its descendant within milliseconds of
            // starting, so this budget is margin rather than a race.
            timeout: Some(Duration::from_secs(5)),
            mode: OutputMode::Raw,
            record: None,
            forward_stdin: false,
        };
        let mut sink = Vec::new();

        assert_eq!(run_exec_with(opts, &|| None, &mut sink), EXIT_TIMEOUT);
        let output = String::from_utf8_lossy(&sink);
        // Take only the leading digit run: PTY output continues past the
        // marker, and it carries CRLF plus whatever libtest prints afterwards.
        let pid: u32 = output
            .split("DESCENDANT_PID ")
            .nth(1)
            .map(|tail| {
                tail.trim_start()
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
            })
            .and_then(|digits| digits.parse().ok())
            .unwrap_or_else(|| {
                panic!("fixture must announce its descendant pid before timeout; output={output:?}")
            });
        // SAFETY: OpenProcess receives a recorded positive pid and only the
        // synchronization right. The returned handle is closed below.
        let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        if process.is_null() {
            return; // The process object was already fully reaped.
        }
        // SAFETY: OpenProcess returned this live synchronization handle,
        // which remains open for the duration of the wait.
        let exited = unsafe { WaitForSingleObject(process, 1000) } == WAIT_OBJECT_0;
        // SAFETY: OpenProcess transferred this handle to us; this is its only close.
        unsafe { CloseHandle(process) };
        assert!(exited, "Windows descendant {pid} survived Job termination");
    }

    #[cfg(any(unix, windows))]
    fn recorder_stop_case(name: &str, timeout: bool, stalled: bool) {
        // A subprocess captures the real stderr diagnostic without redirecting
        // process-global handles underneath parallel tests.
        if std::env::var("KETTLE_TEST_RECORDER_STOP").as_deref() != Ok(name) {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &format!("exec::tests::{name}"), "--nocapture"])
                .env("KETTLE_TEST_RECORDER_STOP", name)
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&result.stderr);
            assert!(
                result.status.success(),
                "fixture failed: {}\n{stderr}",
                String::from_utf8_lossy(&result.stdout)
            );
            assert_eq!(
                stderr.contains("finalization exceeded"),
                stalled,
                "{stderr}"
            );
            assert_eq!(stderr.contains("trace is incomplete"), stalled, "{stderr}");
            return;
        }

        let dir = kettle_test_support::private_tempdir("kettle-exec-recorder-stop-");
        let record = dir.path().join("stop.cast");
        let ready = dir.path().join("ready");
        #[cfg(unix)]
        let argv = vec![
            "sh".into(),
            "-c".into(),
            "printf recorded-before-stop; touch ready; exec sleep 30".into(),
        ];
        #[cfg(windows)]
        let argv = vec![
            "cmd.exe".into(),
            "/D".into(),
            "/S".into(),
            "/C".into(),
            "echo recorded-before-stop & type nul > ready & ping -n 30 127.0.0.1 >NUL".into(),
        ];
        let opts = ExecOpts {
            argv,
            cwd: Some(dir.path().to_path_buf()),
            record: Some(record.clone()),
            timeout: Some(Duration::from_secs(if timeout { 1 } else { 30 })),
            ..long_running_stop_test_opts(None)
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel = cancelled.clone();
        *RECORDED_TAIL.lock().unwrap() = Some(Vec::new());
        let trigger = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            // ConPTY renders the child's output on its own schedule, after
            // Kettle answers its startup cursor query, so `ready` can exist
            // before the marker reaches Kettle. A cancel waits for the
            // recorder to take it.
            let recorded = || timeout || recorded_output_contains(b"recorded-before-stop");
            while !ready.exists() || !recorded() {
                assert!(
                    Instant::now() < deadline,
                    "child did not announce readiness"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            if !timeout {
                cancel.store(true, Ordering::Release);
            }
        });
        let (entered_tx, entered_rx) = crossbeam_channel::bounded(1);
        let (release_tx, release_rx) = crossbeam_channel::bounded(1);
        let (code, output) = kettle_core::record::testing::with_test_final_flush_hook(
            move || {
                entered_tx.send(Instant::now()).unwrap();
                if stalled {
                    // The sender is dropped on assertion failure too.
                    let _ = release_rx.recv();
                } else {
                    std::thread::sleep(Duration::from_millis(100));
                }
            },
            || run_exec_capture_cancellable(opts, &cancelled),
        );
        let returned = Instant::now();
        trigger.join().unwrap();
        assert_eq!(
            code,
            if timeout {
                EXIT_TIMEOUT
            } else {
                EXIT_CANCELLED
            }
        );
        assert!(output.contains("recorded-before-stop"), "{output:?}");
        let entered = entered_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        let finishing = returned.saturating_duration_since(entered);
        if stalled {
            assert!(
                finishing >= RECORD_FINISH_TIMEOUT - Duration::from_millis(500),
                "writer was detached before receiving its grace: {finishing:?}"
            );
            assert!(
                finishing < RECORD_FINISH_TIMEOUT + Duration::from_millis(500),
                "stalled flush extended teardown past the grace: {finishing:?}"
            );
            release_tx.send(()).unwrap();
            // Only the deliberately detached case needs a cleanup wait.
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if let Ok(file) = std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&record)
                    && fs4::FileExt::try_lock(&file).is_ok()
                {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "released writer retained its lock"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        } else {
            let mut file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&record)
                .unwrap();
            fs4::FileExt::try_lock(&file).expect("capture returned with the cast still locked");
            let mut cast = String::new();
            std::io::Read::read_to_string(&mut file, &mut cast).unwrap();
            assert!(cast.ends_with('\n'), "final event must end in a newline");
            let lines: Vec<serde_json::Value> = cast
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            assert_eq!(lines[0]["version"], 2);
            assert!(
                lines.len() >= 2,
                "cast must contain an event after its header"
            );
            assert_eq!(lines.last().unwrap()[1], "o");
            assert!(lines.iter().skip(1).any(|event| {
                event[2]
                    .as_str()
                    .is_some_and(|text| text.contains("recorded-before-stop"))
            }));
        }
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn cancelled_capture_joins_delayed_recorder() {
        recorder_stop_case("cancelled_capture_joins_delayed_recorder", false, false);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn timeout_capture_joins_delayed_recorder() {
        recorder_stop_case("timeout_capture_joins_delayed_recorder", true, false);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn cancelled_capture_bounds_stalled_recorder() {
        recorder_stop_case("cancelled_capture_bounds_stalled_recorder", false, true);
    }

    #[test]
    fn cancellable_capture_kills_child_and_finishes_recorder_promptly() {
        let dir = kettle_test_support::private_tempdir("kettle-exec-cancel-");
        let record = dir.path().join("cancel.cast");
        #[cfg(unix)]
        let argv = vec![
            "sh".into(),
            "-c".into(),
            "printf started; exec sleep 300".into(),
        ];
        #[cfg(windows)]
        let argv = vec!["ping".into(), "-n".into(), "300".into(), "127.0.0.1".into()];
        let opts = ExecOpts {
            argv,
            cols: 80,
            rows: 24,
            cwd: None,
            timeout: Some(Duration::from_secs(600)),
            mode: OutputMode::StripAnsi,
            record: Some(record.clone()),
            forward_stdin: false,
        };
        let cancelled = std::sync::Arc::new(AtomicBool::new(false));
        let child_cancelled = cancelled.clone();
        let started = Instant::now();
        let worker = std::thread::spawn(move || {
            run_exec_capture_cancellable(opts, child_cancelled.as_ref())
        });
        std::thread::sleep(Duration::from_millis(150));
        cancelled.store(true, Ordering::Release);
        let (code, _output) = worker.join().unwrap();

        assert_eq!(code, EXIT_CANCELLED);
        // Far below the child's 300 s, so only a kill can finish this soon;
        // the margin is for a loaded runner, not a speed claim.
        assert!(started.elapsed() < Duration::from_secs(60));
        let cast = std::fs::read_to_string(&record).unwrap();
        assert!(
            cast.lines()
                .next()
                .is_some_and(|line| line.contains("\"version\":2"))
        );
    }

    #[test]
    fn exec_module_is_headless_no_ui_no_winit() {
        // Drift guard: the headless exec engine must NOT pull in the GUI. If a
        // future edit reaches for a `kettle_ui::` / `winit::` path, this fails —
        // "headless means headless". Scans for the `::` *usage* forms so the
        // module's own doc comment (which names the crates in prose) doesn't
        // trip it; `production_source` strips every test item so the assertions
        // cannot satisfy their own checks.
        let scan = super::production_source();
        assert!(
            !scan.contains("kettle_ui::"),
            "exec.rs must not use kettle_ui (headless)"
        );
        assert!(
            !scan.contains("winit::") && !scan.contains("use winit"),
            "exec.rs must not use winit (headless)"
        );
    }

    #[test]
    fn invalid_utf8_decoding_scales_linearly() {
        fn decode(size: usize) -> Duration {
            let bytes = vec![0xff; size];
            let mut carry = Vec::with_capacity(size);
            let mut out = String::with_capacity(size * 3);
            let started = Instant::now();
            push_utf8_streaming(&mut carry, &bytes, &mut out);
            let elapsed = started.elapsed();
            assert!(carry.is_empty());
            assert_eq!(out, "\u{FFFD}".repeat(size));
            elapsed
        }

        let small = (0..3).map(|_| decode(8 * 1024)).min().unwrap();
        let large = decode(512 * 1024);
        assert!(
            large <= small.saturating_mul(512) + Duration::from_millis(100),
            "64 times as much invalid input took {large:?}, versus {small:?}"
        );
    }

    #[test]
    fn json_start_event_is_emitted() {
        let mut o = Outputter::new(OutputMode::Json);
        let mut sink = Vec::new();
        o.start(&mut sink, 80, 24).unwrap();
        let s = String::from_utf8(sink).unwrap();
        assert!(s.contains("\"event\":\"start\""), "got: {s}");
        assert!(s.contains("\"cols\":80"));
    }

    /// The event types replaced `serde_json::Value` maps, whose keys then
    /// serialized in alphabetical order. Consumers may compare lines byte for
    /// byte, so every event must keep the bytes those maps produced, whatever
    /// order Kettle's JSON maps keep now.
    #[test]
    fn json_events_keep_the_bytes_of_the_value_maps_they_replaced() {
        fn line(value: serde_json::Value) -> String {
            let sorted: std::collections::BTreeMap<_, _> = value
                .as_object()
                .expect("an event is an object")
                .iter()
                .collect();
            format!("{}\n", serde_json::to_string(&sorted).unwrap())
        }

        let mut outputter = Outputter::new(OutputMode::Json);
        let mut sink = Vec::new();
        let mut expected = String::new();

        outputter.start(&mut sink, 120, 36).unwrap();
        expected += &line(serde_json::json!({"v":1,"event":"start","cols":120,"rows":36}));
        for text in [
            "plain",
            "quote \" backslash \\ slash /",
            "\u{1b}[31mred\u{1b}[0m\r\n\t\u{7}\u{0}",
            "é 中文 🦀 \u{FFFD} \u{2028}",
        ] {
            outputter.output(&mut sink, text.as_bytes()).unwrap();
            expected += &line(serde_json::json!({"v":1,"event":"output","data":text}));
            outputter.title(&mut sink, text).unwrap();
            expected += &line(serde_json::json!({"v":1,"event":"title","data":text}));
        }
        outputter.title(&mut sink, "").unwrap();
        expected += &line(serde_json::json!({"v":1,"event":"title","data":""}));

        // Invalid bytes become U+FFFD.
        outputter.output(&mut sink, b"a\xffb").unwrap();
        expected += &line(serde_json::json!({"v":1,"event":"output","data":"a\u{FFFD}b"}));
        // A codepoint split across reads is carried and joined.
        let euro = "€".as_bytes();
        outputter.output(&mut sink, &euro[..1]).unwrap();
        outputter
            .output(&mut sink, &[&euro[1..], b"!"].concat())
            .unwrap();
        expected += &line(serde_json::json!({"v":1,"event":"output","data":"€!"}));
        // A carried prefix that the next read does not complete is invalid,
        // even when that read is valid UTF-8 on its own.
        outputter.output(&mut sink, &euro[..1]).unwrap();
        outputter.output(&mut sink, b"abc").unwrap();
        expected += &line(serde_json::json!({"v":1,"event":"output","data":"\u{FFFD}abc"}));
        // A tail still carried at exit is flushed lossily before the exit event.
        outputter.output(&mut sink, &euro[..2]).unwrap();
        outputter
            .finish(&mut sink, 124, Duration::from_millis(1500))
            .unwrap();
        expected += &line(serde_json::json!({"v":1,"event":"output","data":"\u{FFFD}"}));
        expected += &line(serde_json::json!({"v":1,"event":"exit","code":124,"duration_ms":1500}));

        assert_eq!(String::from_utf8(sink).unwrap(), expected);
    }

    /// The Unix sink is an unbuffered descriptor, so every `write` call is a
    /// syscall and a point where a stop can cut a JSON line in half.
    #[test]
    fn each_json_event_reaches_stdout_in_one_write() {
        #[derive(Default)]
        struct CountingSink {
            writes: usize,
            bytes: Vec<u8>,
        }

        impl Write for CountingSink {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.writes += 1;
                self.bytes.extend_from_slice(bytes);
                Ok(bytes.len())
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let mut outputter = Outputter::new(OutputMode::Json);
        let mut sink = CountingSink::default();
        outputter.start(&mut sink, 80, 24).unwrap();
        assert_eq!(sink.writes, 1, "start");
        outputter
            .output(&mut sink, "x\u{1b}[0m\"".repeat(1024).as_bytes())
            .unwrap();
        assert_eq!(sink.writes, 2, "output");
        outputter.title(&mut sink, "title").unwrap();
        assert_eq!(sink.writes, 3, "title");
        outputter.output(&mut sink, &"€".as_bytes()[..1]).unwrap();
        assert_eq!(sink.writes, 3, "a partial codepoint writes nothing yet");
        outputter.finish(&mut sink, 0, Duration::ZERO).unwrap();
        assert_eq!(
            sink.writes, 4,
            "the carried tail and the exit event share one write"
        );
        assert_eq!(String::from_utf8(sink.bytes).unwrap().lines().count(), 5);
    }

    /// A pipe may accept only part of a write. The rest must follow, so an
    /// event is never left half written while the writer keeps running.
    #[test]
    fn a_json_event_is_completed_after_a_short_write() {
        struct ShortWrites(Vec<u8>);

        impl Write for ShortWrites {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                let taken = bytes.len().min(7);
                self.0.extend_from_slice(&bytes[..taken]);
                Ok(taken)
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let mut short = ShortWrites(Vec::new());
        let mut whole = Vec::new();
        for sink in [&mut short as &mut dyn Write, &mut whole] {
            let mut outputter = Outputter::new(OutputMode::Json);
            outputter.start(sink, 80, 24).unwrap();
            outputter
                .output(sink, "é \u{1b}[1m\"x\"".as_bytes())
                .unwrap();
            outputter.finish(sink, 0, Duration::ZERO).unwrap();
        }
        assert_eq!(short.0, whole);
    }

    struct ErrorSink {
        fail_write: bool,
        fail_flush: bool,
    }

    impl Write for ErrorSink {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if self.fail_write {
                Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "test write failure",
                ))
            } else {
                Ok(bytes.len())
            }
        }

        fn flush(&mut self) -> std::io::Result<()> {
            if self.fail_flush {
                Err(std::io::Error::new(
                    std::io::ErrorKind::StorageFull,
                    "test flush failure",
                ))
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn outputter_propagates_write_and_flush_failures() {
        for mode in [OutputMode::Raw, OutputMode::StripAnsi, OutputMode::Json] {
            let mut outputter = Outputter::new(mode);
            let mut sink = ErrorSink {
                fail_write: true,
                fail_flush: false,
            };
            assert_eq!(
                outputter.output(&mut sink, b"data").unwrap_err().kind(),
                std::io::ErrorKind::BrokenPipe
            );
        }

        let mut outputter = Outputter::new(OutputMode::Json);
        let mut sink = ErrorSink {
            fail_write: false,
            fail_flush: true,
        };
        assert_eq!(
            outputter
                .finish(&mut sink, 0, Duration::ZERO)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::StorageFull
        );
    }

    #[test]
    fn explicit_exec_cwd_validation_rejects_missing_paths_and_files() {
        let temp = tempfile::tempdir().unwrap();
        let missing = temp.path().join("missing");
        assert!(resolve_exec_cwd(Some(&missing)).is_err());

        let file = temp.path().join("file");
        std::fs::write(&file, b"not a directory").unwrap();
        assert!(resolve_exec_cwd(Some(&file)).is_err());
        assert_eq!(resolve_exec_cwd(Some(temp.path())).unwrap(), temp.path());
    }

    #[test]
    fn an_omitted_exec_cwd_resolves_to_the_current_directory() {
        let current = std::env::current_dir().unwrap();
        assert_eq!(
            resolve_exec_cwd(None).unwrap(),
            current,
            "the PTY backend would start a child with no directory in $HOME"
        );
    }

    /// The child stream must not travel through the process-global stdout
    /// buffer. Anything left there by a failed write is retried by the
    /// runtime's exit-time flush on the main thread, long after exec has
    /// chosen its exit code.
    #[cfg(unix)]
    #[test]
    fn exec_stdout_sink_is_a_private_descriptor() {
        use std::os::fd::AsRawFd as _;

        let sink = stdout_sink().expect("duplicate stdout");
        assert_ne!(
            sink.as_raw_fd(),
            1,
            "exec must own a duplicate, not descriptor 1 itself"
        );
    }

    /// The end-to-end guarantee — a broken stdout yields exit 74 rather than
    /// death by SIGPIPE — belongs to
    /// `exec_reports_a_broken_stdout_and_reaps_the_child` in `tests/exec.rs`,
    /// which runs Kettle as its own process. It cannot be proven from here:
    /// showing that SIG_DFL becomes SIG_IGN means making SIGPIPE briefly fatal
    /// process-wide, which would kill unrelated parallel tests that write to
    /// pipes. What is safe to pin is the direction: the commitment must never
    /// leave the signal fatal.
    #[cfg(unix)]
    #[test]
    fn committing_an_output_failure_exit_never_leaves_sigpipe_fatal() {
        crate::ignore_sigpipe();

        // SAFETY: a null `act` queries the disposition without changing it, so
        // this observes process state that other tests share but never mutates
        // it. `oldact` is fully initialized by the call.
        let disposition = unsafe {
            let mut current: libc::sigaction = std::mem::zeroed();
            assert_eq!(
                libc::sigaction(libc::SIGPIPE, std::ptr::null(), &mut current),
                0,
                "querying the SIGPIPE disposition must succeed"
            );
            current.sa_sigaction
        };
        assert_eq!(
            disposition,
            libc::SIG_IGN,
            "a committed output failure must leave SIGPIPE ignored"
        );
    }

    /// A setup that could not make this process a child subreaper leaves
    /// escaped descendants out of reach, so teardown is not verified.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_failed_adoption_setup_leaves_teardown_unverified() {
        let failed = Err("the kernel refused".to_string());
        let deadline = Instant::now() + Duration::from_secs(1);
        assert!(!linux_kill_adopted_as(Some(&failed), None, deadline));
        // The MCP server never adopts; its teardown is the session's alone.
        assert!(linux_kill_adopted_as(None, None, deadline));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_expired_adopted_scan_leaves_teardown_unverified() {
        assert!(!linux_kill_adopted_as(Some(&Ok(())), None, Instant::now(),));
    }

    /// A process whose main thread exited is a zombie by its stat line while
    /// another thread still runs, and could still fork. It has not exited.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_process_whose_main_thread_exited_is_still_running() {
        // pthread_exit from Python's main thread ends only that thread; the
        // other one sleeps on (and then waits forever for the GIL).
        let script = "import ctypes, threading, time\n\
                      threading.Thread(target=time.sleep, args=(60,)).start()\n\
                      ctypes.CDLL(None).pthread_exit(None)\n";
        let Ok(mut child) = std::process::Command::new("python3")
            .args(["-c", script])
            .spawn()
        else {
            eprintln!("skipped: python3 is not available");
            return;
        };
        let pid = child.id();
        let deadline = Instant::now() + Duration::from_secs(20);
        let identity = loop {
            let stat = LinuxProcessStat::read(pid).unwrap().unwrap();
            if stat.state == b'Z' {
                break stat.identity;
            }
            assert!(Instant::now() < deadline, "the main thread never exited");
            std::thread::sleep(Duration::from_millis(10));
        };
        let handle = LinuxPidHandle::open(identity).unwrap().unwrap();
        let running = !handle.exited_or_gone().unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(
            running,
            "a zombie main thread was taken for the whole process"
        );
        assert!(handle.exited_or_gone().unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn canonical_eof_survives_an_intervening_terminal_reply() {
        let mut opts = opts_for(
            vec![
                "sh".into(),
                "-c".into(),
                "cat >/dev/null; printf EOF_SEEN".into(),
            ],
            None,
        );
        opts.timeout = Some(Duration::from_secs(2));
        let mut bytes = Vec::new();
        let mut output = DirectOutput::new(OutputMode::Raw, &mut bytes);
        let code = run_exec_engine_with_recording_poll(
            opts,
            &|| None,
            &mut output,
            None,
            false,
            poll_recording_finish,
            |mut stdin, replies, gate, events, done| {
                assert_eq!(stdin.try_write(b"payload").unwrap(), 7);
                assert_eq!(stdin.try_signal_eof().unwrap(), PtyEofProgress::Pending);
                assert_eq!(stdin.try_write(b"\x1b[0n").unwrap(), 4);
                let deadline = Instant::now() + Duration::from_secs(1);
                while stdin.try_signal_eof().unwrap() == PtyEofProgress::Pending {
                    assert!(Instant::now() < deadline);
                }
                spawn_pty_writer_arbiter(stdin, replies, gate, events, done)
            },
        );
        assert_eq!(
            code, 0,
            "child must observe EOF after the reply; output={bytes:?}"
        );
        assert!(String::from_utf8_lossy(&bytes).contains("EOF_SEEN"));
    }

    #[test]
    fn final_write_grace_preserves_worker_failure() {
        struct FailsOnFinish;
        impl Write for FailsOnFinish {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                if bytes.windows(b"exit".len()).any(|part| part == b"exit") {
                    Err(std::io::Error::new(
                        std::io::ErrorKind::BrokenPipe,
                        "final write failed",
                    ))
                } else {
                    Ok(bytes.len())
                }
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut output = WorkerOutput::spawn(OutputMode::Json, FailsOnFinish).unwrap();
        let (result, delivered) =
            output.queue_final_write(EXIT_TIMEOUT, Duration::ZERO, Duration::from_secs(5));
        assert!(
            result.is_err(),
            "final-write worker error must reach the lifecycle"
        );
        assert!(!delivered);
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("final write failed")
        );
        #[cfg(unix)]
        for cancel in [false, true] {
            let cancelled = AtomicBool::new(cancel);
            let mut opts = long_running_stop_test_opts(Some(Duration::ZERO));
            opts.mode = OutputMode::Json;
            let mut output = WorkerOutput::spawn(OutputMode::Json, FailsOnFinish).unwrap();
            let code = run_exec_engine(opts, &|| None, &mut output, Some(&cancelled), false);
            if code == EXIT_INTERNAL {
                eprintln!("skipping final-write lifecycle check: PTY or teardown unavailable");
                continue;
            }
            assert_eq!(
                code, EXIT_OUTPUT_DELIVERY,
                "final-write failure must override the stop status"
            );
        }
    }

    #[test]
    fn linux_stat_accepts_non_utf8_names_before_ascii_fields() {
        for (pid, session) in [(42, 77), (9999, 1234)] {
            let mut stat = format!("{pid} (worker ").into_bytes();
            stat.extend_from_slice(b"\xff ) name) S 1 2 ");
            stat.extend_from_slice(
                format!("{session} 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 999 20").as_bytes(),
            );
            assert_eq!(
                linux_stat_fields(&stat).ok(),
                Some((b'S', session, 999)),
                "valid non-UTF-8 names must not invalidate owned or unrelated process identities"
            );
        }
    }

    #[test]
    fn excessive_exec_geometry_is_rejected_before_startup() {
        for (cols, rows) in [(4097, 1), (1, 4097), (513, 512), (u16::MAX, u16::MAX)] {
            let mut opts = opts_for(vec!["kettle-no-such-binary-geometry".into()], None);
            opts.cols = cols;
            opts.rows = rows;
            let (code, message) = run_exec_capture(opts);
            assert_eq!(code, EXIT_INTERNAL);
            assert!(
                message.contains("terminal geometry exceeds"),
                "geometry must be rejected before PTY creation: {message}"
            );
        }
    }

    fn active_fork_fixture_allowed(exact: bool, opt_in: bool) -> bool {
        exact && opt_in
    }

    #[test]
    fn ordinary_exact_selection_does_not_admit_fork_fixtures() {
        assert!(
            !active_fork_fixture_allowed(true, false),
            "ordinary --exact selection must not start fork fixtures"
        );
        assert!(!active_fork_fixture_allowed(false, true));
        assert!(active_fork_fixture_allowed(true, true));
    }

    fn exited_before_cleanup(exited: impl Fn() -> bool, cleanup: impl FnOnce()) -> bool {
        let observed = exited();
        if !observed {
            cleanup();
        }
        observed
    }

    #[test]
    fn fallback_cleanup_cannot_hide_a_teardown_failure() {
        let exited = std::cell::Cell::new(false);
        let observed = exited_before_cleanup(|| exited.get(), || exited.set(true));
        assert!(
            !observed,
            "fallback cleanup must not count as successful teardown"
        );
        assert!(exited.get(), "fallback must still clean up the fixture");
    }
}
