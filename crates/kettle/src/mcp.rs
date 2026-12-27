//! `kettle mcp`: a bounded Model Context Protocol server over stdio.
//!
//! **Dual-era.** MCP 2026-07-28 removed the `initialize` handshake from the
//! protocol core — not just from the HTTP transport — so a client on that
//! revision sends no handshake at all and carries its version, identity and
//! capabilities in each request's `_meta`. A server that only speaks the
//! handshake is "legacy" in that revision's terms, and its compatibility
//! matrix scores modern-client-to-legacy-server as *Fails*. This server
//! therefore answers both: a request carrying `_meta` protocol fields is
//! served statelessly, an `initialize` selects legacy semantics, and
//! `server/discover` answers either way because it is also the stdio probe a
//! dual-era client uses to tell the two apart.
//!
//! MCP uses one JSON-RPC 2.0 object per UTF-8 line. Stdout is exclusively the
//! protocol channel; diagnostics remain on stderr. Tool calls run on a bounded
//! worker pool so one PTY command cannot block ping, cancellation, or unrelated
//! control reads.

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::mcp_tools::ToolSelection;

/// The "modern" revision: no handshake, every request self-describing.
const MCP_MODERN_VERSION: &str = "2026-07-28";
/// Newest handshake-based ("legacy") revision this server negotiates.
const MCP_PROTOCOL_VERSION: &str = "2025-11-25";
const MCP_COMPAT_VERSION: &str = "2025-06-18";
/// Advertised newest-first, which is the order a client picking from
/// `supported` should prefer.
const MCP_SUPPORTED_VERSIONS: [&str; 3] =
    [MCP_MODERN_VERSION, MCP_PROTOCOL_VERSION, MCP_COMPAT_VERSION];
/// How long a modern client may reuse a result that never changes while this
/// server runs and is the same for every caller, so is also `public`: every
/// `tools/list`, and the full server's `server/discover`.
const STATIC_RESULT_TTL_MS: u64 = 3_600_000;

/// `_meta` keys a modern request carries. The prefix is reserved for MCP, and
/// the two marked required in the specification are required here: a request
/// missing either is malformed, not a request to guess about.
const META_PROTOCOL_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const META_CLIENT_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
const META_SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";
const MAX_MCP_REQUEST_BYTES: usize = 1024 * 1024;
const MAX_MCP_RESPONSE_BYTES: usize = 768 * 1024;
// A 1 MiB line can pack roughly a million `[`/`{` characters, so byte size
// alone does not bound parser recursion depth. `serde_json`'s parser refuses
// to recurse past 128 levels unless its opt-in `unbounded_depth` feature is
// on, and Cargo feature unification elsewhere in the workspace could turn that
// on silently. Reject over-nested input before `serde_json::from_str`, so the
// recursion bound does not depend on how `serde_json` is compiled.
const MAX_JSON_NESTING_DEPTH: u32 = 64;
const TOOL_WORKERS: usize = 4;
const TOOL_QUEUE_CAPACITY: usize = 16;
// -32002 is what the legacy revisions used here. 2026-07-28 forbids emitting
// it (it meant "resource not found" there, and is replaced by -32602), so it
// is reachable only on the legacy path, where a legacy client understands it.
const SERVER_NOT_INITIALIZED: i64 = -32002;
const SERVER_BUSY: i64 = -32003;
/// `UnsupportedProtocolVersionError`. Spec-defined; the -32020..=-32099 range
/// belongs to the specification and must be used only with its meanings.
const UNSUPPORTED_PROTOCOL_VERSION: i64 = -32022;
const INVALID_PARAMS: i64 = -32602;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lifecycle {
    Uninitialized,
    Initializing,
    Ready,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InitializeParams {
    protocol_version: String,
    #[allow(dead_code)]
    capabilities: serde_json::Map<String, Value>,
    #[allow(dead_code)]
    client_info: ClientInfo,
}

#[derive(Debug, Deserialize)]
struct ClientInfo {
    #[allow(dead_code)]
    name: String,
    #[allow(dead_code)]
    version: String,
}

struct ToolJob {
    id: Value,
    key: String,
    params: Value,
    selection: ToolSelection,
    cancelled: Arc<AtomicBool>,
    /// Which era asked. Carried on the job because the worker builds the
    /// response and the era is not recoverable from the tool result.
    modern: bool,
}

type Pending = Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>;

/// How long the server will wait on a peer that has stopped reading its
/// stdout, before giving up on delivering anything more.
///
/// Everything downstream of a jammed stdout blocks: the writer thread blocks in
/// `write`, the bounded response channel fills behind it, the tool workers
/// block sending their results, and the reader loop blocks the moment it needs
/// to send anything at all. That last one is the sharp end — a server that
/// cannot read stdin cannot receive the `notifications/cancelled` that would
/// free it, so the jam becomes permanent.
///
/// A client that has stopped reading is not coming back within any useful
/// horizon; it has crashed, or it closed stdin to signal shutdown and stopped
/// caring. So these waits are bounded and the server exits, rather than
/// remaining as a process nothing can talk to and nothing will reap.
///
/// Shortened under `cfg(test)` so the fixtures exercise the mechanism without
/// spending the real budget in wall clock. The production value itself is
/// asserted by `the_production_stall_limit_is_the_documented_one`.
#[cfg(not(test))]
const STDOUT_STALL_LIMIT: Duration = PRODUCTION_STDOUT_STALL_LIMIT;
/// The stall limit release builds use.
const PRODUCTION_STDOUT_STALL_LIMIT: Duration = Duration::from_secs(30);
#[cfg(test)]
const STDOUT_STALL_LIMIT: Duration = Duration::from_millis(400);

/// How long shutdown waits, once nothing more can be delivered, for the tools
/// it cancelled to stop: well beyond what `kettle_run` takes to end its
/// process tree.
const CANCELLED_TOOL_TEARDOWN_LIMIT: Duration = Duration::from_secs(10);

/// What the writer thread is doing, so a stalled PEER can be told apart from
/// busy WORK.
///
/// A wall-clock budget cannot tell them apart. A healthy `kettle_run` may run
/// for up to 600 seconds (`timeout_s`), so a shorter shutdown budget would kill
/// it, lose the agent's build output, and blame stdout while stdout is being
/// read. That is worse than a hang.
///
/// Track both accepted writes and, on Linux pipes, reads that free bytes before
/// an entire pipe-buffer slot becomes writable. A busy worker waits as long as
/// it needs to, while a pipe with no delivery progress is still caught.
#[derive(Default)]
struct WriterProgress {
    /// Set while `write_message` has been entered and has not returned.
    in_write: AtomicBool,
    /// Incremented for accepted bytes, observed pipe reads, or message completion.
    completed: AtomicU64,
    failure: Mutex<Option<String>>,
}

#[cfg(unix)]
struct PipeMode {
    file: std::fs::File,
    flags: libc::c_int,
}

#[cfg(unix)]
impl PipeMode {
    fn nonblocking(file: &std::fs::File) -> std::io::Result<Option<Self>> {
        use std::os::fd::AsRawFd as _;
        use std::os::unix::fs::FileTypeExt as _;

        if !file.metadata()?.file_type().is_fifo() {
            return Ok(None);
        }
        let file = file.try_clone()?;
        // SAFETY: file owns a live descriptor; F_GETFL takes no extra argument.
        let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFL) };
        if flags == -1 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: F_SETFL takes integer flags on this live descriptor.
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Some(Self { file, flags }))
    }
}

#[cfg(unix)]
impl Drop for PipeMode {
    fn drop(&mut self) {
        use std::os::fd::AsRawFd as _;
        // Duplicates share status flags. Restore them on the lifecycle thread,
        // even when shutdown abandons the protocol writer.
        // SAFETY: this retained descriptor still owns the pipe description.
        if unsafe { libc::fcntl(self.file.as_raw_fd(), libc::F_SETFL, self.flags) } == -1 {
            log::warn!(
                "MCP: could not restore stdout flags: {}",
                std::io::Error::last_os_error()
            );
        }
    }
}

#[cfg(unix)]
struct PipeOutput {
    file: std::fs::File,
    is_pipe: bool,
    progress: Arc<WriterProgress>,
}

#[cfg(unix)]
impl PipeOutput {
    fn pending_bytes(&self) -> std::io::Result<Option<usize>> {
        #[cfg(target_os = "linux")]
        if self.is_pipe {
            use std::os::fd::AsRawFd as _;
            let mut pending: libc::c_int = 0;
            // SAFETY: FIONREAD writes one integer; file owns the live pipe fd.
            if unsafe { libc::ioctl(self.file.as_raw_fd(), libc::FIONREAD, &mut pending) } == -1 {
                return Err(std::io::Error::last_os_error());
            }
            return Ok(Some(pending.max(0) as usize));
        }
        Ok(None)
    }
}

