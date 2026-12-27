//! Tabs + a binary split tree (Terminator-style tiling). Each leaf owns an
//! independent terminal; splits tile the tab area; focus moves by geometry.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use crossbeam_channel::{Receiver, Sender, TrySendError};
use kettle_config::{Config, CursorStyle, ModifyOtherKeysMode};
use kettle_core::{
    CursorShape, PtyGeometry, PtyOutputSender, TermEvent, TermMode, Terminal, TerminalCapabilities,
    Waker,
};

/// Private, in-memory settings for replaying a detected client directly.
#[derive(Clone)]
pub(crate) struct ReconnectLaunch {
    pub argv0: Option<String>,
    pub environment: kettle_remote::ConnectionEnvironment,
}

/// At the PTY reader's 64 KiB maximum chunk size, this bounds lossless recorder
/// backlog to 512 KiB per pane. The sender blocks before taking the terminal
/// lock, so backpressure cannot deadlock rendering.
const LOSSLESS_OUTPUT_QUEUE_DEPTH: usize = 8;

/// Semantic terminal events are generated while the parser holds the terminal
/// mutex, so their sender may never block. Overflow is a hostile/stalled-pane
/// condition handled explicitly by the UI instead of growing memory without a
/// limit or silently dropping protocol replies.
const TERM_EVENT_QUEUE_DEPTH: usize = 1024;

/// All UI-originated PTY input and terminal protocol replies are serialized on
/// a worker so a child that stops reading cannot block the window thread.
const PTY_INPUT_QUEUE_DEPTH: usize = 64;
const PTY_INPUT_WRITE_CHUNK_BYTES: usize = 8 * 1024;
/// One user input message other than a paste: 4 MiB with room for framing.
pub(crate) const MAX_USER_INPUT_MESSAGE_BYTES: usize = 4 * 1024 * 1024 + 64;
/// One paste: the largest `paste-max-bytes` allows, with its bracketed-paste
/// envelope. The configured limit is enforced before the paste is encoded.
pub(crate) const MAX_PASTE_MESSAGE_BYTES: usize = kettle_core::term::MAX_LOCAL_ECHO_BYTES;
const _: () = assert!(
    kettle_config::PASTE_MAX_BYTES_LIMIT + 12 <= MAX_PASTE_MESSAGE_BYTES
        && MAX_USER_INPUT_MESSAGE_BYTES <= MAX_PASTE_MESSAGE_BYTES
);
/// Leaves room for a small amount of interactive input behind a full message.
const MAX_QUEUED_USER_INPUT_BYTES: usize = MAX_USER_INPUT_MESSAGE_BYTES + 64 * 1024;
/// What a paste may queue past one ordinary message: one paste of the
/// largest size. That part is charged here, so input typed behind a large
/// paste still finds the room the user lane keeps.
const MAX_QUEUED_PASTE_EXCESS_BYTES: usize = MAX_PASTE_MESSAGE_BYTES - MAX_USER_INPUT_MESSAGE_BYTES;
// A 1 MiB OSC 52 clipboard payload expands to roughly 1.34 MiB after base64.
const MAX_PROTOCOL_REPLY_MESSAGE_BYTES: usize = 2 * 1024 * 1024;
const MAX_QUEUED_PROTOCOL_REPLY_BYTES: usize = 2 * 1024 * 1024;
/// Room the user lane keeps beyond what other input may fill, for mouse
/// releases only, so the release of a press a program received always
/// queues behind it, in order. Each release follows a press that queued
/// first, and presses stop at the ordinary limit, so a pane never owes more
/// releases than it has held buttons.
const MOUSE_RELEASE_RESERVE_DEPTH: usize = 8;
const MOUSE_RELEASE_RESERVE_BYTES: usize = MOUSE_RELEASE_RESERVE_DEPTH * MAX_MOUSE_REPORT_BYTES;
/// The longest mouse report: SGR with a four-digit button and coordinates.
const MAX_MOUSE_REPORT_BYTES: usize = 32;

/// Names Kettle sets in every pane, which config cannot override.
const KETTLE_PANE_ID: &str = "KETTLE_PANE_ID";
const KETTLE_PID: &str = "KETTLE_PID";

/// The value `name` has in a pane environment built so far: its last entry,
/// matched without case on Windows, as the child's environment is.
fn pane_variable<'a>(environment: &'a [(String, String)], name: &str) -> Option<&'a str> {
    environment
        .iter()
        .rev()
        .find(|(key, _)| {
            if cfg!(windows) {
                key.eq_ignore_ascii_case(name)
            } else {
                key == name
            }
        })
        .map(|(_, value)| value.as_str())
}

/// Where Claude Code started with `environment` over Kettle's own keeps its
/// configuration: the pane's `CLAUDE_CONFIG_DIR` and `HOME`, else Kettle's.
pub(crate) fn claude_config_for(environment: &[(String, String)]) -> Option<std::path::PathBuf> {
    let variable = |name: &str| {
        pane_variable(environment, name)
            .map(std::ffi::OsString::from)
            .or_else(|| std::env::var_os(name))
    };
    crate::agent_plugin::claude_config_dir(
        variable("CLAUDE_CONFIG_DIR").as_deref(),
        variable("HOME").as_deref(),
    )
}

/// Set the pane's Claude Code plugin directories: Kettle's plugin first when
/// `offered`, then the others the pane would have had, its configured ones or
/// else those Kettle `inherited`, less any other Kettle's plugin.
#[cfg(unix)]
fn set_claude_plugin_dirs(
    environment: &mut Vec<(String, String)>,
    offered: Option<&std::path::Path>,
    inherited: Option<String>,
) {
    let name = crate::agent_plugin::PLUGIN_DIRS_VARIABLE;
    let existing = pane_variable(environment, name)
        .map(str::to_owned)
        .or(inherited);
    if let Some(value) = crate::agent_plugin::plugin_dirs_value(offered, existing.as_deref()) {
        environment.push((name.to_string(), value));
    }
}

/// `path` with `directory`, the running Kettle's, after everything on it,
/// when none of its absolute entries holds a `kettle` this user may run
/// (as the pane's shell runs as this user); `None` to
/// leave it as it is. It never puts Kettle in front of the user's commands,
/// and never adds a directory that does not last (a translocated copy's),
/// is not absolute and UTF-8, or would split the variable, nor fills an
/// empty `PATH`.
#[cfg(unix)]
fn path_with_kettle(path: &str, directory: &std::path::Path) -> Option<String> {
    use std::os::unix::ffi::OsStrExt as _;
    let runnable = |kettle: &std::path::Path| {
        std::fs::metadata(kettle).is_ok_and(|metadata| metadata.is_file())
            && std::ffi::CString::new(kettle.as_os_str().as_bytes())
                // SAFETY: name is a live CString for this synchronous access check; X_OK is a
                // valid mode.
                .is_ok_and(|name| unsafe { libc::access(name.as_ptr(), libc::X_OK) } == 0)
    };
    let directory = crate::codex_shell::kettle_path(directory).ok()?;
    if directory.contains(':') || path.is_empty() {
        return None;
    }
    let found = path
        .split(':')
        .map(std::path::Path::new)
        .filter(|entry| entry.is_absolute())
        .any(|entry| runnable(&entry.join("kettle")));
    (!found).then(|| format!("{path}:{directory}"))
}

/// The environment a new pane starts with: the user's `env` entries, then
/// Kettle's own values, appended last so they win. `KETTLE_PANE_ID` and
/// `KETTLE_PID` name this pane and this Kettle for control clients started
/// inside it. They are hints a program can still change, never proof of
/// where a caller runs.
fn pane_environment(config: &Config, pane_id: u64, kettle_pid: u32) -> Vec<(String, String)> {
    let mut environment = config.env.clone();
    // Windows names are case-insensitive, so a differently cased user entry
    // would otherwise survive beside Kettle's.
    #[cfg(windows)]
    environment.retain(|(name, _)| {
        !name.eq_ignore_ascii_case(KETTLE_PANE_ID) && !name.eq_ignore_ascii_case(KETTLE_PID)
    });
    environment.push((KETTLE_PANE_ID.to_string(), pane_id.to_string()));
    environment.push((KETTLE_PID.to_string(), kettle_pid.to_string()));
    // `kettle` for the agents and setup commands run in the pane, from the
    // running Kettle when the `PATH` this pane gets has none.
    #[cfg(unix)]
    if config.add_kettle_to_path == kettle_config::AddKettleToPath::Auto {
        let path = pane_variable(&environment, "PATH")
            .map(str::to_owned)
            .or_else(|| std::env::var("PATH").ok());
        if let (Some(path), Ok(kettle)) = (path, std::env::current_exe())
            && let Some(directory) = kettle.parent()
            && let Some(path) = path_with_kettle(&path, directory)
        {
            environment.push(("PATH".to_string(), path));
        }
    }
    // Kettle's Claude Code plugin, checked again now, for a Claude Code
    // configured where this pane's environment says. The plugin, like the
    // variable's `:`-separated entries, is Unix-only.
    #[cfg(unix)]
    {
        let offered = crate::agent_plugin::for_new_pane(|| claude_config_for(&environment));
        // Claude Code reads the variable as UTF-8, replacing what is not, so
        // a value that is not UTF-8 is taken the same way. One with nothing
        // to change reaches the pane as it was.
        let inherited = std::env::var_os(crate::agent_plugin::PLUGIN_DIRS_VARIABLE)
            .map(|value| value.to_string_lossy().into_owned());
        set_claude_plugin_dirs(&mut environment, offered.as_deref(), inherited);
    }
    // Append after user env so the runtime capability is authoritative. The
    // terminal's existing extra-env route also carries it into WSLENV.
    environment.push((
        "KETTLE_COMPLETION_OVERLAY".to_string(),
        if config.completion_overlay == kettle_config::CompletionOverlayMode::Auto {
            "1"
        } else {
            "0"
        }
        .to_string(),
    ));
    environment
}

/// Result of attempting to enqueue input for a pane.
///
/// Keeping these states distinct is a correctness boundary: read-only is a
/// user policy, backpressure is transient and retryable, oversize is a caller
/// error, and a failed transport requires closing the pane. Conflating them
/// would make agent RPCs report every queue failure as `read_only` and let
/// GUI input disappear without feedback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum PaneInputResult {
    Queued,
    ReadOnly,
    Exited,
    KeyboardLocked,
    Backpressured,
    Oversize,
    PathNotTyped,
    Failed,
}

impl From<kettle_core::term::KeyboardInputError> for PaneInputResult {
    fn from(error: kettle_core::term::KeyboardInputError) -> Self {
        match error {
            kettle_core::term::KeyboardInputError::Locked => Self::KeyboardLocked,
            kettle_core::term::KeyboardInputError::Oversize => Self::Oversize,
            kettle_core::term::KeyboardInputError::Unavailable => Self::Failed,
        }
    }
}

impl PaneInputResult {
    #[inline]
    pub fn is_queued(self) -> bool {
        self == Self::Queued
    }

    #[inline]
    pub fn is_failed(self) -> bool {
        self == Self::Failed
    }

    /// Worst-outcome-wins, so a broadcast reports the most serious thing that
    /// happened to any of its targets. `pub(crate)` because a cross-window
    /// broadcast merges results from several muxes in `App`.
    pub(crate) fn merge(self, other: Self) -> Self {
        use PaneInputResult::{
            Backpressured, Exited, Failed, KeyboardLocked, Oversize, PathNotTyped, Queued, ReadOnly,
        };
        match (self, other) {
            (Failed, _) | (_, Failed) => Failed,
            (PathNotTyped, _) | (_, PathNotTyped) => PathNotTyped,
            (Oversize, _) | (_, Oversize) => Oversize,
            (Backpressured, _) | (_, Backpressured) => Backpressured,
            (Exited, _) | (_, Exited) => Exited,
            (ReadOnly, _) | (_, ReadOnly) => ReadOnly,
            (KeyboardLocked, _) | (_, KeyboardLocked) => KeyboardLocked,
            _ => Queued,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PasteReceiptOwners {
    pub receipt: Option<u64>,
    pub pending: Option<u64>,
}

impl From<Option<u64>> for PasteReceiptOwners {
    fn from(receipt: Option<u64>) -> Self {
        Self {
            receipt,
            pending: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PaneInputDelivery {
    pub result: PaneInputResult,
    pub accepted: bool,
    /// Whether the caller-designated receipt pane accepted its own bytes. A
    /// broadcast can succeed elsewhere while that pane rejects, which must not
    /// create success chrome or dismiss a still-valid receipt there.
    pub receipt_accepted: bool,
    pub pending_accepted: bool,
}

impl PaneInputDelivery {
    fn new() -> Self {
        Self {
            result: PaneInputResult::Queued,
            accepted: false,
            receipt_accepted: false,
            pending_accepted: false,
        }
    }

    pub(crate) fn rejected(result: PaneInputResult) -> Self {
        Self {
            result,
            ..Self::new()
        }
    }

    fn record(&mut self, result: PaneInputResult) {
        self.accepted |= result.is_queued();
        self.result = self.result.merge(result);
    }

    fn record_receipt_target(&mut self, result: PaneInputResult) {
        self.receipt_accepted |= result.is_queued();
        self.record(result);
    }

    fn record_for(
        &mut self,
        pane_id: u64,
        receipt_pane: impl Into<PasteReceiptOwners> + Copy,
        result: PaneInputResult,
    ) {
        let owners = receipt_pane.into();
        if owners.receipt == Some(pane_id) {
            self.record_receipt_target(result);
        } else {
            self.record(result);
        }
        if owners.pending == Some(pane_id) {
            self.pending_accepted |= result.is_queued();
        }
    }
}

fn pane_input_policy(failed: bool, read_only: bool, held: bool) -> Option<PaneInputResult> {
    if held {
        Some(PaneInputResult::Exited)
    } else if failed {
        Some(PaneInputResult::Failed)
    } else if read_only {
        Some(PaneInputResult::ReadOnly)
    } else {
        None
    }
}

struct QueuedPtyInput {
    bytes: Arc<[u8]>,
    echo: Option<kettle_core::term::LocalEcho>,
    queued_bytes: Arc<AtomicUsize>,
    /// A paste's bytes past one ordinary message, and the paste budget they
    /// are charged to instead of `queued_bytes`.
    paste_excess: Option<(Arc<AtomicUsize>, usize)>,
}

impl Drop for QueuedPtyInput {
    fn drop(&mut self) {
        let excess = self.paste_excess.as_ref().map_or(0, |(_, excess)| *excess);
        self.queued_bytes
            .fetch_sub(self.bytes.len() - excess, Ordering::AcqRel);
        if let Some((budget, excess)) = &self.paste_excess {
            budget.fetch_sub(*excess, Ordering::AcqRel);
        }
    }
}

struct PendingPtyInput {
    message: QueuedPtyInput,
    offset: usize,
}

impl PendingPtyInput {
    fn new(message: QueuedPtyInput) -> Self {
        Self { message, offset: 0 }
    }

    fn next_chunk(&self) -> &[u8] {
        let end = self
            .offset
            .saturating_add(PTY_INPUT_WRITE_CHUNK_BYTES)
            .min(self.message.bytes.len());
        &self.message.bytes[self.offset..end]
    }

    fn advance(&mut self, written: usize) -> bool {
        self.offset = self.offset.saturating_add(written);
        self.offset == self.message.bytes.len()
    }
}

fn run_pty_input_worker<F>(
    reply_rx: Receiver<QueuedPtyInput>,
    user_rx: Receiver<QueuedPtyInput>,
    failed: &AtomicBool,
    stop: &AtomicBool,
    waker: &Waker,
    user_backpressured: &AtomicBool,
    mut try_write: F,
) where
    F: FnMut(&[u8]) -> Result<usize>,
{
    let mut current: Option<(bool, PendingPtyInput)> = None;
    let mut prefer_reply = true;
    let mut replies_open = true;
    let mut user_open = true;
    let never_reply = crossbeam_channel::never::<QueuedPtyInput>();
    let never_user = crossbeam_channel::never::<QueuedPtyInput>();

    while !stop.load(Ordering::Acquire) {
        if current.is_none() && !prefer_reply && user_open {
            match user_rx.try_recv() {
                Ok(message) => current = Some((false, PendingPtyInput::new(message))),
                Err(crossbeam_channel::TryRecvError::Empty) => {}
                Err(crossbeam_channel::TryRecvError::Disconnected) => user_open = false,
            }
        }
        if current.is_none() && replies_open {
            match reply_rx.try_recv() {
                Ok(message) => current = Some((true, PendingPtyInput::new(message))),
                Err(crossbeam_channel::TryRecvError::Empty) => {}
                Err(crossbeam_channel::TryRecvError::Disconnected) => replies_open = false,
            }
        }
        if current.is_none() && user_open {
            match user_rx.try_recv() {
                Ok(message) => current = Some((false, PendingPtyInput::new(message))),
                Err(crossbeam_channel::TryRecvError::Empty) => {}
                Err(crossbeam_channel::TryRecvError::Disconnected) => user_open = false,
            }
        }

        if let Some((_, pending)) = current.as_mut() {
            if let Some(echo) = &mut pending.message.echo {
                match echo.poll_ready() {
                    Ok(true) => pending.message.echo = None,
                    Ok(false) => {
                        std::thread::sleep(Duration::from_millis(1));
                        continue;
                    }
                    Err(error) => {
                        log::error!("PTY local echo failed: {error}");
                        if !failed.swap(true, Ordering::AcqRel) {
                            (waker)();
                        }
                        break;
                    }
                }
            }
            match try_write(pending.next_chunk()) {
                Ok(0) => std::thread::sleep(Duration::from_millis(1)),
                Ok(written) => {
                    if current
                        .as_mut()
                        .is_some_and(|(_, pending)| pending.advance(written))
                    {
                        prefer_reply = !current.as_ref().is_some_and(|(reply, _)| *reply);
                        let was_user = current.as_ref().is_some_and(|(reply, _)| !*reply);
                        current = None;
                        if was_user && user_backpressured.swap(false, Ordering::AcqRel) {
                            (waker)();
                        }
                    }
                }
                Err(error) => {
                    log::error!("PTY input worker failed: {error:#}");
                    if !failed.swap(true, Ordering::AcqRel) {
                        (waker)();
                    }
                    break;
                }
            }
            continue;
        }

        if !replies_open && !user_open {
            break;
        }
        let reply_receiver = if replies_open {
            &reply_rx
        } else {
            &never_reply
        };
        let user_receiver = if user_open { &user_rx } else { &never_user };
        if prefer_reply {
            crossbeam_channel::select_biased! {
                recv(reply_receiver) -> message => match message {
                    Ok(message) => current = Some((true, PendingPtyInput::new(message))),
                    Err(_) => replies_open = false,
                },
                recv(user_receiver) -> message => match message {
                    Ok(message) => current = Some((false, PendingPtyInput::new(message))),
                    Err(_) => user_open = false,
                },
            }
        } else {
            crossbeam_channel::select_biased! {
                recv(user_receiver) -> message => match message {
                    Ok(message) => current = Some((false, PendingPtyInput::new(message))),
                    Err(_) => user_open = false,
                },
                recv(reply_receiver) -> message => match message {
                    Ok(message) => current = Some((true, PendingPtyInput::new(message))),
                    Err(_) => replies_open = false,
                },
            }
        }
    }
}

#[derive(Default)]
struct PendingFocusReport {
    desired: Option<bool>,
}

struct PtyInputQueue {
    pending_focus: Mutex<PendingFocusReport>,
    pending_key_releases:
        Mutex<std::collections::VecDeque<(winit::keyboard::PhysicalKey, Arc<[u8]>)>>,
    user_backpressured: Arc<AtomicBool>,
    user_tx: Sender<QueuedPtyInput>,
    reply_tx: Sender<QueuedPtyInput>,
    queued_user_bytes: Arc<AtomicUsize>,
    /// The user lane's paste bytes past one ordinary message each.
    queued_paste_excess: Arc<AtomicUsize>,
    queued_reply_bytes: Arc<AtomicUsize>,
    /// Replies dropped since one last queued: see [`Self::enqueue_reply`].
    dropped_replies: AtomicUsize,
    failed: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    waker: Waker,
}

fn write_when_room(stdin: &mut kettle_core::PtyStdin, bytes: &[u8]) -> Result<usize> {
    let written = stdin.try_write(bytes)?;
    if written != 0 {
        return Ok(written);
    }
    // Readiness wakes the writer as soon as the child drains its input.
    stdin.wait_writable(Duration::from_millis(25))?;
    stdin.try_write(bytes)
}

impl PtyInputQueue {
    fn new(term: &Terminal, waker: Waker) -> Result<Self> {
        let (user_tx, user_rx) =
            crossbeam_channel::bounded(PTY_INPUT_QUEUE_DEPTH + MOUSE_RELEASE_RESERVE_DEPTH);
        let (reply_tx, reply_rx) = crossbeam_channel::bounded(PTY_INPUT_QUEUE_DEPTH);
        let queued_user_bytes = Arc::new(AtomicUsize::new(0));
        let queued_reply_bytes = Arc::new(AtomicUsize::new(0));
        let failed = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let worker_failed = failed.clone();
        let worker_stop = stop.clone();
        let user_backpressured = Arc::new(AtomicBool::new(false));
        let worker_backpressured = user_backpressured.clone();
        let worker_waker = waker.clone();
        let mut pty_stdin = term.stdin_handle()?;
        std::thread::Builder::new()
            .name("kettle-pty-input".into())
            .spawn(move || {
                run_pty_input_worker(
                    reply_rx,
                    user_rx,
                    &worker_failed,
                    &worker_stop,
                    &worker_waker,
                    &worker_backpressured,
                    |bytes| write_when_room(&mut pty_stdin, bytes),
                );
            })
            .context("cannot spawn PTY input worker")?;
        Ok(Self {
            pending_focus: Mutex::default(),
            pending_key_releases: Mutex::default(),
            user_backpressured,
            user_tx,
            reply_tx,
            queued_user_bytes,
            queued_paste_excess: Arc::new(AtomicUsize::new(0)),
            queued_reply_bytes,
            dropped_replies: AtomicUsize::new(0),
            failed,
            stop,
            waker,
        })
    }

    #[cfg(test)]
    fn disconnected_for_test(waker: Waker) -> Self {
        let (user_tx, user_rx) =
            crossbeam_channel::bounded(PTY_INPUT_QUEUE_DEPTH + MOUSE_RELEASE_RESERVE_DEPTH);
        let (reply_tx, reply_rx) = crossbeam_channel::bounded(PTY_INPUT_QUEUE_DEPTH);
        drop(user_rx);
        drop(reply_rx);
        Self {
            pending_focus: Mutex::default(),
            pending_key_releases: Mutex::default(),
            user_backpressured: Arc::default(),
            user_tx,
            reply_tx,
            queued_user_bytes: Arc::new(AtomicUsize::new(0)),
            queued_paste_excess: Arc::new(AtomicUsize::new(0)),
            queued_reply_bytes: Arc::new(AtomicUsize::new(0)),
            dropped_replies: AtomicUsize::new(0),
            failed: Arc::new(AtomicBool::new(false)),
            stop: Arc::new(AtomicBool::new(false)),
            waker,
        }
    }

    fn enqueue_focus_report(&self, focused: bool) -> PaneInputResult {
        let mut pending = self.pending_focus.lock().unwrap_or_else(|e| e.into_inner());
        // The caller supplies focus transitions; only retries of the pending
        // transition are deduplicated here. Reporting may skip a transition.
        pending.desired = Some(focused);
        self.flush_focus_report(&mut pending)
    }

    fn flush_focus_report(&self, pending: &mut PendingFocusReport) -> PaneInputResult {
        let Some(focused) = pending.desired else {
            return PaneInputResult::Queued;
        };
        let result = self.enqueue_user_raw(Arc::from(if focused {
            &b"\x1b[I"[..]
        } else {
            &b"\x1b[O"[..]
        }));
        if result.is_queued() {
            pending.desired = None;
        }
        result
    }

    fn enqueue_key_release(
        &self,
        reporting_mode: TermMode,
        key: winit::keyboard::PhysicalKey,
        bytes: Arc<[u8]>,
    ) -> PaneInputResult {
        {
            let mut pending = self
                .pending_key_releases
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !pending.iter().any(|(kept, _)| *kept == key) {
                pending.push_back((key, bytes));
            }
        }
        self.retry_pending_reports(reporting_mode)
    }

    fn retry_pending_reports(&self, reporting_mode: TermMode) -> PaneInputResult {
        let mut pending = self.pending_focus.lock().unwrap_or_else(|e| e.into_inner());
        if !reporting_mode.contains(TermMode::FOCUS_IN_OUT) {
            pending.desired = None;
        }
        let mut releases = self
            .pending_key_releases
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !reporting_mode.contains(TermMode::REPORT_EVENT_TYPES) {
            releases.clear();
        }
        let result = self.flush_focus_report(&mut pending);
        if !result.is_queued() {
            return result;
        }
        while let Some((_, bytes)) = releases.front() {
            let result = self.enqueue_user_raw(bytes.clone());
            if !result.is_queued() {
                return result;
            }
            releases.pop_front();
        }
        PaneInputResult::Queued
    }

    fn enqueue_user(&self, reporting_mode: TermMode, bytes: Arc<[u8]>) -> PaneInputResult {
        self.enqueue_user_with_echo(reporting_mode, bytes, None, false)
    }

    /// Queue user input, or with `paste` a paste, which may be as large as
    /// [`MAX_PASTE_MESSAGE_BYTES`].
    fn enqueue_user_with_echo(
        &self,
        reporting_mode: TermMode,
        bytes: Arc<[u8]>,
        echo: Option<kettle_core::term::LocalEcho>,
        paste: bool,
    ) -> PaneInputResult {
        let result = self.retry_pending_reports(reporting_mode);
        if !result.is_queued() {
            return result;
        }
        self.enqueue_user_raw_with_echo(bytes, echo, paste)
    }

    fn enqueue_user_raw(&self, bytes: Arc<[u8]>) -> PaneInputResult {
        self.enqueue_user_raw_with_echo(bytes, None, false)
    }

    fn enqueue_user_raw_with_echo(
        &self,
        bytes: Arc<[u8]>,
        echo: Option<kettle_core::term::LocalEcho>,
        paste: bool,
    ) -> PaneInputResult {
        // A paste charges the user lane as one ordinary message at most;
        // the rest goes to the paste budget.
        let (max_message_bytes, excess) = if paste {
            let excess = bytes.len().saturating_sub(MAX_USER_INPUT_MESSAGE_BYTES);
            (MAX_PASTE_MESSAGE_BYTES, excess)
        } else {
            (MAX_USER_INPUT_MESSAGE_BYTES, 0)
        };
        let required = bytes.len() - excess;
        let result = self.enqueue(
            &self.user_tx,
            &self.queued_user_bytes,
            (max_message_bytes, MAX_QUEUED_USER_INPUT_BYTES),
            PTY_INPUT_QUEUE_DEPTH,
            (bytes, echo),
            (excess > 0).then_some((&self.queued_paste_excess, MAX_QUEUED_PASTE_EXCESS_BYTES)),
            false,
        );
        if result == PaneInputResult::Backpressured {
            self.user_backpressured.store(true, Ordering::Release);
            // Capacity can return before the retry edge is published.
            if self.user_tx.len() < PTY_INPUT_QUEUE_DEPTH
                && self.queued_user_bytes.load(Ordering::Acquire)
                    <= MAX_QUEUED_USER_INPUT_BYTES.saturating_sub(required)
                && self.queued_paste_excess.load(Ordering::Acquire)
                    <= MAX_QUEUED_PASTE_EXCESS_BYTES.saturating_sub(excess)
            {
                (self.waker)();
            }
        }
        result
    }

    /// Queue a mouse release on the user lane, from the room only releases
    /// may use, so it lands behind its press even when other input filled
    /// the lane.
    fn enqueue_mouse_release(&self, bytes: Arc<[u8]>) -> PaneInputResult {
        self.enqueue(
            &self.user_tx,
            &self.queued_user_bytes,
            (
                MAX_MOUSE_REPORT_BYTES,
                MAX_QUEUED_USER_INPUT_BYTES + MOUSE_RELEASE_RESERVE_BYTES,
            ),
            PTY_INPUT_QUEUE_DEPTH + MOUSE_RELEASE_RESERVE_DEPTH,
            (bytes, None),
            None,
            false,
        )
    }

    /// Queue a terminal reply for the program to read. The lane fills only
    /// when the program has stopped reading its input, as when `cat` prints a
    /// binary file full of queries, so a reply that finds it full is one
    /// nothing is waiting for: it is dropped, and memory stays bounded by the
    /// lane's depth and byte budget. Only a writer that is gone fails the pane.
    fn enqueue_reply(&self, bytes: Arc<[u8]>) -> PaneInputResult {
        let result = self.enqueue(
            &self.reply_tx,
            &self.queued_reply_bytes,
            (
                MAX_PROTOCOL_REPLY_MESSAGE_BYTES,
                MAX_QUEUED_PROTOCOL_REPLY_BYTES,
            ),
            PTY_INPUT_QUEUE_DEPTH,
            (bytes, None),
            None,
            false,
        );
        match result {
            // A run of drops ends once the program has read everything queued
            // before this reply, not each time one slot frees.
            PaneInputResult::Queued if self.reply_tx.len() <= 1 => {
                let dropped = self.dropped_replies.swap(0, Ordering::AcqRel);
                if dropped > 0 {
                    log::warn!("dropped {dropped} terminal replies the program did not read");
                }
            }
            PaneInputResult::Queued => {}
            PaneInputResult::Backpressured | PaneInputResult::Oversize => {
                if self.dropped_replies.fetch_add(1, Ordering::AcqRel) == 0 {
                    log::warn!("dropping terminal replies: the program is not reading its input");
                }
            }
            PaneInputResult::ReadOnly
            | PaneInputResult::Exited
            | PaneInputResult::KeyboardLocked
            | PaneInputResult::PathNotTyped
            | PaneInputResult::Failed => {}
        }
        result
    }

    /// Queue `bytes` on a lane: refused past `max_message_bytes` for one
    /// message, `max_queued_bytes` in all, or `max_depth` messages waiting.
    /// With a paste `budget`, the bytes past one ordinary message are
    /// charged to it, at most its `max` in all, instead of to the lane.
    #[allow(clippy::too_many_arguments)]
    fn enqueue(
        &self,
        tx: &Sender<QueuedPtyInput>,
        queued_bytes: &Arc<AtomicUsize>,
        (max_message_bytes, max_queued_bytes): (usize, usize),
        max_depth: usize,
        (bytes, echo): (Arc<[u8]>, Option<kettle_core::term::LocalEcho>),
        budget: Option<(&Arc<AtomicUsize>, usize)>,
        fail_on_reject: bool,
    ) -> PaneInputResult {
        if bytes.is_empty() {
            return if self.failed.load(Ordering::Acquire) {
                PaneInputResult::Failed
            } else {
                PaneInputResult::Queued
            };
        }
        if self.failed.load(Ordering::Acquire) {
            return PaneInputResult::Failed;
        }
        if bytes.len() > max_message_bytes {
            if fail_on_reject {
                self.fail();
                return PaneInputResult::Failed;
            }
            return PaneInputResult::Oversize;
        }
        // Only the window thread queues input, and the worker only drains, so
        // a lane checked below its depth stays there for this message.
        if tx.len() >= max_depth {
            if fail_on_reject {
                self.fail();
                return PaneInputResult::Failed;
            }
            return PaneInputResult::Backpressured;
        }
        let excess = budget.map_or(0, |_| {
            bytes.len().saturating_sub(MAX_USER_INPUT_MESSAGE_BYTES)
        });
        let charged = bytes.len() - excess;
        let reserve = |counter: &AtomicUsize, amount: usize, max: usize| {
            counter
                .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                    current.checked_add(amount).filter(|next| *next <= max)
                })
                .is_ok()
        };
        let reserved = reserve(queued_bytes, charged, max_queued_bytes)
            && match budget {
                Some((budget, max)) if excess > 0 => {
                    reserve(budget, excess, max) || {
                        queued_bytes.fetch_sub(charged, Ordering::AcqRel);
                        false
                    }
                }
                _ => true,
            };
        if !reserved {
            if fail_on_reject {
                self.fail();
                return PaneInputResult::Failed;
            }
            return PaneInputResult::Backpressured;
        }

        let message = QueuedPtyInput {
            bytes,
            echo,
            queued_bytes: queued_bytes.clone(),
            paste_excess: budget
                .filter(|_| excess > 0)
                .map(|(budget, _)| (budget.clone(), excess)),
        };
        match tx.try_send(message) {
            Ok(()) => PaneInputResult::Queued,
            Err(TrySendError::Full(_)) => {
                // The unsent message releases its byte reservation on drop.
                if fail_on_reject {
                    self.fail();
                    PaneInputResult::Failed
                } else {
                    PaneInputResult::Backpressured
                }
            }
            Err(TrySendError::Disconnected(_)) => {
                // A disconnected worker is terminal even for user input; no
                // retry can succeed and drain_events must tear the pane down.
                self.fail();
                PaneInputResult::Failed
            }
        }
    }

    fn fail(&self) {
        if !self.failed.swap(true, Ordering::AcqRel) {
            (self.waker)();
        }
    }

    fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }
}

impl Drop for PtyInputQueue {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

/// The SSH launcher's argv for `target`: `ssh -t -- <target>`, or `None` when
/// the target fails `is_valid_ssh_target`. The `--` ends ssh's options, so even
/// a target that slipped past validation could not be read as one (`-oX`).
/// Pure, so the exact argv is tested.
pub(crate) fn ssh_tab_argv(target: &str) -> Option<Vec<String>> {
    kettle_config::ssh_config::is_valid_ssh_target(target).then(|| {
        ["ssh", "-t", "--", target]
            .into_iter()
            .map(str::to_string)
            .collect()
    })
}

/// Initial pane title seeded from the launching argv before the program's
/// first OSC 2. Plain shells get the placeholder "kettle", and the
/// cwd-basename fallback fills in for them once OSC 7 arrives. SSH panes have
/// no local cwd, so they show the target (`ssh me@box`) to tell them apart
/// while connecting. Any other `-e PROG` (e.g. `kettle -e htop`) shows the
/// program's basename, since the user named it and many TUIs (htop, top,
/// less, vim's default) never emit OSC 2 and have no usable cwd to fall back
/// on. Pure so the argv-to-title decision is unit-tested.
fn initial_pane_title(argv: &[String]) -> String {
    let Some(arg0) = argv.first().map(String::as_str) else {
        return "kettle".into();
    };
    if arg0 == "ssh" {
        return kettle_remote::detect_ssh(argv)
            .map(|context| kettle_remote::format_remote_title(&context))
            .unwrap_or_else(|| "ssh".into());
    }
    // Basename of the program path — `/usr/bin/htop` → `htop`. Falls back
    // to the raw arg if it has no path separators.
    let base = std::path::Path::new(arg0)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(arg0);
    // Shells are intentionally placeholders: the cwd-basename fallback
    // (`~/repos/kettle` → `kettle`) is more useful than the literal "bash".
    if is_known_shell(base) {
        return "kettle".into();
    }
    base.to_string()
}

fn is_known_shell(program: &str) -> bool {
    const SHELLS: &[&str] = &[
        "sh",
        "bash",
        "zsh",
        "fish",
        "dash",
        "ash",
        "ksh",
        "csh",
        "tcsh",
        "nu",
        "elvish",
        "xonsh",
        "pwsh",
        "powershell",
        "cmd",
        "cmd.exe",
        "powershell.exe",
        "pwsh.exe",
    ];
    SHELLS.contains(&program)
}

/// Whether a foreground argv identifies a composer known to understand
/// Kettle's pre-negotiation modified-Enter fallback.
///
/// This is deliberately an allowlist, not "anything that is not a shell".
/// Python, psql, gdb, and countless other readline/libedit programs also put
/// the PTY in noncanonical mode and would print the tail of an unsolicited
/// xterm sequence. Unknown programs get plain Enter until they negotiate a
/// standard xterm/Kitty keyboard protocol; `modify-other-keys = always`
/// remains the explicit compatibility escape hatch.
#[cfg(any(unix, windows, test))]
fn argv_accepts_unnegotiated_modified_enter(argv: &[String]) -> bool {
    kettle_remote::argv_accepts_unnegotiated_modified_enter(argv)
}

#[cfg(any(unix, test))]
fn unix_foreground_program_acceptance(
    foreground_pid: Option<u32>,
    child_pid: Option<u32>,
    launch_argv: &[String],
    snapshot: Option<&kettle_remote::ForegroundProcess>,
) -> Option<bool> {
    let pid = foreground_pid?;
    snapshot
        .filter(|process| process.pid == pid)
        .map(|process| argv_accepts_unnegotiated_modified_enter(&process.argv))
        .or_else(|| {
            (child_pid == Some(pid)).then(|| argv_accepts_unnegotiated_modified_enter(launch_argv))
        })
}

/// Map the kettle config cursor style to the engine's seed shape. `Bar` and
/// `Beam` are the same thing under different names (vertical thin stroke);
/// the engine has more variants (`HollowBlock`, `Hidden`) that only ever
/// arrive via DECSCUSR from a running program, so they're never the
/// *default*.
fn engine_cursor_shape(s: CursorStyle) -> CursorShape {
    match s {
        CursorStyle::Block => CursorShape::Block,
        CursorStyle::Underline => CursorShape::Underline,
        CursorStyle::Bar => CursorShape::Beam,
    }
}

fn unnegotiated_modified_enter(mode: ModifyOtherKeysMode) -> bool {
    mode == ModifyOtherKeysMode::Always
}

use crate::pane_partition::{
    LaneRequest, LaneSide, LayoutStyle, PanePartition, fraction_at_edge, partition_leaf,
};
use crate::session::{MAX_RESTORE_PANES, SNode, STab, Session, WindowGroup};

/// Pixel rectangle: `(x, y, w, h)`.
pub type Rect = (f32, f32, f32, f32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    /// Children placed side-by-side (vertical divider between them).
    Horizontal,
    /// Children stacked (horizontal divider between them).
    Vertical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PaneTitleOrigin {
    Placeholder,
    ExplicitLaunch,
    Osc,
    Remote,
    /// The user named this pane by hand.
    ///
    /// Without this variant, the next OSC 0/2 would overwrite the name, and
    /// bash and zsh send one on EVERY prompt. Terminator keeps the equivalent
    /// state as `titlebar.set_custom_string`, and its editable label no-ops
    /// while custom (editablelabel.py:60-64).
    Manual,
}

#[cfg(windows)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum PtyOutputClosePhase {
    #[default]
    NotStarted,
    InProgress(std::time::Instant),
    Failed {
        retry_at: std::time::Instant,
    },
}

#[derive(Default)]
pub(crate) struct Osc52NoticeState {
    pub message: Option<String>,
    pub copy_deadline: Option<std::time::Instant>,
    pub revision: u64,
    pub last_copy: Option<std::time::Instant>,
    pub denied_read: bool,
    pub denied_write: bool,
}

pub struct Pane {
    pub(crate) osc52_notice: Osc52NoticeState,
    /// The Shift hint was shown for this pane since its program turned mouse
    /// reporting on. Cleared when the program turns it off.
    pub(crate) mouse_override_hinted: bool,
    pub inline_cards: kettle_render::InlineCards,
    pub term: Terminal,
    /// The pane's own child process, read right after spawning it. Only this
    /// thread reaps that child, and only later, so the pid still names it:
    /// the identity can never belong to a process that reused the pid. A
    /// control caller is verified in this pane when this process is one of
    /// its ancestors. `None` when the OS would not describe the child.
    pub caller_root: Option<kettle_ctl::process::ProcessIdentity>,
    pub rx: Receiver<TermEvent>,
    pty_input: PtyInputQueue,
    user_input_generation: AtomicU64,
    /// Whether the last keyboard or paste input queued here was typed text:
    /// one key's worth of printable characters or a backspace, not Enter, Tab,
    /// a control chord, an escape sequence or a paste of any length. The
    /// window reads it when it records a keystroke; only typed text is
    /// followed by the typed-echo counts and settle (see `crate::typed_echo`).
    last_input_typed_text: AtomicBool,
    /// The bell rang while this pane was its window's focused pane and the
    /// user has not answered it: drives the bell mark on the active tab and
    /// on this pane's titlebar. The next key, IME commit or paste written to
    /// the pane answers it, as do a pointer press in the pane and focus
    /// moving to another pane or tab. OS window focus does not: a bell that
    /// rang while the user was in another app is still marked when they come
    /// back. Atomic because the input path writes through `&self`.
    focused_bell: AtomicBool,
    /// Terminator plugin parity: optional output sidechannel, `Some` when a
    /// LuaEngine or the recorder needs PTY output. The App drains it each
    /// tick, feeds any recorder, and fires LuaEvent::Output(pane_id, bytes).
    pub output_rx: Option<Receiver<Vec<u8>>>,
    pub title: String,
    /// Whether `title` is still the generated seed (no genuine OSC 2 title has
    /// arrived). Tab/window/pane labels treat a placeholder title as "show the
    /// cwd instead". This also lets us IGNORE the bogus full-exe path that
    /// conhost/ConPTY injects as the startup OSC 2 title for a native Windows
    /// shell (it would otherwise outrank the cwd). Set `false` the instant any
    /// real OSC 2 title is stored, so a program-set title is never suppressed.
    /// Seeded `true` only for generic-shell panes (see `spawn_pane`).
    pub title_is_placeholder: bool,
    pub(crate) title_origin: PaneTitleOrigin,
    pub(crate) title_before_remote: Option<(String, PaneTitleOrigin)>,
    /// Terminator parity: per-pane named broadcast group, or `None` for no
    /// group (Terminator default). While `Mux::broadcast` is
    /// `BroadcastScope::Group(name)`, input goes to every pane in that group.
    ///
    /// Unlike per-tab broadcast (`BroadcastScope::Tab`), a named group can
    /// span tabs and be enabled selectively. Per-tab broadcast remains the
    /// quick-toggle path.
    pub group_name: Option<String>,
    departed_window_group: Option<WindowGroup>,
    /// Terminator parity (`icon_bell`): this pane rang its bell and the user
    /// has not looked at it since.
    ///
    /// Drives the titlebar bell indicator. Latched like the tab's: set when the
    /// bell rings in a pane the user is not looking at, cleared when they focus
    /// it.
    pub bell: bool,
    pub closed: bool,
    /// Marks a pane deliberately KEPT on screen after its shell exited
    /// (`exit-action = hold`). `reap()` skips it until the user explicitly
    /// closes it (which sets `closed`).
    pub held: bool,
    pub exit_code: Option<u32>,
    pub close_on_success: bool,
    /// A held pane keeps its grid but must not keep an exited direct child as a
    /// zombie. `false` means the ordered PTY exit arrived before `try_wait`
    /// could collect the process and about-to-wait must retry on a bounded
    /// cadence.
    pub held_child_reaped: bool,
    /// The UI consumed the PTY's exit event after the reader drained preceding
    /// output. Reaping from a direct process-status poll would race that event
    /// and could drop a fast pane before its final bytes or `exit-action`
    /// policy are applied.
    pub exit_observed: bool,
    /// When this pane's program was spawned.
    pub(crate) spawned_at: std::time::Instant,
    /// The delay `exit-action = restart` waited before spawning this pane,
    /// when it did.
    pub(crate) restart_backoff: Option<std::time::Duration>,
    /// Windows ConPTY close was started after the direct child exited but EOF
    /// did not arrive within the bounded drain window. Unix enforces the same
    /// bound in its pollable PTY pump.
    #[cfg(windows)]
    pub pty_output_close_phase: PtyOutputClosePhase,
    /// PTY output generation observed at the previous full redraw. This is the
    /// lock-free edge for tab activity and `scroll-on-output`; `None` keeps the
    /// first frame from treating pre-spawn output as new activity.
    pub last_output_generation: Option<u64>,
    /// Launching argv ([] means the configured shell). Kept so
    /// `Action::UndoCloseTab` reopens SSH and `-e PROG` tabs as the same
    /// connection or TUI, not a generic shell. The closed-tab snapshot records
    /// later cwd changes itself.
    pub argv: Vec<String>,
    /// Captured connection settings never enter session files.
    pub(crate) reconnect_launch: Option<ReconnectLaunch>,
    /// Most recently detected SSH/container context, updated by the background
    /// process scanner. `None` means no context was detected or the scanner has
    /// not run yet. A detected context supplies the pane title prefix. The
    /// reconnect menu entry appears only when command construction succeeds.
    pub remote_context: Option<kettle_remote::RemoteContext>,
    /// Latest bounded process-scan result for the program currently attached
    /// to the PTY. Unix input policy accepts it only when its pid still matches
    /// a fresh `tcgetpgrp` snapshot; Windows combines it with OSC 133 state.
    pub foreground_process: Option<kettle_remote::ForegroundProcess>,
    /// Media shown in this pane with `show`. It moves with the pane, into
    /// another window too.
    pub media_shelf: crate::media::Shelf,
    /// Agent-first: set while an agent control connection has
    /// targeted this pane (a mutating method or `subscribe`). Drives the
    /// titlebar agent badge; cleared when the last attached connection drops.
    pub agent_attached: bool,
    /// Terminator parity, terminal_popup_menu.py "Read only": when
    /// true, user input (keystrokes / paste / broadcast) is dropped before it
    /// reaches this pane's PTY — the child keeps producing output, but the pane
    /// can't be typed into. Toggled via `Action::TogglePaneReadOnly` or the
    /// right-click "Read only" item; shown as `[RO]` in the titlebar.
    pub read_only: bool,
    /// Completion integration is negotiated when this shell starts. Config
    /// reloads affect new panes only, so an existing Fish/PowerShell wrapper
    /// never keeps intercepting Tab while its visible card disappears.
    pub completion_overlay: bool,
}

impl Pane {
    pub(crate) fn set_group(&mut self, name: Option<String>) {
        self.group_name = name;
        self.departed_window_group = None;
    }

    /// Everything now in the primary grid may be a remote session's output:
    /// keep it out of the saved output (see [`Pane::remote_output_end`]).
    pub(crate) fn note_remote_output_ended(&mut self) {
        self.term.exclude_output_so_far();
    }

    /// Document row (see `kettle_core::restore::primary_end_row`) before which
    /// this pane's primary grid may still hold a remote session's output,
    /// recorded when the pane stops counting as remote, or when restore
    /// replays output saved as remote. It never moves back over that output,
    /// and a width change carries it with the rewrapped rows, so with
    /// `restore-scrollback-remote` off those rows stay out of the saved output
    /// after `ssh` exits, until eviction, a scrollback clear or a reset has
    /// taken every one of them out of the grid.
    pub(crate) fn remote_output_end(&self) -> Option<u64> {
        self.term.excluded_output_end()
    }

    #[cfg(test)]
    pub(crate) fn capture_input_for_test(&mut self) -> impl Fn() -> Vec<Vec<u8>> + use<> {
        let (user_tx, user_rx) = crossbeam_channel::bounded(PTY_INPUT_QUEUE_DEPTH);
        self.pty_input.user_tx = user_tx;
        move || user_rx.try_iter().map(|item| item.bytes.to_vec()).collect()
    }

    /// See `last_input_typed_text`.
    pub(crate) fn last_input_was_typed_text(&self) -> bool {
        self.last_input_typed_text.load(Ordering::Relaxed)
    }

    pub(crate) fn input_generation(&self) -> u64 {
        self.user_input_generation.load(Ordering::Relaxed)
    }

    /// See `focused_bell`.
    pub(crate) fn focused_bell(&self) -> bool {
        self.focused_bell.load(Ordering::Relaxed)
    }

    /// The user answered this pane's focused bell (see `focused_bell`).
    pub(crate) fn answer_focused_bell(&self) {
        self.focused_bell.store(false, Ordering::Relaxed);
    }

    /// Live terminal mode adjusted by Kettle's pre-negotiation modified-Enter
    /// policy for this pane. Protocol bits selected by the application remain
    /// untouched and therefore retain precedence in the encoder.
    pub(crate) fn effective_key_mode(
        &self,
        policy: ModifyOtherKeysMode,
        sample_automatic_context: bool,
    ) -> kettle_core::TermMode {
        let enable_fallback = match policy {
            ModifyOtherKeysMode::Always => true,
            ModifyOtherKeysMode::Off => false,
            ModifyOtherKeysMode::Auto if sample_automatic_context => {
                modified_enter_fallback(policy, self.modified_enter_context())
            }
            ModifyOtherKeysMode::Auto => false,
        };
        let mut mode = self
            .term
            .term
            .lock()
            .ok()
            .map(|term| *term.mode())
            .unwrap_or_else(kettle_core::TermMode::empty);
        mode.set(
            kettle_core::TermMode::UNNEGOTIATED_MODIFIED_ENTER,
            enable_fallback,
        );
        mode
    }

    fn modified_enter_context(&self) -> ModifiedEnterContext {
        #[cfg(unix)]
        {
            // Noncanonical mode alone is not evidence of a TUI: zsh, nested
            // shells, and readline REPLs all use it too. Pair a fresh
            // foreground process-group id with the bounded background process
            // snapshot, and accept only a known composer. A stale or missing
            // snapshot returns plain CR.
            let foreground_program = unix_foreground_program_acceptance(
                self.term.foreground_process_group().ok(),
                self.term.child_pid(),
                &self.argv,
                self.foreground_process.as_ref(),
            );
            let context = ModifiedEnterContext::UnixPty {
                canonical: self.term.input_is_canonical().ok(),
                foreground_program,
            };
            log::trace!("modified-Enter auto context: {context:?}");
            context
        }
        #[cfg(windows)]
        {
            ModifiedEnterContext::WindowsShell {
                activity: self.term.shell_activity(),
                foreground_program: self
                    .foreground_process
                    .as_ref()
                    .map(|process| argv_accepts_unnegotiated_modified_enter(&process.argv)),
                launch_program: argv_accepts_unnegotiated_modified_enter(&self.argv),
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            ModifiedEnterContext::Unsupported
        }
    }

    pub(crate) fn path_argv(&self) -> &[String] {
        path_argv_with_default(&self.argv, self.term.default_shell_program.as_ref())
    }

    /// Why this pane refuses user input, if it does: its PTY input failed, or
    /// it is read-only or held after its shell exited. [`Self::feed_input`]
    /// and the broadcast outlines (`BroadcastRoles`) read the same answer, so
    /// a pane is outlined as receiving exactly when broadcast input reaches it.
    pub(crate) fn input_refusal(&self) -> Option<PaneInputResult> {
        pane_input_policy(self.pty_input.failed(), self.read_only, self.held)
    }

    /// Terminator parity: write user-originated input (keystroke /
    /// paste / IME / drag-drop / send-text) to the PTY, honoring the read-only
    /// toggle. Returns the explicit enqueue outcome. VTE
    /// `feed_child` + `input-enabled` semantics: read-only blocks the *user*
    /// (and anything acting as the user — Lua send_text, remote.cmd, agent
    /// `send_text`/`run_command`), NOT the terminal protocol. Both paths share
    /// the bounded PTY-input worker so neither can block the UI.
    pub fn feed_input(&self, bytes: &[u8]) -> PaneInputResult {
        if let Some(result) = self.input_refusal() {
            return result;
        }
        if bytes.len() > MAX_USER_INPUT_MESSAGE_BYTES {
            return PaneInputResult::Oversize;
        }
        self.feed_input_shared(Arc::from(bytes))
    }

    /// Queue the release of a mouse press this pane's program received, from
    /// the room its input keeps for releases, so a full queue never leaves
    /// the program holding the press.
    pub fn feed_mouse_release(&self, bytes: &[u8]) -> PaneInputResult {
        if let Some(result) = self.input_refusal() {
            return result;
        }
        let bytes: Arc<[u8]> = Arc::from(bytes);
        self.term
            .with_completion_input_admission(&[bytes.as_ref()], || {
                let result = self.pty_input.enqueue_mouse_release(bytes.clone());
                self.record_user_input(result, !bytes.is_empty());
                (result, result.is_queued())
            })
    }

    pub fn feed_input_shared(&self, bytes: Arc<[u8]>) -> PaneInputResult {
        let typed_text = crate::typed_echo::is_typed_text(&bytes);
        self.feed_user_input(bytes, typed_text, false)
    }

    /// Write a paste, or keys replayed in one block after one, as user input.
    /// It is the same input as [`Self::feed_input`] except that it is never
    /// typed text, however short: a paste is not one keystroke, so it never
    /// teaches or arms the typed-echo settle (`crate::typed_echo`). A paste
    /// may be as large as [`MAX_PASTE_MESSAGE_BYTES`]; the caller holds it to
    /// `paste-max-bytes`.
    pub fn feed_paste(&self, bytes: &[u8]) -> PaneInputResult {
        if let Some(result) = self.input_refusal() {
            return result;
        }
        if bytes.len() > MAX_PASTE_MESSAGE_BYTES {
            return PaneInputResult::Oversize;
        }
        self.feed_paste_shared(Arc::from(bytes))
    }

    /// [`Self::feed_paste`] for a payload shared between panes.
    pub fn feed_paste_shared(&self, bytes: Arc<[u8]>) -> PaneInputResult {
        self.feed_user_input(bytes, false, true)
    }

    fn feed_user_input(&self, bytes: Arc<[u8]>, typed_text: bool, paste: bool) -> PaneInputResult {
        if let Some(result) = self.input_refusal() {
            return result;
        }
        let input = bytes.as_ref();
        let reporting_mode = self.input_reporting_mode();
        self.term
            .with_keyboard_input_admission(&[input], bytes.clone(), |echo| {
                let result = self.pty_input.enqueue_user_with_echo(
                    reporting_mode,
                    bytes.clone(),
                    echo,
                    paste,
                );
                self.record_user_input(result, !bytes.is_empty());
                self.record_typed_text(result, typed_text);
                self.record_bell_answer(result, !bytes.is_empty());
                (result, result.is_queued())
            })
            .unwrap_or_else(PaneInputResult::from)
    }

    /// Admit an already validated synthetic key batch as one queue item while
    /// retaining each key boundary for completion request accounting.
    pub fn feed_key_inputs(&self, inputs: &[Vec<u8>]) -> PaneInputResult {
        if let Some(result) = self.input_refusal() {
            return result;
        }
        let Some(total) = inputs
            .iter()
            .try_fold(0usize, |total, input| total.checked_add(input.len()))
        else {
            return PaneInputResult::Oversize;
        };
        if total > MAX_USER_INPUT_MESSAGE_BYTES {
            return PaneInputResult::Oversize;
        }
        let mut joined = Vec::with_capacity(total);
        for input in inputs {
            joined.extend_from_slice(input);
        }
        let boundaries: Vec<&[u8]> = inputs.iter().map(Vec::as_slice).collect();
        let reporting_mode = self.input_reporting_mode();
        let nonempty = !joined.is_empty();
        let typed_text = inputs
            .iter()
            .all(|input| crate::typed_echo::is_typed_text(input));
        let joined: Arc<[u8]> = Arc::from(joined);
        self.term
            .with_keyboard_input_admission(&boundaries, joined.clone(), |echo| {
                let result =
                    self.pty_input
                        .enqueue_user_with_echo(reporting_mode, joined, echo, false);
                self.record_user_input(result, nonempty);
                self.record_typed_text(result, nonempty && typed_text);
                self.record_bell_answer(result, nonempty);
                (result, result.is_queued())
            })
            .unwrap_or_else(PaneInputResult::from)
    }

    /// Mouse reports are protocol input, so KAM and SRM do not affect them.
    pub fn feed_pointer_input(&self, bytes: &[u8]) -> PaneInputResult {
        if let Some(result) = self.input_refusal() {
            return result;
        }
        if bytes.len() > MAX_USER_INPUT_MESSAGE_BYTES {
            return PaneInputResult::Oversize;
        }
        let reporting_mode = self.input_reporting_mode();
        self.term.with_completion_input_admission(&[bytes], || {
            let result = self
                .pty_input
                .enqueue_user(reporting_mode, Arc::from(bytes));
            self.record_user_input(result, !bytes.is_empty());
            (result, result.is_queued())
        })
    }

    fn record_typed_text(&self, result: PaneInputResult, typed_text: bool) {
        if result.is_queued() {
            self.last_input_typed_text
                .store(typed_text, Ordering::Relaxed);
        }
    }

    /// Keys, IME commits and pastes the pane accepted answer its focused
    /// bell. Pointer reports do not (motion would clear it on hover; a press
    /// answers it in the window's own press path), and neither do key
    /// releases, which can belong to the key that made the bell ring.
    fn record_bell_answer(&self, result: PaneInputResult, nonempty: bool) {
        if result.is_queued() && nonempty {
            self.answer_focused_bell();
        }
    }

    fn record_user_input(&self, result: PaneInputResult, nonempty: bool) {
        if result.is_queued() && nonempty {
            self.user_input_generation.fetch_add(1, Ordering::Relaxed);
            // Lock-free: the reader thread applies it under the terminal lock.
            self.term.note_restore_guard_user_input();
        }
    }

    /// Queue DEC focus reporting in the chronological user-input lane without
    /// classifying it as an editor mutation. `CSI I` / `CSI O` are generated by
    /// Kettle after an OS focus event, not typed text; treating them as text
    /// would consume the first managed completion sync before PowerShell's
    /// initial prompt crosses ConPTY. Keep the user lane so a report cannot jump
    /// ahead of already queued keystrokes.
    pub fn feed_focus_report(&self, focused: bool) -> PaneInputResult {
        if let Some(result) = self.input_refusal() {
            return result;
        }
        self.pty_input.enqueue_focus_report(focused)
    }

    pub(crate) fn retry_pending_reports(&self) -> PaneInputResult {
        self.pty_input
            .retry_pending_reports(self.input_reporting_mode())
    }

    fn input_reporting_mode(&self) -> TermMode {
        self.term
            .term
            .lock()
            .ok()
            .map(|term| *term.mode())
            .unwrap_or_default()
    }

    pub(crate) fn feed_key_release(
        &self,
        key: winit::keyboard::PhysicalKey,
        bytes: Arc<[u8]>,
    ) -> PaneInputResult {
        let result = self
            .pty_input
            .enqueue_key_release(self.input_reporting_mode(), key, bytes);
        self.record_user_input(result, true);
        result
    }

    /// Queue a terminal-protocol reply or report irrespective of read-only
    /// mode. A reply the program is not reading is dropped; failure (the
    /// input worker is gone, or Kettle built an oversized reply) is sticky and
    /// causes the pane to be torn down.
    pub fn queue_protocol_reply(&self, bytes: &[u8]) -> PaneInputResult {
        if bytes.len() > MAX_PROTOCOL_REPLY_MESSAGE_BYTES {
            self.pty_input.fail();
            return PaneInputResult::Failed;
        }
        self.pty_input.enqueue_reply(Arc::from(bytes))
    }

    pub fn pty_input_failed(&self) -> bool {
        self.pty_input.failed()
    }

    #[cfg(all(test, unix))]
    pub(crate) fn disconnect_pty_input_for_test(&mut self) {
        self.pty_input = PtyInputQueue::disconnected_for_test(Arc::new(|| {}));
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ModifiedEnterContext {
    #[cfg(any(unix, test))]
    UnixPty {
        canonical: Option<bool>,
        foreground_program: Option<bool>,
    },
    #[cfg(any(windows, test))]
    WindowsShell {
        activity: kettle_core::ShellActivity,
        foreground_program: Option<bool>,
        launch_program: bool,
    },
    #[cfg(any(not(any(unix, windows)), test))]
    Unsupported,
}

fn modified_enter_fallback(policy: ModifyOtherKeysMode, context: ModifiedEnterContext) -> bool {
    match policy {
        ModifyOtherKeysMode::Always => true,
        ModifyOtherKeysMode::Off => false,
        ModifyOtherKeysMode::Auto => match context {
            #[cfg(any(unix, test))]
            ModifiedEnterContext::UnixPty {
                canonical: Some(false),
                foreground_program: Some(true),
            } => true,
            #[cfg(any(windows, test))]
            ModifiedEnterContext::WindowsShell {
                activity: kettle_core::ShellActivity::Running,
                foreground_program: Some(true),
                ..
            } => true,
            #[cfg(any(windows, test))]
            ModifiedEnterContext::WindowsShell {
                launch_program: true,
                ..
            } => true,
            #[cfg(any(unix, test))]
            ModifiedEnterContext::UnixPty { .. } => false,
            #[cfg(any(windows, test))]
            ModifiedEnterContext::WindowsShell { .. } => false,
            #[cfg(any(not(any(unix, windows)), test))]
            ModifiedEnterContext::Unsupported => false,
        },
    }
}

/// Pure reap predicate. A pane is removed when explicitly closed (Close /
/// Restart / ClosePane set `closed`) OR after the UI consumes its drained PTY
/// exit event and it is not being HELD on screen (`exit-action = hold`). A raw
/// child-status poll is deliberately insufficient: it can win before the
/// reader publishes the child's final output and before exit policy runs.
pub(crate) fn is_reapable(closed: bool, held: bool, exit_observed: bool) -> bool {
    closed || (!held && exit_observed)
}

/// What one [`Mux::reap`] pass changed.
///
/// `layout_changed` is the signal a caller needs to re-drive PTY geometry. A
/// reap prunes the dead pane out of the split tree and the surviving sibling
/// inherits the whole rectangle, but its PTY is still sized for the split. The
/// renderer paints from a live layout so it looks right; the child process is
/// never told, gets no `SIGWINCH`, and keeps drawing into the old box.
pub struct ReapOutcome {
    /// No tabs are left, so the window has nothing to show.
    pub mux_empty: bool,
    /// At least one pane was removed, so some pane's rectangle grew.
    pub layout_changed: bool,
}

/// Whether splitting a pane launched as `argv` should start the configured
/// shell instead of repeating that launch.
///
/// A pane with no argv is already the shell. Beyond that, kettle clones an
/// ordinary shell launch but deliberately falls back for a *direct* one — an
/// editor, an agent CLI — so the new pane is somewhere to work rather than a
/// second copy of the program you were reading. Terminator has no such
/// distinction: `always_split_with_profile` forces the new terminal onto the
/// parent's profile, custom command and all (`paned.py`), and setting it here
/// asks for exactly that.
pub(crate) fn split_falls_back_to_shell(argv: &[String], always_with_profile: bool) -> bool {
    argv.is_empty() || (!always_with_profile && direct_launch_splits_to_shell(argv))
}

#[derive(Clone)]
pub enum Node {
    Leaf(u64),
    Split {
        dir: Dir,
        /// Fraction of the area given to child `a`. Kept strictly inside
        /// `(0, 1)`; how small a pane may actually get is decided in pixels by
        /// [`split_extent_px`], not by this number.
        ratio: f32,
        a: Box<Node>,
        b: Box<Node>,
    },
}

impl Node {
    fn first_leaf(&self) -> u64 {
        match self {
            Node::Leaf(id) => *id,
            Node::Split { a, .. } => a.first_leaf(),
        }
    }

    /// Find the leaf id that should receive focus when
    /// `id` is removed from this tree. Returns the first leaf of
    /// `id`'s sibling subtree at the deepest Split containing
    /// `id`. Returns `None` if `id` isn't a leaf in this tree, or
    /// if the tree is a single Leaf (no sibling to promote).
    ///
    /// Moving focus to the closed pane's split-mate matches tmux, wezterm,
    /// and kitty. Using `tab.root.first_leaf()` instead would jump to the
    /// LEFTMOST leaf of the whole tab, which feels like teleporting after
    /// closing a deeply nested pane.
    fn neighbor_of(&self, id: u64) -> Option<u64> {
        match self {
            Node::Leaf(_) => None,
            Node::Split { a, b, .. } => {
                // If `id` is a direct Leaf child of this Split, the
                // sibling subtree's first leaf is the right neighbor.
                // Otherwise recurse — the deeper recursion finds the
                // sibling at the actual Split that contains `id`.
                if matches!(a.as_ref(), Node::Leaf(x) if *x == id) {
                    return Some(b.first_leaf());
                }
                if matches!(b.as_ref(), Node::Leaf(x) if *x == id) {
                    return Some(a.first_leaf());
                }
                a.neighbor_of(id).or_else(|| b.neighbor_of(id))
            }
        }
    }

    pub(crate) fn contains(&self, id: u64) -> bool {
        match self {
            Node::Leaf(x) => *x == id,
            Node::Split { a, b, .. } => a.contains(id) || b.contains(id),
        }
    }

    /// DFS-order index of the leaf with id `target`, or `None` if not
    /// present. Used by session save to record which leaf is focused
    /// without depending on the per-pane numeric id (which is reallocated
    /// across restores). Walk order is the same `first → second` child
    /// order that `nth_leaf` uses, so the round trip is symmetric.
    fn leaf_index_of(&self, target: u64) -> Option<usize> {
        fn walk(n: &Node, target: u64, idx: &mut usize) -> Option<usize> {
            match n {
                Node::Leaf(id) => {
                    let here = *idx;
                    *idx += 1;
                    if *id == target { Some(here) } else { None }
                }
                Node::Split { a, b, .. } => walk(a, target, idx).or_else(|| walk(b, target, idx)),
            }
        }
        let mut idx = 0;
        walk(self, target, &mut idx)
    }

    /// How many panes this tree holds.
    pub fn leaf_count(&self) -> usize {
        match self {
            Node::Leaf(_) => 1,
            Node::Split { a, b, .. } => a.leaf_count() + b.leaf_count(),
        }
    }

    /// All leaf ids in DFS order.
    pub fn leaf_ids(&self) -> Vec<u64> {
        fn walk(n: &Node, out: &mut Vec<u64>) {
            match n {
                Node::Leaf(id) => out.push(*id),
                Node::Split { a, b, .. } => {
                    walk(a, out);
                    walk(b, out);
                }
            }
        }
        let mut v = Vec::new();
        walk(self, &mut v);
        v
    }

    /// Leaf id at DFS-order position `n`, or the first leaf if `n` is past
    /// the end (graceful fallback so a session pointing to a no-longer-
    /// existent pane still produces a focused tab).
    fn nth_leaf(&self, n: usize) -> u64 {
        fn walk(node: &Node, n: usize, idx: &mut usize) -> Option<u64> {
            match node {
                Node::Leaf(id) => {
                    if *idx == n {
                        return Some(*id);
                    }
                    *idx += 1;
                    None
                }
                Node::Split { a, b, .. } => walk(a, n, idx).or_else(|| walk(b, n, idx)),
            }
        }
        let mut idx = 0;
        walk(self, n, &mut idx).unwrap_or_else(|| self.first_leaf())
    }

    fn leaf_depth(&self, id: u64) -> Option<usize> {
        match self {
            Self::Leaf(leaf) => (*leaf == id).then_some(0),
            Self::Split { a, b, .. } => a
                .leaf_depth(id)
                .or_else(|| b.leaf_depth(id))
                .map(|depth| depth + 1),
        }
    }

    /// Replace the leaf `id` with a split of itself and `new_id`.
    #[cfg(test)]
    fn split_leaf(&mut self, id: u64, new_id: u64, dir: Dir) -> bool {
        self.split_leaf_ordered(id, new_id, dir, false)
    }

    /// Split leaf `id`, placing `new_id` first when `new_first`.
    ///
    /// Split Right and Split Down append. Split Left and Split Up put the new
    /// pane first, and so does dropping a moved pane on the LEFT half of a
    /// target, where appending would put it on the other side of the pane the
    /// user aimed at.
    fn split_leaf_ordered(&mut self, id: u64, new_id: u64, dir: Dir, new_first: bool) -> bool {
        if !self
            .leaf_depth(id)
            .is_some_and(|depth| depth < crate::session::MAX_SPLIT_DEPTH)
        {
            return false;
        }
        self.split_leaf_at(id, new_id, dir, new_first)
    }

    fn split_leaf_at(&mut self, id: u64, new_id: u64, dir: Dir, new_first: bool) -> bool {
        match self {
            Node::Leaf(x) if *x == id => {
                let (a, b) = if new_first {
                    (Node::Leaf(new_id), Node::Leaf(id))
                } else {
                    (Node::Leaf(id), Node::Leaf(new_id))
                };
                *self = Node::Split {
                    dir,
                    ratio: 0.5,
                    a: Box::new(a),
                    b: Box::new(b),
                };
                true
            }
            Node::Leaf(_) => false,
            Node::Split { a, b, .. } => {
                a.split_leaf_at(id, new_id, dir, new_first)
                    || b.split_leaf_at(id, new_id, dir, new_first)
            }
        }
    }

    /// Remove leaf `id`; `Err(None)` means this node was the leaf (caller
    /// drops it), `Err(Some(sibling))` means replace this node with `sibling`.
    fn remove_leaf(self, id: u64) -> Result<Node, Option<Node>> {
        match self {
            Node::Leaf(x) if x == id => Err(None),
            Node::Leaf(x) => Ok(Node::Leaf(x)),
            Node::Split { dir, ratio, a, b } => match a.remove_leaf(id) {
                Err(None) => Err(Some(*b)),
                Err(Some(n)) => Ok(Node::Split {
                    dir,
                    ratio,
                    a: Box::new(n),
                    b,
                }),
                Ok(a) => match b.remove_leaf(id) {
                    Err(None) => Err(Some(a)),
                    Err(Some(n)) => Ok(Node::Split {
                        dir,
                        ratio,
                        a: Box::new(a),
                        b: Box::new(n),
                    }),
                    Ok(b) => Ok(Node::Split {
                        dir,
                        ratio,
                        a: Box::new(a),
                        b: Box::new(b),
                    }),
                },
            },
        }
    }

    fn layout(&self, rect: Rect, out: &mut Vec<(u64, Rect)>) {
        match self {
            Node::Leaf(id) => out.push((*id, rect)),
            Node::Split { dir, ratio, a, b } => {
                let (x, y, w, h) = rect;
                match dir {
                    Dir::Horizontal => {
                        let aw = split_extent_px(w, *ratio);
                        a.layout((x, y, aw, h), out);
                        b.layout((x + aw, y, w - aw, h), out);
                    }
                    Dir::Vertical => {
                        let ah = split_extent_px(h, *ratio);
                        a.layout((x, y, w, ah), out);
                        b.layout((x, y + ah, w, h - ah), out);
                    }
                }
            }
        }
    }

    /// Give every leaf equal area by setting each ratio to its share of leaves.
    /// Ratios remain unclamped so chains longer than twenty panes stay equal;
    /// `split_extent_px` enforces the usable pixel floor. Returns the leaf count.
    /// Call `resize_all` afterward to update the PTYs.
    pub(crate) fn equalize(&mut self) -> usize {
        match self {
            Node::Leaf(_) => 1,
            Node::Split { a, b, ratio, .. } => {
                let la = a.equalize();
                let lb = b.equalize();
                *ratio = la as f32 / (la + lb) as f32;
                la + lb
            }
        }
    }

    /// Adjust the ratio of the innermost split matching `dir` that contains
    /// `focus`.
    fn resize(&mut self, focus: u64, dir: Dir, delta: f32) -> bool {
        if let Node::Split {
            dir: d,
            ratio,
            a,
            b,
        } = self
        {
            if a.resize(focus, dir, delta) || b.resize(focus, dir, delta) {
                return true;
            }
            if *d == dir && (a.contains(focus) || b.contains(focus)) {
                *ratio = sane_ratio(*ratio + delta);
                return true;
            }
        }
        false
    }

    /// Collect every split's divider seam, each tagged with
    /// the `path` (a/b descent from the root) that addresses it for mutation,
    /// its `dir`, the split's full `rect`, and the seam coordinate `pos` (x for
    /// a Horizontal split's vertical divider, y for a Vertical split's
    /// horizontal divider). Mirrors `layout`'s geometry exactly so a hit-test
    /// against these seams matches what the renderer drew. Drives mouse
    /// drag-to-resize of split dividers.
    fn dividers(&self, rect: Rect, path: &mut Vec<bool>, out: &mut Vec<SplitSeam>) {
        if let Node::Split { dir, ratio, a, b } = self {
            let (x, y, w, h) = rect;
            let (a_rect, b_rect, pos) = match dir {
                Dir::Horizontal => {
                    let aw = split_extent_px(w, *ratio);
                    ((x, y, aw, h), (x + aw, y, w - aw, h), x + aw)
                }
                Dir::Vertical => {
                    let ah = split_extent_px(h, *ratio);
                    ((x, y, w, ah), (x, y + ah, w, h - ah), y + ah)
                }
            };
            out.push(SplitSeam {
                path: path.clone(),
                dir: *dir,
                rect,
                pos,
            });
            path.push(false);
            a.dividers(a_rect, path, out);
            path.pop();
            path.push(true);
            b.dividers(b_rect, path, out);
            path.pop();
        }
    }

    /// Set the ratio of the split addressed by `path` (the a/b
    /// descent produced by `dividers`). Returns false if the path doesn't land
    /// on a split (stale path after a layout change). Callers that have the
    /// split's rect (the drag handler, via `ratio_from_pos`) already hold the
    /// divider `MIN_SPLIT_PX` away from either edge; this only rejects the
    /// non-finite and out-of-range values a caller without a rect could pass.
    /// Equalize the split addressed by `path` and every split inside it, as
    /// [`Node::equalize`] does for a whole tab. False on a stale path.
    fn equalize_at(&mut self, path: &[bool]) -> bool {
        let Some((&go_b, rest)) = path.split_first() else {
            if matches!(self, Node::Leaf(_)) {
                return false;
            }
            self.equalize();
            return true;
        };
        match self {
            Node::Split { a, b, .. } => {
                if go_b {
                    b.equalize_at(rest)
                } else {
                    a.equalize_at(rest)
                }
            }
            Node::Leaf(_) => false,
        }
    }

    fn set_ratio_at(&mut self, path: &[bool], ratio: f32) -> bool {
        match self {
            Node::Split { ratio: r, a, b, .. } => match path.split_first() {
                None => {
                    *r = sane_ratio(ratio);
                    true
                }
                Some((&go_b, rest)) => {
                    if go_b {
                        b.set_ratio_at(rest, ratio)
                    } else {
                        a.set_ratio_at(rest, ratio)
                    }
                }
            },
            Node::Leaf(_) => false,
        }
    }
}

/// One split divider, addressable for mouse drag-to-resize.
#[derive(Clone, Debug, PartialEq)]
pub struct SplitSeam {
    /// a/b descent from the tab root that uniquely addresses the split node.
    pub path: Vec<bool>,
    pub dir: Dir,
    /// The split's full rect — the basis for converting a cursor position into
    /// a new ratio.
    pub rect: Rect,
    /// Seam coordinate: x for a Horizontal split (vertical divider line), y for
    /// a Vertical split (horizontal divider line).
    pub pos: f32,
}

/// Smallest extent, in pixels, either side of a split may be given.
///
/// A pixel floor binds only when a pane would actually become too small to read
/// or to grab by its divider, and stays out of the way otherwise. A fixed ratio
/// band such as `[0.05, 0.95]` cannot express a balanced chain of more than
/// twenty panes on one axis, and it scales the wrong way. On a 1900px-wide
/// window it reserves 95px for a pane the user is trying to drag out of the
/// way, while on a narrow window it reserves almost nothing.
///
/// Sized against what a pane needs to remain usable rather than pretty: roughly
/// one cell of height or two of width at 96 DPI, and comfortably wider than the
/// `seam_at` hit tolerance, so the divider of a pane squeezed to the floor can
/// still be grabbed and dragged back.
pub const MIN_SPLIT_PX: f32 = 16.0;

/// Ratio guard for the paths that have no rect to measure against — keyboard
/// resize, a restored session file, a control-plane request. It only keeps the
/// ratio finite and strictly inside `(0, 1)`; the usable minimum is enforced in
/// pixels by [`split_extent_px`] at layout time, where the space is known.
pub fn sane_ratio(ratio: f32) -> f32 {
    if ratio.is_finite() {
        ratio.clamp(MIN_SPLIT_RATIO, 1.0 - MIN_SPLIT_RATIO)
    } else {
        0.5
    }
}

/// Exactly representable, and small enough that it never rounds a legitimate
/// `1/N` for any pane count a window can hold.
const MIN_SPLIT_RATIO: f32 = 1.0 / 1024.0;

/// Extent of a split's first child along the split axis, in pixels.
///
/// Both children keep at least [`MIN_SPLIT_PX`] whenever the split is big enough
/// to afford it; below that the space is halved rather than handing one child
/// everything. Every place that turns a ratio into geometry goes through this —
/// `layout`, `dividers`, and the session restore path — so a divider is always
/// drawn where the pane it separates actually starts.
pub fn split_extent_px(total: f32, ratio: f32) -> f32 {
    if !total.is_finite() || total <= 0.0 {
        return 0.0;
    }
    let floor = MIN_SPLIT_PX.min(total / 2.0);
    (total * sane_ratio(ratio))
        .round()
        .clamp(floor, total - floor)
}

/// The ratio a Horizontal/Vertical split should take so its divider
/// sits under the cursor, held far enough from either edge that both panes stay
/// grabbable — the same [`MIN_SPLIT_PX`] floor `layout` enforces.
pub fn ratio_from_pos(rect: Rect, dir: Dir, px: f32, py: f32) -> f32 {
    let (x, y, w, h) = rect;
    let (total, offset) = match dir {
        Dir::Horizontal => (w, px - x),
        Dir::Vertical => (h, py - y),
    };
    if !total.is_finite() || total <= 0.0 || !offset.is_finite() {
        return 0.5;
    }
    let floor = MIN_SPLIT_PX.min(total / 2.0);
    sane_ratio(offset.clamp(floor, total - floor) / total)
}

/// Index of the first seam within `tol` px of the cursor (along the
/// seam's perpendicular axis) and inside the split's cross-axis extent. Inner
/// (deeper) seams are pushed AFTER their ancestors by `dividers`, so a tie near
/// nested dividers resolves to the outer split — a stable, predictable pick.
pub fn seam_at(seams: &[SplitSeam], px: f32, py: f32, tol: f32) -> Option<usize> {
    seams.iter().position(|s| {
        let (x, y, w, h) = s.rect;
        match s.dir {
            // Vertical divider line at x = pos; cursor must be near it
            // horizontally and within the split's vertical span.
            Dir::Horizontal => (px - s.pos).abs() <= tol && py >= y && py <= y + h,
            // Horizontal divider line at y = pos.
            Dir::Vertical => (py - s.pos).abs() <= tol && px >= x && px <= x + w,
        }
    })
}

/// Which edge of the pane at `rect` the cursor sits nearest, expressed as the
/// `(dir, before)` pair [`Mux::move_pane_beside`] takes — the mouse half of
/// dragging a terminal somewhere else (Terminator's `terminal.py` drag/drop).
///
/// The rect is split into four triangles by its diagonals, so every point
/// inside belongs to exactly one edge and there is no dead centre where a drop
/// would mean nothing. A quarter-band model was the alternative and was
/// rejected for exactly that: it leaves a middle region with no defined action,
/// and on a narrow pane the bands overlap and the middle vanishes instead.
///
/// `None` when the point is outside `rect` or the rect has no area — a caller
/// with no target must draw no hint, not guess one.
pub fn pane_drop_zone(rect: Rect, px: f32, py: f32) -> Option<(Dir, bool)> {
    let (x, y, w, h) = rect;
    if !(w > 0.0 && h > 0.0 && px.is_finite() && py.is_finite()) {
        return None;
    }
    if px < x || px >= x + w || py < y || py >= y + h {
        return None;
    }
    // Normalised so the diagonals are the lines v = u and v = 1 - u whatever
    // the pane's aspect ratio. Comparing raw pixels instead would tilt the
    // triangles on any non-square pane, and a wide pane would answer "top" for
    // most of its width.
    let u = (px - x) / w;
    let v = (py - y) / h;
    // Ordered, with `<=` on the first two arms, so a point exactly on a
    // diagonal resolves the same way every frame. An undecided boundary would
    // flicker the hint between two zones as the pointer crawls along it.
    Some(if v <= u && v <= 1.0 - u {
        (Dir::Vertical, true) // top
    } else if v >= u && v >= 1.0 - u {
        (Dir::Vertical, false) // bottom
    } else if u < v {
        (Dir::Horizontal, true) // left
    } else {
        (Dir::Horizontal, false) // right
    })
}

/// The sub-rect of `rect` a drop into `(dir, before)` would fill, for painting
/// the hint. Half the pane along the split axis, matching the 50/50 ratio
/// [`Mux::move_pane_beside`] grafts at, so the preview shows the real result
/// rather than a decorative stripe.
pub fn pane_drop_preview(rect: Rect, dir: Dir, before: bool) -> Rect {
    let (x, y, w, h) = rect;
    // Round as the split itself does, so the preview is the pane it creates.
    match dir {
        Dir::Horizontal => {
            let first = split_extent_px(w, 0.5);
            if before {
                (x, y, first, h)
            } else {
                (x + first, y, w - first, h)
            }
        }
        Dir::Vertical => {
            let first = split_extent_px(h, 0.5);
            if before {
                (x, y, w, first)
            } else {
                (x, y + first, w, h - first)
            }
        }
    }
}

pub struct Tab {
    pub root: Node,
    pub focus: u64,
    /// Terminator parity, terminatorlib/notebook.py: an
    /// optional user-set title override. When `Some(s)`, the tab
    /// bar displays `s` instead of the focused pane's title.
    /// The override is sticky, as in Terminator. An empty title edit
    /// clears it, and a new tab starts without one.
    pub title_override: Option<String>,
    /// When true, only the focused pane is shown at full size.
    pub zoomed: bool,
    /// Per-tab activity state for the tab-bar dot indicator. While the tab
    /// is inactive, `last_output_at` records output from any of its panes
    /// and `bell` latches a `TermEvent::Bell` until the user activates the
    /// tab. `last_seen_at` updates when this tab becomes active. The
    /// renderer compares the two timestamps to decide whether to draw the
    /// "new output in inactive tab" dot. Matches the Terminator "Activity
    /// Watcher" affordance.
    pub last_output_at: Option<std::time::Instant>,
    pub last_seen_at: Option<std::time::Instant>,
    pub bell: bool,
    /// The preview lane each pane asks for, by pane id. Transient: a lane is
    /// never saved, restored, duplicated or carried to another window, and
    /// leaves with its pane.
    pub(crate) lanes: HashMap<u64, LaneRequest>,
    /// Kept on the tab so moving it cannot change its generated toggle name.
    pub(crate) generated_group_name: Option<String>,
    /// This tab owns the window's saved scaled-zoom font baseline.
    pub(crate) scaled_zoom_owner: bool,
}

/// Activity state of a tab, used by the renderer to pick the tab-bar
/// marker. An active tab is `Normal` unless the bell rang in its focused
/// pane and the user has not answered it (`Pane::focused_bell`); output
/// there needs no marker, since the user is looking at it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabActivity {
    /// Nothing to surface — an active tab with no unanswered bell, or an
    /// inactive tab with no output since the user last saw it.
    Normal,
    /// Output arrived since the user last looked at this tab. Drawn
    /// as a filled cyan disc on a top or bottom tab bar (a cyan dot on
    /// vertical tabs until 6.1) — the standard "something happened" cue.
    Output,
    /// A `TermEvent::Bell` fired since the user last looked, or, on the
    /// active tab, in its focused pane since the user last answered it. Drawn as
    /// a yellow bell on a top or bottom tab bar (a yellow dot on
    /// vertical tabs until 6.1), overrides `Output` because a bell is a stronger
    /// signal (the focused program explicitly asked for attention).
    Bell,
    /// Tab had unseen output but no further bytes for ≥ the
    /// configured `tab-silence-threshold-ms`. Terminator's "Silence
    /// Watcher" affordance — useful for tail-following long jobs
    /// (`tail -f`, build watchers, network monitors) where the
    /// *absence* of recent output is the signal the user wants.
    /// Drawn on a top or bottom tab bar as a dim chrome-gray ring to
    /// read as a state distinct from `Output` (a cyan disc) and `Bell`
    /// (a yellow bell); vertical tabs keep a gray dot until 6.1.
    Silent,
}

/// Pure: classify a tab's activity from its state. An active tab is `Bell`
/// while its focused pane has an unanswered bell (`focused_bell`) and
/// `Normal` otherwise: the focused-pane border and the tab-bar accent
/// already convey focus, so output there needs no dot.
///
/// `now` and `silence_threshold` drive the `TabActivity::Silent` variant
/// — when an inactive tab had unseen output that's been quiet for at
/// least the threshold, the indicator transitions Output → Silent.
/// Passing the wall clock in (rather than calling `Instant::now()`
/// internally) keeps the function pure and unit-testable.
pub fn classify_tab_activity(
    is_active: bool,
    bell: bool,
    focused_bell: bool,
    last_output_at: Option<std::time::Instant>,
    last_seen_at: Option<std::time::Instant>,
    now: std::time::Instant,
    silence_threshold: std::time::Duration,
) -> TabActivity {
    if is_active {
        return if focused_bell {
            TabActivity::Bell
        } else {
            TabActivity::Normal
        };
    }
    if bell {
        return TabActivity::Bell;
    }
    let unseen_output = match (last_output_at, last_seen_at) {
        (Some(o), Some(s)) => o > s,
        (Some(_), None) => true,
        _ => false,
    };
    if !unseen_output {
        return TabActivity::Normal;
    }
    // Unwrap-safe: `unseen_output` is true only when `last_output_at`
    // is Some.
    let last_out = last_output_at.unwrap();
    // `saturating_duration_since` so a tab whose `last_output_at` is
    // (somehow) in the future doesn't flip Silent — that'd be a
    // monotonic-clock bug, not a tab actually going quiet.
    if now.saturating_duration_since(last_out) >= silence_threshold {
        TabActivity::Silent
    } else {
        TabActivity::Output
    }
}

/// Snapshot of a tab captured at close time so `Action::UndoCloseTab`
/// can re-spawn the same program in the same directory (WezTerm /
/// browser-tab convention). Tree topology isn't preserved. Undo
/// re-creates a single pane from the first leaf's argv+cwd, since the
/// point is to bring the tab back, not to reproduce its split layout.
#[derive(Clone)]
pub struct ClosedTab {
    /// Tab index at the time of close. On undo we clamp to the
    /// current tab-count so an `undo` after several intervening
    /// `new_tab`s still lands somewhere sensible.
    pub original_index: usize,
    /// Argv of the first leaf — empty means the configured shell.
    pub argv: Vec<String>,
    /// OSC-7 cwd of the first leaf at the moment of close, or `None`
    /// if no cwd was reported.
    pub cwd: Option<String>,
    reconnect_launch: Option<ReconnectLaunch>,
}

impl ClosedTab {
    fn capture(
        original_index: usize,
        argv: Vec<String>,
        raw_cwd: Option<String>,
        reconnect_launch: Option<ReconnectLaunch>,
    ) -> Self {
        Self {
            original_index,
            argv,
            cwd: raw_cwd,
            reconnect_launch,
        }
    }

    fn launch(&self) -> (Vec<String>, Option<String>) {
        launch_cwd(self.argv.clone(), self.cwd.clone())
    }
}

/// Max closed-tab snapshots held for `Action::UndoCloseTab`. Browser-
/// standard is 8-10; we keep 10 to amortize accidental close-bursts.
const CLOSED_TAB_RING_CAP: usize = 10;

/// Broadcast input scope: focused pane, active tab, window, or named group.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum BroadcastScope {
    #[default]
    Off,
    /// Per-tab broadcast: every pane in the focused
    /// tab receives input.
    Tab,
    /// Window-wide: every pane in every tab receives input.
    All,
    /// Named group: every pane whose `Pane::group_name` matches
    /// receives input. Span across tabs is what makes named
    /// groups distinct from per-tab broadcast.
    Group(String),
}

/// Pure helper that computes the set of pane IDs that
/// should receive a broadcast for the given scope.
///
/// `all_panes_with_groups` holds a `(pane_id, group)` pair for every pane in
/// every tab; the caller builds it from `self.panes`.
pub fn compute_broadcast_targets(
    scope: &BroadcastScope,
    focused_pane: u64,
    panes_in_focused_tab: &[u64],
    all_panes_with_groups: &[(u64, Option<&str>)],
) -> Vec<u64> {
    match scope {
        BroadcastScope::Off => vec![focused_pane],
        BroadcastScope::Tab => panes_in_focused_tab.to_vec(),
        BroadcastScope::All => all_panes_with_groups.iter().map(|(id, _)| *id).collect(),
        BroadcastScope::Group(name) => {
            // Every pane tagged with this group, in any tab, plus the focused
            // pane even when it is not a member (e.g. broadcasting from an
            // ungrouped pane into a named group). Like Off/Tab/All, this never
            // routes input away from the pane the user is looking at.
            let mut targets: Vec<u64> = all_panes_with_groups
                .iter()
                .filter(|(_, g)| g.as_deref() == Some(name.as_str()))
                .map(|(id, _)| *id)
                .collect();
            if !targets.contains(&focused_pane) {
                targets.push(focused_pane);
            }
            targets
        }
    }
}

/// Process-global pane-id allocator. Pane ids must be unique across EVERY
/// window's Mux, because the agent control API (`kettle ctl --pane N`), Lua
/// hooks, and `pending_runs` all address panes by bare id, and a live tab move
/// carries its panes' ids into another window's Mux. A per-Mux counter would
/// collide the moment a second window spawned a pane. Starts at 1 (id 0 is
/// never a valid pane).
static NEXT_PANE_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// A tab lifted out of one Mux, panes and all, ready to be attached to
/// another by a live tab move (PTYs keep running, nothing respawns).
/// Pane ids stay valid across the move because they're process-global.
pub struct DetachedTab {
    pub tab: Tab,
    pub panes: Vec<(u64, Pane)>,
}

/// What [`Mux::close_tabs_except`] closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BulkClosed {
    /// The tab at this index, as it was when it closed.
    Tab(usize),
    /// This pane alone, from a tab that keeps panes opened since.
    Pane(u64),
}

pub struct Mux {
    restore_content: std::collections::VecDeque<crate::session_content::PaneContent>,
    restore_divider: String,
    initial_content: Option<String>,
    pub tabs: Vec<Tab>,
    pub panes: HashMap<u64, Pane>,
    pub active: usize,
    /// Broadcast scope, one of `Off`, `Tab` (the focused tab), `All`
    /// (window-wide), or `Group(name)` (a cross-tab named group). Callers
    /// that just want a yes/no should use `Mux::is_broadcast_on()`.
    pub broadcast: BroadcastScope,
    // A generated tab name is process-unique. Only the tab that left
    // this broadcast behind can reclaim it on returning to the window.
    pub(crate) broadcast_tab_away: bool,
    pub(crate) generated_window_group: Option<WindowGroup>,
    /// Set when a LuaEngine or the recorder needs PTY output.
    /// Controls whether spawn_pane attaches the output sidechannel
    /// to new PTYs (zero-cost when false: no per-PTY-read alloc).
    pub lua_output_subscribed: bool,
    /// When the dev recorder is teeing PTY output, use bounded lossless
    /// backpressure rather than the Lua plugin tap's best-effort delivery.
    pub record_lossless: bool,
    /// Effective OSC 52 write capability after combining config policy with
    /// platform clipboard availability. New panes inherit it and live panes
    /// receive updates through [`Mux::set_osc52_copy_allowed`].
    pub osc52_copy_allowed: bool,
    /// Whether the theme is dark, for programs that ask for the colour scheme
    /// (`CSI ? 996 n`) or follow it (DEC mode 2031); `None` until the window's
    /// first redraw settles its theme. New panes inherit it and live panes
    /// receive updates through [`Mux::set_color_scheme`].
    pub color_scheme_dark: Option<bool>,
    /// Ring buffer of recently-closed tab snapshots.
    /// Bounded so a long-running session doesn't accumulate state.
    /// LIFO: `pop_back` returns the most-recently-closed tab.
    pub closed_tabs: std::collections::VecDeque<ClosedTab>,
    /// Panes the mux destroyed on its own (a closed tab's, or reaped after
    /// their shell exited), in order, until the App announces them to Lua
    /// as `pane_close`. An explicit pane close announces its own pane, and a
    /// detached tab's panes live on in another window, so neither is here.
    closed_panes: Vec<u64>,
    /// Terminator's `autoclean_groups` (`terminator.py:group_hoover`): forget a
    /// broadcast group once its last pane is gone. Terminator keeps an explicit
    /// group list to prune; kettle's groups are just the names its panes carry,
    /// so the only thing that can outlive its members is a broadcast *scope*
    /// still aimed at the dead group — which would keep the titlebar claiming a
    /// group that no longer exists and re-capture any pane later given the same
    /// name. `App` owns the process-wide membership sweep because a group can
    /// span several muxes. Mirrored from the config at window construction.
    pub autoclean_groups: bool,
}

/// Where focus lands after a restore that dropped tabs.
///
/// `saved_active` indexes the saved vector; the live one has holes in it
/// wherever a tab could not be rebuilt. Clamping the saved index against the
/// shorter vector would focus whichever tab lands there, so saved `[A,B,C,D]`
/// with `C` active and `B` unbuildable would restore `[A,C,D]` focused on `D`.
/// Subtracting the tabs dropped *ahead* of it keeps focus where the user left
/// it.
fn restored_active_index(saved_active: usize, skipped_before_active: usize, live: usize) -> usize {
    saved_active
        .saturating_sub(skipped_before_active)
        .min(live.saturating_sub(1))
}

/// What a session restore actually managed to rebuild.
///
/// Callers need `skipped` because the next save rewrites `session.json` from
/// the live mux. A tab whose command is missing from PATH, or whose pane cannot
/// fork under a process limit, is dropped on restore and would then be erased
/// from the file, taking its argv, cwd, split tree and title with it. Both
/// failures are transient, so keeping the original file lets the tab come back
/// on the next launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestoreOutcome {
    /// Whether anything at all was rebuilt.
    pub restored_any: bool,
    /// How many tabs were dropped because they could not be rebuilt.
    pub skipped: usize,
}

/// Which of a pane's rows its saved output may hold.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RemoteRows {
    /// Every row; `remote` marks the saved output as remote, so a restore with
    /// `restore-scrollback-remote` off drops it.
    All { remote: bool },
    /// Only rows from this document row on: a remote session wrote the ones
    /// before it.
    From(u64),
}

/// Which rows of a local pane are saved. `remote_now` is whether it counts
/// as remote now (a pane that does, with remote saving off, saves no rows at
/// all), `remote_end` its [`Pane::remote_output_end`], and `first_row` the
/// oldest document row its grid still holds. A remote session's rows that
/// are still there stay out unless `remote_allowed`, and saved with them the
/// output is marked remote.
pub(crate) fn remote_rows(
    remote_now: bool,
    remote_end: Option<u64>,
    first_row: u64,
    remote_allowed: bool,
) -> RemoteRows {
    let residue = remote_end.filter(|&end| end > first_row);
    match residue {
        Some(end) if !remote_allowed => RemoteRows::From(end),
        _ => RemoteRows::All {
            remote: remote_now || residue.is_some(),
        },
    }
}

fn remote_launch(argv: &[String]) -> bool {
    kettle_remote::detect_ssh(argv).is_some() || kettle_remote::detect_container(argv).is_some()
}

/// Whether a pane counts as remote now: a detected remote context, a remote
/// launch, or a remote program in the foreground.
pub(crate) fn pane_saves_as_remote(pane: &Pane) -> bool {
    pane.remote_context.is_some()
        || remote_launch(&pane.argv)
        || pane
            .foreground_process
            .as_ref()
            .is_some_and(|p| remote_launch(&p.argv))
}

impl Mux {
    /// What each pane's saved rows depend on, in [`Mux::snapshot_content`]'s
    /// order, read without locking any grid. Each generation is read before
    /// the snapshot that follows it, so output racing the save makes the next
    /// key differ rather than going unseen.
    pub(crate) fn content_key_panes(&self) -> Vec<crate::session_content::PaneContentKey> {
        self.tabs
            .iter()
            .flat_map(|tab| tab.root.leaf_ids())
            .map(|id| match self.panes.get(&id) {
                Some(pane) => crate::session_content::PaneContentKey {
                    id,
                    output: pane.term.output_generation(),
                    geometry: pane.term.geometry_generation(),
                    remote: pane_saves_as_remote(pane),
                    remote_end: pane.remote_output_end(),
                },
                None => crate::session_content::PaneContentKey {
                    id,
                    output: 0,
                    geometry: 0,
                    remote: false,
                    remote_end: None,
                },
            })
            .collect()
    }

    pub(crate) fn snapshot_content(
        &self,
        cfg: &Config,
        budget: &mut usize,
    ) -> crate::session_content::WindowContent {
        self.tabs
            .iter()
            .map(|tab| {
                tab.root
                    .leaf_ids()
                    .iter()
                    .map(|id| {
                        let Some(pane) = self.panes.get(id) else {
                            return Default::default();
                        };
                        let remote_now = pane_saves_as_remote(pane);
                        if remote_now && !cfg.restore_scrollback_remote {
                            return crate::session_content::PaneContent {
                                remote: true,
                                lines: Vec::new(),
                            };
                        }
                        let term = pane.term.term.lock().unwrap();
                        let first = kettle_core::restore::primary_first_row(&term);
                        match remote_rows(
                            remote_now,
                            pane.remote_output_end(),
                            first,
                            cfg.restore_scrollback_remote,
                        ) {
                            RemoteRows::All { remote } => crate::session_content::PaneContent {
                                remote,
                                lines: kettle_core::restore::snapshot(
                                    &term,
                                    cfg.restore_scrollback_lines,
                                    budget,
                                ),
                            },
                            // The rows left hold no remote output, so they
                            // restore like any local pane's.
                            RemoteRows::From(row) => crate::session_content::PaneContent {
                                remote: false,
                                lines: kettle_core::restore::snapshot_from(
                                    &term,
                                    cfg.restore_scrollback_lines,
                                    row,
                                    budget,
                                ),
                            },
                        }
                    })
                    .collect()
            })
            .collect()
    }

    /// Hang up every child owned by this mux before a startup failure exits.
    pub fn kill_children(&self) {
        for pane in self.panes.values() {
            if let Err(error) = pane.term.kill() {
                log::warn!("failed to hang up child: {error}");
            }
        }
    }

    pub fn new() -> Self {
        Self {
            restore_content: Default::default(),
            restore_divider: String::new(),
            initial_content: None,
            tabs: Vec::new(),
            panes: HashMap::new(),
            active: 0,
            broadcast: BroadcastScope::Off,
            broadcast_tab_away: false,
            generated_window_group: None,
            lua_output_subscribed: false,
            record_lossless: false,
            osc52_copy_allowed: true,
            color_scheme_dark: None,
            closed_tabs: std::collections::VecDeque::with_capacity(CLOSED_TAB_RING_CAP),
            closed_panes: Vec::new(),
            autoclean_groups: true,
        }
    }

    /// Push an edited scrollback budget into every live pane. Returns how many
    /// panes' effective cap actually moved — zero when the setting is unchanged
    /// or already satisfied at this geometry.
    ///
    /// See [`kettle_core::Terminal::set_scrollback_limits`] for why a *setting*
    /// change may lower a cap that a *resize* must not.
    pub fn set_scrollback_limits(&mut self, lines: usize, bytes: usize) -> usize {
        let mut changed = 0;
        for pane in self.panes.values_mut() {
            if pane.term.set_scrollback_limits(lines, bytes) {
                changed += 1;
            }
        }
        changed
    }

    /// Apply cursor edits to existing panes as well as future ones.
    pub fn set_cursor_defaults(&mut self, style: CursorStyle, blinking: bool) {
        for pane in self.panes.values_mut() {
            pane.term
                .set_cursor_defaults(engine_cursor_shape(style), blinking);
        }
    }

    /// The theme's colours changed: record whether it is dark and pass that to
    /// every pane, which reports it to a program that turned on DEC mode 2031.
    pub fn set_color_scheme(&mut self, dark: Option<bool>) {
        self.color_scheme_dark = dark;
        for pane in self.panes.values() {
            pane.term.set_color_scheme(dark);
        }
    }

    pub fn set_osc52_copy_allowed(&mut self, allowed: bool) {
        self.osc52_copy_allowed = allowed;
        for pane in self.panes.values() {
            pane.term.set_osc52_copy_allowed(allowed);
        }
    }

    pub fn set_unnegotiated_modified_enter(&mut self, mode: ModifyOtherKeysMode) {
        let enabled = unnegotiated_modified_enter(mode);
        for pane in self.panes.values_mut() {
            pane.term.set_unnegotiated_modified_enter(enabled);
        }
    }

    /// Mark the active tab as just-seen by the user — clears its bell
    /// flag and updates `last_seen_at` so `classify_tab_activity` no
    /// longer reports `Output` / `Bell` on it. Call after any
    /// `self.active = ...` change so the tab the user just switched
    /// to drops its indicator immediately.
    pub fn touch_active_tab_seen(&mut self) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.last_seen_at = Some(std::time::Instant::now());
            tab.bell = false;
        }
    }

    /// Find the tab containing `pane_id` and record output activity on
    /// it. Skipped for the currently-active tab (the user is looking at
    /// it; surfacing a dot would be visual noise). `App::redraw` calls it
    /// for each pane whose output advanced since the last full redraw.
    pub fn touch_tab_output(&mut self, pane_id: u64) {
        let active = self.active;
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            if i == active {
                continue;
            }
            if tab.root.contains(pane_id) {
                tab.last_output_at = Some(std::time::Instant::now());
                return;
            }
        }
    }

    /// Latch a `TermEvent::Bell` from `pane_id` onto its containing
    /// tab so the indicator survives until the user activates the
    /// tab. Skipped for the active tab (the visual-bell flash already
    /// surfaces it there).
    pub fn touch_tab_bell(&mut self, pane_id: u64) {
        // Terminator parity (`icon_bell`): the pane's own titlebar indicator
        // latches on the same rule as the tab's — the pane the user is
        // already looking at needs no "look here", and the visual-bell flash
        // covers it.
        if Some(pane_id) != self.active_focus()
            && let Some(pane) = self.panes.get_mut(&pane_id)
        {
            pane.bell = true;
        }
        let active = self.active;
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            if i == active {
                continue;
            }
            if tab.root.contains(pane_id) {
                tab.bell = true;
                return;
            }
        }
    }

    /// Clear the pane bell indicator now that the user is looking at it.
    ///
    /// Mirrors `touch_active_tab_seen` for the per-pane latch: the indicator
    /// answers "something happened while you were away", so focusing the pane
    /// is the event that answers it.
    pub fn clear_focused_pane_bell(&mut self) {
        if let Some(id) = self.active_focus()
            && let Some(pane) = self.panes.get_mut(&id)
        {
            pane.bell = false;
        }
    }

    /// Mark the bell that rang in `pane_id` if it is the pane the user is
    /// looking at: the focused pane of the active tab, whatever the OS
    /// window focus. The mark stays until the user answers it (see
    /// `Pane::focused_bell`). A bell anywhere else has the tab and titlebar
    /// latches of [`Mux::touch_tab_bell`].
    pub fn ring_focused_bell(&self, pane_id: u64) {
        if Some(pane_id) == self.active_focus()
            && let Some(pane) = self.panes.get(&pane_id)
        {
            pane.focused_bell.store(true, Ordering::Relaxed);
        }
    }

    /// Answer the focused bell of every pane that is no longer the focused
    /// pane of the active tab: focus leaving a pane or tab answers it, by
    /// whatever route focus moved. Only the mux focus counts, never the OS
    /// window focus.
    pub fn settle_focused_bells(&self) {
        let focus = self.active_focus();
        for (id, pane) in &self.panes {
            if Some(*id) != focus {
                pane.answer_focused_bell();
            }
        }
    }

    /// The pane whose focused bell is unanswered, if any: only ever the
    /// focused pane of the active tab once [`Mux::settle_focused_bells`] ran.
    pub fn focused_bell_pane(&self) -> Option<u64> {
        self.active_focus()
            .filter(|id| self.panes.get(id).is_some_and(Pane::focused_bell))
    }

    /// Whether the tab at `idx` is active and its focused pane's bell is
    /// unanswered.
    pub fn tab_focused_bell(&self, idx: usize) -> bool {
        idx == self.active && self.focused_bell_pane().is_some()
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_pane(
        &mut self,
        cfg: &Config,
        geometry: PtyGeometry,
        waker: Waker,
        cwd: Option<&str>,
        argv: &[String],
    ) -> Result<u64> {
        self.spawn_pane_with_launch(cfg, geometry, waker, cwd, argv, None)
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_pane_with_launch(
        &mut self,
        cfg: &Config,
        geometry: PtyGeometry,
        waker: Waker,
        cwd: Option<&str>,
        argv: &[String],
        launch: Option<&ReconnectLaunch>,
    ) -> Result<u64> {
        self.spawn_pane_replaying(cfg, geometry, waker, cwd, argv, launch, None)
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_pane_replaying(
        &mut self,
        cfg: &Config,
        geometry: PtyGeometry,
        waker: Waker,
        cwd: Option<&str>,
        argv: &[String],
        launch: Option<&ReconnectLaunch>,
        replay: Option<(u64, &kettle_core::ProcessLaunch)>,
    ) -> Result<u64> {
        #[cfg(windows)]
        let launch_argv = pane_launch_argv(argv, default_wsl_distribution);
        #[cfg(windows)]
        let argv = launch_argv.as_slice();
        let (tx, rx): (Sender<TermEvent>, Receiver<TermEvent>) =
            crossbeam_channel::bounded(TERM_EVENT_QUEUE_DEPTH);
        // Terminator plugin parity: optional output sidechannel for
        // LuaEvent::Output and the recorder. It is attached only when
        // `lua_output_subscribed` is set, so the alloc-per-PTY-read is skipped
        // when nothing is listening. Recorder delivery is bounded and blocking.
        // `PtyOutputSender::send` runs before the reader takes the terminal
        // lock, so this applies PTY backpressure without the event-channel
        // deadlock described above.
        let (out_tx, out_rx): (Sender<Vec<u8>>, Receiver<Vec<u8>>) = if self.record_lossless {
            crossbeam_channel::bounded(LOSSLESS_OUTPUT_QUEUE_DEPTH)
        } else {
            crossbeam_channel::bounded(64)
        };
        let output_tx = if self.lua_output_subscribed {
            Some(if self.record_lossless {
                PtyOutputSender::lossless(out_tx)
            } else {
                PtyOutputSender::best_effort(out_tx)
            })
        } else {
            None
        };
        // Shell integration must not take over a stock completion binding when
        // the matching UI is disabled.
        // Allocated before the spawn so the child's environment can name its
        // pane. A failed spawn leaves a harmless gap; ids are never reused.
        let id = replay.map_or_else(
            || NEXT_PANE_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            |(id, _)| id,
        );
        let mut pane_env = pane_environment(cfg, id, std::process::id());
        let mut remove_env = vec![
            "KETTLE_OWN_CLAUDE".to_owned(),
            "KETTLE_OWN_CODEX".to_owned(),
        ];
        if let Some(launch) = launch {
            for (name, value) in launch.environment.iter() {
                pane_env.retain(|(key, _)| key != name);
                match value {
                    Some(value) => pane_env.push((name.to_owned(), value.to_owned())),
                    None => remove_env.push(name.to_owned()),
                }
            }
        }
        // Kettle's Codex integration for the pane's shell, offered while
        // `agent-display-codex` and agent previews are on, checked again now.
        #[cfg(unix)]
        let shell_startup = crate::shell_integration::for_new_pane(
            crate::codex_shell::for_new_pane().unwrap_or_default(),
            launch.is_none() && cfg.shell_integration,
        );
        #[cfg(not(unix))]
        let shell_startup = kettle_core::shell_startup::ShellStartup::default();
        // Terminator parity: route through new_with_env so
        // cfg.term / cfg.colorterm / cfg.login_shell take effect at
        // PTY spawn. The legacy `Terminal::new` shim still exists
        // for non-Mux callers (currently none in-tree).
        let initial_content = self.initial_content.take();
        let mut term = Terminal::new_with_launch_environment(
            argv,
            cwd.map(std::path::Path::new),
            cfg.scrollback,
            cfg.scrollback_bytes,
            geometry,
            cfg.cursor_blink,
            engine_cursor_shape(cfg.cursor_style),
            Some(cfg.word_delimiters.as_str()),
            &cfg.term,
            &cfg.colorterm,
            &pane_env,
            &kettle_core::LaunchOverrides {
                initial_content: initial_content.as_deref(),
                replay: replay.map(|(_, command)| command),
                argv0: launch.and_then(|settings| settings.argv0.as_deref()),
                remove_env: &remove_env,
            },
            launch.is_none() && cfg.login_shell,
            launch.is_none() && cfg.shell_integration,
            &shell_startup,
            TerminalCapabilities {
                keyboard_input_modes: true,
                grapheme_clustering: cfg.grapheme_clustering,
                osc52_copy: self.osc52_copy_allowed,
                osc52_read: true,
                unnegotiated_modified_enter: unnegotiated_modified_enter(cfg.modify_other_keys),
                contain_process_tree: false,
                observe_child_exit: true,
                color_scheme_dark: self.color_scheme_dark,
            },
            kettle_core::WorkingDirectoryPolicy::FallbackToHome,
            tx,
            waker.clone(),
            output_tx,
        )?;
        // Read before anything on this thread can reap the child; see
        // `Pane::caller_root`.
        let caller_root = term
            .child_pid()
            .and_then(|pid| kettle_ctl::process::identity(pid).ok());
        let pty_input = PtyInputQueue::new(&term, waker)?;
        term.link_startup_geometry(id);
        let initial_title = initial_pane_title(argv);
        // Only generic-shell panes ("kettle" seed) are eligible for conhost
        // startup-title suppression + cwd labelling; a `-e htop`/`ssh` pane keeps
        // its real seed and is never treated as a placeholder.
        let title_is_placeholder = initial_title == "kettle";
        let title_origin = if title_is_placeholder {
            PaneTitleOrigin::Placeholder
        } else {
            PaneTitleOrigin::ExplicitLaunch
        };
        let output_rx = if self.lua_output_subscribed {
            Some(out_rx)
        } else {
            None
        };
        self.panes.insert(
            id,
            Pane {
                inline_cards: kettle_render::InlineCards::default(),
                media_shelf: crate::media::Shelf::default(),
                term,
                caller_root,
                rx,
                pty_input,
                user_input_generation: AtomicU64::new(0),
                last_input_typed_text: AtomicBool::new(false),
                focused_bell: AtomicBool::new(false),
                output_rx,
                title: initial_title,
                title_is_placeholder,
                title_origin,
                title_before_remote: None,
                group_name: None,
                departed_window_group: None,
                closed: false,
                held: false,
                osc52_notice: Osc52NoticeState::default(),
                mouse_override_hinted: false,
                exit_code: None,
                close_on_success: false,
                held_child_reaped: false,
                exit_observed: false,
                spawned_at: std::time::Instant::now(),
                restart_backoff: None,
                #[cfg(windows)]
                pty_output_close_phase: PtyOutputClosePhase::NotStarted,
                last_output_generation: None,
                argv: argv.to_vec(),
                reconnect_launch: launch.cloned(),
                remote_context: None,
                foreground_process: None,
                agent_attached: false,
                read_only: false,
                completion_overlay: cfg.completion_overlay
                    == kettle_config::CompletionOverlayMode::Auto,
                bell: false,
            },
        );
        Ok(id)
    }

    fn snap(&self, n: &Node) -> SNode {
        match n {
            Node::Leaf(id) => {
                let pane = self.panes.get(id);
                SNode::Leaf {
                    cwd: pane.and_then(|p| p.term.current_dir_or_native()),
                    // Private connection settings cannot be saved. An empty
                    // command restores the configured shell on older readers too.
                    cmd: pane
                        .filter(|p| p.reconnect_launch.is_none())
                        .map(|p| p.term.argv.clone())
                        .unwrap_or_default(),
                    group: pane.and_then(|p| p.group_name.clone()),
                    departed_window_group: pane.and_then(|p| p.departed_window_group),
                }
            }
            Node::Split { dir, ratio, a, b } => SNode::Split {
                vertical: *dir == Dir::Vertical,
                ratio: *ratio,
                a: Box::new(self.snap(a)),
                b: Box::new(self.snap(b)),
            },
        }
    }

    /// Terminator parity, detachable-tabs Bucket-D:
    /// serialize ONE tab (by index) to the same
    /// STab wire format that session.json uses. Returns None when
    /// the index is out-of-range.
    // No production callers since the live in-process tab move replaced the
    // serialize-and-respawn handoff senders. Kept because tests pin the
    // contract and the deprecated `--tab-handoff` receive path still consumes
    // the wire format for one release.
    #[allow(dead_code)]
    pub fn serialize_tab(&self, idx: usize) -> Option<STab> {
        let t = self.tabs.get(idx)?;
        Some(STab {
            root: self.snap(&t.root),
            focus: t.root.leaf_index_of(t.focus).unwrap_or(0),
            title_override: t.title_override.clone(),
            zoomed: t.zoomed,
        })
    }

    /// Capture the full tab/split tree + per-pane cwd.
    pub fn snapshot(&self) -> Session {
        Session {
            tabs: self
                .tabs
                .iter()
                .map(|t| STab {
                    root: self.snap(&t.root),
                    // DFS-order index of the focused leaf so restore can
                    // recreate the focus on the new tree (pane ids are
                    // reallocated across restores, so the id itself isn't
                    // portable). `0` means "first leaf", which is also what
                    // a session missing this field gets via #[serde(default)].
                    focus: t.root.leaf_index_of(t.focus).unwrap_or(0),
                    title_override: t.title_override.clone(),
                    zoomed: t.zoomed,
                })
                .collect(),
            active: self.active,
            // Filled in by App::save_session (it owns the active theme).
            theme: None,
            // snapshot() is the ONE-window serializer; App::save_session
            // assembles the multi-window `windows` vec from per-window calls.
            windows: Vec::new(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_node(
        &mut self,
        n: &SNode,
        cfg: &Config,
        geometries: &mut dyn Iterator<Item = PtyGeometry>,
        mk: &dyn Fn() -> Waker,
        // Every pane id spawned while building this subtree is appended here
        // so the caller can reap them if a LATER sibling fails. Otherwise a
        // split whose second child fails would leave the first child's PTY and
        // process orphaned in `self.panes`, attached to no tab.
        spawned: &mut Vec<u64>,
    ) -> Result<Node> {
        match n {
            SNode::Leaf {
                cwd,
                cmd,
                group,
                departed_window_group,
            } => {
                let argv = if cmd.is_empty() {
                    shell_argv(cfg)
                } else {
                    cmd.clone()
                };
                let (argv, cwd) = launch_cwd(argv, cwd.clone());
                let geometry = geometries
                    .next()
                    .unwrap_or_else(|| PtyGeometry::from_cell_size(80, 24, 8, 16));
                let mut replayed_remote = false;
                self.initial_content = self.restore_content.pop_front().and_then(|mut pane| {
                    if !cfg.restore_scrollback_remote && (pane.remote || remote_launch(&argv)) {
                        return None;
                    }
                    replayed_remote = pane.remote;
                    let keep = cfg
                        .restore_scrollback_lines
                        .min(kettle_core::restore::MAX_RESTORE_LINES);
                    pane.lines.drain(..pane.lines.len().saturating_sub(keep));
                    kettle_core::restore::replay(
                        &pane.lines,
                        &self.restore_divider,
                        geometry.columns,
                        cfg.grapheme_clustering,
                    )
                });
                let id = self.spawn_pane(cfg, geometry, mk(), cwd.as_deref(), &argv)?;
                spawned.push(id);
                if let Some(p) = self.panes.get_mut(&id) {
                    p.group_name = group.clone();
                    p.departed_window_group = departed_window_group
                        .filter(|origin| group.as_ref() == Some(&origin.name()));
                    // Output saved as remote is remote output in this pane
                    // too, though the pane itself starts local.
                    if replayed_remote {
                        p.note_remote_output_ended();
                    }
                }
                Ok(Node::Leaf(id))
            }
            SNode::Split {
                vertical,
                ratio,
                a,
                b,
            } => {
                let a = self.build_node(a, cfg, geometries, mk, spawned)?;
                let b = self.build_node(b, cfg, geometries, mk, spawned)?;
                Ok(Node::Split {
                    dir: if *vertical {
                        Dir::Vertical
                    } else {
                        Dir::Horizontal
                    },
                    // The session file is on disk and hand-editable, so a
                    // restored ratio is untrusted input: sanitize it here rather
                    // than letting a NaN or a 12.0 reach the tree.
                    ratio: sane_ratio(*ratio),
                    a: Box::new(a),
                    b: Box::new(b),
                })
            }
        }
    }

    /// Rebuild tabs/splits from a saved session, spawning shells in their
    /// recorded directories. Returns whether anything was restored.
    #[allow(dead_code)]
    pub fn restore(
        &mut self,
        s: &Session,
        cfg: &Config,
        cw: u16,
        ch: u16,
        mk: &dyn Fn() -> Waker,
    ) -> bool {
        let mut total = 0usize;
        let mut geometries = Vec::with_capacity(s.tabs.len().min(MAX_RESTORE_PANES));
        for tab in &s.tabs {
            let Some(leaves) = tab
                .root
                .bounded_leaf_count(MAX_RESTORE_PANES.saturating_sub(total))
            else {
                log::warn!("session restore rejected: pane fan-out exceeds the global cap");
                return false;
            };
            total += leaves;
            geometries.push(
                std::iter::repeat_n(PtyGeometry::from_cell_size(80, 24, cw, ch), leaves).collect(),
            );
        }
        self.restore_geometry(s, cfg, &geometries, mk).restored_any
    }

    /// Restore with one exact initial geometry per serialized leaf, in DFS
    /// order. The UI computes these from the live surface and saved split tree
    /// before any child starts, avoiding an initial rounded 80x24 ioctl.
    pub fn restore_geometry(
        &mut self,
        s: &Session,
        cfg: &Config,
        geometries: &[Vec<PtyGeometry>],
        mk: &dyn Fn() -> Waker,
    ) -> RestoreOutcome {
        self.restore_geometry_with_content(s, cfg, geometries, mk, &[], "")
    }

    pub(crate) fn restore_geometry_with_content(
        &mut self,
        s: &Session,
        cfg: &Config,
        geometries: &[Vec<PtyGeometry>],
        mk: &dyn Fn() -> Waker,
        content: &[crate::session_content::TabContent],
        divider: &str,
    ) -> RestoreOutcome {
        self.restore_divider = divider.to_owned();
        let mut skipped = 0usize;
        let mut skipped_before_active = 0usize;
        // Bound the total PTY fan-out. The 16 MiB file-size
        // cap is a weak proxy — a small session.json of minimal flat leaves
        // (~30 bytes each) could ask to fork hundreds of thousands of shells on
        // launch, hanging/OOMing the machine. Stop restoring further tabs once
        // the running pane count would exceed the cap (256 panes is far past any
        // real layout) and surface why.
        let mut spawned = 0usize;
        for (i, st) in s.tabs.iter().enumerate() {
            if !st.root.within_split_depth() {
                log::warn!("session restore: split depth exceeds the session limit");
                skipped += s.tabs.len() - i;
                break;
            }
            let Some(tab_leaves) = st
                .root
                .bounded_leaf_count(MAX_RESTORE_PANES.saturating_sub(spawned))
            else {
                log::warn!(
                    "session restore: stopping at tab {i} — would exceed the \
                     {MAX_RESTORE_PANES}-pane restore cap (session may be corrupt or crafted)"
                );
                skipped += s.tabs.len() - i;
                break;
            };
            // Track every pane id this tab's tree spawns so
            // a partial failure (e.g. the 2nd pane of a split fails to fork)
            // can reap the panes already created for the same tree instead of
            // leaking their PTYs + child processes.
            self.restore_content = content.get(i).cloned().unwrap_or_default().into();
            let mut tab_pane_ids: Vec<u64> = Vec::new();
            let mut tab_geometries = geometries
                .get(i)
                .into_iter()
                .flat_map(|values| values.iter().copied());
            match self.build_node(&st.root, cfg, &mut tab_geometries, mk, &mut tab_pane_ids) {
                Ok(root) => {
                    spawned += tab_leaves;
                    // Restore the focused leaf at its DFS index (saved
                    // by `snapshot`). `nth_leaf` falls back to the
                    // first leaf if the index is past the end, which
                    // keeps trimmed-tree sessions sane.
                    let focus = root.nth_leaf(st.focus);
                    self.tabs.push(Tab {
                        root,
                        focus,
                        // Restore the saved tab title override and zoom state.
                        title_override: st.title_override.clone(),
                        zoomed: st.zoomed,
                        last_output_at: None,
                        last_seen_at: None,
                        bell: false,
                        scaled_zoom_owner: false,
                        generated_group_name: None,
                        lanes: HashMap::new(),
                    });
                }
                Err(e) => {
                    // Reap any panes the partially-built
                    // tree already spawned. A split's first child can fork
                    // fine and the second fail (cwd gone, fork under quota);
                    // those orphans would otherwise sit in `self.panes`
                    // attached to no tab, leaking a PTY + child process each.
                    for id in &tab_pane_ids {
                        self.panes.remove(id);
                    }
                    // Don't fail the whole restore, since a single broken tab
                    // (e.g. saved cwd no longer exists, PTY allocation under
                    // quota) shouldn't sink the others. Log it so a user
                    // wondering "where did my session go?" can see the cause
                    // under `RUST_LOG=warn` (the default filter).
                    log::warn!(
                        "session restore: tab {i} failed to rebuild and was skipped \
                         ({} orphaned pane(s) reaped): {e}",
                        tab_pane_ids.len()
                    );
                    skipped += 1;
                    if i < s.active {
                        skipped_before_active += 1;
                    }
                }
            }
        }
        self.restore_content.clear();
        self.initial_content = None;
        self.active = restored_active_index(s.active, skipped_before_active, self.tabs.len());
        RestoreOutcome {
            restored_any: !self.tabs.is_empty(),
            skipped,
        }
    }

    #[allow(dead_code)]
    pub fn new_tab(
        &mut self,
        cfg: &Config,
        cols: usize,
        rows: usize,
        cw: u16,
        ch: u16,
        waker: Waker,
    ) -> Result<()> {
        self.new_tab_geometry(cfg, PtyGeometry::from_cell_size(cols, rows, cw, ch), waker)
    }

    pub fn new_tab_geometry(
        &mut self,
        cfg: &Config,
        geometry: PtyGeometry,
        waker: Waker,
    ) -> Result<()> {
        let argv = shell_argv(cfg);
        let cwd = self
            .active_focus()
            .and_then(|id| self.panes.get(&id))
            .and_then(|pane| pane.term.current_dir_or_native());
        self.new_tab_with_launch_geometry(cfg, geometry, waker, argv, cwd)
    }

    /// Open a new tab running an explicit `argv` in `cwd` (CLI `-e`/`-d`);
    /// an empty `argv` means the configured shell.
    #[allow(clippy::too_many_arguments)]
    #[allow(dead_code)]
    pub fn new_tab_with(
        &mut self,
        cfg: &Config,
        cols: usize,
        rows: usize,
        cw: u16,
        ch: u16,
        waker: Waker,
        argv: &[String],
        cwd: Option<&str>,
    ) -> Result<()> {
        self.new_tab_with_geometry(
            cfg,
            PtyGeometry::from_cell_size(cols, rows, cw, ch),
            waker,
            argv,
            cwd,
        )
    }

    pub fn new_tab_with_geometry(
        &mut self,
        cfg: &Config,
        geometry: PtyGeometry,
        waker: Waker,
        argv: &[String],
        cwd: Option<&str>,
    ) -> Result<()> {
        self.new_tab_with_overrides(cfg, geometry, waker, argv, cwd, None)
    }

    #[allow(clippy::too_many_arguments)]
    fn new_tab_with_overrides(
        &mut self,
        cfg: &Config,
        geometry: PtyGeometry,
        waker: Waker,
        argv: &[String],
        cwd: Option<&str>,
        launch: Option<&ReconnectLaunch>,
    ) -> Result<()> {
        let configured_argv;
        let argv = if argv.is_empty() && launch.is_none() {
            configured_argv = shell_argv(cfg);
            configured_argv.as_slice()
        } else {
            argv
        };
        let id = self.spawn_pane_with_launch(cfg, geometry, waker, cwd, argv, launch)?;
        let new_tab = Tab {
            root: Node::Leaf(id),
            focus: id,
            zoomed: false,
            last_output_at: None,
            last_seen_at: None,
            bell: false,
            title_override: None,
            scaled_zoom_owner: false,
            generated_group_name: None,
            lanes: HashMap::new(),
        };
        // Terminator parity, terminatorlib/config.py:97
        // `new_tab_after_current_tab`: when true, insert the new
        // tab right AFTER the active one (vs at the end of the
        // tabs list). The new tab becomes active either way.
        if cfg.new_tab_after_current_tab && self.active + 1 < self.tabs.len() {
            self.tabs.insert(self.active + 1, new_tab);
            self.active += 1;
        } else if cfg.new_tab_after_current_tab && self.active + 1 == self.tabs.len() {
            // Already at the end — same as appending.
            self.tabs.push(new_tab);
            self.active = self.tabs.len() - 1;
        } else {
            self.tabs.push(new_tab);
            self.active = self.tabs.len() - 1;
        }
        Ok(())
    }

    /// New tab running an explicit `argv` + cwd, with the same
    /// WSL-aware `--cd` dir translation `split_with` applies. Without it, a WSL
    /// launcher's Linux cwd (e.g. from the new-tab ▾ dropdown's WSL entry) fails
    /// the Windows `is_dir` gate and the new tab opens in the home dir.
    #[allow(clippy::too_many_arguments)]
    #[allow(dead_code)]
    pub fn new_tab_with_launch(
        &mut self,
        cfg: &Config,
        cols: usize,
        rows: usize,
        cw: u16,
        ch: u16,
        waker: Waker,
        argv: Vec<String>,
        raw_cwd: Option<String>,
    ) -> Result<()> {
        self.new_tab_with_launch_geometry(
            cfg,
            PtyGeometry::from_cell_size(cols, rows, cw, ch),
            waker,
            argv,
            raw_cwd,
        )
    }

    pub fn new_tab_with_launch_geometry(
        &mut self,
        cfg: &Config,
        geometry: PtyGeometry,
        waker: Waker,
        argv: Vec<String>,
        raw_cwd: Option<String>,
    ) -> Result<()> {
        self.new_tab_with_launch_settings_geometry(cfg, geometry, waker, argv, raw_cwd, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_tab_with_launch_settings_geometry(
        &mut self,
        cfg: &Config,
        geometry: PtyGeometry,
        waker: Waker,
        argv: Vec<String>,
        raw_cwd: Option<String>,
        launch: Option<&ReconnectLaunch>,
    ) -> Result<()> {
        let (argv, cwd) = launch_cwd(argv, raw_cwd);
        self.new_tab_with_overrides(cfg, geometry, waker, &argv, cwd.as_deref(), launch)
    }

    /// Open a new tab running `ssh -t <target>` (SSH multiplexing).
    #[allow(clippy::too_many_arguments)]
    #[allow(dead_code)]
    pub fn new_ssh_tab(
        &mut self,
        cfg: &Config,
        cols: usize,
        rows: usize,
        cw: u16,
        ch: u16,
        waker: Waker,
        target: &str,
    ) -> Result<()> {
        self.new_ssh_tab_geometry(
            cfg,
            PtyGeometry::from_cell_size(cols, rows, cw, ch),
            waker,
            target,
        )
    }

    pub fn new_ssh_tab_geometry(
        &mut self,
        cfg: &Config,
        geometry: PtyGeometry,
        waker: Waker,
        target: &str,
    ) -> Result<()> {
        // The error names no target: the launcher logs it, and a target can
        // be private.
        let argv = ssh_tab_argv(target).ok_or_else(|| anyhow::anyhow!("invalid ssh target"))?;
        // `spawn_pane` sees argv[0] == "ssh" and seeds the pane title to
        // `ssh <target>` so the tab is distinguishable from a regular
        // shell tab while the connection is establishing. The OSC 2
        // handler overwrites this when the remote shell sets a title.
        let id = self.spawn_pane(cfg, geometry, waker, None, &argv)?;
        self.tabs.push(Tab {
            root: Node::Leaf(id),
            focus: id,
            zoomed: false,
            last_output_at: None,
            last_seen_at: None,
            bell: false,
            title_override: None,
            scaled_zoom_owner: false,
            generated_group_name: None,
            lanes: HashMap::new(),
        });
        self.active = self.tabs.len() - 1;
        Ok(())
    }

    /// The `(argv, spawn-cwd)` that reproduces the focused pane
    /// in a new pane/tab — clones its launch command and inherits its cwd, so a
    /// pane launched as WSL / ssh / a specific shell duplicates into the same.
    /// A default-shell pane's argv is the configured shell, or empty when no
    /// `shell` is set; an empty argv falls back to the shell.
    ///
    /// WSL-aware dir: WSL reports a Linux cwd (`/mnt/c/...` or a native path) a
    /// Windows spawn can't `cd` into, so for a `wsl` launcher the dir is carried
    /// via `wsl --cd <dir>` (which accepts both Windows and Linux paths) and the
    /// Windows spawn cwd is left unset. Otherwise the new pane would open in the
    /// home dir.
    fn clone_focused_launch(
        &self,
        cfg: &Config,
    ) -> (Vec<String>, Option<String>, Option<ReconnectLaunch>) {
        let (mut argv, raw_cwd, launch) =
            match self.active_focus().and_then(|id| self.panes.get(&id)) {
                Some(pane) => (
                    pane.argv.clone(),
                    pane.term.current_dir_or_native(),
                    pane.reconnect_launch.clone(),
                ),
                None => (Vec::new(), None, None),
            };
        if argv.is_empty() {
            argv = shell_argv(cfg);
        }
        let (argv, cwd) = launch_cwd(argv, raw_cwd);
        (argv, cwd, launch)
    }

    /// Resolve the command a split should spawn when no interactive foreground
    /// shell was detected by the process scanner. Duplicate actions need exact
    /// launch cloning, but Split should stay a "give me another usable prompt"
    /// action. Direct agent/editor launches (`kettle -e codex`, `-e nvim`, etc.)
    /// often have transient helper shells underneath them; if we clone the
    /// direct launch argv, the new pane can immediately exit or open another
    /// full-screen app instead of becoming a prompt. Use the configured shell in
    /// the focused cwd for those direct launchers, while preserving exact cloning
    /// for shells, WSL, SSH, and ordinary explicit commands.
    fn split_focused_launch(
        &self,
        cfg: &Config,
    ) -> (Vec<String>, Option<String>, Option<ReconnectLaunch>) {
        let (mut argv, raw_cwd, mut launch) =
            match self.active_focus().and_then(|id| self.panes.get(&id)) {
                Some(pane) => (
                    pane.argv.clone(),
                    pane.term.current_dir_or_native(),
                    pane.reconnect_launch.clone(),
                ),
                None => (Vec::new(), None, None),
            };
        if split_falls_back_to_shell(&argv, cfg.always_split_with_profile) {
            argv = shell_argv(cfg);
            launch = None;
        }
        let (argv, cwd) = launch_cwd(argv, raw_cwd);
        (argv, cwd, launch)
    }

    /// Terminator's `split_to_group` (`paned.py`: `if widget.group and
    /// self.config['split_to_group']`): put a freshly split pane in the same
    /// broadcast group as the pane it came from, so splitting a grouped pane
    /// widens the group instead of quietly dropping out of it.
    ///
    /// Must run BEFORE the graft — grafting moves focus to the new pane, and
    /// the group being inherited is the *old* focus's.
    fn inherit_split_group(&mut self, cfg: &Config, new_id: u64) {
        if !cfg.split_to_group {
            return;
        }
        let group = self
            .active_focus()
            .and_then(|id| self.panes.get(&id))
            .map(|pane| (pane.group_name.clone(), pane.departed_window_group));
        if let Some((Some(group), origin)) = group
            && let Some(pane) = self.panes.get_mut(&new_id)
        {
            pane.group_name = Some(group);
            pane.departed_window_group = origin;
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[allow(dead_code)]
    pub fn split(
        &mut self,
        dir: Dir,
        cfg: &Config,
        cols: usize,
        rows: usize,
        cw: u16,
        ch: u16,
        waker: Waker,
    ) -> Result<()> {
        self.split_geometry(
            dir,
            false,
            cfg,
            PtyGeometry::from_cell_size(cols, rows, cw, ch),
            waker,
        )
    }

    fn check_split_depth(&self) -> Result<()> {
        if let Some(tab) = self.tabs.get(self.active) {
            let focus = if tab.root.contains(tab.focus) {
                tab.focus
            } else {
                tab.root.first_leaf()
            };
            if !tab
                .root
                .leaf_depth(focus)
                .is_some_and(|depth| depth < crate::session::MAX_SPLIT_DEPTH)
            {
                anyhow::bail!("split failed: session tree depth limit reached");
            }
        }
        Ok(())
    }

    /// Put the just-spawned pane `new_id` beside the active tab's focus. If
    /// there is no active tab or leaf to attach to, reap the pane rather than
    /// leak its PTY.
    fn graft_split(&mut self, new_id: u64, dir: Dir, new_first: bool) -> Result<()> {
        let grafted = self
            .tabs
            .get_mut(self.active)
            .map(|tab| insert_split(tab, new_id, dir, new_first))
            .unwrap_or(false);
        if !grafted {
            self.panes.remove(&new_id);
            anyhow::bail!("split failed: no pane available to attach the new split");
        }
        Ok(())
    }

    /// Split the focused pane along `dir`. The new pane goes first (left or
    /// above) when `new_first`, and second otherwise.
    pub fn split_geometry(
        &mut self,
        dir: Dir,
        new_first: bool,
        cfg: &Config,
        geometry: PtyGeometry,
        waker: Waker,
    ) -> Result<()> {
        if self.tabs.is_empty() {
            return self.new_tab_geometry(cfg, geometry, waker);
        }
        // Clone shell-like launches, but keep direct agent/editor panes
        // split-friendly by falling back to a shell in the focused cwd. See
        // `split_focused_launch`.
        let (argv, cwd, launch) = self.split_focused_launch(cfg);
        self.check_split_depth()?;
        let new_id = self.spawn_pane_with_launch(
            cfg,
            geometry,
            waker,
            cwd.as_deref(),
            &argv,
            launch.as_ref(),
        )?;
        self.inherit_split_group(cfg, new_id);
        self.graft_split(new_id, dir, new_first)
    }

    /// Split running an explicit `argv` + cwd — e.g. a shell detected
    /// running inside the focused pane (`pwsh → wsl`). Mirrors `split` but with a
    /// caller-supplied command instead of cloning the pane's launch argv; the
    /// WSL `--cd` dir handling is applied via `launch_cwd`.
    #[allow(clippy::too_many_arguments)]
    #[allow(dead_code)]
    pub fn split_with(
        &mut self,
        dir: Dir,
        cfg: &Config,
        cols: usize,
        rows: usize,
        cw: u16,
        ch: u16,
        waker: Waker,
        argv: Vec<String>,
        raw_cwd: Option<String>,
    ) -> Result<()> {
        self.split_with_geometry(
            dir,
            false,
            cfg,
            PtyGeometry::from_cell_size(cols, rows, cw, ch),
            waker,
            argv,
            raw_cwd,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn split_with_geometry(
        &mut self,
        dir: Dir,
        new_first: bool,
        cfg: &Config,
        geometry: PtyGeometry,
        waker: Waker,
        argv: Vec<String>,
        raw_cwd: Option<String>,
    ) -> Result<()> {
        self.split_with_launch(dir, new_first, cfg, geometry, waker, argv, raw_cwd, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn split_with_launch(
        &mut self,
        dir: Dir,
        new_first: bool,
        cfg: &Config,
        geometry: PtyGeometry,
        waker: Waker,
        argv: Vec<String>,
        raw_cwd: Option<String>,
        launch: Option<&ReconnectLaunch>,
    ) -> Result<()> {
        let (argv, cwd) = launch_cwd(argv, raw_cwd);
        if self.tabs.is_empty() {
            return self.new_tab_with_overrides(
                cfg,
                geometry,
                waker,
                &argv,
                cwd.as_deref(),
                launch,
            );
        }
        self.check_split_depth()?;
        let new_id =
            self.spawn_pane_with_launch(cfg, geometry, waker, cwd.as_deref(), &argv, launch)?;
        self.inherit_split_group(cfg, new_id);
        self.graft_split(new_id, dir, new_first)
    }

    /// The split leaf each pane shown in `tab` gets from `area`: every
    /// pane, or only the focused one while the tab is zoomed. Structural
    /// questions (which pane is where, which way is up) use these; anything
    /// about the terminal inside a pane uses [`Mux::layout`].
    pub(crate) fn leaves(&self, tab: usize, area: Rect) -> Vec<(u64, Rect)> {
        let mut v = Vec::new();
        if let Some(t) = self.tabs.get(tab) {
            if t.zoomed {
                // Zoomed: only the focused pane, full area.
                v.push((t.focus, area));
            } else {
                t.root.layout(area, &mut v);
            }
        }
        v
    }

    /// Each pane shown in `tab`, with its leaf divided between its
    /// titlebar, terminal and preview lane, measured with `style`. The one
    /// place a pane's geometry comes from.
    pub(crate) fn layout(
        &self,
        tab: usize,
        area: Rect,
        style: LayoutStyle,
    ) -> Vec<(u64, PanePartition)> {
        let leaves = self.leaves(tab, area);
        // A zoomed pane keeps the titlebar of a split: it says the tab has
        // other panes and how to bring them back.
        let metrics = style.metrics(
            self.tabs
                .get(tab)
                .map_or(leaves.len(), |t| t.root.leaf_count()),
        );
        let lanes = self.tabs.get(tab).map(|t| &t.lanes);
        leaves
            .into_iter()
            .map(|(id, leaf)| {
                let lane = lanes.and_then(|lanes| lanes.get(&id)).copied();
                (id, partition_leaf(leaf, metrics, lane))
            })
            .collect()
    }

    /// `pane`'s partition in its own tab, shown or not: where it is, or,
    /// behind another pane's zoom, where it will be once the zoom ends. A
    /// lane asked for while its pane is out of sight is measured here.
    pub(crate) fn partition_of(
        &self,
        pane: u64,
        area: Rect,
        style: LayoutStyle,
    ) -> Option<PanePartition> {
        let tab = &self.tabs[self.tab_of(pane)?];
        let mut leaves = Vec::new();
        if tab.zoomed && tab.focus == pane {
            leaves.push((pane, area));
        } else {
            tab.root.layout(area, &mut leaves);
        }
        let metrics = style.metrics(tab.root.leaf_count());
        let (_, leaf) = leaves.into_iter().find(|(id, _)| *id == pane)?;
        Some(partition_leaf(leaf, metrics, tab.lanes.get(&pane).copied()))
    }

    /// The tab holding `pane`, if any.
    fn tab_of(&self, pane: u64) -> Option<usize> {
        self.tabs
            .iter()
            .position(|tab| tab.root.leaf_ids().contains(&pane))
    }

    /// The lane `pane` has, if any.
    pub(crate) fn lane(&self, pane: u64) -> Option<LaneRequest> {
        self.tabs
            .iter()
            .find_map(|tab| tab.lanes.get(&pane).copied())
    }

    /// Give `pane` an expanded preview lane on `side`, or expand the one it
    /// has where it is. Returns whether its geometry changed.
    pub(crate) fn open_lane(&mut self, pane: u64, side: LaneSide, initial_fraction: f32) -> bool {
        let Some(tab) = self.tab_of(pane) else {
            return false;
        };
        let lanes = &mut self.tabs[tab].lanes;
        match lanes.get_mut(&pane) {
            Some(lane) if lane.expanded => false,
            Some(lane) => {
                lane.expanded = true;
                true
            }
            None => {
                lanes.insert(pane, LaneRequest::new(side, initial_fraction, true));
                true
            }
        }
    }

    /// Collapse `pane`'s lane to its strip, or expand it. Returns whether
    /// anything changed.
    pub(crate) fn set_lane_expanded(&mut self, pane: u64, expanded: bool) -> bool {
        self.tabs
            .iter_mut()
            .find_map(|tab| tab.lanes.get_mut(&pane))
            .is_some_and(|lane| std::mem::replace(&mut lane.expanded, expanded) != expanded)
    }

    /// Move the edge of `pane`'s expanded lane to `pointer`, in the window's
    /// `area`: the lane takes the share of its pane that leaves, held so the
    /// terminal keeps its floor and the lane its least. Measured in the
    /// pane's own tab, as [`Self::partition_of`] does. Returns whether the
    /// share changed.
    pub(crate) fn drag_lane_edge(
        &mut self,
        pane: u64,
        area: Rect,
        style: LayoutStyle,
        pointer: (f32, f32),
    ) -> bool {
        let Some(tab) = self.tab_of(pane) else {
            return false;
        };
        let mut leaves = Vec::new();
        let tab = &mut self.tabs[tab];
        if tab.zoomed && tab.focus == pane {
            leaves.push((pane, area));
        } else {
            tab.root.layout(area, &mut leaves);
        }
        let metrics = style.metrics(tab.root.leaf_count());
        let (Some((_, leaf)), Some(lane)) = (
            leaves.into_iter().find(|(id, _)| *id == pane),
            tab.lanes.get_mut(&pane).filter(|lane| lane.expanded),
        ) else {
            return false;
        };
        let body = partition_leaf(leaf, metrics, None).body();
        let edge = match lane.side {
            LaneSide::Bottom => pointer.1,
            LaneSide::Right => pointer.0,
        };
        let Some(fraction) = fraction_at_edge(body, metrics, lane.side, edge) else {
            return false;
        };
        let next = lane.with_fraction(fraction);
        std::mem::replace(lane, next) != next
    }

    /// Close `pane`'s lane. Returns whether it had one.
    pub(crate) fn close_lane(&mut self, pane: u64) -> bool {
        self.tabs
            .iter_mut()
            .any(|tab| tab.lanes.remove(&pane).is_some())
    }

    /// Keep only the lanes of panes still in their tab that `keep` accepts.
    /// Returns whether any lane went.
    pub(crate) fn retain_lanes(&mut self, mut keep: impl FnMut(u64) -> bool) -> bool {
        let mut changed = false;
        for tab in &mut self.tabs {
            let leaves = tab.root.leaf_ids();
            let before = tab.lanes.len();
            tab.lanes
                .retain(|pane, _| leaves.contains(pane) && keep(*pane));
            changed |= tab.lanes.len() != before;
        }
        changed
    }

    pub fn active_pane_count(&self) -> usize {
        self.tabs
            .get(self.active)
            .map(|tab| tab.root.leaf_ids().len())
            .unwrap_or(0)
    }

    /// Rectangle a new pane will occupy after a 50/50 split of the focused
    /// leaf: the first child when `new_first`, else the second. This
    /// intentionally ignores zoom (the split action exits zoom) and mirrors
    /// `Node::layout` rounding exactly.
    pub fn prospective_split_rect(&self, dir: Dir, new_first: bool, area: Rect) -> Option<Rect> {
        let tab = self.tabs.get(self.active)?;
        let mut layout = Vec::new();
        tab.root.layout(area, &mut layout);
        let (_, leaf) = layout.into_iter().find(|(id, _)| *id == tab.focus)?;
        Some(pane_drop_preview(leaf, dir, new_first))
    }

    /// The divider seams of `tab` laid out over `area`,
    /// matching `layout`'s geometry. Empty when the tab is zoomed (one pane, no
    /// dividers) — so mouse drag-to-resize is inert in zoom, as it should be.
    pub fn split_seams(&self, tab: usize, area: Rect) -> Vec<SplitSeam> {
        let mut out = Vec::new();
        if let Some(t) = self.tabs.get(tab)
            && !t.zoomed
        {
            let mut path = Vec::new();
            t.root.dividers(area, &mut path, &mut out);
        }
        out
    }

    /// Set the ratio of the split addressed by `path` in `tab`.
    /// Returns whether a split was found (false on a stale path). The ratio is
    /// kept finite and strictly inside `(0, 1)`; `layout` holds the divider
    /// [`MIN_SPLIT_PX`] clear of either edge when it turns it into geometry.
    pub fn set_split_ratio(&mut self, tab: usize, path: &[bool], ratio: f32) -> bool {
        self.tabs
            .get_mut(tab)
            .map(|t| t.root.set_ratio_at(path, ratio))
            .unwrap_or(false)
    }

    /// Give every pane inside the split addressed by `path` in `tab` an equal
    /// share, leaving the rest of the tab as it is. False on a stale path.
    /// Call `resize_all` afterward to update the PTYs.
    pub fn equalize_split(&mut self, tab: usize, path: &[bool]) -> bool {
        self.tabs
            .get_mut(tab)
            .is_some_and(|t| t.root.equalize_at(path))
    }

    /// Toggle zoom (maximize the focused pane) for the active tab.
    pub fn toggle_zoom(&mut self) {
        let a = self.active;
        if let Some(t) = self.tabs.get_mut(a) {
            t.zoomed = !t.zoomed;
        }
    }

    /// Whether the active tab is currently zoomed (used by
    /// `Action::ScaledZoom` to decide whether it's the enter-zoom path
    /// — which scales the font up — or the leave-zoom path — which
    /// restores the saved size).
    pub fn is_zoomed(&self) -> bool {
        self.tabs
            .get(self.active)
            .map(|t| t.zoomed)
            .unwrap_or(false)
    }

    pub fn active_focus(&self) -> Option<u64> {
        self.tabs.get(self.active).map(|t| t.focus)
    }

    pub fn focused(&mut self) -> Option<&mut Pane> {
        let id = self.tabs.get(self.active)?.focus;
        self.panes.get_mut(&id)
    }

    /// The focused pane's launching argv (empty if none). Read-only, so the
    /// paste / drag-drop path can pick shell-appropriate path quoting and WSL
    /// translation without taking a `&mut` borrow of the pane.
    pub(crate) fn focused_argv(&self) -> Vec<String> {
        self.active_focus()
            .and_then(|id| self.panes.get(&id))
            .map(|p| p.path_argv().to_vec())
            .unwrap_or_default()
    }

    /// Which pane's rect contains `(px, py)`, with that rect — the drop-target
    /// half of dragging a terminal.
    ///
    /// Unlike [`Mux::focus_at`], this only reads the layout. A point outside
    /// every pane must read as "no target here" so the drop hint disappears,
    /// rather than naming a pane the cursor is not over.
    pub fn pane_rect_at(&self, area: Rect, px: f32, py: f32) -> Option<(u64, Rect)> {
        self.leaves(self.active, area)
            .into_iter()
            .find(|&(_, (x, y, w, h))| px >= x && px < x + w && py >= y && py < y + h)
    }

    /// Terminator parity: move a pane to a new position beside another pane in
    /// the same tab — the tree half of dragging a terminal somewhere else.
    ///
    /// `moving` is lifted out (collapsing whatever split it leaves behind, the
    /// same way closing it would) and re-grafted as a sibling of `target`,
    /// split along `dir`, on the near side when `before`. Returns whether
    /// anything moved.
    ///
    /// Refused, rather than half-done, when: the two are the same pane; either
    /// is not a leaf of the active tab; or the tab has fewer than two panes.
    /// The order matters — the lift has to happen before the graft, or a
    /// `moving` that is `target`'s own sibling would be grafted onto a tree it
    /// is still part of, and appear twice.
    pub fn move_pane_beside(&mut self, moving: u64, target: u64, dir: Dir, before: bool) -> bool {
        if moving == target {
            return false;
        }
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return false;
        };
        if !tab.root.contains(moving) || !tab.root.contains(target) {
            return false;
        }
        let root = tab.root.clone();
        // `remove_leaf` reports three outcomes, and two of them are ordinary:
        //   `Ok(tree)`       the pane sat somewhere below the root; the tree
        //                    comes back with its parent split collapsed.
        //   `Err(Some(rest))` the pane was a DIRECT child of the root split, so
        //                    the root itself collapsed and its sibling subtree
        //                    is the new root. Normal, and the common case when
        //                    a tab holds one split.
        //   `Err(None)`      the pane WAS the whole tree. That means a tab of
        //                    one pane, which cannot also contain the target —
        //                    the `contains` guards above already excluded it —
        //                    so it is unreachable here. Refuse rather than
        //                    leave the tab holding the placeholder.
        let mut lifted = match root.remove_leaf(moving) {
            Ok(tree) => tree,
            Err(Some(rest)) => rest,
            Err(None) => return false,
        };
        if !lifted.split_leaf_ordered(target, moving, dir, before) {
            return false;
        }
        tab.root = lifted;
        tab.focus = moving;
        tab.zoomed = false;
        true
    }

    /// Terminator parity (`terminatorlib/window.py:rotate`): turn the active
    /// tab's whole layout a quarter turn. Returns whether there was anything to
    /// rotate — a single-pane tab has no splits and is left alone.
    ///
    /// Terminator rotates every pane in the visible tab, not just the one the
    /// cursor happens to be in, and it leaves zoom first so the user sees the
    /// result. Both are matched here.
    pub fn rotate_layout(&mut self, clockwise: bool) -> bool {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return false;
        };
        if matches!(tab.root, Node::Leaf(_)) {
            return false;
        }
        // Rotating a tree the user cannot see would rearrange their panes
        // behind a zoomed one, so drop zoom the way Terminator does.
        tab.zoomed = false;
        rotate_tree(&mut tab.root, clockwise);
        true
    }

    /// 0-based index of the focused pane within its tab's
    /// in-order traversal of the binary split tree. Used by
    /// `InsertPaneNumber` + `InsertPanePadded` to send the pane index
    /// to the PTY. Returns None when no tab exists.
    pub fn focused_pane_index_in_tab(&self) -> Option<usize> {
        let tab = self.tabs.get(self.active)?;
        let focus = tab.focus;
        fn walk(node: &Node, target: u64, idx: &mut usize) -> bool {
            match node {
                Node::Leaf(id) => {
                    if *id == target {
                        return true;
                    }
                    *idx += 1;
                    false
                }
                Node::Split { a, b, .. } => walk(a, target, idx) || walk(b, target, idx),
            }
        }
        let mut idx = 0;
        if walk(&tab.root, focus, &mut idx) {
            Some(idx)
        } else {
            None
        }
    }

    pub fn next_tab(&mut self) {
        if !self.tabs.is_empty() {
            self.active = (self.active + 1) % self.tabs.len();
            self.touch_active_tab_seen();
        }
    }

    pub fn prev_tab(&mut self) {
        if !self.tabs.is_empty() {
            self.active = (self.active + self.tabs.len() - 1) % self.tabs.len();
            self.touch_active_tab_seen();
        }
    }

    /// Move focus to the pane immediately **adjacent** in a direction, the way
    /// tmux / Terminator do: among panes that border the focused pane on the
    /// pressed side AND overlap it on the perpendicular axis, pick the smallest
    /// primary-axis gap, tie-broken by perpendicular center proximity.
    ///
    /// Ranking by distance between pane **centers** fails in a nested layout. A
    /// **diagonal** pane whose center is closer can beat a directly bordering
    /// one, and a Right press can pick an up-and-to-the-right pane whose center
    /// merely has a larger x. Comparing pane **edges** with a required
    /// perpendicular overlap rules both out. A pane that only shares a corner
    /// (zero overlap) is never a neighbor.
    ///
    /// No-op when nothing borders the focused pane in that direction. Zoomed
    /// tabs no-op implicitly: `layout` returns only the focused pane while
    /// zoomed, so the candidate loop is empty.
    pub fn focus_dir(&mut self, area: Rect, dx: i32, dy: i32) {
        if let Some(id) = self.pane_in_direction(area, dx, dy)
            && let Some(tab) = self.tabs.get_mut(self.active)
        {
            tab.focus = id;
        }
    }

    /// The focused pane's nearest neighbour in a direction, by the same
    /// geometry `focus_dir` navigates with: it must genuinely lie on that side
    /// and overlap on the other axis, nearest gap wins, ties broken by
    /// cross-axis centre distance.
    ///
    /// Shared rather than duplicated so moving a pane lands where focusing
    /// would have gone. Two copies of this would eventually disagree about what
    /// counts as "the pane to the left", and the user would meet the difference
    /// as a pane that moves somewhere other than where they were looking.
    ///
    /// Only visible panes are candidates: while the tab is zoomed, `layout`
    /// yields the focused pane alone, so every direction answers `None`. The
    /// adaptive `Alt+Arrow` routing relies on that to hand the chord to the
    /// program instead of swallowing it as a no-op.
    pub fn pane_in_direction(&self, area: Rect, dx: i32, dy: i32) -> Option<u64> {
        // `layout` rounds split seams with `.round()`, so a shared border between
        // adjacent panes can drift by up to ~1px; admit that slack on the side
        // test and clamp a tiny negative gap to 0.
        const EPS: f32 = 1.0;
        let a = self.active;
        let rects = self.leaves(a, area);
        let tab = self.tabs.get(a)?;
        let &(_, (fx, fy, fw, fh)) = rects.iter().find(|(id, _)| *id == tab.focus)?;
        let (fl, fr, ft, fb) = (fx, fx + fw, fy, fy + fh);
        let (fcx, fcy) = (fx + fw / 2.0, fy + fh / 2.0);

        // best = (primary-axis gap, perpendicular center distance, id);
        // smaller gap wins, ties broken by smaller perpendicular distance.
        let mut best: Option<(f32, f32, u64)> = None;
        for (id, (x, y, w, h)) in &rects {
            if *id == tab.focus {
                continue;
            }
            let (l, r, t, b) = (*x, *x + *w, *y, *y + *h);
            let (cx, cy) = (*x + *w / 2.0, *y + *h / 2.0);

            let (gap, perp) = if dx < 0 {
                if r > fl + EPS {
                    continue; // must lie to the LEFT (its right edge at/before our left)
                }
                if fb.min(b) - ft.max(t) <= 0.0 {
                    continue; // no vertical overlap → diagonal, not a neighbor
                }
                ((fl - r).max(0.0), (cy - fcy).abs())
            } else if dx > 0 {
                if l < fr - EPS {
                    continue;
                }
                if fb.min(b) - ft.max(t) <= 0.0 {
                    continue;
                }
                ((l - fr).max(0.0), (cy - fcy).abs())
            } else if dy < 0 {
                if b > ft + EPS {
                    continue; // must lie ABOVE (its bottom edge at/before our top)
                }
                if fr.min(r) - fl.max(l) <= 0.0 {
                    continue; // no horizontal overlap
                }
                ((ft - b).max(0.0), (cx - fcx).abs())
            } else {
                if t < fb - EPS {
                    continue;
                }
                if fr.min(r) - fl.max(l) <= 0.0 {
                    continue;
                }
                ((t - fb).max(0.0), (cx - fcx).abs())
            };

            let better = match best {
                None => true,
                // A small slack keeps two real neighbors whose gaps differ only
                // by rounding in the same tier so the perpendicular tie-break
                // (closest to the focused pane's cross-axis center) decides.
                Some((bg, bp, _)) => gap < bg - 1e-3 || ((gap - bg).abs() <= 1e-3 && perp < bp),
            };
            if better {
                best = Some((gap, perp, *id));
            }
        }
        best.map(|(_, _, id)| id)
    }

    pub fn focus_cycle(&mut self, area: Rect, forward: bool) {
        let a = self.active;
        let rects = self.leaves(a, area);
        if let Some(tab) = self.tabs.get_mut(a)
            && let Some(pos) = rects.iter().position(|(id, _)| *id == tab.focus)
        {
            let n = rects.len();
            let next = if forward {
                (pos + 1) % n
            } else {
                (pos + n - 1) % n
            };
            tab.focus = rects[next].0;
        }
    }

    /// Grow or shrink the focused pane's split. A zoomed tab shows only the
    /// focused pane, so there is no visible split to move: resizing then would
    /// change the hidden layout, and unzooming would show panes that moved
    /// without the user seeing them move.
    pub fn resize_focus(&mut self, dir: Dir, delta: f32) {
        let a = self.active;
        if let Some(tab) = self.tabs.get_mut(a)
            && !tab.zoomed
        {
            let f = tab.focus;
            tab.root.resize(f, dir, delta);
        }
    }

    /// Move the active tab `delta` positions along the bar, sliding every tab
    /// it passes over back by one. `delta > 0` moves the tab right, `delta <
    /// 0` moves it left. Clamps at the edges — this is the *drag* path, where a
    /// cursor that overshoots the last segment must stop there rather than
    /// fling the tab back to the front. The keyboard path is
    /// [`Mux::nudge_active_tab`], which wraps. Returns `true` if the tab
    /// actually moved.
    ///
    /// A `swap` is only equivalent to this slide when `|delta| == 1`. For
    /// anything larger it would send the tab at the destination back to the
    /// dragged tab's original slot, reordering the others. Drag-to-reorder
    /// reaches larger deltas routinely. The drag handler passes
    /// `tab_drag_target_index(cursor_x) - active`, Windows coalesces
    /// `WM_MOUSEMOVE` so one event can cross several narrow segments, and an
    /// overshoot past the right edge clamps to the LAST segment.
    pub fn move_active_tab(&mut self, delta: i32) -> bool {
        let n = self.tabs.len();
        if n < 2 || delta == 0 {
            return false;
        }
        let to = (self.active as i32 + delta).clamp(0, n as i32 - 1) as usize;
        self.relocate_active_tab(to)
    }

    /// `move_tab_left` / `move_tab_right`: shift the active tab one place and
    /// wrap around the ends, which is what Terminator's `move_tab` does
    /// (`window.py`: left from the first tab goes to the end, right from the
    /// last comes back to the front).
    ///
    /// Separate from [`Mux::move_active_tab`] because the two callers want
    /// different edge behaviour, and one function cannot have both: a keyboard
    /// press that stops dead at the end of the bar feels broken, while a *drag*
    /// that wraps would fling the tab across the bar the moment the cursor
    /// overshot the last segment. Drag clamps; the keys wrap.
    pub fn nudge_active_tab(&mut self, delta: i32) -> bool {
        let n = self.tabs.len();
        if n < 2 || delta == 0 {
            return false;
        }
        let to = (self.active as i32 + delta).rem_euclid(n as i32) as usize;
        self.relocate_active_tab(to)
    }

    /// Move tab `idx` `delta` places along the bar, wrapping like
    /// [`Mux::nudge_active_tab`], while the active tab stays active: the tab
    /// menu moves the tab it was opened on, which need not be the active one.
    pub fn nudge_tab(&mut self, idx: usize, delta: i32) -> bool {
        if idx == self.active {
            return self.nudge_active_tab(delta);
        }
        let n = self.tabs.len();
        if n < 2 || delta == 0 || idx >= n {
            return false;
        }
        let to = (idx as i32 + delta).rem_euclid(n as i32) as usize;
        let tab = self.tabs.remove(idx);
        let mut active = self.active;
        if active > idx {
            active -= 1;
        }
        self.tabs.insert(to, tab);
        if active >= to {
            active += 1;
        }
        self.active = active;
        true
    }

    /// Lift the active tab out of the bar and put it back down at `to`,
    /// following it with the focus. Shared by the drag and keyboard paths so
    /// they cannot drift apart on the part that actually reorders.
    fn relocate_active_tab(&mut self, to: usize) -> bool {
        let from = self.active;
        if to == from || to >= self.tabs.len() {
            return false;
        }
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        self.active = to;
        true
    }

    /// Focus whichever pane contains the pixel `(px, py)`.
    /// Focus the active tab's pane under `(px, py)` and return it, or `None`
    /// (focus unchanged) when no pane is there.
    pub fn focus_at(&mut self, area: Rect, px: f32, py: f32) -> Option<u64> {
        let a = self.active;
        let rects = self.leaves(a, area);
        let tab = self.tabs.get_mut(a)?;
        let (id, _) = rects
            .into_iter()
            .find(|(_, (x, y, w, h))| px >= *x && px < x + w && py >= *y && py < y + h)?;
        tab.focus = id;
        Some(id)
    }

    /// A pointer press in `pane_id` answers its focused bell.
    pub fn answer_bell_by_press(&self, pane_id: u64) {
        if let Some(pane) = self.panes.get(&pane_id) {
            pane.answer_focused_bell();
        }
    }

    /// Close the focused pane. Returns true if no tabs remain.
    ///
    /// `Node::remove_leaf` returns three distinct shapes that need three
    /// different responses:
    ///
    /// - `Ok(n)` — the leaf was nested deep; tree was restructured around
    ///   it. Replace the root with `n` and keep the tab.
    /// - `Err(Some(n))` — the focused leaf was directly under the root
    ///   `Split`; the sibling `n` is now the new root. Keep the tab —
    ///   `Ctrl+Shift+E` then `Ctrl+Shift+W` should close the pane, not
    ///   the whole tab.
    /// - `Err(None)` — the focused leaf was the only one in the tab
    ///   (single-pane tab); the tab is now empty and should close.
    pub fn close_focused(&mut self) -> bool {
        let a = self.active;
        if let Some(tab) = self.tabs.get_mut(a) {
            let focus = tab.focus;
            // Pick the post-close focus BEFORE removing the leaf so we know
            // which sibling subtree to promote. `neighbor_of` returns the first
            // leaf of the closed pane's sibling subtree, matching tmux/wezterm/
            // kitty's neighbor promotion; `first_leaf()` after the remove would
            // jump to the leftmost leaf of the whole tab.
            let neighbor = tab.root.neighbor_of(focus);
            let root = std::mem::replace(&mut tab.root, Node::Leaf(0));
            match root.remove_leaf(focus) {
                Ok(n) | Err(Some(n)) => {
                    tab.root = n;
                    if matches!(tab.root, Node::Leaf(_)) && !tab.scaled_zoom_owner {
                        tab.zoomed = false;
                    }
                    // Only repair focus when it's no longer a leaf in the
                    // collapsed tree, the same guard `reap_tabs` has. Closing
                    // always removes the focused leaf, so this normally fires;
                    // sharing the guard keeps focus on a valid leaf if that ever
                    // changes. `neighbor` is None only on a single-Leaf tree
                    // (handled by Err(None) below), so first_leaf is the safe
                    // fallback against a stale focus pointer.
                    if !tab.root.contains(tab.focus) {
                        tab.focus = neighbor.unwrap_or_else(|| tab.root.first_leaf());
                    }
                    self.panes.remove(&focus);
                }
                Err(None) => {
                    self.panes.remove(&focus);
                    self.tabs.remove(a);
                    if self.active >= self.tabs.len() && self.active > 0 {
                        self.active -= 1;
                    }
                }
            }
        }
        self.tabs.is_empty()
    }

    /// Point focus at `pane`, wherever it lives, so a subsequent
    /// [`Mux::close_focused`] acts on it. Returns false if the pane is gone.
    ///
    /// Used by the `ask-before-closing` confirm path: the prompt names the
    /// pane the user actually pointed at, and by the time they answer, focus
    /// may have moved to a sibling because the target's own shell exited.
    /// Re-focusing before closing keeps `close_focused`'s sibling-promotion
    /// and tab-collapse behavior exactly as-is rather than duplicating it.
    pub fn focus_pane(&mut self, pane: u64) -> bool {
        let Some(idx) = self.tab_index_of_any_pane(&[pane]) else {
            return false;
        };
        self.active = idx;
        if let Some(tab) = self.tabs.get_mut(idx) {
            tab.focus = pane;
        }
        true
    }

    pub fn close_tab(&mut self) -> bool {
        let a = self.active;
        self.close_tab_at(a)
    }

    /// Pane ids that name the tab at `idx` for as long as ANY of them lives —
    /// the inverse of [`Mux::tab_index_of_any_pane`], and the way to hold onto
    /// a tab across anything that can renumber the tab list.
    ///
    /// All of the tab's leaves, not just the first: anchoring on one pane
    /// meant a split tab stopped resolving the moment that particular pane's
    /// shell exited, even though the tab was still on screen with its other
    /// panes running — and the confirm prompt would then quietly do nothing.
    pub fn tab_anchor_panes(&self, idx: usize) -> Vec<u64> {
        self.tabs
            .get(idx)
            .map(|t| t.root.leaf_ids())
            .unwrap_or_default()
    }

    /// Index of the tab holding any of `panes`, or `None` if none of them is
    /// in a tab any more (the tab is gone).
    ///
    /// A tab index is only meaningful at the instant it is read: a shell
    /// exiting reaps its pane, which can drop a whole tab and shift every
    /// index after it down one. That is fine for code that closes a tab
    /// immediately, but not for anything that remembers a tab across a
    /// pause — most of all the `ask-before-closing` prompt, which can sit on
    /// screen indefinitely waiting for an answer. Naming the tab by the panes
    /// it holds survives those shifts, and a pane id is never reused, so a
    /// stale set resolves to `None` (the tab is gone) rather than to somebody
    /// else's tab.
    pub fn tab_index_of_any_pane(&self, panes: &[u64]) -> Option<usize> {
        // `Node::contains` walks the tree and answers membership directly.
        // Building a `leaf_ids()` Vec per tab just to search it allocated on
        // every confirm re-resolve and on every `focus_pane`, which passes a
        // single id.
        self.tabs
            .iter()
            .position(|t| panes.iter().any(|id| t.root.contains(*id)))
    }

    /// Terminator parity (detachable tabs): extract a tab from the tabs list
    /// WITHOUT dropping its panes' PTYs. [`Mux::detach_tab`] builds on this to
    /// move a live tab between windows.
    ///
    /// Returns the extracted Tab (its `focus` included); the Pane structs
    /// themselves stay in self.panes (extract only touches tabs vec). The
    /// caller is responsible for transferring or dropping those Pane refs.
    ///
    /// Returns None for out-of-range idx.
    #[allow(dead_code)]
    pub fn extract_tab(&mut self, idx: usize) -> Option<Tab> {
        if idx >= self.tabs.len() {
            return None;
        }
        let tab = self.tabs.remove(idx);
        // Keep `active` valid + consistent with close_tab_at/reap_tabs: shift
        // left only when a tab strictly BEFORE active was removed; when the
        // active tab itself is removed the right neighbor slides into the slot
        // so focus moves RIGHT (active stays put), clamping if it ran off the
        // end (removing the last tab).
        if self.active > idx {
            self.active -= 1;
        }
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len().saturating_sub(1);
        }
        Some(tab)
    }

    /// Companion to extract_tab: insert a Tab into
    /// the tabs vec at the given index. [`Mux::attach_tab`] uses it to land a
    /// tab moved from another window. `at` clamps to [0, tabs.len()].
    #[allow(dead_code)]
    pub fn insert_tab(&mut self, at: usize, tab: Tab) {
        let pos = at.min(self.tabs.len());
        self.tabs.insert(pos, tab);
        // Make the inserted tab active so the user sees the
        // transferred work immediately.
        self.active = pos;
    }

    /// Lift the tab at `idx` out of this Mux, LIVE —
    /// the Tab struct plus its `Pane`s (PTYs, reader threads, scrollback,
    /// everything) leave together, untouched. The in-process tab move
    /// feeds the result straight into another window's `attach_tab`.
    ///
    /// Composition contract: `extract_tab` handles the tabs-vec removal and
    /// the active-index fixup (shift-left / clamp, drift-guarded by
    /// `extract_and_insert_tab_roundtrip`); this adds the pane transfer.
    /// Unlike `close_tab_at`, nothing is pushed to `closed_tabs` — the tab
    /// isn't closing, it's moving. Returns `None` for an out-of-range idx.
    /// The panes of tab `idx`, if it exists.
    pub fn tab_pane_ids(&self, idx: usize) -> Vec<u64> {
        let mut ids = Vec::new();
        if let Some(tab) = self.tabs.get(idx) {
            collect_ids(&tab.root, &mut ids);
        }
        ids
    }

    fn broadcasts_tab_group(&self, tab: &Tab) -> bool {
        matches!(&self.broadcast, BroadcastScope::Group(name) if tab.generated_group_name.as_ref() == Some(name))
    }

    pub fn detach_tab(&mut self, idx: usize) -> Option<DetachedTab> {
        let mut tab = self.extract_tab(idx)?;
        if self.broadcasts_tab_group(&tab) {
            self.broadcast_tab_away = true;
        }
        // A lane shows what its window holds for it, which stays behind.
        tab.lanes.clear();
        let mut ids = Vec::new();
        collect_ids(&tab.root, &mut ids);
        let group = self.generated_window_group.map(WindowGroup::name);
        let panes = ids
            .into_iter()
            .filter_map(|id| {
                let mut pane = self.panes.remove(&id)?;
                if group.is_some() && pane.group_name == group {
                    pane.departed_window_group = self.generated_window_group;
                }
                Some((id, pane))
            })
            .collect();
        // The user lands on whichever tab slid into focus; mark it seen so
        // its activity dot clears (same as every other tab-switch path).
        self.touch_active_tab_seen();
        Some(DetachedTab { tab, panes })
    }

    pub(crate) fn has_departed_member(&self, group: WindowGroup) -> bool {
        self.panes
            .values()
            .any(|pane| pane.departed_window_group == Some(group))
    }

    pub(crate) fn group_names(&self, tab: Option<&Tab>) -> impl Iterator<Item = &String> {
        let retained = self.broadcast_tab_away && tab.is_some_and(|t| self.broadcasts_tab_group(t));
        let broadcast = match &self.broadcast {
            BroadcastScope::Group(name) if !retained => Some(name),
            _ => None,
        };
        broadcast.into_iter().chain(
            self.panes
                .values()
                .filter_map(|pane| pane.group_name.as_ref()),
        )
    }

    // Claiming a name by hand or moving a named group into a window does not
    // give an empty local toggle ownership of that group.
    pub(crate) fn forget_empty_groups(&mut self, claimed: impl Fn(&str) -> bool) {
        if let BroadcastScope::Group(name) = &self.broadcast
            && claimed(name)
        {
            self.broadcast_tab_away = false;
        }
        if let Some(group) = self.generated_window_group {
            let name = group.name();
            if claimed(&name)
                && self
                    .panes
                    .values()
                    .all(|p| p.group_name.as_ref() != Some(&name))
            {
                self.generated_window_group = None;
            }
        }
        for tab in &mut self.tabs {
            if let Some(name) = &tab.generated_group_name
                && claimed(name)
                && !tab.root.leaf_ids().iter().any(|id| {
                    self.panes.get(id).and_then(|pane| pane.group_name.as_ref()) == Some(name)
                })
            {
                tab.generated_group_name = None;
            }
        }
    }

    pub(crate) fn dock_tab(&mut self, mut dt: DetachedTab, at: usize) -> usize {
        let incoming: std::collections::HashSet<_> = dt
            .panes
            .iter()
            .filter_map(|(_, pane)| pane.group_name.as_deref())
            .collect();
        let returning = dt.panes.iter().find_map(|(_, pane)| {
            (pane.departed_window_group? == self.generated_window_group?)
                .then_some(pane.group_name.as_deref()?)
        });
        self.forget_empty_groups(|name| incoming.contains(name) && returning != Some(name));
        if let Some(name) = &dt.tab.generated_group_name
            && !incoming.contains(name.as_str())
            && self.group_names(Some(&dt.tab)).any(|local| local == name)
        {
            dt.tab.generated_group_name = None;
        }
        // Font zoom belongs to the destination window.
        dt.tab.scaled_zoom_owner = false;
        self.attach_tab(dt, Some(at))
    }

    /// Attach a detached tab (panes and all) to this Mux
    /// at `at` (clamped; `None` = append). The inserted tab becomes active —
    /// `insert_tab` semantics — and is marked seen. Returns the index it
    /// landed at. Pane ids can't collide: they're process-global
    /// (`NEXT_PANE_ID`), and a detached tab's ids left their source map.
    pub fn attach_tab(&mut self, dt: DetachedTab, at: Option<usize>) -> usize {
        if self.broadcasts_tab_group(&dt.tab) {
            self.broadcast_tab_away = false;
        }
        for (id, p) in dt.panes {
            debug_assert!(
                !self.panes.contains_key(&id),
                "pane id {id} already present in target Mux (global-id invariant broken)"
            );
            // Release builds must SURVIVE an id collision, not silently corrupt:
            // a blind `insert` would overwrite the resident pane and LEAK it (its
            // PTY + child process would dangle, untracked, until the OS reaps
            // them). The global `NEXT_PANE_ID` allocator makes a collision a bug,
            // but if one ever slips through (a stale detached tab re-attached
            // twice, a future per-Mux regression), log it and DROP the displaced
            // pane so its PTY/child end cleanly instead of leaking. The
            // `debug_assert!` above still trips the invariant in test builds.
            if let Some(old) = self.panes.insert(id, p) {
                log::error!(
                    "attach_tab: pane id {id} collided with an existing pane in the \
                     target Mux (global-id invariant broken); dropping the displaced \
                     pane to end its PTY/child"
                );
                drop(old);
            }
        }
        let pos = at.unwrap_or(self.tabs.len()).min(self.tabs.len());
        self.insert_tab(pos, dt.tab);
        self.touch_active_tab_seen();
        pos
    }

    /// Close the entire window: drop every pane in every tab. The caller
    /// (the chrome layer) then exits the event loop because `tabs` is
    /// empty. Distinct from `close_tab`, which only closes the focused tab.
    /// Returns true (for parity with `close_tab` / `close_tab_at`; the chrome
    /// callers use it as "exit now").
    pub fn close_window(&mut self) -> bool {
        self.panes.clear();
        self.tabs.clear();
        self.active = 0;
        true
    }

    /// Close the tab at `idx` (all its panes). Returns true if no tabs remain.
    pub fn close_tab_at(&mut self, idx: usize) -> bool {
        if idx < self.tabs.len() {
            // Snapshot the first leaf's argv+cwd before
            // dropping the tab so `Action::UndoCloseTab` can bring it
            // back. The ring is LIFO-bounded; closing tabs faster than
            // we undo evicts the oldest.
            let first_leaf = self.tabs[idx].root.first_leaf();
            if let Some(pane) = self.panes.get(&first_leaf) {
                let snap = ClosedTab::capture(
                    idx,
                    pane.argv.clone(),
                    pane.term.current_dir_or_native(),
                    pane.reconnect_launch.clone(),
                );
                if self.closed_tabs.len() >= CLOSED_TAB_RING_CAP {
                    self.closed_tabs.pop_front();
                }
                self.closed_tabs.push_back(snap);
            }
            let mut ids = Vec::new();
            collect_ids(&self.tabs[idx].root, &mut ids);
            for &id in &ids {
                self.panes.remove(&id);
            }
            self.closed_panes.extend(ids);
            self.tabs.remove(idx);
            // Keep `active` valid: clamp if it ran off the end, or shift
            // left if a tab before it was removed.
            if (self.active >= self.tabs.len() || self.active > idx) && self.active > 0 {
                self.active -= 1;
            }
        }
        self.tabs.is_empty()
    }

    /// Close the panes `captured` that are still open outside tab `keep`,
    /// which becomes the active tab, and say what closed, in order. A tab
    /// whose every pane is captured closes whole, the last first, so each
    /// index names the tab it was read for; a tab that has gained panes since
    /// they were captured loses only the captured ones, and a tab of none
    /// stays.
    pub fn close_tabs_except(&mut self, keep: usize, captured: &[u64]) -> Vec<BulkClosed> {
        let kept = self.tab_anchor_panes(keep);
        if kept.is_empty() {
            return Vec::new();
        }
        let mut closed = Vec::new();
        for idx in (0..self.tabs.len()).rev() {
            let panes = self.tabs[idx].root.leaf_ids();
            if idx != keep && !panes.is_empty() && panes.iter().all(|id| captured.contains(id)) {
                self.close_tab_at(idx);
                closed.push(BulkClosed::Tab(idx));
            }
        }
        for &pane in captured {
            let Some(idx) = self.tab_index_of_any_pane(&[pane]) else {
                continue;
            };
            if Some(idx) != self.tab_index_of_any_pane(&kept) && self.focus_pane(pane) {
                self.close_focused();
                closed.push(BulkClosed::Pane(pane));
            }
        }
        self.active = self.tab_index_of_any_pane(&kept).unwrap_or(0);
        self.touch_active_tab_seen();
        closed
    }

    /// Open a new tab that duplicates the focused pane's argv + OSC-7
    /// cwd (iTerm2's "Duplicate Tab" affordance). Falls
    /// back to the configured shell when the focused pane has empty
    /// argv (`new_tab_with` semantics — empty argv ≡ shell). With no
    /// focused pane to duplicate, it opens a plain new tab instead.
    #[allow(clippy::too_many_arguments)]
    #[allow(dead_code)]
    pub fn duplicate_focused_tab(
        &mut self,
        cfg: &Config,
        cols: usize,
        rows: usize,
        cw: u16,
        ch: u16,
        waker: Waker,
    ) -> Result<()> {
        self.duplicate_focused_tab_geometry(
            cfg,
            PtyGeometry::from_cell_size(cols, rows, cw, ch),
            waker,
        )
    }

    pub fn duplicate_focused_tab_geometry(
        &mut self,
        cfg: &Config,
        geometry: PtyGeometry,
        waker: Waker,
    ) -> Result<()> {
        if self
            .active_focus()
            .and_then(|id| self.panes.get(&id))
            .is_none()
        {
            return self.new_tab_geometry(cfg, geometry, waker);
        }
        // Clone via the shared helper so a WSL tab duplicates
        // with `wsl --cd <dir>` instead of falling back to the home dir.
        let (argv, cwd, launch) = self.clone_focused_launch(cfg);
        self.new_tab_with_overrides(cfg, geometry, waker, &argv, cwd.as_deref(), launch.as_ref())
    }

    /// Split the focused pane and run the *same* program in the new
    /// half (iTerm2's "Duplicate Pane" affordance). Mirrors `split`
    /// but clones the focused pane's argv even for a direct agent/editor
    /// launch (see `split_focused_launch`), so a `kettle -e vim file` pane
    /// duplicates into a second vim instance in the same cwd.
    #[allow(clippy::too_many_arguments)]
    #[allow(dead_code)]
    pub fn duplicate_focused_pane(
        &mut self,
        dir: Dir,
        cfg: &Config,
        cols: usize,
        rows: usize,
        cw: u16,
        ch: u16,
        waker: Waker,
    ) -> Result<()> {
        self.duplicate_focused_pane_geometry(
            dir,
            cfg,
            PtyGeometry::from_cell_size(cols, rows, cw, ch),
            waker,
        )
    }

    pub fn duplicate_focused_pane_geometry(
        &mut self,
        dir: Dir,
        cfg: &Config,
        geometry: PtyGeometry,
        waker: Waker,
    ) -> Result<()> {
        if self.tabs.is_empty() {
            return self.new_tab_geometry(cfg, geometry, waker);
        }
        // Clone the focused pane's argv + cwd, WSL-aware, as
        // `duplicate_focused_tab` does.
        let (argv, cwd, launch) = self.clone_focused_launch(cfg);
        self.check_split_depth()?;
        let new_id = self.spawn_pane_with_launch(
            cfg,
            geometry,
            waker,
            cwd.as_deref(),
            &argv,
            launch.as_ref(),
        )?;
        self.graft_split(new_id, dir, false)
    }

    /// Restore the most-recently-closed tab. Returns `true` if a tab
    /// was actually restored. Inserts at the original index (clamped
    /// to the current tab count); the new tab becomes active.
    #[allow(clippy::too_many_arguments)]
    #[allow(dead_code)]
    pub fn undo_close_tab(
        &mut self,
        cfg: &Config,
        cols: usize,
        rows: usize,
        cw: u16,
        ch: u16,
        waker: Waker,
    ) -> Result<bool> {
        self.undo_close_tab_geometry(cfg, PtyGeometry::from_cell_size(cols, rows, cw, ch), waker)
    }

    pub fn undo_close_tab_geometry(
        &mut self,
        cfg: &Config,
        geometry: PtyGeometry,
        waker: Waker,
    ) -> Result<bool> {
        let Some(snap) = self.closed_tabs.back().cloned() else {
            return Ok(false);
        };
        // Re-spawn the same argv + cwd. Empty argv → configured shell
        // (matches `new_tab_with`'s contract).
        let (argv, cwd) = snap.launch();
        let id = self.spawn_pane_with_launch(
            cfg,
            geometry,
            waker,
            cwd.as_deref(),
            &argv,
            snap.reconnect_launch.as_ref(),
        )?;
        self.closed_tabs.pop_back();
        let insert_at = snap.original_index.min(self.tabs.len());
        self.tabs.insert(
            insert_at,
            Tab {
                root: Node::Leaf(id),
                focus: id,
                title_override: None,
                zoomed: false,
                last_output_at: None,
                last_seen_at: None,
                bell: false,
                scaled_zoom_owner: false,
                generated_group_name: None,
                lanes: HashMap::new(),
            },
        );
        self.active = insert_at;
        self.touch_active_tab_seen();
        Ok(true)
    }

    /// The panes destroyed since the last call; see `closed_panes`.
    pub fn take_closed_panes(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.closed_panes)
    }

    /// Replace a held process in place, preserving the split, tab and pane identity.
    /// Spawn failure leaves its output and restart controls available.
    pub fn restart_held(
        &mut self,
        id: u64,
        cfg: &Config,
        geometry: PtyGeometry,
        waker: Waker,
    ) -> Result<bool> {
        let Some(pane) = self
            .panes
            .get(&id)
            .filter(|pane| pane.held && pane.held_child_reaped)
        else {
            return Ok(false);
        };
        let command = pane.term.launch.clone();
        let argv = pane.argv.clone();
        let launch = pane.reconnect_launch.clone();
        let group = pane.group_name.clone();
        let origin = pane.departed_window_group;
        let read_only = pane.read_only;
        let completion_overlay = pane.completion_overlay;
        self.spawn_pane_replaying(
            cfg,
            geometry,
            waker,
            None,
            &argv,
            launch.as_ref(),
            Some((id, &command)),
        )?;
        if let Some(pane) = self.panes.get_mut(&id) {
            pane.group_name = group;
            pane.departed_window_group = origin;
            pane.read_only = read_only;
            // Replayed startup handlers still own the original completion capability.
            pane.completion_overlay = completion_overlay;
        }
        Ok(true)
    }

    /// Reap panes whose child exited; prune empty splits/tabs.
    pub fn reap(&mut self) -> ReapOutcome {
        let dead: Vec<u64> = self
            .panes
            .iter_mut()
            .filter_map(|(id, p)| {
                if is_reapable(p.closed, p.held, p.exit_observed) {
                    Some(*id)
                } else {
                    None
                }
            })
            .collect();
        let layout_changed = !dead.is_empty();
        for id in &dead {
            self.panes.remove(id);
        }
        Self::reap_tabs(&mut self.tabs, &mut self.active, &dead);
        self.closed_panes.extend(dead);
        ReapOutcome {
            mux_empty: self.tabs.is_empty(),
            layout_changed,
        }
    }

    /// Retry collection for a held pane whose ordered PTY EOF beat the direct
    /// child's exit status. This never decides pane lifetime; it only prevents
    /// Hold from leaving a zombie until the user eventually closes the pane.
    /// Returns whether another bounded poll is still needed.
    pub fn poll_held_child_statuses(&mut self) -> bool {
        let mut pending = false;
        for pane in self.panes.values_mut() {
            if pane.held && pane.exit_observed && !pane.held_child_reaped {
                pane.exit_code = pane.term.child_exit_code();
                pane.held_child_reaped = pane.exit_code.is_some();
                if pane.held_child_reaped && pane.exit_code == Some(0) && pane.close_on_success {
                    pane.closed = true;
                }
                pending |= !pane.held_child_reaped;
            }
        }
        pending
    }

    /// Pure helper for `reap`'s tab-mutation step: walk every tab,
    /// prune dead panes from its split tree, drop any tab whose tree
    /// collapses to empty, and keep `active` pointing at the *same
    /// tab the user is focused on* after the shift (not the same
    /// numeric index). Extracted so the active-index bookkeeping is
    /// testable without spawning real PTYs to populate `self.panes`.
    pub(crate) fn reap_tabs(tabs: &mut Vec<Tab>, active: &mut usize, dead_ids: &[u64]) {
        for id in dead_ids {
            let mut ti = 0;
            while ti < tabs.len() {
                // Same neighbor promotion as `close_focused`. When the dying
                // leaf IS the focused one, capture the neighbor BEFORE the
                // destructive `remove_leaf` so focus can move to it instead of
                // jumping to the leftmost leaf of the whole tab.
                let neighbor_if_focused = if tabs[ti].focus == *id {
                    tabs[ti].root.neighbor_of(*id)
                } else {
                    None
                };
                let root = std::mem::replace(&mut tabs[ti].root, Node::Leaf(0));
                match root.remove_leaf(*id) {
                    // `Err(Some(n))` means the dying leaf was a direct child of
                    // root and `n` is the surviving sibling. The tab MUST stay,
                    // with `n` as the new root, or `exit` in either pane of a
                    // 2-pane tab would delete the whole tab. Reachable in
                    // production after `Mux::reap` consumes the pane's drained PTY
                    // exit event. Same Ok(n)/Err(Some(n))/Err(None) distinction as
                    // `close_focused`.
                    Ok(n) | Err(Some(n)) => {
                        tabs[ti].root = n;
                        if matches!(tabs[ti].root, Node::Leaf(_)) && !tabs[ti].scaled_zoom_owner {
                            tabs[ti].zoomed = false;
                        }
                        if !tabs[ti].root.contains(tabs[ti].focus) {
                            tabs[ti].focus =
                                neighbor_if_focused.unwrap_or_else(|| tabs[ti].root.first_leaf());
                        }
                        ti += 1;
                    }
                    Err(None) => {
                        tabs.remove(ti);
                        // Keep `active` on the same tab, not the same index.
                        // Removing a tab at `ti < active` shifts every later tab
                        // left by one, so decrement. At `ti == active`, leave it
                        // so focus falls on the right neighbor that takes the
                        // slot, like every modern terminal; the clamp below
                        // catches a removed last tab.
                        if ti < *active {
                            *active -= 1;
                        }
                    }
                }
            }
        }
        if *active >= tabs.len() && *active > 0 {
            *active = tabs.len().saturating_sub(1);
        }
    }

    /// Deliver identical bytes to the panes selected by this mux's broadcast
    /// scope and report both the worst rejection and whether any pane accepted.
    pub(crate) fn broadcast_write_delivery(
        &mut self,
        bytes: &[u8],
        scroll_to_bottom: bool,
        receipt_pane: impl Into<PasteReceiptOwners> + Copy,
    ) -> PaneInputDelivery {
        self.broadcast_write_inner(bytes, scroll_to_bottom, receipt_pane)
    }

    fn broadcast_write_inner(
        &mut self,
        bytes: &[u8],
        scroll_to_bottom: bool,
        receipt_pane: impl Into<PasteReceiptOwners> + Copy,
    ) -> PaneInputDelivery {
        // Respect the `BroadcastScope` enum. Off short-circuits; Tab keeps the
        // active-tab behavior; All targets every pane window-wide; Group(name)
        // targets cross-tab matches.
        let ids = self.broadcast_target_ids();
        let mut delivery = PaneInputDelivery::new();
        for id in ids {
            if let Some(p) = self.panes.get_mut(&id) {
                // A read-only pane drops user input (keystroke /
                // paste / broadcast). The child still produces output.
                let pane_result = p.feed_input(bytes);
                if pane_result.is_queued()
                    && scroll_to_bottom
                    && let Ok(mut term) = p.term.term.lock()
                {
                    term.scroll_display(kettle_core::Scroll::Bottom);
                }
                delivery.record_for(id, receipt_pane, pane_result);
            }
        }
        delivery
    }

    /// Deliver a broadcast that ANOTHER window is originating, to the panes in
    /// this one that its scope selects.
    ///
    /// A named group is a set the user declared, and `group_all` already spans
    /// every window (`window.py:933`, matching Terminator's process-wide
    /// terminal collection). A broadcast that stopped at the window you type in
    /// would reach only half of a group spread over two windows, with nothing on
    /// screen to say so, since the other window's titlebars still show the group.
    ///
    /// Only `Group` crosses. `Tab` is defined by a focused tab, which exists in
    /// exactly one window; `All` is kettle's own window-wide scope and stays
    /// that way; `Off` sends nothing anywhere.
    pub(crate) fn broadcast_write_foreign_delivery(
        &mut self,
        scope: &BroadcastScope,
        bytes: &[u8],
        scroll_to_bottom: bool,
        receipt_pane: impl Into<PasteReceiptOwners> + Copy,
    ) -> PaneInputDelivery {
        let mut delivery = PaneInputDelivery::new();
        for id in self.foreign_target_ids(scope) {
            if let Some(pane) = self.panes.get_mut(&id) {
                let pane_result = pane.feed_input(bytes);
                if pane_result.is_queued()
                    && scroll_to_bottom
                    && let Ok(mut term) = pane.term.term.lock()
                {
                    term.scroll_display(kettle_core::Scroll::Bottom);
                }
                delivery.record_for(id, receipt_pane, pane_result);
            }
        }
        delivery
    }

    pub(crate) fn broadcast_encoded<F>(
        &mut self,
        policy: ModifyOtherKeysMode,
        sample_automatic_context: bool,
        scroll_to_bottom: bool,
        receipt_pane: impl Into<PasteReceiptOwners> + Copy,
        encode: F,
    ) -> (PaneInputDelivery, Vec<u64>)
    where
        F: FnMut(u64, kettle_core::TermMode) -> Option<Vec<u8>>,
    {
        let ids = self.broadcast_target_ids();
        self.write_encoded_into(
            ids,
            policy,
            sample_automatic_context,
            scroll_to_bottom,
            receipt_pane,
            encode,
        )
    }

    pub(crate) fn broadcast_encoded_foreign<F>(
        &mut self,
        scope: &BroadcastScope,
        policy: ModifyOtherKeysMode,
        sample_automatic_context: bool,
        scroll_to_bottom: bool,
        receipt_pane: impl Into<PasteReceiptOwners> + Copy,
        encode: F,
    ) -> (PaneInputDelivery, Vec<u64>)
    where
        F: FnMut(u64, kettle_core::TermMode) -> Option<Vec<u8>>,
    {
        let ids = self.foreign_target_ids(scope);
        self.write_encoded_into(
            ids,
            policy,
            sample_automatic_context,
            scroll_to_bottom,
            receipt_pane,
            encode,
        )
    }

    fn write_encoded_into<F>(
        &mut self,
        ids: Vec<u64>,
        policy: ModifyOtherKeysMode,
        sample_automatic_context: bool,
        scroll_to_bottom: bool,
        receipt_pane: impl Into<PasteReceiptOwners> + Copy,
        encode: F,
    ) -> (PaneInputDelivery, Vec<u64>)
    where
        F: FnMut(u64, kettle_core::TermMode) -> Option<Vec<u8>>,
    {
        let target_modes = ids.into_iter().filter_map(|id| {
            let pane = self.panes.get(&id)?;
            let mode = pane.effective_key_mode(policy, sample_automatic_context);
            Some((id, mode))
        });
        let encoded = encode_target_modes(target_modes, encode);
        let mut delivery = PaneInputDelivery::new();
        let mut recipients = Vec::new();
        for (id, bytes) in encoded {
            let Some(pane) = self.panes.get_mut(&id) else {
                continue;
            };
            let pane_result = pane.feed_input(&bytes);
            if pane_result.is_queued() && !bytes.is_empty() {
                recipients.push(id);
            }
            if pane_result.is_queued()
                && scroll_to_bottom
                && let Ok(mut term) = pane.term.term.lock()
            {
                term.scroll_display(kettle_core::Scroll::Bottom);
            }
            delivery.record_for(id, receipt_pane, pane_result);
        }
        (delivery, recipients)
    }

    pub(crate) fn release_key_to(
        &self,
        releases: &[(u64, winit::keyboard::PhysicalKey, Arc<[u8]>)],
    ) -> PaneInputResult {
        let mut result = PaneInputResult::Queued;
        for (id, key, bytes) in releases {
            if let Some(pane) = self.panes.get(id)
                && pane.term.term.lock().ok().is_some_and(|term| {
                    term.mode()
                        .contains(kettle_core::TermMode::REPORT_EVENT_TYPES)
                })
            {
                result = result.merge(pane.feed_key_release(*key, bytes.clone()));
            }
        }
        result
    }

    /// Whether a scope reaches panes outside the window that owns it, so the
    /// caller knows whether to walk the other windows at all.
    pub fn scope_crosses_windows(scope: &BroadcastScope) -> bool {
        matches!(scope, BroadcastScope::Group(_))
    }

    /// Toggle the focused pane's read-only state; returns the new
    /// value (or `false` if there's no focused pane).
    pub fn toggle_focused_read_only(&mut self) -> bool {
        if let Some(p) = self.focused() {
            p.read_only = !p.read_only;
            p.read_only
        } else {
            false
        }
    }

    /// Is broadcast active in any scope (Tab/All/Group)? For callers that
    /// only need a yes/no.
    pub fn is_broadcast_on(&self) -> bool {
        !matches!(self.broadcast, BroadcastScope::Off)
    }

    /// Compute the pane IDs that should receive a
    /// broadcast given the current `self.broadcast` scope. Returns
    /// an empty Vec when scope is Off. Used by every local broadcast write,
    /// key-encode, and paste path.
    pub(crate) fn broadcast_target_ids(&self) -> Vec<u64> {
        if matches!(self.broadcast, BroadcastScope::Off) {
            return Vec::new();
        }
        // No active tab → no anchor pane and nothing to broadcast to. Return
        // rather than invent a focus id, which would become a phantom target.
        let Some(tab) = self.tabs.get(self.active) else {
            return Vec::new();
        };
        let panes_in_focused_tab = tab.root.leaf_ids();
        let all_with_groups: Vec<(u64, Option<&str>)> = self
            .panes
            .iter()
            .map(|(id, p)| (*id, p.group_name.as_deref()))
            .collect();
        let targets = compute_broadcast_targets(
            &self.broadcast,
            tab.focus,
            &panes_in_focused_tab,
            &all_with_groups,
        );
        // Self-heal an emptied named group. If no pane matches the active Group
        // (last member closed or ungrouped, or the focused pane was never in
        // it), an empty target set would BLACK-HOLE every keystroke while the
        // broadcast indicator stays lit. Fall back to the focused pane so input
        // is never silently swallowed. Off/Tab/All can't reach here empty (they
        // always include the focused/tab panes).
        if targets.is_empty() && matches!(self.broadcast, BroadcastScope::Group(_)) {
            return vec![tab.focus];
        }
        targets
    }

    /// Distribute a clipboard paste to every pane in the broadcast set.
    /// Companion to `broadcast_write_delivery`. Paste is user input, so with
    /// broadcast on (group-input mode, Ctrl+Shift+G on Windows) it follows the
    /// same scoping as keystrokes. Each pane gets its own `BRACKETED_PASTE` wrap
    /// decision from the snapshot used for confirmation. Panes can disagree on whether
    /// the running program enabled bracketed paste (e.g. one is in vim and one
    /// is at a shell prompt), and wrapping the wrong way would either inject
    /// literal `\e[200~`/`\e[201~` markers into the shell's command line or
    /// leave bytes vulnerable to the bracketed-paste auto-execute attack inside
    /// vim. `paste_into` retains that per-pane decision through encoding.
    pub(crate) fn broadcast_paste_delivery(
        &mut self,
        text: &str,
        receipt_pane: impl Into<PasteReceiptOwners> + Copy,
        modes: &std::collections::HashMap<u64, bool>,
    ) -> PaneInputDelivery {
        let ids = self.broadcast_target_ids();
        self.paste_into(ids, text, receipt_pane, modes)
    }

    /// Deliver a paste that ANOTHER window is originating, to the panes in this
    /// one that its scope selects. The companion to
    /// `broadcast_write_foreign_delivery`; see it for why only a named group
    /// crosses.
    pub(crate) fn broadcast_paste_foreign_delivery(
        &mut self,
        scope: &BroadcastScope,
        text: &str,
        receipt_pane: impl Into<PasteReceiptOwners> + Copy,
        modes: &std::collections::HashMap<u64, bool>,
    ) -> PaneInputDelivery {
        let ids = self.foreign_target_ids(scope);
        self.paste_into(ids, text, receipt_pane, modes)
    }

    pub(crate) fn broadcast_paste_paths_delivery(
        &mut self,
        paths: &[std::path::PathBuf],
        trailing_space: bool,
        max_text_bytes: usize,
        receipt_pane: impl Into<PasteReceiptOwners> + Copy,
    ) -> PaneInputDelivery {
        let ids = self.broadcast_target_ids();
        self.paste_paths_into(ids, paths, trailing_space, max_text_bytes, receipt_pane)
    }

    pub fn broadcast_paste_paths_within_limit(
        &self,
        paths: &[std::path::PathBuf],
        trailing_space: bool,
        max_text_bytes: usize,
    ) -> Result<bool, PaneInputResult> {
        self.paste_paths_within_limit(
            self.broadcast_target_ids(),
            paths,
            trailing_space,
            max_text_bytes,
        )
    }

    pub(crate) fn broadcast_paste_paths_foreign_delivery(
        &mut self,
        scope: &BroadcastScope,
        paths: &[std::path::PathBuf],
        trailing_space: bool,
        max_text_bytes: usize,
        receipt_pane: impl Into<PasteReceiptOwners> + Copy,
    ) -> PaneInputDelivery {
        let ids = self.foreign_target_ids(scope);
        self.paste_paths_into(ids, paths, trailing_space, max_text_bytes, receipt_pane)
    }

    pub fn broadcast_paste_paths_foreign_within_limit(
        &self,
        scope: &BroadcastScope,
        paths: &[std::path::PathBuf],
        trailing_space: bool,
        max_text_bytes: usize,
    ) -> Result<bool, PaneInputResult> {
        self.paste_paths_within_limit(
            self.foreign_target_ids(scope),
            paths,
            trailing_space,
            max_text_bytes,
        )
    }

    /// Panes in THIS window that a scope owned by another window selects.
    pub(crate) fn foreign_target_ids(&self, scope: &BroadcastScope) -> Vec<u64> {
        let BroadcastScope::Group(name) = scope else {
            return Vec::new();
        };
        self.panes
            .iter()
            .filter(|(_, pane)| pane.group_name.as_deref() == Some(name.as_str()))
            .map(|(id, _)| *id)
            .collect()
    }

    /// The per-pane paste loop, shared by the local and cross-window paths so
    /// the bracketed-paste decision cannot be made one way in one window and
    /// the other way in the next.
    fn paste_into(
        &mut self,
        ids: Vec<u64>,
        text: &str,
        receipt_pane: impl Into<PasteReceiptOwners> + Copy,
        modes: &std::collections::HashMap<u64, bool>,
    ) -> PaneInputDelivery {
        if ids.is_empty() {
            return PaneInputDelivery::new();
        }
        // Build each of the two possible payloads lazily, on the first pane
        // that needs it, and share it across panes. At most two copies exist
        // regardless of pane count, and only one when every target has the same
        // BRACKETED_PASTE state. Without sharing, a 4 MiB paste to 5 panes would
        // cost five copies (20 MiB).
        let mut raw: Option<Arc<[u8]>> = None;
        let mut wrapped: Option<Arc<[u8]>> = None;
        let mut delivery = PaneInputDelivery::new();
        for id in ids {
            if let Some(p) = self.panes.get_mut(&id) {
                if let Some(result) = p.input_refusal() {
                    delivery.record_for(id, receipt_pane, result);
                    continue;
                }
                let Some(&bracketed) = modes.get(&id) else {
                    continue;
                };
                let bytes = if bracketed {
                    wrapped
                        .get_or_insert_with(|| Arc::from(crate::input::paste_payload(text, true)))
                } else {
                    raw.get_or_insert_with(|| Arc::from(crate::input::paste_payload(text, false)))
                };
                let result = p.feed_paste_shared(bytes.clone());
                delivery.record_for(id, receipt_pane, result);
            }
        }
        delivery
    }

    fn paste_paths_into(
        &mut self,
        ids: Vec<u64>,
        paths: &[std::path::PathBuf],
        trailing_space: bool,
        max_text_bytes: usize,
        receipt_pane: impl Into<PasteReceiptOwners> + Copy,
    ) -> PaneInputDelivery {
        let targets = ids.iter().filter_map(|id| {
            self.panes
                .get(id)
                .filter(|pane| pane.input_refusal().is_none())
                .map(|pane| (*id, pane.path_argv()))
        });
        let formatted = match format_paths_for_targets_bounded(
            targets,
            paths,
            trailing_space,
            max_text_bytes,
        ) {
            Ok(formatted) => formatted,
            Err(error) => return PaneInputDelivery::rejected(error),
        };
        let mut delivery = PaneInputDelivery::new();
        for id in ids {
            if let Some(result) = self.panes.get(&id).and_then(Pane::input_refusal) {
                delivery.record_for(id, receipt_pane, result);
            }
        }
        let mut payloads = HashMap::new();
        for (id, text) in formatted {
            let Some(pane) = self.panes.get_mut(&id) else {
                continue;
            };
            if let Some(result) = pane.input_refusal() {
                delivery.record_for(id, receipt_pane, result);
                continue;
            }
            let bracketed = pane
                .term
                .term
                .lock()
                .ok()
                .map(|term| term.mode().contains(kettle_core::TermMode::BRACKETED_PASTE))
                .unwrap_or(false);
            let bytes = payloads
                .entry((text.as_ptr(), bracketed))
                .or_insert_with(|| {
                    Arc::<[u8]>::from(crate::input::paste_payload(&text, bracketed))
                });
            let result = pane.feed_paste_shared(bytes.clone());
            delivery.record_for(id, receipt_pane, result);
        }
        delivery
    }

    fn paste_paths_within_limit(
        &self,
        ids: Vec<u64>,
        paths: &[std::path::PathBuf],
        trailing_space: bool,
        max_text_bytes: usize,
    ) -> Result<bool, PaneInputResult> {
        let mut validated = std::collections::HashSet::new();
        for id in ids {
            let Some(pane) = self
                .panes
                .get(&id)
                .filter(|pane| pane.input_refusal().is_none())
            else {
                continue;
            };
            if !validated.insert(path_format_key(pane.path_argv())) {
                continue;
            }
            let Some(limit) = max_text_bytes.checked_sub(usize::from(trailing_space)) else {
                return Ok(false);
            };
            match format_paths_for_paste_bounded(pane.path_argv(), paths, limit) {
                Ok(_) => {}
                Err(PaneInputResult::Oversize) => return Ok(false),
                Err(error) => return Err(error),
            }
        }
        Ok(true)
    }

    pub fn tab_titles(&self) -> Vec<String> {
        self.tabs
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let pane = self.panes.get(&t.focus);
                let title = pane.map(|p| p.title.as_str()).unwrap_or("");
                // A pane we can't find (shouldn't happen) is treated as a
                // placeholder so the cwd/`tab N` fallback applies, not an empty
                // verbatim title.
                let placeholder = pane.map(|p| p.title_is_placeholder).unwrap_or(true);
                let cwd = pane.and_then(|p| p.term.current_dir_or_native());
                resolve_tab_title(
                    t.title_override.as_deref(),
                    title,
                    placeholder,
                    cwd.as_deref(),
                    i,
                )
            })
            .collect()
    }

    /// Like [`tab_titles`](Self::tab_titles) but also returns, for tabs
    /// whose label comes from the working directory, the home-abbreviated full
    /// path so the renderer can tier the label (full path → leaf dir name →
    /// truncated tail) to the available tab width.
    pub fn tab_labels(&self, tr: &kettle_i18n::Translator) -> Vec<TabLabel> {
        let home = home_dir_string();
        self.tabs
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let pane = self.panes.get(&t.focus);
                let title = pane.map(|p| p.title.as_str()).unwrap_or("");
                // See `tab_titles`: a missing pane defaults to placeholder so the
                // cwd/`tab N` fallback applies rather than an empty verbatim label.
                let placeholder = pane.map(|p| p.title_is_placeholder).unwrap_or(true);
                let cwd = pane.and_then(|p| p.term.current_dir_or_native());
                let mut label = resolve_tab_label(
                    t.title_override.as_deref(),
                    title,
                    placeholder,
                    cwd.as_deref(),
                    home.as_deref(),
                    i,
                );
                if label.numbered {
                    label.text = tr.tab_fallback_label(i as u64 + 1);
                }
                label
            })
            .collect()
    }
}

/// Display title for one tab, in priority order: an explicit `title_override`
/// (Action::EditTabTitle) wins; else the focused pane's title; else — while the
/// title is still the `kettle` placeholder — the cwd basename; else `tab N`.
///
/// Without the override branch, a custom tab title is stored but never shown
/// (the shell's next OSC 2 title replaces it). A pure fn so the precedence is
/// drift-tested without standing up a PTY.
///
/// Most shells set the title quickly via OSC 2 on every prompt; until that
/// first prompt fires, the `kettle` placeholder is all we have, so a fresh tab
/// in `~/Repos/kettle` reads as `kettle` instead of the program name (matching
/// iTerm2 / Ghostty / WezTerm). Once a shell sets a real title, that wins.
fn resolve_tab_title(
    title_override: Option<&str>,
    pane_title: &str,
    placeholder: bool,
    cwd: Option<&str>,
    idx: usize,
) -> String {
    resolve_tab_label(title_override, pane_title, placeholder, cwd, None, idx).text
}

/// A resolved tab label. `text` is the compact display string (used by
/// non-render consumers and as the fallback); `path` carries the home-abbreviated
/// full working-directory path when the label is derived from the cwd, so the
/// renderer can tier it (full path → leaf dir name → truncated tail) to the
/// available tab width. `path` is `None` for explicit/override and shell-set
/// (OSC 2) titles, which are shown verbatim (middle-ellipsized only if they
/// overflow the segment), unless the shell title just renders the cwd (see
/// `cwd_label_for_shell_title`).
pub(crate) struct TabLabel {
    pub(crate) text: String,
    pub(crate) path: Option<String>,
    /// `text` is the numbered `tab N` fallback, which the tab bar shows in
    /// the UI's language; protocol output keeps the English form.
    pub(crate) numbered: bool,
}

/// The pure core of tab-label resolution (precedence: override → real pane title
/// → cwd → `tab N`), additionally surfacing the cwd path for the renderer's
/// width-aware tiering. `home`, when given, collapses a leading `$HOME` to `~` in
/// the surfaced path.
fn resolve_tab_label(
    title_override: Option<&str>,
    pane_title: &str,
    placeholder: bool,
    cwd: Option<&str>,
    home: Option<&str>,
    idx: usize,
) -> TabLabel {
    if let Some(ov) = title_override
        && !ov.is_empty()
    {
        return TabLabel {
            text: ov.to_string(),
            path: None,
            numbered: false,
        };
    }
    // Branch on the authoritative `Pane::title_is_placeholder` flag, NOT a
    // string compare against the "kettle" seed. A real shell title that happens
    // to equal the seed string ("kettle") is a genuine title and must be shown
    // verbatim. The flag is cleared the instant any real OSC 2 title arrives,
    // consistent with app.rs's `p.title_is_placeholder` titlebar branch.
    if placeholder || pane_title.is_empty() {
        if let Some(cwd) = cwd.filter(|c| !c.is_empty()) {
            let full = abbreviate_home(cwd, home);
            // Platform-independent leaf: a cwd's separator style follows the
            // shell, not the build target, so split on BOTH `/` and `\` on every
            // OS. (`std::path::file_name` treats `\` as an ordinary char on Unix,
            // which mis-set the label to the whole `C:\…` string for Windows-style
            // cwds on Linux/macOS.) Matches the renderer's fit_tab_path leaf logic.
            if let Some(name) = cwd.rsplit(['/', '\\']).find(|s| !s.is_empty()) {
                return TabLabel {
                    text: name.to_string(),
                    path: Some(full),
                    numbered: false,
                };
            }
            // Only separators (e.g. "/") — show the (abbreviated) full path.
            return TabLabel {
                text: full.clone(),
                path: Some(full),
                numbered: false,
            };
        }
        return TabLabel {
            text: format!("tab {}", idx + 1),
            path: None,
            numbered: true,
        };
    }
    if let Some(cwd) = cwd.filter(|c| !c.is_empty())
        && let Some(label) = cwd_label_for_shell_title(pane_title, cwd, home)
    {
        return label;
    }
    TabLabel {
        text: pane_title.to_string(),
        path: None,
        numbered: false,
    }
}

/// If a real shell title is just a prompt-rendered cwd (or an ellipsized suffix
/// of it), recover the cwd-derived label so wide tabs/window titles are not
/// stuck with the shell's already-truncated text. Oh My Zsh's term support, for
/// example, emits `%15<..<%~%<<`, yielding titles like `..PI-1/platform` even
/// when Kettle also has the authoritative OSC 7 cwd.
pub(crate) fn cwd_label_for_shell_title(
    title: &str,
    cwd: &str,
    home: Option<&str>,
) -> Option<TabLabel> {
    let leaf = cwd.rsplit(['/', '\\']).find(|s| !s.is_empty())?;
    if !shell_title_matches_cwd(title, cwd, leaf) {
        return None;
    }
    Some(TabLabel {
        text: leaf.to_string(),
        path: Some(abbreviate_home(cwd, home)),
        numbered: false,
    })
}

fn shell_title_matches_cwd(title: &str, cwd: &str, leaf: &str) -> bool {
    let title = title.trim();
    if title == leaf {
        return true;
    }

    let Some(suffix) = title
        .strip_prefix('…')
        .or_else(|| title.strip_prefix("..."))
        .or_else(|| title.strip_prefix(".."))
    else {
        return false;
    };

    if suffix.chars().count() < 8 {
        return false;
    }

    leaf.ends_with(suffix) || cwd.ends_with(suffix) || abbreviate_home(cwd, None).ends_with(suffix)
}

/// Collapse a leading `$HOME` in `path` to `~` (e.g.
/// `C:\Users\me\Repos\kettle` → `~\Repos\kettle`), preserving the original
/// separator style. Best-effort — a path whose prefix doesn't match `home`
/// (different separator convention, MSYS `/c/...` vs `C:\...`, etc.) is returned
/// unchanged. Pure → unit-tested.
pub(crate) fn abbreviate_home(path: &str, home: Option<&str>) -> String {
    if let Some(home) = home.filter(|h| !h.is_empty()) {
        if path == home {
            return "~".to_string();
        }
        for sep in ['/', '\\'] {
            let prefix = format!("{home}{sep}");
            if let Some(rest) = path.strip_prefix(prefix.as_str()) {
                return format!("~{sep}{rest}");
            }
        }
    }
    path.to_string()
}

/// The user's home directory (`USERPROFILE` on Windows, else `HOME`), used to
/// abbreviate cwd-derived tab labels. `None` when unset/empty.
pub(crate) fn home_dir_string() -> Option<String> {
    let key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var(key).ok().filter(|s| !s.is_empty())
}

/// Turn a whole split tree a quarter turn, matching
/// `terminatorlib/paned.py:rotate_recursive`.
///
/// Every split flips axis. Whether its children also swap — and its ratio
/// inverts along with them — follows from where the rectangles land: rotating
/// clockwise sends the left pane of a side-by-side pair to the top (same order,
/// same ratio) and the top pane of a stacked pair to the right (reversed order,
/// mirrored ratio). Counter-clockwise is the mirror of that, which is what makes
/// the two directions exact inverses and four turns the identity. The tests pin
/// both properties.
fn rotate_tree(node: &mut Node, clockwise: bool) {
    if let Node::Split { dir, ratio, a, b } = node {
        rotate_tree(a, clockwise);
        rotate_tree(b, clockwise);
        let reverse = match *dir {
            Dir::Horizontal => !clockwise,
            Dir::Vertical => clockwise,
        };
        *dir = match *dir {
            Dir::Horizontal => Dir::Vertical,
            Dir::Vertical => Dir::Horizontal,
        };
        if reverse {
            *ratio = 1.0 - *ratio;
            std::mem::swap(a, b);
        }
    }
}

/// Apply the *post-spawn* tree mutation for a split: graft the new pane id
/// next to the currently-focused leaf in direction `dir` (first when
/// `new_first`), move focus to the new pane, and **exit zoom** if it was on.
///
/// Staying zoomed on the new pane would hide the half the user just split
/// from (still alive, just hidden by `Mux::layout`'s zoom-collapse). Every
/// modern terminal treats `split` as "show me both" (tmux's `display-panes`
/// UX after `split-window`, WezTerm's `SplitHorizontal/Vertical`). Pure so
/// the contract is unit-testable without a real spawn.
fn insert_split(tab: &mut Tab, new_id: u64, dir: Dir, new_first: bool) -> bool {
    let focus = if tab.root.contains(tab.focus) {
        tab.focus
    } else {
        tab.root.first_leaf()
    };
    if !tab.root.split_leaf_ordered(focus, new_id, dir, new_first) {
        return false;
    }
    tab.focus = new_id;
    tab.zoomed = false;
    true
}

fn shell_argv(cfg: &Config) -> Vec<String> {
    match &cfg.shell {
        Some(s) => vec![s.clone()],
        None => Vec::new(),
    }
}

fn argv0_base_lower(argv: &[String]) -> String {
    let base = argv
        .first()
        .map(|s| s.rsplit(['/', '\\']).next().unwrap_or(s))
        .unwrap_or("");
    let lower = base.to_ascii_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower).to_string()
}

/// Direct agent/editor launches are poor split templates: cloning them can
/// create a second full-screen app or a short-lived helper-backed pane. Split
/// should produce a usable prompt; Duplicate still preserves exact argv cloning.
fn direct_launch_splits_to_shell(argv: &[String]) -> bool {
    matches!(
        argv0_base_lower(argv).as_str(),
        "codex" | "claude" | "nvim" | "vim"
    )
}

/// Keep a candidate cwd only if it still names an existing directory — a
/// pane may have been `cd`'d into a since-removed path, in which case a new
/// tab/split should fall back to the default rather than fail to spawn.
fn usable_cwd(dir: Option<String>) -> Option<String> {
    dir.filter(|d| std::path::Path::new(d).is_dir())
}

/// Is this argv launching WSL (`wsl` / `wsl.exe`, by argv[0]
/// basename)? Used to route the cloned cwd through `wsl --cd` instead of the
/// Windows spawn cwd. Mirrors `kettle_core`'s private `is_wsl_launcher`.
///
/// The native-cwd poll also consults it. wsl.exe is a relay whose own Windows
/// cwd is its launch dir and never tracks the in-distro `cd`, so the native
/// read must be skipped for WSL (OSC 7 from inside the distro is the only
/// correct source there).
pub(crate) fn argv_is_wsl(argv: &[String]) -> bool {
    argv.first()
        .map(|p| {
            let last = p.rsplit(['/', '\\']).next().unwrap_or(p);
            last.eq_ignore_ascii_case("wsl") || last.eq_ignore_ascii_case("wsl.exe")
        })
        .unwrap_or(false)
}

/// Given a cloned `argv` + the focused pane's raw reported cwd,
/// decide the `(argv, spawn-cwd)` to launch with. For a WSL launcher the dir is
/// carried via `wsl --cd <dir>` (which accepts Windows AND Linux paths) and no
/// Windows spawn cwd is set — WSL reports a Linux path a Windows spawn would
/// reject, leaving the new pane in the home dir. Non-WSL panes inherit the
/// usable Windows dir as before. Pure (unit-tested).
fn launch_cwd(mut argv: Vec<String>, raw_cwd: Option<String>) -> (Vec<String>, Option<String>) {
    if argv_is_wsl(&argv) {
        if let Some(d) = raw_cwd.filter(|d| !d.is_empty()) {
            let mut i = 1;
            while i < argv.len() {
                match argv[i].as_str() {
                    "--" | "-e" | "--exec" => break,
                    "--cd" => {
                        let end = (i + 2).min(argv.len());
                        argv.drain(i..end);
                    }
                    "-d" | "--distribution" | "-u" | "--user" | "--shell-type" => {
                        i += 2;
                    }
                    arg if arg.starts_with('-') => i += 1,
                    _ => break,
                }
            }
            // Insert `--cd <dir>` immediately AFTER the launcher (index 1), in
            // WSL's option section. Appended at the end, it would follow any
            // command (`wsl -d Ubuntu -- bash -l --cd <dir>`) and go to `bash`,
            // not WSL, so the working dir would be ignored. WSL parses all
            // options (in any order) before the command, so placing `--cd` first
            // is always valid and never lands past a `--` separator or a
            // positional command token.
            argv.insert(1, d);
            argv.insert(1, "--cd".to_string());
        }
        (argv, None)
    } else {
        let cwd = usable_cwd(raw_cwd);
        (argv, cwd)
    }
}

/// Which family of shell a pane's argv launches, for path quoting. WSL panes
/// run a POSIX shell in-distro; native Windows panes run PowerShell or cmd.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum PaneShellKind {
    /// bash/zsh/fish/… (incl. anything launched through `wsl`).
    Posix,
    /// Windows PowerShell / PowerShell 7 (`pwsh`).
    PowerShell,
    /// Legacy `cmd.exe`.
    Cmd,
}

pub(crate) fn path_argv_with_default<'a>(
    argv: &'a [String],
    default: Option<&'a String>,
) -> &'a [String] {
    if argv.is_empty()
        && let Some(program) = default
    {
        std::slice::from_ref(program)
    } else {
        argv
    }
}

/// Classify a pane's launch argv into a [`PaneShellKind`]. A WSL launcher is
/// POSIX (the in-distro shell); `pwsh`/`powershell` and `cmd` are matched by
/// argv[0] basename. Default-shell panes supply the program selected at spawn.
/// Unknown programs default to POSIX (the portable, most common case). Pure.
pub(crate) fn shell_kind_for_argv(argv: &[String]) -> PaneShellKind {
    if argv_is_wsl(argv) {
        return PaneShellKind::Posix;
    }
    match argv0_base_lower(argv).as_str() {
        "pwsh" | "powershell" => PaneShellKind::PowerShell,
        "cmd" => PaneShellKind::Cmd,
        _ => PaneShellKind::Posix,
    }
}

fn wsl_unc_parts(path: &std::path::Path) -> Option<(String, String)> {
    let text = path.to_string_lossy().replace('\\', "/");
    for prefix in ["//wsl.localhost/", "//wsl$/"] {
        if text
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
        {
            let rest = &text[prefix.len()..];
            let (distro, tail) = rest.split_once('/').unwrap_or((rest, ""));
            return Some((distro.to_owned(), tail.to_owned()));
        }
    }
    None
}

#[cfg(any(windows, test))]
fn pane_launch_argv(
    argv: &[String],
    default_distribution: impl FnOnce() -> Option<String>,
) -> Vec<String> {
    let mut resolved = argv.to_vec();
    if argv_is_wsl(argv)
        && wsl_distribution(argv).is_none()
        && let Some(distro) = default_distribution().filter(|name| valid_wsl_distribution(name))
    {
        // Resolve once and launch that distribution explicitly. Querying the
        // default during paste could name a different distribution by then.
        resolved.splice(1..1, ["--distribution".into(), distro]);
    }
    resolved
}

#[cfg(any(windows, test))]
fn valid_wsl_distribution(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 256
        && !matches!(name, "." | "..")
        && !name.starts_with('-')
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\'))
}

#[cfg(windows)]
fn default_wsl_distribution() -> Option<String> {
    use windows::Win32::System::Registry::{
        HKEY_CURRENT_USER, RRF_NOEXPAND, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY, RegGetValueW,
    };
    use windows::core::PCWSTR;

    fn read_string(key: &str, value: &str) -> Option<String> {
        let key: Vec<u16> = key.encode_utf16().chain(Some(0)).collect();
        let value: Vec<u16> = value.encode_utf16().chain(Some(0)).collect();
        let mut buffer = [0u16; 512];
        let mut bytes = std::mem::size_of_val(&buffer) as u32;
        // SAFETY: both names are NUL terminated and buffer holds `bytes`
        // writable bytes. Oversized or non-string registry values fail closed.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                PCWSTR(key.as_ptr()),
                PCWSTR(value.as_ptr()),
                RRF_RT_REG_SZ | RRF_NOEXPAND | RRF_SUBKEY_WOW6464KEY,
                None,
                Some(buffer.as_mut_ptr().cast()),
                Some(&mut bytes),
            )
        };
        if status.is_err()
            || bytes < 2
            || bytes as usize > std::mem::size_of_val(&buffer)
            || !bytes.is_multiple_of(2)
        {
            return None;
        }
        let units = &buffer[..bytes as usize / 2];
        if units.last() != Some(&0) || units[..units.len() - 1].contains(&0) {
            return None;
        }
        String::from_utf16(&units[..units.len() - 1]).ok()
    }

    const LXSS: &str = r"Software\Microsoft\Windows\CurrentVersion\Lxss";
    let id = read_string(LXSS, "DefaultDistribution")?;
    if id.len() != 38
        || !id.starts_with('{')
        || !id.ends_with('}')
        || !id[1..37]
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || b == b'-')
    {
        return None;
    }
    read_string(&format!(r"{LXSS}\{id}"), "DistributionName")
}

fn wsl_distribution(argv: &[String]) -> Option<&str> {
    let mut args = argv.iter().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--" | "-e" | "--exec" => break,
            "-d" | "--distribution" => {
                return args
                    .next()
                    .map(String::as_str)
                    .filter(|s| !s.is_empty() && !s.starts_with('-'));
            }
            "--cd" | "-u" | "--user" | "--shell-type" => {
                args.next();
            }
            _ if arg.starts_with("--distribution=") => {
                return arg
                    .split_once('=')
                    .map(|(_, distro)| distro)
                    .filter(|s| !s.is_empty());
            }
            _ if !arg.starts_with('-') => break,
            _ => {}
        }
    }
    None
}

fn windows_path_for_wsl(
    path: &std::path::Path,
    target: Option<&str>,
    mounted: impl Fn(&str) -> bool,
) -> Option<String> {
    if let Some((distro, tail)) = wsl_unc_parts(path) {
        if distro.is_empty() || matches!(distro.as_str(), "." | "..") {
            return None;
        }
        if target.is_some_and(|target| target.eq_ignore_ascii_case(&distro)) {
            return Some(format!("/{tail}"));
        }
        let path = format!("/mnt/wsl/{distro}/{tail}");
        return mounted(&path).then_some(path);
    }
    let text = path.to_string_lossy();
    let bytes = text.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        let drive = (bytes[0] as char).to_ascii_lowercase();
        let rest = text[2..].replace('\\', "/");
        return Some(format!(
            "/mnt/{drive}/{}",
            rest.strip_prefix('/').unwrap_or(&rest)
        ));
    }
    None
}

#[cfg(any(windows, test))]
struct WslMountVerification {
    source: std::fs::File,
    mounted: std::path::PathBuf,
}

#[cfg(any(windows, test))]
impl WslMountVerification {
    fn verify(source: &std::path::Path, mounted: &std::path::Path) -> Option<Self> {
        let source = std::fs::File::open(source).ok()?;
        kettle_state::path_matches_file(&source, mounted)
            .ok()?
            .then(|| Self {
                source,
                mounted: mounted.to_owned(),
            })
    }

    fn is_current(&self, source: &std::path::Path) -> bool {
        kettle_state::path_matches_file(&self.source, source).unwrap_or(false)
            && kettle_state::path_matches_file(&self.source, &self.mounted).unwrap_or(false)
    }
}

#[cfg(windows)]
fn wsl_mount_verified(target: Option<&str>, source: &std::path::Path, candidate: &str) -> bool {
    type Key = (String, std::path::PathBuf, String);
    type Cache =
        std::collections::VecDeque<(Key, Option<Arc<WslMountVerification>>, std::time::Instant)>;
    static CACHE: std::sync::OnceLock<Arc<std::sync::Mutex<Cache>>> = std::sync::OnceLock::new();
    static CHECKING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let Some(target) = target else { return false };
    if target.contains(['/', '\\'])
        || matches!(target, "." | "..")
        || target.len() > 256
        || source.as_os_str().len() > 32 * 1024
        || candidate.len() > 32 * 1024
    {
        return false;
    }
    let key = (target.to_owned(), source.to_owned(), candidate.to_owned());
    let cache = CACHE.get_or_init(Default::default);
    let cached = cache.lock().ok().and_then(|cache| {
        cache
            .iter()
            .find(|(saved, _, at)| {
                saved == &key && at.elapsed() < std::time::Duration::from_secs(5)
            })
            .map(|(_, verified, _)| verified.clone())
    });
    if matches!(cached, Some(None)) {
        return false;
    }
    // Even a cached success must recheck both names. Keep UNC lookups on one
    // helper: a stalled share cannot hold the UI or accumulate checking threads.
    if CHECKING.swap(true, Ordering::AcqRel) {
        return false;
    }
    let cache = cache.clone();
    let (ready, answer) = std::sync::mpsc::sync_channel(1);
    if std::thread::Builder::new()
        .name("kettle-wsl-mount".into())
        .spawn(move || {
            let verified = match cached {
                Some(Some(verified)) => verified.is_current(&key.1).then_some(verified),
                _ => {
                    let mounted =
                        format!("\\\\wsl.localhost\\{}{}", key.0, key.2.replace('/', "\\"));
                    WslMountVerification::verify(&key.1, std::path::Path::new(&mounted))
                        .map(Arc::new)
                }
            };
            let current = verified.is_some();
            if let Ok(mut cache) = cache.lock() {
                cache.retain(|(saved, _, _)| saved != &key);
                if cache.len() >= 32 {
                    cache.pop_front();
                }
                cache.push_back((key, verified, std::time::Instant::now()));
            }
            CHECKING.store(false, Ordering::Release);
            let _ = ready.try_send(current);
        })
        .is_err()
    {
        CHECKING.store(false, Ordering::Release);
        return false;
    }
    answer
        .recv_timeout(std::time::Duration::from_millis(5))
        .unwrap_or(false)
}

#[cfg(not(windows))]
fn wsl_mount_verified(_target: Option<&str>, _source: &std::path::Path, _candidate: &str) -> bool {
    false
}

fn path_for_wsl(argv: &[String], path: &std::path::Path) -> Option<String> {
    let target = wsl_distribution(argv);
    windows_path_for_wsl(path, target, |candidate| {
        wsl_mount_verified(target, path, candidate)
    })
}

/// Quote a single path string for one shell family so the user can press Enter
/// without hand-escaping. POSIX/PowerShell wrap in single quotes (POSIX escapes
/// an embedded `'` as `'\''`; PowerShell doubles it to `''`); cmd wraps in
/// double quotes (Windows filenames cannot contain `"`, so this is lossless).
/// Backslashes are quoted outside single quotes so fish preserves them too.
/// Always quotes, even plain paths, for predictable output. Pure.
pub(crate) fn quote_path_for(kind: PaneShellKind, s: &str) -> String {
    match kind {
        PaneShellKind::Posix => {
            let mut out = String::with_capacity(s.len() + 2);
            out.push('\'');
            for ch in s.chars() {
                if ch == '\'' {
                    out.push_str("'\\''");
                } else if ch == '\\' {
                    out.push_str("'\\\\'");
                } else {
                    out.push(ch);
                }
            }
            out.push('\'');
            out
        }
        PaneShellKind::PowerShell => {
            let mut out = String::with_capacity(s.len() + 2);
            out.push('\'');
            for ch in s.chars() {
                if matches!(ch, '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}') {
                    out.push(ch);
                }
                out.push(ch);
            }
            out.push('\'');
            out
        }
        PaneShellKind::Cmd => format!("\"{s}\""),
    }
}

/// Whether `path` can be typed into a pane running `argv` exactly as it is.
/// No quoting protects a control character, which the terminal acts on
/// before the shell sees it: Ctrl+U erases the line, and a newline submits
/// it. A name that is not Unicode would arrive as a different name. And cmd
/// expands `%` and, with delayed expansion, `!` inside double quotes.
pub(crate) fn path_types_exactly(argv: &[String], path: &std::path::Path) -> bool {
    let Some(text) = path.to_str() else {
        return false;
    };
    !text.chars().any(char::is_control)
        && !(argv_is_wsl(argv)
            && wsl_unc_parts(path).is_some()
            && path_for_wsl(argv, path).is_none())
        && !(shell_kind_for_argv(argv) == PaneShellKind::Cmd && text.contains(['%', '!']))
}

#[cfg(test)]
pub(crate) fn format_paths_for_paste(
    argv: &[String],
    paths: &[std::path::PathBuf],
) -> Result<String, PaneInputResult> {
    format_paths_for_paste_bounded(argv, paths, MAX_USER_INPUT_MESSAGE_BYTES)
}

/// Format OS file paths (from a clipboard file-list or a drag-drop) into text
/// to feed the focused pane: translate to the pane's WSL path when it runs
/// WSL, quote each for the pane's shell family, and space-join multiple paths.
/// Pure so the whole rule is unit-tested.
pub(crate) fn format_paths_for_paste_bounded(
    argv: &[String],
    paths: &[std::path::PathBuf],
    max_text_bytes: usize,
) -> Result<String, PaneInputResult> {
    let wsl = argv_is_wsl(argv);
    let kind = shell_kind_for_argv(argv);
    let mut result = String::new();
    for (index, path) in paths.iter().enumerate() {
        if path.as_os_str().len() > max_text_bytes {
            return Err(PaneInputResult::Oversize);
        }
        let text = if wsl {
            match path_for_wsl(argv, path) {
                Some(text) => std::borrow::Cow::Owned(text),
                None if wsl_unc_parts(path).is_some() => return Err(PaneInputResult::PathNotTyped),
                None => path.to_string_lossy(),
            }
        } else {
            path.to_string_lossy()
        };
        let separator = usize::from(index != 0);
        let remaining = max_text_bytes
            .checked_sub(result.len())
            .and_then(|left| left.checked_sub(separator))
            .ok_or(PaneInputResult::Oversize)?;
        // Every quoted byte is counted before the quoted string is allocated.
        let quoted_len = text
            .chars()
            .try_fold(2usize, |len, ch| {
                let extra = match kind {
                    PaneShellKind::Posix if matches!(ch, '\'' | '\\') => 4,
                    PaneShellKind::PowerShell
                        if matches!(
                            ch,
                            '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}'
                        ) =>
                    {
                        2 * ch.len_utf8()
                    }
                    _ => ch.len_utf8(),
                };
                len.checked_add(extra).filter(|len| *len <= remaining)
            })
            .filter(|len| *len <= remaining)
            .ok_or(PaneInputResult::Oversize)?;
        if separator != 0 {
            result.push(' ');
        }
        let quoted = quote_path_for(kind, &text);
        debug_assert_eq!(quoted.len(), quoted_len);
        result.push_str(&quoted);
    }
    Ok(result)
}

fn path_format_key(argv: &[String]) -> (PaneShellKind, bool, Option<String>) {
    (
        shell_kind_for_argv(argv),
        argv_is_wsl(argv),
        wsl_distribution(argv).map(str::to_ascii_lowercase),
    )
}

fn format_paths_for_targets_bounded<'a>(
    targets: impl IntoIterator<Item = (u64, &'a [String])>,
    paths: &[std::path::PathBuf],
    trailing_space: bool,
    max_text_bytes: usize,
) -> Result<Vec<(u64, Arc<str>)>, PaneInputResult> {
    let mut cache = HashMap::new();
    let mut result = Vec::new();
    for (id, argv) in targets {
        let key = path_format_key(argv);
        let text = match cache.entry(key) {
            std::collections::hash_map::Entry::Occupied(entry) => Arc::clone(entry.get()),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let limit = max_text_bytes
                    .checked_sub(usize::from(trailing_space))
                    .ok_or(PaneInputResult::Oversize)?;
                let mut text = format_paths_for_paste_bounded(argv, paths, limit)?;
                if trailing_space {
                    text.push(' ');
                }
                Arc::clone(entry.insert(Arc::<str>::from(text)))
            }
        };
        result.push((id, text));
    }
    Ok(result)
}

pub(crate) fn encode_target_modes(
    targets: impl IntoIterator<Item = (u64, kettle_core::TermMode)>,
    mut encode: impl FnMut(u64, kettle_core::TermMode) -> Option<Vec<u8>>,
) -> Vec<(u64, Vec<u8>)> {
    targets
        .into_iter()
        .filter_map(|(id, mode)| encode(id, mode).map(|bytes| (id, bytes)))
        .collect()
}

fn collect_ids(n: &Node, out: &mut Vec<u64>) {
    match n {
        Node::Leaf(id) => out.push(*id),
        Node::Split { a, b, .. } => {
            collect_ids(a, out);
            collect_ids(b, out);
        }
    }
}

impl Default for Mux {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod node_tests {
    #[cfg(unix)]
    #[test]
    fn kill_children_hangs_up_a_started_child() {
        let cfg = Config {
            shell_integration: false,
            login_shell: false,
            ..Config::default()
        };
        let mut mux = Mux::new();
        let argv = vec!["/bin/sleep".to_owned(), "30".to_owned()];
        if let Err(error) = mux.new_tab_with_geometry(
            &cfg,
            PtyGeometry::from_cell_size(100, 30, 8, 16),
            Arc::new(|| {}),
            &argv,
            None,
        ) {
            eprintln!("skipping: no PTY ({error})");
            return;
        }
        assert!(!mux.panes.values().next().unwrap().term.child_exited());
        mux.kill_children();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !mux.panes.values().all(|p| p.term.child_exited()) {
            assert!(
                std::time::Instant::now() < deadline,
                "the child did not hang up"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    use super::*;
    use crate::pane_partition::DEFAULT_FRACTION;

    #[cfg(unix)]
    #[test]
    fn empty_tab_argv_uses_the_configured_shell() {
        let cfg = Config {
            shell: Some("/bin/cat".into()),
            shell_integration: false,
            login_shell: false,
            ..Config::default()
        };
        let mut mux = Mux::new();
        mux.new_tab_with_geometry(
            &cfg,
            PtyGeometry::from_cell_size(80, 24, 8, 16),
            Arc::new(|| {}),
            &[],
            None,
        )
        .expect("PTY fixture");
        let argv = mux.panes[&mux.active_focus().unwrap()].argv.clone();
        mux.kill_children();
        assert_eq!(
            argv,
            ["/bin/cat"],
            "empty ordinary launch must use cfg.shell"
        );
    }

    #[cfg(unix)]
    #[test]
    fn ordinary_new_tab_routes_raw_wsl_cwd_through_launcher() {
        let root = tempfile::tempdir().unwrap();
        let launcher = root.path().join("wsl.exe");
        let source = root.path().join("wsl-source.sh");
        std::fs::write(&source, "#!/bin/sh\nexit 0\n").unwrap();
        kettle_test_support::copy_executable_fixture(&source, &launcher).unwrap();
        let launcher = launcher.to_string_lossy().into_owned();
        let cfg = Config {
            shell: Some(launcher.clone()),
            shell_integration: false,
            login_shell: false,
            ..Config::default()
        };
        let mut mux = Mux::new();
        let geometry = PtyGeometry::from_cell_size(80, 24, 8, 16);
        mux.new_tab_with_geometry(
            &cfg,
            geometry,
            Arc::new(|| {}),
            std::slice::from_ref(&launcher),
            None,
        )
        .unwrap();
        let pane = &mux.panes[&mux.active_focus().unwrap()];
        *pane.term.cwd.lock().unwrap() = Some("/linux-only/kettle-project".into());
        pane.term.osc_cwd_seen.store(true, Ordering::Release);
        mux.new_tab_geometry(&cfg, geometry, Arc::new(|| {}))
            .unwrap();
        let argv = mux.panes[&mux.active_focus().unwrap()].argv.clone();
        mux.kill_children();
        assert_eq!(
            argv,
            [launcher, "--cd".into(), "/linux-only/kettle-project".into()],
            "ordinary new tabs must preserve a WSL-reported directory"
        );
    }

    #[cfg(unix)]
    #[test]
    fn restore_leaf_routes_wsl_cwd_through_launcher() {
        let root = tempfile::tempdir().expect("temp dir");
        let launcher = root.path().join("wsl.exe");
        let source = root.path().join("wsl-source.sh");
        std::fs::write(&source, b"#!/bin/sh\nexit 0\n").expect("launcher fixture");
        kettle_test_support::copy_executable_fixture(&source, &launcher)
            .expect("executable fixture");
        let launcher = launcher.to_string_lossy().into_owned();
        let cfg = Config {
            shell_integration: false,
            login_shell: false,
            ..Config::default()
        };
        let saved = SNode::Leaf {
            cwd: Some("/home/me/project".into()),
            cmd: vec![launcher.clone(), "-d".into(), "Ubuntu".into()],
            group: None,
            departed_window_group: None,
        };
        let mut mux = Mux::new();
        let mut geometries = std::iter::once(PtyGeometry::from_cell_size(80, 24, 8, 16));
        let mut spawned = Vec::new();
        let mk = || -> Waker { Arc::new(|| {}) };
        let node = mux
            .build_node(&saved, &cfg, &mut geometries, &mk, &mut spawned)
            .expect("restore leaf");
        let argv = mux.panes[&node.first_leaf()].argv.clone();
        mux.kill_children();
        assert_eq!(
            argv,
            vec![
                launcher,
                "--cd".into(),
                "/home/me/project".into(),
                "-d".into(),
                "Ubuntu".into(),
            ]
        );
    }

    /// Focus must follow the tab, not the index.
    #[test]
    fn focus_survives_a_restore_that_dropped_earlier_tabs() {
        // Saved [A,B,C,D] with C active. B could not be rebuilt, so the live
        // vector is [A,C,D] and C sits at 1. Clamping the raw 2 focused D.
        assert_eq!(restored_active_index(2, 1, 3), 1);

        // Nothing dropped: unchanged.
        assert_eq!(restored_active_index(2, 0, 4), 2);

        // Dropped only after the active tab: the index still points at it.
        assert_eq!(restored_active_index(1, 0, 3), 1);

        // The active tab and everything before it went: focus falls to the
        // first survivor rather than underflowing.
        assert_eq!(restored_active_index(3, 3, 1), 0);

        // A restore that rebuilt nothing must not index anything.
        assert_eq!(restored_active_index(5, 0, 0), 0);
    }

    fn production_source() -> String {
        let production = kettle_test_support::production_source(include_str!("mux.rs"));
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

    #[test]
    fn docked_paste_owners_keep_separate_broadcast_results() {
        let owners = PasteReceiptOwners {
            receipt: Some(9),
            pending: Some(7),
        };
        let mut delivery = PaneInputDelivery::new();
        delivery.record_for(9, owners, PaneInputResult::Backpressured);
        delivery.record_for(7, owners, PaneInputResult::Queued);
        assert!(delivery.pending_accepted);
        assert!(!delivery.receipt_accepted);
        assert!(delivery.accepted);
    }

    #[test]
    fn pane_input_outcome_precedence_is_explicit() {
        use PaneInputResult::{Backpressured, Exited, Failed, Oversize, Queued, ReadOnly};

        assert_eq!(Queued.merge(ReadOnly), ReadOnly);
        assert_eq!(ReadOnly.merge(Queued), ReadOnly);
        assert_eq!(ReadOnly.merge(Exited), Exited);
        assert_eq!(Exited.merge(Backpressured), Backpressured);
        assert_eq!(Backpressured.merge(Oversize), Oversize);
        assert_eq!(Oversize.merge(Failed), Failed);
        assert_eq!(Failed.merge(Queued), Failed);

        assert_eq!(pane_input_policy(false, false, false), None);
        assert_eq!(pane_input_policy(false, true, false), Some(ReadOnly));
        assert_eq!(
            pane_input_policy(true, true, false),
            Some(Failed),
            "sticky transport failure must dominate read-only policy"
        );
        assert_eq!(pane_input_policy(true, true, true), Some(Exited));
    }

    #[cfg(unix)]
    #[test]
    fn user_pastes_and_key_batches_advance_input_but_focus_reports_do_not() {
        let cfg = Config {
            shell_integration: false,
            login_shell: false,
            ..Config::default()
        };
        let mut mux = Mux::new();
        let argv = vec!["/bin/cat".to_owned()];
        mux.new_tab_with_geometry(
            &cfg,
            PtyGeometry::from_cell_size(80, 24, 8, 16),
            Arc::new(|| {}),
            &argv,
            None,
        )
        .expect("PTY fixture");
        let pane = mux.panes.values_mut().next().unwrap();
        let initial = pane.input_generation();
        assert_eq!(pane.feed_focus_report(true), PaneInputResult::Queued);
        assert_eq!(pane.input_generation(), initial);
        assert_eq!(pane.feed_input(b"a pasted path "), PaneInputResult::Queued);
        assert_ne!(pane.input_generation(), initial);
        let after_paste = pane.input_generation();
        assert_eq!(
            pane.feed_key_inputs(&[b"a".to_vec(), b"b".to_vec()]),
            PaneInputResult::Queued
        );
        assert_ne!(pane.input_generation(), after_paste);
        let after_keys = pane.input_generation();
        pane.read_only = true;
        assert_eq!(pane.feed_input(b"refused"), PaneInputResult::ReadOnly);
        assert_eq!(pane.input_generation(), after_keys);
        mux.kill_children();
    }

    /// Only typed-text keys teach the typed-echo settle, on every keyboard
    /// path; refused input leaves the last answer alone.
    #[cfg(unix)]
    #[test]
    fn panes_remember_whether_their_last_input_was_typed_text() {
        let cfg = Config {
            shell_integration: false,
            login_shell: false,
            ..Config::default()
        };
        let mut mux = Mux::new();
        let argv = vec!["/bin/cat".to_owned()];
        mux.new_tab_with_geometry(
            &cfg,
            PtyGeometry::from_cell_size(80, 24, 8, 16),
            Arc::new(|| {}),
            &argv,
            None,
        )
        .expect("PTY fixture");
        let pane = mux.panes.values_mut().next().unwrap();
        let (queue, _rx) = input_queue_fixture();
        pane.pty_input = queue;
        assert!(!pane.last_input_was_typed_text());
        assert_eq!(pane.feed_input(b"g"), PaneInputResult::Queued);
        assert!(pane.last_input_was_typed_text());
        assert_eq!(pane.feed_input(b"\r"), PaneInputResult::Queued);
        assert!(!pane.last_input_was_typed_text(), "Enter is not typed text");
        assert_eq!(
            pane.feed_key_inputs(&[b"a".to_vec(), b"\x7f".to_vec()]),
            PaneInputResult::Queued
        );
        assert!(pane.last_input_was_typed_text());
        assert_eq!(
            pane.feed_key_inputs(&[b"a".to_vec(), b"\t".to_vec()]),
            PaneInputResult::Queued
        );
        assert!(!pane.last_input_was_typed_text(), "a batch with Tab is not");
        assert_eq!(pane.feed_input(b"a"), PaneInputResult::Queued);
        assert_eq!(pane.feed_paste(b"ab"), PaneInputResult::Queued);
        assert!(
            !pane.last_input_was_typed_text(),
            "a paste is never typed text, however short"
        );
        for _ in 6..PTY_INPUT_QUEUE_DEPTH {
            assert_eq!(pane.feed_input(b"x"), PaneInputResult::Queued);
        }
        // A full queue refuses Enter inside the admission closure.
        assert_eq!(pane.feed_input(b"\r"), PaneInputResult::Backpressured);
        assert!(
            pane.last_input_was_typed_text(),
            "refused input changes nothing"
        );
        mux.kill_children();
    }

    #[cfg(unix)]
    fn cat_mux(tabs: usize) -> Mux {
        let cfg = Config {
            shell_integration: false,
            login_shell: false,
            ..Config::default()
        };
        let mut mux = Mux::new();
        for _ in 0..tabs {
            mux.new_tab_with_geometry(
                &cfg,
                PtyGeometry::from_cell_size(80, 24, 8, 16),
                Arc::new(|| {}),
                &["/bin/cat".to_owned()],
                None,
            )
            .expect("PTY fixture");
        }
        mux
    }

    /// A bell in the pane the user is looking at marks it until they answer.
    /// Every key, IME commit and paste the pane accepts answers it, Enter and
    /// Escape included. Focus reports (what an OS window focus change sends),
    /// pointer reports and key releases do not, and refused input does not.
    #[cfg(unix)]
    #[test]
    fn a_focused_bell_is_answered_by_every_accepted_key_ime_commit_and_paste() {
        type Write = fn(&Pane) -> PaneInputResult;
        let mut mux = cat_mux(1);
        let id = mux.active_focus().unwrap();
        let (queue, _rx) = input_queue_fixture();
        mux.panes.get_mut(&id).unwrap().pty_input = queue;
        let answers: [(&str, Write); 8] = [
            ("typed key", |pane| pane.feed_input(b"a")),
            ("Enter", |pane| pane.feed_input(b"\r")),
            ("Escape", |pane| pane.feed_input(b"\x1b")),
            ("Ctrl-C", |pane| pane.feed_input(b"\x03")),
            ("key batch", |pane| {
                pane.feed_key_inputs(&[b"\x1b[A".to_vec()])
            }),
            ("IME commit", |pane| {
                pane.feed_input_shared(Arc::from("\u{65e5}\u{672c}".as_bytes()))
            }),
            ("paste", |pane| pane.feed_paste(b"pasted text")),
            ("broadcast paste", |pane| {
                pane.feed_paste_shared(Arc::from(&b"pasted text"[..]))
            }),
        ];
        for (name, write) in answers {
            mux.ring_focused_bell(id);
            assert_eq!(mux.focused_bell_pane(), Some(id), "{name}: rang");
            assert_eq!(write(&mux.panes[&id]), PaneInputResult::Queued, "{name}");
            assert_eq!(mux.focused_bell_pane(), None, "{name} answers the bell");
        }
        let release = winit::keyboard::PhysicalKey::Code(winit::keyboard::KeyCode::KeyA);
        mux.ring_focused_bell(id);
        let pane = &mux.panes[&id];
        for (name, result) in [
            ("focus-out report", pane.feed_focus_report(false)),
            ("focus-in report", pane.feed_focus_report(true)),
            (
                "pointer motion report",
                pane.feed_pointer_input(b"\x1b[<35;1;1M"),
            ),
            ("mouse release", pane.feed_mouse_release(b"\x1b[<0;1;1m")),
            (
                "key release",
                pane.feed_key_release(release, Arc::from(&b"\x1b[97;1:3u"[..])),
            ),
        ] {
            assert_eq!(result, PaneInputResult::Queued, "{name}");
            assert_eq!(mux.focused_bell_pane(), Some(id), "{name} must not answer");
        }
        mux.panes.get_mut(&id).unwrap().read_only = true;
        assert_eq!(
            mux.panes[&id].feed_input(b"refused"),
            PaneInputResult::ReadOnly
        );
        assert_eq!(mux.focused_bell_pane(), Some(id), "refused input");
        mux.answer_bell_by_press(id);
        assert_eq!(mux.focused_bell_pane(), None, "a pointer press answers it");
        mux.kill_children();
    }

    /// Only the pane the user is looking at takes the mark, and focus moving
    /// to another pane or tab answers it; with focus unchanged it stays (the
    /// mux has no OS window focus to lose). The active tab classifies as
    /// `Bell` while the mark is up.
    #[cfg(unix)]
    #[test]
    fn a_focused_bell_marks_only_the_focused_pane_until_mux_focus_leaves_it() {
        let cfg = Config {
            shell_integration: false,
            login_shell: false,
            ..Config::default()
        };
        let mut mux = cat_mux(2);
        mux.focus_pane(*mux.tabs[0].root.leaf_ids().first().unwrap());
        mux.split_geometry(
            Dir::Horizontal,
            false,
            &cfg,
            PtyGeometry::from_cell_size(80, 24, 8, 16),
            Arc::new(|| {}),
        )
        .expect("split fixture");
        let [left, right] = mux.tabs[0].root.leaf_ids()[..] else {
            panic!("two panes in the first tab")
        };
        let other_tab = mux.tabs[1].root.leaf_ids()[0];
        mux.focus_pane(left);
        // A bell anywhere but the focused pane takes no focused mark.
        for elsewhere in [right, other_tab] {
            mux.ring_focused_bell(elsewhere);
            assert!(!mux.panes[&elsewhere].focused_bell());
        }
        mux.ring_focused_bell(left);
        mux.settle_focused_bells();
        assert_eq!(mux.focused_bell_pane(), Some(left), "focus unchanged");
        assert!(mux.tab_focused_bell(0) && !mux.tab_focused_bell(1));
        let classify = |mux: &Mux, idx: usize| {
            let now = std::time::Instant::now();
            classify_tab_activity(
                idx == mux.active,
                mux.tabs[idx].bell,
                mux.tab_focused_bell(idx),
                None,
                None,
                now,
                std::time::Duration::from_secs(10),
            )
        };
        assert_eq!(classify(&mux, 0), TabActivity::Bell);
        // Focus moving to the sibling pane answers it.
        mux.focus_pane(right);
        mux.settle_focused_bells();
        mux.focus_pane(left);
        assert_eq!(
            mux.focused_bell_pane(),
            None,
            "pane focus left and came back"
        );
        assert_eq!(classify(&mux, 0), TabActivity::Normal);
        // So does switching tabs, and the tab left behind shows nothing.
        mux.ring_focused_bell(left);
        mux.next_tab();
        assert_eq!(classify(&mux, 0), TabActivity::Normal);
        mux.settle_focused_bells();
        mux.prev_tab();
        assert_eq!(
            mux.focused_bell_pane(),
            None,
            "tab focus left and came back"
        );
        mux.kill_children();
    }

    #[test]
    fn broadcast_success_elsewhere_does_not_accept_for_the_receipt_pane() {
        let mut delivery = PaneInputDelivery::new();
        delivery.record_for(2, Some(1), PaneInputResult::Queued);
        delivery.record_for(1, Some(1), PaneInputResult::ReadOnly);

        assert!(delivery.accepted, "another broadcast target accepted input");
        assert_eq!(delivery.result, PaneInputResult::ReadOnly);
        assert!(
            !delivery.receipt_accepted,
            "success in another pane must not dismiss or create receipt chrome"
        );
    }

    #[test]
    fn broadcast_key_encoding_runs_for_each_target_mode() {
        let kitty = kettle_core::TermMode::REPORT_ALL_KEYS_AS_ESC
            | kettle_core::TermMode::REPORT_EVENT_TYPES;
        let targets = [(10, kettle_core::TermMode::empty()), (20, kitty)];
        let press = encode_target_modes(targets, |_, mode| {
            Some(
                if mode.contains(kettle_core::TermMode::REPORT_ALL_KEYS_AS_ESC) {
                    b"\x1b[97;1u".to_vec()
                } else {
                    b"a".to_vec()
                },
            )
        });
        assert_eq!(press, [(10, b"a".to_vec()), (20, b"\x1b[97;1u".to_vec())]);

        let release = encode_target_modes(targets, |_, mode| {
            mode.contains(kettle_core::TermMode::REPORT_EVENT_TYPES)
                .then(|| b"\x1b[97;1:3u".to_vec())
        });
        assert_eq!(release, [(20, b"\x1b[97;1:3u".to_vec())]);
    }

    #[cfg(unix)]
    #[test]
    fn key_releases_follow_press_recipients_after_focus_and_scope_changes() {
        let cfg = Config {
            shell_integration: false,
            login_shell: false,
            ..Config::default()
        };
        let mut mux = Mux::new();
        let argv = vec!["/bin/cat".to_owned()];
        let mut ids = Vec::new();
        for _ in 0..3 {
            mux.new_tab_with_geometry(
                &cfg,
                PtyGeometry::from_cell_size(80, 24, 8, 16),
                Arc::new(|| {}),
                &argv,
                None,
            )
            .expect("PTY fixture");
            ids.push(mux.active_focus().unwrap());
        }
        let (a, b, c) = (ids[0], ids[1], ids[2]);
        for id in [a, b] {
            use alacritty_terminal::vte::ansi::{Handler, KeyboardModes};
            mux.panes[&id]
                .term
                .term
                .lock()
                .unwrap()
                .push_keyboard_mode(KeyboardModes::REPORT_EVENT_TYPES);
        }
        assert!(mux.focus_pane(a));
        mux.broadcast = BroadcastScope::Tab;
        let (_, pressed) =
            mux.broadcast_encoded(cfg.modify_other_keys, false, false, None, |_, _| {
                Some(b"\x1b[97;1u".to_vec())
            });
        let mut recipients: std::collections::HashSet<_> = pressed.into_iter().collect();
        assert_eq!(recipients, std::collections::HashSet::from([a]));

        assert!(mux.focus_pane(b));
        mux.broadcast = BroadcastScope::All;
        mux.panes.get_mut(&c).unwrap().read_only = true;
        let (_, repeated) =
            mux.broadcast_encoded(cfg.modify_other_keys, false, false, None, |_, _| {
                Some(b"\x1b[97;1:2u".to_vec())
            });
        recipients.extend(repeated);
        assert_eq!(recipients, std::collections::HashSet::from([a, b]));

        mux.panes.get_mut(&c).unwrap().read_only = false;
        assert!(mux.focus_pane(c));
        mux.broadcast = BroadcastScope::Off;
        let before: Vec<_> = ids
            .iter()
            .map(|id| mux.panes[id].input_generation())
            .collect();
        assert_eq!(
            mux.release_key_to(
                &recipients
                    .iter()
                    .map(|id| (
                        *id,
                        winit::keyboard::PhysicalKey::Code(winit::keyboard::KeyCode::KeyA),
                        Arc::from(&b"\x1b[97;1:3u"[..])
                    ))
                    .collect::<Vec<_>>()
            ),
            PaneInputResult::Queued
        );
        assert_eq!(mux.panes[&a].input_generation(), before[0] + 1);
        assert_eq!(mux.panes[&b].input_generation(), before[1] + 1);
        assert_eq!(mux.panes[&c].input_generation(), before[2]);
        mux.kill_children();
    }

    fn input_queue_fixture() -> (PtyInputQueue, Receiver<QueuedPtyInput>) {
        let (user_tx, user_rx) = crossbeam_channel::bounded(PTY_INPUT_QUEUE_DEPTH);
        let (reply_tx, _) = crossbeam_channel::bounded(PTY_INPUT_QUEUE_DEPTH);
        (
            PtyInputQueue {
                pending_focus: Mutex::default(),
                pending_key_releases: Mutex::default(),
                user_backpressured: Arc::default(),
                user_tx,
                reply_tx,
                queued_user_bytes: Arc::new(AtomicUsize::new(0)),
                queued_paste_excess: Arc::new(AtomicUsize::new(0)),
                queued_reply_bytes: Arc::new(AtomicUsize::new(0)),
                dropped_replies: AtomicUsize::new(0),
                failed: Arc::new(AtomicBool::new(false)),
                stop: Arc::new(AtomicBool::new(false)),
                waker: Arc::new(|| {}),
            },
            user_rx,
        )
    }

    #[cfg(unix)]
    #[test]
    fn keyboard_lock_blocks_text_and_batches_but_preserves_pointer_and_focus_reports() {
        use alacritty_terminal::vte::ansi::{
            Handler, Mode, NamedMode, NamedPrivateMode, PrivateMode,
        };
        let cfg = Config {
            shell_integration: false,
            login_shell: false,
            ..Config::default()
        };
        let mut mux = Mux::new();
        mux.new_tab_with_geometry(
            &cfg,
            PtyGeometry::from_cell_size(80, 24, 8, 16),
            Arc::new(|| {}),
            &["/bin/cat".into()],
            None,
        )
        .expect("PTY fixture");
        let pane = mux.panes.values_mut().next().unwrap();
        let (queue, rx) = input_queue_fixture();
        pane.pty_input = queue;
        pane.term
            .term
            .lock()
            .unwrap()
            .set_mode(Mode::from(NamedMode::KeyboardAction));
        let generation = pane.user_input_generation.load(Ordering::Relaxed);
        assert_eq!(pane.feed_input(b"text"), PaneInputResult::KeyboardLocked);
        assert_eq!(
            pane.feed_input_shared(Arc::from(&b"shared"[..])),
            PaneInputResult::KeyboardLocked
        );
        assert_eq!(
            pane.feed_key_inputs(&[b"key".to_vec()]),
            PaneInputResult::KeyboardLocked
        );
        assert!(rx.is_empty());
        assert_eq!(
            pane.user_input_generation.load(Ordering::Relaxed),
            generation
        );
        assert_eq!(pane.feed_pointer_input(b"mouse"), PaneInputResult::Queued);
        assert_eq!(rx.recv().unwrap().bytes.as_ref(), b"mouse");
        pane.term
            .term
            .lock()
            .unwrap()
            .set_private_mode(PrivateMode::Named(NamedPrivateMode::ReportFocusInOut));
        assert_eq!(pane.feed_focus_report(true), PaneInputResult::Queued);
        assert_eq!(rx.recv().unwrap().bytes.as_ref(), b"\x1b[I");
        pane.term.term.lock().unwrap().soft_reset_state();
        assert_eq!(pane.feed_input(b"unlocked"), PaneInputResult::Queued);
        assert_eq!(rx.recv().unwrap().bytes.as_ref(), b"unlocked");
        pane.read_only = true;
        assert_eq!(pane.feed_pointer_input(b"mouse"), PaneInputResult::ReadOnly);
    }

    #[cfg(unix)]
    #[test]
    fn local_echo_begins_only_for_an_accepted_message_and_precedes_its_first_write() {
        use alacritty_terminal::vte::ansi::{Handler, Mode, NamedMode};
        let cfg = Config {
            shell_integration: false,
            login_shell: false,
            ..Config::default()
        };
        let mut mux = Mux::new();
        mux.new_tab_with_geometry(
            &cfg,
            PtyGeometry::from_cell_size(80, 24, 8, 16),
            Arc::new(|| {}),
            &["/bin/sleep".into(), "10".into()],
            None,
        )
        .expect("PTY fixture");
        let pane = mux.panes.values_mut().next().unwrap();
        let (queue, rx) = input_queue_fixture();
        pane.pty_input = queue;
        pane.term
            .term
            .lock()
            .unwrap()
            .unset_mode(Mode::from(NamedMode::SendReceive));
        assert_eq!(pane.feed_input(b"echo"), PaneInputResult::Queued);
        assert!(!pane.term.screen_text(0).unwrap().text.contains("echo"));
        for _ in 1..PTY_INPUT_QUEUE_DEPTH {
            assert_eq!(pane.feed_input(b"discard"), PaneInputResult::Queued);
        }
        assert_eq!(pane.feed_input(b"refused"), PaneInputResult::Backpressured);
        let first = rx.recv().unwrap();
        assert!(first.echo.is_some());
        while rx.try_recv().is_ok() {}
        let (tx, worker_rx) = crossbeam_channel::bounded(1);
        tx.send(first).unwrap_or_else(|_| panic!("worker fixture"));
        let (_reply_tx, reply_rx) = crossbeam_channel::bounded(1);
        let failed = AtomicBool::new(false);
        let stop = AtomicBool::new(false);
        let mut written = Vec::new();
        let waker: Waker = Arc::new(|| {});
        run_pty_input_worker(
            reply_rx,
            worker_rx,
            &failed,
            &stop,
            &waker,
            &AtomicBool::new(false),
            |bytes| {
                let text = pane.term.screen_text(0).unwrap().text;
                assert!(text.contains("echo"));
                assert!(!text.contains("discard") && !text.contains("refused"));
                written.extend_from_slice(bytes);
                stop.store(true, Ordering::Release);
                Ok(bytes.len())
            },
        );
        assert_eq!(written, b"echo");
        assert!(!failed.load(Ordering::Acquire));
        assert!(!pane.term.screen_text(0).unwrap().text.contains("discard"));
    }

    #[cfg(unix)]
    #[test]
    fn locked_pointer_input_preserves_pending_focus_order_without_local_echo() {
        use alacritty_terminal::vte::ansi::{
            Handler, Mode, NamedMode, NamedPrivateMode, PrivateMode,
        };
        let cfg = Config {
            shell_integration: false,
            login_shell: false,
            ..Config::default()
        };
        let mut mux = Mux::new();
        mux.new_tab_with_geometry(
            &cfg,
            PtyGeometry::from_cell_size(80, 24, 8, 16),
            Arc::new(|| {}),
            &["/bin/cat".into()],
            None,
        )
        .expect("PTY fixture");
        let pane = mux.panes.values_mut().next().unwrap();
        let (queue, rx) = input_queue_fixture();
        pane.pty_input = queue;
        {
            let mut term = pane.term.term.lock().unwrap();
            term.set_mode(Mode::from(NamedMode::KeyboardAction));
            term.unset_mode(Mode::from(NamedMode::SendReceive));
            term.set_private_mode(PrivateMode::Named(NamedPrivateMode::ReportFocusInOut));
        }
        for _ in 0..PTY_INPUT_QUEUE_DEPTH {
            assert_eq!(
                pane.pty_input.enqueue_user_raw(Arc::from(&b"old"[..])),
                PaneInputResult::Queued
            );
        }
        assert_eq!(pane.feed_focus_report(true), PaneInputResult::Backpressured);
        while rx.try_recv().is_ok() {}
        assert_eq!(pane.feed_pointer_input(b"mouse"), PaneInputResult::Queued);
        let focus = rx.recv().unwrap();
        let pointer = rx.recv().unwrap();
        assert_eq!(focus.bytes.as_ref(), b"\x1b[I");
        assert_eq!(pointer.bytes.as_ref(), b"mouse");
        assert!(focus.echo.is_none() && pointer.echo.is_none());
        assert!(rx.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn saved_key_release_is_dropped_after_keyboard_reporting_resets() {
        use alacritty_terminal::vte::ansi::{Handler, KeyboardModes};

        let cfg = Config {
            shell_integration: false,
            login_shell: false,
            ..Config::default()
        };
        let mut mux = Mux::new();
        mux.new_tab_with_geometry(
            &cfg,
            PtyGeometry::from_cell_size(80, 24, 8, 16),
            Arc::new(|| {}),
            &["/bin/cat".into()],
            None,
        )
        .expect("PTY fixture");
        let id = mux.active_focus().unwrap();
        let (queue, rx) = input_queue_fixture();
        let pane = mux.panes.get_mut(&id).unwrap();
        pane.pty_input = queue;
        {
            let mut term = pane.term.term.lock().unwrap();
            term.push_keyboard_mode(KeyboardModes::REPORT_EVENT_TYPES);
            term.pop_keyboard_modes(1);
        }
        let releases = [(
            id,
            winit::keyboard::PhysicalKey::Code(winit::keyboard::KeyCode::KeyA),
            Arc::from(&b"\x1b[97;1:3u"[..]),
        )];
        assert_eq!(mux.release_key_to(&releases), PaneInputResult::Queued);
        let after_reset: Vec<_> = rx.try_iter().map(|item| item.bytes.to_vec()).collect();
        mux.panes[&id]
            .term
            .term
            .lock()
            .unwrap()
            .push_keyboard_mode(KeyboardModes::REPORT_EVENT_TYPES);
        assert_eq!(mux.release_key_to(&releases), PaneInputResult::Queued);
        let while_reporting: Vec<_> = rx.try_iter().map(|item| item.bytes.to_vec()).collect();
        mux.kill_children();
        assert!(
            after_reset.is_empty(),
            "a saved release must not reach the shell"
        );
        assert_eq!(while_reporting, [b"\x1b[97;1:3u".to_vec()]);
    }

    #[test]
    fn focus_in_after_unreported_focus_out_is_delivered() {
        let (queue, rx) = input_queue_fixture();
        assert_eq!(queue.enqueue_focus_report(true), PaneInputResult::Queued);
        assert_eq!(rx.try_recv().unwrap().bytes.as_ref(), b"\x1b[I");
        // Focus-out occurred with reporting disabled, so the caller sent nothing.
        assert_eq!(queue.enqueue_focus_report(true), PaneInputResult::Queued);
        assert_eq!(
            queue.retry_pending_reports(TermMode::FOCUS_IN_OUT | TermMode::REPORT_EVENT_TYPES),
            PaneInputResult::Queued
        );
        assert_eq!(
            queue.retry_pending_reports(TermMode::FOCUS_IN_OUT | TermMode::REPORT_EVENT_TYPES),
            PaneInputResult::Queued
        );
        let delivered: Vec<_> = rx.try_iter().map(|item| item.bytes.to_vec()).collect();
        assert_eq!(delivered, [b"\x1b[I".to_vec()]);
    }

    #[test]
    fn disabled_focus_retry_discards_report_while_input_is_still_full() {
        for focused in [false, true] {
            let (queue, rx) = input_queue_fixture();
            for _ in 0..PTY_INPUT_QUEUE_DEPTH {
                assert_eq!(
                    queue.enqueue_user(
                        TermMode::FOCUS_IN_OUT | TermMode::REPORT_EVENT_TYPES,
                        Arc::from(&b"old"[..])
                    ),
                    PaneInputResult::Queued
                );
            }
            assert_eq!(
                queue.enqueue_focus_report(focused),
                PaneInputResult::Backpressured
            );
            assert_eq!(
                queue.retry_pending_reports(TermMode::empty()),
                PaneInputResult::Queued
            );
            assert_eq!(
                queue.retry_pending_reports(TermMode::empty()),
                PaneInputResult::Queued
            );
            let old: Vec<_> = rx.try_iter().map(|item| item.bytes.to_vec()).collect();
            assert_eq!(old, vec![b"old".to_vec(); PTY_INPUT_QUEUE_DEPTH]);
            assert_eq!(
                queue.retry_pending_reports(TermMode::FOCUS_IN_OUT | TermMode::REPORT_EVENT_TYPES),
                PaneInputResult::Queued
            );
            assert!(rx.is_empty(), "discarded reports must not return");
            assert_eq!(queue.enqueue_focus_report(focused), PaneInputResult::Queued);
            assert_eq!(
                queue.retry_pending_reports(TermMode::FOCUS_IN_OUT | TermMode::REPORT_EVENT_TYPES),
                PaneInputResult::Queued
            );
            assert_eq!(
                queue.retry_pending_reports(TermMode::FOCUS_IN_OUT | TermMode::REPORT_EVENT_TYPES),
                PaneInputResult::Queued
            );
            assert_eq!(
                rx.try_recv().unwrap().bytes.as_ref(),
                if focused {
                    &b"\x1b[I"[..]
                } else {
                    &b"\x1b[O"[..]
                }
            );
            assert!(rx.is_empty(), "retries must not duplicate a new transition");
        }
    }

    #[cfg(unix)]
    #[test]
    fn disabled_focus_reporting_discards_backpressured_reports_on_every_retry_path() {
        use alacritty_terminal::vte::ansi::{
            Handler, KeyboardModes, NamedPrivateMode, PrivateMode,
        };

        let cfg = Config {
            shell_integration: false,
            login_shell: false,
            ..Config::default()
        };
        let mut mux = Mux::new();
        mux.new_tab_with_geometry(
            &cfg,
            PtyGeometry::from_cell_size(80, 24, 8, 16),
            Arc::new(|| {}),
            &["/bin/cat".into()],
            None,
        )
        .expect("PTY fixture");
        let pane = mux.panes.values_mut().next().unwrap();
        pane.term
            .term
            .lock()
            .unwrap()
            .push_keyboard_mode(KeyboardModes::REPORT_EVENT_TYPES);
        let mode = PrivateMode::Named(NamedPrivateMode::ReportFocusInOut);
        let key = winit::keyboard::PhysicalKey::Code(winit::keyboard::KeyCode::KeyA);
        for focused in [false, true] {
            for path in ["wakeup", "input", "key batch", "key release"] {
                let (queue, rx) = input_queue_fixture();
                pane.pty_input = queue;
                pane.term.term.lock().unwrap().set_private_mode(mode);
                for _ in 0..PTY_INPUT_QUEUE_DEPTH {
                    assert_eq!(pane.feed_input(b"old"), PaneInputResult::Queued);
                }
                assert_eq!(
                    pane.feed_focus_report(focused),
                    PaneInputResult::Backpressured
                );
                pane.term.term.lock().unwrap().unset_private_mode(mode);
                while rx.try_recv().is_ok() {}
                let result = match path {
                    "wakeup" => pane.retry_pending_reports(),
                    "input" => pane.feed_input(b"typed"),
                    "key batch" => pane.feed_key_inputs(&[b"typed".to_vec()]),
                    "key release" => pane.feed_key_release(key, Arc::from(&b"release"[..])),
                    _ => unreachable!(),
                };
                assert_eq!(result, PaneInputResult::Queued);
                let delivered: Vec<_> = rx.try_iter().map(|item| item.bytes.to_vec()).collect();
                let expected = match path {
                    "wakeup" => vec![],
                    "key release" => vec![b"release".to_vec()],
                    _ => vec![b"typed".to_vec()],
                };
                assert_eq!(delivered, expected, "focus={focused}, retry={path}");

                pane.term.term.lock().unwrap().set_private_mode(mode);
                assert_eq!(pane.retry_pending_reports(), PaneInputResult::Queued);
                assert!(rx.is_empty(), "discarded reports must not return");
                assert_eq!(pane.feed_focus_report(focused), PaneInputResult::Queued);
                assert_eq!(pane.retry_pending_reports(), PaneInputResult::Queued);
                assert_eq!(pane.retry_pending_reports(), PaneInputResult::Queued);
                assert_eq!(
                    rx.try_recv().unwrap().bytes.as_ref(),
                    if focused {
                        &b"\x1b[I"[..]
                    } else {
                        &b"\x1b[O"[..]
                    }
                );
                assert!(rx.is_empty(), "retries must not duplicate a new transition");
            }
        }
        mux.kill_children();
    }

    #[test]
    fn backpressured_key_release_is_discarded_after_reporting_reset() {
        for mode in [TermMode::empty(), TermMode::FOCUS_IN_OUT] {
            for authored in [false, true] {
                let (queue, rx) = input_queue_fixture();
                for _ in 0..PTY_INPUT_QUEUE_DEPTH {
                    assert_eq!(
                        queue.enqueue_user(TermMode::REPORT_EVENT_TYPES, Arc::from(&b"old"[..])),
                        PaneInputResult::Queued
                    );
                }
                let key = winit::keyboard::PhysicalKey::Code(winit::keyboard::KeyCode::KeyA);
                assert_eq!(
                    queue.enqueue_key_release(
                        TermMode::REPORT_EVENT_TYPES,
                        key,
                        Arc::from(&b"\x1b[97;1:3u"[..])
                    ),
                    PaneInputResult::Backpressured
                );
                while rx.try_recv().is_ok() {}
                let result = if authored {
                    queue.enqueue_user(mode, Arc::from(&b"typed"[..]))
                } else {
                    queue.retry_pending_reports(mode)
                };
                assert_eq!(result, PaneInputResult::Queued);
                let delivered: Vec<_> = rx.try_iter().map(|item| item.bytes.to_vec()).collect();
                let expected = if authored {
                    vec![b"typed".to_vec()]
                } else {
                    Vec::new()
                };
                assert_eq!(
                    delivered, expected,
                    "a retained release must be discarded after reporting resets"
                );
            }
        }
    }

    #[test]
    fn backpressured_key_release_precedes_later_authored_input() {
        let (queue, rx) = input_queue_fixture();
        for _ in 0..PTY_INPUT_QUEUE_DEPTH {
            assert_eq!(
                queue.enqueue_user(
                    TermMode::FOCUS_IN_OUT | TermMode::REPORT_EVENT_TYPES,
                    Arc::from(&b"old"[..])
                ),
                PaneInputResult::Queued
            );
        }
        let key = winit::keyboard::PhysicalKey::Code(winit::keyboard::KeyCode::ArrowUp);
        for _ in 0..2 {
            assert_eq!(
                queue.enqueue_key_release(
                    TermMode::FOCUS_IN_OUT | TermMode::REPORT_EVENT_TYPES,
                    key,
                    Arc::from(&b"\x1b[1;1:3A"[..])
                ),
                PaneInputResult::Backpressured
            );
        }
        while rx.try_recv().is_ok() {}
        assert_eq!(
            queue.enqueue_user(
                TermMode::FOCUS_IN_OUT | TermMode::REPORT_EVENT_TYPES,
                Arc::from(&b"typed"[..])
            ),
            PaneInputResult::Queued
        );
        let delivered: Vec<_> = rx.try_iter().map(|item| item.bytes.to_vec()).collect();
        assert_eq!(delivered, [b"\x1b[1;1:3A".to_vec(), b"typed".to_vec()]);
    }

    #[test]
    fn backpressured_focus_coalesces_latest_state() {
        let (queue, rx) = input_queue_fixture();
        for _ in 0..PTY_INPUT_QUEUE_DEPTH {
            assert_eq!(
                queue.enqueue_user(
                    TermMode::FOCUS_IN_OUT | TermMode::REPORT_EVENT_TYPES,
                    Arc::from(&b"old"[..])
                ),
                PaneInputResult::Queued
            );
        }
        assert_eq!(
            queue.enqueue_focus_report(false),
            PaneInputResult::Backpressured
        );
        assert_eq!(
            queue.enqueue_focus_report(true),
            PaneInputResult::Backpressured
        );
        while rx.try_recv().is_ok() {}
        assert_eq!(
            queue.retry_pending_reports(TermMode::FOCUS_IN_OUT | TermMode::REPORT_EVENT_TYPES),
            PaneInputResult::Queued
        );
        assert_eq!(
            queue.retry_pending_reports(TermMode::FOCUS_IN_OUT | TermMode::REPORT_EVENT_TYPES),
            PaneInputResult::Queued
        );
        assert_eq!(rx.try_recv().unwrap().bytes.as_ref(), b"\x1b[I");
        assert!(rx.is_empty());
    }

    #[test]
    fn input_worker_wakes_when_user_capacity_returns() {
        let (mut queue, rx) = input_queue_fixture();
        let wakes = Arc::new(AtomicUsize::new(0));
        let count = wakes.clone();
        let waker: Waker = Arc::new(move || {
            count.fetch_add(1, Ordering::AcqRel);
        });
        queue.waker = waker.clone();
        for _ in 0..PTY_INPUT_QUEUE_DEPTH {
            assert_eq!(
                queue.enqueue_user(
                    TermMode::FOCUS_IN_OUT | TermMode::REPORT_EVENT_TYPES,
                    Arc::from(&b"old"[..])
                ),
                PaneInputResult::Queued
            );
        }
        assert_eq!(
            queue.enqueue_focus_report(false),
            PaneInputResult::Backpressured
        );
        assert_eq!(wakes.load(Ordering::Acquire), 0);
        let stop = AtomicBool::new(false);
        let mut written = 0;
        run_pty_input_worker(
            crossbeam_channel::never(),
            rx.clone(),
            &queue.failed,
            &stop,
            &waker,
            &queue.user_backpressured,
            |bytes| {
                written += 1;
                if written == PTY_INPUT_QUEUE_DEPTH {
                    stop.store(true, Ordering::Release);
                }
                Ok(bytes.len())
            },
        );
        assert_eq!(
            wakes.load(Ordering::Acquire),
            1,
            "restored capacity must wake the event loop once"
        );
        assert_eq!(
            queue.retry_pending_reports(TermMode::FOCUS_IN_OUT | TermMode::REPORT_EVENT_TYPES),
            PaneInputResult::Queued
        );
        assert_eq!(rx.try_recv().unwrap().bytes.as_ref(), b"\x1b[O");
    }

    #[cfg(unix)]
    #[test]
    fn pending_focus_follows_a_pane_to_another_window() {
        use alacritty_terminal::vte::ansi::{Handler, NamedPrivateMode, PrivateMode};

        let cfg = Config {
            shell_integration: false,
            login_shell: false,
            ..Config::default()
        };
        let mut source = Mux::new();
        source
            .new_tab_with_geometry(
                &cfg,
                PtyGeometry::from_cell_size(80, 24, 8, 16),
                Arc::new(|| {}),
                &["/bin/cat".into()],
                None,
            )
            .unwrap();
        let id = source.active_focus().unwrap();
        let (queue, rx) = input_queue_fixture();
        for _ in 0..PTY_INPUT_QUEUE_DEPTH {
            assert_eq!(
                queue.enqueue_user(
                    TermMode::FOCUS_IN_OUT | TermMode::REPORT_EVENT_TYPES,
                    Arc::from(&b"old"[..])
                ),
                PaneInputResult::Queued
            );
        }
        source.panes.get_mut(&id).unwrap().pty_input = queue;
        source.panes[&id]
            .term
            .term
            .lock()
            .unwrap()
            .set_private_mode(PrivateMode::Named(NamedPrivateMode::ReportFocusInOut));
        assert_eq!(
            source.panes[&id].feed_focus_report(false),
            PaneInputResult::Backpressured
        );
        let tab = source.detach_tab(0).unwrap();
        let mut target = Mux::new();
        target.attach_tab(tab, None);
        while rx.try_recv().is_ok() {}
        assert_eq!(
            target.panes[&id].retry_pending_reports(),
            PaneInputResult::Queued
        );
        assert_eq!(rx.try_recv().unwrap().bytes.as_ref(), b"\x1b[O");
        assert!(rx.is_empty());
        target.kill_children();
    }

    #[test]
    fn backpressured_focus_precedes_later_authored_input() {
        let (queue, rx) = input_queue_fixture();
        for _ in 0..PTY_INPUT_QUEUE_DEPTH {
            assert_eq!(
                queue.enqueue_user(
                    TermMode::FOCUS_IN_OUT | TermMode::REPORT_EVENT_TYPES,
                    Arc::from(&b"old"[..])
                ),
                PaneInputResult::Queued
            );
        }
        assert_eq!(
            queue.enqueue_focus_report(false),
            PaneInputResult::Backpressured
        );
        while rx.try_recv().is_ok() {}
        assert_eq!(
            queue.enqueue_user(
                TermMode::FOCUS_IN_OUT | TermMode::REPORT_EVENT_TYPES,
                Arc::from(&b"typed"[..])
            ),
            PaneInputResult::Queued
        );
        let delivered: Vec<_> = rx.try_iter().map(|item| item.bytes.to_vec()).collect();
        assert_eq!(
            delivered,
            [b"\x1b[O".to_vec(), b"typed".to_vec()],
            "refused focus must precede later input"
        );
    }

    #[test]
    fn full_user_channel_is_backpressure_and_releases_failed_reservation() {
        let (user_tx, user_rx) = crossbeam_channel::bounded(PTY_INPUT_QUEUE_DEPTH);
        let (reply_tx, _reply_rx) = crossbeam_channel::bounded(PTY_INPUT_QUEUE_DEPTH);
        let queued_user_bytes = Arc::new(AtomicUsize::new(0));
        let queue = PtyInputQueue {
            pending_focus: Mutex::default(),
            pending_key_releases: Mutex::default(),
            user_backpressured: Arc::default(),
            user_tx,
            reply_tx,
            queued_user_bytes: queued_user_bytes.clone(),
            queued_paste_excess: Arc::new(AtomicUsize::new(0)),
            queued_reply_bytes: Arc::new(AtomicUsize::new(0)),
            dropped_replies: AtomicUsize::new(0),
            failed: Arc::new(AtomicBool::new(false)),
            stop: Arc::new(AtomicBool::new(false)),
            waker: Arc::new(|| {}),
        };

        for _ in 0..PTY_INPUT_QUEUE_DEPTH {
            assert_eq!(
                queue.enqueue_user(
                    TermMode::FOCUS_IN_OUT | TermMode::REPORT_EVENT_TYPES,
                    Arc::from(&b"x"[..])
                ),
                PaneInputResult::Queued
            );
        }
        assert_eq!(
            queued_user_bytes.load(Ordering::Acquire),
            PTY_INPUT_QUEUE_DEPTH
        );
        assert_eq!(
            queue.enqueue_user(
                TermMode::FOCUS_IN_OUT | TermMode::REPORT_EVENT_TYPES,
                Arc::from(&b"y"[..])
            ),
            PaneInputResult::Backpressured
        );
        assert_eq!(
            queued_user_bytes.load(Ordering::Acquire),
            PTY_INPUT_QUEUE_DEPTH,
            "the unsent message must release its one-byte reservation"
        );
        assert!(!queue.failed(), "user backpressure must remain retryable");

        // Crossbeam retains buffered values while either side still owns the
        // channel. Tear down both endpoints before asserting that every queued
        // message's Drop released its byte reservation.
        drop(queue);
        drop(user_rx);
        assert_eq!(
            queued_user_bytes.load(Ordering::Acquire),
            0,
            "tearing down the channel must release every queued byte reservation"
        );
    }

    /// A mouse release always queues behind its press: ordinary input stops
    /// at the lane's limits, and releases have bounded room of their own
    /// beyond them, by message count and by bytes.
    #[test]
    fn a_mouse_release_queues_even_when_input_filled_the_lane() {
        let (user_tx, user_rx) =
            crossbeam_channel::bounded(PTY_INPUT_QUEUE_DEPTH + MOUSE_RELEASE_RESERVE_DEPTH);
        let (reply_tx, _reply_rx) = crossbeam_channel::bounded(PTY_INPUT_QUEUE_DEPTH);
        let queued_user_bytes = Arc::new(AtomicUsize::new(0));
        let queue = PtyInputQueue {
            pending_focus: Mutex::default(),
            pending_key_releases: Mutex::default(),
            user_backpressured: Arc::default(),
            user_tx,
            reply_tx,
            queued_user_bytes: queued_user_bytes.clone(),
            queued_paste_excess: Arc::new(AtomicUsize::new(0)),
            queued_reply_bytes: Arc::new(AtomicUsize::new(0)),
            dropped_replies: AtomicUsize::new(0),
            failed: Arc::new(AtomicBool::new(false)),
            stop: Arc::new(AtomicBool::new(false)),
            waker: Arc::new(|| {}),
        };
        let release = || Arc::<[u8]>::from(&b"\x1b[<0;1;1m"[..]);
        for _ in 0..PTY_INPUT_QUEUE_DEPTH {
            assert_eq!(
                queue.enqueue_user(
                    TermMode::FOCUS_IN_OUT | TermMode::REPORT_EVENT_TYPES,
                    Arc::from(&b"a"[..])
                ),
                PaneInputResult::Queued
            );
        }
        assert_eq!(
            queue.enqueue_user(
                TermMode::FOCUS_IN_OUT | TermMode::REPORT_EVENT_TYPES,
                Arc::from(&b"a"[..])
            ),
            PaneInputResult::Backpressured,
            "ordinary input stops at the lane's depth"
        );
        for _ in 0..MOUSE_RELEASE_RESERVE_DEPTH {
            assert_eq!(
                queue.enqueue_mouse_release(release()),
                PaneInputResult::Queued
            );
        }
        assert_eq!(
            queue.enqueue_mouse_release(release()),
            PaneInputResult::Backpressured,
            "the room for releases is bounded"
        );
        assert!(!queue.failed());
        let lane: Vec<usize> = user_rx
            .try_iter()
            .map(|message| message.bytes.len())
            .collect();
        assert_eq!(
            lane.len(),
            PTY_INPUT_QUEUE_DEPTH + MOUSE_RELEASE_RESERVE_DEPTH
        );
        assert!(
            lane[..PTY_INPUT_QUEUE_DEPTH].iter().all(|len| *len == 1)
                && lane[PTY_INPUT_QUEUE_DEPTH..]
                    .iter()
                    .all(|len| *len == release().len()),
            "releases queue in order, behind the input before them"
        );

        // A lane full by bytes still takes a release.
        assert_eq!(
            queue.enqueue_user(
                TermMode::FOCUS_IN_OUT | TermMode::REPORT_EVENT_TYPES,
                Arc::from(vec![b'x'; MAX_USER_INPUT_MESSAGE_BYTES])
            ),
            PaneInputResult::Queued
        );
        let rest = MAX_QUEUED_USER_INPUT_BYTES - queued_user_bytes.load(Ordering::Acquire);
        assert_eq!(
            queue.enqueue_user(
                TermMode::FOCUS_IN_OUT | TermMode::REPORT_EVENT_TYPES,
                Arc::from(vec![b'y'; rest])
            ),
            PaneInputResult::Queued
        );
        assert_eq!(
            queue.enqueue_user(
                TermMode::FOCUS_IN_OUT | TermMode::REPORT_EVENT_TYPES,
                Arc::from(&b"z"[..])
            ),
            PaneInputResult::Backpressured
        );
        assert_eq!(
            queue.enqueue_mouse_release(release()),
            PaneInputResult::Queued
        );
        assert_eq!(
            queue.enqueue_mouse_release(Arc::from(vec![b'x'; MAX_MOUSE_REPORT_BYTES + 1])),
            PaneInputResult::Oversize,
            "only a mouse report fits the room"
        );
        assert!(!queue.failed());
    }

    #[test]
    fn a_large_paste_keeps_the_user_lane_room_and_its_own_budget() {
        let (user_tx, user_rx) = crossbeam_channel::bounded(PTY_INPUT_QUEUE_DEPTH);
        let (reply_tx, _reply_rx) = crossbeam_channel::bounded(PTY_INPUT_QUEUE_DEPTH);
        let queued_user_bytes = Arc::new(AtomicUsize::new(0));
        let queued_paste_excess = Arc::new(AtomicUsize::new(0));
        let queue = PtyInputQueue {
            pending_focus: Mutex::default(),
            pending_key_releases: Mutex::default(),
            user_backpressured: Arc::default(),
            user_tx,
            reply_tx,
            queued_user_bytes: queued_user_bytes.clone(),
            queued_paste_excess: queued_paste_excess.clone(),
            queued_reply_bytes: Arc::new(AtomicUsize::new(0)),
            dropped_replies: AtomicUsize::new(0),
            failed: Arc::new(AtomicBool::new(false)),
            stop: Arc::new(AtomicBool::new(false)),
            waker: Arc::new(|| {}),
        };
        let mode = TermMode::empty();
        let paste = |len: usize| -> Arc<[u8]> { Arc::from(vec![b'p'; len]) };
        // The paste budget holds one paste of the largest size. Past it, a
        // paste waits for the one ahead and gives back what it reserved on
        // the lane. (The budget is filled by hand: no test allocates 256 MiB.)
        queued_paste_excess.store(MAX_QUEUED_PASTE_EXCESS_BYTES, Ordering::Release);
        assert_eq!(
            queue.enqueue_user_with_echo(mode, paste(MAX_USER_INPUT_MESSAGE_BYTES + 1), None, true),
            PaneInputResult::Backpressured
        );
        assert_eq!(queued_user_bytes.load(Ordering::Acquire), 0);
        queued_paste_excess.store(0, Ordering::Release);
        // A 16 MiB paste is one message: the lane is charged one ordinary
        // message, the paste budget the rest.
        let large = 16 * 1024 * 1024 + 12;
        assert_eq!(
            queue.enqueue_user_with_echo(mode, paste(large), None, true),
            PaneInputResult::Queued
        );
        assert_eq!(
            queued_user_bytes.load(Ordering::Acquire),
            MAX_USER_INPUT_MESSAGE_BYTES
        );
        assert_eq!(
            queued_paste_excess.load(Ordering::Acquire),
            large - MAX_USER_INPUT_MESSAGE_BYTES
        );
        // Keys typed behind it still queue, in order.
        assert_eq!(
            queue.enqueue_user(mode, Arc::from(&b"k"[..])),
            PaneInputResult::Queued
        );
        // Other input keeps its own limit.
        assert_eq!(
            queue.enqueue_user(mode, paste(MAX_USER_INPUT_MESSAGE_BYTES + 1)),
            PaneInputResult::Oversize
        );
        let lane: Vec<_> = user_rx.try_iter().collect();
        assert_eq!(
            lane.iter().map(|m| m.bytes.len()).collect::<Vec<_>>(),
            [large, 1]
        );
        drop(lane);
        assert_eq!(queued_user_bytes.load(Ordering::Acquire), 0);
        assert_eq!(queued_paste_excess.load(Ordering::Acquire), 0);
    }

    #[test]
    fn pty_input_queues_preserve_paste_contract_and_drop_unread_replies() {
        let (user_tx, user_rx) = crossbeam_channel::bounded(PTY_INPUT_QUEUE_DEPTH);
        let (reply_tx, reply_rx) = crossbeam_channel::bounded(PTY_INPUT_QUEUE_DEPTH);
        let queued_user_bytes = Arc::new(AtomicUsize::new(0));
        let queued_reply_bytes = Arc::new(AtomicUsize::new(0));
        let failed = Arc::new(AtomicBool::new(false));
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_for_callback = wakes.clone();
        let queue = PtyInputQueue {
            pending_focus: Mutex::default(),
            pending_key_releases: Mutex::default(),
            user_backpressured: Arc::default(),
            user_tx,
            reply_tx,
            queued_user_bytes: queued_user_bytes.clone(),
            queued_paste_excess: Arc::new(AtomicUsize::new(0)),
            queued_reply_bytes: queued_reply_bytes.clone(),
            dropped_replies: AtomicUsize::new(0),
            failed: failed.clone(),
            stop: Arc::new(AtomicBool::new(false)),
            waker: Arc::new(move || {
                wakes_for_callback.fetch_add(1, Ordering::Relaxed);
            }),
        };

        assert_eq!(
            queue.enqueue_user(
                TermMode::FOCUS_IN_OUT | TermMode::REPORT_EVENT_TYPES,
                Arc::from(vec![b'x'; 4 * 1024 * 1024 + 12])
            ),
            PaneInputResult::Queued
        );
        assert_eq!(
            queued_user_bytes.load(Ordering::Acquire),
            4 * 1024 * 1024 + 12
        );
        let aggregate_headroom =
            MAX_QUEUED_USER_INPUT_BYTES - queued_user_bytes.load(Ordering::Acquire);
        assert_eq!(
            queue.enqueue_user(
                TermMode::FOCUS_IN_OUT | TermMode::REPORT_EVENT_TYPES,
                Arc::from(vec![b'b'; aggregate_headroom])
            ),
            PaneInputResult::Queued,
            "the exact aggregate byte budget must remain admissible"
        );
        assert_eq!(
            queued_user_bytes.load(Ordering::Acquire),
            MAX_QUEUED_USER_INPUT_BYTES
        );
        assert_eq!(
            queue.enqueue_user(
                TermMode::FOCUS_IN_OUT | TermMode::REPORT_EVENT_TYPES,
                Arc::from(&b"b"[..])
            ),
            PaneInputResult::Backpressured,
            "one byte over the bounded user-input budget is retryable, not read-only or failed"
        );
        assert!(!failed.load(Ordering::Acquire));
        assert_eq!(
            queue.enqueue_user(
                TermMode::FOCUS_IN_OUT | TermMode::REPORT_EVENT_TYPES,
                Arc::from(vec![b'x'; MAX_USER_INPUT_MESSAGE_BYTES + 1])
            ),
            PaneInputResult::Oversize,
            "oversized user input must be distinct and must not kill the pane"
        );
        assert!(!failed.load(Ordering::Acquire));

        assert_eq!(
            queue.enqueue_reply(Arc::from(vec![b'r'; MAX_PROTOCOL_REPLY_MESSAGE_BYTES])),
            PaneInputResult::Queued
        );
        // A full reply lane means the program stopped reading its input
        // (`cat` of a binary file full of queries): the reply is dropped and
        // the pane stays up, its memory still bounded by the lane.
        assert_eq!(
            queue.enqueue_reply(Arc::from(&b"y"[..])),
            PaneInputResult::Backpressured,
            "a reply past the byte budget is dropped, not fatal"
        );
        assert!(!failed.load(Ordering::Acquire));
        assert_eq!(wakes.load(Ordering::Acquire), 0);
        assert_eq!(queue.dropped_replies.load(Ordering::Acquire), 1);
        drop(reply_rx.try_recv());
        for _ in 0..PTY_INPUT_QUEUE_DEPTH {
            assert_eq!(
                queue.enqueue_reply(Arc::from(&b"\x1b[?6c"[..])),
                PaneInputResult::Queued
            );
        }
        assert_eq!(queue.dropped_replies.load(Ordering::Acquire), 0);
        assert_eq!(
            queue.enqueue_reply(Arc::from(&b"\x1b[?6c"[..])),
            PaneInputResult::Backpressured,
            "a reply past the lane's depth is dropped, not fatal"
        );
        assert!(!failed.load(Ordering::Acquire));
        // One freed slot does not end the run of drops, so the log does not
        // flap while the program keeps ignoring its input.
        drop(reply_rx.try_recv());
        assert_eq!(
            queue.enqueue_reply(Arc::from(&b"\x1b[?6c"[..])),
            PaneInputResult::Queued
        );
        assert_eq!(queue.dropped_replies.load(Ordering::Acquire), 1);
        while reply_rx.try_recv().is_ok() {}
        assert_eq!(
            queue.enqueue_reply(Arc::from(&b"\x1b[?6c"[..])),
            PaneInputResult::Queued
        );
        assert_eq!(queue.dropped_replies.load(Ordering::Acquire), 0);

        drop(user_rx);
        drop(reply_rx);
    }

    #[cfg(unix)]
    #[test]
    fn a_full_pty_waits_for_capacity_before_retrying() {
        use std::time::Instant;

        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("ready");
        let (tx, _rx) = crossbeam_channel::unbounded();
        let term = Terminal::new(
            &[
                "/bin/sh".into(),
                "-c".into(),
                "stty raw -echo && : > \"$1\" && exec sleep 30".into(),
                "sh".into(),
                ready.to_str().unwrap().into(),
            ],
            None,
            0,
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
        .unwrap();
        let mut stdin = term.stdin_handle().unwrap();
        let start = Instant::now();
        while !ready.exists() {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "raw PTY setup timed out"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let bytes = [b'x'; 4096];
        // Fill through Linux's async flip-buffer transfers into the slave line
        // discipline until `write_when_room` itself observes a full stall.
        let (n, elapsed) = loop {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "PTY did not fill"
            );
            let at = Instant::now();
            let n = write_when_room(&mut stdin, &bytes).unwrap();
            let elapsed = at.elapsed();
            if n == 0 {
                break (n, elapsed);
            }
        };
        drop(stdin);
        term.kill().unwrap();
        assert_eq!(n, 0);
        assert!(
            elapsed >= Duration::from_millis(20),
            "stalled write retried after {elapsed:?}"
        );
    }

    #[test]
    fn pty_input_worker_finishes_started_message_before_priority_reply() {
        let (user_tx, user_rx) = crossbeam_channel::bounded(1);
        let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
        let user_bytes: Arc<[u8]> = Arc::from(vec![b'u'; PTY_INPUT_WRITE_CHUNK_BYTES + 37]);
        let reply_bytes: Arc<[u8]> = Arc::from(&b"reply"[..]);
        let queued_user_bytes = Arc::new(AtomicUsize::new(user_bytes.len()));
        let queued_reply_bytes = Arc::new(AtomicUsize::new(0));
        user_tx
            .send(QueuedPtyInput {
                echo: None,
                bytes: user_bytes.clone(),
                queued_bytes: queued_user_bytes.clone(),
                paste_excess: None,
            })
            .unwrap();
        drop(user_tx);

        let failed = AtomicBool::new(false);
        let stop = AtomicBool::new(false);
        let waker: Waker = Arc::new(|| {});
        let mut reply_tx = Some(reply_tx);
        let mut written = Vec::new();
        let mut writes = 0usize;
        run_pty_input_worker(
            reply_rx,
            user_rx,
            &failed,
            &stop,
            &waker,
            &AtomicBool::new(false),
            |bytes| {
                let count = bytes.len().min(97);
                written.extend_from_slice(&bytes[..count]);
                writes += 1;
                if writes == 1 {
                    queued_reply_bytes.store(reply_bytes.len(), Ordering::Release);
                    reply_tx
                        .take()
                        .unwrap()
                        .send(QueuedPtyInput {
                            echo: None,
                            bytes: reply_bytes.clone(),
                            queued_bytes: queued_reply_bytes.clone(),
                            paste_excess: None,
                        })
                        .unwrap();
                }
                Ok(count)
            },
        );

        let mut expected = user_bytes.to_vec();
        expected.extend_from_slice(&reply_bytes);
        assert_eq!(written, expected);
        assert_eq!(queued_user_bytes.load(Ordering::Acquire), 0);
        assert_eq!(queued_reply_bytes.load(Ordering::Acquire), 0);
        assert!(!failed.load(Ordering::Acquire));
    }

    #[test]
    fn pty_input_worker_bounds_reply_priority_between_messages() {
        let (user_tx, user_rx) = crossbeam_channel::bounded(1);
        let (reply_tx, reply_rx) = crossbeam_channel::bounded(2);
        let queued_user_bytes = Arc::new(AtomicUsize::new(1));
        let queued_reply_bytes = Arc::new(AtomicUsize::new(2));
        user_tx
            .send(QueuedPtyInput {
                echo: None,
                bytes: Arc::from(&b"u"[..]),
                queued_bytes: queued_user_bytes.clone(),
                paste_excess: None,
            })
            .unwrap();
        drop(user_tx);
        for byte in *b"12" {
            reply_tx
                .send(QueuedPtyInput {
                    echo: None,
                    bytes: Arc::from(&[byte][..]),
                    queued_bytes: queued_reply_bytes.clone(),
                    paste_excess: None,
                })
                .unwrap();
        }
        drop(reply_tx);

        let failed = AtomicBool::new(false);
        let stop = AtomicBool::new(false);
        let waker: Waker = Arc::new(|| {});
        let mut written = Vec::new();
        run_pty_input_worker(
            reply_rx,
            user_rx,
            &failed,
            &stop,
            &waker,
            &AtomicBool::new(false),
            |bytes| {
                written.extend_from_slice(bytes);
                Ok(bytes.len())
            },
        );

        assert_eq!(written, b"1u2");
        assert_eq!(queued_user_bytes.load(Ordering::Acquire), 0);
        assert_eq!(queued_reply_bytes.load(Ordering::Acquire), 0);
    }

    #[test]
    fn disconnected_pty_input_queue_releases_its_byte_reservation() {
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_for_callback = wakes.clone();
        let queue = PtyInputQueue::disconnected_for_test(Arc::new(move || {
            wakes_for_callback.fetch_add(1, Ordering::Relaxed);
        }));

        assert_eq!(
            queue.enqueue_reply(Arc::from(&b"reply"[..])),
            PaneInputResult::Failed
        );
        assert_eq!(
            queue.enqueue_user(
                TermMode::FOCUS_IN_OUT | TermMode::REPORT_EVENT_TYPES,
                Arc::from(&b"user"[..])
            ),
            PaneInputResult::Failed,
            "a disconnected user-input worker is terminal rather than retryable"
        );
        assert_eq!(queue.queued_reply_bytes.load(Ordering::Acquire), 0);
        assert!(queue.failed());
        assert_eq!(wakes.load(Ordering::Acquire), 1);
    }

    /// Drift guard. Session focus persistence is the core
    /// state machine for relaunch: `snapshot` records the focused pane's
    /// DFS-order *index* via `leaf_index_of` (pane ids are reallocated across
    /// restores, so the id itself isn't portable), and `restore` recreates
    /// focus with `nth_leaf` at that index. The two walk children in the same
    /// `a → b` order and MUST stay exact inverses, or relaunch silently focuses
    /// the wrong pane. An off-by-one here is invisible to a behavioral test
    /// (every shell still spawns) — this pins the invariant directly.
    #[test]
    fn leaf_index_of_and_nth_leaf_are_inverse() {
        // Split( Split(L1,L2), Split(L3,L4) ) — DFS leaf order 1,2,3,4.
        let split = |a, b| Node::Split {
            dir: Dir::Horizontal,
            ratio: 0.5,
            a: Box::new(a),
            b: Box::new(b),
        };
        let tree = split(
            split(Node::Leaf(1), Node::Leaf(2)),
            split(Node::Leaf(3), Node::Leaf(4)),
        );
        assert_eq!(tree.leaf_ids(), vec![1, 2, 3, 4], "DFS leaf order");
        for (idx, id) in [(0usize, 1u64), (1, 2), (2, 3), (3, 4)] {
            assert_eq!(tree.leaf_index_of(id), Some(idx), "index of leaf {id}");
            assert_eq!(tree.nth_leaf(idx), id, "leaf at index {idx}");
            // The exact round trip restore relies on:
            assert_eq!(tree.nth_leaf(tree.leaf_index_of(id).unwrap()), id);
        }
        // A pane id no longer in the tree → None (snapshot then stores 0).
        assert_eq!(tree.leaf_index_of(999), None);
        // An index past a trimmed tree falls back to the first leaf, so a
        // stale session still produces a valid focus instead of panicking.
        assert_eq!(tree.nth_leaf(99), tree.first_leaf());
        assert_eq!(tree.first_leaf(), 1);
        // Single-leaf tab: index 0 ↔ the lone pane.
        let solo = Node::Leaf(7);
        assert_eq!(solo.leaf_index_of(7), Some(0));
        assert_eq!(solo.nth_leaf(0), 7);
    }

    // ---- Directional pane-focus navigation scaffolding ----

    /// A representative wide area (matches the user's HiDPI screenshot ratio).
    const AREA: Rect = (0.0, 0.0, 2560.0, 1440.0);

    /// A pane's lane is carved from its own leaf: the terminal shrinks, the
    /// pane beside it does not move, closing the lane gives back exactly the
    /// partition it had, and a collapsed lane is a strip.
    #[test]
    fn a_lane_carves_its_pane_and_closes_back_exactly() {
        use crate::pane_partition::{LaneShare, LaneSide, LayoutStyle};
        let style = LayoutStyle::new((9.0, 18.0), (4.0, 2.0), Some(24.0), false).unwrap();
        let area = (0.0, 0.0, 1200.0, 800.0);
        let mut m = Mux::new();
        let mut root = Node::Leaf(1);
        root.split_leaf(1, 2, Dir::Horizontal);
        push_tab(&mut m, root, 1);
        let before = m.layout(0, area, style);
        assert!(m.open_lane(1, LaneSide::Bottom, DEFAULT_FRACTION));
        assert!(
            !m.open_lane(1, LaneSide::Bottom, DEFAULT_FRACTION),
            "already open and expanded"
        );
        let open = m.layout(0, area, style);
        let (_, one) = open.iter().find(|(id, _)| *id == 1).unwrap();
        let (_, one_before) = before.iter().find(|(id, _)| *id == 1).unwrap();
        assert_eq!(one.leaf, one_before.leaf);
        assert!(matches!(one.lane, Some(LaneShare::Expanded(_))), "{one:?}");
        assert!(one.terminal.3 < one_before.terminal.3);
        assert_eq!(
            open.iter().find(|(id, _)| *id == 2),
            before.iter().find(|(id, _)| *id == 2),
            "the pane beside it keeps its geometry"
        );
        assert!(m.set_lane_expanded(1, false));
        assert!(!m.set_lane_expanded(1, false));
        let collapsed = m.layout(0, area, style);
        let (_, strip) = collapsed.iter().find(|(id, _)| *id == 1).unwrap();
        assert!(matches!(strip.lane, Some(LaneShare::Strip(_))), "{strip:?}");
        assert!(m.close_lane(1));
        assert!(!m.close_lane(1));
        assert_eq!(m.layout(0, area, style), before);
    }

    /// Dragging a lane's edge gives it the share the pointer leaves, to
    /// within a cell, on either side; held so the terminal keeps its floor
    /// and the lane stays expanded however far the edge goes; a collapsed
    /// lane, or a pane without one, does not move.
    #[test]
    fn dragging_a_lanes_edge_resizes_it_and_never_makes_a_strip() {
        use crate::pane_partition::{FLOOR, LaneShare, LaneSide, LayoutStyle};
        let style = LayoutStyle::new((9.0, 18.0), (4.0, 2.0), Some(24.0), false).unwrap();
        let area = (0.0, 0.0, 1200.0, 800.0);
        let mut m = Mux::new();
        let mut root = Node::Leaf(1);
        root.split_leaf(1, 2, Dir::Horizontal);
        push_tab(&mut m, root, 1);
        assert!(!m.drag_lane_edge(1, area, style, (100.0, 300.0)), "no lane");
        assert!(m.open_lane(1, LaneSide::Bottom, DEFAULT_FRACTION));
        let lane_of = |m: &Mux, pane| {
            let layout = m.layout(0, area, style);
            let (_, partition) = layout.into_iter().find(|(id, _)| *id == pane).unwrap();
            (partition.terminal, partition.lane.unwrap())
        };
        assert!(m.drag_lane_edge(1, area, style, (100.0, 300.0)));
        let (terminal, LaneShare::Expanded(lane)) = lane_of(&m, 1) else {
            panic!("expanded");
        };
        assert!((lane.1 - 300.0).abs() <= 18.0, "{lane:?}");
        assert_eq!(terminal.1 + terminal.3, lane.1);
        assert!(
            !m.drag_lane_edge(1, area, style, (100.0, 300.0)),
            "unchanged"
        );
        // Past the top, the terminal keeps its floor of rows.
        assert!(m.drag_lane_edge(1, area, style, (100.0, -5000.0)));
        let (terminal, share) = lane_of(&m, 1);
        assert!(matches!(share, LaneShare::Expanded(_)), "{share:?}");
        assert!(terminal.3 >= FLOOR.1 * 18.0, "{terminal:?}");
        // Past the bottom, the lane keeps its least.
        assert!(m.drag_lane_edge(1, area, style, (100.0, 5000.0)));
        assert!(matches!(lane_of(&m, 1).1, LaneShare::Expanded(_)));
        // A right lane follows the pointer's x.
        assert!(m.close_lane(1));
        assert!(m.open_lane(1, LaneSide::Right, DEFAULT_FRACTION));
        assert!(m.drag_lane_edge(1, area, style, (400.0, 10.0)));
        let (terminal, LaneShare::Expanded(lane)) = lane_of(&m, 1) else {
            panic!("expanded");
        };
        assert!((lane.0 - 400.0).abs() <= 9.0, "{lane:?}");
        assert_eq!(terminal.0 + terminal.2, lane.0);
        assert!(m.set_lane_expanded(1, false));
        assert!(
            !m.drag_lane_edge(1, area, style, (200.0, 10.0)),
            "collapsed"
        );
    }

    /// Zoom shows the focused pane's lane in the whole area and keeps a
    /// hidden pane's lane for when it shows again; a split leaves each lane
    /// with its own pane and gives the new pane none.
    #[test]
    fn a_lane_survives_zoom_and_stays_with_its_pane_through_a_split() {
        use crate::pane_partition::{LaneShare, LaneSide, LayoutStyle};
        let style = LayoutStyle::new((9.0, 18.0), (4.0, 2.0), None, false).unwrap();
        let area = (0.0, 0.0, 1200.0, 800.0);
        let mut m = Mux::new();
        let mut root = Node::Leaf(1);
        root.split_leaf(1, 2, Dir::Horizontal);
        push_tab(&mut m, root, 1);
        m.open_lane(1, LaneSide::Bottom, DEFAULT_FRACTION);
        m.open_lane(2, LaneSide::Right, DEFAULT_FRACTION);
        m.tabs[0].zoomed = true;
        let zoomed = m.layout(0, area, style);
        assert_eq!(zoomed.len(), 1);
        assert_eq!(zoomed[0].1.leaf, area);
        assert!(matches!(zoomed[0].1.lane, Some(LaneShare::Expanded(_))));
        assert!(m.lane(2).is_some(), "the hidden pane keeps its lane");
        // A hidden pane is measured where it will show once the zoom ends.
        let hidden = m.partition_of(2, area, style).expect("pane 2's partition");
        assert!(
            matches!(hidden.lane, Some(LaneShare::Expanded(_))),
            "{hidden:?}"
        );
        assert_eq!(m.partition_of(1, area, style), Some(zoomed[0].1));
        assert_eq!(m.partition_of(9, area, style), None);
        m.tabs[0].zoomed = false;
        let unzoomed = m.layout(0, area, style);
        assert_eq!(
            unzoomed.iter().find(|(id, _)| *id == 2).map(|(_, p)| *p),
            Some(hidden)
        );
        assert!(super::insert_split(&mut m.tabs[0], 3, Dir::Vertical, false));
        let split = m.layout(0, area, style);
        let lane = |pane| split.iter().find(|(id, _)| *id == pane).unwrap().1.lane;
        assert!(lane(1).is_some() && lane(2).is_some());
        assert_eq!(lane(3), None, "a new pane starts without a lane");
    }

    /// Lanes leave with their panes, with anything their window refuses, and
    /// with a torn-off tab, whose panels stay behind.
    #[test]
    fn lanes_leave_with_their_panes_and_torn_off_tabs() {
        use crate::pane_partition::LaneSide;
        let mut m = Mux::new();
        let mut root = Node::Leaf(1);
        root.split_leaf(1, 2, Dir::Horizontal);
        push_tab(&mut m, root, 1);
        m.open_lane(1, LaneSide::Bottom, DEFAULT_FRACTION);
        m.open_lane(2, LaneSide::Bottom, DEFAULT_FRACTION);
        assert!(!m.retain_lanes(|_| true));
        assert!(m.retain_lanes(|pane| pane == 1));
        assert!(m.lane(1).is_some() && m.lane(2).is_none());
        // A pane gone from its tab takes its lane with it.
        m.tabs[0].root = Node::Leaf(2);
        assert!(m.retain_lanes(|_| true));
        assert!(m.lane(1).is_none());
        assert!(
            !m.open_lane(99, LaneSide::Bottom, DEFAULT_FRACTION),
            "no tab holds pane 99"
        );
        push_tab(&mut m, Node::Leaf(5), 5);
        m.open_lane(5, LaneSide::Bottom, DEFAULT_FRACTION);
        let torn = m.detach_tab(1).unwrap();
        assert!(torn.tab.lanes.is_empty());
    }

    /// A zoomed pane of a split keeps its titlebar, where the badge says the
    /// tab has other panes; a lone pane, zoomed or not, has none. Every path
    /// that measures the pane agrees.
    #[test]
    fn a_zoomed_pane_of_a_split_keeps_its_titlebar() {
        use crate::pane_partition::LayoutStyle;
        let style = LayoutStyle::new((9.0, 18.0), (4.0, 2.0), Some(24.0), false).unwrap();
        let area = (0.0, 0.0, 1200.0, 800.0);
        let mut m = Mux::new();
        let mut root = Node::Leaf(1);
        root.split_leaf(1, 2, Dir::Horizontal);
        assert_eq!(root.leaf_count(), 2);
        push_tab(&mut m, root, 1);
        m.tabs[0].zoomed = true;
        let zoomed = m.layout(0, area, style);
        assert_eq!(zoomed.len(), 1);
        assert_eq!(zoomed[0].1.leaf, area);
        assert!(zoomed[0].1.titlebar.is_some(), "{zoomed:?}");
        assert_eq!(m.partition_of(1, area, style), Some(zoomed[0].1));

        push_tab(&mut m, Node::Leaf(3), 3);
        m.tabs[1].zoomed = true;
        let alone = m.layout(1, area, style);
        assert_eq!(alone.len(), 1);
        assert_eq!(alone[0].1.titlebar, None);
    }

    fn push_tab(m: &mut Mux, root: Node, focus: u64) {
        m.tabs.push(Tab {
            root,
            focus,
            title_override: None,
            zoomed: false,
            last_output_at: None,
            last_seen_at: None,
            bell: false,
            scaled_zoom_owner: false,
            generated_group_name: None,
            lanes: HashMap::new(),
        });
        m.active = m.tabs.len() - 1;
    }

    #[test]
    fn prospective_split_geometry_matches_post_graft_second_child() {
        let mut mux = Mux::new();
        push_tab(&mut mux, Node::Leaf(7), 7);
        assert_eq!(
            mux.prospective_split_rect(Dir::Horizontal, false, (0.0, 0.0, 101.0, 51.0)),
            Some((51.0, 0.0, 50.0, 51.0))
        );
        assert_eq!(
            mux.prospective_split_rect(Dir::Vertical, false, (0.0, 0.0, 101.0, 51.0)),
            Some((0.0, 26.0, 101.0, 25.0))
        );

        mux.tabs[0].zoomed = true;
        assert_eq!(
            mux.prospective_split_rect(Dir::Horizontal, false, (0.0, 0.0, 101.0, 51.0)),
            Some((51.0, 0.0, 50.0, 51.0)),
            "splitting exits zoom, so initial geometry must use the unzoomed tree"
        );
    }

    /// Split Left and Split Up size the new pane from the first child, which
    /// is where the graft puts it.
    #[test]
    fn prospective_split_rect_matches_the_graft_for_every_side() {
        let area = (0.0, 0.0, 101.0, 51.0);
        for dir in [Dir::Horizontal, Dir::Vertical] {
            for new_first in [false, true] {
                let mut mux = Mux::new();
                push_tab(&mut mux, Node::Leaf(7), 7);
                let predicted = mux.prospective_split_rect(dir, new_first, area);
                assert!(super::insert_split(&mut mux.tabs[0], 8, dir, new_first));
                let placed = mux
                    .leaves(0, area)
                    .into_iter()
                    .find(|(id, _)| *id == 8)
                    .map(|(_, rect)| rect);
                assert_eq!(predicted, placed, "{dir:?} new_first={new_first}");
            }
        }
    }
    /// The drop preview and the prospective split rect are the pane an
    /// actual split creates, including odd, fractional and cramped leaves.
    #[test]
    fn split_previews_match_actual_grafts_for_odd_fractional_and_cramped_leaves() {
        for size in [(101.0, 51.0), (100.5, 50.5), (31.0, 17.0), (1.0, 0.5)] {
            for dir in [Dir::Horizontal, Dir::Vertical] {
                for new_first in [false, true] {
                    let area = (-3.5, 7.25, size.0, size.1);
                    let mut mux = Mux::new();
                    push_tab(&mut mux, Node::Leaf(7), 7);
                    mux.tabs[0].zoomed = true;
                    let preview = pane_drop_preview(area, dir, new_first);
                    let predicted = mux.prospective_split_rect(dir, new_first, area);
                    assert!(super::insert_split(&mut mux.tabs[0], 8, dir, new_first));
                    let actual = mux
                        .leaves(0, area)
                        .into_iter()
                        .find(|(id, _)| *id == 8)
                        .map(|(_, rect)| rect)
                        .unwrap();
                    assert_eq!(
                        preview, actual,
                        "size={size:?} {dir:?} new_first={new_first}"
                    );
                    assert_eq!(predicted, Some(actual));
                    assert!(actual.2 > 0.0 && actual.3 > 0.0);
                }
            }
        }
    }

    fn hsplit(ratio: f32, a: Node, b: Node) -> Node {
        Node::Split {
            dir: Dir::Horizontal,
            ratio,
            a: Box::new(a),
            b: Box::new(b),
        }
    }
    fn vsplit(ratio: f32, a: Node, b: Node) -> Node {
        Node::Split {
            dir: Dir::Vertical,
            ratio,
            a: Box::new(a),
            b: Box::new(b),
        }
    }

    /// The screenshot layout. Leaf ids: 1=left (full height), 2=top-wide,
    /// 3=midleft (tall, left of the lower-right region), 4=midL, 5=midR
    /// (the mid row of two), 6=botright (the focused pane).
    fn screenshot_tree() -> Node {
        hsplit(
            0.5,
            Node::Leaf(1),
            vsplit(
                0.33,
                Node::Leaf(2),
                hsplit(
                    0.5,
                    Node::Leaf(3),
                    vsplit(
                        0.5,
                        hsplit(0.5, Node::Leaf(4), Node::Leaf(5)),
                        Node::Leaf(6),
                    ),
                ),
            ),
        )
    }

    /// The OLD Euclidean-center rule, inlined so a future revert to
    /// center-distance fails this test (it documents exactly why it was wrong).
    fn old_focus_dir(rects: &[(u64, Rect)], focus: u64, dx: i32, dy: i32) -> Option<u64> {
        let (_, (fx, fy, fw, fh)) = *rects.iter().find(|(id, _)| *id == focus)?;
        let (fcx, fcy) = (fx + fw / 2.0, fy + fh / 2.0);
        let mut best: Option<(f32, u64)> = None;
        for (id, (x, y, w, h)) in rects {
            if *id == focus {
                continue;
            }
            let (cx, cy) = (x + w / 2.0, y + h / 2.0);
            let ok = (dx > 0 && cx > fcx)
                || (dx < 0 && cx < fcx)
                || (dy > 0 && cy > fcy)
                || (dy < 0 && cy < fcy);
            if !ok {
                continue;
            }
            let d = (cx - fcx).powi(2) + (cy - fcy).powi(2);
            if best.map(|(bd, _)| d < bd).unwrap_or(true) {
                best = Some((d, *id));
            }
        }
        best.map(|(_, id)| id)
    }

    #[test]
    fn focus_dir_screenshot_layout_picks_adjacent_not_diagonal() {
        let mut m = Mux::new();
        push_tab(&mut m, screenshot_tree(), 6);
        let rects = m.leaves(0, AREA);

        // (a) Document the bug: the old center-distance rule jumps Left to the
        // DIAGONAL midL (4) and Right to the up-right midR (5) — there is no real
        // right neighbor of botright at all.
        assert_eq!(
            old_focus_dir(&rects, 6, -1, 0),
            Some(4),
            "old rule jumps Left to the diagonal midL (the reported bug)"
        );
        assert_eq!(
            old_focus_dir(&rects, 6, 1, 0),
            Some(5),
            "old rule jumps Right to the up-right midR (phantom neighbor)"
        );

        // (b) The new edge+overlap rule moves to the true neighbors.
        m.focus_dir(AREA, -1, 0);
        assert_eq!(
            m.tabs[0].focus, 3,
            "Left -> the full-height pane bordering botright's left edge"
        );
        m.tabs[0].focus = 6;
        m.focus_dir(AREA, 0, -1);
        assert_eq!(
            m.tabs[0].focus, 4,
            "Up -> the pane directly above (midL wins the midL/midR tie via DFS order)"
        );
        m.tabs[0].focus = 6;
        m.focus_dir(AREA, 1, 0);
        assert_eq!(
            m.tabs[0].focus, 6,
            "Right -> nothing borders the right edge; no-op"
        );
        m.focus_dir(AREA, 0, 1);
        assert_eq!(m.tabs[0].focus, 6, "Down -> nothing below; no-op");
    }

    #[test]
    fn focus_dir_2x2_grid_moves_to_orthogonal_neighbor() {
        // H{ V{A=1,C=2}, V{B=3,D=4} }: A=TL C=BL B=TR D=BR.
        let tree = hsplit(
            0.5,
            vsplit(0.5, Node::Leaf(1), Node::Leaf(2)),
            vsplit(0.5, Node::Leaf(3), Node::Leaf(4)),
        );
        let area = (0.0, 0.0, 200.0, 100.0);
        let mut m = Mux::new();
        push_tab(&mut m, tree, 4); // start at D (bottom-right)
        m.focus_dir(area, 0, -1);
        assert_eq!(m.tabs[0].focus, 3, "D Up -> B");
        m.tabs[0].focus = 4;
        m.focus_dir(area, -1, 0);
        assert_eq!(m.tabs[0].focus, 2, "D Left -> C");
        m.tabs[0].focus = 1; // A (top-left)
        m.focus_dir(area, 1, 0);
        assert_eq!(m.tabs[0].focus, 3, "A Right -> B");
        m.tabs[0].focus = 1;
        m.focus_dir(area, 0, 1);
        assert_eq!(m.tabs[0].focus, 2, "A Down -> C");
    }

    #[test]
    fn focus_dir_two_pane_split_and_edge_noops() {
        let tree = hsplit(0.5, Node::Leaf(1), Node::Leaf(2)); // A | B
        let area = (0.0, 0.0, 200.0, 100.0);
        let mut m = Mux::new();
        push_tab(&mut m, tree, 1);
        m.focus_dir(area, 1, 0);
        assert_eq!(m.tabs[0].focus, 2, "A Right -> B");
        m.tabs[0].focus = 1;
        for (dx, dy) in [(-1, 0), (0, -1), (0, 1)] {
            m.focus_dir(area, dx, dy);
            assert_eq!(m.tabs[0].focus, 1, "no neighbor that way -> stay on A");
        }
        m.tabs[0].focus = 2;
        m.focus_dir(area, -1, 0);
        assert_eq!(m.tabs[0].focus, 1, "B Left -> A");
        m.tabs[0].focus = 2;
        for (dx, dy) in [(1, 0), (0, -1), (0, 1)] {
            m.focus_dir(area, dx, dy);
            assert_eq!(m.tabs[0].focus, 2, "no neighbor that way -> stay on B");
        }
    }

    #[test]
    fn focus_dir_is_reversible_on_grid() {
        let tree = hsplit(
            0.5,
            vsplit(0.5, Node::Leaf(1), Node::Leaf(2)),
            vsplit(0.5, Node::Leaf(3), Node::Leaf(4)),
        );
        let area = (0.0, 0.0, 200.0, 100.0);
        let mut m = Mux::new();
        push_tab(&mut m, tree, 1); // A
        m.focus_dir(area, 1, 0);
        assert_eq!(m.tabs[0].focus, 3);
        m.focus_dir(area, -1, 0);
        assert_eq!(m.tabs[0].focus, 1, "Right then Left returns to A");
        m.focus_dir(area, 0, 1);
        assert_eq!(m.tabs[0].focus, 2);
        m.focus_dir(area, 0, -1);
        assert_eq!(m.tabs[0].focus, 1, "Down then Up returns to A");
    }

    /// Zoom collapses the layout to the focused pane, so directional focus has
    /// no visible target. Both halves matter to input routing: `focus_dir`
    /// must not jump to a hidden sibling, and `pane_in_direction` must answer
    /// `None` so the adaptive `Alt+Arrow` chord falls through to the program
    /// (Codex word motion) instead of being swallowed as a Kettle no-op.
    #[test]
    fn focus_dir_noop_when_zoomed() {
        let mut m = Mux::new();
        push_tab(&mut m, screenshot_tree(), 6);
        for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
            m.tabs[0].zoomed = false;
            let visible = m.pane_in_direction(AREA, dx, dy);
            m.tabs[0].zoomed = true; // layout returns only the focused pane
            assert_eq!(
                m.pane_in_direction(AREA, dx, dy),
                None,
                "zoomed: no visible neighbour in direction ({dx}, {dy}), \
                 unzoomed answer was {visible:?}"
            );
            m.focus_dir(AREA, dx, dy);
            assert_eq!(m.tabs[0].focus, 6, "zoomed: focus_dir must be a no-op");
        }
        m.tabs[0].zoomed = false;
        assert!(
            [(-1, 0), (1, 0), (0, -1), (0, 1)]
                .into_iter()
                .any(|(dx, dy)| m.pane_in_direction(AREA, dx, dy).is_some()),
            "the fixture must have a neighbour somewhere, or the zoomed \
             assertions above prove nothing"
        );

        let mut single = Mux::new();
        push_tab(&mut single, Node::Leaf(7), 7);
        single.tabs[0].zoomed = true;
        assert!(
            single.is_zoomed(),
            "the persisted zoom bit remains truthful"
        );
        for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
            assert_eq!(
                single.pane_in_direction(AREA, dx, dy),
                None,
                "a one-pane tab has no neighbour with or without the zoom bit"
            );
        }
    }

    /// Drift guard. When a saved split tree rebuilds only partly (the first
    /// child spawns, then a later sibling fails because its cwd is gone or fork
    /// hits a quota), `build_node` returns `Err` and the tree is discarded. The
    /// panes already spawned must not stay in `self.panes`, where each would
    /// leak a PTY and child process, so `build_node` threads a
    /// `spawned: &mut Vec<u64>` accumulator and the restore error path reaps
    /// those ids. A behavioral test would need a real PTY and event-loop
    /// `Waker` (unavailable in unit tests, like every other spawn path here),
    /// so the wiring is pinned at the source level.
    #[test]
    fn build_node_reaps_orphan_panes_on_partial_restore_failure() {
        let src = production_source();
        assert!(
            src.contains("spawned: &mut Vec<u64>"),
            "build_node must thread a spawned-id accumulator so a partial \
             subtree's panes can be reaped on failure"
        );
        assert!(
            src.contains("spawned.push(id);"),
            "each spawned pane id must be recorded in the accumulator"
        );
        assert!(
            src.contains("for id in &tab_pane_ids {") && src.contains("self.panes.remove(id);"),
            "the restore error arm must reap every pane the partial tree \
             spawned, or a failed split leaks PTYs + child processes"
        );
    }

    /// Split divider drag-to-resize geometry. `dividers`
    /// must mirror `layout` exactly, `set_ratio_at` must address the right
    /// split via its path, and the pos→ratio + hit-test helpers must be
    /// correct. These are the pieces a behavioral mouse test can't reach
    /// (no window), so unit-test the math directly.
    #[test]
    fn split_divider_geometry_round_trips() {
        use super::{Dir, Node, ratio_from_pos, seam_at};

        // Horizontal split (side-by-side) at ratio 0.5 over a 200x100 area
        // anchored at (0,0): one vertical divider at x=100, spanning y∈[0,100].
        let split = |dir, ratio, a, b| Node::Split {
            dir,
            ratio,
            a: Box::new(a),
            b: Box::new(b),
        };
        let root = split(Dir::Horizontal, 0.5, Node::Leaf(1), Node::Leaf(2));
        let mut seams = Vec::new();
        root.dividers((0.0, 0.0, 200.0, 100.0), &mut Vec::new(), &mut seams);
        assert_eq!(seams.len(), 1);
        assert_eq!(seams[0].pos, 100.0);
        assert_eq!(seams[0].dir, Dir::Horizontal);
        assert!(seams[0].path.is_empty(), "root split has empty path");

        // Hit-test: a cursor within tol of the vertical seam (x≈100) and inside
        // the vertical span hits; one far away misses.
        assert_eq!(seam_at(&seams, 102.0, 50.0, 4.0), Some(0));
        assert_eq!(seam_at(&seams, 140.0, 50.0, 4.0), None); // too far in x
        assert_eq!(seam_at(&seams, 100.0, 150.0, 4.0), None); // outside y span

        // pos→ratio: dragging the seam to x=150 over the 200-wide split → 0.75.
        let r = ratio_from_pos(seams[0].rect, seams[0].dir, 150.0, 50.0);
        assert!((r - 0.75).abs() < 1e-6, "ratio was {r}");
        // Clamp: dragging past either edge leaves MIN_SPLIT_PX of pane behind,
        // never 0/1 — measured in pixels against this 200-wide split, so the
        // stop is the same physical distance whatever the window size.
        let min_ratio = super::MIN_SPLIT_PX / 200.0;
        assert_eq!(
            ratio_from_pos(seams[0].rect, Dir::Horizontal, -50.0, 0.0),
            min_ratio
        );
        assert_eq!(
            ratio_from_pos(seams[0].rect, Dir::Horizontal, 999.0, 0.0),
            1.0 - min_ratio
        );

        // Nested tree: root Horizontal(0.5){ Leaf1, Vertical(0.5){Leaf2,Leaf3} }.
        // Two seams: the root vertical divider (path []) and the right child's
        // horizontal divider (path [true]).
        let mut nested = split(
            Dir::Horizontal,
            0.5,
            Node::Leaf(1),
            split(Dir::Vertical, 0.5, Node::Leaf(2), Node::Leaf(3)),
        );
        let mut seams = Vec::new();
        nested.dividers((0.0, 0.0, 200.0, 100.0), &mut Vec::new(), &mut seams);
        assert_eq!(seams.len(), 2);
        // Outer first, then inner (so a tie resolves to the outer split).
        assert_eq!(seams[0].path, Vec::<bool>::new());
        assert_eq!(seams[1].path, vec![true]);
        assert_eq!(seams[1].dir, Dir::Vertical);

        // Set the inner (path [true]) split's ratio and confirm only it moved.
        assert!(nested.set_ratio_at(&[true], 0.8));
        let mut seams2 = Vec::new();
        nested.dividers((0.0, 0.0, 200.0, 100.0), &mut Vec::new(), &mut seams2);
        // Inner Vertical split now at 0.8 of its 100-tall right column → y=80.
        let inner = seams2.iter().find(|s| s.path == vec![true]).unwrap();
        assert_eq!(inner.pos, 80.0);
        // A path that doesn't land on a split returns false (stale path).
        assert!(!nested.set_ratio_at(&[false, true], 0.5)); // descends into Leaf1
    }

    /// Build the split tree that repeatedly splitting the newest pane produces:
    /// `Split{ Leaf1, Split{ Leaf2, Split{ ... } } }`, `count` leaves deep.
    fn chain(dir: Dir, count: usize) -> Node {
        assert!(count >= 1, "a chain needs at least one pane");
        let mut node = Node::Leaf(count as u64);
        for id in (1..count).rev() {
            node = Node::Split {
                dir,
                ratio: 0.5,
                a: Box::new(Node::Leaf(id as u64)),
                b: Box::new(node),
            };
        }
        node
    }

    /// A double-click on a divider evens out only the split it addresses and
    /// the splits inside it: the rest of the tab keeps its ratios, and a path
    /// that no longer names a split changes nothing.
    #[test]
    fn equalize_at_evens_out_only_the_addressed_split() {
        let ratio = |node: &Node| match node {
            Node::Split { ratio, .. } => *ratio,
            Node::Leaf(_) => panic!("a split"),
        };
        let inner = Node::Split {
            dir: Dir::Vertical,
            ratio: 0.8,
            a: Box::new(Node::Leaf(2)),
            b: Box::new(Node::Split {
                dir: Dir::Vertical,
                ratio: 0.9,
                a: Box::new(Node::Leaf(3)),
                b: Box::new(Node::Leaf(4)),
            }),
        };
        let mut root = Node::Split {
            dir: Dir::Horizontal,
            ratio: 0.3,
            a: Box::new(Node::Leaf(1)),
            b: Box::new(inner),
        };
        assert!(root.equalize_at(&[true]));
        assert_eq!(ratio(&root), 0.3, "the outer split keeps its ratio");
        let Node::Split { b, .. } = &root else {
            unreachable!()
        };
        assert!(
            (ratio(b) - 1.0 / 3.0).abs() < 1e-6,
            "three panes, a third each"
        );
        let Node::Split { b: deepest, .. } = b.as_ref() else {
            unreachable!()
        };
        assert_eq!(ratio(deepest), 0.5);
        assert!(!root.equalize_at(&[false]), "a leaf is no split");
        assert!(!root.equalize_at(&[true, true, true]), "a stale path");
        assert!(root.equalize_at(&[]));
        assert_eq!(ratio(&root), 0.25, "the root evens out the whole tab");
    }

    /// A fixed `[0.05, 0.95]` ratio band cannot represent a chain that needs
    /// `1/N < 0.05`. With that clamp, 23 panes get widths 7,7,7,6,6,… and at 28
    /// the widest pane is 1.75x the narrowest. `equalize` applies no band. The
    /// only floor is in pixels, and at these sizes it never binds.
    #[test]
    fn equalize_stays_exact_past_the_pane_count_a_ratio_band_could_hold() {
        // Precondition: a chain of 28 wants 1/28 at its outermost split, under
        // the band's 0.05 floor. If that stops being true, the test stops
        // testing.
        let panes = 28;
        assert!(
            1.0 / panes as f32 <= 0.05,
            "fixture no longer exercises the sub-band region"
        );

        for (dir, width, height) in [
            (Dir::Horizontal, 1900.0_f32, 1000.0_f32),
            (Dir::Vertical, 1000.0, 1900.0),
        ] {
            let mut root = chain(dir, panes);
            assert_eq!(root.equalize(), panes);

            let mut out = Vec::new();
            root.layout((0.0, 0.0, width, height), &mut out);
            assert_eq!(out.len(), panes);

            let extent = |r: &Rect| if dir == Dir::Horizontal { r.2 } else { r.3 };
            let sizes: Vec<f32> = out.iter().map(|(_, r)| extent(r)).collect();
            let smallest = sizes.iter().cloned().fold(f32::INFINITY, f32::min);
            let largest = sizes.iter().cloned().fold(0.0_f32, f32::max);
            // Every pane within a pixel of every other: all that separates them
            // is `layout`'s per-split rounding.
            assert!(
                largest - smallest <= 1.0,
                "{dir:?} panes ranged {smallest}..{largest}, sizes {sizes:?}"
            );
            // And they still tile the area exactly, with no seam drift.
            let total: f32 = sizes.iter().sum();
            let axis = if dir == Dir::Horizontal {
                width
            } else {
                height
            };
            assert!(
                (total - axis).abs() < 1e-3,
                "{dir:?} panes summed to {total}, not {axis}"
            );
        }
    }

    /// The pixel floor is what keeps a pane grabbable, so it has to bind when
    /// the space really does run out — and it has to split what is left evenly
    /// rather than handing one side everything.
    #[test]
    fn a_split_too_small_for_the_floor_is_halved_instead_of_collapsed() {
        // Roomy: the ratio is honored outright.
        assert_eq!(split_extent_px(1000.0, 0.25), 250.0);
        // Extreme ratios still leave a grabbable pane on both sides.
        assert_eq!(split_extent_px(1000.0, 0.0), MIN_SPLIT_PX);
        assert_eq!(split_extent_px(1000.0, 1.0), 1000.0 - MIN_SPLIT_PX);
        // Too small to seat two floors: halve rather than collapse.
        let cramped = MIN_SPLIT_PX;
        assert_eq!(split_extent_px(cramped, 0.9), cramped / 2.0);
        // Degenerate input never escapes as a NaN rect.
        assert_eq!(split_extent_px(f32::NAN, 0.5), 0.0);
        assert_eq!(split_extent_px(0.0, 0.5), 0.0);
        assert_eq!(split_extent_px(1000.0, f32::NAN), 500.0);
    }

    /// Keyboard resize must not clamp into a `[0.05, 0.95]` band. On a tab with
    /// many panes, a shrink below 0.05 would clamp back up and make the pane
    /// bigger.
    #[test]
    fn shrinking_a_pane_below_the_old_band_actually_shrinks_it() {
        let mut root = chain(Dir::Horizontal, 28);
        root.equalize();
        let width_of = |root: &Node, id: u64| {
            let mut out = Vec::new();
            root.layout((0.0, 0.0, 1900.0, 1000.0), &mut out);
            out.iter().find(|(i, _)| *i == id).unwrap().1.2
        };
        let before = width_of(&root, 1);
        // Precondition: pane 1's share is under 0.05, so a band clamp could not
        // narrow it at all.
        assert!(
            before / 1900.0 < 0.05,
            "pane 1 held {before}px of 1900 — not below the old band"
        );
        assert!(root.resize(1, Dir::Horizontal, -0.01));
        let after = width_of(&root, 1);
        assert!(
            after < before,
            "shrink moved {before}px to {after}px — the wrong direction"
        );
    }

    /// Terminator's `always_split_with_profile`. Off (the default), splitting
    /// `kettle -e vim` gives you a shell to work in; on, it gives you the same
    /// launch again, which is what a Terminator profile with a custom command
    /// does.
    #[test]
    fn always_split_with_profile_repeats_a_direct_launch_instead_of_dropping_to_a_shell() {
        let argv =
            |parts: &[&str]| -> Vec<String> { parts.iter().map(|s| (*s).to_string()).collect() };
        let editor = argv(&["nvim", "notes.md"]);
        // Precondition: this argv must be one kettle would otherwise refuse to
        // repeat, or the test proves nothing about the flag.
        assert!(
            direct_launch_splits_to_shell(&editor),
            "fixture must be a direct launch for the flag to have anything to do"
        );
        assert!(split_falls_back_to_shell(&editor, false));
        assert!(!split_falls_back_to_shell(&editor, true));

        // A pane with no argv IS the shell, whatever the flag says.
        assert!(split_falls_back_to_shell(&[], false));
        assert!(split_falls_back_to_shell(&[], true));

        // An ordinary shell launch was always cloned; the flag doesn't
        // change that.
        let shell = argv(&["pwsh", "-NoLogo"]);
        assert!(!direct_launch_splits_to_shell(&shell));
        assert!(!split_falls_back_to_shell(&shell, false));
        assert!(!split_falls_back_to_shell(&shell, true));
    }

    /// `split_to_group` has to be applied to the new pane BEFORE the graft,
    /// because grafting moves focus onto it — after that, "the focused pane's
    /// group" is the new pane's own (empty) one and the inheritance silently
    /// does nothing. Both split entry points are checked: a new one that
    /// forgets the call would ship a config key that works on one code path.
    #[test]
    fn both_split_paths_inherit_the_group_before_the_graft_moves_focus() {
        let src = production_source();
        let calls = src
            .matches("self.inherit_split_group(cfg, new_id);")
            .count();
        assert_eq!(
            calls, 2,
            "expected the group inheritance on both split paths \
             (split_geometry / split_with_geometry); found {calls}"
        );
        for (idx, _) in src.match_indices("self.inherit_split_group(cfg, new_id);") {
            let after = &src[idx..];
            let graft = after
                .find("self.graft_split(new_id, dir, new_first)")
                .expect("each inheritance is followed by its graft");
            let next_call = after[1..]
                .find("self.inherit_split_group(cfg, new_id);")
                .map(|i| i + 1)
                .unwrap_or(usize::MAX);
            assert!(
                graft < next_call,
                "the graft belonging to this inheritance must come before the \
                 next split path begins"
            );
        }
    }

    /// A named group is a set the user declared, and `group_all` puts panes in
    /// every window into one, so broadcast to it must reach every window.
    /// Stopping at the focused window would type into half a group while the
    /// other window's panes still wear the group name in their titlebars.
    #[test]
    fn only_a_named_group_reaches_panes_in_another_window() {
        // A window that is not the one being typed in receives under Group,
        // and under nothing else. `Tab` is defined by a focused tab, which
        // exists in exactly one window; `All` is kettle's own window-wide
        // scope; `Off` sends nothing anywhere.
        assert!(Mux::scope_crosses_windows(&BroadcastScope::Group(
            "fleet".into()
        )));
        for local in [
            BroadcastScope::Off,
            BroadcastScope::Tab,
            BroadcastScope::All,
        ] {
            assert!(
                !Mux::scope_crosses_windows(&local),
                "{local:?} is defined by something window-local and must not \
                 reach across"
            );
        }

        // And the selection itself: only panes carrying that exact name.
        // Panes need a live PTY, so drive the same membership question the
        // foreign path asks, over the pane table it would read.
        let members = [
            (1u64, Some("fleet")),
            (2u64, None),
            (3u64, Some("fleet")),
            (4u64, Some("other")),
        ];
        let selected: Vec<u64> = members
            .iter()
            .filter(|(_, g)| *g == Some("fleet"))
            .map(|(id, _)| *id)
            .collect();
        assert_eq!(
            selected,
            vec![1, 3],
            "a foreign window contributes its group members and nobody else"
        );
        assert!(
            members.iter().any(|(_, g)| *g == Some("other")),
            "the fixture must contain a non-member group, or the filter is \
             untested"
        );
    }

    /// Moving a pane is a lift followed by a graft, and the order is what makes
    /// it correct: grafting first would attach the pane to a tree it is still
    /// part of, and it would appear twice. The sibling case is the one that
    /// catches it — there, the lift collapses the very split the target lives
    /// in.
    #[test]
    fn moving_a_pane_lifts_it_before_grafting_it_beside_the_target() {
        let leaves = |m: &Mux| {
            let mut ids = m.tabs[0].root.leaf_ids();
            ids.sort_unstable();
            ids
        };

        // Split{ Split{1,2}, Split{3,4} }: move 1 next to 4. Panes 1 and 2 are
        // siblings, so lifting 1 collapses their split to a bare Leaf(2).
        let build = || Node::Split {
            dir: Dir::Horizontal,
            ratio: 0.5,
            a: Box::new(Node::Split {
                dir: Dir::Vertical,
                ratio: 0.5,
                a: Box::new(Node::Leaf(1)),
                b: Box::new(Node::Leaf(2)),
            }),
            b: Box::new(Node::Split {
                dir: Dir::Vertical,
                ratio: 0.5,
                a: Box::new(Node::Leaf(3)),
                b: Box::new(Node::Leaf(4)),
            }),
        };
        let mut m = Mux::new();
        push_tab(&mut m, build(), 2);
        assert!(m.move_pane_beside(1, 4, Dir::Horizontal, false));
        assert_eq!(
            leaves(&m),
            vec![1, 2, 3, 4],
            "every pane must survive the move exactly once -- a graft before \
             the lift duplicates the moving pane"
        );
        assert_eq!(m.tabs[0].focus, 1, "the moved pane takes focus");

        // Dropping on the near side puts it there, not on the far side of the
        // pane the user aimed at.
        let mut near = Mux::new();
        push_tab(&mut near, build(), 1);
        assert!(near.move_pane_beside(1, 4, Dir::Horizontal, true));
        let order = near.tabs[0].root.leaf_ids();
        let (i1, i4) = (
            order.iter().position(|&x| x == 1).unwrap(),
            order.iter().position(|&x| x == 4).unwrap(),
        );
        assert!(
            i1 < i4,
            "before=true must place the pane ahead of the target"
        );
        let mut far = Mux::new();
        push_tab(&mut far, build(), 1);
        assert!(far.move_pane_beside(1, 4, Dir::Horizontal, false));
        let order = far.tabs[0].root.leaf_ids();
        assert!(
            order.iter().position(|&x| x == 1).unwrap()
                > order.iter().position(|&x| x == 4).unwrap(),
            "before=false must place it after"
        );

        // Refusals, rather than a half-applied move.
        let mut solo = Mux::new();
        push_tab(&mut solo, Node::Leaf(1), 1);
        assert!(
            !solo.move_pane_beside(1, 1, Dir::Horizontal, false),
            "same pane"
        );
        assert!(
            !solo.move_pane_beside(1, 99, Dir::Horizontal, false),
            "unknown target"
        );
        assert!(
            !solo.move_pane_beside(99, 1, Dir::Horizontal, false),
            "unknown mover"
        );
        assert_eq!(
            solo.tabs[0].root.leaf_ids(),
            vec![1],
            "a refused move must leave the tree exactly as it was"
        );
    }

    /// The four triangles must tile the pane: every interior point answers
    /// exactly one edge, and the answer is the edge the point is nearest.
    #[test]
    fn pane_drop_zone_picks_the_nearest_edge() {
        // Deliberately non-square (400x100): a pixel-distance model would call
        // most of this pane's width "top", because every point is within 50px
        // of the top edge while the left edge is 200px away at the centre.
        let rect = (10.0f32, 20.0f32, 400.0f32, 100.0f32);
        for &(px, py, want, what) in &[
            (20.0, 70.0, (Dir::Horizontal, true), "left edge"),
            (400.0, 70.0, (Dir::Horizontal, false), "right edge"),
            (210.0, 25.0, (Dir::Vertical, true), "top edge"),
            (210.0, 115.0, (Dir::Vertical, false), "bottom edge"),
        ] {
            assert_eq!(
                pane_drop_zone(rect, px, py),
                Some(want),
                "({px}, {py}) is over the {what} of a 400x100 pane"
            );
        }
        // The precondition the aspect-independence claim rests on: at the
        // horizontal midpoint the cursor really is nearer the top in PIXELS,
        // so a distance-based model would have answered Vertical here and this
        // case would not distinguish the two models.
        let (x, y, w, h) = rect;
        let (px, py) = (x + w * 0.25, y + h * 0.5);
        assert!(
            (py - y) < (px - x),
            "fixture must place the point nearer the top edge in raw pixels"
        );
        assert_eq!(
            pane_drop_zone(rect, px, py),
            Some((Dir::Horizontal, true)),
            "a quarter of the way in, on the vertical midline, is the LEFT \
             triangle -- the zones are normalised, not pixel-distance"
        );
    }

    #[test]
    fn pane_drop_zone_covers_every_point_exactly_once() {
        let rect = (0.0f32, 0.0f32, 37.0f32, 23.0f32);
        // `Dir` is not `Hash`, and giving it that derive purely for a test
        // would widen the type's contract for no caller. A four-slot tally
        // keyed by the same (dir, before) pair does the counting instead.
        let slot = |(dir, before): (Dir, bool)| match (dir, before) {
            (Dir::Vertical, true) => 0usize,
            (Dir::Vertical, false) => 1,
            (Dir::Horizontal, true) => 2,
            (Dir::Horizontal, false) => 3,
        };
        let mut seen = [0usize; 4];
        for iy in 0..23 {
            for ix in 0..37 {
                let z = pane_drop_zone(rect, ix as f32 + 0.5, iy as f32 + 0.5);
                let z = z.unwrap_or_else(|| panic!("({ix}, {iy}) is inside the pane"));
                seen[slot(z)] += 1;
            }
        }
        assert!(
            seen.iter().all(|&n| n > 0),
            "all four zones must be reachable: {seen:?}"
        );
        assert_eq!(
            seen.iter().sum::<usize>(),
            37 * 23,
            "the zones must tile the pane with no point counted twice"
        );
    }

    #[test]
    fn pane_drop_zone_refuses_points_outside_and_empty_rects() {
        let rect = (10.0f32, 20.0f32, 40.0f32, 30.0f32);
        assert_eq!(pane_drop_zone(rect, 9.0, 30.0), None, "left of the pane");
        assert_eq!(
            pane_drop_zone(rect, 50.0, 30.0),
            None,
            "past the right edge"
        );
        assert_eq!(
            pane_drop_zone(rect, 20.0, 50.0),
            None,
            "past the bottom edge"
        );
        assert_eq!(pane_drop_zone(rect, f32::NAN, 30.0), None, "NaN cursor");
        assert_eq!(
            pane_drop_zone((10.0, 20.0, 0.0, 30.0), 10.0, 30.0),
            None,
            "a zero-width pane has no zones to be over"
        );
    }

    /// The preview must be the half the pane would actually give up, so the
    /// hint cannot promise one geometry and the drop deliver another.
    #[test]
    fn pane_drop_preview_is_the_half_the_split_would_take() {
        let rect = (10.0f32, 20.0f32, 40.0f32, 30.0f32);
        assert_eq!(
            pane_drop_preview(rect, Dir::Horizontal, true),
            (10.0, 20.0, 20.0, 30.0)
        );
        assert_eq!(
            pane_drop_preview(rect, Dir::Horizontal, false),
            (30.0, 20.0, 20.0, 30.0)
        );
        assert_eq!(
            pane_drop_preview(rect, Dir::Vertical, true),
            (10.0, 20.0, 40.0, 15.0)
        );
        assert_eq!(
            pane_drop_preview(rect, Dir::Vertical, false),
            (10.0, 35.0, 40.0, 15.0)
        );
        // Each preview must sit inside the pane and take exactly half its area.
        for (dir, before) in [
            (Dir::Horizontal, true),
            (Dir::Horizontal, false),
            (Dir::Vertical, true),
            (Dir::Vertical, false),
        ] {
            let (px, py, pw, ph) = pane_drop_preview(rect, dir, before);
            let (x, y, w, h) = rect;
            assert!(
                px >= x && py >= y && px + pw <= x + w && py + ph <= y + h,
                "{dir:?}/{before} preview escapes the pane"
            );
            assert!(
                (pw * ph - w * h / 2.0).abs() < 0.01,
                "{dir:?}/{before} preview is not half the pane"
            );
        }
    }

    /// A drop hint must name the pane the cursor is genuinely over. `focus_at`
    /// deliberately snaps to the nearest pane instead, which is right for a
    /// click and wrong here.
    #[test]
    fn pane_rect_at_reports_only_a_pane_under_the_cursor() {
        let mut m = Mux::new();
        push_tab(
            &mut m,
            Node::Split {
                dir: Dir::Horizontal,
                ratio: 0.5,
                a: Box::new(Node::Leaf(1)),
                b: Box::new(Node::Leaf(2)),
            },
            1,
        );
        let area = (0.0f32, 0.0f32, 100.0f32, 50.0f32);
        let rects = m.leaves(m.active, area);
        assert_eq!(rects.len(), 2, "fixture must lay out two panes");
        assert_eq!(m.pane_rect_at(area, 10.0, 25.0).map(|(id, _)| id), Some(1));
        assert_eq!(m.pane_rect_at(area, 90.0, 25.0).map(|(id, _)| id), Some(2));
        assert_eq!(
            m.pane_rect_at(area, -1.0, 25.0),
            None,
            "outside the area entirely -- no target, so no hint"
        );
        assert_eq!(
            m.pane_rect_at(area, 50.0, 60.0),
            None,
            "below every pane -- no target, so no hint"
        );
    }

    /// `compute_broadcast_targets` maps the scope plus tab and window state to
    /// the set of target pane IDs.
    #[test]
    fn compute_broadcast_targets_matrix() {
        let in_tab = vec![1u64, 2, 3];
        let all = vec![
            (1u64, Some("fleet")),
            (2u64, Some("fleet")),
            (3u64, None),
            (4u64, Some("misc")),
            (5u64, Some("fleet")),
        ];
        // Off: only the focused pane receives.
        assert_eq!(
            compute_broadcast_targets(&BroadcastScope::Off, 2, &in_tab, &all),
            vec![2]
        );
        // Tab: every pane in the focused tab.
        assert_eq!(
            compute_broadcast_targets(&BroadcastScope::Tab, 2, &in_tab, &all),
            vec![1, 2, 3]
        );
        // All: every pane window-wide.
        assert_eq!(
            compute_broadcast_targets(&BroadcastScope::All, 2, &in_tab, &all),
            vec![1, 2, 3, 4, 5]
        );
        // Group("fleet") with the focused pane (2) a MEMBER: every pane tagged
        // "fleet", regardless of tab; the focused pane is already in the set so
        // it is NOT duplicated.
        assert_eq!(
            compute_broadcast_targets(
                &BroadcastScope::Group("fleet".to_string()),
                2,
                &in_tab,
                &all
            ),
            vec![1, 2, 5]
        );
        // Group("fleet") with the focused pane (4) NOT a member: the on-screen
        // pane is unioned in (appended, deduped) so input is never routed away
        // from it, mirroring Off/Tab/All.
        assert_eq!(
            compute_broadcast_targets(
                &BroadcastScope::Group("fleet".to_string()),
                4,
                &in_tab,
                &all
            ),
            vec![1, 2, 5, 4]
        );
        // Group with no group matches still yields the focused pane (never an
        // empty set that would black-hole input).
        assert_eq!(
            compute_broadcast_targets(
                &BroadcastScope::Group("nonexistent".to_string()),
                2,
                &in_tab,
                &all
            ),
            vec![2]
        );
        // Default scope is Off.
        assert_eq!(BroadcastScope::default(), BroadcastScope::Off);
    }

    /// `broadcast_target_ids` must never emit a phantom pane id when there
    /// is no active tab. A fresh `Mux` has no tabs/panes, so in every scope
    /// the target set is empty, never a `[0]` from an `unwrap_or(0)` fallback.
    #[test]
    fn broadcast_target_ids_empty_when_no_active_tab() {
        let mut mux = Mux::new();
        for scope in [
            BroadcastScope::Off,
            BroadcastScope::Tab,
            BroadcastScope::All,
            BroadcastScope::Group("fleet".to_string()),
        ] {
            mux.broadcast = scope.clone();
            assert!(
                mux.broadcast_target_ids().is_empty(),
                "scope {scope:?} should yield no targets with no active tab"
            );
        }
    }

    /// An emptied named broadcast Group must NEVER black-hole input. When the
    /// active scope is a `Group` but no pane matches it (last member closed /
    /// ungrouped / the focused pane was never in the group),
    /// `broadcast_target_ids` self-heals to `[focus]` so typing still reaches
    /// the on-screen pane instead of vanishing while the indicator stays lit.
    /// Built without a PTY: the method only reads `tab.focus` and the group
    /// names in `self.panes`, so an empty `panes` map with a `Group` scope
    /// exercises the empty-group path directly.
    #[test]
    fn broadcast_target_ids_self_heals_empty_group_to_focus() {
        let mut mux = Mux::new();
        mux.tabs.push(Tab {
            root: Node::Leaf(42),
            focus: 42,
            title_override: None,
            zoomed: false,
            last_output_at: None,
            last_seen_at: None,
            bell: false,
            scaled_zoom_owner: false,
            generated_group_name: None,
            lanes: HashMap::new(),
        });
        mux.active = 0;
        // No pane carries the "fleet" group (panes map is empty) → the raw
        // target set is empty, but the self-heal returns the focused pane.
        mux.broadcast = BroadcastScope::Group("fleet".to_string());
        assert_eq!(
            mux.broadcast_target_ids(),
            vec![42],
            "an empty named group must heal to the focused pane, never black-hole input"
        );
        // Sanity: the self-heal is Group-only. Scope Off still short-circuits
        // to an empty set (broadcast disabled, the caller writes to the focused
        // pane directly).
        mux.broadcast = BroadcastScope::Off;
        assert!(mux.broadcast_target_ids().is_empty());
    }

    #[test]
    fn resolve_tab_title_precedence() {
        use super::resolve_tab_title;
        // An explicit override wins over a real pane title AND over the cwd
        // fallback. (The `bool` arg is `Pane::title_is_placeholder`.)
        assert_eq!(
            resolve_tab_title(Some("deploy"), "bash", false, Some("/home/u/proj"), 0),
            "deploy"
        );
        assert_eq!(
            resolve_tab_title(Some("notes"), "kettle", true, Some("/home/u/proj"), 2),
            "notes"
        );
        // Empty override is ignored (falls through to the normal chain).
        assert_eq!(resolve_tab_title(Some(""), "vim", false, None, 0), "vim");
        // No override: a real shell title wins.
        assert_eq!(
            resolve_tab_title(None, "vim - main.rs", false, None, 0),
            "vim - main.rs"
        );
        // Placeholder title (still the seed) → cwd basename.
        assert_eq!(
            resolve_tab_title(None, "kettle", true, Some("/home/u/Repos/kettle"), 0),
            "kettle"
        );
        // A REAL shell title that happens to equal the seed string "kettle"
        // (placeholder = false) is shown VERBATIM. It must NOT be re-derived as
        // a placeholder via a string compare against the seed.
        assert_eq!(
            resolve_tab_title(None, "kettle", false, Some("/home/u/Repos/proj"), 0),
            "kettle"
        );
        // Placeholder + no cwd → "tab N" (1-based).
        assert_eq!(resolve_tab_title(None, "kettle", true, None, 3), "tab 4");
        // Empty title is always a placeholder regardless of the flag.
        assert_eq!(resolve_tab_title(None, "", true, None, 0), "tab 1");
        assert_eq!(resolve_tab_title(None, "", false, None, 0), "tab 1");
    }

    #[test]
    fn resolve_tab_label_surfaces_cwd_path() {
        use super::resolve_tab_label;
        // cwd fallback (placeholder title still the seed): compact text is the
        // leaf, but the full (abbreviated) path is surfaced for the renderer to
        // tier. (The `bool` arg is `Pane::title_is_placeholder`.)
        let l = resolve_tab_label(
            None,
            "kettle",
            true,
            Some("/home/u/Repos/kettle"),
            Some("/home/u"),
            0,
        );
        assert_eq!(l.text, "kettle");
        assert_eq!(l.path.as_deref(), Some("~/Repos/kettle"));
        // No home match → full path unabbreviated.
        let l = resolve_tab_label(None, "kettle", true, Some("/srv/app"), Some("/home/u"), 0);
        assert_eq!(l.text, "app");
        assert_eq!(l.path.as_deref(), Some("/srv/app"));
        assert!(!l.numbered);
        // No title and no directory: the numbered fallback, marked so the tab
        // bar can show it in the UI's language while protocol output keeps
        // `tab N`.
        let l = resolve_tab_label(None, "kettle", true, None, Some("/home/u"), 2);
        assert_eq!((l.text.as_str(), l.numbered), ("tab 3", true));
        let es = kettle_i18n::Translator::new(kettle_i18n::Language::Es);
        assert_eq!(es.tab_fallback_label(3), "pestaña 3");
        assert_eq!(es.a11y_pane(7), "Panel de terminal 7");
        // A REAL title equal to the seed string "kettle" (placeholder = false)
        // is shown verbatim and carries NO cwd path. The flag, not a string
        // compare, decides placeholder-ness.
        let l = resolve_tab_label(
            None,
            "kettle",
            false,
            Some("/home/u/Repos/proj"),
            Some("/home/u"),
            0,
        );
        assert_eq!(l.text, "kettle");
        assert!(l.path.is_none());
        // A real shell title that is exactly the cwd leaf still carries the
        // full cwd path for width-aware tab fitting. The title itself wins;
        // the path is metadata only.
        let l = resolve_tab_label(
            None,
            "flight-event-line-server-go",
            false,
            Some("/home/u/Repos/SPI-1/flight-event-line-server-go"),
            Some("/home/u"),
            0,
        );
        assert_eq!(l.text, "flight-event-line-server-go");
        assert_eq!(
            l.path.as_deref(),
            Some("~/Repos/SPI-1/flight-event-line-server-go")
        );
        // Shells/prompts may set an already-left-truncated title. When that
        // title is a clear suffix of the cwd leaf, recover the full leaf/path so
        // wide tabs can show all available context instead of preserving stale
        // truncation.
        let l = resolve_tab_label(
            None,
            "..ine-server-go",
            false,
            Some("/home/u/Repos/SPI-1/flight-event-line-server-go"),
            Some("/home/u"),
            0,
        );
        assert_eq!(l.text, "flight-event-line-server-go");
        assert_eq!(
            l.path.as_deref(),
            Some("~/Repos/SPI-1/flight-event-line-server-go")
        );
        let l = resolve_tab_label(
            None,
            "…ine-server-go",
            false,
            Some("/home/u/Repos/SPI-1/flight-event-line-server-go"),
            Some("/home/u"),
            0,
        );
        assert_eq!(l.text, "flight-event-line-server-go");
        assert_eq!(
            l.path.as_deref(),
            Some("~/Repos/SPI-1/flight-event-line-server-go")
        );
        let l = resolve_tab_label(
            None,
            "..go",
            false,
            Some("/home/u/Repos/SPI-1/flight-event-line-server-go"),
            Some("/home/u"),
            0,
        );
        assert_eq!(l.text, "..go");
        assert!(l.path.is_none());
        for truncated in ["...PI-1/platform", "..PI-1/platform", "…PI-1/platform"] {
            let l = resolve_tab_label(
                None,
                truncated,
                false,
                Some("/home/u/Repos/SPI-1/platform"),
                Some("/home/u"),
                0,
            );
            assert_eq!(l.text, "platform", "{truncated}");
            assert_eq!(l.path.as_deref(), Some("~/Repos/SPI-1/platform"));
        }
        let l = resolve_tab_label(
            None,
            "..PI-1/platform",
            false,
            Some("/home/u/Repos/other/platform"),
            Some("/home/u"),
            0,
        );
        assert_eq!(l.text, "..PI-1/platform");
        assert!(l.path.is_none());
        // Override / real title / no-cwd carry no path (shown verbatim).
        assert!(
            resolve_tab_label(Some("deploy"), "bash", false, Some("/x/y"), None, 0)
                .path
                .is_none()
        );
        assert!(
            resolve_tab_label(None, "vim - main.rs", false, None, None, 0)
                .path
                .is_none()
        );
        assert!(
            resolve_tab_label(None, "kettle", true, None, None, 3)
                .path
                .is_none()
        );
        // Windows-style separators abbreviate too.
        let l = resolve_tab_label(
            None,
            "kettle",
            true,
            Some("C:\\Users\\me\\Repos\\kettle"),
            Some("C:\\Users\\me"),
            0,
        );
        assert_eq!(l.text, "kettle");
        assert_eq!(l.path.as_deref(), Some("~\\Repos\\kettle"));
        let l = resolve_tab_label(
            None,
            "...Repos\\kettle",
            false,
            Some("C:\\Users\\me\\Repos\\kettle"),
            Some("C:\\Users\\me"),
            0,
        );
        assert_eq!(l.text, "kettle");
        assert_eq!(l.path.as_deref(), Some("~\\Repos\\kettle"));
    }

    #[test]
    fn abbreviate_home_rules() {
        use super::abbreviate_home;
        assert_eq!(abbreviate_home("/home/u/proj", Some("/home/u")), "~/proj");
        assert_eq!(abbreviate_home("/home/u", Some("/home/u")), "~");
        // Not under home → unchanged.
        assert_eq!(abbreviate_home("/etc/hosts", Some("/home/u")), "/etc/hosts");
        // No home → unchanged.
        assert_eq!(abbreviate_home("/home/u/proj", None), "/home/u/proj");
        // A non-boundary prefix must NOT match (/home/user vs home /home/u).
        assert_eq!(
            abbreviate_home("/home/user/x", Some("/home/u")),
            "/home/user/x"
        );
        assert_eq!(
            abbreviate_home("C:\\Users\\me\\p", Some("C:\\Users\\me")),
            "~\\p"
        );
    }

    /// A rotation is a rotation of the *picture*, so the honest test is
    /// geometric: turn the tree, and every pane must be where turning the screen
    /// would have put it. Checking the tree shape instead would pass for a
    /// version that flips axes without reordering children or mirroring ratios.
    #[test]
    fn rotating_the_layout_moves_every_pane_where_turning_the_screen_would() {
        // Nested and lopsided on purpose: a shape-only check can't tell a real
        // rotation from a flip, and an even ratio can't tell a mirrored ratio
        // from an unmirrored one.
        let tree = || Node::Split {
            dir: Dir::Vertical,
            ratio: 0.25,
            a: Box::new(Node::Split {
                dir: Dir::Horizontal,
                ratio: 0.4,
                a: Box::new(Node::Leaf(1)),
                b: Box::new(Node::Leaf(2)),
            }),
            b: Box::new(Node::Leaf(3)),
        };
        // Square area so a rotated rect stays inside it and the coordinates are
        // directly comparable.
        let side = 800.0_f32;
        let rects = |root: &Node| {
            let mut out = Vec::new();
            root.layout((0.0, 0.0, side, side), &mut out);
            out.sort_by_key(|(id, _)| *id);
            out
        };

        let before = rects(&tree());
        let mut turned = tree();
        rotate_tree(&mut turned, true);
        let after = rects(&turned);

        // Turning the picture clockwise sends (x, y) to (side - y - h, x).
        for ((id, (x, y, w, h)), (rid, (rx, ry, rw, rh))) in before.iter().zip(&after) {
            assert_eq!(id, rid, "pane order changed");
            assert!(
                (rx - (side - y - h)).abs() <= 1.0
                    && (ry - x).abs() <= 1.0
                    && (rw - h).abs() <= 1.0
                    && (rh - w).abs() <= 1.0,
                "pane {id} was ({x},{y},{w},{h}), turned to ({rx},{ry},{rw},{rh})"
            );
        }

        // Clockwise then counter-clockwise is the identity, and so is four
        // turns the same way. Flipping the axis without swapping children is
        // not the inverse of anything.
        let mut round_trip = tree();
        rotate_tree(&mut round_trip, true);
        rotate_tree(&mut round_trip, false);
        assert_eq!(rects(&round_trip), before, "cw then ccw must be a no-op");

        let mut four = tree();
        for _ in 0..4 {
            rotate_tree(&mut four, true);
        }
        assert_eq!(rects(&four), before, "four clockwise turns must be a no-op");
    }

    /// Terminator rotates every pane in the visible tab, not just the split the
    /// focused pane happens to sit in, and it leaves zoom on the way so the user
    /// can see what happened.
    #[test]
    fn rotate_turns_the_whole_tab_and_leaves_zoom() {
        let mut mux = Mux::new();
        push_tab(
            &mut mux,
            Node::Split {
                dir: Dir::Vertical,
                ratio: 0.5,
                a: Box::new(Node::Split {
                    dir: Dir::Horizontal,
                    ratio: 0.5,
                    a: Box::new(Node::Leaf(1)),
                    b: Box::new(Node::Leaf(2)),
                }),
                b: Box::new(Node::Leaf(3)),
            },
            1,
        );
        mux.tabs[0].zoomed = true;

        assert!(mux.rotate_layout(true));
        assert!(!mux.tabs[0].zoomed, "rotation must leave zoom");
        // Both splits turned — the focused pane's parent AND the one above it.
        match &mux.tabs[0].root {
            Node::Split { dir, b, .. } => {
                assert_eq!(*dir, Dir::Horizontal, "outer split must turn too");
                assert!(
                    matches!(
                        b.as_ref(),
                        Node::Split {
                            dir: Dir::Vertical,
                            ..
                        }
                    ),
                    "inner split must turn as well"
                );
            }
            Node::Leaf(_) => panic!("root should still be a split"),
        }

        // A tab with nothing to rotate says so rather than reporting work.
        let mut solo = Mux::new();
        push_tab(&mut solo, Node::Leaf(1), 1);
        assert!(!solo.rotate_layout(true));
    }

    #[test]
    fn tab_title_falls_back_to_cwd_basename() {
        // The fallback only kicks in when the pane's title is the
        // initial placeholder "kettle" (or empty) — once a real shell
        // sets `\e]2;…\007`, that title wins. This is a small pure
        // test of the path-basename logic since the full title path
        // requires a real Terminal/PTY.
        let path = "/home/user/Repos/kettle";
        let basename = std::path::Path::new(path)
            .file_name()
            .and_then(|s| s.to_str());
        assert_eq!(basename, Some("kettle"));
        // Trailing slash: `file_name` returns None on root-like paths
        // — those should fall through to "tab N" by the same code.
        assert_eq!(std::path::Path::new("/").file_name(), None);
        // Edge: empty path / no-cwd case (Terminal::current_dir = None)
        // also routes to "tab N" naturally.
    }

    #[test]
    fn initial_ssh_title_retains_uri_destination() {
        assert_eq!(
            initial_pane_title(&["ssh".into(), "ssh://alice@server:2222".into()]),
            "ssh alice@server"
        );
    }

    #[test]
    fn initial_ssh_title_skips_option_operands() {
        for args in [
            vec!["ssh", "-p", "2222", "alice@server"],
            vec!["ssh", "-J", "bastion", "alice@server"],
            vec!["ssh", "-i", "/tmp/key", "alice@server"],
        ] {
            let argv: Vec<String> = args.into_iter().map(str::to_owned).collect();
            assert_eq!(
                initial_pane_title(&argv),
                "ssh alice@server",
                "title must name the destination"
            );
        }
    }

    #[test]
    fn ssh_tab_argv_ends_options_before_the_target_and_refuses_invalid_ones() {
        assert_eq!(
            ssh_tab_argv("box").unwrap(),
            ["ssh", "-t", "--", "box"],
            "the target must follow `--` so ssh never reads it as an option"
        );
        assert_eq!(
            ssh_tab_argv("me@box.example").unwrap(),
            ["ssh", "-t", "--", "me@box.example"]
        );
        for invalid in [
            "-oProxyCommand=x",
            "-oX",
            "a b",
            "",
            "x\u{7}",
            "me@\u{202E}x",
        ] {
            assert_eq!(ssh_tab_argv(invalid), None, "{invalid:?}");
        }
        // The title still shows the destination, not the `--`.
        assert_eq!(
            initial_pane_title(&ssh_tab_argv("me@box").unwrap()),
            "ssh me@box"
        );
        let mut mux = Mux::new();
        let error = mux
            .new_ssh_tab_geometry(
                &kettle_config::Config::default(),
                PtyGeometry::from_cell_size(80, 24, 8, 16),
                std::sync::Arc::new(|| {}),
                "-oProxyCommand=touch-secret",
            )
            .unwrap_err()
            .to_string();
        assert!(
            !error.contains("secret"),
            "the error must not echo the target: {error}"
        );
        assert!(mux.tabs.is_empty(), "an invalid target must not spawn");
    }

    /// Configuration-only probe of the installed OpenSSH, on every runner
    /// that has one (Windows CI is the one that matters: Win32-OpenSSH).
    /// `-G` prints the resolved configuration and exits without connecting,
    /// and `-F none` reads no config file, so the user's own `~/.ssh/config`
    /// is never read. The launcher's argv tail (`-- <target>`) must make ssh
    /// treat the target as the host: `box` resolves as `hostname box`, and a
    /// target shaped like options is never applied as one. The output is
    /// checked line by line and never printed. Without ssh it is skipped.
    #[test]
    fn installed_ssh_reads_the_launcher_target_after_double_dash_as_the_host() {
        // `trailing` gives an option-shaped target a host to apply to, had
        // ssh parsed it as an option, so the probe can tell the two apart.
        let probe = |target: &str, trailing: &[&str]| {
            // The launcher's own argv shape, with validation bypassed on
            // purpose: this asks what ssh itself does with an option-shaped
            // word in the target's place.
            let mut argv = ssh_tab_argv("placeholder").unwrap();
            *argv.last_mut().unwrap() = target.to_string();
            assert_eq!(argv[..2], ["ssh", "-t"]);
            std::process::Command::new(&argv[0])
                .args(["-F", "none", "-G"])
                .args(&argv[2..])
                .args(trailing)
                .stdin(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .output()
        };
        let resolved = match probe("box", &[]) {
            Ok(output) => output,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("skipped: no ssh on PATH");
                return;
            }
            Err(error) => panic!("ssh -G could not run: {:?}", error.kind()),
        };
        let lines = |output: &std::process::Output| {
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .map(str::to_ascii_lowercase)
                .collect::<Vec<_>>()
        };
        assert!(resolved.status.success(), "ssh -F none -G -- box failed");
        assert!(
            lines(&resolved).iter().any(|line| line == "hostname box"),
            "ssh -G -- box did not resolve hostname box"
        );
        // After `--`, `-oProxyCommand=…` is a (bad) host name, never an
        // option, and `-bogus` is never `-b ogus`. ssh may reject either as
        // a host name; it must not apply them.
        for (target, applied) in [
            ("-oProxyCommand=kettle-probe", "proxycommand kettle-probe"),
            ("-bogus", "bindaddress ogus"),
        ] {
            let output = probe(target, &["probe-host"]).expect("ssh ran above");
            assert!(
                !lines(&output).iter().any(|line| line == applied),
                "ssh applied {target:?} as an option"
            );
        }
    }

    #[test]
    fn initial_pane_title_seeds_ssh_with_target_else_kettle() {
        // Plain shell (or empty argv) → "kettle" placeholder; the
        // cwd-basename fallback fills it in once OSC 7 arrives.
        assert_eq!(initial_pane_title(&[]), "kettle");
        assert_eq!(initial_pane_title(&["bash".into()]), "kettle");
        assert_eq!(initial_pane_title(&["zsh".into(), "-i".into()]), "kettle");
        // Path-qualified shell is still treated as a shell (basename match).
        assert_eq!(initial_pane_title(&["/bin/bash".into()]), "kettle");
        assert_eq!(initial_pane_title(&["/usr/bin/fish".into()]), "kettle");
        // Windows shells too — names differ from POSIX so list them explicitly.
        assert_eq!(initial_pane_title(&["pwsh.exe".into()]), "kettle");
        assert_eq!(initial_pane_title(&["cmd.exe".into()]), "kettle");
        // SSH: surface the target so the tab is identifiable while
        // connecting. `-t`/`-A`/etc are skipped to find the host.
        assert_eq!(
            initial_pane_title(&["ssh".into(), "-t".into(), "me@example.com".into()]),
            "ssh me@example.com"
        );
        assert_eq!(initial_pane_title(&["ssh".into(), "box".into()]), "ssh box");
        // `ssh` with no positional arg → just "ssh" (rare but defined).
        assert_eq!(initial_pane_title(&["ssh".into(), "-V".into()]), "ssh");
        // Explicit `-e PROG` for non-shells uses the program basename, so
        // `kettle -e htop` doesn't show the generic "kettle" forever
        // (htop never emits OSC 2 and has no useful cwd to back-fill from).
        assert_eq!(initial_pane_title(&["htop".into()]), "htop");
        assert_eq!(initial_pane_title(&["/usr/bin/htop".into()]), "htop");
        assert_eq!(initial_pane_title(&["vim".into(), "file.rs".into()]), "vim");
        assert_eq!(
            initial_pane_title(&["python3".into(), "script.py".into()]),
            "python3"
        );
        assert_eq!(initial_pane_title(&["tmux".into()]), "tmux");
    }

    #[test]
    fn engine_cursor_shape_maps_config_to_engine() {
        // Block / Underline are 1:1. `Bar` (kettle config name) → `Beam`
        // (engine name) — same thin vertical stroke. The engine also has
        // `HollowBlock` and `Hidden` but those only ever arrive via
        // DECSCUSR/DEC?25 from a running program, never as a seed.
        assert_eq!(engine_cursor_shape(CursorStyle::Block), CursorShape::Block);
        assert_eq!(
            engine_cursor_shape(CursorStyle::Underline),
            CursorShape::Underline
        );
        assert_eq!(engine_cursor_shape(CursorStyle::Bar), CursorShape::Beam);
    }

    #[test]
    fn modify_other_keys_config_controls_only_the_enter_fallback() {
        assert!(!unnegotiated_modified_enter(ModifyOtherKeysMode::Auto));
        assert!(unnegotiated_modified_enter(ModifyOtherKeysMode::Always));
        assert!(!unnegotiated_modified_enter(ModifyOtherKeysMode::Off));
    }

    #[test]
    fn automatic_modified_enter_requires_a_known_foreground_composer() {
        use kettle_core::ShellActivity;

        let auto = ModifyOtherKeysMode::Auto;
        // Nested shells and readline/libedit REPLs can be noncanonical too.
        // They must receive CR, not the tail of an unsolicited xterm sequence.
        assert!(!modified_enter_fallback(
            auto,
            ModifiedEnterContext::UnixPty {
                canonical: Some(false),
                foreground_program: Some(false),
            }
        ));
        assert!(modified_enter_fallback(
            auto,
            ModifiedEnterContext::UnixPty {
                canonical: Some(false),
                foreground_program: Some(true),
            }
        ));
        assert!(!modified_enter_fallback(
            auto,
            ModifiedEnterContext::UnixPty {
                canonical: Some(true),
                foreground_program: Some(true),
            }
        ));
        assert!(!modified_enter_fallback(
            auto,
            ModifiedEnterContext::UnixPty {
                canonical: None,
                foreground_program: Some(true),
            }
        ));
        assert!(!modified_enter_fallback(
            auto,
            ModifiedEnterContext::UnixPty {
                canonical: Some(false),
                foreground_program: None,
            }
        ));
        assert!(modified_enter_fallback(
            auto,
            ModifiedEnterContext::WindowsShell {
                activity: ShellActivity::Running,
                foreground_program: Some(true),
                launch_program: false,
            }
        ));
        assert!(!modified_enter_fallback(
            auto,
            ModifiedEnterContext::WindowsShell {
                activity: ShellActivity::Running,
                foreground_program: Some(false),
                launch_program: false,
            }
        ));
        assert!(modified_enter_fallback(
            auto,
            ModifiedEnterContext::WindowsShell {
                activity: ShellActivity::Unknown,
                foreground_program: None,
                launch_program: true,
            }
        ));
        for activity in [ShellActivity::Idle, ShellActivity::Unknown] {
            assert!(!modified_enter_fallback(
                auto,
                ModifiedEnterContext::WindowsShell {
                    activity,
                    foreground_program: Some(true),
                    launch_program: false,
                }
            ));
        }
        assert!(modified_enter_fallback(
            ModifyOtherKeysMode::Always,
            ModifiedEnterContext::Unsupported
        ));
        assert!(!modified_enter_fallback(
            ModifyOtherKeysMode::Off,
            ModifiedEnterContext::UnixPty {
                canonical: Some(false),
                foreground_program: Some(true),
            }
        ));
    }

    #[test]
    fn automatic_program_detection_is_a_narrow_allowlist() {
        assert!(argv_accepts_unnegotiated_modified_enter(&["codex".into()]));
        assert!(argv_accepts_unnegotiated_modified_enter(&[
            "C:\\Users\\me\\bin\\Codex.exe".into()
        ]));
        assert!(argv_accepts_unnegotiated_modified_enter(&[
            "/usr/local/bin/claude".into()
        ]));
        assert!(argv_accepts_unnegotiated_modified_enter(&[
            "node".into(),
            "/usr/local/lib/node_modules/@anthropic-ai/claude-code/cli.js".into(),
        ]));
        for program in [
            "htop",
            "python",
            "python3",
            "node",
            "psql",
            "sqlite3",
            "gdb",
            "lldb",
            "zsh",
            "pwsh.exe",
            "C:\\Program Files\\Git\\bin\\bash.exe",
            "ssh",
            "autossh",
            "telnet",
            "wsl.exe",
            "tmux",
            "screen",
            "mosh",
            "zellij",
            "byobu",
            "dtach",
            "abduco",
            "script",
            "sudo",
            "doas",
            "pkexec",
            "su",
            "runuser",
            "setpriv",
            "login",
            "env",
            "nix-shell",
            "chroot",
            "nsenter",
            "/usr/bin/unshare",
            "setsid",
            "systemd-run",
            "bwrap",
            "firejail",
            "proot",
            "docker",
            "podman.exe",
            "nerdctl",
            "kubectl",
            "distrobox",
            "distrobox-enter",
            "toolbox",
            "lxc",
            "machinectl",
            "FLATPAK-SPAWN",
        ] {
            assert!(
                !argv_accepts_unnegotiated_modified_enter(&[program.into()]),
                "{program}"
            );
        }
        assert!(!argv_accepts_unnegotiated_modified_enter(&[]));
        assert!(!argv_accepts_unnegotiated_modified_enter(&[
            "python".into(),
            "codex".into(),
        ]));
        assert!(!argv_accepts_unnegotiated_modified_enter(&[
            "node".into(),
            "/tmp/server.js".into(),
            "codex".into(),
        ]));
        assert!(!argv_accepts_unnegotiated_modified_enter(&[
            "node".into(),
            "/home/me/src/codex/scripts/repl.js".into(),
        ]));
    }

    #[test]
    fn unix_foreground_matching_rejects_stale_process_snapshots() {
        let codex = kettle_remote::ForegroundProcess {
            pid: 20,
            argv: vec!["codex".into()],
        };
        let python = kettle_remote::ForegroundProcess {
            pid: 21,
            argv: vec!["python3".into()],
        };

        assert_eq!(
            unix_foreground_program_acceptance(Some(20), Some(10), &["zsh".into()], Some(&codex)),
            Some(true)
        );
        assert_eq!(
            unix_foreground_program_acceptance(Some(21), Some(10), &["zsh".into()], Some(&python)),
            Some(false)
        );
        assert_eq!(
            unix_foreground_program_acceptance(Some(22), Some(10), &["zsh".into()], Some(&codex)),
            None,
            "a snapshot for the previous foreground pid must fail closed"
        );
        assert_eq!(
            unix_foreground_program_acceptance(Some(10), Some(10), &["codex".into()], None),
            Some(true),
            "a directly launched composer is identified by its immutable child pid"
        );
        assert_eq!(
            unix_foreground_program_acceptance(None, Some(10), &["codex".into()], Some(&codex)),
            None
        );
    }

    #[test]
    fn argv_is_wsl_detects_launcher_by_basename() {
        assert!(argv_is_wsl(&["wsl".to_string()]));
        assert!(argv_is_wsl(&["wsl.exe".to_string()]));
        assert!(argv_is_wsl(&["WSL.EXE".to_string()]));
        assert!(argv_is_wsl(&[
            "C:\\Windows\\System32\\wsl.exe".to_string(),
            "-d".to_string()
        ]));
        assert!(!argv_is_wsl(&["pwsh.exe".to_string()]));
        assert!(!argv_is_wsl(&["bash".to_string()]));
        assert!(!argv_is_wsl(&[]));
    }

    #[test]
    fn direct_agent_editor_launches_split_to_shell() {
        let s = |a: &[&str]| a.iter().map(|x| x.to_string()).collect::<Vec<_>>();

        assert!(direct_launch_splits_to_shell(&s(&["codex"])));
        assert!(direct_launch_splits_to_shell(&s(&["/usr/bin/claude"])));
        assert!(direct_launch_splits_to_shell(&s(&[
            "C:\\Users\\me\\bin\\CODEX.EXE"
        ])));
        assert!(direct_launch_splits_to_shell(&s(&["nvim", "file.rs"])));
        assert!(direct_launch_splits_to_shell(&s(&["vim", "file.rs"])));

        // Shell/session launchers remain exact split templates.
        assert!(!direct_launch_splits_to_shell(&s(&["bash"])));
        assert!(!direct_launch_splits_to_shell(&s(&["zsh", "-l"])));
        assert!(!direct_launch_splits_to_shell(&s(&["wsl.exe"])));
        assert!(!direct_launch_splits_to_shell(&s(&["ssh", "box"])));
        // Ordinary explicit commands are cloned on split.
        assert!(!direct_launch_splits_to_shell(&s(&["htop"])));
        assert!(!direct_launch_splits_to_shell(&s(&[
            "python3",
            "script.py"
        ])));
        assert!(!direct_launch_splits_to_shell(&[]));
    }

    /// Splitting/duplicating clones the focused pane's command;
    /// for WSL the dir is carried via `wsl --cd` (a Windows spawn can't `cd`
    /// into the Linux path WSL reports). Guards the pure decision.
    #[test]
    fn launch_cwd_routes_wsl_dir_through_cd_flag() {
        let s = |a: &[&str]| a.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let tmp = std::env::temp_dir().to_string_lossy().into_owned();

        // Non-WSL + a real Windows dir → inherited as the spawn cwd, argv as-is.
        let (argv, cwd) = launch_cwd(s(&["pwsh.exe"]), Some(tmp.clone()));
        assert_eq!(argv, s(&["pwsh.exe"]));
        assert_eq!(cwd, Some(tmp));

        // Non-WSL + a non-directory (e.g. a Linux path) → no spawn cwd.
        let (argv, cwd) = launch_cwd(s(&["pwsh.exe"]), Some("/mnt/c/nope-xyz".into()));
        assert_eq!(argv, s(&["pwsh.exe"]));
        assert_eq!(cwd, None);

        // WSL + a reported (Linux) dir → carried via `--cd`, inserted in the
        // option section right after the launcher, no spawn cwd.
        let (argv, cwd) = launch_cwd(
            s(&["wsl.exe", "-d", "Ubuntu"]),
            Some("/mnt/c/Users/me/proj".into()),
        );
        assert_eq!(
            argv,
            s(&["wsl.exe", "--cd", "/mnt/c/Users/me/proj", "-d", "Ubuntu"])
        );
        assert_eq!(cwd, None);

        // WSL carrying a command after `--`. `--cd` MUST land before the `--`
        // separator so it reaches WSL, not the command.
        let (argv, cwd) = launch_cwd(
            s(&["wsl.exe", "-d", "Ubuntu", "--", "bash", "-l"]),
            Some("/home/me/proj".into()),
        );
        assert_eq!(
            argv,
            s(&[
                "wsl.exe",
                "--cd",
                "/home/me/proj",
                "-d",
                "Ubuntu",
                "--",
                "bash",
                "-l"
            ])
        );
        assert_eq!(cwd, None);

        // WSL with a bare command positional (no `--`). `--cd`
        // still goes first so it isn't consumed as an argument to the command.
        let (argv, _) = launch_cwd(s(&["wsl.exe", "htop"]), Some("/home/me".into()));
        assert_eq!(argv, s(&["wsl.exe", "--cd", "/home/me", "htop"]));

        // WSL + no reported dir → unchanged argv, no spawn cwd.
        let (argv, cwd) = launch_cwd(s(&["wsl"]), None);
        assert_eq!(argv, s(&["wsl"]));
        assert_eq!(cwd, None);

        // WSL already specifying --cd → not double-injected.
        let (argv, cwd) = launch_cwd(
            s(&["wsl.exe", "--cd", "/home/me"]),
            Some("/mnt/c/other".into()),
        );
        assert_eq!(argv, s(&["wsl.exe", "--cd", "/mnt/c/other"]));
        assert_eq!(cwd, None);
    }

    #[test]
    fn launch_cwd_does_not_treat_command_cd_as_a_launcher_option() {
        let s = |a: &[&str]| a.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let commands: &[&[&str]] = &[
            &["wsl.exe", "--", "tool", "--cd", "/command"],
            &["wsl.exe", "-d", "Ubuntu", "tool", "--cd", "/command"],
            &["wsl.exe", "-e", "tool", "--cd", "/command"],
            &["wsl.exe", "--exec", "tool", "--cd", "/command"],
            &["wsl.exe", "--distribution", "--cd", "--", "tool"],
        ];
        for command in commands {
            let mut expected = s(command);
            expected.insert(1, "/current".into());
            expected.insert(1, "--cd".into());
            assert_eq!(
                launch_cwd(s(command), Some("/current".into())),
                (expected, None)
            );
        }
    }

    /// A control character is acted on by the terminal before any shell
    /// quoting applies, so no shell takes one. cmd expands `%` and `!` inside
    /// its double quotes; the other shells take both.
    #[test]
    fn path_types_exactly_refuses_what_quoting_cannot_carry() {
        use std::path::Path;
        let s = |a: &[&str]| a.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let shells = [
            s(&["/bin/sh"]),
            s(&["pwsh.exe"]),
            s(&["cmd.exe"]),
            s(&["wsl.exe"]),
        ];
        for argv in &shells {
            for name in [
                "\u{15}touch PWNED #\n",
                "a\tb",
                "a\rb",
                "\u{1b}[2J",
                "\u{7f}",
                "\u{85}",
            ] {
                assert!(
                    !path_types_exactly(argv, Path::new(name)),
                    "{argv:?} {name:?}"
                );
            }
            assert!(path_types_exactly(argv, Path::new("/tmp/clip 'v2'.mp4")));
        }
        for name in [r"C:\tmp\%USERNAME%.txt", r"C:\tmp\wow!.txt"] {
            assert!(!path_types_exactly(&s(&["cmd.exe"]), Path::new(name)));
            assert!(path_types_exactly(&s(&["pwsh.exe"]), Path::new(name)));
            assert!(path_types_exactly(&s(&["wsl.exe"]), Path::new(name)));
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt as _;
            let lossy = Path::new(std::ffi::OsStr::from_bytes(b"/tmp/\xffname"));
            assert!(!path_types_exactly(&s(&["/bin/sh"]), lossy));
        }
    }

    #[test]
    fn posix_path_quoting_preserves_backslashes_for_fish() {
        assert_eq!(
            quote_path_for(PaneShellKind::Posix, r"/tmp/a\"),
            r"'/tmp/a'\\''",
            "backslashes must be escaped outside single quotes"
        );
        #[cfg(unix)]
        for program in ["/bin/sh", "fish"] {
            let dir = tempfile::tempdir().unwrap();
            for path in [r"/tmp/a\", r"/tmp/a\'; touch PWNED; #.txt", r"/tmp/a\\b"] {
                let script = format!("printf '%s' {}", quote_path_for(PaneShellKind::Posix, path));
                let output = match std::process::Command::new(program)
                    .args(["-c", &script])
                    .current_dir(dir.path())
                    .output()
                {
                    Ok(output) => output,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(error) => panic!("{program}: {error}"),
                };
                assert!(output.status.success(), "{program}: {output:?}");
                assert_eq!(output.stdout, path.as_bytes(), "{program}");
                assert!(!dir.path().join("PWNED").exists());
            }
        }
    }

    #[test]
    fn default_shell_path_quoting_uses_the_selected_program() {
        for (program, kind) in [
            ("cmd.exe", PaneShellKind::Cmd),
            ("pwsh", PaneShellKind::PowerShell),
        ] {
            let program = program.to_owned();
            let argv = path_argv_with_default(&[], Some(&program));
            assert_eq!(
                shell_kind_for_argv(argv),
                kind,
                "default path quoting must use the actual selected shell"
            );
            if kind == PaneShellKind::Cmd {
                assert!(!path_types_exactly(
                    argv,
                    std::path::Path::new(r"C:\tmp\a%PATH%.txt")
                ));
                assert_eq!(
                    format_paths_for_paste(argv, &[r"C:\tmp\a&calc.exe&rem .txt".into()]).unwrap(),
                    "\"C:\\tmp\\a&calc.exe&rem .txt\""
                );
            }
        }
        let explicit = vec!["bash".into()];
        assert_eq!(
            path_argv_with_default(&explicit, Some(&"cmd.exe".into())),
            explicit
        );
    }

    #[cfg(unix)]
    #[test]
    fn default_shell_path_quoting_retains_the_pty_selected_shell() {
        let dir = tempfile::tempdir().unwrap();
        let shell = dir.path().join("pwsh");
        kettle_test_support::write_executable_fixture(&shell, "#!/bin/sh\nexec /bin/cat\n")
            .unwrap();
        let cfg = Config {
            shell: None,
            shell_integration: false,
            login_shell: false,
            env: vec![("SHELL".into(), shell.to_string_lossy().into_owned())],
            ..Config::default()
        };
        let mut mux = Mux::new();
        mux.new_tab_with_geometry(
            &cfg,
            PtyGeometry::from_cell_size(80, 24, 8, 16),
            Arc::new(|| {}),
            &[],
            None,
        )
        .unwrap();
        let argv = mux.focused_argv();
        let pane = &mux.panes[&mux.active_focus().unwrap()];
        assert!(
            pane.argv.is_empty(),
            "session launch semantics must stay unchanged"
        );
        mux.kill_children();
        assert_eq!(
            shell_kind_for_argv(&argv),
            PaneShellKind::PowerShell,
            "default path quoting must retain the shell chosen by the PTY"
        );
    }

    #[test]
    fn shell_kind_for_argv_classifies_families() {
        let s = |a: &[&str]| a.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(shell_kind_for_argv(&s(&["wsl.exe"])), PaneShellKind::Posix);
        assert_eq!(
            shell_kind_for_argv(&s(&["wsl", "-d", "Ubuntu"])),
            PaneShellKind::Posix
        );
        assert_eq!(shell_kind_for_argv(&s(&["bash"])), PaneShellKind::Posix);
        assert_eq!(
            shell_kind_for_argv(&s(&[r"C:\Windows\System32\pwsh.exe"])),
            PaneShellKind::PowerShell
        );
        assert_eq!(
            shell_kind_for_argv(&s(&["powershell.exe"])),
            PaneShellKind::PowerShell
        );
        assert_eq!(shell_kind_for_argv(&s(&["cmd.exe"])), PaneShellKind::Cmd);
        // Unknown program → POSIX (portable default).
        assert_eq!(shell_kind_for_argv(&s(&["fish"])), PaneShellKind::Posix);
    }

    #[test]
    fn followup_default_wsl_launch_pins_distribution_for_file_pastes() {
        let argv = pane_launch_argv(&["wsl.exe".into()], || Some("Ubuntu".into()));
        let path = std::path::PathBuf::from(r"\\wsl.localhost\Ubuntu\home\me\report.pdf");
        assert!(
            path_types_exactly(&argv, &path),
            "the pane must accept its own distribution"
        );
        assert_eq!(
            format_paths_for_paste(&argv, &[path]).unwrap(),
            "'/home/me/report.pdf'"
        );
        let foreign = std::path::Path::new(r"\\wsl.localhost\Debian\home\me\report.pdf");
        assert_eq!(
            windows_path_for_wsl(foreign, wsl_distribution(&argv), |_| false),
            None
        );
        // A later default change must not change the running pane's identity.
        assert_eq!(pane_launch_argv(&argv, || panic!("already pinned")), argv);
    }

    #[test]
    fn wsl_unc_paths_preserve_the_source_distribution() {
        let source = std::path::Path::new(r"\\wsl.localhost\Debian\etc\hosts");
        for (target, mounted, expected) in [
            (Some("Debian"), false, Some("/etc/hosts")),
            (Some("Ubuntu"), false, None),
            (None, false, None),
            (Some("Ubuntu"), true, Some("/mnt/wsl/Debian/etc/hosts")),
            (None, true, Some("/mnt/wsl/Debian/etc/hosts")),
        ] {
            let actual = windows_path_for_wsl(source, target, |path| {
                assert_eq!(path, "/mnt/wsl/Debian/etc/hosts");
                mounted
            });
            assert_eq!(
                actual.as_deref(),
                expected,
                "target {target:?}, mounted {mounted}: source distribution must survive"
            );
        }
    }

    #[test]
    fn review_wsl_cached_verification_rejects_replaced_source() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        let mounted = dir.path().join("mounted");
        std::fs::write(&source, b"old inode").unwrap();
        std::fs::hard_link(&source, &mounted).unwrap();
        let verified = WslMountVerification::verify(&source, &mounted).unwrap();
        assert!(verified.is_current(&source));
        let replacement = dir.path().join("replacement");
        std::fs::write(&replacement, b"new inode").unwrap();
        std::fs::rename(&replacement, &source).unwrap();
        assert!(
            !verified.is_current(&source),
            "a file bind mount still refers to the old inode"
        );
    }

    #[test]
    fn wsl_cached_verification_rejects_replaced_mount() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        let mounted = dir.path().join("mounted");
        std::fs::write(&source, b"source inode").unwrap();
        std::fs::hard_link(&source, &mounted).unwrap();
        let verified = WslMountVerification::verify(&source, &mounted).unwrap();
        assert!(verified.is_current(&source));
        let replacement = dir.path().join("replacement");
        std::fs::write(&replacement, b"another inode").unwrap();
        std::fs::rename(&replacement, &mounted).unwrap();
        assert!(!verified.is_current(&source));
    }

    #[test]
    fn windows_path_to_wsl_translates_drive_and_unc() {
        use std::path::Path;
        assert_eq!(
            windows_path_for_wsl(Path::new(r"C:\Users\me\v.mp4"), None, |_| false).as_deref(),
            Some("/mnt/c/Users/me/v.mp4")
        );
        // Lowercased drive, forward-slash input also accepted.
        assert_eq!(
            windows_path_for_wsl(Path::new("D:/data/x"), None, |_| false).as_deref(),
            Some("/mnt/d/data/x")
        );
        // WSL UNC share → in-distro absolute path (distro component dropped).
        assert_eq!(
            windows_path_for_wsl(
                Path::new(r"\\wsl.localhost\Ubuntu\home\me\v.mp4"),
                Some("Ubuntu"),
                |_| false
            )
            .as_deref(),
            Some("/home/me/v.mp4")
        );
        assert_eq!(
            windows_path_for_wsl(
                Path::new(r"\\wsl$\Debian\etc\hosts"),
                Some("Debian"),
                |_| false
            )
            .as_deref(),
            Some("/etc/hosts")
        );
        // Already-POSIX / unrecognized → None (caller keeps the original).
        assert_eq!(
            windows_path_for_wsl(Path::new("/home/me/v.mp4"), None, |_| false),
            None
        );
    }

    #[test]
    fn powershell_paths_escape_typographic_single_quotes() {
        for quote in ['\u{2018}', '\u{2019}', '\u{201a}', '\u{201b}'] {
            let path = format!("C:\\tmp\\x{quote}; whoami; #.txt");
            assert!(path_types_exactly(
                &["pwsh".into()],
                std::path::Path::new(&path)
            ));
            assert_eq!(
                quote_path_for(PaneShellKind::PowerShell, &path),
                format!("'C:\\tmp\\x{quote}{quote}; whoami; #.txt'"),
                "PowerShell quote delimiters must be doubled"
            );
        }
    }

    #[test]
    fn quote_path_for_escapes_per_shell() {
        // POSIX: wrap in single quotes, embedded ' → '\''
        assert_eq!(
            quote_path_for(PaneShellKind::Posix, "/foo bar/baz.txt"),
            "'/foo bar/baz.txt'"
        );
        assert_eq!(
            quote_path_for(PaneShellKind::Posix, "/foo'bar"),
            r"'/foo'\''bar'"
        );
        // PowerShell: single quotes, embedded ' doubled to ''
        assert_eq!(
            quote_path_for(PaneShellKind::PowerShell, "/foo'bar"),
            "'/foo''bar'"
        );
        // cmd: double quotes (paths can't contain ").
        assert_eq!(
            quote_path_for(PaneShellKind::Cmd, r"C:\a b\c.txt"),
            "\"C:\\a b\\c.txt\""
        );
        // Multibyte survives, still quoted.
        assert_eq!(
            quote_path_for(PaneShellKind::Posix, "/路径/file.txt"),
            "'/路径/file.txt'"
        );
    }

    #[test]
    fn format_paths_for_paste_translates_and_quotes_by_pane() {
        use std::path::PathBuf;
        let s = |a: &[&str]| a.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        // WSL pane: Windows path → /mnt/c and POSIX-quoted.
        assert_eq!(
            format_paths_for_paste(&s(&["wsl.exe"]), &[PathBuf::from(r"C:\Users\me\clip.mp4")])
                .unwrap(),
            "'/mnt/c/Users/me/clip.mp4'"
        );
        // Native PowerShell pane: no translation, PowerShell quoting.
        assert_eq!(
            format_paths_for_paste(&s(&["pwsh.exe"]), &[PathBuf::from(r"C:\Users\me\clip.mp4")])
                .unwrap(),
            "'C:\\Users\\me\\clip.mp4'"
        );
        // Multiple paths (CF_HDROP multi-select) → space-joined.
        assert_eq!(
            format_paths_for_paste(
                &s(&["bash"]),
                &[PathBuf::from("/a/one.txt"), PathBuf::from("/a/two.txt")]
            )
            .unwrap(),
            "'/a/one.txt' '/a/two.txt'"
        );
    }

    #[test]
    fn path_fanout_stops_at_the_limit_and_shares_identical_text() {
        let argv = vec!["bash".into()];
        let paths = [std::path::PathBuf::from("123456789")];
        let mut visited = 0;
        let targets = (0..256).map(|id| {
            visited += 1;
            (id, argv.as_slice())
        });
        assert_eq!(
            format_paths_for_targets_bounded(targets, &paths, false, 4),
            Err(PaneInputResult::Oversize),
            "oversized paths must stop before target fanout"
        );
        assert_eq!(
            visited, 1,
            "validation must stop at the first oversized target"
        );
        let shared = format_paths_for_targets_bounded(
            [(1, argv.as_slice()), (2, argv.as_slice())],
            &paths,
            false,
            11,
        )
        .unwrap();
        assert_eq!(shared[0].1.as_ref(), "'123456789'");
        assert!(
            Arc::ptr_eq(&shared[0].1, &shared[1].1),
            "identical targets must share formatted text"
        );
        assert_eq!(
            format_paths_for_targets_bounded([(1, argv.as_slice())], &paths, true, 11),
            Err(PaneInputResult::Oversize),
            "the trailing space counts against the limit"
        );
    }

    #[test]
    fn path_paste_fanout_formats_every_target_shell_independently() {
        use std::path::PathBuf;

        let powershell = vec!["pwsh.exe".to_string()];
        let wsl = vec!["wsl.exe".to_string()];
        let formatted = format_paths_for_targets_bounded(
            [(10, powershell.as_slice()), (20, wsl.as_slice())],
            &[PathBuf::from(r"C:\Users\me\a b.txt")],
            true,
            usize::MAX,
        )
        .unwrap();
        assert_eq!(
            formatted
                .into_iter()
                .map(|(id, text)| (id, text.to_string()))
                .collect::<Vec<_>>(),
            [
                (10, "'C:\\Users\\me\\a b.txt' ".to_string()),
                (20, "'/mnt/c/Users/me/a b.txt' ".to_string()),
            ]
        );
    }

    #[test]
    fn usable_cwd_keeps_only_existing_dirs() {
        // An existing directory is kept (new tab/split opens here).
        assert_eq!(usable_cwd(Some("/".to_string())), Some("/".to_string()));
        let tmp = std::env::temp_dir();
        assert_eq!(
            usable_cwd(Some(tmp.to_string_lossy().into_owned())),
            Some(tmp.to_string_lossy().into_owned())
        );
        // A since-deleted path or a file → fall back to the default.
        assert_eq!(usable_cwd(Some("/no/such/kettle/xyz".to_string())), None);
        assert_eq!(usable_cwd(None), None);
    }

    /// Terminator's split keys call `get_cwd()` on the pane being split. That
    /// is the shell's OSC 7 report, else the shell process's live directory.
    /// `sh` never reports, so only the live read can follow its `cd`.
    #[cfg(unix)]
    #[test]
    fn new_panes_open_where_the_shell_is_now_not_where_it_started() {
        let root = tempfile::tempdir().expect("temp dir");
        let dir = |name: &str| {
            let path = root.path().join(name);
            std::fs::create_dir(&path).expect("create dir");
            path.to_string_lossy().into_owned()
        };
        let cfg = Config {
            shell: Some("/bin/sh".into()),
            ..Config::default()
        };
        let waker: Waker = Arc::new(|| {});
        let geometry = PtyGeometry::from_cell_size(80, 24, 8, 16);
        let mut mux = Mux::new();
        let started = dir("started");
        if let Err(e) = mux.new_tab_with_geometry(
            &cfg,
            geometry,
            waker.clone(),
            &shell_argv(&cfg),
            Some(&started),
        ) {
            eprintln!("skipping: no PTY ({e})");
            return;
        }

        // Each step moves the focused shell somewhere new, then opens a pane.
        // It must start there, not in the focused pane's launch dir.
        type Open = fn(&mut Mux, &Config, PtyGeometry, Waker) -> Result<()>;
        let steps: [(&str, Open); 4] = [
            ("split", |m, c, g, w| {
                m.split_geometry(Dir::Horizontal, false, c, g, w)
            }),
            ("new tab", |m, c, g, w| m.new_tab_geometry(c, g, w)),
            ("duplicate tab", |m, c, g, w| {
                m.duplicate_focused_tab_geometry(c, g, w)
            }),
            ("duplicate pane", |m, c, g, w| {
                m.duplicate_focused_pane_geometry(Dir::Vertical, c, g, w)
            }),
        ];
        for (action, open) in steps {
            let moved_to = dir(action);
            let focused = mux.active_focus().expect("a focused pane");
            mux.panes[&focused]
                .term
                .set_native_cwd(Some(moved_to.clone()));

            open(&mut mux, &cfg, geometry, waker.clone()).expect(action);

            let opened = mux.active_focus().expect("the new pane is focused");
            assert_ne!(opened, focused, "{action} opened no pane");
            assert_eq!(
                mux.panes[&opened].term.current_dir_or_native(),
                Some(moved_to),
                "{action} must open where the shell is now"
            );
        }
        for pane in mux.panes.values() {
            let _ = pane.term.kill();
        }
    }

    /// The whole path a shell without OSC 7 relies on: a real `cd`, the
    /// process-table read that sees it, and the split that follows it.
    #[cfg(unix)]
    #[test]
    fn a_real_cd_in_a_shell_that_never_reports_reaches_the_next_split() {
        let root = tempfile::tempdir().expect("temp dir");
        let started = root.path().join("started");
        let moved = root.path().join("moved");
        std::fs::create_dir(&started).expect("create dir");
        std::fs::create_dir(&moved).expect("create dir");
        let moved = moved.canonicalize().expect("canonical dir");
        let cfg = Config {
            shell: Some("/bin/sh".into()),
            ..Config::default()
        };
        let waker: Waker = Arc::new(|| {});
        let geometry = PtyGeometry::from_cell_size(80, 24, 8, 16);
        let mut mux = Mux::new();
        if let Err(e) = mux.new_tab_with_geometry(
            &cfg,
            geometry,
            waker.clone(),
            &shell_argv(&cfg),
            started.to_str(),
        ) {
            eprintln!("skipping: no PTY ({e})");
            return;
        }
        let pane = mux.active_focus().expect("a focused pane");
        let pid = mux.panes[&pane].term.child_pid().expect("shell pid");
        mux.panes[&pane]
            .term
            .write(format!("cd '{}'\n", moved.display()).as_bytes());

        let mut scanner = kettle_remote::RemoteScanner::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut seen = None;
        while std::time::Instant::now() < deadline {
            if scanner.refresh_roots(&[pid]) {
                seen = scanner.shell_cwd(pid);
                if seen.as_deref().map(std::path::Path::new) == Some(moved.as_path()) {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(
            seen.as_deref().map(std::path::Path::new),
            Some(moved.as_path()),
            "the process table never showed the shell's cd"
        );
        mux.panes[&pane].term.set_native_cwd(seen);

        mux.split_geometry(Dir::Horizontal, false, &cfg, geometry, waker)
            .expect("split");
        let opened = mux.active_focus().expect("the new pane is focused");
        assert_ne!(opened, pane, "the split opened no pane");
        let opened_in = mux.panes[&opened].term.current_dir_or_native();
        assert_eq!(
            opened_in.as_deref().map(std::path::Path::new),
            Some(moved.as_path())
        );
        for pane in mux.panes.values() {
            let _ = pane.term.kill();
        }
    }

    #[test]
    fn split_layout_tiles_without_gaps_or_overlap() {
        let mut n = Node::Leaf(1);
        assert!(n.split_leaf(1, 2, Dir::Horizontal));
        let mut rects = Vec::new();
        n.layout((0.0, 0.0, 100.0, 40.0), &mut rects);
        assert_eq!(rects.len(), 2);
        let (_, a) = rects[0];
        let (_, b) = rects[1];
        assert_eq!(a.2 + b.2, 100.0); // widths sum to full
        assert_eq!(a.0, 0.0);
        assert_eq!(b.0, a.2); // b starts where a ends
        assert_eq!(a.3, 40.0);
    }

    #[test]
    fn remove_leaf_collapses_parent() {
        let mut n = Node::Leaf(1);
        n.split_leaf(1, 2, Dir::Vertical);
        assert!(n.contains(2));
        // Removing one child of a 2-leaf split collapses to the sibling,
        // signalled as `Err(Some(sibling))` to the parent.
        match n.remove_leaf(2) {
            Err(Some(Node::Leaf(1))) => {}
            _ => panic!("removing one child should collapse to the sibling"),
        }
    }

    #[test]
    fn leaf_ids_walks_dfs_order() {
        // Same DFS-order traversal that nth_leaf / leaf_index_of /
        // session-save use, so any caller switching between these
        // helpers gets a consistent enumeration. Used by broadcast_write
        // to scope broadcast input to a single tab.
        let single = Node::Leaf(7);
        assert_eq!(single.leaf_ids(), vec![7]);
        // Build:  Split(a=Leaf(1), b=Split(a=Leaf(2), b=Leaf(3)))
        // DFS:    [1, 2, 3]
        let mut n = Node::Leaf(1);
        n.split_leaf(1, 2, Dir::Horizontal);
        n.split_leaf(2, 3, Dir::Vertical);
        assert_eq!(n.leaf_ids(), vec![1, 2, 3]);
        // Symmetric with nth_leaf for the same positions.
        for (i, id) in n.leaf_ids().iter().enumerate() {
            assert_eq!(n.nth_leaf(i), *id);
        }
    }

    #[test]
    fn nested_splits_keep_all_leaves() {
        let mut n = Node::Leaf(1);
        n.split_leaf(1, 2, Dir::Horizontal);
        n.split_leaf(2, 3, Dir::Vertical);
        let mut rects = Vec::new();
        n.layout((0.0, 0.0, 200.0, 100.0), &mut rects);
        let ids: Vec<u64> = rects.iter().map(|(i, _)| *i).collect();
        assert!(ids.contains(&1) && ids.contains(&2) && ids.contains(&3));
        assert_eq!(rects.len(), 3);
    }

    #[test]
    fn move_active_tab_relocates_and_clamps() {
        // Build a 4-tab mux without spawning real terminals. The leaf ids
        // fingerprint each tab, so every case below compares the WHOLE bar.
        // Checking only the moved tab's slot passes under both relocate and
        // swap semantics.
        let mut m = Mux::new();
        for id in 1..=4u64 {
            m.tabs.push(Tab {
                root: Node::Leaf(id),
                focus: id,
                title_override: None,
                zoomed: false,
                last_output_at: None,
                last_seen_at: None,
                bell: false,
                scaled_zoom_owner: false,
                generated_group_name: None,
                lanes: HashMap::new(),
            });
        }
        let order = |m: &Mux| -> Vec<u64> {
            m.tabs
                .iter()
                .map(|tab| match tab.root {
                    Node::Leaf(id) => id,
                    _ => u64::MAX,
                })
                .collect()
        };
        assert_eq!(order(&m), vec![1, 2, 3, 4]);

        // One place right is the case where relocating and swapping agree.
        m.active = 1;
        assert!(m.move_active_tab(1));
        assert_eq!(m.active, 2);
        assert_eq!(order(&m), vec![1, 3, 2, 4]);

        // MORE than one place is where they diverge, and it is what
        // drag-to-reorder actually produces: the handler passes
        // `target_index - active`, one coalesced mouse move can cross several
        // segments, and an overshoot clamps to the last one. Everything the
        // dragged tab passes slides back by one; nothing teleports.
        m.active = 0;
        assert!(m.move_active_tab(3));
        assert_eq!(m.active, 3);
        assert_eq!(
            order(&m),
            vec![3, 2, 4, 1],
            "a multi-step move must slide the passed tabs, not swap the ends"
        );

        // Clamps past the right edge, and reports no-ops honestly.
        assert!(!m.move_active_tab(0));
        assert!(!m.move_active_tab(5));
        assert_eq!(m.active, 3);
        assert_eq!(order(&m), vec![3, 2, 4, 1]);

        // Move left clamps at 0, again sliding rather than swapping.
        assert!(m.move_active_tab(-100));
        assert_eq!(m.active, 0);
        assert_eq!(order(&m), vec![1, 3, 2, 4]);
        // With < 2 tabs the move is a no-op (clamp still leaves us put).
        let mut single = Mux::new();
        single.tabs.push(Tab {
            root: Node::Leaf(1),
            focus: 1,
            zoomed: false,
            last_output_at: None,
            last_seen_at: None,
            bell: false,
            title_override: None,
            scaled_zoom_owner: false,
            generated_group_name: None,
            lanes: HashMap::new(),
        });
        assert!(!single.move_active_tab(1));
    }

    /// The keys wrap, the drag clamps. Both behaviours are wanted, which is why
    /// they are two entry points rather than one — a `move_tab_right` on the
    /// last tab that does nothing feels broken (Terminator brings it round to
    /// the front), while a *drag* that wrapped would fling the tab across the
    /// bar the instant the cursor overshot the last segment.
    #[test]
    fn the_tab_move_keys_wrap_where_a_drag_clamps() {
        let mut m = Mux::new();
        for id in 1..=4u64 {
            m.tabs.push(Tab {
                root: Node::Leaf(id),
                focus: id,
                title_override: None,
                zoomed: false,
                last_output_at: None,
                last_seen_at: None,
                bell: false,
                scaled_zoom_owner: false,
                generated_group_name: None,
                lanes: HashMap::new(),
            });
        }
        let order = |m: &Mux| -> Vec<u64> {
            m.tabs
                .iter()
                .map(|tab| match tab.root {
                    Node::Leaf(id) => id,
                    _ => u64::MAX,
                })
                .collect()
        };

        // Right from the last tab comes round to the front, taking focus along.
        m.active = 3;
        assert!(m.nudge_active_tab(1));
        assert_eq!(m.active, 0);
        assert_eq!(order(&m), vec![4, 1, 2, 3]);

        // Left from the first goes to the end, and undoes the wrap exactly.
        assert!(m.nudge_active_tab(-1));
        assert_eq!(m.active, 3);
        assert_eq!(order(&m), vec![1, 2, 3, 4]);

        // The drag path over the same edge does not wrap.
        m.active = 3;
        assert!(!m.move_active_tab(1));
        assert_eq!(order(&m), vec![1, 2, 3, 4]);
        m.active = 0;
        assert!(!m.move_active_tab(-1));
        assert_eq!(order(&m), vec![1, 2, 3, 4]);

        // A lone tab has nowhere to wrap to.
        let mut single = Mux::new();
        single.tabs.push(Tab {
            root: Node::Leaf(1),
            focus: 1,
            title_override: None,
            zoomed: false,
            last_output_at: None,
            last_seen_at: None,
            bell: false,
            scaled_zoom_owner: false,
            generated_group_name: None,
            lanes: HashMap::new(),
        });
        assert!(!single.nudge_active_tab(1));
        assert!(!single.nudge_active_tab(-1));
    }

    #[test]
    fn nudging_a_background_tab_keeps_the_active_tab_active() {
        let tab = |id: u64| Tab {
            root: Node::Leaf(id),
            focus: id,
            title_override: None,
            zoomed: false,
            last_output_at: None,
            last_seen_at: None,
            bell: false,
            scaled_zoom_owner: false,
            generated_group_name: None,
            lanes: HashMap::new(),
        };
        let order = |m: &Mux| m.tabs.iter().map(|t| t.focus).collect::<Vec<_>>();
        let active = |m: &Mux| m.tabs[m.active].focus;
        // (active tab, moved tab, delta, order after)
        for (on, moved, delta, after) in [
            (1, 3, -1, vec![1, 3, 2, 4]),
            (1, 2, 1, vec![1, 3, 2, 4]),
            (4, 1, 1, vec![2, 1, 3, 4]),
            (3, 2, 1, vec![1, 3, 2, 4]),
            (2, 3, -1, vec![1, 3, 2, 4]),
            // Wrapping past either end, as Move Tab Left/Right do.
            (2, 1, -1, vec![2, 3, 4, 1]),
            (3, 4, 1, vec![4, 1, 2, 3]),
        ] {
            let mut m = Mux::new();
            m.tabs.extend((1..=4).map(tab));
            m.active = (on - 1) as usize;
            assert!(
                m.nudge_tab((moved - 1) as usize, delta),
                "{on} {moved} {delta}"
            );
            assert_eq!(order(&m), after, "{on} {moved} {delta}");
            assert_eq!(active(&m), on, "the active tab stays active");
        }
        // The active tab itself moves with the focus, as the keys move it.
        let mut m = Mux::new();
        m.tabs.extend((1..=3).map(tab));
        m.active = 1;
        assert!(m.nudge_tab(1, 1));
        assert_eq!((order(&m), m.active), (vec![1, 3, 2], 2));
        assert!(!m.nudge_tab(7, 1), "no such tab");
        let mut single = Mux::new();
        single.tabs.push(tab(1));
        assert!(!single.nudge_tab(0, 1));
    }

    #[test]
    fn close_tab_at_keeps_active_valid() {
        // Build a 3-tab mux without spawning real terminals.
        let mut m = Mux::new();
        for id in 1..=3u64 {
            m.tabs.push(Tab {
                root: Node::Leaf(id),
                focus: id,
                title_override: None,
                zoomed: false,
                last_output_at: None,
                last_seen_at: None,
                bell: false,
                scaled_zoom_owner: false,
                generated_group_name: None,
                lanes: HashMap::new(),
            });
        }
        m.active = 2; // third tab
        // Close the first tab → active shifts left to stay on the same tab.
        assert!(!m.close_tab_at(0));
        assert_eq!(m.tabs.len(), 2);
        assert_eq!(m.active, 1);
        // Close the (now) last tab while it's active → clamps.
        m.active = 1;
        assert!(!m.close_tab_at(1));
        assert_eq!(m.active, 0);
        // Closing the final tab reports "empty".
        assert!(m.close_tab_at(0));
        assert!(m.tabs.is_empty());
    }

    /// The whole reason the `ask-before-closing` prompt names a tab by a pane
    /// instead of by an index: the prompt can sit on screen for as long as the
    /// user takes to answer, and a shell exiting in the meantime drops its tab
    /// and shifts every index after it down one. A remembered index would then
    /// resolve to somebody else's tab — confirming "close this tab" would close
    /// a different one.
    #[test]
    fn a_tab_anchor_outlives_the_tabs_being_renumbered() {
        let mut m = Mux::new();
        for id in 1..=3u64 {
            m.tabs.push(Tab {
                root: Node::Leaf(id),
                focus: id,
                title_override: None,
                zoomed: false,
                last_output_at: None,
                last_seen_at: None,
                bell: false,
                scaled_zoom_owner: false,
                generated_group_name: None,
                lanes: HashMap::new(),
            });
        }

        // Take an anchor on the third tab, the way the ✕ button does.
        let anchor = m.tab_anchor_panes(2);
        assert_eq!(anchor, vec![3], "the third tab's only pane");
        assert_eq!(m.tab_index_of_any_pane(&anchor), Some(2));

        // A shell exits in the first tab while the prompt is still up.
        assert!(!m.close_tab_at(0));
        // The raw index 2 is now out of bounds, but the anchor still finds the
        // tab the user actually pointed at.
        assert_eq!(
            m.tab_index_of_any_pane(&anchor),
            Some(1),
            "the anchored tab moved, it did not become a different tab"
        );

        // Now the anchored tab itself goes away before the answer arrives.
        assert!(!m.close_tab_at(1));
        assert_eq!(
            m.tab_index_of_any_pane(&anchor),
            None,
            "a tab that is already gone must resolve to nothing, never to a \
             surviving tab — pane ids are process-global and never reused, so \
             this cannot alias"
        );

        // Anchoring past the end is simply no tab.
        assert!(m.tab_anchor_panes(99).is_empty());
    }

    /// An `ask-before-closing` prompt names the pane it was raised for, and
    /// the answer must act on THAT pane.
    ///
    /// The prompt can sit on screen indefinitely. In that time the target's own
    /// shell can exit, which promotes a sibling into focus — so "close the
    /// focused pane" no longer means what it meant when the prompt went up.
    /// Confirming would then close the sibling, which can be a tmux or agent
    /// session the user never selected.
    #[test]
    fn a_confirmed_pane_close_acts_on_the_pane_it_was_raised_for() {
        let mut m = Mux::new();
        let mut root = Node::Leaf(10);
        assert!(root.split_leaf(10, 20, Dir::Horizontal));
        m.tabs.push(Tab {
            root,
            focus: 10,
            title_override: None,
            zoomed: false,
            last_output_at: None,
            last_seen_at: None,
            bell: false,
            scaled_zoom_owner: false,
            generated_group_name: None,
            lanes: HashMap::new(),
        });

        // The prompt was raised for pane 10; focus then moves to 20.
        m.tabs[0].focus = 20;
        assert_eq!(m.active_focus(), Some(20));

        // Re-focusing by id makes the confirmed close act on the original
        // target, not on whatever is focused now. The close must then take
        // pane 10, not its sibling. Asserting only the refocus would pass an
        // implementation that refocused 10 and closed 20.
        assert!(m.focus_pane(10), "the target is still present");
        assert_eq!(m.active_focus(), Some(10));
        assert!(!m.close_focused(), "the tab survives its sibling");
        assert!(
            !m.panes.contains_key(&10),
            "pane 10 — the prompt's target — is gone"
        );
        assert_eq!(
            m.active_focus(),
            Some(20),
            "and the sibling the user did NOT select is still here"
        );

        // A target that is already gone reports so, and the caller closes
        // nothing rather than falling back to the current focus.
        assert!(!m.focus_pane(999), "a vanished target must not resolve");
    }

    /// A split tab must be anchorable by any pane it holds, not just its first
    /// leaf — closing a pane inside the tab rewrites the tree and can change
    /// which leaf comes first.
    #[test]
    fn a_tab_anchor_resolves_from_any_pane_in_a_split() {
        let mut m = Mux::new();
        let mut root = Node::Leaf(10);
        assert!(root.split_leaf(10, 20, Dir::Horizontal));
        m.tabs.push(Tab {
            root,
            focus: 10,
            title_override: None,
            zoomed: false,
            last_output_at: None,
            last_seen_at: None,
            bell: false,
            scaled_zoom_owner: false,
            generated_group_name: None,
            lanes: HashMap::new(),
        });
        assert_eq!(m.tab_index_of_any_pane(&[10]), Some(0));
        assert_eq!(m.tab_index_of_any_pane(&[20]), Some(0), "the sibling too");
        assert_eq!(m.tab_index_of_any_pane(&[30]), None, "a pane in no tab");

        // Anchoring on the WHOLE tab lets the anchor find the tab after its
        // first pane is removed. A resolver that only checks `panes[0]`
        // passes every assertion above and fails here.
        let anchor = m.tab_anchor_panes(0);
        assert_eq!(anchor, vec![10, 20]);
        m.focus_pane(10);
        assert!(!m.close_focused(), "the tab survives");
        assert_eq!(
            m.tab_index_of_any_pane(&anchor),
            Some(0),
            "pane 20 still names the tab after pane 10 exited"
        );
        // The surviving pane is now the whole tab.
        assert_eq!(m.tab_anchor_panes(0), vec![20]);
    }

    #[test]
    fn close_focused_promotes_sibling_in_two_pane_split() {
        // `Ctrl+Shift+E` then `Ctrl+Shift+W` must close one pane, not the tab.
        // `Node::remove_leaf` returns `Err(None)` when the focused leaf was
        // the only one (close the tab) and `Err(Some(sibling))` when it had a
        // sibling (promote it). A `match Err(_)` that conflates them closes
        // the whole tab. Pin the contract here.
        let mut m = Mux::new();
        let mut root = Node::Leaf(10);
        assert!(root.split_leaf(10, 20, Dir::Horizontal));
        m.tabs.push(Tab {
            root,
            focus: 10,
            zoomed: false,
            last_output_at: None,
            last_seen_at: None,
            bell: false,
            title_override: None,
            scaled_zoom_owner: false,
            generated_group_name: None,
            lanes: HashMap::new(),
        });
        m.active = 0;
        // Close the focused (left) pane → tab survives with the right
        // pane promoted to root.
        assert!(!m.close_focused(), "tab should NOT be reported empty");
        assert_eq!(m.tabs.len(), 1, "tab should still exist");
        assert_eq!(m.active, 0);
        assert!(
            matches!(m.tabs[0].root, Node::Leaf(20)),
            "sibling (id=20) should be the new root after closing the focused leaf"
        );
        assert_eq!(
            m.tabs[0].focus, 20,
            "focus should move to the promoted sibling, not linger on the closed leaf"
        );
        // Closing the now-last pane drains the tab.
        assert!(m.close_focused(), "last-pane close should report empty");
        assert!(m.tabs.is_empty());
    }

    /// Closing a pane deep in a nested split moves focus to its nearest
    /// neighbor, not back to the leftmost (first focused) pane.
    ///
    /// Tree:
    ///
    ///     Split{Horiz,
    ///         a: Leaf(10),
    ///         b: Split{Vert,
    ///             a: Leaf(20),
    ///             b: Split{Horiz,
    ///                 a: Leaf(30),
    ///                 b: Leaf(40)}}}
    ///
    /// Closing the focused Leaf(40) must focus Leaf(30), the neighbor that
    /// takes 40's slot in the deepest split, not `tab.root.first_leaf()` (10,
    /// the leftmost of the WHOLE tree).
    #[test]
    fn close_focused_picks_nearest_neighbor_not_leftmost_root() {
        let mut m = Mux::new();
        // Build the 4-leaf nested tree by hand. The full `Mux::split` flow
        // would spawn real panes and PTYs.
        let root = Node::Split {
            dir: Dir::Horizontal,
            ratio: 0.5,
            a: Box::new(Node::Leaf(10)),
            b: Box::new(Node::Split {
                dir: Dir::Vertical,
                ratio: 0.5,
                a: Box::new(Node::Leaf(20)),
                b: Box::new(Node::Split {
                    dir: Dir::Horizontal,
                    ratio: 0.5,
                    a: Box::new(Node::Leaf(30)),
                    b: Box::new(Node::Leaf(40)),
                }),
            }),
        };
        m.tabs.push(Tab {
            root,
            focus: 40,
            zoomed: false,
            last_output_at: None,
            last_seen_at: None,
            bell: false,
            title_override: None,
            scaled_zoom_owner: false,
            generated_group_name: None,
            lanes: HashMap::new(),
        });
        m.active = 0;
        assert!(!m.close_focused(), "tab still has 3 panes after closing 40");
        assert_eq!(
            m.tabs[0].focus, 30,
            "focus must move to the *nearest neighbor* (30), not jump back \
             to the leftmost-leaf-of-the-tab (10) — that's the \
             focus-jumped-to-leftmost-leaf bug"
        );
    }

    /// `exit-action = hold` survival. `is_reapable` keeps a held pane after its
    /// drained exit event until it is explicitly closed, so Hold does not act
    /// like Close.
    #[test]
    fn is_reapable_waits_for_the_drained_exit_event_and_honors_hold() {
        use super::is_reapable;
        // Live pane (no drained exit event) — never reaped.
        assert!(!is_reapable(false, false, false));
        // Default (Close): drained exit observed, not held -> reaped.
        assert!(is_reapable(false, false, true));
        // Hold: exit observed but held -> NOT reaped.
        assert!(!is_reapable(false, true, true));
        // Explicit close (ClosePane / Restart set `closed`) always reaps, even
        // a held pane — so the user can still dismiss a held dead shell.
        assert!(is_reapable(true, true, true));
        assert!(is_reapable(true, false, false));
    }

    #[test]
    fn reap_never_consumes_child_status_ahead_of_the_pty_exit_event() {
        let source = production_source();
        let body = source
            .split("pub fn reap(&mut self) -> ReapOutcome {")
            .nth(1)
            .and_then(|rest| rest.split("\n    pub(crate) fn reap_tabs").next())
            .expect("Mux::reap body");
        assert!(
            body.contains("p.exit_observed") && !body.contains("child_exited()"),
            "Mux::reap must wait for the drained PTY exit event instead of \
             consuming process status before final output and exit policy"
        );
    }

    #[test]
    fn interactive_panes_opt_into_direct_child_observation() {
        assert!(
            production_source().contains("observe_child_exit: true"),
            "only the windowed pane constructor should request the independent child-exit edge"
        );
    }

    #[test]
    fn held_panes_retry_status_collection_only_after_ordered_exit() {
        let source = production_source();
        let body = source
            .split("pub fn poll_held_child_statuses(&mut self) -> bool {")
            .nth(1)
            .and_then(|rest| rest.split("\n    pub(crate) fn reap_tabs").next())
            .expect("held-child status poll body");
        assert!(
            body.contains("pane.held && pane.exit_observed && !pane.held_child_reaped")
                && body.contains("pane.exit_code = pane.term.child_exit_code();")
                && body.contains("pane.held_child_reaped = pane.exit_code.is_some();"),
            "Hold must collect a status that lagged PTY EOF, but only after the ordered exit event"
        );
    }

    /// When the focused pane's PTY dies (`exit` or a crash), `reap_tabs` moves
    /// focus to its immediate neighbor, not the leftmost leaf of the whole tab.
    ///
    /// Same 4-leaf tree as
    /// `close_focused_picks_nearest_neighbor_not_leftmost_root`. Reaping the
    /// focused leaf 40 must focus 30, not 10.
    #[test]
    fn reap_tabs_promotes_neighbor_when_focused_pane_dies() {
        let mut tabs = vec![Tab {
            root: Node::Split {
                dir: Dir::Horizontal,
                ratio: 0.5,
                a: Box::new(Node::Leaf(10)),
                b: Box::new(Node::Split {
                    dir: Dir::Vertical,
                    ratio: 0.5,
                    a: Box::new(Node::Leaf(20)),
                    b: Box::new(Node::Split {
                        dir: Dir::Horizontal,
                        ratio: 0.5,
                        a: Box::new(Node::Leaf(30)),
                        b: Box::new(Node::Leaf(40)),
                    }),
                }),
            },
            focus: 40,
            zoomed: false,
            last_output_at: None,
            last_seen_at: None,
            bell: false,
            title_override: None,
            scaled_zoom_owner: false,
            generated_group_name: None,
            lanes: HashMap::new(),
        }];
        let mut active = 0;
        // Pane 40's PTY exits → reap it.
        Mux::reap_tabs(&mut tabs, &mut active, &[40]);
        assert_eq!(tabs.len(), 1, "tab survives with 3 panes");
        assert_eq!(
            tabs[0].focus, 30,
            "focus must move to the *nearest neighbor* (30), not jump back \
             to the leftmost-leaf-of-the-tab (10) — that's the \
             focus-jumped-to-leftmost-leaf bug"
        );
    }

    /// When one pane of a 2-pane tab exits, `reap_tabs` keeps the tab with the
    /// surviving pane as its root.
    ///
    /// `remove_leaf` returns `Err(Some(surviving_sibling))` here (the dying
    /// leaf was a direct child of root), not `Err(None)` (the tab is empty).
    /// An `Err(_) => tabs.remove(ti)` arm conflates them and deletes the WHOLE
    /// tab, so `exit` in either pane loses both. Reachable in production after
    /// `Mux::reap` consumes the pane's drained PTY exit event.
    #[test]
    fn reap_tabs_preserves_tab_when_2_pane_split_has_one_pane_exit() {
        let mut tabs = vec![Tab {
            root: Node::Split {
                dir: Dir::Horizontal,
                ratio: 0.5,
                a: Box::new(Node::Leaf(10)),
                b: Box::new(Node::Leaf(20)),
            },
            focus: 10,
            zoomed: false,
            last_output_at: None,
            last_seen_at: None,
            bell: false,
            title_override: None,
            scaled_zoom_owner: false,
            generated_group_name: None,
            lanes: HashMap::new(),
        }];
        let mut active = 0;
        // Pane 20's PTY exits. The tab survives with its root collapsed to
        // Leaf(10).
        Mux::reap_tabs(&mut tabs, &mut active, &[20]);
        assert_eq!(
            tabs.len(),
            1,
            "tab must survive a 2-pane sibling promotion (pre-fix this \
             was 0 — `Err(_) => tabs.remove(ti)` ate the surviving pane)"
        );
        assert!(matches!(tabs[0].root, Node::Leaf(10)));
        assert_eq!(tabs[0].focus, 10);
    }

    /// Negative case: if the dying pane is NOT the focused one, focus stays
    /// put. The `contains(focus)` guard covers this; the test catches neighbor
    /// capture in `reap_tabs` firing for an unfocused pane.
    #[test]
    fn reap_tabs_keeps_focus_when_dying_pane_is_not_focused() {
        let mut tabs = vec![Tab {
            root: Node::Split {
                dir: Dir::Horizontal,
                ratio: 0.5,
                a: Box::new(Node::Leaf(10)),
                b: Box::new(Node::Leaf(20)),
            },
            // Focus is on 10; pane 20's PTY dies.
            focus: 10,
            zoomed: false,
            last_output_at: None,
            last_seen_at: None,
            bell: false,
            title_override: None,
            scaled_zoom_owner: false,
            generated_group_name: None,
            lanes: HashMap::new(),
        }];
        let mut active = 0;
        Mux::reap_tabs(&mut tabs, &mut active, &[20]);
        assert_eq!(
            tabs[0].focus, 10,
            "focus on 10 must survive — pane 20's death shouldn't move focus"
        );
    }

    /// `neighbor_of` picks the pane that takes focus when `close_focused` or
    /// `reap_tabs` removes the focused leaf. This pins its contract directly.
    #[test]
    fn node_neighbor_of_finds_sibling_subtree_first_leaf() {
        // Same shape as the close-focused repro above.
        let root = Node::Split {
            dir: Dir::Horizontal,
            ratio: 0.5,
            a: Box::new(Node::Leaf(10)),
            b: Box::new(Node::Split {
                dir: Dir::Vertical,
                ratio: 0.5,
                a: Box::new(Node::Leaf(20)),
                b: Box::new(Node::Split {
                    dir: Dir::Horizontal,
                    ratio: 0.5,
                    a: Box::new(Node::Leaf(30)),
                    b: Box::new(Node::Leaf(40)),
                }),
            }),
        };
        // Neighbor of the deepest right leaf is its split-mate (30).
        assert_eq!(root.neighbor_of(40), Some(30));
        // Neighbor of 30 is 40 (the other side of the deepest split).
        assert_eq!(root.neighbor_of(30), Some(40));
        // Neighbor of 20 is the first leaf of its sibling subtree
        // (Split{30, 40}) → 30.
        assert_eq!(root.neighbor_of(20), Some(30));
        // Neighbor of 10 is the first leaf of its sibling subtree
        // (the deeper Split) → 20.
        assert_eq!(root.neighbor_of(10), Some(20));
        // Leaf id not in the tree → None.
        assert_eq!(root.neighbor_of(999), None);
        // Single-leaf tree → no neighbor.
        let lonely = Node::Leaf(1);
        assert_eq!(lonely.neighbor_of(1), None);
    }

    #[test]
    fn classify_tab_activity_picks_the_right_indicator() {
        use std::time::{Duration, Instant};
        let base = Instant::now();
        let earlier = base;
        let now = base + Duration::from_secs(5);
        let later = base + Duration::from_secs(10);
        // Default 10 s silence threshold matches the config default;
        // the existing transitions still fire under it.
        let silence = Duration::from_secs(10);

        // Active tab → Normal regardless of output and the background-tab
        // latch. The focused-tab accent + window-title already telegraph
        // "you're here" so a dot for output would be redundant.
        assert_eq!(
            classify_tab_activity(true, true, false, Some(later), Some(earlier), now, silence),
            TabActivity::Normal
        );
        assert_eq!(
            classify_tab_activity(true, false, false, Some(later), Some(earlier), now, silence),
            TabActivity::Normal
        );
        // ...except for a bell in its focused pane the user has not answered:
        // the flash alone is gone before anyone sees it.
        for (bell, output) in [(false, None), (true, Some(later))] {
            assert_eq!(
                classify_tab_activity(true, bell, true, output, Some(earlier), now, silence),
                TabActivity::Bell
            );
        }
        // The focused-pane mark never applies to a background tab, whose own
        // latch decides.
        assert_eq!(
            classify_tab_activity(false, false, true, None, None, now, silence),
            TabActivity::Normal
        );

        // Inactive tab + bell → Bell, regardless of output state.
        // Bell is the stronger signal (the focused program explicitly
        // asked for attention) so it wins over plain output activity.
        assert_eq!(
            classify_tab_activity(false, true, false, None, None, now, silence),
            TabActivity::Bell
        );
        assert_eq!(
            classify_tab_activity(false, true, false, Some(later), Some(earlier), now, silence),
            TabActivity::Bell
        );

        // Inactive tab + output after last-seen → Output (fresh, hasn't
        // exceeded silence threshold yet).
        assert_eq!(
            classify_tab_activity(
                false,
                false,
                false,
                Some(later),
                Some(earlier),
                now,
                silence
            ),
            TabActivity::Output
        );

        // Inactive tab + output BEFORE the user last looked → Normal.
        // The user already saw this output; no need to nudge again.
        assert_eq!(
            classify_tab_activity(
                false,
                false,
                false,
                Some(earlier),
                Some(later),
                now,
                silence
            ),
            TabActivity::Normal
        );

        // First-output edge: no last_seen_at yet → Output (the user
        // has never been on this tab and something happened on it).
        assert_eq!(
            classify_tab_activity(false, false, false, Some(later), None, now, silence),
            TabActivity::Output
        );

        // No activity recorded at all → Normal.
        assert_eq!(
            classify_tab_activity(false, false, false, None, None, now, silence),
            TabActivity::Normal
        );
        assert_eq!(
            classify_tab_activity(false, false, false, None, Some(earlier), now, silence),
            TabActivity::Normal
        );
    }

    #[test]
    fn classify_tab_activity_transitions_to_silent_after_threshold() {
        // Output → Silent transition once the last unseen
        // output is older than the silence threshold. The test fakes
        // a clock by passing `now` explicitly — same trick the
        // primary classifier test uses, keeping the function pure.
        use std::time::{Duration, Instant};
        let base = Instant::now();
        let silence = Duration::from_secs(10);
        // Tab last looked at 60 s ago; output arrived at 30 s ago
        // (so unseen — output > seen).
        let last_seen = base;
        let last_out = base + Duration::from_secs(30);
        // Just-after-output: 5 s elapsed since output, below the 10 s
        // threshold → Output.
        let now_fresh = last_out + Duration::from_secs(5);
        assert_eq!(
            classify_tab_activity(
                false,
                false,
                false,
                Some(last_out),
                Some(last_seen),
                now_fresh,
                silence
            ),
            TabActivity::Output,
            "5 s after output should still be Output (threshold = 10 s)"
        );
        // Exactly at threshold: 10 s elapsed → Silent (the `>=` arm).
        let now_at_threshold = last_out + silence;
        assert_eq!(
            classify_tab_activity(
                false,
                false,
                false,
                Some(last_out),
                Some(last_seen),
                now_at_threshold,
                silence
            ),
            TabActivity::Silent,
            "elapsed = threshold should be Silent (inclusive boundary)"
        );
        // Well past threshold: 30 s elapsed → Silent.
        let now_late = last_out + Duration::from_secs(30);
        assert_eq!(
            classify_tab_activity(
                false,
                false,
                false,
                Some(last_out),
                Some(last_seen),
                now_late,
                silence
            ),
            TabActivity::Silent
        );
        // Bell still beats Silent — explicit attention wins over
        // implicit "things stopped" signal.
        assert_eq!(
            classify_tab_activity(
                false,
                true,
                false,
                Some(last_out),
                Some(last_seen),
                now_late,
                silence
            ),
            TabActivity::Bell
        );
        // Backward clock (now < last_out — should only happen with a
        // bug or clock-skew adjustment between calls): treat as fresh
        // Output rather than triggering Silent on a saturating-zero
        // duration.
        let now_before = base + Duration::from_secs(29);
        assert_eq!(
            classify_tab_activity(
                false,
                false,
                false,
                Some(last_out),
                Some(last_seen),
                now_before,
                silence
            ),
            TabActivity::Output,
            "backward clock should NOT trigger Silent"
        );
    }

    #[test]
    fn closed_wsl_tabs_restore_the_reported_linux_directory() {
        let snap = ClosedTab::capture(
            0,
            vec!["wsl.exe".into(), "-d".into(), "Ubuntu".into()],
            Some("/home/kettle-undo-close-regression/project".into()),
            None,
        );
        let (argv, cwd) = snap.launch();
        assert_eq!(
            argv,
            [
                "wsl.exe",
                "--cd",
                "/home/kettle-undo-close-regression/project",
                "-d",
                "Ubuntu"
            ],
            "undo close must restore WSL cwd through its launcher"
        );
        assert_eq!(cwd, None);
    }

    #[test]
    fn undo_close_tab_preserves_snapshot_on_spawn_failure() {
        let root = tempfile::tempdir().expect("temp dir");
        let argv = vec![root.path().join("missing-shell").display().to_string()];
        let cwd = Some(root.path().display().to_string());
        let mut mux = Mux::new();
        for original_index in 0..2 {
            mux.closed_tabs.push_back(ClosedTab {
                original_index,
                argv: argv.clone(),
                cwd: cwd.clone(),
                reconnect_launch: None,
            });
        }
        let cfg = Config {
            shell_integration: false,
            login_shell: false,
            ..Config::default()
        };
        for _ in 0..2 {
            let result = mux.undo_close_tab_geometry(
                &cfg,
                PtyGeometry::from_cell_size(80, 24, 8, 16),
                Arc::new(|| {}),
            );
            assert!(result.is_err());
            assert_eq!(mux.closed_tabs.len(), 2);
            let snap = mux.closed_tabs.back().expect("latest snapshot retained");
            assert_eq!(snap.original_index, 1);
            assert_eq!(snap.argv, argv);
            assert_eq!(snap.cwd, cwd);
            assert!(mux.tabs.is_empty());
            assert!(mux.panes.is_empty());
        }
    }

    #[cfg(unix)]
    #[test]
    fn closed_tab_ring_bounded_and_lifo() {
        let cfg = Config {
            shell_integration: false,
            login_shell: false,
            ..Config::default()
        };
        let geometry = PtyGeometry::from_cell_size(80, 24, 8, 16);
        let mut mux = Mux::new();
        for i in 0..(CLOSED_TAB_RING_CAP + 3) {
            let argv = vec![
                "/bin/sh".into(),
                "-c".into(),
                "exit 0".into(),
                i.to_string(),
            ];
            mux.new_tab_with_geometry(&cfg, geometry, Arc::new(|| {}), &argv, None)
                .unwrap();
            assert!(mux.close_tab_at(0));
        }
        assert_eq!(mux.closed_tabs.len(), CLOSED_TAB_RING_CAP);
        assert_eq!(mux.closed_tabs.front().unwrap().argv[3], "3");
        for expected in (3..CLOSED_TAB_RING_CAP + 3).rev() {
            assert!(
                mux.undo_close_tab_geometry(&cfg, geometry, Arc::new(|| {}))
                    .unwrap()
            );
            assert_eq!(
                mux.panes[&mux.active_focus().unwrap()].argv[3],
                expected.to_string()
            );
            assert_eq!(
                mux.panes.len(),
                1,
                "history fixture must not accumulate live PTY-owning panes"
            );
            assert_eq!(mux.tabs.len(), 1);
            // Drop panes without adding the restored snapshot back to the ring.
            assert!(mux.close_window());
            assert!(mux.panes.is_empty());
            assert!(mux.tabs.is_empty());
            assert_eq!(mux.closed_tabs.len(), expected - 3);
        }
        assert!(
            !mux.undo_close_tab_geometry(&cfg, geometry, Arc::new(|| {}))
                .unwrap()
        );
        mux.kill_children();
    }

    #[test]
    fn reap_tabs_keeps_active_pointed_at_the_same_tab() {
        // `active` must keep pointing at the same tab when a tab BEFORE it
        // dies, not only clamp when the last tab goes. Each scenario builds a
        // fresh `tabs` Vec of single-leaf tabs, calls `reap_tabs` with the
        // dead set, and asserts which leaf id `active` now indexes.
        fn tab(id: u64) -> Tab {
            Tab {
                root: Node::Leaf(id),
                focus: id,
                title_override: None,
                zoomed: false,
                last_output_at: None,
                last_seen_at: None,
                bell: false,
                scaled_zoom_owner: false,
                generated_group_name: None,
                lanes: HashMap::new(),
            }
        }
        // Scenario 1: focused on the middle tab (B); the leftmost tab (A)
        // dies. `active` decrements to 0 so it still points at B, not C.
        let mut tabs = vec![tab(1), tab(2), tab(3)];
        let mut active = 1; // B
        Mux::reap_tabs(&mut tabs, &mut active, &[1]); // A dies
        assert_eq!(tabs.len(), 2);
        match tabs[active].root {
            Node::Leaf(id) => assert_eq!(id, 2, "still focused on B"),
            _ => panic!("expected leaf"),
        }
        // Scenario 2: focused on the rightmost (C); leftmost (A) dies.
        // `active` decrements 2 -> 1, still C.
        let mut tabs = vec![tab(1), tab(2), tab(3)];
        let mut active = 2;
        Mux::reap_tabs(&mut tabs, &mut active, &[1]);
        match tabs[active].root {
            Node::Leaf(id) => assert_eq!(id, 3, "still focused on C"),
            _ => panic!("expected leaf"),
        }
        // Scenario 3: the active tab itself dies. Focus should fall
        // on its right neighbor (matches every modern terminal's
        // close-current-tab behavior).
        let mut tabs = vec![tab(1), tab(2), tab(3)];
        let mut active = 1; // B
        Mux::reap_tabs(&mut tabs, &mut active, &[2]); // B dies
        assert_eq!(tabs.len(), 2);
        match tabs[active].root {
            Node::Leaf(id) => assert_eq!(id, 3, "active falls on right neighbor"),
            _ => panic!("expected leaf"),
        }
        // Scenario 4: active is the LAST tab and dies. The trailing clamp
        // brings active back to the new last tab.
        let mut tabs = vec![tab(1), tab(2), tab(3)];
        let mut active = 2;
        Mux::reap_tabs(&mut tabs, &mut active, &[3]);
        match tabs[active].root {
            Node::Leaf(id) => assert_eq!(id, 2, "active clamped to new last"),
            _ => panic!("expected leaf"),
        }
        // Scenario 5: multiple dead. focused on C (index 2); A and B
        // both die.
        let mut tabs = vec![tab(1), tab(2), tab(3), tab(4)];
        let mut active = 2; // C
        Mux::reap_tabs(&mut tabs, &mut active, &[1, 2]); // A + B die
        match tabs[active].root {
            Node::Leaf(id) => assert_eq!(id, 3, "still focused on C"),
            _ => panic!("expected leaf"),
        }
    }

    #[test]
    fn close_window_drops_every_tab_and_pane() {
        // close_window is *not* an alias for close_tab.
        // Build a multi-tab, multi-pane mux and verify everything is
        // gone after close_window, including the active index reset.
        let mut m = Mux::new();
        for id in 1..=3u64 {
            // Each tab is a 2-pane split so we also confirm both
            // panes-per-tab get reaped (not just the focused leaf).
            let mut root = Node::Leaf(id * 10);
            root.split_leaf(id * 10, id * 10 + 1, Dir::Horizontal);
            m.tabs.push(Tab {
                root,
                focus: id * 10,
                title_override: None,
                zoomed: false,
                last_output_at: None,
                last_seen_at: None,
                bell: false,
                scaled_zoom_owner: false,
                generated_group_name: None,
                lanes: HashMap::new(),
            });
        }
        m.active = 1;
        // Sanity: pre-state has tabs (panes map is empty in this test
        // because we didn't spawn real Pane records — we only need to
        // observe the tab + active-index reset).
        assert_eq!(m.tabs.len(), 3);
        assert_eq!(m.active, 1);

        let empty = m.close_window();
        assert!(empty, "close_window always reports the mux empty");
        assert!(m.tabs.is_empty(), "all tabs gone");
        assert!(m.panes.is_empty(), "all panes gone");
        assert_eq!(m.active, 0, "active reset to 0");
    }

    #[test]
    fn skewed_live_split_tree_round_trips_at_the_session_depth_limit() {
        let mut tab = Tab {
            root: Node::Leaf(1),
            focus: 1,
            zoomed: false,
            last_output_at: None,
            last_seen_at: None,
            bell: false,
            title_override: None,
            scaled_zoom_owner: false,
            generated_group_name: None,
            lanes: HashMap::new(),
        };
        for id in 2..=60 {
            assert!(insert_split(&mut tab, id, Dir::Horizontal, false));
        }
        let mux = Mux::new();
        let saved = crate::session::STab {
            root: mux.snap(&tab.root),
            focus: 59,
            title_override: None,
            zoomed: false,
        };
        let session = crate::session::Session {
            tabs: vec![saved.clone()],
            active: 0,
            theme: None,
            windows: vec![crate::session::SWindow {
                tabs: vec![saved],
                generated_window_group: None,
                active: 0,
                geometry: None,
            }],
        };
        let directory = kettle_test_support::private_tempdir("kettle-split-depth-");
        let path = directory.path().join("session.json");
        crate::session::save_to_path(&session, &path).unwrap();
        assert!(
            crate::session::load_from_path(&path).is_some(),
            "the deepest supported skewed tree must load"
        );
        assert!(
            !insert_split(&mut tab, 61, Dir::Horizontal, false),
            "one more split must be refused before making an unloadable session"
        );
        assert_eq!(tab.focus, 60, "refusal must preserve focus and tree");
    }

    #[test]
    fn insert_split_exits_zoom_and_focuses_new_pane() {
        // Splitting a zoomed single-leaf tab should produce a 2-leaf tab,
        // focus the new pane, and exit zoom so the user sees both halves,
        // matching tmux / WezTerm. Staying zoomed would hide the old half.
        let mut tab = Tab {
            root: Node::Leaf(1),
            focus: 1,
            zoomed: true, // already zoomed before the split
            last_output_at: None,
            last_seen_at: None,
            bell: false,
            title_override: None,
            scaled_zoom_owner: false,
            generated_group_name: None,
            lanes: HashMap::new(),
        };
        super::insert_split(&mut tab, 2, Dir::Horizontal, false);
        assert_eq!(tab.focus, 2, "focus moves to the new pane");
        assert!(!tab.zoomed, "zoom is exited so both halves render");
        // Tree now contains both leaves.
        let mut rects = Vec::new();
        tab.root.layout((0.0, 0.0, 100.0, 50.0), &mut rects);
        assert_eq!(rects.len(), 2, "split produced two leaves");

        // Unzoomed → unzoomed (no-op on the zoom flag).
        let mut tab = Tab {
            root: Node::Leaf(1),
            focus: 1,
            zoomed: false,
            last_output_at: None,
            last_seen_at: None,
            bell: false,
            title_override: None,
            scaled_zoom_owner: false,
            generated_group_name: None,
            lanes: HashMap::new(),
        };
        super::insert_split(&mut tab, 2, Dir::Vertical, false);
        assert!(!tab.zoomed);
        assert_eq!(tab.focus, 2);
    }

    /// Split Left and Split Up put the new pane before the focused one, left
    /// or above, and focus it. Split Right and Split Down put it after.
    #[test]
    fn insert_split_places_the_new_pane_on_the_requested_side() {
        for (dir, new_first, order) in [
            (Dir::Horizontal, false, [1, 2]),
            (Dir::Horizontal, true, [2, 1]),
            (Dir::Vertical, false, [1, 2]),
            (Dir::Vertical, true, [2, 1]),
        ] {
            let mut tab = Tab {
                root: Node::Leaf(1),
                focus: 1,
                zoomed: false,
                last_output_at: None,
                last_seen_at: None,
                bell: false,
                title_override: None,
                scaled_zoom_owner: false,
                generated_group_name: None,
                lanes: HashMap::new(),
            };
            assert!(super::insert_split(&mut tab, 2, dir, new_first));
            assert_eq!(tab.focus, 2);
            let mut rects = Vec::new();
            tab.root.layout((0.0, 0.0, 100.0, 50.0), &mut rects);
            let ids: Vec<u64> = rects.iter().map(|(id, _)| *id).collect();
            assert_eq!(ids, order, "{dir:?} new_first={new_first}");
            let (_, (x, y, _, _)) = rects[0];
            assert_eq!((x, y), (0.0, 0.0), "the first leaf is the left or top one");
        }
    }

    /// The stale-focus retry. When `tab.focus` points at a leaf NOT in the
    /// tree (a focus-desync), `split_leaf` no-ops on the stale id.
    /// `insert_split` must repair focus to `first_leaf()`, retry, graft the new
    /// pane, and return true. A silent no-op would orphan the just-spawned pane
    /// and leak its PTY.
    #[test]
    fn insert_split_repairs_stale_focus_and_grafts() {
        let mut tab = Tab {
            root: Node::Leaf(1),
            focus: 99, // stale: not a leaf in the tree
            zoomed: true,
            last_output_at: None,
            last_seen_at: None,
            bell: false,
            title_override: None,
            scaled_zoom_owner: false,
            generated_group_name: None,
            lanes: HashMap::new(),
        };
        assert!(
            super::insert_split(&mut tab, 2, Dir::Horizontal, false),
            "stale focus must be repaired + the split grafted (returns true)"
        );
        assert_eq!(tab.focus, 2, "focus moves to the newly-grafted pane");
        assert!(!tab.zoomed, "zoom exited");
        let mut rects = Vec::new();
        tab.root.layout((0.0, 0.0, 100.0, 50.0), &mut rects);
        let ids: Vec<u64> = rects.iter().map(|(id, _)| *id).collect();
        assert!(
            ids.contains(&1) && ids.contains(&2),
            "both leaves present: {ids:?}"
        );
    }

    /// Drift guard: every split caller that may graft a freshly spawned pane
    /// must reap it (`self.panes.remove(&new_id)`) if the graft fails, instead
    /// of leaking the PTY and child. A new graft site without a reap changes
    /// the counts and fails this guard.
    #[test]
    fn split_callers_reap_orphaned_pane_on_graft_failure() {
        // Count production code only, since this test's own literals would
        // otherwise count as sites.
        let src = production_source();
        let grafts = src.matches("insert_split(tab, new_id, dir, ").count();
        let reaps = src.matches("self.panes.remove(&new_id)").count();
        assert!(grafts >= 1, "graft sites not found: {grafts}");
        assert_eq!(reaps, grafts, "every graft site needs its own reap");
    }

    #[test]
    fn zoom_collapses_layout_to_focused_pane() {
        let mut m = Mux::new();
        let mut root = Node::Leaf(1);
        root.split_leaf(1, 2, Dir::Horizontal);
        m.tabs.push(Tab {
            root,
            focus: 2,
            zoomed: false,
            last_output_at: None,
            last_seen_at: None,
            bell: false,
            title_override: None,
            scaled_zoom_owner: false,
            generated_group_name: None,
            lanes: HashMap::new(),
        });
        m.active = 0;
        assert_eq!(m.leaves(0, (0.0, 0.0, 100.0, 50.0)).len(), 2);
        m.toggle_zoom();
        let z = m.leaves(0, (0.0, 0.0, 100.0, 50.0));
        assert_eq!(z.len(), 1);
        assert_eq!(z[0], (2, (0.0, 0.0, 100.0, 50.0)));
        m.toggle_zoom();
        assert_eq!(m.leaves(0, (0.0, 0.0, 100.0, 50.0)).len(), 2);
    }

    /// Resizing while zoomed leaves the hidden split alone, so unzooming shows
    /// the layout the user last saw; unzoomed, the same call still resizes.
    #[test]
    fn resize_is_a_no_op_while_zoomed() {
        let mut m = Mux::new();
        let mut root = Node::Leaf(1);
        root.split_leaf(1, 2, Dir::Horizontal);
        m.tabs.push(Tab {
            root,
            focus: 2,
            zoomed: false,
            last_output_at: None,
            last_seen_at: None,
            bell: false,
            title_override: None,
            scaled_zoom_owner: false,
            generated_group_name: None,
            lanes: HashMap::new(),
        });
        m.active = 0;
        let area = (0.0, 0.0, 100.0, 50.0);
        let before = m.leaves(0, area);

        m.toggle_zoom();
        m.resize_focus(Dir::Horizontal, -0.2);
        m.toggle_zoom();
        assert_eq!(m.leaves(0, area), before, "zoomed resize moved the split");

        m.resize_focus(Dir::Horizontal, -0.2);
        assert_ne!(m.leaves(0, area), before, "unzoomed resize must still work");
    }

    #[test]
    fn serialize_tab_handles_out_of_range_idx() {
        // Drift guard. Out-of-range index returns
        // None without panic.
        let m = Mux::new();
        assert!(m.serialize_tab(0).is_none());
        assert!(m.serialize_tab(99).is_none());
    }

    #[test]
    fn mux_new_starts_with_broadcast_off() {
        // Drift guard. A fresh Mux MUST start with broadcast disabled.
        // Seeding it from `broadcast_default = group` (the default) would make
        // every window mirror input typed in one pane across all panes in the
        // active tab.
        let m = Mux::new();
        assert!(
            !m.is_broadcast_on(),
            "Mux::new must start with broadcast disabled; \
             enabling at startup mirrors keystrokes across panes \
             without the user opting in"
        );
        assert_eq!(m.broadcast, BroadcastScope::Off);
    }

    #[test]
    fn extract_and_insert_tab_roundtrip() {
        // Drift guard. extract_tab → insert_tab
        // reproduces the same tab + the active idx tracks
        // correctly across the operation.
        let mut m = Mux::new();
        let mk = |id: u64| Tab {
            root: Node::Leaf(id),
            focus: id,
            title_override: None,
            zoomed: false,
            last_output_at: None,
            last_seen_at: None,
            bell: false,
            scaled_zoom_owner: false,
            generated_group_name: None,
            lanes: HashMap::new(),
        };
        m.tabs.push(mk(1));
        m.tabs.push(mk(2));
        m.tabs.push(mk(3));
        m.active = 2; // focus on tab 3.
        let extracted = m.extract_tab(1).expect("extract 1");
        // Tab 2 removed; remaining tabs are [1, 3].
        assert_eq!(m.tabs.len(), 2);
        // active=2 was past the removed idx; clamped to 1.
        assert_eq!(m.active, 1);
        // Insert the extracted tab back at the head.
        m.insert_tab(0, extracted);
        // Tabs are now [2, 1, 3]; active=0 (insert_tab sets
        // active to the new position so the moved tab is focused).
        assert_eq!(m.tabs.len(), 3);
        assert_eq!(m.active, 0);
        // Out-of-range extract returns None.
        assert!(m.extract_tab(99).is_none());
        // Out-of-range insert clamps to end.
        m.insert_tab(99, mk(4));
        assert_eq!(m.tabs.len(), 4);
        assert_eq!(m.active, 3);
    }

    #[test]
    fn detach_attach_tab_moves_between_muxes() {
        // Multi-window drift guard: detach_tab -> attach_tab moves a tab
        // from one Mux to another with the same index semantics as the
        // extract/insert pair it composes, does NOT snapshot to closed_tabs
        // (the tab is moving, not closing), and the source's active index
        // stays valid.
        let mk = |id: u64| Tab {
            root: Node::Leaf(id),
            focus: id,
            title_override: None,
            zoomed: false,
            last_output_at: None,
            last_seen_at: None,
            bell: false,
            scaled_zoom_owner: false,
            generated_group_name: None,
            lanes: HashMap::new(),
        };
        let mut src = Mux::new();
        src.tabs.push(mk(101));
        src.tabs.push(mk(102));
        src.tabs.push(mk(103));
        src.active = 1; // detach the active tab itself
        let dt = src.detach_tab(1).expect("detach");
        assert_eq!(dt.tab.focus, 102);
        // Panes vec is empty here (no real PTYs in this fixture). The
        // live-move e2e exercises the pane transfer itself.
        assert!(dt.panes.is_empty());
        assert_eq!(src.tabs.len(), 2);
        // Removing the active tab keeps focus position (right neighbor
        // slides in), clamped — extract_tab semantics.
        assert_eq!(src.active, 1);
        assert!(
            src.closed_tabs.is_empty(),
            "a moved tab must not appear in the undo-close ring"
        );

        let mut dst = Mux::new();
        dst.tabs.push(mk(201));
        let at = dst.attach_tab(dt, None);
        assert_eq!(at, 1, "None appends");
        assert_eq!(dst.tabs.len(), 2);
        assert_eq!(dst.active, 1, "the attached tab becomes active");
        assert_eq!(dst.tabs[1].focus, 102);

        // Out-of-range detach is None; attach at an oversized index clamps.
        assert!(src.detach_tab(99).is_none());
        let dt2 = src.detach_tab(0).expect("detach head");
        let at2 = dst.attach_tab(dt2, Some(99));
        assert_eq!(at2, 2, "oversized attach index clamps to append");
    }

    #[test]
    fn pane_id_allocator_is_process_global() {
        // Drift guard: pane ids come from the shared NEXT_PANE_ID static
        // (never a per-Mux counter), so ids stay unique across every window's
        // Mux — the agent API, Lua hooks, and pending_runs address panes by
        // bare id, and a live tab move carries ids into another Mux. If this
        // stops compiling because NEXT_PANE_ID is gone, per-Mux ids came back.
        let a = NEXT_PANE_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let b = NEXT_PANE_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        assert!(b > a, "monotonic process-wide allocation");
    }

    /// A pane's `PATH` gets the running Kettle's directory last when none of
    /// its absolute entries holds an executable `kettle`, and is left alone
    /// when one does, when it is empty, and for a directory that is
    /// translocated, relative, or would split the variable.
    #[cfg(unix)]
    #[test]
    fn kettle_is_appended_to_a_path_that_has_none() {
        use std::os::unix::fs::PermissionsExt as _;
        let directory = kettle_test_support::private_tempdir("kettle-path-");
        let user = directory.path().join("user");
        let app = directory.path().join("app");
        std::fs::create_dir_all(&user).unwrap();
        std::fs::create_dir_all(&app).unwrap();
        let app_text = app.to_str().unwrap();
        let user_text = user.to_str().unwrap();
        let path = format!("/usr/bin:{user_text}");
        assert_eq!(
            super::path_with_kettle(&path, &app),
            Some(format!("{path}:{app_text}")),
            "appended last"
        );
        let kettle = user.join("kettle");
        std::fs::write(&kettle, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&kettle, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(
            super::path_with_kettle(&path, &app).is_some(),
            "a kettle that cannot run is none"
        );
        // Run by others but not by its owner, this user: none for the pane.
        std::fs::set_permissions(&kettle, std::fs::Permissions::from_mode(0o011)).unwrap();
        if rustix::process::geteuid().as_raw() != 0 {
            assert!(
                super::path_with_kettle(&path, &app).is_some(),
                "a kettle only others may run is none"
            );
        }
        std::fs::set_permissions(&kettle, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            super::path_with_kettle(&path, &app),
            None,
            "the user's wins"
        );
        // The same folder named relative to the working directory: it would
        // depend on where the pane's shell runs, so it is not looked in.
        let depth = std::env::current_dir().unwrap().components().count() - 1;
        let relative = format!(
            "{}{}",
            "../".repeat(depth),
            user.strip_prefix("/").unwrap().display()
        );
        assert!(std::path::Path::new(&relative).join("kettle").is_file());
        assert!(
            super::path_with_kettle(&format!("/usr/bin:{relative}"), &app).is_some(),
            "a relative entry is not looked in"
        );
        assert_eq!(super::path_with_kettle("", &app), None);
        for directory in [
            "/private/var/folders/x/AppTranslocation/1/d/kettle.app/Contents/MacOS",
            "relative/MacOS",
            "/odd:dir",
        ] {
            assert_eq!(
                super::path_with_kettle("/usr/bin", std::path::Path::new(directory)),
                None,
                "{directory}"
            );
        }
    }

    /// The pane's `PATH` comes from the configured `env` first, and is left
    /// as configured with `add-kettle-to-path = off`.
    #[cfg(unix)]
    #[test]
    fn a_panes_path_follows_its_configured_env_and_the_setting() {
        let mut config = Config::default();
        config
            .env
            .push(("PATH".to_string(), "/nowhere/bin".to_string()));
        let environment = super::pane_environment(&config, 1, 2);
        let path = super::pane_variable(&environment, "PATH").unwrap();
        let kettle = std::env::current_exe().unwrap();
        assert_eq!(
            path,
            format!("/nowhere/bin:{}", kettle.parent().unwrap().display())
        );
        config.add_kettle_to_path = kettle_config::AddKettleToPath::Off;
        let environment = super::pane_environment(&config, 1, 2);
        assert_eq!(
            super::pane_variable(&environment, "PATH"),
            Some("/nowhere/bin")
        );
    }

    #[test]
    fn completion_capability_overrides_a_spoofed_user_env_value() {
        let mut config = Config::default();
        config
            .env
            .push(("KETTLE_COMPLETION_OVERLAY".to_string(), "stale".to_string()));
        let environment = super::pane_environment(&config, 1, 2);
        assert_eq!(environment.last().unwrap().1, "1");

        config.completion_overlay = kettle_config::CompletionOverlayMode::Off;
        let environment = super::pane_environment(&config, 1, 2);
        assert_eq!(environment.last().unwrap().1, "0");
    }

    /// Config cannot spoof which pane or Kettle a program runs in: Kettle's
    /// values come after the user's, so the child sees Kettle's.
    #[test]
    fn pane_identity_overrides_user_env_values() {
        let mut config = Config::default();
        config
            .env
            .push(("KETTLE_PANE_ID".to_string(), "999".to_string()));
        config.env.push(("KETTLE_PID".to_string(), "1".to_string()));
        config.env.push(("KEEP".to_string(), "me".to_string()));
        let environment = super::pane_environment(&config, 7, 4242);
        // The effective value is the last one applied for each name.
        let effective = |name: &str| {
            environment
                .iter()
                .rev()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_str())
        };
        assert_eq!(effective("KETTLE_PANE_ID"), Some("7"));
        assert_eq!(effective("KETTLE_PID"), Some("4242"));
        assert_eq!(effective("KEEP"), Some("me"));
        let user = environment
            .iter()
            .position(|(key, _)| key == "KEEP")
            .unwrap();
        let pane = environment
            .iter()
            .rposition(|(key, _)| key == "KETTLE_PANE_ID")
            .unwrap();
        assert!(user < pane, "Kettle's values come after the user's");
    }

    /// Kettle's plugin comes first among a pane's Claude Code plugins and
    /// the pane keeps the ones its config, or else Kettle's own environment,
    /// gave it, but never another Kettle's.
    #[cfg(unix)]
    #[test]
    fn the_claude_code_plugin_joins_the_panes_plugin_directories() {
        let ours = std::path::Path::new("/data/kettle/agent-plugins/kettle-00000000000000aa");
        let outer = "/other/kettle/agent-plugins/kettle-00000000000000bb";
        let name = crate::agent_plugin::PLUGIN_DIRS_VARIABLE;
        let mut environment = vec![("KEEP".to_string(), "me".to_string())];
        super::set_claude_plugin_dirs(&mut environment, Some(ours), None);
        assert_eq!(super::pane_variable(&environment, name), ours.to_str());
        let mut environment = Vec::new();
        super::set_claude_plugin_dirs(&mut environment, Some(ours), Some("/inherited".into()));
        assert_eq!(
            super::pane_variable(&environment, name),
            Some("/data/kettle/agent-plugins/kettle-00000000000000aa:/inherited")
        );
        // The pane's configured value replaces the inherited one, as it would
        // without Kettle's plugin.
        let mut environment = vec![(name.to_string(), "/configured".to_string())];
        super::set_claude_plugin_dirs(&mut environment, Some(ours), Some("/inherited".into()));
        assert_eq!(
            super::pane_variable(&environment, name),
            Some("/data/kettle/agent-plugins/kettle-00000000000000aa:/configured")
        );
        // Offering nothing, the pane keeps its plugins but loses an outer
        // Kettle's, which Claude Code's policy may forbid.
        let mut environment = Vec::new();
        super::set_claude_plugin_dirs(&mut environment, None, Some(format!("{outer}:/mine")));
        assert_eq!(super::pane_variable(&environment, name), Some("/mine"));
        let mut environment = Vec::new();
        super::set_claude_plugin_dirs(&mut environment, None, Some(outer.into()));
        assert_eq!(super::pane_variable(&environment, name), Some(""));
        // A value Claude Code reads with replacements loses Kettle's entry
        // all the same.
        let mut environment = Vec::new();
        super::set_claude_plugin_dirs(
            &mut environment,
            None,
            Some(format!("{outer}:/odd\u{fffd}")),
        );
        assert_eq!(
            super::pane_variable(&environment, name),
            Some("/odd\u{fffd}")
        );
        // Nothing to add or remove leaves the variable alone.
        let mut environment = Vec::new();
        super::set_claude_plugin_dirs(&mut environment, None, Some("/inherited".into()));
        assert!(environment.is_empty());
        // A directory that cannot be an entry adds nothing.
        let mut environment = Vec::new();
        super::set_claude_plugin_dirs(
            &mut environment,
            Some(std::path::Path::new("/odd:path/kettle-1")),
            Some("/inherited".into()),
        );
        assert!(environment.is_empty());
    }

    /// The pane's own configuration directory and home decide where its
    /// Claude Code keeps policy, before Kettle's.
    #[cfg(unix)]
    #[test]
    fn claude_code_keeps_its_configuration_where_the_pane_says() {
        let pane = |entries: &[(&str, &str)]| {
            entries
                .iter()
                .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            super::claude_config_for(&pane(&[("CLAUDE_CONFIG_DIR", "/srv/claude")])),
            Some(std::path::PathBuf::from("/srv/claude"))
        );
        assert_eq!(
            super::claude_config_for(&pane(&[("HOME", "/home/pane"), ("CLAUDE_CONFIG_DIR", "")])),
            Some(std::path::PathBuf::from("/home/pane/.claude"))
        );
        assert_eq!(
            super::claude_config_for(&pane(&[("CLAUDE_CONFIG_DIR", "relative")])),
            None
        );
    }

    #[cfg(windows)]
    #[test]
    fn pane_variables_match_without_case_on_windows() {
        let environment = vec![
            ("Claude_Code_Plugin_Dirs".to_string(), "first".to_string()),
            ("claude_code_plugin_dirs".to_string(), "last".to_string()),
        ];
        assert_eq!(
            super::pane_variable(&environment, "CLAUDE_CODE_PLUGIN_DIRS"),
            Some("last")
        );
    }

    /// Every pane's environment checks the plugin when it is built, with the
    /// Claude Code configuration and home that pane will have, and sets its
    /// plugin directories whether or not it gets the plugin, before Kettle's
    /// capability entry, which stays last.
    #[test]
    fn each_pane_environment_checks_the_claude_code_plugin() {
        let src = production_source();
        let body = src
            .split_once("fn pane_environment(config: &Config, pane_id: u64, kettle_pid: u32)")
            .expect("pane_environment")
            .1
            .split_once("\n}\n")
            .expect("end of pane_environment")
            .0;
        let checked = body
            .find("crate::agent_plugin::for_new_pane(|| claude_config_for(&environment))")
            .expect("checked per pane, with the pane's configuration");
        let inherited = body
            .find("std::env::var_os(crate::agent_plugin::PLUGIN_DIRS_VARIABLE)")
            .expect("an inherited value of any encoding");
        let set = body
            .find("set_claude_plugin_dirs(&mut environment, offered.as_deref(), inherited);")
            .expect("set for every pane");
        let capability = body
            .find("\"KETTLE_COMPLETION_OVERLAY\"")
            .expect("capability");
        assert!(checked < inherited && inherited < set && set < capability);
    }

    /// The pane id exists before the child does, so the child's environment
    /// can carry it.
    #[test]
    fn pane_ids_are_allocated_before_the_child_spawns() {
        let src = production_source();
        let spawn = src.split_once("fn spawn_pane(").expect("spawn_pane").1;
        let allocated = spawn
            .find("let id = replay.map_or_else(")
            .expect("pane id allocation");
        let environment = spawn
            .find("pane_environment(cfg, id, std::process::id())")
            .expect("pane environment names the pane");
        let spawned = spawn
            .find("Terminal::new_with_launch_environment(")
            .expect("terminal spawn");
        assert!(allocated < environment && environment < spawned);
        assert_eq!(spawn.matches("NEXT_PANE_ID.fetch_add(").count(), 1);
    }

    #[test]
    fn pane_spawn_strips_inherited_agent_function_markers() {
        let src = production_source();
        let spawn = src.split_once("fn spawn_pane(").expect("spawn_pane").1;
        let removed = spawn
            .find("let mut remove_env = vec![")
            .expect("inherited variables removed for every pane");
        let names = spawn[removed..].split_once("];").unwrap().0;
        for marker in ["KETTLE_OWN_CLAUDE", "KETTLE_OWN_CODEX"] {
            assert!(names.contains(&format!("\"{marker}\".to_owned()")));
        }
        let spawned = spawn
            .find("Terminal::new_with_launch_environment(")
            .expect("terminal spawn");
        assert!(removed < spawned);
        assert!(spawn[spawned..].contains("remove_env: &remove_env"));
    }

    #[test]
    fn completion_visibility_is_snapshotted_with_the_shell_capability() {
        let src = production_source();
        let spawn = src
            .split("self.panes.insert(")
            .nth(1)
            .and_then(|rest| rest.split("Ok(id)").next())
            .expect("pane insertion");
        assert!(
            spawn.contains("completion_overlay: cfg.completion_overlay"),
            "a config reload must not hide the card from a shell whose wrapper still owns Tab"
        );
    }
}

#[cfg(all(test, unix))]
#[path = "mux_grapheme_config_tests.rs"]
mod grapheme_config_tests;

#[cfg(all(test, unix))]
mod restore_content_tests {
    use super::*;
    use crate::session_content::PaneContent;
    use kettle_core::{Column, Dimensions, Line, Point};

    fn saved_session() -> Session {
        Session {
            tabs: (0..2)
                .map(|_| STab {
                    root: SNode::Leaf {
                        cwd: None,
                        cmd: vec!["/bin/sh".into(), "-c".into(), "read wait".into()],
                        group: None,
                        departed_window_group: None,
                    },
                    focus: 0,
                    title_override: None,
                    zoomed: false,
                })
                .collect(),
            ..Session::default()
        }
    }

    #[test]
    fn restored_panes_keep_tab_order_and_current_privacy_and_line_limits() {
        let cfg = Config {
            restore_scrollback_lines: 2,
            shell_integration: false,
            login_shell: false,
            ..Config::default()
        };
        let content = vec![
            vec![PaneContent {
                remote: false,
                lines: ["drop", "first", "second"]
                    .map(|s| (s.into(), false, vec![], vec![]))
                    .into(),
            }],
            vec![PaneContent {
                remote: true,
                lines: vec![("remote secret".into(), false, vec![], vec![])],
            }],
        ];
        let mut mux = Mux::new();
        let outcome = mux.restore_geometry_with_content(
            &saved_session(),
            &cfg,
            &[],
            &|| Arc::new(|| {}),
            &content,
            "divider",
        );
        assert!(outcome.restored_any);
        assert_eq!(outcome.skipped, 0);
        let first = &mux.panes[&mux.tabs[0].focus];
        let term = first.term.term.lock().unwrap();
        assert_eq!(term.grid()[Point::new(Line(0), Column(0))].c, 'f');
        assert_eq!(term.grid()[Point::new(Line(1), Column(0))].c, 's');
        assert_eq!(term.grid()[Point::new(Line(2), Column(0))].c, 'd');
        drop(term);
        let second = &mux.panes[&mux.tabs[1].focus];
        assert_eq!(
            second.term.term.lock().unwrap().grid()[Point::new(Line(0), Column(0))].c,
            ' '
        );
        let first = mux.panes.get_mut(&mux.tabs[0].focus).unwrap();
        first.argv = vec!["ssh".into(), "example.invalid".into()];
        let mut budget = crate::session_content::TEXT_BUDGET;
        let saved = mux.snapshot_content(&cfg, &mut budget);
        assert!(saved[0][0].remote);
        assert!(saved[0][0].lines.is_empty());
        let allowed = Config {
            restore_scrollback_remote: true,
            ..cfg
        };
        let saved = mux.snapshot_content(&allowed, &mut budget);
        assert!(!saved[0][0].lines.is_empty());
    }

    /// A restored pane whose child switches its tty to raw mode, enables
    /// focus reports, prints `ready`, reads three bytes, then clears the way
    /// `tput clear` does and draws a prompt.
    fn restored_pane_waiting_for_input() -> Mux {
        let cfg = Config {
            shell_integration: false,
            login_shell: false,
            ..Config::default()
        };
        let script = "stty -icanon -echo min 1; printf '\\033[?1004hready'; \
                      dd bs=1 count=3 >/dev/null 2>&1; \
                      printf '\\033[H\\033[2Jprompt$ '; read wait";
        let session = Session {
            tabs: vec![STab {
                root: SNode::Leaf {
                    cwd: None,
                    cmd: vec!["/bin/sh".into(), "-c".into(), script.into()],
                    group: None,
                    departed_window_group: None,
                },
                focus: 0,
                title_override: None,
                zoomed: false,
            }],
            ..Session::default()
        };
        let content = vec![vec![PaneContent {
            remote: false,
            lines: vec![("old content".into(), false, vec![], vec![])],
        }]];
        let mut mux = Mux::new();
        let outcome = mux.restore_geometry_with_content(
            &session,
            &cfg,
            &[],
            &|| Arc::new(|| {}),
            &content,
            "divider",
        );
        assert!(outcome.restored_any);
        let pane = mux.panes.values().next().unwrap();
        assert!(pane.term.restore_clear_guard_armed());
        wait_for_first_char(pane, 2, 'r');
        mux
    }

    fn wait_for_first_char(pane: &Pane, row: i32, expected: char) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while pane.term.term.lock().unwrap().grid()[Point::new(Line(row), Column(0))].c != expected
        {
            assert!(
                std::time::Instant::now() < deadline,
                "row {row} never started with {expected:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// The writer's bytes reach the child, which then clears. User input
    /// disarms the guard, so the clear behaves as it always has: the prompt
    /// lands on the top row and the restored rows go to history.
    fn assert_user_input_disarms(write: impl FnOnce(&Pane) -> PaneInputResult) {
        let mux = restored_pane_waiting_for_input();
        let pane = mux.panes.values().next().unwrap();
        assert_eq!(write(pane), PaneInputResult::Queued);
        wait_for_first_char(pane, 0, 'p');
        let term = pane.term.term.lock().unwrap();
        assert_eq!(term.history_size(), 3);
        assert!(!term.restore_clear_guard_armed());
    }

    #[test]
    fn typed_input_disarms_the_restore_clear_guard() {
        assert_user_input_disarms(|pane| pane.feed_input(b"abc"));
    }

    #[test]
    fn shared_input_disarms_the_restore_clear_guard() {
        assert_user_input_disarms(|pane| pane.feed_input_shared(Arc::from(&b"abc"[..])));
    }

    #[test]
    fn key_batches_disarm_the_restore_clear_guard() {
        assert_user_input_disarms(|pane| pane.feed_key_inputs(&[b"a".to_vec(), b"bc".to_vec()]));
    }

    #[test]
    fn pointer_input_disarms_the_restore_clear_guard() {
        assert_user_input_disarms(|pane| pane.feed_pointer_input(b"abc"));
    }

    #[test]
    fn mouse_releases_disarm_the_restore_clear_guard() {
        assert_user_input_disarms(|pane| pane.feed_mouse_release(b"abc"));
    }

    /// Focus reports are Kettle's, not the user's: the child's clear after
    /// one still keeps the restored rows above the prompt.
    #[test]
    fn focus_reports_leave_the_restore_clear_guard_armed() {
        let mux = restored_pane_waiting_for_input();
        let pane = mux.panes.values().next().unwrap();
        assert_eq!(pane.feed_focus_report(true), PaneInputResult::Queued);
        wait_for_first_char(pane, 2, 'p');
        let term = pane.term.term.lock().unwrap();
        assert_eq!(term.grid()[Point::new(Line(0), Column(0))].c, 'o');
        assert_eq!(term.grid()[Point::new(Line(1), Column(0))].c, 'd');
        assert_eq!(term.history_size(), 0);
    }

    #[test]
    fn disabled_replay_has_no_divider_or_old_content() {
        let cfg = Config {
            restore_scrollback_lines: 0,
            shell_integration: false,
            login_shell: false,
            ..Config::default()
        };
        let content = vec![vec![PaneContent {
            remote: false,
            lines: vec![("old content".into(), false, vec![], vec![])],
        }]];
        let mut mux = Mux::new();
        mux.restore_geometry_with_content(
            &saved_session(),
            &cfg,
            &[],
            &|| Arc::new(|| {}),
            &content,
            "divider",
        );
        for pane in mux.panes.values() {
            assert_eq!(
                pane.term.term.lock().unwrap().grid()[Point::new(Line(0), Column(0))].c,
                ' '
            );
        }
        let mut budget = crate::session_content::TEXT_BUDGET;
        assert!(
            mux.snapshot_content(&cfg, &mut budget)
                .iter()
                .flatten()
                .all(|pane| pane.lines.is_empty())
        );
        assert_eq!(budget, crate::session_content::TEXT_BUDGET);
    }
}