#[cfg(unix)]
impl Write for PipeOutput {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let mut pending = self.pending_bytes()?;
        loop {
            match self.file.write(bytes) {
                Err(error) if self.is_pipe && error.kind() == std::io::ErrorKind::WouldBlock => {
                    // Writes up to PIPE_BUF are atomic: a small read may
                    // leave room for one byte but not the pending chunk.
                    if bytes.len() > 1 {
                        match self.file.write(&bytes[..1]) {
                            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                            result => return result,
                        }
                    }
                    std::thread::sleep(Duration::from_millis(10));
                    let now = self.pending_bytes()?;
                    if let (Some(before), Some(after)) = (pending, now)
                        && after < before
                    {
                        // Linux can withhold writable readiness until a whole
                        // page drains, even while the peer keeps reading it.
                        self.progress
                            .completed
                            .fetch_add((before - after) as u64, Ordering::Release);
                    }
                    pending = now;
                }
                result => return result,
            }
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

fn stdout_stall_detector(progress: &WriterProgress, limit: Duration) -> impl FnMut() -> bool + '_ {
    let mut seen = progress.completed.load(Ordering::Relaxed);
    let mut since = Instant::now();
    move || {
        if progress
            .failure
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
        {
            return true;
        }
        let completed = progress.completed.load(Ordering::Relaxed);
        if completed != seen || !progress.in_write.load(Ordering::Relaxed) {
            // Progress, or nothing in flight: the peer is not the problem.
            seen = completed;
            since = Instant::now();
            false
        } else {
            since.elapsed() >= limit
        }
    }
}

/// Wait until `done()`, giving up only if delivery makes no progress for `limit`.
///
/// Returns `true` when `done()` became true, `false` when the writer stalled.
/// An idle writer — no write in flight — never stalls this, however long the
/// wait, because nothing is blocked on the peer.
fn wait_unless_stdout_stalled(
    progress: &WriterProgress,
    limit: Duration,
    mut done: impl FnMut() -> bool,
) -> bool {
    let mut stalled = stdout_stall_detector(progress, limit);
    loop {
        if done() {
            return true;
        }
        if stalled() {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Run the stdio MCP server loop until stdin closes. Returns zero on clean EOF.
pub fn run_mcp(selection: ToolSelection) -> i32 {
    let _signals = match crate::mcp_display::shutdown_signals() {
        Ok(signals) => signals,
        Err(error) => {
            eprintln!("kettle mcp: cannot watch session termination: {error}");
            crate::mcp_display::close_session();
            return 1;
        }
    };
    let stdin = std::io::BufReader::new(std::io::stdin());
    let output = match crate::exec::stdout_sink() {
        Ok(output) => output,
        Err(error) => {
            eprintln!("kettle mcp: cannot prepare stdout: {error}");
            crate::mcp_display::close_session();
            return 1;
        }
    };
    #[cfg(unix)]
    let status = run_mcp_with_file(stdin, output, selection);
    #[cfg(not(unix))]
    let status = run_mcp_with(stdin, output, selection);
    crate::mcp_display::close_session();
    status
}

#[cfg(unix)]
fn run_mcp_with_file(
    input: impl BufRead + Send + 'static,
    output: std::fs::File,
    selection: ToolSelection,
) -> i32 {
    let mode = match PipeMode::nonblocking(&output) {
        Ok(mode) => mode,
        Err(error) => {
            eprintln!("kettle mcp: cannot prepare stdout pipe: {error}");
            return 1;
        }
    };
    let progress = Arc::new(WriterProgress::default());
    let output = PipeOutput {
        file: output,
        is_pipe: mode.is_some(),
        progress: progress.clone(),
    };
    let status = run_mcp_with_progress(input, output, selection, progress);
    drop(mode);
    status
}

/// The server proper, over any transport.
///
/// `run_mcp` supplies the real stdio. Taking them as parameters is what makes
/// the stall behaviour above testable at all: the failure only appears when the
/// peer stops reading, and the process's real stdout cannot be made to do that
/// from inside a test.
#[cfg(any(test, not(unix)))]
pub fn run_mcp_with(
    input: impl BufRead + Send + 'static,
    output: impl Write + Send + 'static,
    selection: ToolSelection,
) -> i32 {
    run_mcp_with_progress(input, output, selection, Arc::default())
}

fn run_mcp_with_progress(
    mut input: impl BufRead + Send + 'static,
    output: impl Write + Send + 'static,
    selection: ToolSelection,
    progress: Arc<WriterProgress>,
) -> i32 {
    let (input_tx, input_rx) = crossbeam_channel::bounded(1);
    if let Err(error) = std::thread::Builder::new()
        .name("kettle-mcp-reader".into())
        .spawn(move || {
            loop {
                let line = read_capped_line(&mut input);
                let finished = !matches!(&line, Ok(Some(_)));
                if input_tx.send(line).is_err() || finished {
                    break;
                }
            }
        })
    {
        eprintln!("kettle mcp: cannot spawn protocol reader: {error}");
        return 1;
    }

    let (responses_tx, responses_rx) =
        crossbeam_channel::bounded::<Value>(TOOL_QUEUE_CAPACITY + TOOL_WORKERS + 8);
    let writer_progress = progress.clone();
    let writer = match std::thread::Builder::new()
        .name("kettle-mcp-writer".into())
        .spawn(move || {
            if let Err(error) = crate::exec::block_sigpipe_for_current_thread() {
                *writer_progress
                    .failure
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(error.to_string());
                return;
            }
            let mut output = output;
            while let Ok(message) = responses_rx.recv() {
                writer_progress.in_write.store(true, Ordering::Release);
                let wrote = write_message_progress(&mut output, &message, |bytes| {
                    writer_progress
                        .completed
                        .fetch_add(bytes as u64, Ordering::Release);
                });
                if let Err(error) = &wrote {
                    crate::exec::consume_pending_sigpipe(error);
                    *writer_progress
                        .failure
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) =
                        Some(error.to_string());
                }
                writer_progress.in_write.store(false, Ordering::Release);
                writer_progress.completed.fetch_add(1, Ordering::Release);
                if wrote.is_err() {
                    break;
                }
            }
        }) {
        Ok(writer) => writer,
        Err(error) => {
            eprintln!("kettle mcp: cannot spawn protocol writer: {error}");
            return 1;
        }
    };

    let responses_tx = Responder::new(responses_tx);
    let (jobs_tx, jobs_rx) = crossbeam_channel::bounded::<ToolJob>(TOOL_QUEUE_CAPACITY);
    let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
    let mut workers = Vec::with_capacity(TOOL_WORKERS);
    for index in 0..TOOL_WORKERS {
        let jobs = jobs_rx.clone();
        let responses = responses_tx.clone();
        let pending = pending.clone();
        if let Ok(worker) = std::thread::Builder::new()
            .name(format!("kettle-mcp-tool-{index}"))
            .spawn(move || tool_worker(jobs, responses, pending))
        {
            workers.push(worker);
        }
    }
    if workers.is_empty() {
        eprintln!("kettle mcp: cannot spawn any tool workers");
        drop(responses_tx);
        let _ = writer.join();
        return 1;
    }

    let mut lifecycle = Lifecycle::Uninitialized;
    let mut stdout_stalled = stdout_stall_detector(&progress, STDOUT_STALL_LIMIT);
    let mut stalled = false;
    let mut input_failed = false;
    loop {
        if responses_tx.peer_gone() || stdout_stalled() {
            stalled = true;
            break;
        }
        let read = match input_rx.recv_timeout(Duration::from_millis(10)) {
            Ok(read) => read,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
        };
        let line = match read {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(ReadLineError::TooLarge) => {
                respond(
                    &responses_tx,
                    error_response(Value::Null, -32700, "JSON-RPC line exceeds 1 MiB"),
                );
                break;
            }
            Err(ReadLineError::Io(error)) => {
                eprintln!("kettle mcp: stdin read failed: {error}");
                input_failed = true;
                break;
            }
        };
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let text = match std::str::from_utf8(&line) {
            Ok(text) => text.trim(),
            Err(error) => {
                respond(
                    &responses_tx,
                    error_response(Value::Null, -32700, &format!("invalid UTF-8: {error}")),
                );
                continue;
            }
        };
        if json_nesting_too_deep(text, MAX_JSON_NESTING_DEPTH) {
            respond(
                &responses_tx,
                error_response(
                    Value::Null,
                    -32700,
                    &format!("JSON nesting exceeds {MAX_JSON_NESTING_DEPTH} levels"),
                ),
            );
            continue;
        }
        let message: Value = match serde_json::from_str(text) {
            Ok(message) => message,
            Err(error) => {
                respond(
                    &responses_tx,
                    error_response(Value::Null, -32700, &format!("parse error: {error}")),
                );
                continue;
            }
        };
        dispatch_message(
            message,
            selection,
            &mut lifecycle,
            &jobs_tx,
            &responses_tx,
            &pending,
        );
        if responses_tx.peer_gone() {
            // Nothing further can be delivered, so there is nothing to be
            // gained by parsing more of stdin. Go to shutdown.
            break;
        }
    }
    // EOF is an orderly stdio shutdown. Drain already-accepted jobs so clients
    // that write a request batch and close stdin still receive every response —
    // a `kettle_run` with a five-minute `timeout_s` is entitled to its five
    // minutes, and this is the documented contract.
    //
    // Waiting is bounded only by the writer being STUCK, never by a clock. A
    // peer that stopped reading blocks the writer inside `write`, which fills
    // the response channel, which blocks every worker mid-`send`; joining them
    // then never returns, `drop(responses_tx)` below is unreachable, and the
    // process stays alive holding a terminal until something kills it.
    // `wait_unless_stdout_stalled` tells that apart from a worker that is
    // simply busy, which a fixed time budget would kill.
    drop(jobs_tx);
    stalled |= responses_tx.peer_gone();
    let mut workers = workers.into_iter();
    let mut unjoined = Vec::new();
    for worker in workers.by_ref() {
        // `JoinHandle` has no timed join, so watch `is_finished` instead.
        if !stalled
            && !wait_unless_stdout_stalled(&progress, STDOUT_STALL_LIMIT, || worker.is_finished())
        {
            stalled = true;
        }
        if stalled {
            unjoined.push(worker);
            break;
        }
        let _ = worker.join();
    }
    unjoined.extend(workers);
    drop(responses_tx);
    if !stalled {
        // The workers are done and the channel is closed, so the writer is
        // finishing its queue. It can still be parked in a write here. With few
        // enough responses in flight the channel never fills, so nothing
        // upstream notices, and a plain join would hang forever.
        stalled =
            !wait_unless_stdout_stalled(&progress, STDOUT_STALL_LIMIT, || writer.is_finished());
    }
    if stalled {
        // Stalled or failed, nothing more reaches the client, and the process
        // is about to exit under the tools still running. Exiting skips
        // `kettle_run`'s teardown, so a child that ignores SIGHUP would outlive
        // us; cancel them as `notifications/cancelled` would, and let them stop.
        stop_abandoned_tools(&pending, &unjoined, CANCELLED_TOOL_TEARDOWN_LIMIT);
    }
    if let Some(error) = progress
        .failure
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
    {
        eprintln!("kettle mcp: stdout write failed: {error}");
        return 1;
    }
    if stalled {
        eprintln!(
            "kettle mcp: stdout has not been read for {:?}; exiting with responses undelivered",
            STDOUT_STALL_LIMIT
        );
        // Deliberately not joining the writer: it is inside a blocking write to
        // a pipe with no reader, and joining it is the hang this exists to
        // avoid. Leaving the process is what closes that handle.
        return 1;
    }
    let _ = writer.join();
    i32::from(input_failed)
}

/// Cancel every pending tool call and wait up to `limit` for `workers` to
/// finish.
fn stop_abandoned_tools(
    pending: &Pending,
    workers: &[std::thread::JoinHandle<()>],
    limit: Duration,
) {
    for cancelled in pending
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .values()
    {
        cancelled.store(true, Ordering::Release);
    }
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline && !workers.iter().all(std::thread::JoinHandle::is_finished) {
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The protocol output channel, plus the one-way latch that records the peer
/// has stopped reading.
///
/// A plain `send` on the bounded response channel blocks once the writer is
/// stuck in a `write` to a stdout nobody is draining. Blocking there is worse
/// than dropping the message: the caller is either a tool worker, which then
/// never returns to the pool, or the reader loop, which then stops reading
/// stdin — and the `notifications/cancelled` that would free everything
/// arrives on stdin. The loop deadlocks itself precisely when the client is
/// trying to get its attention.
///
/// The latch is what makes the total cost bounded rather than per-message. A
/// timeout on any one send is proof the peer is not reading, and there is no
/// second opinion to be had: every later send would wait the same full
/// deadline and then drop the message anyway. Sixty queued responses would
/// have cost sixty times the limit. After the first, they cost nothing.
#[derive(Clone)]
struct Responder {
    tx: crossbeam_channel::Sender<Value>,
    peer_gone: Arc<AtomicBool>,
}

impl Responder {
    fn new(tx: crossbeam_channel::Sender<Value>) -> Self {
        Self {
            tx,
            peer_gone: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Has a send already proved the peer is not reading?
    fn peer_gone(&self) -> bool {
        self.peer_gone.load(Ordering::Relaxed)
    }
}

/// Hand a protocol message to the writer, giving up if it cannot be accepted.
///
/// The message is lost when the deadline expires, which is honest about the
/// situation: nothing written after this point reaches the peer either.
fn respond(responses: &Responder, message: Value) {
    if responses.peer_gone() {
        return;
    }
    if responses
        .tx
        .send_timeout(message, STDOUT_STALL_LIMIT)
        .is_err()
    {
        responses.peer_gone.store(true, Ordering::Relaxed);
    }
}

/// What `server/discover` reports. Identity, the versions a client may pick
/// from, and the capabilities it can use — in one round trip, so a client does
/// not have to probe with `tools/list` to find out what is here.
fn discover_result(selection: ToolSelection) -> Value {
    // The instructions depend on where this server runs, so the result is
    // this session's alone and is never reused.
    json!({
        "supportedVersions": MCP_SUPPORTED_VERSIONS,
        "capabilities": {"tools": {}},
        "ttlMs": 0,
        "cacheScope": "private",
        "instructions": instructions(selection),
    })
}

/// Where this server runs, for what its instructions say. `kettle_show`
/// itself still finds its Kettle the strict way, whatever this says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Placement {
    /// In a Kettle pane: display discovery finds a Kettle that serves
    /// agent previews or control, one this process descends from or a live
    /// one `KETTLE_PID` names; or `TERM_PROGRAM` says Kettle.
    Inside,
    /// In tmux inside a Kettle pane, which only a live `KETTLE_PID` naming
    /// such a Kettle shows: tmux sets its own `TERM_PROGRAM`, and its server
    /// is no descendant. A Kettle serving neither is not found, and its
    /// panes are told what any place outside Kettle is.
    InsideTmux,
    /// Anywhere else.
    Outside,
}

/// Where a server whose environment `env` reads runs; `kettle` says
/// whether display discovery found a Kettle it runs in.
fn placement(env: impl Fn(&str) -> Option<String>, kettle: impl FnOnce() -> bool) -> Placement {
    let tmux = env("TMUX").is_some_and(|value| !value.is_empty());
    let inside = kettle() || env("TERM_PROGRAM").as_deref() == Some("kettle");
    match (inside, tmux) {
        (true, false) => Placement::Inside,
        (true, true) => Placement::InsideTmux,
        (false, _) => Placement::Outside,
    }
}

/// What a model inside Kettle is told about `kettle_show`, in the words of
/// the plan's Appendix A for what ships today.
const SHOW_INSIDE: &str = "Use kettle_show to send the user images and rendered diagrams in \
    this Kettle session. A supported interactive chat shows an inline card under the call; the \
    media shelf keeps the item, and clicking opens the viewer or preview lane. Call it after \
    writing or editing a Mermaid file or making an image/video the user should see, using its \
    absolute path. When your reply contains a useful Mermaid diagram, pass its source in \
    mermaid and keep the text source in your reply. Skip trivial diagrams and passing-test \
    videos that need no inspection. Reuse key to update an item. A successful display does not mean you have seen \
    the media. If it is unavailable, outside Kettle, busy or needs a restart, tell the user \
    once and do not retry. If a result says no card shows, say so once; do not retry or change anything. \
    Never change Kettle configuration or install software yourself.";

/// What a model with the full server is told about reading video, which it
/// has wherever it runs: Appendix A's words for `kettle_video_frames`.
const FRAMES: &str = "To inspect a video or animation, use kettle_video_frames; the video \
    cannot be read as images by Read or view_image. Narrow start_s and end_s around the \
    failure time, or use at_s for one frame. The returned contact sheet is what you have \
    seen, not the entire video. Do not request the same window twice. Never run mpv or timg \
    in a shell tool. Showing media to the user and reading frames for yourself are separate \
    operations with separate permissions.";

/// What one in tmux inside Kettle is told besides.
const SHOW_TMUX: &str = " This session runs in tmux, where Kettle cannot verify the pane: \
    media goes to the pane tmux was started from, marked as from an unverified sender, or is \
    refused; if it is refused, tell the user once.";

/// What a model outside Kettle is told.
const SHOW_OUTSIDE: &str =
    "kettle_show works only for a local interactive session inside Kettle. Do not call it here.";

/// What the server tells the model to do with its tools: for `kettle_show`,
/// by where it runs.
fn instructions(selection: ToolSelection) -> String {
    if crate::mcp_display::is_agy() && !crate::agy::enabled() {
        return "Kettle's agy previews are disabled. Do not call kettle_show. The user can enable Agent previews and agy previews in Kettle Settings, Agents.".into();
    }
    let here = placement(
        |name| std::env::var(name).ok(),
        || crate::ctl_discovery::display_target().is_some(),
    );
    instructions_for(selection, here)
}

fn instructions_for(selection: ToolSelection, here: Placement) -> String {
    let show = match here {
        Placement::Inside => SHOW_INSIDE.to_owned(),
        Placement::InsideTmux => format!("{SHOW_INSIDE}{SHOW_TMUX}"),
        Placement::Outside => SHOW_OUTSIDE.to_owned(),
    };
    match selection {
        ToolSelection::Full => format!(
            "Use kettle_run for bounded one-shot PTY commands. Other tools inspect or drive a \
             running Kettle control server. {show} {FRAMES}"
        ),
        ToolSelection::Display => show,
    }
}

/// Serve one modern request. No lifecycle state is consulted, because on this
/// revision there is none to consult: every request carries what the server
/// needs to answer it.
fn dispatch_modern(
    id: Value,
    method: &str,
    params: Value,
    selection: ToolSelection,
    jobs: &crossbeam_channel::Sender<ToolJob>,
    responses: &Responder,
    pending: &Pending,
) {
    match method {
        "server/discover" => respond(
            responses,
            success(id, modernize(discover_result(selection))),
        ),
        // 2026-07-28 requires every list result to say how long it may be
        // reused, and a client rejects a tool list that does not.
        "tools/list" => respond(
            responses,
            success(
                id,
                modernize(json!({
                    "tools": crate::mcp_tools::tool_specs(selection),
                    "ttlMs": STATIC_RESULT_TTL_MS,
                    "cacheScope": "public",
                })),
            ),
        ),
        // The tool path is shared with the legacy era on purpose: the tools and
        // their bounds do not differ between revisions, only the envelope does.
        "tools/call" => schedule_tool(id, params, selection, jobs, responses, pending, true),
        _ => respond(
            responses,
            error_response(id, -32601, &format!("method not found: {method}")),
        ),
    }
}

fn dispatch_message(
    message: Value,
    selection: ToolSelection,
    lifecycle: &mut Lifecycle,
    jobs: &crossbeam_channel::Sender<ToolJob>,
    responses: &Responder,
    pending: &Pending,
) {
    let Some(object) = message.as_object() else {
        respond(
            responses,
            error_response(Value::Null, -32600, "invalid request"),
        );
        return;
    };
    let id = object.get("id").cloned();
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        respond(
            responses,
            error_response(valid_error_id(id), -32600, "jsonrpc must be '2.0'"),
        );
        return;
    }
    let Some(method) = object.get("method").and_then(Value::as_str) else {
        respond(
            responses,
            error_response(valid_error_id(id), -32600, "method must be a string"),
        );
        return;
    };
    if let Some(id) = &id
        && !is_request_id(id)
    {
        respond(
            responses,
            error_response(Value::Null, -32600, "id must be a string or integer"),
        );
        return;
    }
    let params = object.get("params").cloned().unwrap_or_else(|| json!({}));
    if !params.is_object() {
        if let Some(id) = id {
            respond(
                responses,
                error_response(id, -32602, "params must be an object"),
            );
        }
        return;
    }

    // Notifications never receive responses, including unknown notifications.
    if id.is_none() {
        match method {
            "notifications/initialized" if *lifecycle == Lifecycle::Initializing => {
                *lifecycle = Lifecycle::Ready;
            }
            "notifications/cancelled" => cancel_request(&params, pending),
            _ => {}
        }
        return;
    }
    let id = id.unwrap();

    // Era selection. A request carrying `_meta` protocol fields is modern and
    // is served statelessly, with no handshake and no lifecycle gate, because
    // on this revision "an open connection, such as a STDIO process, is not a
    // conversation or session". An `initialize` selects legacy semantics
    // below. Serving both eras on one process keeps a modern client from
    // getting SERVER_NOT_INITIALIZED for every call.
    let era = request_era(&params);
    if let Era::Malformed(reason) = era {
        respond(responses, error_response(id, INVALID_PARAMS, reason));
        return;
    }
    if let Era::Modern(requested) = era {
        if requested != MCP_MODERN_VERSION {
            respond(responses, unsupported_protocol_version(id, requested));
            return;
        }
        // The specification requires `clientCapabilities`, so a request without
        // it is malformed, not one to fill in defaults for. It must also be an
        // object, since a `null` or a string would admit a request the server
        // cannot characterize.
        if !params
            .get("_meta")
            .and_then(|meta| meta.get(META_CLIENT_CAPABILITIES))
            .is_some_and(Value::is_object)
        {
            respond(
                responses,
                error_response(
                    id,
                    INVALID_PARAMS,
                    "modern requests must carry an object at \
                     _meta[\"io.modelcontextprotocol/clientCapabilities\"]",
                ),
            );
            return;
        }
        dispatch_modern(id, method, params, selection, jobs, responses, pending);
        return;
    }

    if method == "server/discover" {
        respond(
            responses,
            success(id, modernize(discover_result(selection))),
        );
        return;
    }

    if method == "initialize" {
        if *lifecycle != Lifecycle::Uninitialized {
            respond(
                responses,
                error_response(id, -32600, "server is already initialized"),
            );
            return;
        }
        match handle_initialize(id, &params, selection) {
            Ok(response) => {
                *lifecycle = Lifecycle::Initializing;
                respond(responses, response);
            }
            Err(response) => {
                respond(responses, response);
            }
        }
        return;
    }

    // Ping is the lifecycle exception: clients may use it while completing the
    // initialize handshake, and receivers must answer it promptly.
    if method == "ping" {
        respond(responses, success(id, json!({})));
        return;
    }

    if *lifecycle != Lifecycle::Ready {
        respond(
            responses,
            error_response(id, SERVER_NOT_INITIALIZED, "server is not initialized"),
        );
        return;
    }

    match method {
        "tools/list" => {
            respond(
                responses,
                success(
                    id,
                    json!({"tools": crate::mcp_tools::tool_specs(selection)}),
                ),
            );
        }
        "tools/call" => schedule_tool(id, params, selection, jobs, responses, pending, false),
        _ => {
            respond(
                responses,
                error_response(id, -32601, &format!("method not found: {method}")),
            );
        }
    }
}

fn schedule_tool(
    id: Value,
    params: Value,
    selection: ToolSelection,
    jobs: &crossbeam_channel::Sender<ToolJob>,
    responses: &Responder,
    pending: &Pending,
    // The tools and their bounds are identical across revisions; only the
    // result envelope differs, and only the caller knows which era asked.
    modern: bool,
) {
    if let Err(message) = crate::mcp_tools::validate_tool_call(selection, &params) {
        respond(responses, error_response(id, -32602, &message));
        return;
    }
    let key = request_key(&id);
    let cancelled = Arc::new(AtomicBool::new(false));
    {
        let Ok(mut requests) = pending.lock() else {
            respond(
                responses,
                error_response(id, -32603, "request registry is unavailable"),
            );
            return;
        };
        if requests.contains_key(&key) {
            respond(
                responses,
                error_response(id, -32600, "duplicate in-flight request id"),
            );
            return;
        }
        // The hooks' card retrieval and allow read memory only and have a few
        // seconds to finish, so they are answered here, after the
        // duplicate-id check, rather than waiting behind renders in the tool
        // queue.
        if selection == ToolSelection::Display
            && matches!(
                params.get("name").and_then(Value::as_str),
                Some("kettle_card" | "kettle_allow")
            )
        {
            drop(requests);
            let result = crate::mcp_tools::call_tool(selection, &params);
            respond(responses, bounded_tool_success(id, result, modern));
            return;
        }
        requests.insert(key.clone(), cancelled.clone());
    }
    let job = ToolJob {
        id: id.clone(),
        key: key.clone(),
        params,
        selection,
        cancelled,
        modern,
    };
    if jobs.try_send(job).is_err() {
        if let Ok(mut requests) = pending.lock() {
            requests.remove(&key);
        }
        respond(
            responses,
            error_response(id, SERVER_BUSY, "tool queue is full; retry later"),
        );
    }
}

fn tool_worker(jobs: crossbeam_channel::Receiver<ToolJob>, responses: Responder, pending: Pending) {
    while let Ok(job) = jobs.recv() {
        let response = if job.cancelled.load(Ordering::Acquire) {
            None
        } else {
            let fits = |result: &Value| response_fits(&job.id, job.modern, result);
            let result = crate::mcp_tools::call_tool_cancellable(
                job.selection,
                &job.params,
                &job.cancelled,
                &fits,
            );
            if job.cancelled.load(Ordering::Acquire) {
                None
            } else {
                Some(bounded_tool_success(job.id.clone(), result, job.modern))
            }
        };
        let completed_before_cancellation =
            finish_pending_request(&pending, &job.key, &job.cancelled);
        // MCP cancellation is advisory and fire-and-forget: once cancellation
        // is observed, cease work and do not emit a response the client has
        // already declared it will ignore.
        if completed_before_cancellation && let Some(response) = response {
            respond(&responses, response);
        }
        // The writer has gone away, or the peer stopped reading it — `respond`
        // latches both. Nothing this worker produces from here can reach
        // anyone, so it leaves the pool rather than running tools into a void.
        if responses.peer_gone() {
            return;
        }
    }
}

/// Atomically linearize completion against `notifications/cancelled`. The
/// cancellation path holds the same registry lock while setting the flag, so a
/// cancellation observed before removal always suppresses the response; once
/// removal wins, later cancellation notifications correctly see an unknown,
/// already-completed request.
fn finish_pending_request(pending: &Pending, key: &str, cancelled: &AtomicBool) -> bool {
    let Ok(mut requests) = pending.lock() else {
        return false;
    };
    if requests.remove(key).is_none() {
        return false;
    }
    !cancelled.load(Ordering::Acquire)
}

fn cancel_request(params: &Value, pending: &Pending) {
    let Some(id) = params.get("requestId") else {
        return;
    };
    if !is_request_id(id) {
        return;
    }
    if let Ok(requests) = pending.lock()
        && let Some(cancelled) = requests.get(&request_key(id))
    {
        cancelled.store(true, Ordering::Release);
    }
}

fn request_key(id: &Value) -> String {
    match id {
        Value::String(value) => format!("s:{value}"),
        Value::Number(value) => format!("n:{value}"),
        _ => "invalid".into(),
    }
}

fn is_request_id(id: &Value) -> bool {
    match id {
        Value::String(_) => true,
        Value::Number(number) => number.is_i64() || number.is_u64(),
        _ => false,
    }
}

fn valid_error_id(id: Option<Value>) -> Value {
    id.filter(is_request_id).unwrap_or(Value::Null)
}

/// `kettle mcp --self-test`: handshake, list tools, and run one bounded PTY.
pub fn self_test() -> i32 {
    let init = handle_initialize(
        json!(1),
        &json!({
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {"name": "kettle-self-test", "version": env!("CARGO_PKG_VERSION")},
        }),
        ToolSelection::Full,
    );
    let Ok(init) = init else {
        eprintln!("self-test FAIL: initialize was rejected");
        return 1;
    };
    if init
        .get("result")
        .and_then(|r| r.get("serverInfo"))
        .is_none()
    {
        eprintln!("self-test FAIL: initialize missing serverInfo");
        return 1;
    }
    if !crate::mcp_tools::tool_specs(ToolSelection::Full)
        .iter()
        .any(|tool| tool.get("name").and_then(Value::as_str) == Some("kettle_run"))
    {
        eprintln!("self-test FAIL: tools/list missing kettle_run");
        return 1;
    }
    #[cfg(windows)]
    let command = json!(["cmd", "/c", "echo", "mcp-self-test-ok"]);
    #[cfg(unix)]
    let command = json!(["echo", "mcp-self-test-ok"]);
    let result = crate::mcp_tools::call_tool(
        ToolSelection::Full,
        &json!({
            "name": "kettle_run",
            "arguments": {"command": command},
        }),
    );
    let text = result
        .pointer("/content/0/text")
        .and_then(Value::as_str)
        .unwrap_or("");
    if result["isError"] != false || !text.contains("mcp-self-test-ok") {
        eprintln!("self-test FAIL: unexpected kettle_run result: {text:?}");
        return 1;
    }
    eprintln!("kettle mcp --self-test: OK");
    0
}

fn handle_initialize(id: Value, params: &Value, selection: ToolSelection) -> Result<Value, Value> {
    let params: InitializeParams = serde_json::from_value(params.clone()).map_err(|error| {
        error_response(
            id.clone(),
            -32602,
            &format!("invalid initialize params: {error}"),
        )
    })?;
    // Answering an unknown version with our own newest is not a bug here, it is
    // what this revision requires: "If the server supports the requested
    // protocol version, it MUST respond with the same version. Otherwise, the
    // server MUST respond with another protocol version it supports." The
    // client then decides whether it can speak that, and disconnects if not.
    //
    // Do NOT return UnsupportedProtocolVersion (-32022) here. That is the
    // modern negotiation, and a legacy client has no rule for interpreting it,
    // so returning it would turn a conforming handshake into a hard failure.
    let version = match params.protocol_version.as_str() {
        MCP_COMPAT_VERSION => MCP_COMPAT_VERSION,
        _ => MCP_PROTOCOL_VERSION,
    };
    Ok(success(
        id,
        json!({
            "protocolVersion": version,
            "capabilities": {"tools": {"listChanged": false}},
            "serverInfo": {
                "name": "kettle",
                "title": "Kettle Terminal",
                "version": env!("CARGO_PKG_VERSION"),
            },
            "instructions": instructions(selection),
        }),
    ))
}

/// `UnsupportedProtocolVersionError`, carrying the list a client should pick
/// from. The spec requires the `supported`/`requested` pair so a client can
/// retry without a second round trip.
fn unsupported_protocol_version(id: Value, requested: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": UNSUPPORTED_PROTOCOL_VERSION,
            "message": "Unsupported protocol version",
            "data": {
                "supported": MCP_SUPPORTED_VERSIONS,
                "requested": requested,
            },
        },
    })
}

fn server_info() -> Value {
    json!({"name": "kettle", "version": env!("CARGO_PKG_VERSION")})
}

/// Which era a request belongs to.
///
/// The specification says a dual-era server picks its behaviour from how the
/// client opens; on stdio that signal is the presence of the `_meta` protocol
/// version. `Malformed` exists so a modern client with a small bug — a version
/// sent as a number, say — is told what is wrong, rather than falling silently
/// through to the legacy path and being told it never initialized.
enum Era<'a> {
    Modern(&'a str),
    Malformed(&'static str),
    Legacy,
}

fn request_era(params: &Value) -> Era<'_> {
    let Some(meta) = params.get("_meta") else {
        return Era::Legacy;
    };
    if !meta.is_object() {
        return Era::Malformed("params._meta must be an object");
    }
    match meta.get(META_PROTOCOL_VERSION) {
        None => Era::Legacy,
        Some(Value::String(version)) => Era::Modern(version),
        Some(_) => {
            Era::Malformed("_meta[\"io.modelcontextprotocol/protocolVersion\"] must be a string")
        }
    }
}

/// Modern results carry `resultType` and identify the server without any prior
/// connection state. Legacy results must NOT gain these fields, so this is
/// applied per response rather than folded into `success`.
fn modernize(mut result: Value) -> Value {
    if let Some(object) = result.as_object_mut() {
        object.insert("resultType".into(), json!("complete"));
        object
            .entry("_meta")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .map(|meta| meta.insert(META_SERVER_INFO.into(), server_info()));
    }
    result
}

fn success(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

/// Whether `result` fits the response cap once answered to `id` in its era:
/// what a tool sizing an image to its response checks.
pub(crate) fn response_fits(id: &Value, modern: bool, result: &Value) -> bool {
    let result = if modern {
        modernize(result.clone())
    } else {
        result.clone()
    };
    serde_json::to_vec(&success(id.clone(), result))
        .is_ok_and(|bytes| bytes.len() <= MAX_MCP_RESPONSE_BYTES)
}

fn bounded_tool_success(id: Value, result: Value, modern: bool) -> Value {
    let result = if modern { modernize(result) } else { result };
    let response = success(id.clone(), result.clone());
    let Ok(encoded) = serde_json::to_vec(&response) else {
        return error_response(id, -32603, "tool response could not be encoded");
    };
    if encoded.len() <= MAX_MCP_RESPONSE_BYTES {
        return response;
    }

    let Some(text) = result
        .pointer("/content/0/text")
        .and_then(Value::as_str)
        .map(str::to_owned)
    else {
        return error_response(
            id,
            -32603,
            "response exceeds 768 KiB and has no truncatable text content",
        );
    };

    let mut keep = text.len();
    let mut encoded_len = encoded.len();
    loop {
        let reduction = encoded_len
            .saturating_sub(MAX_MCP_RESPONSE_BYTES)
            .max(1)
            .min(keep.max(1));
        keep = keep.saturating_sub(reduction);
        let mut candidate = result.clone();
        let Some(slot) = candidate.pointer_mut("/content/0/text") else {
            unreachable!("text pointer was validated above");
        };
        *slot = Value::String(truncate_tool_text_for_wire(&text, keep));
        if let Some(object) = candidate
            .get_mut("structuredContent")
            .and_then(Value::as_object_mut)
        {
            object.insert("truncated".into(), Value::Bool(true));
        } else if let Some(object) = candidate.as_object_mut() {
            object.insert("structuredContent".into(), json!({"truncated": true}));
        }
        let response = success(id.clone(), candidate);
        match serde_json::to_vec(&response) {
            Ok(bytes) if bytes.len() <= MAX_MCP_RESPONSE_BYTES => return response,
            Ok(bytes) if keep > 0 => encoded_len = bytes.len(),
            _ => {
                return error_response(
                    id,
                    -32603,
                    "response exceeds 768 KiB after text truncation",
                );
            }
        }
    }
}

fn truncate_tool_text_for_wire(text: &str, keep: usize) -> String {
    const MARKER: &str = "\n\n[... Kettle MCP result truncated for transport ...]\n\n";
    if keep >= text.len() {
        return text.to_owned();
    }
    let mut head = keep / 2;
    while !text.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = text.len().saturating_sub(keep.saturating_sub(head));
    while !text.is_char_boundary(tail) {
        tail += 1;
    }
    format!("{}{}{}", &text[..head], MARKER, &text[tail..])
}

fn error_response(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

#[cfg(test)]
fn write_message(writer: &mut impl Write, message: &Value) -> std::io::Result<()> {
    write_message_progress(writer, message, |_| {})
}

fn write_message_progress(
    writer: &mut impl Write,
    message: &Value,
    mut progress: impl FnMut(usize),
) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec(message).map_err(std::io::Error::other)?;
    if bytes.len() > MAX_MCP_RESPONSE_BYTES {
        let id = message.get("id").cloned().unwrap_or(Value::Null);
        bytes = serde_json::to_vec(&error_response(
            id.clone(),
            -32603,
            "response exceeds 768 KiB; request a smaller page",
        ))
        .map_err(std::io::Error::other)?;
        if bytes.len() > MAX_MCP_RESPONSE_BYTES {
            bytes = serde_json::to_vec(&error_response(
                Value::Null,
                -32603,
                &format!(
                    "response and request id exceed 768 KiB (id type: {})",
                    match id {
                        Value::String(_) => "string",
                        Value::Number(_) => "number",
                        _ => "other",
                    }
                ),
            ))
            .map_err(std::io::Error::other)?;
        }
    }
    bytes.push(b'\n');
    let mut remaining = bytes.as_slice();
    while !remaining.is_empty() {
        match writer.write(&remaining[..remaining.len().min(8192)]) {
            Ok(0) => return Err(std::io::ErrorKind::WriteZero.into()),
            Ok(written) => {
                remaining = &remaining[written..];
                progress(written);
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    writer.flush()
}

/// Scan raw (not-yet-parsed) JSON text for `{`/`[` nesting deeper than
/// `limit`, without allocating or recursing. Brackets inside string literals
/// are skipped, honoring escaped quotes and backslashes. The scan only needs to
/// find each string's real closing quote; `serde_json::from_str` still catches
/// malformed strings afterwards.
fn json_nesting_too_deep(text: &str, limit: u32) -> bool {
    let mut depth: u32 = 0;
    let mut in_string = false;
    let mut escaped = false;
    for byte in text.bytes() {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' | b'[' => {
                depth += 1;
                if depth > limit {
                    return true;
                }
            }
            b'}' | b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    false
}

#[derive(Debug)]
enum ReadLineError {
    TooLarge,
    Io(std::io::Error),
}

fn read_capped_line(reader: &mut impl BufRead) -> Result<Option<Vec<u8>>, ReadLineError> {
    let mut bytes = Vec::new();
    let mut limited = std::io::Read::take(reader, MAX_MCP_REQUEST_BYTES as u64 + 2);
    let read = limited
        .read_until(b'\n', &mut bytes)
        .map_err(ReadLineError::Io)?;
    if read == 0 {
        return Ok(None);
    }
    let has_newline = bytes.last() == Some(&b'\n');
    let content_len = bytes.len().saturating_sub(usize::from(has_newline));
    if content_len > MAX_MCP_REQUEST_BYTES || !has_newline && bytes.len() > MAX_MCP_REQUEST_BYTES {
        return Err(ReadLineError::TooLarge);
    }
    if has_newline {
        bytes.pop();
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
    }
    Ok(Some(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regression_mcp_input_io_errors_fail_after_draining_responses() {
        struct FailsAfterInput(std::io::Cursor<Vec<u8>>);
        impl std::io::Read for FailsAfterInput {
            fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
                if self.0.position() as usize == self.0.get_ref().len() {
                    Err(std::io::Error::other("fixture input failure"))
                } else {
                    self.0.read(bytes)
                }
            }
        }
        impl BufRead for FailsAfterInput {
            fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
                if self.0.position() as usize == self.0.get_ref().len() {
                    Err(std::io::Error::other("fixture input failure"))
                } else {
                    self.0.fill_buf()
                }
            }
            fn consume(&mut self, count: usize) {
                self.0.consume(count);
            }
        }
        #[derive(Clone, Default)]
        struct Captured(Arc<Mutex<Vec<u8>>>);
        impl Write for Captured {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let input = format!(
            "{}\n",
            json!({"jsonrpc":"2.0", "id":0, "method":"initialize",
            "params":init_params(MCP_PROTOCOL_VERSION)})
        );
        let captured = Captured::default();
        let code = run_mcp_with(
            FailsAfterInput(std::io::Cursor::new(input.into_bytes())),
            captured.clone(),
            ToolSelection::Full,
        );
        let bytes = captured.0.lock().unwrap();
        let response: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(response["id"], 0, "accepted response was lost");
        assert_ne!(code, 0, "stdin I/O failure returned success");
    }

    #[cfg(unix)]
    fn saturated_mcp_pipe() -> (std::io::PipeReader, std::fs::File, usize) {
        use std::os::fd::{AsRawFd as _, OwnedFd};

        let (reader, writer) = std::io::pipe().unwrap();
        let mut output = std::fs::File::from(OwnedFd::from(writer));
        let fd = output.as_raw_fd();
        #[cfg(target_os = "macos")]
        // SAFETY: suppress Darwin's process-wide SIGPIPE on this owned pipe.
        assert_eq!(unsafe { libc::fcntl(fd, libc::F_SETNOSIGPIPE, 1) }, 0);
        // SAFETY: fd is live; these fcntl operations take integer arguments.
        let nonblocking = unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) };
        assert_eq!(nonblocking, 0);
        let mut filled = 0;
        loop {
            match output.write(&[b' '; 8192]) {
                Ok(n) => filled += n,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                other => panic!("could not saturate pipe: {other:?}"),
            }
        }
        assert!(filled >= 4096);
        // SAFETY: restore blocking writes to reproduce the original OS behavior.
        assert_eq!(unsafe { libc::fcntl(fd, libc::F_SETFL, 0) }, 0);
        (reader, output, filled)
    }

    #[test]
    #[cfg(unix)]
    fn regression_one_byte_pipe_reads_keep_a_small_response_alive() {
        small_pipe_response(true);
    }

    #[test]
    #[cfg(unix)]
    fn regression_unread_pipe_stalls_a_small_response() {
        small_pipe_response(false);
    }

    #[cfg(unix)]
    fn small_pipe_response(read_slowly: bool) {
        use std::io::Read as _;

        let (mut reader, output, filled) = saturated_mcp_pipe();
        let mode = PipeMode::nonblocking(&output).unwrap().unwrap();
        let progress = Arc::new(WriterProgress::default());
        let mut message = json!({"result":""});
        let padding = 512 - serde_json::to_vec(&message).unwrap().len() - 1;
        message["result"] = json!("x".repeat(padding));
        let mut expected = serde_json::to_vec(&message).unwrap();
        expected.push(b'\n');
        assert_eq!(expected.len(), 512);
        progress.in_write.store(true, Ordering::Release);
        let writing = progress.clone();
        let writer = std::thread::spawn(move || {
            crate::exec::block_sigpipe_for_current_thread().unwrap();
            let mut output = PipeOutput {
                file: output,
                is_pipe: true,
                progress: writing.clone(),
            };
            write_message_progress(&mut output, &message, |bytes| {
                writing.completed.fetch_add(bytes as u64, Ordering::Release);
            })
            .unwrap();
            writing.in_write.store(false, Ordering::Release);
        });
        let reading = std::thread::spawn(move || {
            let mut received = Vec::new();
            // One byte every 20 ms keeps well inside the stall limit even on
            // a busy runner, and runs until the wait below is done.
            for _ in 0..40 {
                std::thread::sleep(Duration::from_millis(20));
                if read_slowly {
                    let mut byte = [0];
                    reader.read_exact(&mut byte).unwrap();
                    received.extend_from_slice(&byte);
                }
            }
            // Release the writer even when the detector reports a stall.
            reader.read_to_end(&mut received).unwrap();
            received
        });
        let started = Instant::now();
        let alive = wait_unless_stdout_stalled(&progress, STDOUT_STALL_LIMIT, || {
            started.elapsed() >= STDOUT_STALL_LIMIT * 2
        });
        writer.join().unwrap();
        drop(mode);
        let received = reading.join().unwrap();
        assert_eq!(&received[filled..], expected);
        assert_eq!(
            alive, read_slowly,
            "only a pipe whose reader stopped should stall a 512-byte response"
        );
    }

    #[test]
    #[cfg(unix)]
    fn regression_real_pipe_reads_keep_mcp_alive() {
        use std::io::Read as _;

        let (mut reader, output, filled) = saturated_mcp_pipe();
        let input = format!(
            "{}\n",
            json!({"jsonrpc":"2.0", "id":"x".repeat(16 * 1024),
                "method":"initialize", "params":init_params(MCP_PROTOCOL_VERSION)})
        );
        let server = std::thread::spawn(move || {
            run_mcp_with_file(
                std::io::Cursor::new(input.into_bytes()),
                output,
                ToolSelection::Full,
            )
        });
        let started = Instant::now();
        let mut received = Vec::new();
        while started.elapsed() < STDOUT_STALL_LIMIT * 2 {
            let mut chunk = [0; 128];
            reader.read_exact(&mut chunk).unwrap();
            received.extend_from_slice(&chunk);
            std::thread::sleep(Duration::from_millis(20));
        }
        reader.read_to_end(&mut received).unwrap();
        let code = server.join().unwrap();
        let response: Value = serde_json::from_slice(&received[filled..]).unwrap();
        assert_eq!(response["id"], "x".repeat(16 * 1024));
        assert_eq!(code, 0, "a real pipe reader was misclassified as stalled");
    }

    #[test]
    #[cfg(unix)]
    fn regression_real_pipe_stall_restores_stdout_flags() {
        use std::os::fd::AsRawFd as _;

        let (reader, output, _) = saturated_mcp_pipe();
        let retained = output.try_clone().unwrap();
        let input = format!(
            "{}\n",
            json!({"jsonrpc":"2.0", "id":0, "method":"initialize",
                "params":init_params(MCP_PROTOCOL_VERSION)})
        );
        let started = Instant::now();
        let code = run_mcp_with_file(
            std::io::Cursor::new(input.into_bytes()),
            output,
            ToolSelection::Full,
        );
        assert_eq!(code, 1, "a full, unread pipe must still time out");
        assert!(started.elapsed() >= STDOUT_STALL_LIMIT);
        assert!(started.elapsed() < Duration::from_secs(10));
        // SAFETY: retained owns the same pipe description as the writer.
        let flags = unsafe { libc::fcntl(retained.as_raw_fd(), libc::F_GETFL) };
        assert_ne!(flags, -1);
        assert_eq!(
            flags & libc::O_NONBLOCK,
            0,
            "shutdown leaked nonblocking mode"
        );
        drop(reader);
    }

    #[test]
    fn mcp_publishes_progress_between_short_writes() {
        struct ShortWriter {
            progress: Arc<WriterProgress>,
            accepted: u64,
        }
        impl Write for ShortWriter {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                if self.progress.completed.load(Ordering::Acquire) != self.accepted {
                    return Err(std::io::Error::other("missing short write progress"));
                }
                let written = bytes.len().min(64);
                self.accepted += written as u64;
                Ok(written)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let input = format!(
            "{}\n",
            json!({
                "jsonrpc": "2.0", "id": "x".repeat(16 * 1024), "method": "initialize",
                "params": init_params(MCP_PROTOCOL_VERSION)
            })
        );
        let progress = Arc::new(WriterProgress::default());
        let code = run_mcp_with_progress(
            std::io::Cursor::new(input.into_bytes()),
            ShortWriter {
                progress: progress.clone(),
                accepted: 0,
            },
            ToolSelection::Full,
            progress.clone(),
        );
        assert_eq!(code, 0);
        assert!(progress.completed.load(Ordering::Acquire) > 16 * 1024);
    }

    /// Discovery is this session's alone, never reused, in both modes, as
    /// what it says depends on where the server runs; display mode speaks
    /// only of kettle_show, full mode of its tools and kettle_show.
    #[test]
    fn discovery_is_private_in_both_modes() {
        for selection in [ToolSelection::Display, ToolSelection::Full] {
            let discovered = discover_result(selection);
            assert_eq!(
                (
                    discovered["cacheScope"].as_str(),
                    discovered["ttlMs"].as_u64()
                ),
                (Some("private"), Some(0)),
                "{selection:?}"
            );
            assert!(
                discovered["instructions"]
                    .as_str()
                    .unwrap()
                    .contains("kettle_show")
            );
        }
        let full = discover_result(ToolSelection::Full);
        assert!(
            full["instructions"]
                .as_str()
                .unwrap()
                .contains("kettle_run")
        );
        let init = handle_initialize(
            json!(1),
            &init_params(MCP_PROTOCOL_VERSION),
            ToolSelection::Display,
        )
        .unwrap();
        let instructions = init["result"]["instructions"].as_str().unwrap();
        assert!(instructions.contains("kettle_show") && !instructions.contains("kettle_run"));
        assert_eq!(
            instructions,
            discover_result(ToolSelection::Display)["instructions"],
            "both eras say the same"
        );
    }

    /// Where the server runs is told by a Kettle found the strict way, a
    /// `TERM_PROGRAM` saying Kettle, and tmux; tmux's own `TERM_PROGRAM`
    /// says nothing of Kettle.
    #[test]
    fn the_placement_comes_from_kettle_term_program_and_tmux() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| (*value).to_owned())
            }
        };
        assert_eq!(placement(env(&[]), || true), Placement::Inside);
        assert_eq!(
            placement(env(&[("TERM_PROGRAM", "kettle")]), || false),
            Placement::Inside
        );
        assert_eq!(
            placement(env(&[("TMUX", "/tmp/tmux-501/default,1,0")]), || true),
            Placement::InsideTmux
        );
        assert_eq!(
            placement(
                env(&[("TERM_PROGRAM", "tmux"), ("TMUX", "/tmp/t,1,0")]),
                || false
            ),
            Placement::Outside
        );
        assert_eq!(placement(env(&[("TMUX", "")]), || true), Placement::Inside);
        assert_eq!(
            placement(env(&[("TERM_PROGRAM", "iTerm.app")]), || false),
            Placement::Outside
        );
    }

    /// Inside, the model is told when and how to show media, that showing
    /// is not seeing, and not to retry or change anything; in tmux, what
    /// happens to the pane; outside, not to call it. Full mode says the
    /// same after its own tools.
    #[test]
    fn the_instructions_follow_the_placement() {
        let inside = instructions_for(ToolSelection::Display, Placement::Inside);
        for words in [
            "after writing or editing a Mermaid file",
            "pass its source in mermaid and keep the text source in your reply",
            "Skip trivial diagrams",
            "Reuse key",
            "does not mean you have seen the media",
            "tell the user once and do not retry",
            "If a result says no card shows, say so once; do not retry or change anything.",
            "Never change Kettle configuration or install software yourself",
        ] {
            assert!(inside.contains(words), "{words}");
        }
        let tmux = instructions_for(ToolSelection::Display, Placement::InsideTmux);
        assert!(tmux.starts_with(&inside) && tmux.contains("unverified"));
        assert_eq!(
            instructions_for(ToolSelection::Display, Placement::Outside),
            SHOW_OUTSIDE
        );
        for here in [Placement::Inside, Placement::InsideTmux, Placement::Outside] {
            let full = instructions_for(ToolSelection::Full, here);
            let display = instructions_for(ToolSelection::Display, here);
            assert!(full.starts_with("Use kettle_run"));
            // The full server reads video wherever it runs; display never.
            assert!(full.ends_with(&format!("{display} {FRAMES}")), "{full}");
            assert!(!display.contains("kettle_video_frames"));
        }
        for words in [
            "use kettle_video_frames",
            "Narrow start_s and end_s",
            "is what you have seen, not the entire video",
            "Do not request the same window twice",
            "Never run mpv or timg",
            "separate operations with separate permissions",
        ] {
            assert!(FRAMES.contains(words), "{words}");
        }
    }

    /// A writer that never finishes a write, standing in for a peer that has
    /// stopped reading its end of the pipe.
    ///
    /// This is the only way to reach the stall from inside a test: the
    /// process's real stdout cannot be made to stop draining, and a `Vec<u8>`
    /// sink never applies backpressure at all.
    struct NeverDrains {
        entered: std::sync::mpsc::SyncSender<()>,
    }

    impl Write for NeverDrains {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            // Announce the first write, then never return. `try_send` because
            // the receiver only wants to know it happened once.
            let _ = self.entered.try_send(());
            std::thread::sleep(Duration::from_secs(3600));
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// The shortened test limit must not hide a wrong production value.
    #[test]
    fn the_production_stall_limit_is_the_documented_one() {
        // `STDOUT_STALL_LIMIT` is 400 ms under cfg(test) so the fixtures below
        // run in a second rather than a minute; release builds use this value.
        assert_eq!(PRODUCTION_STDOUT_STALL_LIMIT, Duration::from_secs(30));
    }

    /// A worker that is simply BUSY must not be mistaken for a stalled peer.
    ///
    /// A flat shutdown budget would kill a healthy `kettle_run` whose
    /// `timeout_s` exceeds it (the tool allows up to 600), deliver no result,
    /// and blame stdout while stdout is being read. Losing an agent's build
    /// output is worse than the hang such a budget prevents.
    #[test]
    fn a_busy_worker_is_not_mistaken_for_a_stalled_peer() {
        let progress = WriterProgress::default();
        let started = Instant::now();
        // Nothing is in flight, so however long this takes it is not the peer.
        let finished = wait_unless_stdout_stalled(&progress, Duration::from_millis(50), || {
            started.elapsed() >= Duration::from_millis(300)
        });
        assert!(
            finished,
            "an idle writer means the work is slow, not the peer — waiting must \
             continue however long the limit has been exceeded"
        );

        // A writer that is WRITING, steadily, is also not stalled.
        //
        // Progress is published from inside the poll predicate rather than
        // from a helper thread. The property under test is that a changing
        // `completed` resets the stall timer, not that the OS schedules a
        // second thread within the limit. A helper ticking every 10ms against a
        // 50ms budget has only five missed wake-ups of headroom, which a loaded
        // macOS runner routinely spends. Driving the counter from the
        // detector's own loop removes that race.
        let progress = WriterProgress::default();
        progress.in_write.store(true, Ordering::Release);
        let polls = std::cell::Cell::new(0u32);
        assert!(
            wait_unless_stdout_stalled(&progress, Duration::from_millis(50), || {
                progress.completed.fetch_add(1, Ordering::Release);
                polls.set(polls.get() + 1);
                polls.get() >= 20
            }),
            "a writer completing writes is making progress, not stalling"
        );
        assert_eq!(
            polls.get(),
            20,
            "the detector must have polled through every one of those writes \
             rather than returning early"
        );

        // Parked inside ONE write, with no completions, IS the peer.
        let progress = WriterProgress::default();
        progress.in_write.store(true, Ordering::Release);
        let started = Instant::now();
        assert!(
            !wait_unless_stdout_stalled(&progress, Duration::from_millis(50), || false),
            "a writer parked in a single write is a peer that stopped reading"
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "and it must be detected promptly"
        );
    }

    /// A peer that stops reading kettle's stdout must not strand the process.
    ///
    /// The writer thread blocks in `write`, the bounded response channel fills
    /// behind it, and every tool worker blocks mid-`send`. An unbounded join on
    /// those workers never returns, leaving `drop(responses_tx)` unreachable
    /// and the server holding a terminal, answering nothing, until something
    /// kills it. A blocked `send` in the reader loop stops it reading stdin,
    /// which is where the `notifications/cancelled` that would free everything
    /// arrives.
    ///
    /// The waits are bounded. This drives the real `run_mcp_with` against a
    /// writer that never completes a write, and requires the server to return.
    #[test]
    fn a_peer_that_stops_reading_stdout_does_not_strand_the_server() {
        // BOTH shapes.
        //
        // The many-message one fills the bounded response channel, so `respond`
        // times out and latches `peer_gone`. The few-message one never fills
        // it. Nothing times out or latches, and only the writer's own join at
        // the end holds the process. Testing the first shape alone passes on a
        // server that still hangs forever on a single ping. One or two calls
        // and a client that stops reading is the ordinary case; fifty is not.
        for requests in [3, TOOL_QUEUE_CAPACITY + TOOL_WORKERS + 32] {
            let mut input = String::new();
            input.push_str(&format!(
                "{}\n",
                json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
                       "params": init_params(MCP_PROTOCOL_VERSION)})
            ));
            for id in 1..=requests {
                input.push_str(&format!(
                    "{}\n",
                    json!({"jsonrpc": "2.0", "id": id, "method": "ping"})
                ));
            }

            let (entered, first_write) = std::sync::mpsc::sync_channel(1);
            let (finished, done) = std::sync::mpsc::sync_channel(1);
            let server = std::thread::spawn(move || {
                let code = run_mcp_with(
                    std::io::Cursor::new(input.into_bytes()),
                    NeverDrains { entered },
                    ToolSelection::Full,
                );
                let _ = finished.try_send(code);
            });

            first_write
                .recv_timeout(Duration::from_secs(10))
                .expect("the writer must reach a write before the peer can stall it");

            let code = done
                .recv_timeout(STDOUT_STALL_LIMIT + Duration::from_secs(60))
                .unwrap_or_else(|_| {
                    panic!(
                        "run_mcp_with never returned with {requests} requests in \
                         flight: a peer that stopped reading stdout stranded the \
                         server"
                    )
                });
            assert_eq!(
                code, 1,
                "giving up on an unreadable stdout is a failure exit, not a clean one"
            );
            // The writer thread is deliberately abandoned inside its blocking
            // write, so the server thread is what must be joinable.
            server.join().expect("server thread panicked");
        }
    }

    #[test]
    fn a_stalled_stdout_is_detected_while_stdin_stays_open() {
        struct OpenInput {
            bytes: std::io::Cursor<Vec<u8>>,
            closed: std::sync::mpsc::Receiver<()>,
            idle: std::sync::mpsc::SyncSender<()>,
        }

        impl std::io::Read for OpenInput {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let read = std::io::Read::read(&mut self.bytes, buf)?;
                if read != 0 || buf.is_empty() {
                    return Ok(read);
                }
                let _ = self.idle.try_send(());
                let _ = self.closed.recv();
                Ok(0)
            }
        }

        let messages = [
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": init_params(MCP_PROTOCOL_VERSION)}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}),
        ];
        let bytes = messages
            .iter()
            .map(|message| format!("{message}\n"))
            .collect::<String>();
        let (keep_open, closed) = std::sync::mpsc::sync_channel::<()>(0);
        let (idle, input_idle) = std::sync::mpsc::sync_channel(1);
        let (entered, first_write) = std::sync::mpsc::sync_channel(1);
        let (finished, done) = std::sync::mpsc::sync_channel(1);
        let server = std::thread::spawn(move || {
            let input = OpenInput {
                bytes: std::io::Cursor::new(bytes.into_bytes()),
                closed,
                idle,
            };
            let code = run_mcp_with(
                std::io::BufReader::new(input),
                NeverDrains { entered },
                ToolSelection::Full,
            );
            let _ = finished.try_send(code);
        });
        first_write
            .recv_timeout(Duration::from_secs(10))
            .expect("writer did not start");
        input_idle
            .recv_timeout(Duration::from_secs(10))
            .expect("stdin did not become idle");
        let result = done.recv_timeout(STDOUT_STALL_LIMIT + Duration::from_secs(10));
        drop(keep_open);
        server.join().expect("server thread panicked");
        assert_eq!(
            result.expect("stdout stall was not detected with stdin open"),
            1
        );
    }

    fn init_params(version: &str) -> Value {
        json!({
            "protocolVersion": version,
            "capabilities": {},
            "clientInfo": {"name": "test", "version": "1"},
        })
    }

    #[test]
    fn initialize_negotiates_current_and_compat_versions() {
        for version in [MCP_PROTOCOL_VERSION, MCP_COMPAT_VERSION] {
            let response =
                handle_initialize(json!(1), &init_params(version), ToolSelection::Full).unwrap();
            assert_eq!(response["result"]["protocolVersion"], version);
            assert_eq!(response["result"]["serverInfo"]["name"], "kettle");
            assert_eq!(
                response["result"]["capabilities"]["tools"]["listChanged"],
                false
            );
        }
    }

    #[test]
    fn initialize_requires_typed_required_fields() {
        let response = handle_initialize(
            json!(1),
            &json!({"protocolVersion": MCP_PROTOCOL_VERSION}),
            ToolSelection::Full,
        )
        .unwrap_err();
        assert_eq!(response["error"]["code"], -32602);

        for params in [
            json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": [],
                "clientInfo": {"name": "test", "version": "1"},
            }),
            json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": null,
            }),
        ] {
            assert_eq!(
                handle_initialize(json!(1), &params, ToolSelection::Full).unwrap_err()["error"]["code"],
                -32602
            );
        }
    }

    #[test]
    fn lifecycle_requires_exact_initialized_notification() {
        let (jobs_tx, _jobs_rx) = crossbeam_channel::bounded(1);
        let (responses_tx, responses_rx) = crossbeam_channel::bounded(8);
        let responses_tx = Responder::new(responses_tx);
        let pending = Arc::new(Mutex::new(HashMap::new()));
        let mut lifecycle = Lifecycle::Uninitialized;
        dispatch_message(
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":init_params(MCP_PROTOCOL_VERSION)}),
            ToolSelection::Full,
            &mut lifecycle,
            &jobs_tx,
            &responses_tx,
            &pending,
        );
        assert_eq!(lifecycle, Lifecycle::Initializing);
        assert!(responses_rx.try_recv().is_ok());
        dispatch_message(
            json!({"jsonrpc":"2.0","id":2,"method":"ping"}),
            ToolSelection::Full,
            &mut lifecycle,
            &jobs_tx,
            &responses_tx,
            &pending,
        );
        let ping = responses_rx.recv().unwrap();
        assert_eq!(ping["id"], 2);
        assert_eq!(ping["result"], json!({}));
        assert_eq!(lifecycle, Lifecycle::Initializing);
        dispatch_message(
            json!({"jsonrpc":"2.0","method":"initialized"}),
            ToolSelection::Full,
            &mut lifecycle,
            &jobs_tx,
            &responses_tx,
            &pending,
        );
        assert_eq!(lifecycle, Lifecycle::Initializing);
        assert!(
            responses_rx.try_recv().is_err(),
            "notifications get no response"
        );
        dispatch_message(
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            ToolSelection::Full,
            &mut lifecycle,
            &jobs_tx,
            &responses_tx,
            &pending,
        );
        assert_eq!(lifecycle, Lifecycle::Ready);
    }

    #[test]
    fn cancellation_marks_an_inflight_request() {
        let pending = Arc::new(Mutex::new(HashMap::new()));
        let flag = Arc::new(AtomicBool::new(false));
        pending.lock().unwrap().insert("n:7".into(), flag.clone());
        cancel_request(&json!({"requestId": 7}), &pending);
        assert!(flag.load(Ordering::Acquire));
    }

    #[test]
    fn completion_handoff_observes_prior_cancellation() {
        let pending = Arc::new(Mutex::new(HashMap::new()));
        let cancelled = Arc::new(AtomicBool::new(true));
        pending
            .lock()
            .unwrap()
            .insert("n:7".into(), cancelled.clone());

        assert!(!finish_pending_request(&pending, "n:7", &cancelled));
        assert!(pending.lock().unwrap().is_empty());

        let completed = Arc::new(AtomicBool::new(false));
        pending
            .lock()
            .unwrap()
            .insert("n:8".into(), completed.clone());
        assert!(finish_pending_request(&pending, "n:8", &completed));
        assert!(pending.lock().unwrap().is_empty());
    }

    /// The hook's card retrieval never waits behind renders: with the tool
    /// queue full, it is still answered at once.
    #[test]
    fn card_retrieval_is_answered_while_the_tool_queue_is_full() {
        let (jobs_tx, _jobs_rx) = crossbeam_channel::bounded(1);
        let (responses_tx, responses_rx) = crossbeam_channel::bounded(4);
        let responses_tx = Responder::new(responses_tx);
        let pending = Arc::new(Mutex::new(HashMap::new()));
        // A show fills the only queue slot; no worker drains it.
        schedule_tool(
            json!(1),
            json!({"name": "kettle_show", "arguments": {"path": "/no/such/plot.png"}}),
            ToolSelection::Display,
            &jobs_tx,
            &responses_tx,
            &pending,
            false,
        );
        schedule_tool(
            json!(2),
            json!({"name": "kettle_card", "arguments": {"tool_use_id": "toolu_none"}}),
            ToolSelection::Display,
            &jobs_tx,
            &responses_tx,
            &pending,
            false,
        );
        let answer = responses_rx.try_recv().expect("answered at once");
        assert_eq!(answer["id"], json!(2));
        assert_eq!(answer["result"]["content"][0]["text"], "{}");
        assert!(!pending.lock().unwrap().contains_key("n:2"), "never queued");
        // A retrieval reusing an in-flight id is refused like any request,
        // before it can take a delivery.
        schedule_tool(
            json!(1),
            json!({"name": "kettle_card", "arguments": {"tool_use_id": "toolu_none"}}),
            ToolSelection::Display,
            &jobs_tx,
            &responses_tx,
            &pending,
            false,
        );
        let duplicate = responses_rx.try_recv().expect("answered");
        assert_eq!(duplicate["id"], json!(1));
        assert_eq!(duplicate["error"]["code"], json!(-32600));
    }

    #[test]
    fn queued_cancellation_skips_tool_execution() {
        let (jobs_tx, jobs_rx) = crossbeam_channel::bounded(1);
        let (responses_tx, responses_rx) = crossbeam_channel::bounded(2);
        let responses_tx = Responder::new(responses_tx);
        let pending = Arc::new(Mutex::new(HashMap::new()));
        schedule_tool(
            json!(11),
            json!({
                "name": "kettle_run",
                "arguments": {"command": ["this-command-must-not-run"]},
            }),
            ToolSelection::Full,
            &jobs_tx,
            &responses_tx,
            &pending,
            false,
        );
        cancel_request(&json!({"requestId": 11}), &pending);
        drop(jobs_tx);
        tool_worker(jobs_rx, responses_tx.clone(), pending.clone());

        assert!(
            responses_rx.try_recv().is_err(),
            "cancelled requests do not receive a response"
        );
        assert!(pending.lock().unwrap().is_empty());
    }

    #[test]
    fn duplicate_id_preserves_original_request_and_queue_is_bounded() {
        let (jobs_tx, jobs_rx) = crossbeam_channel::bounded(1);
        let (responses_tx, responses_rx) = crossbeam_channel::bounded(8);
        let responses_tx = Responder::new(responses_tx);
        let pending = Arc::new(Mutex::new(HashMap::new()));
        schedule_tool(
            json!(7),
            json!({"name":"kettle_run","arguments":{"command":["echo","queued"]}}),
            ToolSelection::Full,
            &jobs_tx,
            &responses_tx,
            &pending,
            false,
        );
        let original = pending.lock().unwrap().get("n:7").unwrap().clone();
        schedule_tool(
            json!(7),
            json!({"name":"kettle_run","arguments":{"command":["echo","queued"]}}),
            ToolSelection::Full,
            &jobs_tx,
            &responses_tx,
            &pending,
            false,
        );
        let duplicate = responses_rx.recv().unwrap();
        assert_eq!(duplicate["error"]["code"], -32600);
        assert!(Arc::ptr_eq(
            &original,
            pending.lock().unwrap().get("n:7").unwrap()
        ));

        schedule_tool(
            json!(8),
            json!({"name":"kettle_run","arguments":{"command":["echo","queued"]}}),
            ToolSelection::Full,
            &jobs_tx,
            &responses_tx,
            &pending,
            false,
        );
        let busy = responses_rx.recv().unwrap();
        assert_eq!(busy["id"], 8);
        assert_eq!(busy["error"]["code"], SERVER_BUSY);
        assert!(!pending.lock().unwrap().contains_key("n:8"));
        drop(jobs_rx);
    }

    #[test]
    fn malformed_and_unknown_tool_calls_are_protocol_errors() {
        let (jobs_tx, jobs_rx) = crossbeam_channel::bounded(2);
        let (responses_tx, responses_rx) = crossbeam_channel::bounded(2);
        let responses_tx = Responder::new(responses_tx);
        let pending = Arc::new(Mutex::new(HashMap::new()));

        schedule_tool(
            json!(3),
            json!({"name":"unknown","arguments":{}}),
            ToolSelection::Full,
            &jobs_tx,
            &responses_tx,
            &pending,
            false,
        );
        schedule_tool(
            json!(4),
            json!({"name":"kettle_run","arguments":null}),
            ToolSelection::Full,
            &jobs_tx,
            &responses_tx,
            &pending,
            false,
        );

        for id in [3, 4] {
            let response = responses_rx.recv().unwrap();
            assert_eq!(response["id"], id);
            assert_eq!(response["error"]["code"], -32602);
        }
        assert!(jobs_rx.try_recv().is_err());
        assert!(pending.lock().unwrap().is_empty());
    }

    #[test]
    fn known_tool_input_errors_are_tool_results() {
        let (jobs_tx, jobs_rx) = crossbeam_channel::bounded(1);
        let (responses_tx, responses_rx) = crossbeam_channel::bounded(1);
        let responses_tx = Responder::new(responses_tx);
        let pending = Arc::new(Mutex::new(HashMap::new()));
        schedule_tool(
            json!(5),
            json!({"name":"kettle_run","arguments":{"command":"not-an-array"}}),
            ToolSelection::Full,
            &jobs_tx,
            &responses_tx,
            &pending,
            false,
        );
        drop(jobs_tx);
        tool_worker(jobs_rx, responses_tx, pending.clone());

        let response = responses_rx.recv().unwrap();
        assert_eq!(response["id"], 5);
        assert!(response.get("error").is_none());
        assert_eq!(response["result"]["isError"], true);
        assert!(pending.lock().unwrap().is_empty());
    }

    #[test]
    fn tool_success_is_truncated_after_json_encoding() {
        let result = json!({
            "content": [{"type": "text", "text": "\"".repeat(512 * 1024)}],
            "structuredContent": {"truncated": false},
        });
        let response = bounded_tool_success(json!(17), result, false);
        let encoded = serde_json::to_vec(&response).unwrap();

        assert!(encoded.len() <= MAX_MCP_RESPONSE_BYTES);
        assert_eq!(response["id"], 17);
        assert!(response.get("error").is_none());
        assert_eq!(response["result"]["structuredContent"]["truncated"], true);
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("truncated for transport"));
    }

    #[test]
    fn writer_never_exceeds_response_cap() {
        let message = success(
            json!(9),
            json!({"text": "x".repeat(MAX_MCP_RESPONSE_BYTES)}),
        );
        let mut output = Vec::new();
        write_message(&mut output, &message).unwrap();
        assert!(output.len() <= MAX_MCP_RESPONSE_BYTES + 1);
        let fallback: Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(fallback["id"], 9);
        assert_eq!(fallback["error"]["code"], -32603);

        let huge_id = success(Value::String("x".repeat(MAX_MCP_RESPONSE_BYTES)), json!({}));
        let mut output = Vec::new();
        write_message(&mut output, &huge_id).unwrap();
        assert!(output.len() <= MAX_MCP_RESPONSE_BYTES + 1);
        let fallback: Value = serde_json::from_slice(&output).unwrap();
        assert!(fallback["id"].is_null());
        assert_eq!(fallback["error"]["code"], -32603);
    }

    #[test]
    fn json_nesting_rejects_only_past_the_limit() {
        // Exactly at the limit: allowed.
        let at_limit = format!("{}{}", "[".repeat(64), "]".repeat(64));
        assert!(!json_nesting_too_deep(&at_limit, 64));
        // One level past the limit: rejected.
        let over_limit = format!("{}{}", "[".repeat(65), "]".repeat(65));
        assert!(json_nesting_too_deep(&over_limit, 64));
        // Mixed object/array nesting is counted the same way.
        let mixed = "{\"a\":".repeat(65) + "1" + &"}".repeat(65);
        assert!(json_nesting_too_deep(&mixed, 64));
        // A shallow, realistic request is never affected.
        let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"kettle_run","arguments":{"command":["echo","hi"]}}});
        assert!(!json_nesting_too_deep(&request.to_string(), 64));
    }

    #[test]
    fn json_nesting_ignores_brackets_inside_strings() {
        // A million-bracket string body must not itself be counted as
        // structural nesting: only real, unescaped structural brackets do.
        let text = format!("{{\"text\":\"{}\"}}", "[".repeat(1_000_000));
        assert!(!json_nesting_too_deep(&text, 64));
        // An escaped quote inside a string must not prematurely end the
        // string and let a following bracket be miscounted as structural.
        let escaped_quote = "{\"a\":\"\\\"[[[[\", \"b\":1}";
        assert!(!json_nesting_too_deep(escaped_quote, 2));
    }

    #[test]
    fn deeply_nested_line_is_rejected_before_parsing() {
        let (jobs_tx, _jobs_rx) = crossbeam_channel::bounded(1);
        let (responses_tx, responses_rx) = crossbeam_channel::bounded(1);
        let responses_tx = Responder::new(responses_tx);
        let pending = Arc::new(Mutex::new(HashMap::new()));
        let mut lifecycle = Lifecycle::Ready;
        let text = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\",\"params\":{}",
            "[".repeat(1_000_000)
        );
        // This mirrors the stdio loop's own depth check, run against a line
        // that would otherwise need a million-deep parser recursion.
        assert!(json_nesting_too_deep(&text, MAX_JSON_NESTING_DEPTH));
        // The loop never even reaches `dispatch_message` for such a line; a
        // well-formed, shallow message on the same lifecycle still works.
        dispatch_message(
            json!({"jsonrpc":"2.0","id":1,"method":"ping"}),
            ToolSelection::Full,
            &mut lifecycle,
            &jobs_tx,
            &responses_tx,
            &pending,
        );
        let response = responses_rx.recv().unwrap();
        assert_eq!(response["result"], json!({}));
    }

    #[test]
    fn capped_reader_rejects_oversize_line() {
        let input = vec![b'x'; MAX_MCP_REQUEST_BYTES + 1];
        let mut reader = std::io::BufReader::new(input.as_slice());
        assert!(matches!(
            read_capped_line(&mut reader),
            Err(ReadLineError::TooLarge)
        ));
    }

    #[test]
    fn invalid_request_and_notifications_follow_json_rpc_rules() {
        let (jobs_tx, _jobs_rx) = crossbeam_channel::bounded(1);
        let (responses_tx, responses_rx) = crossbeam_channel::bounded(8);
        let responses_tx = Responder::new(responses_tx);
        let pending = Arc::new(Mutex::new(HashMap::new()));
        let mut lifecycle = Lifecycle::Ready;
        dispatch_message(
            json!({"jsonrpc":"1.0","id":3,"method":"ping"}),
            ToolSelection::Full,
            &mut lifecycle,
            &jobs_tx,
            &responses_tx,
            &pending,
        );
        assert_eq!(responses_rx.recv().unwrap()["error"]["code"], -32600);
        dispatch_message(
            json!({"jsonrpc":"2.0","id":1.5,"method":"ping"}),
            ToolSelection::Full,
            &mut lifecycle,
            &jobs_tx,
            &responses_tx,
            &pending,
        );
        let fractional = responses_rx.recv().unwrap();
        assert!(fractional["id"].is_null());
        assert_eq!(fractional["error"]["code"], -32600);
        dispatch_message(
            json!({"jsonrpc":"2.0","method":"unknown/notification"}),
            ToolSelection::Full,
            &mut lifecycle,
            &jobs_tx,
            &responses_tx,
            &pending,
        );
        assert!(responses_rx.try_recv().is_err());
    }
    #[cfg(unix)]
    #[test]
    fn broken_stdout_stops_the_server_with_open_or_closed_stdin() {
        struct BrokenWriter;
        impl Write for BrokenWriter {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "test reader closed",
                ))
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        for keep_open in [false, true] {
            let (reader, mut input) = std::os::unix::net::UnixStream::pair().unwrap();
            let (done_tx, done_rx) = std::sync::mpsc::channel();
            let server = std::thread::spawn(move || {
                let code = run_mcp_with(
                    std::io::BufReader::new(reader),
                    BrokenWriter,
                    ToolSelection::Full,
                );
                done_tx.send(code).unwrap();
            });
            input
                .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n")
                .unwrap();
            if !keep_open {
                input.shutdown(std::net::Shutdown::Write).unwrap();
            }
            let result = done_rx.recv_timeout(Duration::from_secs(2));
            drop(input);
            server.join().unwrap();
            assert_eq!(
                result.ok(),
                Some(1),
                "stdout failure must terminate MCP even with stdin open={keep_open}"
            );
        }
    }

    /// A stdout failure ends the server, but not under a running tool: the
    /// `kettle_run` is cancelled and its child, which ignores SIGHUP and so
    /// would survive the process exiting, is stopped first.
    // Linux exercises the real supervisor binary in mcp_supervisor.rs instead;
    // current_exe() inside this unit-test binary would name the test harness.
    #[cfg(all(unix, not(target_os = "linux")))]
    #[test]
    fn a_stdout_failure_stops_running_tools_before_exiting() {
        /// Accepts the initialize response, then fails every write.
        struct FailsAfterOneLine {
            lines: usize,
        }
        impl Write for FailsAfterOneLine {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                if self.lines == 0 {
                    return Err(std::io::Error::other("test disk full"));
                }
                self.lines = self
                    .lines
                    .saturating_sub(buf.iter().filter(|&&byte| byte == b'\n').count());
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let directory = tempfile::tempdir().unwrap();
        let pid_file = directory.path().join("pid");
        let script = format!(
            "trap '' HUP; echo $$ > '{}.tmp'; mv '{0}.tmp' '{0}'; exec sleep 120",
            pid_file.display()
        );
        let (reader, mut input) = std::os::unix::net::UnixStream::pair().unwrap();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let code = run_mcp_with(
                std::io::BufReader::new(reader),
                FailsAfterOneLine { lines: 1 },
                ToolSelection::Full,
            );
            done_tx.send(code).unwrap();
        });
        for message in [
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                   "params": init_params(MCP_PROTOCOL_VERSION)}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
                "name": "kettle_run",
                "arguments": {"command": ["/bin/sh", "-c", script], "timeout_s": 300},
            }}),
        ] {
            input.write_all(format!("{message}\n").as_bytes()).unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        let pid = loop {
            if let Ok(text) = std::fs::read_to_string(&pid_file) {
                break text.trim().parse::<libc::pid_t>().unwrap();
            }
            assert!(
                Instant::now() < deadline,
                "kettle_run never started its child"
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        // Its response is the write that fails.
        input
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"ping\"}\n")
            .unwrap();
        let code = done_rx.recv_timeout(Duration::from_secs(60));
        drop(input);
        server.join().unwrap();
        assert_eq!(code.ok(), Some(1), "a stdout failure is a failure exit");
        // SAFETY: signal 0 sends nothing; it only checks that the pid exists.
        let alive = unsafe { libc::kill(pid, 0) } == 0;
        if alive {
            // SAFETY: as above, but stopping the child this test started.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        assert!(!alive, "the kettle_run child outlived the server");
    }
}
