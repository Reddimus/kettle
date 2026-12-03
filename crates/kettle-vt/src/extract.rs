//! Pulls image escape sequences (Sixel DCS, kitty APC `G`, iTerm2 `OSC 1337`)
//! out of the PTY byte stream *before* it reaches the VT parser, which has no
//! image support. Everything else passes through byte-for-byte so the terminal
//! engine still sees correct cursor/scroll behavior.

use crate::image::{ImageData, Placed, PlacementParams};
use crate::kitty::{Command, Delete, KittyOut, KittyState, PlacementKey};
use crate::{CompletionUpdate, completion};
use crate::{GraphicsBudget, GraphicsReservation};
use crate::{iterm, sixel};

/// OSC 133 shell-integration marks (FinalTerm / iTerm2 / kitty convention).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptKind {
    /// `A` — start of a fresh prompt.
    PromptStart,
    /// A version-one integration announces its shell at a fresh prompt.
    IntegratedPromptStart(crate::CommandShell),
    /// The bundled integration explicitly withdraws command correlation.
    CorrelationDisabledPromptStart,
    /// `B` — end of prompt / start of user input.
    CommandStart,
    /// `C` — command began executing (output starts).
    OutputStart,
    /// Output for a specifically submitted command.
    CorrelatedOutputStart(crate::CommandToken),
    /// `D` — command finished (optional exit code).
    CommandEnd(Option<i32>),
    /// Completion carrying the submitted command's token.
    CorrelatedCommandEnd(Option<i32>, crate::CommandToken),
}

/// Graphics-protocol storage follows the terminal's two screen buffers.
///
/// Kitty image ids, virtual placements, animations, and partial uploads are
/// isolated between the primary and alternate screens. This is deliberately
/// independent of the text parser: [`Extractor::enter_alternate_screen`] and
/// [`Extractor::leave_alternate_screen`] are called by the terminal core after
/// it observes the corresponding buffer transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GraphicsScreen {
    Primary,
    Alternate,
}

#[derive(Debug)]
pub enum Chunk {
    /// Bytes to forward to the terminal engine unchanged.
    Pass(Vec<u8>),
    /// Bytes for the terminal engine only. Emitted when Kettle rewrites a
    /// control sequence or escape prefix and a raw consumer
    /// already received the original through [`Chunk::Raw`]. With no raw
    /// consumer these sequences stay ordinary [`Chunk::Pass`] bytes.
    Terminal(Vec<u8>),
    /// Original bytes for raw output consumers only. The terminal engine must
    /// not see this duplicate. Emitted for consumed or rewritten protocols when
    /// raw tapping is enabled; private completion messages are deliberately
    /// excluded.
    Raw(Vec<u8>),
    /// A decoded image to place at the current cursor position.
    Image(Placed),
    /// A Kitty capability or completed command reply for the PTY event channel.
    GraphicsReply(crate::kitty::GraphicsReply),
    /// Kitty `a=d`: delete placements selected by id, number, cursor/cell,
    /// range, column, row, or z-index.
    DeleteImages(Delete),
    /// Reclaim older Kitty storage before admitting already-decoded pixels.
    ImageQuota(crate::quota::QuotaRequest),
    /// kitty `U=1` virtual placement: store the image + its `cols`×`rows`
    /// box by id; it is drawn later wherever `U+10EEEE` placeholder cells
    /// reference this id (not at the cursor).
    VirtualImage {
        id: u32,
        placement: u32,
        img: ImageData,
        cols: u32,
        rows: u32,
        z: i32,
        completion: Option<crate::kitty::PlacementCompletion>,
    },
    /// kitty relative placement: child image `id`/`placement` is positioned
    /// `(h, v)` cells from its parent placement's origin (resolved against
    /// the parent's on-screen position at draw time).
    RelativePlacement {
        id: u32,
        placement: u32,
        img: ImageData,
        parent_img: u32,
        parent_placement: u32,
        h: i32,
        v: i32,
        z: i32,
        params: PlacementParams,
        completion: Option<crate::kitty::PlacementCompletion>,
    },
    /// kitty animation snapshot for image `id`: the full display sequence
    /// (`imgs[0]` = base/root frame) with each frame's gap in ms and the
    /// current animation control state. Emitted whenever a frame or the
    /// control state changes; an empty or single-image non-running snapshot
    /// means the animation was cleared.
    Animation {
        id: u32,
        imgs: Vec<ImageData>,
        gaps: Vec<i32>,
        state: crate::kitty::AnimationState,
    },
    /// A complete graphics control string held for an out-of-band DEC 2026
    /// marker. It has not mutated any graphics-protocol store yet.
    DeferredGraphics(DeferredGraphics),
    /// A shell-integration mark at the current cursor line.
    Prompt(PromptKind),
    /// Working-directory report (OSC 7), absolute path.
    Cwd(String),
    /// OSC 9;4 progress report — drives the OS taskbar/dock progress
    /// indicator (Windows Terminal's behavior).
    Progress(Progress),
    /// Protocol desktop notification (`OSC 9 ; message` or
    /// `OSC 777 ; notify ; title ; body`).
    Notification { title: String, body: String },
    /// Shell-owned candidates for Kettle's passive completion overlay.
    Completion(CompletionUpdate),
}

/// Borrowed view over a [`Chunk`] emitted by [`Extractor::feed_with_slices`].
///
/// Plain pass-through runs borrow directly from the caller's read buffer when no
/// earlier prefix is pending, avoiding intermediate `Vec<u8>` allocations and
/// copies on throughput-heavy streams.
#[derive(Debug)]
pub enum ChunkRef<'a> {
    /// Bytes to forward to the terminal engine unchanged.
    Pass(&'a [u8]),
    /// Bytes for the terminal engine only.
    Terminal(&'a [u8]),
    /// Original bytes for raw output consumers only.
    Raw(&'a [u8]),
    /// Control/image/semantic chunk that already owns any payload it needs.
    Other(Box<Chunk>),
}

trait FeedSink {
    fn on_owned(&mut self, ext: &mut Extractor, chunk: Chunk);
    fn on_pass_slice(&mut self, ext: &mut Extractor, slice: &[u8]);
}

struct OwnedSink<F>(F);

impl<F: FnMut(&mut Extractor, Chunk)> FeedSink for OwnedSink<F> {
    fn on_owned(&mut self, ext: &mut Extractor, chunk: Chunk) {
        (self.0)(ext, chunk);
    }

    fn on_pass_slice(&mut self, ext: &mut Extractor, slice: &[u8]) {
        (self.0)(ext, Chunk::Pass(slice.to_vec()));
    }
}

struct SliceSink<F>(F);

impl<F: for<'s> FnMut(&mut Extractor, ChunkRef<'s>)> FeedSink for SliceSink<F> {
    fn on_owned(&mut self, ext: &mut Extractor, chunk: Chunk) {
        match chunk {
            Chunk::Pass(mut buf) => {
                (self.0)(ext, ChunkRef::Pass(&buf));
                buf.clear();
                if ext.pass.is_empty()
                    && buf.capacity() > ext.pass.capacity()
                    && buf.capacity() <= MAX_SEQ_RESYNC_BYTES
                {
                    ext.pass = buf;
                }
            }
            Chunk::Terminal(mut buf) => {
                (self.0)(ext, ChunkRef::Terminal(&buf));
                buf.clear();
                if ext.escape_controls.is_empty()
                    && buf.capacity() > ext.escape_controls.capacity()
                    && buf.capacity() <= MAX_SEQ_RESYNC_BYTES
                {
                    ext.escape_controls = buf;
                }
            }
            Chunk::Raw(buf) => (self.0)(ext, ChunkRef::Raw(&buf)),
            other => (self.0)(ext, ChunkRef::Other(Box::new(other))),
        }
    }

    fn on_pass_slice(&mut self, ext: &mut Extractor, slice: &[u8]) {
        (self.0)(ext, ChunkRef::Pass(slice));
    }
}

/// One process-budgeted graphics control string deferred by DEC 2026.
pub struct DeferredGraphics {
    bytes: Vec<u8>,
    _reservation: GraphicsReservation,
}

impl DeferredGraphics {
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }
}

impl std::fmt::Debug for DeferredGraphics {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeferredGraphics")
            .field("bytes", &self.bytes.len())
            .finish_non_exhaustive()
    }
}

/// OSC 9;4 taskbar-progress state. PowerShell 7 `Write-Progress` (with
/// `$PSStyle.Progress.UseOSCIndicator = $true`), `winget`, and many CLIs
/// emit `ESC ] 9 ; 4 ; <state> ; <pct> ST` so the terminal can drive the OS
/// taskbar/dock progress indicator. Maps onto Win32
/// `ITaskbarList3::SetProgressState` / `SetProgressValue` (the ConEmu/
/// Windows Terminal convention).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Progress {
    /// state 0 — clear the indicator.
    Clear,
    /// state 1 — normal progress, 0..=100%.
    Normal(u8),
    /// state 2 — error, 0..=100% (red).
    Error(u8),
    /// state 3 — indeterminate (marquee; no value).
    Indeterminate,
    /// state 4 — paused / warning, 0..=100% (yellow).
    Warning(u8),
}

const MAX_NOTIFY_FIELD_BYTES: usize = 8 << 10;

/// Longest raw OSC 7 / OSC 9;9 body converted to a `String` for cwd parsing.
///
/// `safe_reported_cwd` rejects an oversized path only after the conversion. An
/// OSC body can reach `GraphicsLimits::sequence_bytes`, and `from_utf8_lossy`
/// turns each invalid byte into a three-byte replacement character, so 16 MiB
/// of `0xff` would allocate 48 MiB outside any budget for a path that is then
/// thrown away. Three times [`MAX_REPORTED_CWD_BYTES`] is the widest a fully
/// percent-encoded path can be, so no acceptable path is lost.
const MAX_CWD_REPORT_BYTES: usize = 3 * MAX_REPORTED_CWD_BYTES;

/// Longest cwd `safe_reported_cwd` accepts, above common `PATH_MAX` values
/// while still bounding untrusted output.
const MAX_REPORTED_CWD_BYTES: usize = 8192;

/// After abandoning an over-budget control string, consume at most one PTY
/// read-sized window looking for its real terminator before returning to
/// ground state. This bounds desynchronization when a producer never emits a
/// terminator without immediately exposing the rejected payload downstream.
const MAX_SEQ_RESYNC_BYTES: usize = 64 * 1024;
/// Control strings up to this size are held without charging the shared
/// graphics account. Titles, working-directory and prompt marks, clipboard
/// writes and notifications from one pane then keep parsing however much
/// image memory other panes hold; each terminal holds at most one string,
/// so this costs at most this much per pane.
const UNMETERED_SEQ_BYTES: usize = MAX_SEQ_RESYNC_BYTES;
const PRIVATE_OSC_START_LEN: usize = 2 + completion::PREFIX.len();

fn escape_continues(byte: u8) -> bool {
    matches!(byte, 0x00..=0x17 | 0x19 | 0x1b..=0x1f | 0x7f..=0xff)
}

fn escape_executes(byte: u8) -> bool {
    matches!(byte, 0x00..=0x17 | 0x19 | 0x1c..=0x1f)
}

#[derive(Default)]
struct EscapePrefix {
    bytes: Vec<u8>,
}

impl EscapePrefix {
    fn hold(&mut self, byte: u8) -> Vec<u8> {
        // Overlong escape prefixes lose only no-op bytes; executed controls
        // survive, and parsing stays in Escape so a following OSC is recognized.
        let controls = if self.bytes.len() == MAX_SEQ_RESYNC_BYTES {
            self.take(true, true)
        } else {
            Vec::new()
        };
        if self.bytes.is_empty() {
            self.bytes.push(0x1b);
        }
        self.bytes.push(byte);
        controls
    }

    fn take(&mut self, private: bool, capture: bool) -> Vec<u8> {
        let mut bytes = std::mem::take(&mut self.bytes);
        if !capture {
            return Vec::new();
        }
        if private {
            bytes.retain(|byte| escape_executes(*byte));
        } else if bytes.is_empty() {
            bytes.push(0x1b);
        }
        bytes
    }
}

fn private_osc_start_byte(index: usize) -> u8 {
    match index {
        0 => 0x1b,
        1 => b']',
        _ => completion::PREFIX[index - 2],
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum OutputFilterMode {
    #[default]
    Ground,
    Escape,
    CompletionPrefix {
        matched: usize,
    },
    Completion {
        message_bytes: usize,
        discard_remaining: Option<usize>,
        escape: bool,
    },
}

/// PTY output for logs, recordings, and output hooks, with Kettle's private
/// completion OSC removed. Other bytes are preserved except no-op bytes in
/// escape prefixes exceeding 64 KiB; executed controls and parser state survive.
///
/// This is intentionally independent of [`Extractor`]'s semantic chunks. A
/// single PTY read can contain hundreds of OSC hyperlinks; publishing each
/// parser chunk separately overwhelms the bounded log/output queues even
/// though the original read fits in one queue item. Filtering once per read
/// preserves the old queue and ordering contract while keeping completion
/// labels and paths private.
#[derive(Default)]
pub struct PrivateOutputFilter {
    mode: OutputFilterMode,
    escape_prefix: EscapePrefix,
    private_tail: [u8; 3],
    private_tail_len: u8,
    discard_utf8_continuations: u8,
    recovery_private_prefix: u8,
    recovery_private_started: bool,
    #[cfg(test)]
    cancel_scan_bytes: usize,
}

impl PrivateOutputFilter {
    /// Consume `input` whether or not a subscriber is active so enabling a log
    /// in the middle of a private OSC cannot expose its suffix. When `capture`
    /// is false the state machine runs without allocating an output buffer.
    pub fn feed(&mut self, input: &[u8], capture: bool) -> Vec<u8> {
        let mut output = Vec::new();
        if capture {
            output.reserve(input.len());
        }
        self.feed_impl(input, capture, |slice| output.extend_from_slice(slice));
        output
    }

    /// Stream non-private output slices directly to `on_raw` without allocating
    /// a copy of the buffer. Equivalent to `feed(input, true)` when the sink
    /// only needs to inspect each emitted slice synchronously.
    pub fn observe<F>(&mut self, input: &[u8], on_raw: F)
    where
        F: FnMut(&[u8]),
    {
        self.feed_impl(input, true, on_raw);
    }

    fn feed_impl<F>(&mut self, input: &[u8], capture: bool, mut on_slice: F)
    where
        F: FnMut(&[u8]),
    {
        let mut index = 0usize;
        while index < input.len() {
            if matches!(self.mode, OutputFilterMode::Ground) && self.recovery_private_prefix > 0 {
                let matched = self.recovery_private_prefix as usize;
                let byte = input[index];
                if byte == private_osc_start_byte(matched) {
                    index += 1;
                    let next = matched + 1;
                    if next == PRIVATE_OSC_START_LEN {
                        self.recovery_private_prefix = 0;
                        self.mode = OutputFilterMode::Completion {
                            message_bytes: completion::PREFIX.len(),
                            discard_remaining: None,
                            escape: false,
                        };
                    } else {
                        self.recovery_private_prefix = next as u8;
                    }
                    continue;
                }
                // The bytes before the boundary remain discarded. Reprocess
                // this first non-matching byte in Ground so an ESC can begin a
                // fresh control string rather than being emitted literally.
                self.recovery_private_prefix = 0;
                continue;
            }
            if self.discard_utf8_continuations > 0 {
                let byte = input[index];
                if (0x80..=0xbf).contains(&byte) {
                    self.discard_utf8_continuations -= 1;
                    index += 1;
                    continue;
                }
                self.discard_utf8_continuations = 0;
            }
            match self.mode {
                OutputFilterMode::Ground => match memchr::memchr(0x1b, &input[index..]) {
                    Some(offset) => {
                        if capture && offset > 0 {
                            on_slice(&input[index..index + offset]);
                        }
                        index += offset + 1;
                        self.mode = OutputFilterMode::Escape;
                    }
                    None => {
                        if capture && index < input.len() {
                            on_slice(&input[index..]);
                        }
                        break;
                    }
                },
                OutputFilterMode::Escape => {
                    let byte = input[index];
                    index += 1;
                    if escape_continues(byte) {
                        if capture {
                            let held = self.escape_prefix.hold(byte);
                            if !held.is_empty() {
                                on_slice(&held);
                            }
                        }
                    } else if byte == b']' {
                        self.mode = OutputFilterMode::CompletionPrefix { matched: 0 };
                    } else {
                        let prefix = self.escape_prefix.take(false, capture);
                        if capture {
                            if !prefix.is_empty() {
                                on_slice(&prefix);
                            }
                            on_slice(&[byte]);
                        }
                        self.mode = OutputFilterMode::Ground;
                    }
                }
                OutputFilterMode::CompletionPrefix { matched } => {
                    let byte = input[index];
                    index += 1;
                    if completion::PREFIX.get(matched) == Some(&byte) {
                        let next = matched + 1;
                        self.mode = if next == completion::PREFIX.len() {
                            let controls = self.escape_prefix.take(true, capture);
                            if capture && !controls.is_empty() {
                                on_slice(&controls);
                            }
                            self.private_tail_len = 0;
                            OutputFilterMode::Completion {
                                message_bytes: completion::PREFIX.len(),
                                discard_remaining: None,
                                escape: false,
                            }
                        } else {
                            OutputFilterMode::CompletionPrefix { matched: next }
                        };
                        continue;
                    }

                    // This OSC only shared a prefix with Kettle's namespace.
                    // Replay every withheld byte exactly, then let an ESC at
                    // the mismatch point begin the next control string.
                    let prefix = self.escape_prefix.take(false, capture);
                    if capture {
                        if !prefix.is_empty() {
                            on_slice(&prefix);
                        }
                        on_slice(b"]");
                        if matched > 0 {
                            on_slice(&completion::PREFIX[..matched]);
                        }
                    }
                    if byte == 0x1b {
                        self.mode = OutputFilterMode::Escape;
                    } else {
                        if capture {
                            on_slice(&[byte]);
                        }
                        self.mode = OutputFilterMode::Ground;
                    }
                }
                OutputFilterMode::Completion {
                    mut message_bytes,
                    mut discard_remaining,
                    escape,
                } => {
                    if escape {
                        let byte = input[index];
                        index += 1;
                        if matches!(byte, b'\\' | 0x18 | 0x1a) {
                            self.private_tail_len = 0;
                            self.clear_recovery_tracking();
                            self.mode = OutputFilterMode::Ground;
                            continue;
                        }
                        let pair = [0x1b, byte];
                        let pair = &pair[..if byte == 0x1b { 1 } else { 2 }];
                        let recovering = discard_remaining.is_some();
                        let consumed = if let Some(remaining) = discard_remaining.as_mut() {
                            let consumed = pair.len().min(*remaining);
                            *remaining -= consumed;
                            consumed
                        } else {
                            message_bytes = message_bytes.saturating_add(pair.len());
                            if message_bytes > completion::MAX_MESSAGE_BYTES {
                                self.clear_recovery_tracking();
                                discard_remaining = Some(MAX_SEQ_RESYNC_BYTES);
                            }
                            pair.len()
                        };
                        if recovering {
                            self.note_recovery_private(&pair[..consumed]);
                        }
                        self.note_private_tail(&pair[..consumed]);
                        if discard_remaining == Some(0) {
                            self.finish_bounded_recovery();
                            if byte == 0x1b {
                                index -= 1;
                            }
                            if consumed < pair.len() {
                                // `byte` came from this input while the leading
                                // ESC was withheld from the previous turn.
                                // Reprocess that suffix through the boundary
                                // matcher; emitting it here leaks `]777;...`
                                // when the private introducer straddles the
                                // exact recovery edge.
                                index -= pair.len() - consumed;
                            }
                        } else if consumed < pair.len() {
                            self.private_tail_len = 0;
                            self.clear_recovery_tracking();
                            self.mode = OutputFilterMode::Ground;
                            index -= pair.len() - consumed;
                        } else {
                            self.mode = OutputFilterMode::Completion {
                                message_bytes,
                                discard_remaining,
                                escape: byte == 0x1b,
                            };
                        }
                        continue;
                    }

                    let hay = &input[index..];
                    let terminator = memchr::memchr3(0x1b, 0x9c, 0x07, hay);
                    let cancel_hay = &hay[..terminator.unwrap_or(hay.len())];
                    #[cfg(test)]
                    {
                        self.cancel_scan_bytes += cancel_hay.len();
                    }
                    let cancel = memchr::memchr2(0x18, 0x1a, cancel_hay);
                    let stop = match (terminator, cancel) {
                        (Some(t), Some(c)) => Some(t.min(c)),
                        (t, c) => t.or(c),
                    };
                    let run_len = stop.unwrap_or(hay.len());
                    let recovering = discard_remaining.is_some();
                    let consumed = if let Some(remaining) = discard_remaining.as_mut() {
                        let consumed = run_len.min(*remaining);
                        *remaining -= consumed;
                        consumed
                    } else {
                        message_bytes = message_bytes.saturating_add(run_len);
                        if message_bytes > completion::MAX_MESSAGE_BYTES {
                            // Match `Extractor`: the bulk run that crosses the
                            // message cap is private in full, then recovery is
                            // counted from the next byte or PTY read.
                            self.clear_recovery_tracking();
                            discard_remaining = Some(MAX_SEQ_RESYNC_BYTES);
                        }
                        run_len
                    };
                    index += consumed;
                    if recovering {
                        self.note_recovery_private(&hay[..consumed]);
                    }
                    self.note_private_tail(&hay[..consumed]);
                    if discard_remaining == Some(0) {
                        self.finish_bounded_recovery();
                        continue;
                    }
                    if consumed < run_len {
                        self.private_tail_len = 0;
                        self.clear_recovery_tracking();
                        self.mode = OutputFilterMode::Ground;
                        continue;
                    }
                    if let Some(offset) = stop {
                        debug_assert_eq!(offset, run_len);
                        let byte = input[index];
                        if byte == 0x9c && self.private_utf8_continuations_owed() > 0 {
                            index += 1;
                            let one = [byte];
                            let recovering = discard_remaining.is_some();
                            let consumed = if let Some(remaining) = discard_remaining.as_mut() {
                                let consumed = usize::from(*remaining > 0);
                                *remaining = remaining.saturating_sub(consumed);
                                consumed
                            } else {
                                message_bytes = message_bytes.saturating_add(1);
                                if message_bytes > completion::MAX_MESSAGE_BYTES {
                                    self.clear_recovery_tracking();
                                    discard_remaining = Some(MAX_SEQ_RESYNC_BYTES);
                                }
                                1
                            };
                            if recovering {
                                self.note_recovery_private(&one[..consumed]);
                            }
                            self.note_private_tail(&one[..consumed]);
                            if discard_remaining == Some(0) {
                                self.finish_bounded_recovery();
                            } else {
                                self.mode = OutputFilterMode::Completion {
                                    message_bytes,
                                    discard_remaining,
                                    escape: false,
                                };
                            }
                            continue;
                        }
                        index += 1;
                        if matches!(byte, 0x07 | 0x9c | 0x18 | 0x1a) {
                            self.private_tail_len = 0;
                            self.clear_recovery_tracking();
                            self.mode = OutputFilterMode::Ground;
                        } else {
                            self.mode = OutputFilterMode::Completion {
                                message_bytes,
                                discard_remaining,
                                escape: true,
                            };
                        }
                    } else {
                        self.mode = OutputFilterMode::Completion {
                            message_bytes,
                            discard_remaining,
                            escape: false,
                        };
                    }
                }
            }
        }
    }

    fn note_recovery_private(&mut self, consumed: &[u8]) {
        if self.recovery_private_started {
            return;
        }
        for &byte in consumed {
            let matched = self.recovery_private_prefix as usize;
            if byte == private_osc_start_byte(matched) {
                let next = matched + 1;
                if next == PRIVATE_OSC_START_LEN {
                    self.recovery_private_prefix = 0;
                    self.recovery_private_started = true;
                    return;
                }
                self.recovery_private_prefix = next as u8;
            } else {
                self.recovery_private_prefix = u8::from(byte == 0x1b);
            }
        }
    }

    fn clear_recovery_tracking(&mut self) {
        self.recovery_private_prefix = 0;
        self.recovery_private_started = false;
    }

    fn finish_bounded_recovery(&mut self) {
        let continuations = self.private_utf8_continuations_owed();
        let nested_private = self.recovery_private_started;
        self.private_tail_len = 0;
        self.recovery_private_started = false;
        if nested_private {
            self.recovery_private_prefix = 0;
            self.discard_utf8_continuations = 0;
            self.mode = OutputFilterMode::Completion {
                message_bytes: completion::PREFIX.len(),
                discard_remaining: None,
                escape: false,
            };
        } else {
            self.discard_utf8_continuations = if self.recovery_private_prefix == 0 {
                continuations
            } else {
                0
            };
            self.mode = OutputFilterMode::Ground;
        }
    }

    fn note_private_tail(&mut self, consumed: &[u8]) {
        if consumed.is_empty() {
            return;
        }
        let tail_len = self.private_tail.len();
        if consumed.len() >= tail_len {
            self.private_tail
                .copy_from_slice(&consumed[consumed.len() - tail_len..]);
            self.private_tail_len = tail_len as u8;
        } else {
            let keep = (tail_len - consumed.len()).min(self.private_tail_len as usize);
            let start = self.private_tail_len as usize - keep;
            self.private_tail
                .copy_within(start..self.private_tail_len as usize, 0);
            self.private_tail[keep..keep + consumed.len()].copy_from_slice(consumed);
            self.private_tail_len = (keep + consumed.len()) as u8;
        }
    }

    fn private_utf8_continuations_owed(&self) -> u8 {
        let tail = &self.private_tail[..self.private_tail_len as usize];
        let mut continuations = 0usize;
        for &byte in tail.iter().rev() {
            if (0x80..=0xbf).contains(&byte) {
                continuations += 1;
            } else {
                break;
            }
        }
        if continuations >= tail.len() {
            return 0;
        }
        let needed: usize = match tail[tail.len() - 1 - continuations] {
            0xc2..=0xdf => 1,
            0xe0..=0xef => 2,
            0xf0..=0xf4 => 3,
            _ => return 0,
        };
        needed.saturating_sub(continuations) as u8
    }

    /// Flush a non-private prefix held across reads when the PTY reaches EOF.
    /// A private completion remains private even without its terminator.
    pub fn finish(&mut self, capture: bool) -> Vec<u8> {
        let output = if capture {
            match self.mode {
                OutputFilterMode::Escape => self.escape_prefix.take(false, true),
                OutputFilterMode::CompletionPrefix { matched } => {
                    let mut bytes = self.escape_prefix.take(false, true);
                    bytes.push(b']');
                    bytes.extend_from_slice(&completion::PREFIX[..matched]);
                    bytes
                }
                OutputFilterMode::Ground | OutputFilterMode::Completion { .. } => Vec::new(),
            }
        } else {
            Vec::new()
        };
        self.mode = OutputFilterMode::Ground;
        self.escape_prefix = EscapePrefix::default();
        self.private_tail_len = 0;
        self.discard_utf8_continuations = 0;
        self.recovery_private_prefix = 0;
        self.recovery_private_started = false;
        output
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Pass,
    Dcs,
    Apc,
    Osc,
}

fn is_graphics_sequence(mode: Mode, seq: &[u8]) -> bool {
    match mode {
        Mode::Dcs => seq.iter().position(|&byte| byte == b'q').is_some_and(|q| {
            seq[..q]
                .iter()
                .all(|byte| byte.is_ascii_digit() || *byte == b';')
        }),
        Mode::Apc => seq.first() == Some(&b'G'),
        Mode::Osc => seq.starts_with(b"1337;File="),
        Mode::Pass => false,
    }
}

/// How a control string was terminated on the wire.
///
/// `EscSt` and `C1St` mean the same thing to the VT engine, but they are
/// different bytes: the raw output tap must replay whichever one actually
/// arrived, and the engine keeps receiving the `ESC \` form it has always been
/// fed (see `raw_st_terminates_a_sequence`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SeqTerminator {
    /// `ESC \` (7-bit ST) — also the value while no sequence is active.
    EscSt,
    /// `BEL` (`0x07`), OSC only.
    Bel,
    /// Raw C1 ST (`0x9c`).
    C1St,
}

impl SeqTerminator {
    /// The bytes as received. `Bel` is only ever recorded for OSC, but the mode
    /// guard is kept so a future DCS/APC path cannot emit a BEL terminator.
    fn bytes(self, mode: Mode) -> &'static [u8] {
        match self {
            Self::Bel if mode == Mode::Osc => b"\x07",
            Self::C1St => b"\x9c",
            _ => b"\x1b\\",
        }
    }
}

struct SequenceContext {
    mode: Mode,
    terminator: SeqTerminator,
    prefix: Vec<u8>,
    defer_graphics: bool,
}

pub struct Extractor {
    mode: Mode,
    pass: Vec<u8>,
    seq: Vec<u8>,
    esc_pending: bool,
    escape_prefix: EscapePrefix,
    seq_prefix: Vec<u8>,
    escape_controls: Vec<u8>,
    st_pending: bool,
    /// Exactly which terminator ended the sequence being finished, so
    /// pass-through bytes echo it and the raw tap can reproduce the original
    /// stream byte for byte.
    term: SeqTerminator,
    kitty_primary: KittyState,
    kitty_alternate: KittyState,
    graphics_screen: GraphicsScreen,
    graphics_epoch: Option<u64>,
    defer_graphics: bool,
    budget: GraphicsBudget,
    seq_reservation: Option<GraphicsReservation>,
    discarding_seq: bool,
    discard_remaining: usize,
    /// Continuation bytes owed by a UTF-8 lead swallowed at the bounded
    /// recovery boundary. They belong to the swallowed lead even though the
    /// control-string state has already returned to pass-through.
    discard_utf8_continuations: u8,
    /// Prefix of a second private OSC seen while recovering from an oversized
    /// sequence. It may straddle the exact recovery boundary, so it cannot be
    /// reclassified as public input until the prefix either completes or
    /// mismatches.
    recovery_private_prefix: u8,
    recovery_private_started: bool,
    raw_tap: bool,
    /// Once the full private namespace prefix is known, malformed ESC
    /// followers must not make its remaining payload visible.
    private_completion: bool,
    completion_prefix: Option<usize>,
    /// Private completion messages that outgrew their cap. Their recovery
    /// window is counted from the read that crossed it, so how the bytes
    /// arrived decides where ordinary output resumes.
    #[cfg(any(test, feature = "fuzzing"))]
    private_overflows: usize,
    /// Rolling tail (≤3 bytes) of the active control string's payload, kept
    /// even while discarding, so a raw `0x9c` can be classified as either a
    /// standalone C1 ST or a UTF-8 continuation byte of an in-progress
    /// multi-byte character (`E2 9C xx` covers the whole U+2700 block —
    /// ✢ ✳ ✶ ✻ ✽ — which Claude Code puts in OSC 0 titles).
    seq_tail: [u8; 3],
    seq_tail_len: u8,
    /// The hostname when this pane's shell started. See [`is_local_host`].
    shell_hostname: Option<String>,
    #[cfg(test)]
    cancel_scan_bytes: usize,
}

impl Default for Extractor {
    fn default() -> Self {
        Self::new()
    }
}

impl Extractor {
    pub fn new() -> Self {
        Self::with_budget(GraphicsBudget::default())
    }

    /// An extractor for a shell that is about to start. It keeps the current
    /// hostname, because the shell puts that name in every OSC 7 report.
    pub fn for_shell() -> Self {
        Self {
            shell_hostname: os_hostname(),
            ..Self::new()
        }
    }

    #[cfg(test)]
    pub(crate) fn isolated() -> Self {
        let budget = GraphicsBudget::isolated(crate::GraphicsLimits::default())
            .expect("default graphics limits are valid");
        Self::with_budget(budget)
    }

    pub(crate) fn with_budget(budget: GraphicsBudget) -> Self {
        Extractor {
            mode: Mode::Pass,
            pass: Vec::with_capacity(8192),
            seq: Vec::new(),
            esc_pending: false,
            escape_prefix: EscapePrefix::default(),
            seq_prefix: Vec::new(),
            escape_controls: Vec::new(),
            st_pending: false,
            term: SeqTerminator::EscSt,
            kitty_primary: KittyState::new(budget.clone()),
            kitty_alternate: KittyState::new(budget.clone()),
            graphics_screen: GraphicsScreen::Primary,
            graphics_epoch: Some(0),
            defer_graphics: false,
            budget,
            seq_reservation: None,
            discarding_seq: false,
            discard_remaining: 0,
            discard_utf8_continuations: 0,
            recovery_private_prefix: 0,
            recovery_private_started: false,
            raw_tap: false,
            private_completion: false,
            completion_prefix: Some(0),
            #[cfg(any(test, feature = "fuzzing"))]
            private_overflows: 0,
            seq_tail: [0; 3],
            seq_tail_len: 0,
            shell_hostname: None,
            #[cfg(test)]
            cancel_scan_bytes: 0,
        }
    }

    /// Include byte-exact copies of consumed, non-private protocols for raw
    /// output subscribers. Plain [`Chunk::Pass`] bytes already serve both
    /// consumers and are never duplicated.
    pub fn set_raw_tap(&mut self, enabled: bool) {
        self.raw_tap = enabled;
    }

    /// Complete a kitty deletion after the terminal core has resolved spatial
    /// placement selectors and uppercase data-lifetime semantics.
    pub fn apply_kitty_delete_result(&mut self, removed: &[PlacementKey], freed_image_ids: &[u32]) {
        self.kitty_mut()
            .apply_delete_result(removed, freed_image_ids);
    }

    /// Complete a Kitty effect after the core reports actual admission.
    pub fn finish_kitty_placement(
        &mut self,
        completion: crate::kitty::PlacementCompletion,
        status: crate::kitty::CommandStatus,
    ) -> Option<crate::kitty::GraphicsReply> {
        let Some((alternate, epoch)) = completion.scope() else {
            return completion.reply(status);
        };
        if epoch.is_none() || epoch != self.graphics_epoch {
            return completion.reply(status);
        }
        let kitty = if alternate {
            &mut self.kitty_alternate
        } else {
            &mut self.kitty_primary
        };
        kitty.finish_placement(completion, status)
    }

    /// Enter the alternate screen, optionally clearing its stored graphics.
    ///
    /// DECSET 47 and 1047 preserve the alternate buffer on entry. DECSET 1049
    /// clears it before switching, and Kitty requires images to follow that
    /// text-buffer boundary while preserving primary-screen graphics.
    pub fn enter_alternate_screen(&mut self, clear: bool) {
        self.advance_graphics_epoch();
        if clear {
            self.kitty_alternate = KittyState::new(self.budget.clone());
        }
        self.graphics_screen = GraphicsScreen::Alternate;
    }

    /// Return to the primary screen, optionally clearing alternate graphics.
    ///
    /// DECRST 47 and 1049 preserve the alternate buffer. DECRST 1047 clears it
    /// before returning to the primary buffer, while 1049 defers its clear to
    /// the next entry so its contents remain available for selection.
    pub fn leave_alternate_screen(&mut self, clear: bool) {
        self.advance_graphics_epoch();
        if clear {
            self.kitty_alternate = KittyState::new(self.budget.clone());
        }
        self.graphics_screen = GraphicsScreen::Primary;
    }

    /// Clear every graphics-protocol object in the active screen.
    ///
    /// This is the cache-clearing behavior required for ED 2. Primary and
    /// alternate stores remain isolated.
    pub fn clear_active_graphics(&mut self) {
        self.advance_graphics_epoch();
        let replacement = KittyState::new(self.budget.clone());
        match self.graphics_screen {
            GraphicsScreen::Primary => self.kitty_primary = replacement,
            GraphicsScreen::Alternate => self.kitty_alternate = replacement,
        }
    }

    /// Reset graphics in both screen buffers, as required by RIS.
    pub fn reset_all_graphics(&mut self) {
        self.advance_graphics_epoch();
        self.kitty_primary = KittyState::new(self.budget.clone());
        self.kitty_alternate = KittyState::new(self.budget.clone());
        self.graphics_screen = GraphicsScreen::Primary;
    }

    /// Drop placement relations whose document-row anchors cannot survive a
    /// column reflow, while retaining transmitted image data and Unicode
    /// virtual-placement prototypes.
    pub fn clear_reflowed_regular_placements(&mut self) {
        self.kitty_primary.clear_relative_placements();
        self.kitty_alternate.clear_relative_placements();
    }

    /// Defer complete graphics strings without parsing or mutating their
    /// buffer-local stores.
    pub fn set_graphics_deferred(&mut self, deferred: bool) {
        self.defer_graphics = deferred;
    }

    /// Consume a saved graphics control at its synchronized-output marker.
    /// Reuse its allocation and lease without disturbing the live PTY parser.
    pub fn replay_graphics_with<F>(&mut self, graphics: DeferredGraphics, handle: F)
    where
        F: FnMut(&mut Self, Chunk),
    {
        let DeferredGraphics {
            mut bytes,
            _reservation: reservation,
        } = graphics;
        // DeferredGraphics is constructed only by finish_seq, with a normalized
        // ESC introducer and either BEL or ESC ST around a complete payload.
        let mode = match bytes[1] {
            b'P' => Mode::Dcs,
            b'_' => Mode::Apc,
            b']' => Mode::Osc,
            _ => unreachable!("deferred graphics introducer"),
        };
        let terminator = if mode == Mode::Osc && bytes.last() == Some(&0x07) {
            SeqTerminator::Bel
        } else {
            SeqTerminator::EscSt
        };
        let payload_end = bytes.len() - terminator.bytes(mode).len();
        bytes.copy_within(2..payload_end, 0);
        bytes.truncate(payload_end - 2);
        let context = SequenceContext {
            mode,
            terminator,
            prefix: Vec::new(),
            defer_graphics: false,
        };
        let mut out = Vec::with_capacity(1);
        let mut sink = OwnedSink(handle);
        self.dispatch_seq(bytes, Some(reservation), context, &mut out, &mut sink);
        self.handle_pending_chunks(&mut out, &mut sink);
    }

    /// Apply a metadata-only quota plan to both screen namespaces. The core
    /// has released its selected placement/animation owners before this call.
    pub fn apply_image_quota(&mut self, victims: &[crate::quota::QuotaKey]) {
        let alternate = self.graphics_screen == GraphicsScreen::Alternate;
        self.kitty_primary.reclaim_quota(victims, alternate);
        self.kitty_alternate.reclaim_quota(victims, !alternate);
    }

    fn advance_graphics_epoch(&mut self) {
        self.graphics_epoch = self.graphics_epoch.and_then(|epoch| epoch.checked_add(1));
    }

    fn kitty(&self) -> &KittyState {
        match self.graphics_screen {
            GraphicsScreen::Primary => &self.kitty_primary,
            GraphicsScreen::Alternate => &self.kitty_alternate,
        }
    }

    fn kitty_mut(&mut self) -> &mut KittyState {
        match self.graphics_screen {
            GraphicsScreen::Primary => &mut self.kitty_primary,
            GraphicsScreen::Alternate => &mut self.kitty_alternate,
        }
    }

    /// The PTY front stage. Plain bytes are most of real output, so each loop
    /// iteration `memchr`-scans (SIMD) to the next byte that can change state
    /// and bulk-copies the run before it with `extend_from_slice`, at most one
    /// reallocation per run. Stop bytes are ESC in pass-through, and ESC, raw
    /// ST, CAN, SUB, and (OSC only) BEL inside a sequence. An ESC or `ESC \`
    /// split across `feed` calls parses the same as an unsplit one.
    /// Quota requests require synchronous registry feedback and are omitted by
    /// this collecting form; use `feed_with` to admit images under pressure.
    pub fn feed(&mut self, input: &[u8]) -> Vec<Chunk> {
        let mut collected = Vec::new();
        self.feed_with(input, |_, chunk| match chunk {
            // Admission completes before `feed` returns; only a synchronous
            // handler can act on this request.
            Chunk::ImageQuota(_) => {}
            chunk => collected.push(chunk),
        });
        collected
    }

    /// How many private completion messages outgrew their cap so far.
    #[cfg(any(test, feature = "fuzzing"))]
    #[doc(hidden)]
    pub fn private_overflows(&self) -> usize {
        self.private_overflows
    }

    /// Feed bytes and handle each completed chunk before parsing the next
    /// control sequence.
    ///
    /// This streaming form is required when a handler feeds state back into
    /// the extractor. In particular, kitty uppercase deletion depends on the
    /// terminal core's placement registry; applying that result before the
    /// next APC preserves wire order when delete and re-place/re-transmit
    /// commands arrive in one PTY read. Quota feedback likewise releases the
    /// chosen registry owners before the same APC admits its decoded pixels.
    pub fn feed_with<F>(&mut self, input: &[u8], handle: F)
    where
        F: FnMut(&mut Self, Chunk),
    {
        let mut sink = OwnedSink(handle);
        self.feed_with_impl::<false, _>(input, &mut sink);
    }

    /// Streaming zero-copy variant of [`Self::feed_with`].
    ///
    /// Emits borrowed [`ChunkRef::Pass`] slices directly from `input` when no
    /// buffered pass bytes are pending and recycles internal `self.pass` /
    /// `self.escape_controls` capacities after owned chunk callbacks return.
    pub fn feed_with_slices<F>(&mut self, input: &[u8], handle: F)
    where
        F: for<'s> FnMut(&mut Self, ChunkRef<'s>),
    {
        let mut sink = SliceSink(handle);
        self.feed_with_impl::<true, _>(input, &mut sink);
    }

    fn feed_with_impl<const SLICE_FAST_PATH: bool, S: FeedSink>(
        &mut self,
        input: &[u8],
        sink: &mut S,
    ) {
        // `finish_seq` and `flush_pass` each emit at most two chunks. Reusing
        // a tiny staging Vec keeps their established, heavily-tested parsing
        // paths intact while still handing chunks off at sequence boundaries.
        let mut out: Vec<Chunk> = Vec::with_capacity(1);
        let mut i = 0usize;
        while i < input.len() {
            if self.mode == Mode::Pass && self.recovery_private_prefix > 0 {
                let matched = self.recovery_private_prefix as usize;
                let byte = input[i];
                if byte == private_osc_start_byte(matched) {
                    i += 1;
                    let next = matched + 1;
                    if next == PRIVATE_OSC_START_LEN {
                        self.start_private_completion();
                    } else {
                        self.recovery_private_prefix = next as u8;
                    }
                    continue;
                }
                // The pre-boundary prefix stays discarded. Let Pass inspect
                // this first mismatching byte again so it can begin a fresh
                // escape sequence if necessary.
                self.recovery_private_prefix = 0;
                continue;
            }
            if self.discard_utf8_continuations > 0 {
                if matches!(input[i], 0x80..=0xbf) {
                    self.discard_utf8_continuations -= 1;
                    i += 1;
                    continue;
                }
                // The swallowed lead was malformed or truncated. The current
                // byte does not belong to it, so dispatch that byte normally.
                self.discard_utf8_continuations = 0;
            }
            match self.mode {
                Mode::Pass => {
                    if self.esc_pending {
                        let b = input[i];
                        i += 1;
                        self.esc_pending = false;
                        self.dispatch_escape_follower(b, &mut out, sink);
                    } else {
                        // Bulk path: everything up to the next ESC is plain.
                        match memchr::memchr(0x1b, &input[i..]) {
                            Some(off) => {
                                if SLICE_FAST_PATH
                                    && off >= 512
                                    && self.pass.is_empty()
                                    && self.escape_controls.is_empty()
                                {
                                    sink.on_pass_slice(self, &input[i..i + off]);
                                } else {
                                    self.pass.extend_from_slice(&input[i..i + off]);
                                }
                                self.esc_pending = true;
                                i += off + 1;
                            }
                            None => {
                                if SLICE_FAST_PATH
                                    && self.pass.is_empty()
                                    && self.escape_controls.is_empty()
                                {
                                    sink.on_pass_slice(self, &input[i..]);
                                } else {
                                    self.pass.extend_from_slice(&input[i..]);
                                }
                                break;
                            }
                        }
                    }
                }
                Mode::Dcs | Mode::Apc | Mode::Osc => {
                    if self.st_pending {
                        let b = input[i];
                        self.st_pending = false;
                        if b == b'\\' {
                            i += 1;
                            self.term = SeqTerminator::EscSt;
                            self.finish_seq(&mut out, sink);
                            self.handle_pending_chunks(&mut out, sink);
                            continue;
                        }
                        // CAN/SUB cancel here too. An ESC arriving mid-string
                        // sets `st_pending` and this branch owns the next byte,
                        // so `ESC CAN` must cancel the string rather than count
                        // as payload and leave it open.
                        if b == 0x18 || b == 0x1a {
                            i += 1;
                            self.cancel_seq();
                            continue;
                        }
                        if self.private_completion {
                            // A malformed ESC follower does not declassify a
                            // private completion payload. A repeated ESC stays
                            // pending; other followers count as payload until a
                            // terminator or bounded recovery. If recovery lands
                            // between them, only the unconsumed suffix becomes
                            // ordinary terminal input.
                            i += 1;
                            let pair = [0x1b, b];
                            let pair = &pair[..if b == 0x1b { 1 } else { 2 }];
                            let consumed = self.consume_seq_bytes(pair);
                            match consumed {
                                0 => self.dispatch_escape_follower(b, &mut out, sink),
                                1 if self.mode == Mode::Pass
                                    && self.recovery_private_prefix > 0 =>
                                {
                                    i -= 1;
                                }
                                1 if b == 0x1b && self.mode == Mode::Pass => {
                                    self.esc_pending = true
                                }
                                1 if b == 0x1b => self.st_pending = true,
                                1 if self.mode == Mode::Pass => self.pass.push(b),
                                1 => i -= 1,
                                _ => {}
                            }
                            self.handle_pending_chunks(&mut out, sink);
                            continue;
                        }
                        // OSC, DCS passthrough, and APC strings all leave their
                        // string state on every ESC, not only ESC \. Drop the
                        // withheld string and interpret this follower through
                        // the same dispatch as a fresh ESC in Pass. This is
                        // immediate while over-limit discard is active too.
                        i += 1;
                        self.cancel_seq();
                        self.dispatch_escape_follower(b, &mut out, sink);
                        self.handle_pending_chunks(&mut out, sink);
                        continue;
                    } else {
                        // Bulk path: sequence bytes run to the next ESC, raw
                        // ST (0x9c), or (OSC only) BEL terminator. A BEL
                        // inside a DCS/APC body is payload.
                        let hay = &input[i..];
                        let terminator = if self.mode == Mode::Osc {
                            memchr::memchr3(0x1b, 0x9c, 0x07, hay)
                        } else {
                            memchr::memchr2(0x1b, 0x9c, hay)
                        };
                        // CAN/SUB cancel the string wherever they appear, so
                        // they are stop bytes too — scanned separately because
                        // `memchr` tops out at three needles.
                        let cancel_hay = &hay[..terminator.unwrap_or(hay.len())];
                        #[cfg(test)]
                        {
                            self.cancel_scan_bytes += cancel_hay.len();
                        }
                        let cancel = memchr::memchr2(0x18, 0x1a, cancel_hay);
                        let stop = match (terminator, cancel) {
                            (Some(t), Some(c)) => Some(t.min(c)),
                            (t, c) => t.or(c),
                        };
                        match stop {
                            Some(off) => {
                                let consumed = self.consume_seq_bytes(&hay[..off]);
                                i += consumed;
                                if consumed < off {
                                    // Bounded discard recovery landed inside
                                    // this run. Reprocess the remainder in
                                    // Pass mode instead of swallowing the
                                    // entire caller-provided buffer.
                                    continue;
                                }
                                if self.mode == Mode::Pass {
                                    // Recovery landed exactly before the stop
                                    // byte. Let Pass mode interpret it instead
                                    // of finishing an already-abandoned
                                    // sequence with an empty accumulator.
                                    continue;
                                }
                                let b = hay[off];
                                if b == 0x9c && self.seq_expects_utf8_continuation() {
                                    // A raw 0x9c that continues an in-progress
                                    // UTF-8 character is payload, not an 8-bit
                                    // ST, matching the downstream VT engine,
                                    // xterm, and Windows Terminal. Cutting here
                                    // would leak the rest of the string to the
                                    // grid as text (stray "C" / stale-row bugs).
                                    let consumed = self.consume_seq_bytes(&hay[off..off + 1]);
                                    i += consumed;
                                    // If the discard-recovery boundary landed on
                                    // this byte the mode is already Pass; either
                                    // way the outer loop re-dispatches correctly.
                                    continue;
                                }
                                i += 1;
                                if b == 0x18 || b == 0x1a {
                                    self.cancel_seq();
                                } else if b == 0x1b {
                                    self.st_pending = true;
                                } else {
                                    self.term = if b == 0x07 {
                                        SeqTerminator::Bel
                                    } else {
                                        SeqTerminator::C1St
                                    };
                                    self.finish_seq(&mut out, sink);
                                }
                            }
                            None => {
                                let consumed = self.consume_seq_bytes(hay);
                                i += consumed;
                            }
                        }
                    }
                }
            }
            self.handle_pending_chunks(&mut out, sink);
        }
        self.flush_pass(&mut out);
        self.handle_pending_chunks(&mut out, sink);
    }

    fn handle_pending_chunks<S: FeedSink>(&mut self, out: &mut Vec<Chunk>, sink: &mut S) {
        for chunk in out.drain(..) {
            sink.on_owned(self, chunk);
        }
    }

    fn flush_pass(&mut self, out: &mut Vec<Chunk>) {
        if !self.pass.is_empty() {
            out.push(Chunk::Pass(std::mem::take(&mut self.pass)));
        }
        if !self.escape_controls.is_empty() {
            out.push(Chunk::Terminal(std::mem::take(&mut self.escape_controls)));
        }
    }

    /// Open a control string, having flushed and *delivered* everything that
    /// came before it.
    ///
    /// The delivery has to happen before the mode changes. `handle` can re-enter
    /// `feed_with` on this same extractor: kettle-core's pass-through handler
    /// runs the VT engine, which fires a DEC 2026 synchronized-update marker,
    /// which replays deferred graphics through `feed_with` again. If the mode
    /// has already moved to `Osc`/`Dcs`/`Apc` by then, that inner call sees a
    /// control string it did not open, treats the replayed bytes' leading ESC as
    /// an in-string escape, cancels the outer string, and returns leaving the
    /// mode at `Pass`. The outer loop then carries on in the wrong mode and
    /// paints the rest of the sequence onto the grid as text.
    ///
    /// Two synchronized graphics frames in one PTY read, the ordinary case for
    /// an animation, are enough to trigger this.
    fn dispatch_escape_follower<S: FeedSink>(&mut self, b: u8, out: &mut Vec<Chunk>, sink: &mut S) {
        if escape_continues(b) {
            if escape_executes(b) {
                if self.raw_tap {
                    self.escape_controls.push(b);
                } else {
                    self.pass.push(b);
                }
            }
            let controls = self.escape_prefix.hold(b);
            if self.raw_tap && !controls.is_empty() {
                self.flush_pass(out);
                out.push(Chunk::Raw(controls));
            }
            self.esc_pending = true;
            return;
        }
        let mode = match b {
            b'P' => Mode::Dcs,
            b'_' => Mode::Apc,
            b']' => Mode::Osc,
            _ => {
                if self.escape_prefix.bytes.is_empty() {
                    self.pass.extend_from_slice(&[0x1b, b]);
                } else {
                    self.flush_pass(out);
                    let mut raw = self.escape_prefix.take(false, self.raw_tap);
                    if self.raw_tap {
                        raw.push(b);
                        out.push(Chunk::Raw(raw));
                        out.push(Chunk::Terminal(vec![0x1b, b]));
                    } else {
                        out.push(Chunk::Pass(vec![0x1b, b]));
                    }
                }
                return;
            }
        };
        self.flush_pass(out);
        // Drain here, not at the bottom of the loop: `handle` must see a parser
        // that is between sequences, not one part-way into opening this string.
        self.handle_pending_chunks(out, sink);
        self.mode = mode;
        self.begin_seq();
        self.seq_prefix = std::mem::take(&mut self.escape_prefix.bytes);
    }

    fn begin_seq(&mut self) {
        self.seq_prefix = Vec::new();
        self.seq.clear();
        self.seq_reservation = None;
        self.discarding_seq = false;
        self.discard_remaining = 0;
        self.discard_utf8_continuations = 0;
        self.recovery_private_prefix = 0;
        self.recovery_private_started = false;
        self.seq_tail_len = 0;
        self.private_completion = false;
        self.completion_prefix = Some(0);
    }

    fn reserve_seq_bytes(&mut self, bytes: usize) -> bool {
        if bytes <= UNMETERED_SEQ_BYTES {
            self.seq_reservation = None;
            return true;
        }
        if let Some(r) = self.seq_reservation.as_mut() {
            r.try_grow_to(bytes)
        } else {
            let Some(r) = self.budget.reserve_transient_cpu(bytes) else {
                return false;
            };
            self.seq_reservation = Some(r);
            true
        }
    }

    fn append_seq(&mut self, bytes: &[u8]) -> bool {
        if bytes.is_empty() {
            return true;
        }
        let Some(new_len) = self.seq.len().checked_add(bytes.len()) else {
            self.bail(0);
            return false;
        };
        let limit = self.budget.limits().sequence_bytes;
        if new_len > limit {
            self.bail(0);
            return false;
        }
        // A shortage of shared memory is not this string's fault, and the
        // string may legitimately run to the sequence limit. Discard through
        // that limit, as an oversized string would be, rather than through
        // only the short resync window, which would resume ground state
        // inside the payload and paint the rest of it as text.
        let room = limit - self.seq.len();
        if new_len > self.seq.capacity() {
            let mut target = if self.seq.is_empty() {
                new_len
            } else {
                new_len
                    .max(self.seq.capacity().saturating_mul(2).max(256))
                    .min(limit)
            };
            if !self.reserve_seq_bytes(target) {
                if target == new_len || !self.reserve_seq_bytes(new_len) {
                    self.bail(room);
                    return false;
                }
                target = new_len;
            }
            if self.seq.try_reserve_exact(target - self.seq.len()).is_err() {
                if target == new_len || self.seq.try_reserve_exact(bytes.len()).is_err() {
                    self.bail(room);
                    return false;
                }
                if !self.reserve_seq_bytes(self.seq.capacity().max(new_len)) {
                    self.bail(room);
                    return false;
                }
            }
        } else if new_len > UNMETERED_SEQ_BYTES
            && self.seq_reservation.is_none()
            && !self.reserve_seq_bytes(self.seq.capacity().max(new_len))
        {
            self.bail(room);
            return false;
        }
        self.seq.extend_from_slice(bytes);
        true
    }

    /// Consume bytes that belong to the active control string. Once the
    /// configured sequence limit is crossed, bytes up to that boundary plus a
    /// bounded recovery window are dropped. If the recovery boundary lands in
    /// this slice, the unconsumed suffix is handled again in Pass mode.
    fn consume_seq_bytes(&mut self, bytes: &[u8]) -> usize {
        if bytes.is_empty() {
            return 0;
        }
        if self.mode == Mode::Osc
            && let Some(mut matched) = self.completion_prefix
        {
            let observed = if self.discarding_seq {
                bytes.len().min(self.discard_remaining)
            } else {
                bytes.len()
            };
            for &byte in &bytes[..observed] {
                if completion::PREFIX[matched] != byte {
                    self.completion_prefix = None;
                    break;
                }
                matched += 1;
                self.completion_prefix = Some(matched);
                if matched == completion::PREFIX.len() {
                    self.private_completion = true;
                    self.completion_prefix = None;
                    break;
                }
            }
        }
        if !self.discarding_seq {
            let room = self
                .budget
                .limits()
                .sequence_bytes
                .saturating_sub(self.seq.len());
            if bytes.len() > room {
                // `append_seq` is intentionally all-or-nothing. Account for
                // the prefix that still fit so recovery starts at the actual
                // configured limit, not at the start of this bulk slice.
                self.bail(room);
            } else if self.append_seq(bytes) {
                self.note_seq_tail(bytes);
                if self.private_completion && self.seq.len() > completion::MAX_MESSAGE_BYTES {
                    self.bail_private();
                }
                return bytes.len();
            }
        }
        self.consume_discard_bytes(bytes)
    }

    /// Remember the last ≤3 payload bytes actually consumed (stored or
    /// discarded) so `seq_expects_utf8_continuation` can classify a raw
    /// `0x9c` stop byte without re-walking the accumulator.
    fn note_seq_tail(&mut self, consumed: &[u8]) {
        if consumed.is_empty() {
            return;
        }
        if consumed.len() >= 3 {
            self.seq_tail
                .copy_from_slice(&consumed[consumed.len() - 3..]);
            self.seq_tail_len = 3;
        } else {
            let keep = (3 - consumed.len()).min(self.seq_tail_len as usize);
            let start = self.seq_tail_len as usize - keep;
            self.seq_tail
                .copy_within(start..self.seq_tail_len as usize, 0);
            self.seq_tail[keep..keep + consumed.len()].copy_from_slice(consumed);
            self.seq_tail_len = (keep + consumed.len()) as u8;
        }
    }

    /// True when the payload consumed so far ends with an incomplete UTF-8
    /// scalar, i.e. the next byte is expected to be a continuation byte. A
    /// raw `0x9c` in that position is character data (✳ = `E2 9C B3`,
    /// 💜 = `F0 9F 92 9C`, 末 = `E6 9C AB`, …), not a C1 ST.
    fn seq_expects_utf8_continuation(&self) -> bool {
        self.seq_utf8_continuations_owed() > 0
    }

    fn seq_utf8_continuations_owed(&self) -> u8 {
        let tail = &self.seq_tail[..self.seq_tail_len as usize];
        let mut cont = 0usize;
        for &b in tail.iter().rev() {
            if (0x80..=0xBF).contains(&b) {
                cont += 1;
            } else {
                break;
            }
        }
        if cont >= tail.len() {
            // Every known byte is a continuation: any lead byte is outside
            // the 3-byte window, so the character is already complete (or
            // the payload is malformed) — treat the 0x9c as a real ST.
            return 0;
        }
        let needed: usize = match tail[tail.len() - 1 - cont] {
            0xC2..=0xDF => 1,
            0xE0..=0xEF => 2,
            0xF0..=0xF4 => 3,
            _ => return 0,
        };
        needed.saturating_sub(cont) as u8
    }

    fn consume_discard_bytes(&mut self, bytes: &[u8]) -> usize {
        let consumed = bytes.len().min(self.discard_remaining);
        self.note_recovery_private(&bytes[..consumed]);
        self.note_seq_tail(&bytes[..consumed]);
        self.discard_remaining -= consumed;
        if self.discard_remaining == 0 {
            let continuations = self.seq_utf8_continuations_owed();
            let prefix = self.recovery_private_prefix;
            let nested_private = self.recovery_private_started;
            self.reset_discard();
            if nested_private {
                self.start_private_completion();
            } else {
                self.recovery_private_prefix = prefix;
                self.discard_utf8_continuations = if prefix == 0 { continuations } else { 0 };
            }
        }
        consumed
    }

    fn note_recovery_private(&mut self, consumed: &[u8]) {
        if self.recovery_private_started {
            return;
        }
        for &byte in consumed {
            let matched = self.recovery_private_prefix as usize;
            if byte == private_osc_start_byte(matched) {
                let next = matched + 1;
                if next == PRIVATE_OSC_START_LEN {
                    self.recovery_private_prefix = 0;
                    self.recovery_private_started = true;
                    return;
                }
                self.recovery_private_prefix = next as u8;
            } else {
                self.recovery_private_prefix = u8::from(byte == 0x1b);
            }
        }
    }

    fn start_private_completion(&mut self) {
        self.mode = Mode::Osc;
        self.begin_seq();
        let consumed = self.consume_seq_bytes(completion::PREFIX);
        debug_assert_eq!(consumed, completion::PREFIX.len());
        debug_assert!(self.private_completion);
    }

    /// Drop an over-budget graphics/control string. The downstream VT engine
    /// never saw its introducer, so forwarding a second full copy is both
    /// unnecessary and would defeat the allocation limit.
    fn bail(&mut self, bytes_before_limit: usize) {
        // Release the backing allocation while its reservation is still held;
        // `clear` alone would retain up to 16 MiB without an active lease.
        self.seq = Vec::new();
        self.seq_reservation = None;
        self.recovery_private_prefix = 0;
        self.recovery_private_started = false;
        self.discarding_seq = true;
        let recovery = self
            .budget
            .limits()
            .sequence_bytes
            .clamp(2, MAX_SEQ_RESYNC_BYTES);
        self.discard_remaining = bytes_before_limit.saturating_add(recovery);
    }

    fn bail_private(&mut self) {
        #[cfg(any(test, feature = "fuzzing"))]
        {
            self.private_overflows += 1;
        }
        self.seq = Vec::new();
        self.seq_reservation = None;
        self.recovery_private_prefix = 0;
        self.recovery_private_started = false;
        self.discarding_seq = true;
        // Keep malformed private metadata out of the grid, but do not let a
        // producer that exits without BEL/ST swallow the pane forever. The
        // independent raw-output filter applies the same bounded recovery to
        // logs and hooks, so both paths resume after one PTY-sized window.
        self.discard_remaining = MAX_SEQ_RESYNC_BYTES;
    }

    fn reset_discard(&mut self) {
        self.seq = Vec::new();
        self.seq_reservation = None;
        self.discarding_seq = false;
        self.discard_remaining = 0;
        self.discard_utf8_continuations = 0;
        self.recovery_private_prefix = 0;
        self.recovery_private_started = false;
        self.st_pending = false;
        self.term = SeqTerminator::EscSt;
        self.mode = Mode::Pass;
        self.private_completion = false;
    }

    /// CAN (0x18) / SUB (0x1a) abandon the control string in progress.
    ///
    /// DEC defines both as immediate cancellation of DCS/OSC/APC/PM/SOS, and
    /// every real terminal implements it. Treated as payload, one stray `0x18`
    /// inside an OSC would leave the extractor waiting for a terminator that
    /// never comes, and the pane would stop updating.
    ///
    /// The accumulated bytes are dropped rather than emitted — a cancelled
    /// string was never a command, and printing its half-finished payload to
    /// the grid is how the "stray text after a truncated title" class of bug
    /// happens.
    fn cancel_seq(&mut self) {
        if self.discarding_seq {
            self.reset_discard();
            return;
        }
        // Release the memory, not just the length. `clear()` keeps the whole
        // capacity (up to the 16 MiB sequence cap), while dropping the
        // reservation tells the graphics budget it is free, so a cancelled
        // near-limit string would keep megabytes the budget counts as reclaimed.
        self.seq = Vec::new();
        let _seq_reservation = self.seq_reservation.take();
        self.mode = Mode::Pass;
        self.private_completion = false;
        self.st_pending = false;
        self.term = SeqTerminator::EscSt;
    }

    fn finish_seq<S: FeedSink>(&mut self, out: &mut Vec<Chunk>, sink: &mut S) {
        if self.discarding_seq {
            self.reset_discard();
            return;
        }
        let seq = std::mem::take(&mut self.seq);
        let reservation = self.seq_reservation.take();
        let context = SequenceContext {
            mode: std::mem::replace(&mut self.mode, Mode::Pass),
            terminator: self.term,
            prefix: std::mem::take(&mut self.seq_prefix),
            defer_graphics: self.defer_graphics,
        };
        self.private_completion = false;
        self.dispatch_seq(seq, reservation, context, out, sink);
    }

    fn dispatch_seq<S: FeedSink>(
        &mut self,
        mut seq: Vec<u8>,
        mut seq_reservation: Option<GraphicsReservation>,
        mut context: SequenceContext,
        out: &mut Vec<Chunk>,
        sink: &mut S,
    ) {
        let mode = context.mode;
        let terminator = context.terminator;

        // Kettle completion messages are private UI metadata. Consume every
        // namespaced message, including malformed or unsupported versions, so
        // candidates and paths never reach the grid, session logs, recordings,
        // or plugin output hooks.
        if mode == Mode::Osc && seq.starts_with(completion::PREFIX) {
            let mut controls = std::mem::take(&mut context.prefix);
            controls.retain(|byte| escape_executes(*byte));
            if self.raw_tap && !controls.is_empty() {
                out.push(Chunk::Raw(controls));
            }
            if let Some(update) = completion::parse(&seq) {
                out.push(Chunk::Completion(update));
            }
            return;
        }

        // OSC 133 shell-integration marks are consumed (not forwarded).
        if mode == Mode::Osc && seq.starts_with(b"133;") {
            self.emit_raw_control(&context, &seq, out);
            if let Some(kind) = parse_prompt(&seq[4..]) {
                out.push(Chunk::Prompt(kind));
            }
            return;
        }
        // OSC 7 cwd report (`7;file://host/abs/path`).
        if mode == Mode::Osc && seq.starts_with(b"7;") {
            self.emit_raw_control(&context, &seq, out);
            let body = &seq[2..];
            if body.len() <= MAX_CWD_REPORT_BYTES
                && let Some(path) = parse_osc7(
                    &String::from_utf8_lossy(body),
                    self.shell_hostname.as_deref(),
                )
                .and_then(safe_reported_cwd)
            {
                out.push(Chunk::Cwd(path));
            }
            return;
        }
        // OSC 9;4 progress report (ConEmu / Windows Terminal taskbar
        // progress). pwsh 7 `Write-Progress` + `winget` emit it; the VT
        // engine ignores it, so consume it here and surface a Progress chunk
        // the UI maps onto the OS taskbar indicator.
        if mode == Mode::Osc && seq.starts_with(b"9;4;") {
            self.emit_raw_control(&context, &seq, out);
            if let Some(p) = parse_osc9_4(&seq) {
                out.push(Chunk::Progress(p));
            }
            return;
        }
        // OSC 9;9;<path> — ConEmu "set working directory" (the Windows
        // convention Windows Terminal also honors). The payload is a PLAIN
        // filesystem path (often double-quoted), NOT a file:// URI like OSC 7.
        // Surfaces the same Chunk::Cwd as OSC 7 (last-writer-wins; both are
        // shell-volunteered truth).
        if mode == Mode::Osc && seq.starts_with(b"9;9;") {
            self.emit_raw_control(&context, &seq, out);
            let body = &seq[4..];
            if body.len() <= MAX_CWD_REPORT_BYTES
                && let Some(path) = parse_osc9_9(body).and_then(safe_reported_cwd)
            {
                out.push(Chunk::Cwd(path));
            }
            return;
        }
        // OSC 9;<message> (iTerm2-style) and OSC 777;notify;<title>;<body>
        // (ConEmu-style) are terminal-to-desktop notification requests. Consume
        // only recognized notify shapes; leave unrelated OSC 777 commands
        // untouched for downstream compatibility.
        if mode == Mode::Osc
            && let Some((title, body)) = parse_protocol_notification(&seq)
        {
            self.emit_raw_control(&context, &seq, out);
            out.push(Chunk::Notification { title, body });
            return;
        }
        let mut terminal_only = false;
        // OSC 1 (icon name) — VTE/alacritty drop it entirely (their
        // dispatch table only matches "0" and "2"), but vim / tmux /
        // ranger / mc emit it to set the *short* title intended for
        // tabs and iconified-window labels. xterm's distinction
        // between icon name and window title isn't useful in modern
        // tabbed terminals, so kitty / iTerm2 / Gnome Terminal /
        // Konsole all treat OSC 1 the same as OSC 2. Rewrite the
        // first byte of the payload from `1` to `2` so VTE picks it
        // up; everything downstream then behaves identically.
        if mode == Mode::Osc && seq.starts_with(b"1;") {
            self.emit_raw_control(&context, &seq, out);
            seq[0] = b'2';
            // Engine-only exactly when a raw consumer already received the
            // untouched original. With nobody tapping, this stays the ordinary
            // single Pass chunk it has always been.
            terminal_only = self.raw_tap;
        }

        let immediate_query = context.defer_graphics
            && mode == Mode::Apc
            && seq.first() == Some(&b'G')
            && std::str::from_utf8(&seq[1..])
                .ok()
                .is_some_and(|body| self.kitty().is_query(body));
        if context.defer_graphics && !immediate_query && is_graphics_sequence(mode, &seq) {
            self.emit_raw_control(&context, &seq, out);
            let terminator_len = if terminator == SeqTerminator::Bel && mode == Mode::Osc {
                1
            } else {
                2
            };
            let Some(raw_len) = seq
                .len()
                .checked_add(2)
                .and_then(|len| len.checked_add(terminator_len))
            else {
                return;
            };
            // DeferredGraphics retains `seq`'s heap allocation until replay, so
            // the reservation must cover `seq.capacity()` (not just `raw_len`).
            let charge = raw_len.max(seq.capacity());
            let mut reservation = match seq_reservation {
                Some(mut reservation) => {
                    if !reservation.try_grow_to(charge) {
                        return;
                    }
                    reservation
                }
                None => {
                    let Some(reservation) = self.budget.reserve_transient_cpu(charge) else {
                        return;
                    };
                    reservation
                }
            };
            if seq.try_reserve_exact(2 + terminator_len).is_err() {
                return;
            }
            if seq.capacity() > charge && !reservation.try_grow_to(seq.capacity()) {
                return;
            }
            let payload_len = seq.len();
            seq.resize(raw_len, 0);
            seq.copy_within(0..payload_len, 2);
            seq[0] = 0x1b;
            seq[1] = match mode {
                Mode::Dcs => b'P',
                Mode::Apc => b'_',
                Mode::Osc => b']',
                Mode::Pass => return,
            };
            if terminator_len == 1 {
                seq[raw_len - 1] = 0x07;
            } else {
                seq[raw_len - 2] = 0x1b;
                seq[raw_len - 1] = b'\\';
            }
            out.push(Chunk::DeferredGraphics(DeferredGraphics {
                bytes: seq,
                _reservation: reservation,
            }));
            return;
        }

        enum R {
            None,
            Reply(crate::kitty::GraphicsReply),
            Img(Placed),
            Del(Delete),
            Virtual {
                id: u32,
                placement: u32,
                img: ImageData,
                cols: u32,
                rows: u32,
                z: i32,
                completion: Option<crate::kitty::PlacementCompletion>,
            },
            Anim {
                id: u32,
                imgs: Vec<ImageData>,
                gaps: Vec<i32>,
                state: crate::kitty::AnimationState,
            },
            Rel {
                id: u32,
                placement: u32,
                img: ImageData,
                parent_img: u32,
                parent_placement: u32,
                h: i32,
                v: i32,
                z: i32,
                params: PlacementParams,
                completion: Option<crate::kitty::PlacementCompletion>,
            },
        }

        let mut raw_emitted = false;
        let mut ordinary_reply = None;
        let mut placement_completion = None;
        let result = match mode {
            Mode::Dcs => {
                // A Sixel DCS is `P1;P2;P3 q <data>`, where the bytes before `q`
                // are only digits and `;`. Requiring that prefix shape stops other
                // DCS strings whose body contains a `q` (DECRQSS `$q...`,
                // XTGETTCAP `+q...`) from being swallowed as tiny spurious
                // images. Those forward verbatim (R::None).
                match seq
                    .iter()
                    .position(|&c| c == b'q')
                    .filter(|&q| seq[..q].iter().all(|&c| c.is_ascii_digit() || c == b';'))
                {
                    Some(qpos) => sixel::decode_with_budget(&seq[qpos + 1..], &self.budget)
                        .map(|i| R::Img(Placed::plain(i)))
                        .unwrap_or(R::None),
                    None => R::None,
                }
            }
            Mode::Apc => {
                if seq.first() == Some(&b'G') {
                    // Kitty control/base64 is ASCII. Reject invalid UTF-8
                    // without allocating a second sequence-sized lossy copy.
                    let Some(body) = std::str::from_utf8(&seq[1..]).ok() else {
                        return;
                    };
                    if let Some(command) = Command::parse(body) {
                        if !self.kitty().is_query_command(&command) {
                            self.advance_graphics_epoch();
                        }
                        if let Some(delete) = self.kitty_mut().retire_retransmission(&command) {
                            self.emit_raw_control(&context, &seq, out);
                            raw_emitted = true;
                            terminal_only = self.raw_tap;
                            out.push(Chunk::DeleteImages(delete));
                            let epoch = self.graphics_epoch;
                            self.handle_pending_chunks(out, sink);
                            // A reentrant reset, screen change, or newer command
                            // supersedes this upload; never restore stale work.
                            if epoch.is_none() || epoch != self.graphics_epoch {
                                return;
                            }
                        }
                        let mut result = self.kitty_mut().feed_command(command);
                        // Taken before any callback runs, so a reentrant
                        // command cannot pick up this upload.
                        let pending = self.kitty_mut().take_pending_transmit();
                        // A multi-chunk retransmission retires the image it
                        // replaces once its final chunk decodes. Owners drop
                        // the old pixels before the replacement is admitted.
                        if let Some(delete) = self.kitty_mut().take_completed_retirement() {
                            if !raw_emitted {
                                self.emit_raw_control(&context, &seq, out);
                                raw_emitted = true;
                                terminal_only = self.raw_tap;
                            }
                            out.push(Chunk::DeleteImages(delete));
                            let epoch = self.graphics_epoch;
                            self.handle_pending_chunks(out, sink);
                            if epoch.is_none() || epoch != self.graphics_epoch {
                                return;
                            }
                        }
                        if let Some(pending) = pending {
                            if let Some(mut request) = self.kitty().quota_request(&pending) {
                                match self.graphics_screen {
                                    GraphicsScreen::Primary => self
                                        .kitty_alternate
                                        .append_quota_metadata(true, &mut request),
                                    GraphicsScreen::Alternate => {
                                        self.kitty_primary.append_quota_metadata(true, &mut request)
                                    }
                                }
                                if !raw_emitted {
                                    self.emit_raw_control(&context, &seq, out);
                                    raw_emitted = true;
                                    terminal_only = self.raw_tap;
                                }
                                out.push(Chunk::ImageQuota(request));
                                let epoch = self.graphics_epoch;
                                self.handle_pending_chunks(out, sink);
                                if epoch.is_none() || epoch != self.graphics_epoch {
                                    return;
                                }
                            }
                            result = self.kitty_mut().complete_transmit(pending);
                        }
                        match result.completion {
                            crate::kitty::CommandCompletion::Finished(reply) => {
                                ordinary_reply = reply.map(crate::kitty::GraphicsReply::from);
                            }
                            crate::kitty::CommandCompletion::Placement(mut completion) => {
                                completion.bind_scope(
                                    self.graphics_screen == GraphicsScreen::Alternate,
                                    self.graphics_epoch,
                                );
                                placement_completion = Some(completion);
                            }
                            crate::kitty::CommandCompletion::NoResponse
                            | crate::kitty::CommandCompletion::Partial => {}
                        }
                        match result.effect {
                            KittyOut::Query(reply) => R::Reply(reply.into()),
                            KittyOut::Place(mut p) => {
                                p.completion = placement_completion.take();
                                R::Img(p)
                            }
                            KittyOut::Delete(delete) => R::Del(delete),
                            // Virtual placements draw nothing at the cursor; the
                            // stored image + box are surfaced so the renderer can
                            // composite them where placeholder cells appear.
                            KittyOut::Virtual { id, placement } => {
                                match (
                                    self.kitty().image(id),
                                    self.kitty().virtual_placement(id, placement),
                                ) {
                                    (Some(img), Some(vp)) => R::Virtual {
                                        id,
                                        placement,
                                        img: img.clone(),
                                        cols: vp.cols,
                                        rows: vp.rows,
                                        z: vp.z,
                                        completion: placement_completion.take(),
                                    },
                                    _ => R::None,
                                }
                            }
                            // Snapshot the full display sequence: base/root
                            // image first, then each transmitted frame, with the
                            // root gap from the control state.
                            KittyOut::Animate { id } => match self.kitty().image(id) {
                                Some(base) => {
                                    let st =
                                        self.kitty().animation(id).copied().unwrap_or_default();
                                    let mut imgs = vec![base.clone()];
                                    let mut gaps = vec![st.root_gap];
                                    for f in self.kitty().frames(id) {
                                        imgs.push(f.img.clone());
                                        gaps.push(f.gap_ms);
                                    }
                                    R::Anim {
                                        id,
                                        imgs,
                                        gaps,
                                        state: st,
                                    }
                                }
                                None => R::None,
                            },
                            // Relative placement: surface the child image + its
                            // parent reference; the renderer resolves the
                            // on-screen position from the parent placement.
                            KittyOut::Relative { id, placement } => {
                                match (
                                    self.kitty().image(id),
                                    self.kitty().relative_placement(id, placement),
                                ) {
                                    (Some(img), Some(rp)) => R::Rel {
                                        id,
                                        placement,
                                        img: img.clone(),
                                        parent_img: rp.parent_img,
                                        parent_placement: rp.parent_placement,
                                        h: rp.h,
                                        v: rp.v,
                                        z: rp.z,
                                        params: rp.params,
                                        completion: placement_completion.take(),
                                    },
                                    _ => R::None,
                                }
                            }
                            KittyOut::None => R::None,
                        }
                    } else {
                        R::None
                    }
                } else {
                    R::None
                }
            }
            Mode::Osc => {
                // Test the iTerm prefix on the raw bytes (byte-exact for an
                // ASCII prefix) before validating UTF-8, so every other OSC
                // (titles, colors, OSC 8 hyperlinks, OSC 52, OSC 104) skips the
                // full-body check.
                if seq.starts_with(b"1337;File=") {
                    std::str::from_utf8(&seq)
                        .ok()
                        .and_then(|body| iterm::decode_with_budget(body, &self.budget))
                        .map(|i| R::Img(Placed::plain(i)))
                        .unwrap_or(R::None)
                } else {
                    R::None
                }
            }
            Mode::Pass => R::None,
        };

        // A completion must not replace an animation refresh.
        let result = if matches!(result, R::None) {
            ordinary_reply.take().map_or(result, R::Reply)
        } else {
            result
        };

        match result {
            R::Reply(reply) => {
                if !raw_emitted {
                    self.emit_raw_control(&context, &seq, out);
                }
                out.push(Chunk::GraphicsReply(reply));
            }
            R::Img(data) => {
                if !raw_emitted {
                    self.emit_raw_control(&context, &seq, out);
                }
                out.push(Chunk::Image(data));
            }
            R::Del(delete) => {
                if !raw_emitted {
                    self.emit_raw_control(&context, &seq, out);
                }
                out.push(Chunk::DeleteImages(delete));
            }
            R::Virtual {
                id,
                placement,
                img,
                cols,
                rows,
                z,
                completion,
            } => {
                if !raw_emitted {
                    self.emit_raw_control(&context, &seq, out);
                }
                out.push(Chunk::VirtualImage {
                    id,
                    placement,
                    img,
                    cols,
                    rows,
                    z,
                    completion,
                });
            }
            R::Anim {
                id,
                imgs,
                gaps,
                state,
            } => {
                if !raw_emitted {
                    self.emit_raw_control(&context, &seq, out);
                }
                out.push(Chunk::Animation {
                    id,
                    imgs,
                    gaps,
                    state,
                });
            }
            R::Rel {
                id,
                placement,
                img,
                parent_img,
                parent_placement,
                h,
                v,
                z,
                params,
                completion,
            } => {
                if !raw_emitted {
                    self.emit_raw_control(&context, &seq, out);
                }
                out.push(Chunk::RelativePlacement {
                    id,
                    placement,
                    img,
                    parent_img,
                    parent_placement,
                    h,
                    v,
                    z,
                    params,
                    completion,
                });
            }
            R::None => {
                if self.raw_tap && !terminal_only && !context.prefix.is_empty() {
                    if !raw_emitted {
                        self.emit_raw_control(&context, &seq, out);
                    }
                    terminal_only = true;
                }
                // Not an image (or unsupported): forward verbatim, terminator
                // included, so the VT engine handles it.
                //
                // The engine has always been fed the `ESC \` form of ST, so a
                // raw C1 ST is still normalized here. That makes the forwarded
                // copy differ from the wire, which raw consumers must not see:
                // when one is listening, hand them the exact bytes and mark the
                // normalized copy terminal-only.
                if self.raw_tap && !terminal_only && terminator == SeqTerminator::C1St {
                    if !raw_emitted {
                        self.emit_raw_control(&context, &seq, out);
                    }
                    terminal_only = true;
                }
                let Some(pass_len) = seq.len().checked_add(4) else {
                    return;
                };
                if let Some(reservation) = seq_reservation.as_mut()
                    && !reservation.try_grow_to(pass_len.max(seq.capacity()))
                {
                    return;
                }
                if seq.try_reserve_exact(4).is_err() {
                    return;
                }
                let body_len = seq.len();
                seq.resize(pass_len, 0);
                seq.copy_within(..body_len, 2);
                seq[0] = 0x1b;
                seq[1] = match mode {
                    Mode::Dcs => b'P',
                    Mode::Apc => b'_',
                    Mode::Osc => b']',
                    Mode::Pass => b' ',
                };
                if terminator == SeqTerminator::Bel && mode == Mode::Osc {
                    seq[body_len + 2] = 0x07;
                    seq.truncate(body_len + 3);
                } else {
                    seq[body_len + 2] = 0x1b;
                    seq[body_len + 3] = b'\\';
                }
                let v = seq;
                out.push(if terminal_only {
                    Chunk::Terminal(v)
                } else {
                    Chunk::Pass(v)
                });
            }
        }
        if let Some(reply) = ordinary_reply {
            out.push(Chunk::GraphicsReply(reply));
        }
    }

    /// Hand raw output consumers the sequence exactly as it arrived.
    ///
    /// Byte identity holds because every field is reproduced, not re-derived:
    /// the introducer is always the two-byte `ESC` form (the extractor never
    /// enters a control string on a C1 introducer, so no 8-bit form can be
    /// normalized away), `seq` is the payload appended verbatim, and the context
    /// records which of BEL / `ESC \` / C1 ST actually closed it.
    ///
    /// A sequence that exceeded the sequence-byte budget was discarded before
    /// reaching here and never reaches the tap either. Because the bounded
    /// payload remains buffered until its terminator, a tap enabled on a later
    /// PTY read receives that in-flight sequence in full rather than a corrupt
    /// suffix.
    fn emit_raw_control(&self, context: &SequenceContext, seq: &[u8], out: &mut Vec<Chunk>) {
        if !self.raw_tap {
            return;
        }
        let introducer = match context.mode {
            Mode::Dcs => b'P',
            Mode::Apc => b'_',
            Mode::Osc => b']',
            Mode::Pass => return,
        };
        let terminator = context.terminator.bytes(context.mode);
        let prefix: &[u8] = if context.prefix.is_empty() {
            &[0x1b]
        } else {
            &context.prefix
        };
        let Some(capacity) = seq.len().checked_add(prefix.len() + 1 + terminator.len()) else {
            return;
        };
        let mut raw = Vec::with_capacity(capacity);
        raw.extend_from_slice(prefix);
        raw.push(introducer);
        raw.extend_from_slice(seq);
        raw.extend_from_slice(terminator);
        out.push(Chunk::Raw(raw));
    }
}

fn parse_osc7(s: &str, shell_hostname: Option<&str>) -> Option<String> {
    parse_osc7_with(s, |host| is_local_host(host, shell_hostname, os_hostname))
}

#[cfg(test)]
fn parse_osc7_with_host(s: &str, local_host: Option<&str>) -> Option<String> {
    parse_osc7_with(s, |host| {
        local_host.is_none_or(|local| same_host(host, local))
    })
}

/// Parse an OSC 9;9 working-directory payload (everything after the `9;9;`).
/// ConEmu's "set working directory" convention sends a PLAIN filesystem path
/// (e.g. `C:\Users\me\proj` or `/home/me/proj`), often double-quoted, NOT a
/// `file://` URI like OSC 7. So it is taken verbatim after unquoting, not
/// URL-decoded. Returns the unquoted path, or `None` if empty. Windows Terminal
/// honors this sequence, so any oh-my-posh / starship / custom prompt a user
/// already configured for WT reports its cwd to kettle for free.
fn parse_osc9_9(payload: &[u8]) -> Option<String> {
    let s = String::from_utf8_lossy(payload);
    let trimmed = s.trim().trim_matches('"').trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Validate a cwd reported by untrusted terminal output before any filesystem
/// lookup or reuse. A Windows UNC or NT object-manager path can trigger an
/// SMB/WebDAV request and credential handshake during a simple existence
/// check, so this is an allowlist rather than a prefix denylist.
///
/// Accepted forms are one-leading-slash POSIX paths, drive-rooted Windows
/// paths, and the local `\\wsl$\` / `\\wsl.localhost\` Plan 9 shares. Drive
/// relative paths, general UNC/NT namespace paths, controls, and oversized
/// values are rejected.
fn safe_reported_cwd(path: String) -> Option<String> {
    // Case-insensitive, because Windows path components are.
    const WSL_P9_SERVERS: [&str; 2] = ["wsl$", "wsl.localhost"];

    if path.is_empty() || path.len() > MAX_REPORTED_CWD_BYTES || path.chars().any(char::is_control)
    {
        return None;
    }

    let is_separator = |c: char| c == '/' || c == '\\';
    let bytes = path.as_bytes();

    // `\\wsl$\Ubuntu\home` — server and share must both be present, and the
    // server must be one of the two names the P9 redirector claims.
    if bytes.len() > 2 && is_separator(path.as_bytes()[0] as char) && is_separator(bytes[1] as char)
    {
        let rest = &path[2..];
        let cut = rest.find(is_separator)?;
        let (server, share) = (&rest[..cut], &rest[cut + 1..]);
        let known = WSL_P9_SERVERS
            .iter()
            .any(|name| server.eq_ignore_ascii_case(name));
        return (known && !share.is_empty()).then_some(path);
    }

    // POSIX-absolute. `/` specifically, not "a separator": a lone leading
    // backslash is not a POSIX root, it is the NT namespace (`\??\UNC\host\share`
    // reaches the redirector with ONE separator) or a Windows path rooted on
    // whichever drive happens to be current. Neither is a working directory
    // anyone reports. The two-separator case was handled above.
    if bytes[0] == b'/' && !bytes.get(1).is_some_and(|&b| b == b'/' || b == b'\\') {
        return Some(path);
    }

    // Drive-rooted: a letter, a colon, then a separator.
    let drive_rooted = bytes.len() > 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && is_separator(bytes[2] as char);
    drive_rooted.then_some(path)
}

/// This machine's name from gethostname(2) or GetComputerNameExW, else
/// `COMPUTERNAME` or `HOSTNAME`. Interactive bash does not export `HOSTNAME`,
/// so the env vars alone would fail open.
fn os_hostname() -> Option<String> {
    gethostname::gethostname()
        .into_string()
        .ok()
        .filter(|h| !h.trim().is_empty())
        .or_else(|| {
            std::env::var("COMPUTERNAME")
                .or_else(|_| std::env::var("HOSTNAME"))
                .ok()
                .filter(|h| !h.trim().is_empty())
        })
}

/// Whether an OSC 7 `host` is this machine. A shell reads the hostname once,
/// at startup, and reports it for life, but macOS renames the host when the
/// network changes. So accept the name this pane's shell started with, and
/// the OS's current name for shells started since. Each pane keeps only its
/// own startup name: pooling them would let a remote host that reuses a name
/// this machine once had pass as local.
fn is_local_host(
    host: &str,
    shell_hostname: Option<&str>,
    current: impl FnOnce() -> Option<String>,
) -> bool {
    if shell_hostname.is_some_and(|name| same_host(host, name)) {
        return true;
    }
    match current() {
        Some(name) => same_host(host, &name),
        // The OS won't say and never did. Accept rather than drop every
        // report that names a host.
        None => shell_hostname.is_none(),
    }
}

/// `host` names `local`, ignoring case. `host.lan` also matches `host`.
fn same_host(host: &str, local: &str) -> bool {
    let local = local.trim();
    host.eq_ignore_ascii_case(local)
        || host
            .split('.')
            .next()
            .is_some_and(|label| label.eq_ignore_ascii_case(local))
}

/// Parse an OSC 7 body in either scheme and validate its hostname.
/// `file://host/path` is percent-encoded. Kitty's `kitty-shell-cwd://host/path`
/// carries raw bytes, NOT percent-encoded; kitty invented the scheme so shells
/// don't have to URL-encode. A report whose host is non-empty, not `localhost`,
/// and not THIS machine is dropped. An ssh session's shell integration reports
/// the REMOTE host's cwd; treating `/home/user` from another machine as a local
/// directory breaks new-tab cwd inheritance and `OpenCwdInFileManager`. Ghostty
/// applies the same check in its stream handler. `is_local` decides what "this
/// machine" means.
fn parse_osc7_with(s: &str, is_local: impl FnOnce(&str) -> bool) -> Option<String> {
    // Split scheme; kitty-shell-cwd paths are used VERBATIM (no decode).
    let (rest, percent_encoded) = if let Some(r) = s.strip_prefix("kitty-shell-cwd://") {
        (r, false)
    } else {
        (s.strip_prefix("file://").unwrap_or(s), true)
    };
    // No path component at all (e.g. `file://localhost` with no trailing
    // slash) is invalid: an OSC 7 cwd starts with `/` (or `/C:/...`).
    let path_start = rest.find('/')?;
    let (host, path) = (&rest[..path_start], &rest[path_start..]);
    let host = host.trim();
    // Someone else's cwd (ssh): reject.
    if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") && !is_local(host) {
        return None;
    }
    if path.is_empty() {
        return None;
    }
    if !percent_encoded {
        return plain_cwd(normalize_drive_path(path.to_string()));
    }
    // Decode into a *byte* buffer first. Shells percent-encode each UTF-8
    // byte of a non-ASCII path individually (zsh's `print -P %d` emits
    // `%C3%A9` for `é`), so the bytes must be reassembled before being read
    // as UTF-8. Pushing each decoded byte as a `char` would turn `é` into `Ã©`.
    let mut bytes = Vec::with_capacity(path.len());
    let b = path.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            // Require BOTH escape bytes to be ASCII hex digits. `u8::from_str_radix`
            // also accepts a leading `+`, so `%+5` would otherwise mis-decode to a
            // byte instead of passing through as literal text.
            && b[i + 1].is_ascii_hexdigit()
            && b[i + 2].is_ascii_hexdigit()
            // Slice the *bytes*, never the &str. Without the hex checks above, a
            // `%` followed by a multibyte UTF-8 char would put `&path[i+1..i+3]`
            // off a char boundary and panic (a hard crash under panic=abort).
            // Both bytes are known ASCII hex here, so from_utf8 / from_str_radix
            // cannot fail, but the chained form stays as a safeguard.
            && let Ok(hex) = std::str::from_utf8(&b[i + 1..i + 3])
            && let Ok(c) = u8::from_str_radix(hex, 16)
        {
            // An encoded separator would join segments after decoding
            // (`%2F%2Fhost/share`, `.%2F..`): not a path a shell reports. A
            // backslash separates only on Windows; on POSIX it is part of a
            // name (`cd 'a\b'` reports `a%5Cb`).
            if c == b'/' || (cfg!(windows) && c == b'\\') {
                return None;
            }
            bytes.push(c);
            i += 3;
            continue;
        }
        bytes.push(b[i]);
        i += 1;
    }
    // Lossy → invalid byte sequences become U+FFFD instead of dropping the
    // whole report; a partly-corrupted path is more useful than no path.
    plain_cwd(normalize_drive_path(
        String::from_utf8_lossy(&bytes).into_owned(),
    ))
}

/// `path` as a reported cwd, checked once decoded: no control character
/// (`%00`, `%0A`), no `..` segment (`%2e%2e`), and no network path (`//host`
/// or `\\host`), which a local shell's working directory never is, except
/// the WSL shares [`safe_reported_cwd`] allows (`//wsl.localhost/Ubuntu`). A
/// backslash separates segments only on Windows.
fn plain_cwd(path: String) -> Option<String> {
    let is_separator = |c: char| c == '/' || (cfg!(windows) && c == '\\');
    let network = path.starts_with("//") || (cfg!(windows) && path.starts_with("\\\\"));
    let wsl_share = network && safe_reported_cwd(path.clone()).is_some();
    let climbs = path.split(is_separator).any(|segment| segment == "..");
    ((!network || wsl_share) && !climbs && !path.chars().any(char::is_control)).then_some(path)
}

/// A Windows drive path travels in URL form as `/C:/Users/x` (leading slash
/// before the drive letter, the WT / Ghostty convention). Strip that slash so
/// the reported cwd is a usable Windows path (`C:/Users/x`; Windows APIs accept
/// forward slashes). Unix paths are untouched.
fn normalize_drive_path(path: String) -> String {
    let b = path.as_bytes();
    if cfg!(windows)
        && b.len() >= 4
        && b[0] == b'/'
        && b[1].is_ascii_alphabetic()
        && b[2] == b':'
        && matches!(b[3], b'/' | b'\\')
    {
        path[1..].to_string()
    } else {
        path
    }
}

/// Parse an OSC 9;4 body (`9;4;<state>[;<pct>]`) into a [`Progress`].
/// Tolerant of a missing/over-range pct (clamped to 100) and surrounding
/// whitespace; an unknown state yields `None` so the sequence is simply
/// dropped rather than mis-rendered.
fn parse_osc9_4(seq: &[u8]) -> Option<Progress> {
    let rest = std::str::from_utf8(seq).ok()?.strip_prefix("9;4;")?;
    let mut parts = rest.split(';');
    let state: u8 = parts.next()?.trim().parse().ok()?;
    let pct = parts
        .next()
        .and_then(|p| p.trim().parse::<u32>().ok())
        .unwrap_or(0)
        .min(100) as u8;
    Some(match state {
        0 => Progress::Clear,
        1 => Progress::Normal(pct),
        2 => Progress::Error(pct),
        3 => Progress::Indeterminate,
        4 => Progress::Warning(pct),
        _ => return None,
    })
}

fn parse_protocol_notification(seq: &[u8]) -> Option<(String, String)> {
    if let Some(rest) = seq.strip_prefix(b"9;") {
        // ConEmu/Windows-Terminal OSC 9 is a structured command namespace
        // (`9;1` progress, `9;2`, `9;3`, `9;4` taskbar progress, …), NOT an
        // iTerm2 free-text notification. The 9;4 / 9;9 carve-outs above catch
        // the two kettle understands; forward the rest downstream rather than
        // firing a spurious notification with a numeric/garbled title. Two
        // structured shapes:
        //   * `<digits>;…`  — a subcommand id followed by `;` and a payload.
        //   * all-digit/whitespace (e.g. a bare `ESC]9;4 ST`) — a subcommand
        //     id with no payload.
        // iTerm2 free text (`9;build finished`, `9;100% done`) has its digits
        // NOT immediately followed by `;`, so it still notifies.
        let lead_digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
        let structured = (lead_digits > 0 && rest.get(lead_digits) == Some(&b';'))
            || (!rest.is_empty()
                && rest
                    .iter()
                    .all(|b| b.is_ascii_digit() || b.is_ascii_whitespace()));
        if structured {
            return None;
        }
        let title = clean_notify_field(rest, false)?;
        return Some((title, String::new()));
    }

    let rest = seq.strip_prefix(b"777;")?;
    let mut parts = rest.splitn(3, |&b| b == b';');
    if !parts.next()?.eq_ignore_ascii_case(b"notify") {
        return None;
    }
    let title = clean_notify_field(parts.next().unwrap_or_default(), false)
        .unwrap_or_else(|| "kettle".to_string());
    let body = clean_notify_field(parts.next().unwrap_or_default(), true).unwrap_or_default();
    Some((title, body))
}

/// A notification field as text a notifier can show: C0/C1 controls, DEL
/// and the Unicode bidi formatting characters (which reorder text and can
/// spoof what a notification says) become whitespace, and every run of
/// whitespace one space, or one newline in a body run that held one.
fn clean_notify_field(bytes: &[u8], allow_newline: bool) -> Option<String> {
    if bytes.is_empty() || bytes.len() > MAX_NOTIFY_FIELD_BYTES {
        return None;
    }
    let mut out = String::with_capacity(bytes.len().min(MAX_NOTIFY_FIELD_BYTES));
    // The whitespace run being collapsed: `Some(true)` once it held a newline.
    let mut run: Option<bool> = None;
    for ch in String::from_utf8_lossy(bytes).chars() {
        if ch.is_whitespace() || ch.is_control() || is_bidi_format(ch) {
            let newline = allow_newline && ch == '\n';
            run = Some(run.unwrap_or(false) || newline);
            continue;
        }
        if let Some(newline) = run.take()
            && !out.is_empty()
        {
            out.push(if newline { '\n' } else { ' ' });
        }
        out.push(ch);
    }
    (!out.is_empty()).then_some(out)
}

/// The Unicode bidi formatting and override characters. They are general
/// category Cf, not `char::is_control`. kettle-config's
/// `ssh_config::is_bidi_format_char` is the same list (a kettle-ui test
/// keeps them equal).
fn is_bidi_format(c: char) -> bool {
    matches!(
        c,
        '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}' | '\u{061C}'
    )
}

fn parse_prompt(rest: &[u8]) -> Option<PromptKind> {
    if rest == b"A;kettle=0" {
        return Some(PromptKind::CorrelationDisabledPromptStart);
    }
    let correlated = || {
        if rest.len() > 96 {
            return None;
        }
        let mut fields = rest.split(|byte| *byte == b';');
        match fields.next()? {
            b"A" if fields.next()? == b"kettle=1" => {
                let shell = crate::CommandShell::parse(fields.next()?.strip_prefix(b"shell=")?)?;
                fields
                    .next()
                    .is_none()
                    .then_some(PromptKind::IntegratedPromptStart(shell))
            }
            b"C" => {
                let token = crate::CommandToken::parse(fields.next()?.strip_prefix(b"kettle=")?)?;
                fields
                    .next()
                    .is_none()
                    .then_some(PromptKind::CorrelatedOutputStart(token))
            }
            b"D" => {
                let code = std::str::from_utf8(fields.next()?)
                    .ok()?
                    .trim()
                    .parse::<i32>()
                    .ok();
                let token = crate::CommandToken::parse(fields.next()?.strip_prefix(b"kettle=")?)?;
                fields
                    .next()
                    .is_none()
                    .then_some(PromptKind::CorrelatedCommandEnd(code, token))
            }
            _ => None,
        }
    };
    if let Some(kind) = correlated() {
        return Some(kind);
    }
    match rest.first()? {
        b'A' => Some(PromptKind::PromptStart),
        b'B' => Some(PromptKind::CommandStart),
        b'C' => Some(PromptKind::OutputStart),
        b'D' => {
            let code = rest
                .splitn(3, |&b| b == b';')
                .nth(1)
                .and_then(|field| std::str::from_utf8(field).ok())
                .and_then(|field| field.trim().parse::<i32>().ok());
            Some(PromptKind::CommandEnd(code))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    /// The cwd-report cap must clear a fully percent-encoded path.
    ///
    /// Rejecting an oversized body before converting it changes no output on
    /// its own — `safe_reported_cwd` refused those paths anyway, just after
    /// the conversion had already allocated. What the cap can break is the
    /// other direction, so that is what this pins: a path inside the 8 KiB
    /// limit whose encoded form is three times as long still reports. Set the
    /// cap to the path limit itself and this fails.
    #[test]
    fn a_fully_percent_encoded_path_still_fits_the_cwd_report_cap() {
        // Separators stay literal, as they do in a real report; everything
        // else is encoded, which is the widest a body can legitimately get.
        let path = format!("/{}", "a".repeat(4000));
        let encoded: String = std::iter::once("/".to_string())
            .chain(path[1..].bytes().map(|b| format!("%{b:02X}")))
            .collect();
        assert!(
            encoded.len() > 8192,
            "the encoded form must exceed the path cap"
        );
        assert!(encoded.len() <= super::MAX_CWD_REPORT_BYTES);

        let mut ex = Extractor::default();
        let chunks = ex.feed(format!("\x1b]7;file://{encoded}\x1b\\").as_bytes());
        assert!(
            chunks
                .iter()
                .any(|c| matches!(c, Chunk::Cwd(p) if *p == path)),
            "an encoded path inside the path limit must still report"
        );
    }

    /// Ordinary cwd reports keep working with the cap in place.
    #[test]
    fn cwd_reports_survive_the_conversion_cap() {
        for (label, input) in [
            ("OSC 7", &b"\x1b]7;file:///home/me/proj\x1b\\"[..]),
            ("OSC 9;9", &b"\x1b]9;9;\"/home/me/proj\"\x1b\\"[..]),
        ] {
            let mut ex = Extractor::default();
            assert!(
                ex.feed(input)
                    .iter()
                    .any(|c| matches!(c, Chunk::Cwd(p) if p == "/home/me/proj")),
                "{label} must still report a cwd"
            );
        }
    }

    #[test]
    fn prompt_metadata_carries_bounded_command_tokens_and_known_shells() {
        let token = crate::CommandToken::parse(b"0123456789abcdef0123456789abcdef").unwrap();
        assert_eq!(
            super::parse_prompt(b"A;kettle=0"),
            Some(PromptKind::CorrelationDisabledPromptStart)
        );
        assert_eq!(
            super::parse_prompt(b"A;kettle=1;shell=bash"),
            Some(PromptKind::IntegratedPromptStart(crate::CommandShell::Bash))
        );
        assert_eq!(
            super::parse_prompt(b"C;kettle=0123456789abcdef0123456789abcdef"),
            Some(PromptKind::CorrelatedOutputStart(token))
        );
        assert_eq!(
            super::parse_prompt(b"D;7;kettle=0123456789abcdef0123456789abcdef"),
            Some(PromptKind::CorrelatedCommandEnd(Some(7), token))
        );
        assert_eq!(
            super::parse_prompt(b"D;7;kettle=bad"),
            Some(PromptKind::CommandEnd(Some(7)))
        );
        assert_eq!(
            super::parse_prompt(b"A;kettle=2;shell=bash"),
            Some(PromptKind::PromptStart)
        );
        assert_eq!(
            super::parse_prompt(b"A;kettle=1;shell=unknown"),
            Some(PromptKind::PromptStart)
        );
        for invalid in [
            &b""[..],
            &b"0123456789abcdef0123456789abcdeg01"[..],
            &b"0123456789abcdef0123456789abcdef00"[..],
        ] {
            assert!(crate::CommandToken::parse(invalid).is_none());
        }
    }

    #[test]
    fn correlation_markers_survive_every_input_split_and_both_terminators() {
        let token = crate::CommandToken::parse(b"0123456789abcdef0123456789abcdef").unwrap();
        for terminator in ["\x07", "\x1b\\"] {
            let wire = format!(
                "before\x1b]133;A;kettle=1;shell=zsh{terminator}\x1b]133;C;kettle={}{terminator}after\x1b]133;D;7;kettle={}{terminator}",
                token.as_str(),
                token.as_str()
            );
            for split in 0..=wire.len() {
                let mut extractor = Extractor::default();
                let mut chunks = extractor.feed(&wire.as_bytes()[..split]);
                chunks.extend(extractor.feed(&wire.as_bytes()[split..]));
                let marks: Vec<_> = chunks
                    .iter()
                    .filter_map(|chunk| match chunk {
                        Chunk::Prompt(kind) => Some(*kind),
                        _ => None,
                    })
                    .collect();
                assert_eq!(
                    marks,
                    [
                        PromptKind::IntegratedPromptStart(crate::CommandShell::Zsh),
                        PromptKind::CorrelatedOutputStart(token),
                        PromptKind::CorrelatedCommandEnd(Some(7), token)
                    ]
                );
                let text: Vec<_> = chunks
                    .iter()
                    .filter_map(|chunk| match chunk {
                        Chunk::Pass(bytes) => Some(bytes.as_slice()),
                        _ => None,
                    })
                    .flatten()
                    .copied()
                    .collect();
                assert_eq!(text, b"beforeafter");
            }
        }
    }

    /// OSC 133 D reads one integer, so it reads it out of the borrowed bytes.
    #[test]
    fn command_end_reports_its_exit_code_without_converting_the_body() {
        let mut ex = Extractor::default();
        assert!(
            ex.feed(b"\x1b]133;D;7\x1b\\")
                .iter()
                .any(|c| matches!(c, Chunk::Prompt(PromptKind::CommandEnd(Some(7))))),
            "the exit code must still be parsed"
        );

        // A body far past any real exit code costs no allocation and yields no
        // code, rather than being converted whole to find that out.
        let mut input = b"\x1b]133;D;".to_vec();
        input.extend(std::iter::repeat_n(0xff, 4096));
        input.extend_from_slice(b"\x1b\\");
        let mut ex = Extractor::default();
        assert!(
            ex.feed(&input)
                .iter()
                .any(|c| matches!(c, Chunk::Prompt(PromptKind::CommandEnd(None)))),
            "a non-numeric body must report no exit code"
        );
    }

    /// CAN/SUB must cancel a control string, or the terminal freezes.
    ///
    /// DEC defines `0x18` and `0x1a` as immediate cancellation of any
    /// DCS/OSC/APC string. Treated as payload, they leave the extractor waiting
    /// for a terminator that never arrives, so ONE stray byte swallows the rest
    /// of the stream and the pane looks hung. Untrusted program output can
    /// contain that byte.
    #[test]
    fn can_and_sub_cancel_a_control_string_instead_of_wedging_it() {
        for cancel in [0x18_u8, 0x1a] {
            for intro in [&b"\x1b]2;"[..], &b"\x1bP"[..], &b"\x1b_"[..]] {
                let mut ex = Extractor::default();
                let mut input = intro.to_vec();
                input.extend_from_slice(b"payload");
                input.push(cancel);
                input.extend_from_slice(b"after\n");

                let chunks = ex.feed(&input);
                let mut plain = Vec::new();
                for c in &chunks {
                    if let Chunk::Pass(b) = c {
                        plain.extend_from_slice(b);
                    }
                }
                assert_eq!(
                    String::from_utf8_lossy(&plain),
                    "after
",
                    "cancel {cancel:#04x} after {intro:?}: output following the                      cancellation must reach the terminal, and the abandoned                      payload must not"
                );

                // And the extractor is back in Pass mode — a later feed is not
                // still being eaten by the abandoned string.
                let more = ex.feed(b"later\n");
                let mut plain2 = Vec::new();
                for c in &more {
                    if let Chunk::Pass(b) = c {
                        plain2.extend_from_slice(b);
                    }
                }
                assert_eq!(
                    String::from_utf8_lossy(&plain2),
                    "later
",
                    "the next chunk must not be swallowed either"
                );
            }
        }
    }

    /// A properly terminated control string must survive INTACT.
    ///
    /// kettle passes non-extracted sequences (an OSC 2 title, say) straight to
    /// the terminal engine, so "it ends with the trailing text" is satisfied
    /// even if the parser breaks and forwards everything blindly. The real
    /// invariant is byte-exactness: a terminated string it does not claim must
    /// come out exactly as it went in, and one it DOES claim must be consumed
    /// and reported.
    #[test]
    fn a_properly_terminated_control_string_survives_intact() {
        for (label, input, want) in [
            (
                "BEL",
                &b"\x1b]2;title\x07visible\r\n"[..],
                &b"\x1b]2;title\x07visible\r\n"[..],
            ),
            (
                "ST",
                &b"\x1b]2;title\x1b\\visible\r\n"[..],
                &b"\x1b]2;title\x1b\\visible\r\n"[..],
            ),
            // An 8-bit ST is deliberately re-emitted in its 7-bit form, so the
            // downstream engine never has to handle the C1 byte. Pinning that
            // normalization is the point of this case.
            (
                "8-bit ST normalized to 7-bit",
                &b"\x1b]2;title\x9cvisible\r\n"[..],
                &b"\x1b]2;title\x1b\\visible\r\n"[..],
            ),
        ] {
            let mut ex = Extractor::default();
            let mut plain = Vec::new();
            for c in ex.feed(input) {
                if let Chunk::Pass(b) = c {
                    plain.extend_from_slice(&b);
                }
            }
            assert_eq!(
                plain.as_slice(),
                want,
                "{label}: a title OSC is not extracted, so it must reach the \
                 engine intact"
            );
        }

        // An OSC kettle DOES claim is consumed and reported, so the engine
        // never sees it. This is the half a pass-through-everything regression
        // would break.
        let mut ex = Extractor::default();
        let mut plain = Vec::new();
        let mut cwd = None;
        for c in ex.feed(b"\x1b]7;file:///tmp\x07visible\r\n") {
            match c {
                Chunk::Pass(b) => plain.extend_from_slice(&b),
                Chunk::Cwd(path) => cwd = Some(path),
                _ => {}
            }
        }
        assert!(cwd.is_some(), "OSC 7 must be reported as a cwd change");
        assert_eq!(
            String::from_utf8_lossy(&plain),
            "visible\r\n",
            "and consumed rather than forwarded"
        );
    }

    /// An ESC in front of the cancel must not reopen the freeze.
    ///
    /// An ESC arriving mid-string sets `st_pending`, and that branch owns the
    /// next byte. If only the bulk path checked for CAN/SUB, `ESC CAN` would
    /// append both bytes as payload and leave the string open, the same hang.
    #[test]
    fn an_escape_before_the_cancel_still_cancels() {
        for cancel in [0x18_u8, 0x1a] {
            for intro in [&b"\x1b]2;"[..], &b"\x1bP"[..], &b"\x1b_"[..]] {
                let mut ex = Extractor::default();
                let mut input = intro.to_vec();
                input.extend_from_slice(b"payload\x1b");
                input.push(cancel);
                input.extend_from_slice(b"after\r\n");

                let mut plain = Vec::new();
                for c in ex.feed(&input) {
                    if let Chunk::Pass(b) = c {
                        plain.extend_from_slice(&b);
                    }
                }
                assert_eq!(
                    String::from_utf8_lossy(&plain),
                    "after\r\n",
                    "ESC then {cancel:#04x} after {intro:?} must cancel, not extend"
                );
            }
        }
    }

    /// Cancelling must return the accumulator's memory, not just its length.
    ///
    /// `clear()` keeps the whole capacity while the budget reservation is
    /// dropped, so the allocator holds megabytes the budget believes it has
    /// reclaimed.
    #[test]
    fn cancelling_a_large_string_releases_its_buffer() {
        let mut ex = Extractor::default();
        let mut input = b"\x1b]2;".to_vec();
        input.extend(std::iter::repeat_n(b'x', 512 * 1024));
        input.push(0x18);
        input.extend_from_slice(b"after\r\n");

        let mut plain = Vec::new();
        for c in ex.feed(&input) {
            if let Chunk::Pass(b) = c {
                plain.extend_from_slice(&b);
            }
        }
        assert_eq!(String::from_utf8_lossy(&plain), "after\r\n");
        assert_eq!(
            ex.seq.capacity(),
            0,
            "the abandoned payload buffer must be freed, not merely emptied"
        );
    }

    use super::{
        Chunk, Extractor, MAX_SEQ_RESYNC_BYTES, PRIVATE_OSC_START_LEN, PrivateOutputFilter,
        PromptKind,
    };
    use crate::kitty::PlacementKey;

    #[test]
    fn cancellation_scan_work_is_linear() {
        let payload = "\u{2733}".repeat(21_000);
        for intro in [&b"\x1b]0;"[..], &b"\x1bPtext;"[..], &b"\x1b_text;"[..]] {
            let mut input = intro.to_vec();
            input.extend_from_slice(payload.as_bytes());
            input.extend_from_slice(b"\x1b\\visible");
            let mut extractor = Extractor::isolated();
            let chunks = extractor.feed(&input);
            assert_eq!(passed(&chunks), input);
            assert!(extractor.cancel_scan_bytes <= input.len());
        }

        let mut input = b"\x1b]777;kettle-completion;".to_vec();
        input.extend_from_slice(payload.as_bytes());
        input.extend_from_slice(b"\x1b\\visible");
        for capture in [false, true] {
            let mut filter = PrivateOutputFilter::default();
            let output = filter.feed(&input, capture);
            assert_eq!(output, if capture { &b"visible"[..] } else { &b""[..] });
            assert!(filter.cancel_scan_bytes <= input.len());
        }
    }

    #[test]
    fn completion_metadata_never_enters_the_raw_tap() {
        let mut extractor = Extractor::default();
        extractor.set_raw_tap(true);
        let input =
            b"before\x1b]777;kettle-completion;1;show;3;completion;0;fish;git;command\x1b\\after";
        let chunks = extractor.feed(input);

        assert!(
            chunks
                .iter()
                .any(|chunk| matches!(chunk, Chunk::Completion(_)))
        );
        let published = chunks
            .iter()
            .filter_map(|chunk| match chunk {
                Chunk::Pass(bytes) | Chunk::Raw(bytes) => Some(bytes.as_slice()),
                _ => None,
            })
            .flatten()
            .copied()
            .collect::<Vec<_>>();
        assert_eq!(published, b"beforeafter");
        assert!(
            !published
                .windows(17)
                .any(|bytes| bytes == b"kettle-completion")
        );
    }

    #[test]
    fn malformed_and_oversized_private_messages_fail_closed() {
        let mut extractor = Extractor::default();
        extractor.set_raw_tap(true);
        let mut input = b"\x1b]777;kettle-completion;1;show;broken".to_vec();
        input.extend(std::iter::repeat_n(
            b'x',
            crate::completion::MAX_MESSAGE_BYTES + 1,
        ));
        input.extend_from_slice(b"\x07visible");

        let chunks = extractor.feed(&input);
        let published = chunks
            .iter()
            .filter_map(|chunk| match chunk {
                Chunk::Pass(bytes) | Chunk::Raw(bytes) => Some(bytes.as_slice()),
                _ => None,
            })
            .flatten()
            .copied()
            .collect::<Vec<_>>();
        assert_eq!(published, b"visible");
        assert!(
            !chunks
                .iter()
                .any(|chunk| matches!(chunk, Chunk::Completion(_)))
        );
    }

    #[test]
    fn private_output_filter_is_byte_exact_except_for_completion_metadata() {
        let mut filter = PrivateOutputFilter::default();
        let parts = [
            &b"before\x1b]133;A\x07mid\x1b]777;kettle-com"[..],
            &b"pletion;1;show;1;completion;;fish;secret;path\x1b\\after"[..],
            &b"\x1b]0;title\x9cend"[..],
        ];
        let mut published = Vec::new();
        for part in parts {
            published.extend(filter.feed(part, true));
        }
        assert_eq!(
            published,
            b"before\x1b]133;A\x07midafter\x1b]0;title\x9cend"
        );
    }

    #[test]
    fn private_output_filter_tracks_private_state_while_capture_is_off() {
        let mut filter = PrivateOutputFilter::default();
        assert!(
            filter
                .feed(b"\x1b]777;kettle-completion;1;show;1;com", false)
                .is_empty()
        );
        assert_eq!(
            filter.feed(b"pletion;;fish;secret;path\x07visible", true),
            b"visible"
        );
    }

    #[test]
    fn private_output_filter_keeps_malformed_escape_suffixes_private() {
        let mut filter = PrivateOutputFilter::default();
        let input = b"before\x1b]777;kettle-completion;1;show;1;completion;;fish;secret;path\x1bXstill-secret\x07after";
        assert_eq!(filter.feed(input, true), b"beforeafter");
    }

    #[test]
    fn parser_and_raw_filter_declassify_the_same_bytes() {
        let cases: &[&[u8]] = &[
            b"before\x1b]777;kettle-completion;1;show;1;completion;;fish;secret;path\x1b\\after",
            b"before\x1b]777;kettle-completion;private\x1bXstill-private\x07after",
            b"before\x1b]777;kettle-completion;private\x1b]not-a-prefix\x07after",
            b"before\x1b]777;kettle-completion;private;\xe2\x9c\xb3;still-private\x07after",
            b"before\x1b]777;kettle-completion;private\x18after",
            b"before\x1b]777;kettle-other;visible\x07after",
        ];
        for input in cases {
            for split in 0..=input.len() {
                let mut extractor = Extractor::default();
                extractor.set_raw_tap(true);
                let mut filter = PrivateOutputFilter::default();
                let mut parsed = Vec::new();
                let mut filtered = Vec::new();
                for part in [&input[..split], &input[split..]] {
                    filtered.extend(filter.feed(part, true));
                    parsed.extend(tapped(&extractor.feed(part)));
                }
                assert_eq!(
                    filtered, parsed,
                    "parser/filter privacy drift at split {split} for {input:?}"
                );
                assert_eq!(
                    filter.finish(true),
                    Vec::<u8>::new(),
                    "complete inputs must leave no withheld prefix"
                );
            }
        }
    }

    #[test]
    fn private_output_filter_flushes_only_non_private_eof_prefixes() {
        let mut filter = PrivateOutputFilter::default();
        assert_eq!(filter.feed(b"tail\x1b]777;kettle-com", true), b"tail");
        assert_eq!(filter.finish(true), b"\x1b]777;kettle-com");

        let mut filter = PrivateOutputFilter::default();
        assert!(
            filter
                .feed(b"\x1b]777;kettle-completion;private", true)
                .is_empty()
        );
        assert!(filter.finish(true).is_empty());
    }

    #[test]
    fn unterminated_oversized_private_output_recovers_after_a_bounded_window() {
        let mut extractor = Extractor::default();
        let mut start = b"\x1b]777;kettle-completion;1;show;1;completion;;fish;".to_vec();
        start.extend(std::iter::repeat_n(
            b'x',
            crate::completion::MAX_MESSAGE_BYTES + 1,
        ));
        assert!(passed(&extractor.feed(&start)).is_empty());

        let mut recovery = vec![b'x'; MAX_SEQ_RESYNC_BYTES];
        recovery.extend_from_slice(b"visible");
        assert_eq!(passed(&extractor.feed(&recovery)), b"visible");

        let mut filter = PrivateOutputFilter::default();
        assert!(filter.feed(&start, true).is_empty());
        let mut filtered_recovery = vec![b'x'; MAX_SEQ_RESYNC_BYTES];
        filtered_recovery.extend_from_slice(b"visible");
        assert_eq!(filter.feed(&filtered_recovery, true), b"visible");

        let mut extractor = Extractor::default();
        extractor.set_raw_tap(true);
        let mut filter = PrivateOutputFilter::default();
        assert_eq!(filter.feed(&start, true), tapped(&extractor.feed(&start)));
        assert_eq!(
            filter.feed(&filtered_recovery, true),
            tapped(&extractor.feed(&filtered_recovery)),
            "the screen and logs must resume on the same byte after bounded recovery"
        );
    }

    #[test]
    fn every_recovery_boundary_offset_keeps_the_next_private_message_private() {
        let mut start = b"\x1b]777;kettle-completion;1;show;1;completion;;fish;".to_vec();
        start.extend(std::iter::repeat_n(
            b'x',
            crate::completion::MAX_MESSAGE_BYTES + 1,
        ));
        let next_private =
            b"\x1b]777;kettle-completion;1;show;2;completion;;fish;secret;path\x07visible";

        let first_offset = MAX_SEQ_RESYNC_BYTES - PRIVATE_OSC_START_LEN - 8;
        let last_offset = MAX_SEQ_RESYNC_BYTES + 8;
        for private_offset in first_offset..=last_offset {
            let mut recovery = vec![b'x'; private_offset];
            recovery.extend_from_slice(next_private);
            let expected_prefix = vec![b'x'; private_offset.saturating_sub(MAX_SEQ_RESYNC_BYTES)];
            let mut expected = expected_prefix;
            expected.extend_from_slice(b"visible");

            for split_at_boundary in [false, true] {
                let mut extractor = Extractor::default();
                extractor.set_raw_tap(true);
                let mut filter = PrivateOutputFilter::default();
                assert_eq!(filter.feed(&start, true), tapped(&extractor.feed(&start)));

                let split = if split_at_boundary {
                    MAX_SEQ_RESYNC_BYTES.min(recovery.len())
                } else {
                    recovery.len()
                };
                let mut filtered = Vec::new();
                let mut parsed = Vec::new();
                for part in [&recovery[..split], &recovery[split..]] {
                    filtered.extend(filter.feed(part, true));
                    parsed.extend(tapped(&extractor.feed(part)));
                }
                assert_eq!(
                    filtered, expected,
                    "private OSC leaked with start offset {private_offset}, split={split_at_boundary}"
                );
                assert_eq!(
                    parsed, expected,
                    "terminal parser leaked with start offset {private_offset}, split={split_at_boundary}"
                );
            }
        }
    }

    #[test]
    fn nested_private_escape_follower_stays_private_at_recovery_boundary() {
        let mut start = b"\x1b]777;kettle-completion;".to_vec();
        start.extend(std::iter::repeat_n(
            b'x',
            crate::completion::MAX_MESSAGE_BYTES + 1,
        ));
        let mut recovery = b"\x1b]777;kettle-completion;".to_vec();
        recovery.resize(MAX_SEQ_RESYNC_BYTES - 1, b'x');
        recovery.extend_from_slice(b"\x1bXsecret\x07visible");
        for size in [1, 7, recovery.len()] {
            let mut ex = Extractor::isolated();
            let mut filter = PrivateOutputFilter::default();
            assert!(passed(&ex.feed(&start)).is_empty());
            assert!(filter.feed(&start, true).is_empty());
            let mut screen = Vec::new();
            let mut recorded = Vec::new();
            for part in recovery.chunks(size) {
                screen.extend(passed(&ex.feed(part)));
                recorded.extend(filter.feed(part, true));
            }
            assert_eq!(recorded, b"visible");
            assert_eq!(
                screen, recorded,
                "escape follower leaked with reads of {size} bytes"
            );
        }
    }

    #[test]
    fn a_nested_private_terminator_ends_recovery_immediately() {
        let mut start = b"\x1b]777;kettle-completion;1;show;1;completion;;fish;".to_vec();
        start.extend(std::iter::repeat_n(
            b'x',
            crate::completion::MAX_MESSAGE_BYTES + 1,
        ));
        let nested = b"\x1b]777;kettle-completion;1;show;2;completion;;fish;secret;path";

        for terminator in [
            &b"\x07"[..],
            &b"\x1b\\"[..],
            &b"\x9c"[..],
            &b"\x18"[..],
            &b"\x1a"[..],
        ] {
            let mut recovery = vec![b'x'; 32];
            recovery.extend_from_slice(nested);
            recovery.extend_from_slice(terminator);
            recovery.extend_from_slice(b"public");

            for split in 0..=recovery.len() {
                let mut extractor = Extractor::default();
                extractor.set_raw_tap(true);
                let mut filter = PrivateOutputFilter::default();
                assert_eq!(filter.feed(&start, true), tapped(&extractor.feed(&start)));

                let mut filtered = Vec::new();
                let mut parsed = Vec::new();
                for part in [&recovery[..split], &recovery[split..]] {
                    filtered.extend(filter.feed(part, true));
                    parsed.extend(tapped(&extractor.feed(part)));
                }
                assert_eq!(
                    filtered, b"public",
                    "raw filter stayed private after {terminator:?} at split {split}"
                );
                assert_eq!(
                    parsed, b"public",
                    "terminal parser stayed private after {terminator:?} at split {split}"
                );
            }
        }
    }

    /// Everything a raw output subscriber (session log, Lua output hook) would
    /// see for one feed, in chunk order.
    fn tapped(out: &[Chunk]) -> Vec<u8> {
        out.iter()
            .filter_map(|chunk| match chunk {
                Chunk::Pass(bytes) | Chunk::Raw(bytes) => Some(bytes.as_slice()),
                _ => None,
            })
            .flatten()
            .copied()
            .collect()
    }

    /// The raw tap exists so a log or plugin still sees protocols Kettle
    /// consumes. "Sees" has to mean the original bytes: a re-serialized copy
    /// would silently rewrite BEL to `ESC \`, drop an 8-bit ST, and make
    /// captures useless as a protocol reference.
    #[test]
    fn the_raw_tap_replays_consumed_protocols_byte_for_byte() {
        for (label, input) in [
            ("osc133 BEL", &b"a\x1b]133;A\x07b"[..]),
            ("osc133 ST", &b"a\x1b]133;A\x1b\\b"[..]),
            ("osc133 C1 ST", &b"a\x1b]133;A\x9cb"[..]),
            ("osc7 BEL", &b"\x1b]7;file://localhost/tmp\x07"[..]),
            ("osc7 C1 ST", &b"\x1b]7;file://localhost/tmp\x9c"[..]),
            ("osc9;4 BEL", &b"\x1b]9;4;1;40\x07"[..]),
            ("osc9;4 C1 ST", &b"\x1b]9;4;1;40\x9c"[..]),
            ("osc9;9 ST", &b"\x1b]9;9;/tmp\x1b\\"[..]),
            ("notification BEL", &b"\x1b]9;hello\x07"[..]),
            ("notification C1 ST", &b"\x1b]777;notify;t;b\x9c"[..]),
            // OSC 1 is rewritten to OSC 2 for the engine; the tap keeps the 1.
            ("osc1 rewrite BEL", &b"\x1b]1;short\x07"[..]),
            ("osc1 rewrite C1 ST", &b"\x1b]1;short\x9c"[..]),
        ] {
            let mut extractor = Extractor::default();
            extractor.set_raw_tap(true);
            let out = extractor.feed(input);
            assert_eq!(
                tapped(&out),
                input,
                "{label}: raw consumers must receive the original bytes"
            );
        }
    }

    /// A pass-through control string is forwarded to the engine in its
    /// `ESC \` form (`raw_st_terminates_a_sequence`), so when a raw consumer is
    /// listening the original 8-bit ST has to reach it separately.
    #[test]
    fn a_c1_terminated_passthrough_stays_exact_for_raw_consumers() {
        let input = b"\x1b]0;title\x9cafter";

        let mut tapping = Extractor::default();
        tapping.set_raw_tap(true);
        let out = tapping.feed(input);
        assert_eq!(tapped(&out), input);
        assert_eq!(
            passed(&out),
            b"after",
            "the normalized copy must be terminal-only, never double-published"
        );
        let engine: Vec<u8> = out
            .iter()
            .filter_map(|chunk| match chunk {
                Chunk::Pass(bytes) | Chunk::Terminal(bytes) => Some(bytes.as_slice()),
                _ => None,
            })
            .flatten()
            .copied()
            .collect();
        assert_eq!(engine, b"\x1b]0;title\x1b\\after");

        // With no subscriber the old single-chunk shape is preserved exactly.
        let mut quiet = Extractor::default();
        let out = quiet.feed(input);
        assert!(!out.iter().any(|chunk| matches!(chunk, Chunk::Raw(_))));
        assert_eq!(passed(&out), b"\x1b]0;title\x1b\\after");
    }

    /// DCS/APC strings reach the tap through the same path, and BEL inside
    /// them is payload rather than a terminator.
    #[test]
    fn dcs_and_apc_strings_reach_the_tap_unchanged() {
        for input in [
            &b"\x1b_Ga=q\x1b\\"[..],
            &b"\x1b_Ga=q\x9c"[..],
            &b"\x1bPnot-sixel\x07body\x1b\\"[..],
        ] {
            let mut extractor = Extractor::default();
            extractor.set_raw_tap(true);
            let out = extractor.feed(input);
            assert_eq!(tapped(&out), input);
        }
    }

    use base64::Engine;

    fn png(w: u32, h: u32) -> Vec<u8> {
        use image::ImageEncoder;
        let pixels = vec![0u8; (w as usize) * (h as usize) * 4];
        let mut buf = Vec::new();
        image::codecs::png::PngEncoder::new(&mut buf)
            .write_image(&pixels, w, h, image::ExtendedColorType::Rgba8)
            .expect("encode test PNG");
        buf
    }

    #[test]
    fn plain_bytes_pass_through_unchanged() {
        let mut ex = Extractor::new();
        let out = ex.feed(b"hello world");
        assert_eq!(out.len(), 1);
        match &out[0] {
            Chunk::Pass(b) => assert_eq!(b, b"hello world"),
            other => panic!("expected Pass, got {other:?}"),
        }
    }

    #[test]
    fn streaming_feed_applies_delete_before_later_apcs_in_the_same_read() {
        let mut ex = Extractor::isolated();
        ex.feed(b"\x1b_Ga=t,i=7,f=32,s=1,v=1;AQIDBA==\x1b\\");

        let input = concat!(
            "\x1b_Ga=d,d=I,i=7,p=9\x1b\\",
            "\x1b_Ga=p,i=7,p=10\x1b\\",
            "\x1b_Ga=t,i=7,f=32,s=1,v=1;AQIDBA==\x1b\\",
            "\x1b_Ga=p,i=7,p=11\x1b\\",
        );
        let mut chunks = Vec::new();
        ex.feed_with(input.as_bytes(), |extractor, chunk| {
            if matches!(chunk, Chunk::DeleteImages(_)) {
                extractor.apply_kitty_delete_result(
                    &[PlacementKey {
                        image_id: 7,
                        placement_id: 9,
                    }],
                    &[7],
                );
            }
            chunks.push(chunk);
        });

        let placements = chunks
            .iter()
            .filter_map(|chunk| match chunk {
                Chunk::Image(placed) => Some(placed.placement_id),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            placements,
            vec![11],
            "the old data must be unavailable immediately, while data transmitted after deletion survives"
        );
    }

    #[test]
    fn deferred_graphics_preserve_wire_bytes_without_mutating_kitty_state() {
        const TRANSMIT: &[u8] = b"\x1b_Ga=t,i=7,f=32,s=1,v=1;AQIDBA==\x1b\\";
        const PUT: &[u8] = b"\x1b_Ga=p,i=7,p=9\x1b\\";

        let mut ex = Extractor::isolated();
        ex.set_graphics_deferred(true);
        let deferred = ex.feed(TRANSMIT);
        assert_eq!(deferred.len(), 1);
        let raw = match &deferred[0] {
            Chunk::DeferredGraphics(graphics) => graphics.as_bytes(),
            other => panic!("expected deferred kitty APC, got {other:?}"),
        };
        assert_eq!(raw, TRANSMIT);

        ex.set_graphics_deferred(false);
        assert!(
            !ex.feed(PUT)
                .iter()
                .any(|chunk| matches!(chunk, Chunk::Image(_))),
            "deferring the transmit must not populate the active kitty store"
        );

        ex.feed(raw);
        assert!(
            ex.feed(PUT)
                .iter()
                .any(|chunk| matches!(chunk, Chunk::Image(placed) if placed.id == Some(7) && placed.placement_id == 9)),
            "replaying the deferred bytes must mutate kitty state at that exact point"
        );
    }

    #[test]
    fn all_supported_graphics_controls_defer_with_exact_terminators() {
        for raw in [
            &b"\x1bPq~\x1b\\"[..],
            &b"\x1b_Ga=d,d=A\x1b\\"[..],
            &b"\x1b]1337;File=inline=1:AAAA\x07"[..],
        ] {
            let mut ex = Extractor::isolated();
            ex.set_graphics_deferred(true);
            let chunks = ex.feed(raw);
            assert_eq!(chunks.len(), 1, "unexpected chunks for {raw:?}");
            match &chunks[0] {
                Chunk::DeferredGraphics(graphics) => assert_eq!(graphics.as_bytes(), raw),
                other => panic!("expected deferred graphics for {raw:?}, got {other:?}"),
            }
        }
    }

    #[test]
    fn deferred_graphics_replay_preserves_partial_parser_and_deferral() {
        let budget = crate::GraphicsBudget::isolated(crate::GraphicsLimits::default()).unwrap();
        let mut ex = Extractor::with_budget(budget.clone());
        ex.set_graphics_deferred(true);
        let mut deferred = ex.feed(b"\x1b_Ga=t,i=7,f=32,s=1,v=1;AQIDBA==\x1b\\");
        let Chunk::DeferredGraphics(graphics) = deferred.pop().unwrap() else {
            panic!("expected a deferred upload");
        };
        ex.set_raw_tap(true);
        assert!(ex.feed(b"\x1b]2;partial").is_empty());
        let mut replayed = Vec::new();
        ex.replay_graphics_with(graphics, |_, chunk| replayed.push(chunk));
        assert!(
            replayed
                .iter()
                .any(|chunk| matches!(chunk, Chunk::GraphicsReply(_)))
        );
        let title = ex.feed(b" title\x07");
        assert_eq!(tapped(&title), b"\x1b]2;partial title\x07");
        assert!(ex.defer_graphics, "replay must not disable later deferral");
        ex.set_graphics_deferred(false);
        assert!(ex.feed(b"\x1b_Ga=p,i=7;\x1b\\").iter().any(|chunk| {
            matches!(chunk, Chunk::Image(placed) if placed.img.rgba[..] == [1, 2, 3, 4])
        }));
        drop((ex, replayed, title));
        assert_eq!(budget.usage(), (0, 0, 0, 0));
    }

    #[test]
    fn deferred_graphics_replay_matches_wire_replay_for_all_protocols() {
        let encoded = base64::engine::general_purpose::STANDARD.encode(png(1, 1));
        let iterm_bel = format!("\x1b]1337;File=inline=1:{encoded}\x07");
        let iterm_st = format!("\x1b]1337;File=inline=1:{encoded}\x1b\\");
        for raw in [
            &b"\x1bPq~\x1b\\"[..],
            &b"\x1b_Ga=d,d=A\x1b\\"[..],
            &b"\x1b_Ga=t,i=7,f=32,s=1,v=1;AQIDBA==\x9c"[..],
            &b"\x1b]1337;File=inline=1:AAAA\x07"[..],
            &b"\x1b]1337;File=inline=1:AAAA\x1b\\"[..],
            iterm_bel.as_bytes(),
            iterm_st.as_bytes(),
        ] {
            let mut ex = Extractor::isolated();
            ex.set_graphics_deferred(true);
            let mut chunks = ex.feed(raw);
            let Chunk::DeferredGraphics(graphics) = chunks.pop().unwrap() else {
                panic!("expected deferred graphics");
            };
            let mut immediate = Extractor::isolated();
            immediate.set_raw_tap(true);
            let expected = immediate.feed(graphics.as_bytes());
            ex.set_raw_tap(true);
            let mut replayed = Vec::new();
            ex.replay_graphics_with(graphics, |_, chunk| replayed.push(chunk));
            assert_eq!(format!("{replayed:?}"), format!("{expected:?}"));
        }
    }

    #[test]
    fn esc_split_across_feeds_still_passes_verbatim() {
        // A lone ESC at the end of one chunk must not be misread as the
        // start of a sequence and dropped — `ESC` + `M` (reverse index) is
        // a plain VT control the engine handles, so it round-trips.
        let mut ex = Extractor::new();
        let mut bytes = Vec::new();
        for c in ex.feed(b"a\x1b") {
            if let Chunk::Pass(b) = c {
                bytes.extend_from_slice(&b);
            }
        }
        for c in ex.feed(b"Mb") {
            if let Chunk::Pass(b) = c {
                bytes.extend_from_slice(&b);
            }
        }
        assert_eq!(bytes, b"a\x1bMb");
    }

    #[test]
    fn osc133_prompt_mark_is_consumed_and_surfaced() {
        // `ESC ] 133 ; A BEL` — a prompt-start mark. It is consumed (not
        // forwarded to the VT engine) and surfaced as a Prompt chunk; the
        // trailing text passes through.
        let mut ex = Extractor::new();
        let out = ex.feed(b"\x1b]133;A\x07$ ");
        assert!(
            matches!(out.first(), Some(Chunk::Prompt(PromptKind::PromptStart))),
            "first chunk should be PromptStart, got {out:?}"
        );
        let passed: Vec<u8> = out
            .iter()
            .filter_map(|c| match c {
                Chunk::Pass(b) => Some(b.clone()),
                _ => None,
            })
            .flatten()
            .collect();
        assert_eq!(passed, b"$ ");
    }

    /// A reported cwd is a claim by whatever is writing to the pane, and kettle
    /// acts on it — `is_dir`, a new tab's working directory, "open in file
    /// manager".
    ///
    /// The sharp case is a UNC path. One line of output sets the pane's cwd to
    /// a server of the attacker's choosing, and on Windows the very next
    /// existence check reaches out over SMB or WebDAV, handing over the
    /// machine's credentials during the handshake — before anything is opened.
    /// `cat`ting a hostile file is enough to send it. Both report channels are
    /// covered, since OSC 7 carries a path just as OSC 9;9 does.
    #[test]
    fn a_reported_cwd_that_would_reach_off_this_machine_is_refused() {
        let refused: &[&[u8]] = &[
            // UNC, the credential-leak shape, in both spellings.
            b"\x1b]9;9;\\\\attacker.example\\share\x07",
            b"\x1b]9;9;//attacker.example/share\x07",
            // Mixed separators reach the same place.
            b"\x1b]9;9;\\/attacker.example/share\x07",
            b"\x1b]9;9;/\\attacker.example\\share\x07",
            // The Windows device and extended-length UNC forms.
            b"\x1b]9;9;\\\\?\\UNC\\attacker.example\\share\x07",
            b"\x1b]9;9;\\\\.\\pipe\\anything\x07",
            // The NT object-manager prefix. ONE leading separator, and it
            // resolves through the same redirector — measured at 69 ms against
            // a share versus 0.2 ms against a local directory. A guard that
            // counted leading separators let this straight through.
            b"\x1b]9;9;\\??\\UNC\\attacker.example\\share\x07",
            b"\x1b]9;9;\\??\\C:\\Windows\x07",
            b"\x1b]9;9;\\??\\GLOBALROOT\\Device\\HarddiskVolume3\\Windows\x07",
            // A UNC server that merely starts like the WSL one.
            b"\x1b]9;9;\\\\wsl$evil.example\\share\x07",
            b"\x1b]9;9;\\\\wsl.localhost.evil.example\\share\x07",
            // The WSL server with no share is not a directory.
            b"\x1b]9;9;\\\\wsl$\x07",
            b"\x1b]9;9;\\\\wsl$\\\x07",
            // Relative and drive-relative are not working directories.
            b"\x1b]9;9;proj\\sub\x07",
            b"\x1b]9;9;C:proj\x07",
            b"\x1b]9;9;..\\..\\elsewhere\x07",
            // Quoted, since prompts quote paths with spaces.
            b"\x1b]9;9;\"\\\\attacker.example\\share\"\x07",
            // And through OSC 7, which carries a path the same way.
            b"\x1b]7;file://localhost//attacker.example/share\x07",
        ];
        for payload in refused {
            let mut ex = Extractor::new();
            let out = ex.feed(payload);
            assert!(
                !out.iter().any(|c| matches!(c, Chunk::Cwd(_))),
                "a cwd reaching off this machine must be refused: {:?} produced {out:?}",
                String::from_utf8_lossy(payload)
            );
        }

        // A control character in a path is not a path, and it corrupts every
        // place the value is later displayed or quoted.
        let mut ex = Extractor::new();
        assert!(
            !ex.feed(b"\x1b]9;9;C:\\ok\x1b]0;title\x07")
                .iter()
                .any(|c| matches!(c, Chunk::Cwd(_))),
            "a cwd carrying a control character must be refused"
        );

        // Ordinary reports still work — the guard must not simply say no.
        for (payload, want) in [
            (
                &b"\x1b]9;9;C:\\Users\\me\\proj\x07"[..],
                "C:\\Users\\me\\proj",
            ),
            (&b"\x1b]9;9;C:/Users/me/proj\x07"[..], "C:/Users/me/proj"),
            (&b"\x1b]9;9;C:\\\x07"[..], "C:\\"),
            (&b"\x1b]9;9;/home/me/proj\x07"[..], "/home/me/proj"),
            (&b"\x1b]9;9;/\x07"[..], "/"),
            // MSYS/Cygwin spell a Windows drive this way.
            (&b"\x1b]9;9;/c/Users/me\x07"[..], "/c/Users/me"),
            // The WSL plan-9 shares are UNC in spelling only. The local P9
            // redirector serves them, with no SMB handshake and no credentials.
            // Microsoft's documented OSC 9;9 WSL integration, which this code
            // exists to harvest, emits exactly this via `wslpath -w "$PWD"`.
            (
                &b"\x1b]9;9;\\\\wsl.localhost\\Ubuntu\\home\\me\x07"[..],
                "\\\\wsl.localhost\\Ubuntu\\home\\me",
            ),
            (
                &b"\x1b]9;9;\\\\wsl$\\Ubuntu\\home\\me\x07"[..],
                "\\\\wsl$\\Ubuntu\\home\\me",
            ),
            // Case-insensitively, since Windows path components are.
            (
                &b"\x1b]9;9;\\\\WSL.LOCALHOST\\Ubuntu\\home\x07"[..],
                "\\\\WSL.LOCALHOST\\Ubuntu\\home",
            ),
            (
                &b"\x1b]7;file://localhost/home/me/proj\x07"[..],
                "/home/me/proj",
            ),
            // Non-ASCII survives intact.
            (
                "\x1b]9;9;/home/me/été/日本\x07".as_bytes(),
                "/home/me/été/日本",
            ),
        ] {
            let mut ex = Extractor::new();
            let out = ex.feed(payload);
            assert!(
                out.iter().any(|c| matches!(c, Chunk::Cwd(p) if p == want)),
                "an ordinary cwd must still be reported: {:?} produced {out:?}",
                String::from_utf8_lossy(payload)
            );
        }
    }

    /// OSC 9;9 (ConEmu "set working directory") is consumed as a Cwd chunk. It
    /// carries a plain path (often quoted), not a file:// URI. The dedicated 9;9
    /// branch must handle it rather than the OSC 9 notification handler. A bare
    /// `OSC 9;<msg>` still notifies, and 9;4 still reports progress.
    #[test]
    fn osc9_9_sets_cwd_without_colliding_with_osc9_notification() {
        let mut ex = Extractor::new();
        // Plain Windows path.
        let out = ex.feed(b"\x1b]9;9;C:\\Users\\me\\proj\x07");
        assert!(
            matches!(out.first(), Some(Chunk::Cwd(p)) if p == "C:\\Users\\me\\proj"),
            "9;9 should emit Cwd, got {out:?}"
        );
        // Quoted path (some prompts wrap it in double quotes).
        let out = ex.feed(b"\x1b]9;9;\"C:\\path with space\"\x07");
        assert!(
            matches!(out.first(), Some(Chunk::Cwd(p)) if p == "C:\\path with space"),
            "quoted 9;9 should unquote, got {out:?}"
        );
        // Forward-slash / Unix path accepted verbatim (no file:// decode).
        let out = ex.feed(b"\x1b]9;9;/home/me/proj\x07");
        assert!(
            matches!(out.first(), Some(Chunk::Cwd(p)) if p == "/home/me/proj"),
            "unix 9;9 should emit Cwd, got {out:?}"
        );
        // REGRESSION: a bare OSC 9;<message> is STILL a notification, not a cwd.
        let out = ex.feed(b"\x1b]9;build finished\x07");
        assert!(
            out.iter().any(|c| matches!(c, Chunk::Notification { .. }))
                && !out.iter().any(|c| matches!(c, Chunk::Cwd(_))),
            "bare OSC 9 must still notify and NOT be a cwd, got {out:?}"
        );
        // OSC 9;4 progress still works (its handler precedes the 9;9 branch).
        let out = ex.feed(b"\x1b]9;4;1;50\x07");
        assert!(
            out.iter().any(|c| matches!(c, Chunk::Progress(_))),
            "9;4 should still be progress, got {out:?}"
        );
    }

    /// Returns the `Pass` bytes of `out`, for the memchr bulk-path regression
    /// guards that pin byte-exact state semantics at every boundary.
    fn passed(out: &[Chunk]) -> Vec<u8> {
        out.iter()
            .filter_map(|c| match c {
                Chunk::Pass(b) => Some(b.clone()),
                _ => None,
            })
            .flatten()
            .collect()
    }

    #[test]
    fn osc7_preserves_trailing_path_whitespace() {
        for report in [
            "kitty-shell-cwd://localhost/tmp/project ",
            "file://localhost/tmp/project%20",
            "file://localhost/tmp/project ",
        ] {
            let mut extractor = Extractor::isolated();
            let chunks = extractor.feed(format!("\x1b]7;{report}\x07").as_bytes());
            let cwd = chunks.into_iter().find_map(|chunk| match chunk {
                Chunk::Cwd(path) => Some(path),
                _ => None,
            });
            assert_eq!(cwd.as_deref(), Some("/tmp/project "));
        }

        let mut extractor = Extractor::isolated();
        let chunks = extractor.feed(b"\x1b]7;kitty-shell-cwd://localhost/tmp/project\t\x07");
        assert!(!chunks.iter().any(|chunk| matches!(chunk, Chunk::Cwd(_))));
    }

    /// As in Ghostty, OSC 7 accepts the kitty-shell-cwd scheme (raw path, no
    /// percent-decode) and validates the hostname. A remote host's cwd (ssh
    /// shell integration) must be DROPPED, not adopted.
    #[test]
    fn osc7_kitty_scheme_and_hostname_validation() {
        use super::parse_osc7_with_host;
        // kitty scheme: path verbatim, no decode (a literal `%20` stays).
        assert_eq!(
            parse_osc7_with_host("kitty-shell-cwd://myhost/home/u/dir%20x", Some("myhost")),
            Some("/home/u/dir%20x".to_string())
        );
        // file scheme still percent-decodes.
        assert_eq!(
            parse_osc7_with_host("file://myhost/home/u/dir%20x", Some("myhost")),
            Some("/home/u/dir x".to_string())
        );
        // Empty host + localhost are always local.
        assert_eq!(
            parse_osc7_with_host("file:///tmp", Some("myhost")),
            Some("/tmp".to_string())
        );
        assert_eq!(
            parse_osc7_with_host("file://localhost/tmp", Some("myhost")),
            Some("/tmp".to_string())
        );
        // Case-insensitive + FQDN-first-label matches count as local.
        assert_eq!(
            parse_osc7_with_host("file://MyHost/tmp", Some("myhost")),
            Some("/tmp".to_string())
        );
        assert_eq!(
            parse_osc7_with_host("file://myhost.lan/tmp", Some("myhost")),
            Some("/tmp".to_string())
        );
        // ANOTHER machine's report is rejected (the ssh case).
        assert_eq!(
            parse_osc7_with_host("file://buildbox/home/u", Some("myhost")),
            None
        );
        // A host with NO path component (no slash) is not a usable cwd. Reject
        // it rather than emit a bogus relative cwd like "localhost".
        assert_eq!(
            parse_osc7_with_host("file://localhost", Some("myhost")),
            None
        );
        assert_eq!(parse_osc7_with_host("file://myhost", Some("myhost")), None);
        assert_eq!(
            parse_osc7_with_host("kitty-shell-cwd://buildbox/home/u", Some("myhost")),
            None
        );
        // Unknown local name: named hosts are accepted (can't validate).
        assert_eq!(
            parse_osc7_with_host("file://buildbox/home/u", None),
            Some("/home/u".to_string())
        );
        // Windows drive paths arrive URL-form (`/C:/…`) and normalize to a
        // usable path; the drive colon may be percent-encoded by strict
        // encoders ([uri]::EscapeDataString in the pwsh snippet).
        assert_eq!(
            parse_osc7_with_host("file://myhost/C:/Users/k/dir", Some("myhost")),
            Some(
                if cfg!(windows) {
                    "C:/Users/k/dir"
                } else {
                    "/C:/Users/k/dir"
                }
                .to_string()
            )
        );
        assert_eq!(
            parse_osc7_with_host("file://myhost/C%3A/Users/k/dir%20x", Some("myhost")),
            Some(
                if cfg!(windows) {
                    "C:/Users/k/dir x"
                } else {
                    "/C:/Users/k/dir x"
                }
                .to_string()
            )
        );
        // A plain unix root path is untouched by drive normalization.
        assert_eq!(
            parse_osc7_with_host("file:///c", Some("myhost")),
            Some("/c".to_string())
        );
    }

    /// macOS can rename a Mac from `<name>-MacBook-Pro.local` to `Mac` when its
    /// network changes. Shells started before and after the rename report
    /// different names, and both are this machine.
    #[test]
    fn a_renamed_host_still_counts_as_this_machine() {
        use super::is_local_host;
        let renamed = || Some("Mac".to_string());
        let started_before = Some("Office-MacBook-Pro.local");

        assert!(is_local_host(
            "Office-MacBook-Pro.local",
            started_before,
            renamed
        ));
        assert!(
            is_local_host("Mac", started_before, renamed),
            "a shell started since"
        );
        assert!(
            !is_local_host("buildbox", started_before, renamed),
            "an ssh session's host"
        );
    }

    /// If this machine was once `old-name` and a pane's shell started under
    /// it, an ssh session to a real host called `old-name` in a newer pane must
    /// still be refused. Only a pane's own startup name counts.
    #[test]
    fn another_panes_old_hostname_does_not_count() {
        let osc7 = b"\x1b]7;file://old-name/srv/remote\x1b\\";
        let mut started_as_old_name = Extractor::new();
        started_as_old_name.shell_hostname = Some("old-name".into());
        let mut started_since = Extractor::new();
        started_since.shell_hostname = Some("laptop".into());

        let cwd = |ex: &mut Extractor| {
            ex.feed(osc7).into_iter().find_map(|chunk| match chunk {
                Chunk::Cwd(path) => Some(path),
                _ => None,
            })
        };
        assert_eq!(cwd(&mut started_as_old_name), Some("/srv/remote".into()));
        assert_eq!(cwd(&mut started_since), None);
    }

    #[test]
    fn an_unknowable_hostname_is_accepted_only_when_none_was_ever_known() {
        use super::is_local_host;
        assert!(is_local_host("buildbox", None, || None));
        assert!(!is_local_host("buildbox", Some("Mac"), || None));
    }

    #[test]
    fn bel_inside_dcs_is_payload_not_terminator() {
        // BEL terminates OSC only; inside a DCS body it is payload. The
        // non-sixel DCS is forwarded verbatim (ESC \ terminated), BEL intact.
        let mut ex = Extractor::new();
        let out = ex.feed(b"\x1bPnot-sixel\x07body\x1b\\after");
        assert_eq!(passed(&out), b"\x1bPnot-sixel\x07body\x1b\\after");
    }

    #[test]
    fn raw_st_terminates_a_sequence() {
        // 0x9c (raw C1 ST) ends an OSC, and the forwarded copy is
        // re-terminated with ESC \.
        let mut ex = Extractor::new();
        let out = ex.feed(b"\x1b]2;title\x9cafter");
        assert_eq!(passed(&out), b"\x1b]2;title\x1b\\after");
    }

    #[test]
    fn utf8_continuation_0x9c_inside_osc_is_payload_not_st() {
        // ✳ (U+2733) = E2 9C B3 — every U+2700-block glyph Claude Code puts
        // in its OSC 0 title carries 0x9C as a continuation byte. The scan
        // must not cut the title there: the OSC forwards verbatim and no
        // residue leaks to the grid (the stray-"C" / stale-row bug).
        let mut ex = Extractor::new();
        let out = ex.feed(b"\x1b]0;\xe2\x9c\xb3 Claude Code\x07after");
        assert_eq!(passed(&out), b"\x1b]0;\xe2\x9c\xb3 Claude Code\x07after");
    }

    #[test]
    fn utf8_continuation_0x9c_split_across_feeds_is_payload() {
        // The lead byte arrives in one PTY read, the 0x9C continuation in
        // the next: the rolling tail must survive the chunk boundary.
        let mut ex = Extractor::new();
        let mut out = ex.feed(b"\x1b]0;\xe2");
        out.extend(ex.feed(b"\x9c\xb3 t\x07"));
        assert_eq!(passed(&out), b"\x1b]0;\xe2\x9c\xb3 t\x07");
    }

    #[test]
    fn utf8_continuation_0x9c_inside_dcs_is_payload() {
        // The same applies to the memchr2 (DCS/APC) arm: 末 (U+672B) =
        // E6 9C AB. The non-sixel DCS forwards verbatim, uncut.
        let mut ex = Extractor::new();
        let out = ex.feed(b"\x1bPnot-sixel \xe6\x9c\xab\x1b\\after");
        assert_eq!(passed(&out), b"\x1bPnot-sixel \xe6\x9c\xab\x1b\\after");
    }

    #[test]
    fn utf8_final_byte_0x9c_of_4byte_char_is_payload() {
        // 💜 (U+1F49C) = F0 9F 92 9C — the 0x9C is the FINAL continuation
        // byte, classified via the full 3-byte look-back window.
        let mut ex = Extractor::new();
        let out = ex.feed(b"\x1b]0;\xf0\x9f\x92\x9c\x07x");
        assert_eq!(passed(&out), b"\x1b]0;\xf0\x9f\x92\x9c\x07x");
    }

    #[test]
    fn standalone_raw_st_still_terminates_after_complete_multibyte_char() {
        // A COMPLETE UTF-8 char followed by a raw 0x9C: the first 0x9C (in
        // ✳) is payload, the second is a standalone C1 ST and still
        // terminates — legacy 8-bit-ST emitters keep working.
        let mut ex = Extractor::new();
        let out = ex.feed(b"\x1b]2;\xe2\x9c\xb3\x9cafter");
        assert_eq!(passed(&out), b"\x1b]2;\xe2\x9c\xb3\x1b\\after");
    }

    #[test]
    fn osc_split_across_feeds_is_reassembled() {
        // The sequence accumulator must survive a chunk boundary mid-body
        // (the bulk path's no-terminator arm) and mid-ESC-\ terminator.
        let mut ex = Extractor::new();
        let mut out = ex.feed(b"\x1b]133;");
        out.extend(ex.feed(b"A"));
        out.extend(ex.feed(b"\x1b"));
        out.extend(ex.feed(b"\\x"));
        assert!(
            out.iter()
                .any(|c| matches!(c, Chunk::Prompt(PromptKind::PromptStart))),
            "prompt mark should survive the split, got {out:?}"
        );
        assert_eq!(passed(&out), b"x");
    }

    #[test]
    fn non_st_escape_aborts_osc_and_dispatches_the_fresh_escape() {
        let input = b"\x1b]2;a\x1bzb\x07after";
        for split in 0..=input.len() {
            let mut ex = Extractor::new();
            let mut out = ex.feed(&input[..split]);
            out.extend(ex.feed(&input[split..]));
            assert_eq!(passed(&out), b"\x1bzb\x07after", "split {split}");
        }
    }

    #[test]
    fn non_st_escape_aborts_dcs_and_apc_immediately() {
        for intro in [&b"\x1bP"[..], &b"\x1b_"[..]] {
            let mut input = intro.to_vec();
            input.extend_from_slice(b"payload\x1bcVISIBLE");
            for split in 0..=input.len() {
                let mut ex = Extractor::new();
                let mut out = ex.feed(&input[..split]);
                out.extend(ex.feed(&input[split..]));
                assert_eq!(
                    passed(&out),
                    b"\x1bcVISIBLE",
                    "{intro:?}, split {split}: the fresh escape must reach the terminal"
                );
            }

            // The follower is dispatched as a fresh escape introducer, not as
            // payload in the abandoned string.
            let mut starts_osc = intro.to_vec();
            starts_osc.extend_from_slice(b"payload\x1b]2;title\x07VISIBLE");
            let mut ex = Extractor::new();
            assert_eq!(passed(&ex.feed(&starts_osc)), b"\x1b]2;title\x07VISIBLE");
        }
    }

    /// ConEmu/Windows-Terminal OSC 9 subcommands (`9;1`, `9;2`, `9;3`, bare
    /// `9;4`, …) are structured commands, NOT iTerm2 free-text notifications.
    /// They forward downstream instead of firing a spurious desktop notification
    /// with a numeric/garbled title. iTerm2 free text (digits not directly
    /// followed by `;`) must STILL notify.
    #[test]
    fn osc9_conemu_subcommands_do_not_notify() {
        let mut ex = Extractor::new();
        for seq in [
            &b"\x1b]9;1;x\x07"[..],
            &b"\x1b]9;2;x\x07"[..],
            &b"\x1b]9;3;x\x07"[..],
        ] {
            let out = ex.feed(seq);
            assert!(
                !out.iter().any(|c| matches!(c, Chunk::Notification { .. })),
                "structured OSC 9 subcommand must not notify: {seq:?} → {out:?}"
            );
        }
        // A bare `ESC]9;4 ST` (all-digit/whitespace remainder, no payload) must
        // not notify either — it is a degenerate progress/clear command.
        let out = ex.feed(b"\x1b]9;4\x07");
        assert!(
            !out.iter().any(|c| matches!(c, Chunk::Notification { .. })),
            "bare OSC 9;4 must not notify, got {out:?}"
        );
        // iTerm2 free-text notifications STILL fire (digits not followed by `;`).
        let out = ex.feed(b"\x1b]9;build finished\x07");
        assert!(
            out.iter().any(|c| matches!(
                c,
                Chunk::Notification { title, .. } if title == "build finished"
            )),
            "iTerm2 free-text OSC 9 must still notify, got {out:?}"
        );
        let out = ex.feed(b"\x1b]9;100% done\x07");
        assert!(
            out.iter().any(|c| matches!(
                c,
                Chunk::Notification { title, .. } if title == "100% done"
            )),
            "OSC 9 free text beginning with digits (not followed by `;`) must notify, got {out:?}"
        );
    }

    /// An over-budget string is consumed without forwarding a second full copy.
    /// Discarding lasts through its real terminator; the next sequence parses.
    #[test]
    fn over_budget_osc_is_discarded_and_does_not_desync() {
        let limits = crate::GraphicsLimits {
            sequence_bytes: 64,
            ..crate::GraphicsLimits::default()
        };
        let budget = crate::GraphicsBudget::isolated(limits).unwrap();
        let mut ex = Extractor::with_budget(budget);
        let mut input = Vec::new();
        input.extend_from_slice(b"\x1b]2;");
        input.extend(std::iter::repeat_n(b'A', limits.sequence_bytes + 16));
        let out = ex.feed(&input);
        assert!(
            out.is_empty(),
            "over-budget bytes must not be copied to Pass"
        );
        let out = ex.feed(b"discarded\x07\x1b]133;A\x07ok");
        assert!(
            out.iter()
                .any(|c| matches!(c, Chunk::Prompt(PromptKind::PromptStart))),
            "a clean sequence after the discarded OSC must parse, got {out:?}"
        );
        assert_eq!(passed(&out), b"ok");
    }

    /// A completion message is private from its prefix however it arrives.
    /// A read that carried it past the sequence limit in one go once bailed
    /// before the prefix was seen, so an ESC inside it ended the string and
    /// the rest reached the grid; read byte by byte, the same bytes stayed
    /// private. Found by the `vt` fuzz target.
    #[test]
    fn an_oversized_completion_message_is_private_however_it_arrives() {
        let limits = crate::GraphicsLimits {
            sequence_bytes: 64,
            ..crate::GraphicsLimits::default()
        };
        // Past the 64-byte limit, with the ESC inside the recovery window.
        let mut input = b"\x1b]777;kettle-completion;1;show;1;completion;;fish;".to_vec();
        input.extend(std::iter::repeat_n(b'x', 30));
        input.extend_from_slice(b"\x1b[31msecret\x07after");
        let read = |sizes: usize| {
            let budget = crate::GraphicsBudget::isolated(limits).unwrap();
            let mut ex = Extractor::with_budget(budget);
            input
                .chunks(sizes)
                .flat_map(|piece| passed(&ex.feed(piece)))
                .collect::<Vec<u8>>()
        };
        let whole = read(input.len());
        assert_eq!(whole, b"after", "one read leaked the private payload");
        for size in [1, 2, 3, 7, 64] {
            assert_eq!(read(size), whole, "reads of {size} bytes");
        }
    }

    /// An extractor whose process graphics account other terminals have filled.
    fn extractor_with_exhausted_process_account() -> (Extractor, Vec<crate::GraphicsReservation>) {
        let limits = crate::GraphicsLimits::default();
        let budget = crate::GraphicsBudget::isolated(limits).unwrap();
        let held = (0..limits.process_cpu_bytes / limits.retained_bytes)
            .map(|_| {
                budget
                    .query_scope()
                    .reserve_retained_cpu(limits.retained_bytes)
                    .unwrap()
            })
            .collect();
        assert!(budget.reserve_transient_cpu(1).is_none());
        (Extractor::with_budget(budget), held)
    }

    #[cfg(unix)]
    #[test]
    fn osc7_preserves_posix_paths_that_resemble_drive_prefixes() {
        for path in ["/a:work", "/C:/work", "/C:"] {
            let mut ex = Extractor::isolated();
            let chunks = ex.feed(format!("\x1b]7;file://localhost{path}\x07").as_bytes());
            assert!(
                chunks
                    .iter()
                    .any(|chunk| matches!(chunk, Chunk::Cwd(cwd) if cwd == path)),
                "OSC 7 must preserve the POSIX path {path}: {chunks:?}"
            );
        }
    }

    #[test]
    fn private_messages_keep_the_last_repeated_escape_pending() {
        let input = b"\x1b]777;kettle-completion;x\x1b\x1b\\visible";
        for size in 1..=input.len() {
            let mut ex = Extractor::isolated();
            let mut filter = PrivateOutputFilter::default();
            let mut screen = Vec::new();
            let mut recorded = Vec::new();
            for part in input.chunks(size) {
                screen.extend(passed(&ex.feed(part)));
                recorded.extend(filter.feed(part, true));
            }
            assert_eq!(
                screen, b"visible",
                "extractor missed ST with reads of {size} bytes"
            );
            assert_eq!(
                recorded, b"visible",
                "output filter missed ST with reads of {size} bytes"
            );
        }
    }

    #[test]
    fn completion_privacy_survives_sequence_reservation_failure() {
        let mut input = b"\x1b]777;kettle-completion;".to_vec();
        input.extend(std::iter::repeat_n(b'x', super::UNMETERED_SEQ_BYTES + 1));
        input.extend_from_slice(b"\x1b[31msecret\x07visible");
        for split in 0..=2 + crate::completion::PREFIX.len() {
            let (mut ex, _held) = extractor_with_exhausted_process_account();
            let mut output = passed(&ex.feed(&input[..split]));
            output.extend(passed(&ex.feed(&input[split..])));
            assert_eq!(
                output, b"visible",
                "private payload leaked at split {split}"
            );
        }
    }

    /// Other panes holding all image memory must not stop this pane's
    /// ordinary control strings from parsing.
    #[test]
    fn small_control_strings_parse_while_the_shared_account_is_full() {
        let (mut ex, _held) = extractor_with_exhausted_process_account();
        let out = ex.feed(b"\x1b]133;A\x07ok");
        assert!(
            out.iter()
                .any(|c| matches!(c, Chunk::Prompt(PromptKind::PromptStart))),
            "OSC 133 must parse with the graphics account full, got {out:?}"
        );
        assert_eq!(passed(&out), b"ok");
        let ordinary = b"\x1b]2;title\x07\x1b]8;;https://example.test\x07link\x1b]8;;\x07plain";
        assert_eq!(
            passed(&ex.feed(ordinary)),
            ordinary,
            "titles and hyperlink boundaries must survive graphics exhaustion"
        );
    }

    /// A string refused for lack of shared memory is dropped through its real
    /// terminator. Recovering after only the resync window would resume ground
    /// state inside the payload and paint the rest of it on the grid.
    #[test]
    fn a_string_refused_for_memory_does_not_leak_its_payload() {
        let mut input = b"\x1b]2;".to_vec();
        input.extend(std::iter::repeat_n(b'A', 2 * MAX_SEQ_RESYNC_BYTES));
        input.extend_from_slice(b"\x07ok");
        for size in [input.len(), 4096, 7] {
            let (mut ex, _held) = extractor_with_exhausted_process_account();
            let text: Vec<u8> = input
                .chunks(size)
                .flat_map(|piece| passed(&ex.feed(piece)))
                .collect();
            assert_eq!(text, b"ok", "reads of {size} bytes");
        }
    }

    /// DCS uses the same bounded discard path and recognizes its `ESC \` end.
    #[test]
    fn over_budget_dcs_discards_through_esc_backslash() {
        let limits = crate::GraphicsLimits {
            sequence_bytes: 64,
            ..crate::GraphicsLimits::default()
        };
        let budget = crate::GraphicsBudget::isolated(limits).unwrap();
        let mut ex = Extractor::with_budget(budget);
        let mut input = Vec::new();
        input.extend_from_slice(b"\x1bP");
        input.extend(std::iter::repeat_n(b'B', limits.sequence_bytes + 16));
        let out = ex.feed(&input);
        assert!(out.is_empty());
        let out = ex.feed(b"discarded\x1b\\\x1b]133;A\x07ok");
        assert!(
            out.iter()
                .any(|c| matches!(c, Chunk::Prompt(PromptKind::PromptStart))),
            "a clean sequence after a DCS bail must still parse, got {out:?}"
        );
    }

    #[test]
    fn unterminated_over_budget_sequence_recovers_after_bounded_window() {
        let limits = crate::GraphicsLimits {
            sequence_bytes: 64,
            ..crate::GraphicsLimits::default()
        };
        let budget = crate::GraphicsBudget::isolated(limits).unwrap();
        let mut ex = Extractor::with_budget(budget);
        let mut input = b"\x1b]".to_vec();
        input.extend(std::iter::repeat_n(b'X', limits.sequence_bytes * 2 + 3));

        // The configured sequence allowance and one equally-sized recovery
        // window are swallowed. The suffix after that bounded point is plain
        // output even though the hostile OSC never supplied a terminator.
        let out = ex.feed(&input);
        assert_eq!(passed(&out), b"XXX");

        let out = ex.feed(b"\x1b]133;A\x07ok");
        assert!(
            out.iter()
                .any(|c| matches!(c, Chunk::Prompt(PromptKind::PromptStart))),
            "a clean sequence after bounded recovery must parse, got {out:?}"
        );
        assert_eq!(passed(&out), b"ok");
    }

    #[test]
    fn bounded_recovery_can_end_on_a_split_non_st_escape() {
        let limits = crate::GraphicsLimits {
            sequence_bytes: 64,
            ..crate::GraphicsLimits::default()
        };
        let budget = crate::GraphicsBudget::isolated(limits).unwrap();
        let mut ex = Extractor::with_budget(budget);
        let mut input = b"\x1b]".to_vec();
        input.extend(std::iter::repeat_n(b'X', limits.sequence_bytes * 2 - 1));
        input.push(0x1b);

        assert!(ex.feed(&input).is_empty());
        assert_eq!(
            passed(&ex.feed(b"Zok")),
            b"\x1bZok",
            "the boundary ESC and its follower must be dispatched as a fresh escape"
        );
    }

    #[test]
    fn bounded_recovery_does_not_emit_orphaned_utf8_continuations() {
        let limits = crate::GraphicsLimits {
            sequence_bytes: 64,
            ..crate::GraphicsLimits::default()
        };
        for scalar in [
            &b"\xc3\xa9"[..],
            &b"\xe2\x82\xac"[..],
            &b"\xf0\x9f\x99\x82"[..],
        ] {
            let mut input = b"\x1b]".to_vec();
            input.extend(std::iter::repeat_n(b'X', limits.sequence_bytes * 2 - 1));
            let scalar_start = input.len();
            input.extend_from_slice(scalar);
            input.extend_from_slice(b"VISIBLE");

            // Sweep every feed boundary through each two-, three-, and
            // four-byte scalar. Its lead is the final quarantined byte, so
            // every valid continuation belongs to that swallowed lead too.
            for scalar_split in 0..=scalar.len() {
                let budget = crate::GraphicsBudget::isolated(limits).unwrap();
                let mut ex = Extractor::with_budget(budget);
                let split = scalar_start + scalar_split;
                let mut out = ex.feed(&input[..split]);
                out.extend(ex.feed(&input[split..]));
                let plain = passed(&out);
                assert_eq!(
                    std::str::from_utf8(&plain),
                    Ok("VISIBLE"),
                    "scalar {scalar:?}, split {scalar_split}: {plain:?}"
                );
            }
        }

        // A non-continuation does not belong to the swallowed lead and must be
        // reprocessed immediately instead of being hidden by a fixed counter.
        let budget = crate::GraphicsBudget::isolated(limits).unwrap();
        let mut ex = Extractor::with_budget(budget);
        let mut input = b"\x1b]".to_vec();
        input.extend(std::iter::repeat_n(b'X', limits.sequence_bytes * 2 - 1));
        input.push(0xe2);
        input.extend_from_slice(b"VISIBLE");
        assert_eq!(passed(&ex.feed(&input)), b"VISIBLE");
    }

    #[test]
    fn non_st_escape_aborts_an_over_budget_dcs_or_apc_discard() {
        let limits = crate::GraphicsLimits {
            sequence_bytes: 64,
            ..crate::GraphicsLimits::default()
        };
        for intro in [&b"\x1b]"[..], &b"\x1bP"[..], &b"\x1b_"[..]] {
            let budget = crate::GraphicsBudget::isolated(limits).unwrap();
            let mut ex = Extractor::with_budget(budget);
            let mut input = intro.to_vec();
            input.extend(std::iter::repeat_n(b'X', limits.sequence_bytes + 1));
            assert!(ex.feed(&input).is_empty());
            assert_eq!(
                passed(&ex.feed(b"\x1bcVISIBLE")),
                b"\x1bcVISIBLE",
                "{intro:?}: an ESC must recover immediately without waiting for the discard window"
            );
        }
    }

    /// A reported cwd is checked after decoding: an encoded separator, a
    /// control character, a `..` segment or a network path rejects the
    /// report, encoded or not, while ordinary escapes still decode.
    #[test]
    fn osc7_rejects_decoded_traversal_controls_and_shares() {
        use super::parse_osc7_with_host;
        let cwd = |report: &str| parse_osc7_with_host(report, Some("myhost"));
        for report in [
            "file:///home/u/%2e%2e/etc",
            "file:///home/u/.%2E/etc",
            "file:///home/u/../etc",
            "file:///home/u%2F..%2Fetc",
            "file:///home/u%2Fetc",
            "file:///%2F%2Fhost/share",
            "file:////host/share",
            "file:///home/u%00x",
            "file:///home/u%0Ax",
            "file:///home/u%1B]0;title",
            "kitty-shell-cwd://myhost/home/u/../etc",
            "kitty-shell-cwd://myhost//host/share",
            "kitty-shell-cwd://myhost/home/u\u{7}x",
        ] {
            assert_eq!(cwd(report), None, "{report}");
        }
        assert_eq!(
            cwd("file:///home/u/a%2eb/..x"),
            Some("/home/u/a.b/..x".to_string())
        );
        assert_eq!(
            cwd("file:///C:/Users/me"),
            Some(
                if cfg!(windows) {
                    "C:/Users/me"
                } else {
                    "/C:/Users/me"
                }
                .to_string()
            )
        );
        // A local WSL share stays a usable cwd.
        assert_eq!(
            cwd("file://myhost//wsl.localhost/Ubuntu/home/me"),
            Some("//wsl.localhost/Ubuntu/home/me".to_string())
        );
        // A backslash separates only on Windows; on POSIX it is part of a
        // name, encoded or not.
        if cfg!(windows) {
            assert_eq!(cwd("file:///C:/u%5C..%5Cetc"), None);
            assert_eq!(cwd("file:///C:/u%5Cetc"), None);
        } else {
            assert_eq!(cwd("file:///tmp/a%5Cb"), Some("/tmp/a\\b".to_string()));
            assert_eq!(
                cwd("kitty-shell-cwd://myhost/tmp/a\\..\\b"),
                Some("/tmp/a\\..\\b".to_string())
            );
        }
    }

    /// The OSC 7 percent-decoder must require BOTH escape bytes to be ASCII hex
    /// digits. `u8::from_str_radix` accepts a sign prefix (`+5`), which would
    /// mis-decode `%+5` to a byte. Instead the `%` and the rest pass through
    /// literally, with no panic and no mis-decode.
    #[test]
    fn osc7_percent_decoder_rejects_sign_prefixed_escape() {
        use super::parse_osc7_with_host;
        // `%+5` is not a valid escape — the `%` and following chars are literal.
        assert_eq!(
            parse_osc7_with_host("file:///p%+5x", Some("myhost")),
            Some("/p%+5x".to_string())
        );
        // `%-5` likewise.
        assert_eq!(
            parse_osc7_with_host("file:///p%-5x", Some("myhost")),
            Some("/p%-5x".to_string())
        );
        // A genuine hex escape still decodes (regression guard).
        assert_eq!(
            parse_osc7_with_host("file:///p%41x", Some("myhost")),
            Some("/pAx".to_string())
        );
    }

    #[test]
    fn iterm2_inline_image_is_extracted() {
        // Full OSC 1337 round-trip: a base64 PNG between `ESC ]` and `BEL`
        // is pulled out as an Image chunk before the VT engine sees it.
        let b64 = base64::engine::general_purpose::STANDARD.encode(png(2, 2));
        let seq = format!("\x1b]1337;File=inline=1:{b64}\x07");
        let mut ex = Extractor::new();
        let out = ex.feed(seq.as_bytes());
        let img = out.iter().find_map(|c| match c {
            Chunk::Image(p) => Some(&p.img),
            _ => None,
        });
        let img = img.expect("an Image chunk should be emitted");
        assert_eq!((img.width, img.height), (2, 2));
    }
    #[test]
    fn retransmission_releases_callback_owners_before_admission_for_every_read_split() {
        let wire =
            b"\x1b_Ga=T,i=51,f=32,s=1,v=1;AQID/w==\x1b\\\x1b_Ga=T,i=51,f=32,s=1,v=1;BQYH/w==\x1b\\";
        for split in 0..=wire.len() {
            let budget = crate::GraphicsBudget::isolated(crate::GraphicsLimits {
                image_bytes: 4,
                retained_bytes: 4,
                animation_bytes: 4,
                ..crate::GraphicsLimits::default()
            })
            .unwrap();
            let mut extractor = Extractor::with_budget(budget.clone());
            let mut displayed: Option<crate::Placed> = None;
            let mut first = None;
            let mut events = Vec::new();
            for part in [&wire[..split], &wire[split..]] {
                extractor.feed_with(part, |extractor, chunk| match chunk {
                    Chunk::Image(placed) => {
                        if first.is_none() {
                            first = Some(std::sync::Arc::downgrade(&placed.img.rgba));
                        }
                        events.push("place");
                        displayed = Some(placed);
                    }
                    Chunk::DeleteImages(delete) => {
                        assert!(matches!(
                            delete.target,
                            crate::kitty::DeleteTarget::Image {
                                id: 51,
                                placement_id: None
                            }
                        ));
                        drop(displayed.take());
                        extractor.apply_kitty_delete_result(&[], &[51]);
                        events.push("retire");
                    }
                    _ => {}
                });
            }
            assert_eq!(events, ["place", "retire", "place"], "split {split}");
            assert_eq!(
                displayed.as_ref().unwrap().img.rgba.as_slice(),
                &[5, 6, 7, 255]
            );
            assert!(first.unwrap().upgrade().is_none());
            assert_eq!(budget.usage().0, 4);
        }
    }

    /// A chunked retransmission retires the old image when its final chunk
    /// decodes, not on its first, and callback owners still release the old
    /// pixels before the replacement is admitted.
    #[test]
    fn chunked_retransmission_retires_on_the_final_chunk_for_every_read_split() {
        let wire = b"\x1b_Ga=T,i=51,f=32,s=1,v=1;AQID/w==\x1b\\\x1b_Ga=T,i=51,f=32,s=1,v=1,m=1;BQYH\x1b\\\x1b_Gm=0;/w==\x1b\\";
        let stored = b"\x1b_Ga=T,i=51,f=32,s=1,v=1;AQID/w==\x1b\\".len();
        let final_chunk = wire.len() - b"\x1b_Gm=0;/w==\x1b\\".len();
        for split in 0..=wire.len() {
            let budget = crate::GraphicsBudget::isolated(crate::GraphicsLimits {
                image_bytes: 4,
                retained_bytes: 4,
                animation_bytes: 4,
                ..crate::GraphicsLimits::default()
            })
            .unwrap();
            let mut extractor = Extractor::with_budget(budget.clone());
            let mut displayed: Option<crate::Placed> = None;
            let mut first = None;
            let mut events = Vec::new();
            for (index, part) in [&wire[..split], &wire[split..]].into_iter().enumerate() {
                extractor.feed_with(part, |extractor, chunk| match chunk {
                    Chunk::Image(placed) => {
                        if first.is_none() {
                            first = Some(std::sync::Arc::downgrade(&placed.img.rgba));
                        }
                        events.push("place");
                        displayed = Some(placed);
                    }
                    Chunk::DeleteImages(delete) => {
                        assert!(matches!(
                            delete.target,
                            crate::kitty::DeleteTarget::Image {
                                id: 51,
                                placement_id: None
                            }
                        ));
                        drop(displayed.take());
                        extractor.apply_kitty_delete_result(&[], &[51]);
                        events.push("retire");
                    }
                    _ => {}
                });
                if index == 0 && (stored..final_chunk).contains(&split) {
                    assert!(!events.contains(&"retire"), "split {split}");
                    assert_eq!(
                        extractor.kitty().image(51).unwrap().rgba.as_slice(),
                        &[1, 2, 3, 255],
                        "split {split}"
                    );
                }
            }
            assert_eq!(events, ["place", "retire", "place"], "split {split}");
            assert_eq!(
                displayed.as_ref().unwrap().img.rgba.as_slice(),
                &[5, 6, 7, 255]
            );
            assert!(first.unwrap().upgrade().is_none());
            assert_eq!(budget.usage().0, 4);
        }
    }

    #[test]
    fn chunked_replacement_raw_tap_remains_exact_and_retires_once() {
        for terminator in [&b"\x1b\\"[..], &b"\x9c"[..]] {
            let mut extractor = Extractor::isolated();
            extractor.kitty_mut().feed("a=t,i=51,f=32,s=1,v=1;AQID/w==");
            extractor.set_raw_tap(true);
            let mut first = b"\x1b_Ga=T,i=51,f=32,s=1,v=1,m=1;BQYH".to_vec();
            first.extend_from_slice(terminator);
            let chunks = extractor.feed(&first);
            assert_eq!(tapped(&chunks), first);
            assert!(
                !chunks.iter().any(|c| matches!(c, Chunk::DeleteImages(_))),
                "the first chunk retires nothing"
            );
            let mut last = b"\x1b_Gm=0;/w==".to_vec();
            last.extend_from_slice(terminator);
            let chunks = extractor.feed(&last);
            assert_eq!(tapped(&chunks), last);
            assert_eq!(
                chunks
                    .iter()
                    .filter(|c| matches!(c, Chunk::DeleteImages(_)))
                    .count(),
                1
            );
            assert_eq!(
                extractor.kitty().image(51).unwrap().rgba.as_slice(),
                &[5, 6, 7, 255]
            );
        }
    }

    #[test]
    fn chunked_retirement_callback_cannot_restore_work_after_reset_screen_switch_or_new_upload() {
        for operation in 0..3 {
            let mut extractor = Extractor::isolated();
            extractor.feed(b"\x1b_Ga=t,i=51,f=32,s=1,v=1;AQID/w==\x1b\\");
            extractor.feed(b"\x1b_Ga=T,i=51,f=32,s=1,v=1,m=1;BQYH\x1b\\");
            let mut retirements = 0;
            let mut images = 0;
            extractor.feed_with(b"\x1b_Gm=0;/w==\x1b\\", |extractor, chunk| match chunk {
                Chunk::DeleteImages(_) => {
                    retirements += 1;
                    match operation {
                        0 => extractor.reset_all_graphics(),
                        1 => extractor.enter_alternate_screen(false),
                        _ => {
                            extractor.feed(b"\x1b_Ga=p,i=52,p=1\x1b\\");
                        }
                    }
                }
                Chunk::Image(_) => images += 1,
                _ => {}
            });
            assert_eq!(retirements, 1, "operation {operation}");
            assert_eq!(images, 0, "operation {operation}");
            assert!(extractor.kitty_primary.image(51).is_none());
            assert!(extractor.kitty_alternate.image(51).is_none());
            assert!(extractor.kitty_mut().take_pending_transmit().is_none());
        }
    }

    #[test]
    fn replacement_raw_tap_remains_exact_for_every_result_and_terminator() {
        for action in ["a=t", "a=T", "a=T,U=1,p=2,c=1,r=1"] {
            for terminator in [&b"\x1b\\"[..], &b"\x9c"[..]] {
                let mut extractor = Extractor::isolated();
                extractor.kitty_mut().feed("a=t,i=51,f=32,s=1,v=1;AQID/w==");
                extractor.set_raw_tap(true);
                let mut wire = format!("\x1b_G{action},i=51,f=32,s=1,v=1;BQYH/w==").into_bytes();
                wire.extend_from_slice(terminator);
                let chunks = extractor.feed(&wire);
                assert_eq!(tapped(&chunks), wire);
                assert_eq!(
                    chunks
                        .iter()
                        .filter(|c| matches!(c, Chunk::DeleteImages(_)))
                        .count(),
                    1
                );
                assert_eq!(
                    extractor.kitty().image(51).unwrap().rgba.as_slice(),
                    &[5, 6, 7, 255]
                );
            }
        }
        let mut extractor = Extractor::isolated();
        extractor.set_raw_tap(true);
        let wire = format!("\x1b_Ga=t,i=51,pad={};BQYH/w==\x1b\\", "x".repeat(4096)).into_bytes();
        assert_eq!(tapped(&extractor.feed(&wire)), wire);
    }

    #[test]
    fn retirement_callback_cannot_restore_work_after_reset_screen_switch_or_new_upload() {
        for operation in 0..3 {
            let mut extractor = Extractor::isolated();
            extractor.feed(b"\x1b_Ga=t,i=51,f=32,s=1,v=1;AQID/w==\x1b\\");
            let mut retirements = 0;
            let mut images = 0;
            extractor.feed_with(
                b"\x1b_Ga=T,i=51,f=32,s=1,v=1;BQYH/w==\x1b\\",
                |extractor, chunk| match chunk {
                    Chunk::DeleteImages(_) => {
                        retirements += 1;
                        match operation {
                            0 => extractor.reset_all_graphics(),
                            1 => extractor.enter_alternate_screen(false),
                            _ => {
                                extractor.feed(b"\x1b_Ga=T,i=51,f=32,s=1,v=1;CQgH/w==\x1b\\");
                            }
                        }
                    }
                    Chunk::Image(_) => images += 1,
                    _ => {}
                },
            );
            assert_eq!(retirements, 1);
            assert_eq!(images, 0);
            if operation == 2 {
                assert_eq!(
                    extractor.kitty().image(51).unwrap().rgba.as_slice(),
                    &[9, 8, 7, 255]
                );
            } else {
                assert!(extractor.kitty_primary.image(51).is_none());
                assert!(extractor.kitty_alternate.image(51).is_none());
            }
        }
    }

    #[test]
    fn collecting_feed_does_not_return_an_expired_quota_request() {
        let budget = crate::GraphicsBudget::isolated(crate::GraphicsLimits {
            image_bytes: 4,
            retained_bytes: 8,
            animation_bytes: 4,
            ..crate::GraphicsLimits::default()
        })
        .unwrap();
        let mut extractor = Extractor::with_budget(budget.clone());
        extractor.feed(b"\x1b_Ga=t,i=81,f=32,s=1,v=1;AQID/w==\x1b\\");
        extractor.feed(b"\x1b_Ga=t,i=82,f=32,s=1,v=1;CQgH/w==\x1b\\");
        let chunks = extractor.feed(b"\x1b_Ga=T,i=83,f=32,s=1,v=1;BQYH/w==\x1b\\");
        assert!(
            !chunks
                .iter()
                .any(|chunk| matches!(chunk, Chunk::ImageQuota(_))),
            "a collected request cannot reclaim pixels for an already-refused upload"
        );
        assert!(extractor.kitty().image(81).is_some());
        assert!(extractor.kitty().image(82).is_some());
        assert!(extractor.kitty().image(83).is_none());
        assert_eq!(budget.usage().0, 8);
    }

    /// The same images make the same quota request, listed in id order. The
    /// request once listed them in hash-map order, which differs from one
    /// extractor to the next. Found by the `vt` fuzz target.
    #[test]
    fn a_quota_request_lists_its_images_in_id_order() {
        let request = |_: usize| {
            let budget = crate::GraphicsBudget::isolated(crate::GraphicsLimits {
                image_bytes: 4,
                retained_bytes: 32,
                ..crate::GraphicsLimits::default()
            })
            .unwrap();
            let mut extractor = Extractor::with_budget(budget);
            for id in 1..=8 {
                extractor
                    .kitty_mut()
                    .feed(&format!("a=t,i={id},f=32,s=1,v=1;AQID/w=="));
            }
            let mut found = None;
            extractor.feed_with(b"\x1b_Ga=t,i=9,f=32,s=1,v=1;BQYH/w==\x1b\\", |_, chunk| {
                if let Chunk::ImageQuota(request) = chunk {
                    found = Some(request);
                }
            });
            found.expect("a full store asks for room")
        };
        let first = request(0);
        // Images 1 to 8 were created in id order, so id order is creation order.
        let created: Vec<u64> = first.images.iter().map(|image| image.created).collect();
        assert_eq!(created.len(), 8);
        assert!(created.is_sorted(), "images out of id order: {created:?}");
        let keys = |request: &crate::quota::QuotaRequest| {
            format!(
                "{:?}",
                request
                    .images
                    .iter()
                    .map(|image| image.key)
                    .collect::<Vec<_>>()
            )
        };
        assert_eq!(keys(&first), keys(&request(1)));
    }

    #[test]
    fn releasing_a_retired_snapshot_before_planning_preserves_existing_roots() {
        let budget = crate::GraphicsBudget::isolated(crate::GraphicsLimits {
            image_bytes: 4,
            retained_bytes: 8,
            animation_bytes: 4,
            ..crate::GraphicsLimits::default()
        })
        .unwrap();
        let mut extractor = Extractor::with_budget(budget.clone());
        extractor.kitty_mut().feed("a=t,i=81,f=32,s=1,v=1;AQID/w==");
        let mut snapshot = extractor.kitty().image(81).cloned();
        extractor.kitty_mut().feed("a=d,d=I,i=81");
        extractor.kitty_mut().feed("a=t,i=82,f=32,s=1,v=1;CQgH/w==");
        assert_eq!(budget.usage().0, 8);
        let mut requests = 0;
        let mut displayed = None;
        extractor.feed_with(
            b"\x1b_Ga=T,i=83,f=32,s=1,v=1;BQYH/w==\x1b\\",
            |extractor, chunk| match chunk {
                Chunk::ImageQuota(request) => {
                    requests += 1;
                    drop(snapshot.take());
                    assert_eq!(budget.usage().1, 4, "only the existing root is retained");
                    let plan = request.plan(&[]).unwrap();
                    assert!(plan.is_empty(), "released memory already permits admission");
                    extractor.apply_image_quota(&plan);
                }
                Chunk::Image(placed) => displayed = Some(placed),
                _ => {}
            },
        );
        assert_eq!(requests, 1);
        assert_eq!(displayed.unwrap().id, Some(83));
        assert!(extractor.kitty().image(82).is_some());
        assert!(extractor.kitty().image(83).is_some());
        assert_eq!(budget.usage().0, 8);
    }

    #[test]
    fn quota_feedback_admits_pixels_and_preserves_raw_bytes_for_every_read_split() {
        for terminator in [&b"\x1b\\"[..], &b"\x9c"[..]] {
            let mut wire = b"\x1b_Ga=T,i=83,f=32,s=1,v=1;BQYH/w==".to_vec();
            wire.extend_from_slice(terminator);
            for split in 0..=wire.len() {
                let budget = crate::GraphicsBudget::isolated(crate::GraphicsLimits {
                    image_bytes: 4,
                    retained_bytes: 8,
                    animation_bytes: 4,
                    ..crate::GraphicsLimits::default()
                })
                .unwrap();
                let mut extractor = Extractor::with_budget(budget.clone());
                extractor.kitty_mut().feed("a=t,i=81,f=32,s=1,v=1;AQID/w==");
                extractor.kitty_mut().feed("a=t,i=82,f=32,s=1,v=1;CQgH/w==");
                let oldest = std::sync::Arc::downgrade(&extractor.kitty().image(81).unwrap().rgba);
                extractor.set_raw_tap(true);
                let mut raw = Vec::new();
                let mut displayed = None;
                let mut events = Vec::new();
                for part in [&wire[..split], &wire[split..]] {
                    extractor.feed_with(part, |extractor, chunk| match chunk {
                        Chunk::Raw(bytes) | Chunk::Pass(bytes) => raw.extend(bytes),
                        Chunk::ImageQuota(request) => {
                            events.push("quota");
                            let victims = request.plan(&[]).unwrap();
                            assert_eq!(
                                victims,
                                [crate::quota::QuotaKey {
                                    inactive: false,
                                    image: crate::quota::QuotaIdentity::Named(81),
                                }]
                            );
                            extractor.apply_image_quota(&victims);
                        }
                        Chunk::Image(placed) => {
                            events.push("place");
                            displayed = Some(placed);
                        }
                        _ => {}
                    });
                }
                assert_eq!(raw, wire, "split {split}");
                assert_eq!(events, ["quota", "place"]);
                let displayed = displayed.unwrap();
                assert_eq!(displayed.id, Some(83));
                assert_eq!(displayed.img.rgba.as_slice(), &[5, 6, 7, 255]);
                assert!(oldest.upgrade().is_none());
                assert!(extractor.kitty().image(82).is_some());
                assert_eq!(budget.usage().0, 8);
            }
        }
    }

    #[test]
    fn quota_callback_cannot_restore_work_after_reset_screen_switch_or_new_upload() {
        for operation in 0..3 {
            let budget = crate::GraphicsBudget::isolated(crate::GraphicsLimits {
                image_bytes: 4,
                retained_bytes: 8,
                animation_bytes: 4,
                ..crate::GraphicsLimits::default()
            })
            .unwrap();
            let mut extractor = Extractor::with_budget(budget);
            extractor.kitty_mut().feed("a=t,i=81,f=32,s=1,v=1;AQID/w==");
            extractor.kitty_mut().feed("a=t,i=82,f=32,s=1,v=1;CQgH/w==");
            let mut requests = 0;
            let mut images = 0;
            extractor.feed_with(
                b"\x1b_Ga=T,i=83,f=32,s=1,v=1;BQYH/w==\x1b\\",
                |extractor, chunk| match chunk {
                    Chunk::ImageQuota(_) => {
                        requests += 1;
                        match operation {
                            0 => extractor.reset_all_graphics(),
                            1 => extractor.enter_alternate_screen(false),
                            _ => extractor.feed_with(
                                b"\x1b_Ga=t,i=83,f=32,s=1,v=1;CQgH/w==\x1b\\",
                                |extractor, chunk| {
                                    if let Chunk::ImageQuota(request) = chunk {
                                        extractor.apply_image_quota(&request.plan(&[]).unwrap());
                                    }
                                },
                            ),
                        }
                    }
                    Chunk::Image(_) => images += 1,
                    _ => {}
                },
            );
            assert_eq!(requests, 1);
            assert_eq!(images, 0);
            if operation == 2 {
                assert_eq!(
                    extractor.kitty().image(83).unwrap().rgba.as_slice(),
                    &[9, 8, 7, 255]
                );
            } else {
                assert!(extractor.kitty_primary.image(83).is_none());
                assert!(extractor.kitty_alternate.image(83).is_none());
            }
        }
    }
}

#[cfg(test)]
mod ordinary_graphics_reply_tests {
    use super::{Chunk, Extractor};

    fn replies(extractor: &mut Extractor, wire: &[u8]) -> Vec<String> {
        extractor
            .feed(wire)
            .into_iter()
            .filter_map(|chunk| match chunk {
                Chunk::GraphicsReply(reply) => Some(reply.encode()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn anonymous_images_do_not_emit_unsolicited_completion_replies() {
        for command in [
            b"\x1b_Ga=t,f=24,s=1,v=1;AAAA\x1b\\".as_slice(),
            b"\x1b_Ga=T,f=24,s=1,v=1;AAAA\x1b\\".as_slice(),
            b"\x1b_Ga=t,f=24,s=1,v=1;!\x1b\\".as_slice(),
        ] {
            assert!(replies(&mut Extractor::default(), command).is_empty());
        }
    }

    #[test]
    fn nonzero_continuation_quiet_overrides_the_first_chunk() {
        let mut extractor = Extractor::default();
        assert!(
            replies(
                &mut extractor,
                b"\x1b_Ga=t,i=271,p=8,q=2,f=24,s=1,v=1,m=1;AAAA\x1b\\"
            )
            .is_empty()
        );
        let response = replies(&mut extractor, b"\x1b_Gm=0,q=1;!\x1b\\");
        assert_eq!(response.len(), 1);
        assert!(response[0].starts_with("\x1b_Gi=271,p=8;EINVAL:"));
        assert!(response[0].ends_with("\x1b\\"));
    }

    #[test]
    fn zero_continuation_quiet_preserves_success_suppression() {
        let mut extractor = Extractor::default();
        assert!(
            replies(
                &mut extractor,
                b"\x1b_Ga=t,i=272,q=1,f=32,s=1,v=1,m=1;AQID\x1b\\"
            )
            .is_empty()
        );
        assert!(replies(&mut extractor, b"\x1b_Gm=0,q=0;/w==\x1b\\").is_empty());
        assert!(extractor.kitty().image(272).is_some());
    }

    #[test]
    fn quiet_two_on_the_final_chunk_suppresses_a_decoder_failure() {
        let mut extractor = Extractor::default();
        assert!(
            replies(
                &mut extractor,
                b"\x1b_Ga=t,i=273,f=24,s=1,v=1,m=1;AAAA\x1b\\"
            )
            .is_empty()
        );
        assert!(replies(&mut extractor, b"\x1b_Gm=0,q=2;!\x1b\\").is_empty());
        assert!(extractor.kitty().image(273).is_none());
    }

    #[test]
    fn quiet_one_reports_an_unsupported_transmission_medium() {
        let mut extractor = Extractor::default();
        let response = replies(
            &mut extractor,
            b"\x1b_Ga=t,i=274,q=1,t=s,f=24,s=1,v=1;AAAA\x1b\\",
        );
        assert_eq!(response.len(), 1);
        assert!(response[0].starts_with("\x1b_Gi=274;ENOTSUP:"));
        assert!(response[0].ends_with("\x1b\\"));
    }

    #[test]
    fn chunked_image_number_reply_retains_the_starting_number_and_placement() {
        let mut extractor = Extractor::default();
        assert!(
            replies(
                &mut extractor,
                b"\x1b_Ga=t,I=21,p=19,f=32,s=1,v=1,m=1;AQID\x1b\\"
            )
            .is_empty()
        );
        let response = replies(&mut extractor, b"\x1b_Gm=0;/w==\x1b\\");
        assert_eq!(response.len(), 1);
        let id = response[0]
            .strip_prefix("\x1b_Gi=")
            .and_then(|value| value.strip_suffix(",I=21,p=19;OK\x1b\\"))
            .and_then(|value| value.parse::<u32>().ok())
            .expect("generated id and first-chunk number/placement");
        assert_ne!(id, 0);
        assert!(extractor.kitty().image(id).is_some());
    }

    #[test]
    fn deleted_partial_upload_has_no_late_completion_reply() {
        let mut extractor = Extractor::default();
        assert!(
            replies(
                &mut extractor,
                b"\x1b_Ga=t,i=275,f=32,s=1,v=1,m=1;AQID\x1b\\"
            )
            .is_empty()
        );
        assert!(replies(&mut extractor, b"\x1b_Ga=d,d=a\x1b\\").is_empty());
        assert!(replies(&mut extractor, b"\x1b_Gm=0;/w==\x1b\\").is_empty());
        assert!(extractor.kitty().image(275).is_none());
    }

    #[test]
    fn ordinary_transmission_refuses_a_full_unreclaimable_retained_scope() {
        let limits = crate::GraphicsLimits {
            image_bytes: 4,
            retained_bytes: 4,
            process_cpu_bytes: 64 * 1024,
            transient_cpu_bytes: 64 * 1024,
            ..crate::GraphicsLimits::default()
        };
        let budget = crate::GraphicsBudget::isolated(limits).expect("small valid retained limit");
        let held = crate::ImageData::new_with_budget(1, 1, vec![0, 0, 0, 255], &budget)
            .expect("external retained snapshot");
        let mut extractor = Extractor::with_budget(budget.clone());
        let response = replies(
            &mut extractor,
            b"\x1b_Ga=t,i=276,q=1,f=24,s=1,v=1;AAAA\x1b\\",
        );
        assert_eq!(response.len(), 1);
        assert!(response[0].starts_with("\x1b_Gi=276;ENOSPC:"));
        assert!(response[0].ends_with("\x1b\\"));
        assert!(extractor.kitty().image(276).is_none());
        assert_eq!(held.rgba.as_slice(), &[0, 0, 0, 255]);
        assert_eq!(budget.retained_cpu_bytes(), 4);
    }

    #[test]
    fn anonymous_transmission_does_not_assign_a_placement_identifier() {
        let mut extractor = Extractor::default();
        let chunks = extractor.feed(b"\x1b_Ga=T,p=19,f=24,s=1,v=1,C=1;AAAA\x1b\\");
        assert!(
            chunks
                .iter()
                .all(|chunk| !matches!(chunk, Chunk::GraphicsReply(_)))
        );
        let placed = chunks
            .into_iter()
            .find_map(|chunk| match chunk {
                Chunk::Image(placed) => Some(placed),
                _ => None,
            })
            .expect("anonymous physical image");
        assert_eq!(placed.id, None);
        assert_eq!(placed.placement_id, 0);
    }

    #[test]
    fn conflicting_delete_identifiers_leave_the_partial_upload_intact() {
        let mut extractor = Extractor::default();
        assert!(
            replies(
                &mut extractor,
                b"\x1b_Ga=t,i=397,f=32,s=1,v=1,m=1;AQID\x1b\\"
            )
            .is_empty()
        );
        let refusal = replies(&mut extractor, b"\x1b_Ga=d,d=a,i=397,I=42,q=1\x1b\\");
        assert_eq!(refusal.len(), 1);
        assert!(refusal[0].starts_with("\x1b_Gi=397,I=42;EINVAL:"));
        assert_eq!(
            replies(&mut extractor, b"\x1b_Gm=0;/w==\x1b\\"),
            ["\x1b_Gi=397;OK\x1b\\"]
        );
        assert_eq!(
            extractor.kitty().image(397).unwrap().rgba.as_slice(),
            &[1, 2, 3, 255]
        );
    }

    #[test]
    fn screen_namespaces_share_upload_slots_and_release_them() {
        let budget = crate::GraphicsBudget::isolated(crate::GraphicsLimits {
            in_flight_slots: 1,
            ..crate::GraphicsLimits::default()
        })
        .unwrap();
        let mut extractor = Extractor::with_budget(budget.clone());
        extractor.enter_alternate_screen(false);
        extractor.feed(b"\x1b_Ga=t,i=7,f=32,s=1,v=1;AQID/w==\x1b\\");
        extractor.leave_alternate_screen(false);
        extractor.feed(b"\x1b_Ga=t,i=1,f=32,s=1,v=1,m=1;AQID\x1b\\");
        extractor.enter_alternate_screen(false);
        for command in [
            "a=t,i=2,f=32,s=1,v=1,m=1;AQID",
            "a=f,i=7,f=32,s=1,v=1,m=1;AQID",
            "a=q,i=3,f=32,s=1,v=1,m=1;AQID",
        ] {
            let response = replies(&mut extractor, format!("\x1b_G{command}\x1b\\").as_bytes());
            assert_eq!(response.len(), 1);
            assert!(!response[0].contains(";OK"));
        }
        extractor.leave_alternate_screen(false);
        assert_eq!(
            replies(&mut extractor, b"\x1b_Gi=1,m=0;/w==\x1b\\"),
            ["\x1b_Gi=1;OK\x1b\\"]
        );
        extractor.enter_alternate_screen(false);
        assert!(replies(&mut extractor, b"\x1b_Ga=t,i=2,f=32,s=1,v=1,m=1;AQID\x1b\\").is_empty());
        extractor.leave_alternate_screen(false);
        extractor.enter_alternate_screen(true);
        assert!(replies(&mut extractor, b"\x1b_Ga=t,i=4,f=32,s=1,v=1,m=1;AQID\x1b\\").is_empty());
        extractor.feed(b"\x1b_Ga=d,d=I,i=4\x1b\\");
        assert_eq!(
            replies(&mut extractor, b"\x1b_Ga=t,i=5,f=32,s=1,v=1;AQID/w==\x1b\\"),
            ["\x1b_Gi=5;OK\x1b\\"]
        );
        drop(extractor);
        assert_eq!(budget.usage(), (0, 0, 0, 0));
    }

    #[test]
    fn screen_namespaces_share_upload_bytes_before_accumulation() {
        let budget = crate::GraphicsBudget::isolated(crate::GraphicsLimits {
            transmission_bytes: 64,
            in_flight_bytes: 96,
            ..crate::GraphicsLimits::default()
        })
        .unwrap();
        let mut extractor = Extractor::with_budget(budget.clone());
        for alternate in [false, true] {
            if alternate {
                extractor.enter_alternate_screen(false);
            }
            let control = "i=1,m=1";
            let payload = "A".repeat(48 - control.len());
            assert!(
                replies(
                    &mut extractor,
                    format!("\x1b_G{control};{payload}\x1b\\").as_bytes()
                )
                .is_empty()
            );
        }
        assert_eq!(budget.usage().0, 96);
        let response = replies(&mut extractor, b"\x1b_Gi=1,m=1;A\x1b\\");
        assert_eq!(response.len(), 1);
        assert!(response[0].starts_with("\x1b_Gi=1;ENOSPC:"));
        assert_eq!(budget.usage().0, 48);
        extractor.reset_all_graphics();
        assert_eq!(budget.usage(), (0, 0, 0, 0));
        extractor.feed(b"\x1b_Gi=9,m=1;AAAA\x1b\\");
        drop(extractor);
        assert_eq!(budget.usage(), (0, 0, 0, 0));
    }

    #[test]
    fn zero_identifiers_do_not_conflict_with_the_other_nonzero_identifier() {
        let mut extractor = Extractor::default();
        let response = replies(
            &mut extractor,
            b"\x1b_Ga=t,i=0,I=32,f=24,s=1,v=1;AAAA\x1b\\",
        );
        assert_eq!(response.len(), 1);
        let id = response[0]
            .strip_prefix("\x1b_Gi=")
            .and_then(|value| value.strip_suffix(",I=32;OK\x1b\\"))
            .and_then(|value| value.parse::<u32>().ok())
            .expect("zero image id leaves image-number upload intact");
        assert_ne!(id, 0);
        assert!(extractor.kitty().image(id).is_some());
        let placed = extractor
            .feed(b"\x1b_Ga=p,i=0,I=32,C=1\x1b\\")
            .into_iter()
            .find_map(|chunk| match chunk {
                Chunk::Image(placed) => Some(placed),
                _ => None,
            })
            .expect("zero image id leaves number-based placement intact");
        assert_eq!(placed.id, Some(id));
        let reply = extractor
            .finish_kitty_placement(
                placed.completion.expect("pending placement admission"),
                crate::kitty::CommandStatus::Ok,
            )
            .expect("number-based placement completion");
        assert_eq!(reply.encode(), format!("\x1b_Gi={id},I=32;OK\x1b\\"));
        assert_eq!(
            replies(
                &mut extractor,
                b"\x1b_Ga=t,i=396,I=0,f=24,s=1,v=1;AAAA\x1b\\"
            ),
            ["\x1b_Gi=396;OK\x1b\\"]
        );
        assert!(extractor.kitty().image(396).is_some());
        assert!(replies(&mut extractor, b"\x1b_Ga=t,i=0,I=0,f=24,s=1,v=1;AAAA\x1b\\").is_empty());
    }

    #[test]
    fn unsupported_action_is_not_acknowledged_as_success() {
        let mut extractor = Extractor::default();
        let chunks = extractor.feed(b"\x1b_Ga=x,i=395,f=24,s=1,v=1;AAAA\x1b\\");
        assert!(
            !chunks
                .iter()
                .any(|chunk| matches!(chunk, Chunk::GraphicsReply(_)))
        );
        assert!(extractor.kitty().image(395).is_none());
        assert!(
            replies(
                &mut extractor,
                b"\x1b_Ga=t,i=395,f=32,s=1,v=1,m=1;AQID\x1b\\"
            )
            .is_empty()
        );
        assert!(replies(&mut extractor, b"\x1b_Ga=x,i=395;AAAA\x1b\\").is_empty());
        assert_eq!(
            replies(&mut extractor, b"\x1b_Gm=0;/w==\x1b\\"),
            ["\x1b_Gi=395;OK\x1b\\"]
        );
        assert_eq!(
            extractor.kitty().image(395).unwrap().rgba.as_slice(),
            &[1, 2, 3, 255]
        );
    }

    #[test]
    fn accepted_relative_placement_after_reflow_keeps_its_new_definition() {
        let mut extractor = Extractor::default();
        extractor.feed(b"\x1b_Ga=T,i=393,p=18,U=1,c=1,r=1,q=2,f=24,s=1,v=1;AAAA\x1b\\");
        extractor.feed(b"\x1b_Ga=t,i=394,q=2,f=24,s=1,v=1;AAAA\x1b\\");
        let chunks = extractor.feed(b"\x1b_Ga=p,i=394,p=19,P=393,Q=18,H=1\x1b\\");
        let completion = chunks
            .into_iter()
            .find_map(|chunk| match chunk {
                Chunk::RelativePlacement { completion, .. } => completion,
                _ => None,
            })
            .expect("pending new relative placement");
        extractor.clear_reflowed_regular_placements();
        assert!(extractor.kitty().virtual_placement(393, 18).is_some());
        assert!(extractor.kitty().relative_placement(394, 19).is_none());
        let reply = extractor
            .finish_kitty_placement(completion, crate::kitty::CommandStatus::Ok)
            .expect("accepted placement acknowledgement");
        assert_eq!(reply.encode(), "\x1b_Gi=394,p=19;OK\x1b\\");
        let relation = extractor
            .kitty()
            .relative_placement(394, 19)
            .expect("retain the new definition admitted after reflow");
        assert_eq!(
            (relation.parent_img, relation.parent_placement, relation.h),
            (393, 18, 1)
        );
    }

    #[test]
    fn rejected_relative_update_after_reflow_does_not_restore_the_old_definition() {
        let mut extractor = Extractor::default();
        extractor.feed(b"\x1b_Ga=t,i=390,q=2,f=24,s=1,v=1;AAAA\x1b\\");
        extractor.feed(b"\x1b_Ga=p,i=390,p=18,P=391,Q=1,H=1,q=2\x1b\\");
        let chunks = extractor.feed(b"\x1b_Ga=p,i=390,p=18,P=391,Q=99,H=2,q=1\x1b\\");
        let completion = chunks
            .into_iter()
            .find_map(|chunk| match chunk {
                Chunk::RelativePlacement { completion, .. } => completion,
                _ => None,
            })
            .expect("pending relative update");
        extractor.clear_reflowed_regular_placements();
        let reply = extractor
            .finish_kitty_placement(completion, crate::kitty::CommandStatus::MissingParent)
            .expect("refusal acknowledgement");
        assert!(reply.encode().starts_with("\x1b_Gi=390,p=18;ENOPARENT:"));
        assert!(extractor.kitty().relative_placement(390, 18).is_none());
    }

    #[test]
    fn completed_transmission_echoes_its_id() {
        let mut extractor = Extractor::default();
        assert_eq!(
            replies(&mut extractor, b"\x1b_Ga=t,i=91,f=24,s=1,v=1;AAAA\x1b\\"),
            ["\x1b_Gi=91;OK\x1b\\"]
        );
    }

    #[test]
    fn chunked_transmission_replies_once_using_first_chunk_identity() {
        let mut extractor = Extractor::default();
        assert!(
            replies(
                &mut extractor,
                b"\x1b_Ga=t,i=92,p=8,f=32,s=1,v=1,m=1;AQID\x1b\\"
            )
            .is_empty()
        );
        assert_eq!(
            replies(&mut extractor, b"\x1b_Gm=0;/w==\x1b\\"),
            ["\x1b_Gi=92,p=8;OK\x1b\\"]
        );
    }

    #[test]
    fn quiet_one_still_reports_a_missing_image_and_echoes_placement() {
        let mut extractor = Extractor::default();
        let replies = replies(&mut extractor, b"\x1b_Ga=p,i=93,p=9,q=1\x1b\\");
        assert_eq!(replies.len(), 1);
        assert!(replies[0].starts_with("\x1b_Gi=93,p=9;ENOENT:"));
        assert!(replies[0].ends_with("\x1b\\"));
    }

    #[test]
    fn image_numbers_report_new_ids_and_target_the_newest_image() {
        let mut extractor = Extractor::default();
        let mut ids = Vec::new();
        for payload in ["AAAA", "AQID"] {
            let response = replies(
                &mut extractor,
                format!("\x1b_Ga=t,I=17,f=24,s=1,v=1;{payload}\x1b\\").as_bytes(),
            );
            assert_eq!(response.len(), 1);
            let id = response[0]
                .strip_prefix("\x1b_Gi=")
                .and_then(|body| body.strip_suffix(",I=17;OK\x1b\\"))
                .and_then(|value| value.parse::<u32>().ok())
                .expect("generated id and original image number");
            assert_ne!(id, 0);
            ids.push(id);
        }
        assert_ne!(ids[0], ids[1]);
        let chunks = extractor.feed(b"\x1b_Ga=p,I=17,p=11,C=1\x1b\\");
        assert!(chunks.into_iter().any(|chunk| matches!(chunk, Chunk::Image(placed) if placed.id == Some(ids[1]) && placed.placement_id == 11)));
    }

    #[test]
    fn mutually_exclusive_identifiers_return_a_typed_error() {
        let mut extractor = Extractor::default();
        let response = replies(
            &mut extractor,
            b"\x1b_Ga=t,i=97,I=18,q=1,f=24,s=1,v=1;AAAA\x1b\\",
        );
        assert_eq!(response.len(), 1);
        assert!(response[0].starts_with("\x1b_Gi=97,I=18;EINVAL:"));
        assert!(response[0].ends_with("\x1b\\"));
    }

    #[test]
    fn quiet_two_suppresses_missing_image_replies() {
        let mut extractor = Extractor::default();
        assert!(replies(&mut extractor, b"\x1b_Ga=p,i=94,p=10,q=2\x1b\\").is_empty());
    }

    #[test]
    fn quiet_transmission_does_not_suppress_a_later_capability_query() {
        let mut extractor = Extractor::default();
        assert!(
            replies(
                &mut extractor,
                b"\x1b_Ga=t,i=95,q=2,f=24,s=1,v=1;AAAA\x1b\\"
            )
            .is_empty()
        );
        assert_eq!(
            replies(&mut extractor, b"\x1b_Ga=q,i=96,f=24,s=1,v=1;AAAA\x1b\\"),
            ["\x1b_Gi=96;OK\x1b\\"]
        );
    }
}

#[cfg(test)]
mod animation_graphics_reply_tests {
    use super::{Chunk, Extractor};

    fn feed(extractor: &mut Extractor, control: &str) -> (Vec<String>, usize) {
        let mut responses = Vec::new();
        let mut animations = 0;
        extractor.feed_with(
            format!("\x1b_G{control}\x1b\\").as_bytes(),
            |_, chunk| match chunk {
                Chunk::GraphicsReply(reply) => responses.push(reply.encode()),
                Chunk::Animation { .. } => animations += 1,
                _ => {}
            },
        );
        (responses, animations)
    }

    fn root() -> Extractor {
        let mut extractor = Extractor::default();
        feed(&mut extractor, "a=t,i=401,q=2,f=32,s=2,v=1;/wAA/wAA//8=");
        extractor
    }

    fn assert_error(response: &(Vec<String>, usize), prefix: &str) {
        assert_eq!(response.0.len(), 1);
        assert!(response.0[0].starts_with(prefix), "{:?}", response.0);
        assert!(response.0[0].ends_with("\x1b\\"));
        assert_eq!(response.1, 0);
    }

    #[test]
    fn missing_image_composition_reports_no_entry() {
        let mut extractor = Extractor::default();
        assert_error(
            &feed(&mut extractor, "a=c,i=401,r=1,c=2,q=1"),
            "\x1b_Gi=401;ENOENT:",
        );
    }

    #[test]
    fn missing_composition_frame_does_not_mutate_existing_pixels() {
        for control in ["a=c,i=401,r=99,c=1,q=1", "a=c,i=401,r=1,c=99,q=1"] {
            let mut extractor = root();
            let before = extractor
                .kitty()
                .image(401)
                .unwrap()
                .rgba
                .as_slice()
                .to_vec();
            assert_error(&feed(&mut extractor, control), "\x1b_Gi=401;ENOENT:");
            assert_eq!(
                extractor.kitty().image(401).unwrap().rgba.as_slice(),
                before
            );
        }
    }

    #[test]
    fn out_of_bounds_composition_is_refused_without_clipping_or_mutation() {
        for control in [
            "a=c,i=401,r=1,c=1,w=2,h=1,X=1,x=0,C=1,q=1",
            "a=c,i=401,r=1,c=1,w=2,h=1,X=0,x=1,C=1,q=1",
            "a=c,i=401,r=1,c=1,w=1,h=1,Y=1,x=1,C=1,q=1",
            "a=c,i=401,r=1,c=1,w=1,h=1,X=1,y=1,C=1,q=1",
        ] {
            let mut extractor = root();
            let before = extractor
                .kitty()
                .image(401)
                .unwrap()
                .rgba
                .as_slice()
                .to_vec();
            assert_error(&feed(&mut extractor, control), "\x1b_Gi=401;EINVAL:");
            assert_eq!(
                extractor.kitty().image(401).unwrap().rgba.as_slice(),
                before
            );
        }
    }

    #[test]
    fn overlapping_self_composition_is_refused_without_mutation() {
        let mut extractor = root();
        let before = extractor
            .kitty()
            .image(401)
            .unwrap()
            .rgba
            .as_slice()
            .to_vec();
        assert_error(
            &feed(&mut extractor, "a=c,i=401,r=1,c=1,w=2,h=1,X=0,x=0,C=1,q=1"),
            "\x1b_Gi=401;EINVAL:",
        );
        assert_eq!(
            extractor.kitty().image(401).unwrap().rgba.as_slice(),
            before
        );
    }

    #[test]
    fn disjoint_self_composition_preserves_refresh_and_emits_one_reply() {
        let mut extractor = root();
        let (response, animations) = feed(&mut extractor, "a=c,i=401,r=1,c=1,w=1,h=1,X=1,x=0,C=1");
        assert_eq!(response, ["\x1b_Gi=401;OK\x1b\\"]);
        assert_eq!(animations, 1);
        assert_eq!(
            extractor.kitty().image(401).unwrap().rgba.as_slice(),
            &[0, 0, 255, 255, 0, 0, 255, 255]
        );
    }

    #[test]
    fn frame_upload_to_a_missing_image_reports_no_entry() {
        let mut extractor = Extractor::default();
        assert_error(
            &feed(&mut extractor, "a=f,i=402,q=1,f=24,s=1,v=1;AAAA"),
            "\x1b_Gi=402;ENOENT:",
        );
        assert!(extractor.kitty().frames(402).is_empty());
    }

    #[test]
    fn completed_frame_upload_reports_its_actual_frame_and_refreshes_animation() {
        let mut extractor = root();
        let (response, animations) = feed(&mut extractor, "a=f,i=401,f=24,s=2,v=1;AAAAAAAA");
        assert_eq!(response, ["\x1b_Gi=401,r=2;OK\x1b\\"]);
        assert_eq!(animations, 1);
        assert_eq!(extractor.kitty().frames(401).len(), 1);
        assert_eq!(extractor.kitty().frames(401)[0].gap_ms, 40);
    }

    #[test]
    fn chunked_frame_retains_original_identity_and_final_quiet_override() {
        let mut extractor = root();
        let (partial, animations) = feed(&mut extractor, "a=f,i=401,q=2,f=32,s=2,v=1,m=1;/wAA");
        assert!(partial.is_empty());
        assert_eq!(animations, 0);
        let (response, animations) = feed(&mut extractor, "a=f,m=0,q=1;!");
        assert_error(&(response, animations), "\x1b_Gi=401;EINVAL:");
        assert!(extractor.kitty().frames(401).is_empty());
    }

    #[test]
    fn frame_quiet_success_keeps_refresh_without_reply() {
        let mut extractor = root();
        let (response, animations) = feed(&mut extractor, "a=f,i=401,q=1,f=24,s=2,v=1;AAAAAAAA");
        assert!(response.is_empty());
        assert_eq!(animations, 1);
        assert_eq!(extractor.kitty().frames(401).len(), 1);
    }

    #[test]
    fn suppressed_composition_failure_remains_silent() {
        let mut extractor = root();
        let (response, animations) = feed(&mut extractor, "a=c,i=401,r=1,c=99,q=2");
        assert!(response.is_empty());
        assert_eq!(animations, 0);
    }

    #[test]
    fn frame_upload_refuses_unavailable_retained_storage_without_refresh_or_mutation() {
        let limits = crate::GraphicsLimits {
            image_bytes: 8,
            retained_bytes: 16,
            process_cpu_bytes: 64 * 1024,
            transient_cpu_bytes: 64 * 1024,
            ..crate::GraphicsLimits::default()
        };
        let budget = crate::GraphicsBudget::isolated(limits).expect("small valid retained limit");
        let held = crate::ImageData::new_with_budget(2, 1, vec![0; 8], &budget)
            .expect("external retained snapshot");
        let mut extractor = Extractor::with_budget(budget.clone());
        feed(&mut extractor, "a=t,i=401,q=2,f=32,s=2,v=1;/wAA/wAA//8=");
        let before = extractor
            .kitty()
            .image(401)
            .unwrap()
            .rgba
            .as_slice()
            .to_vec();
        assert_error(
            &feed(&mut extractor, "a=f,i=401,q=1,f=24,s=2,v=1;AAAAAAAA"),
            "\x1b_Gi=401;ENOSPC:",
        );
        assert!(extractor.kitty().frames(401).is_empty());
        assert_eq!(
            extractor.kitty().image(401).unwrap().rgba.as_slice(),
            before
        );
        assert_eq!(held.rgba.as_slice(), &[0; 8]);
        assert_eq!(budget.retained_cpu_bytes(), 16);
    }

    /// Kitty clamps a frame number past the last frame to one past it and
    /// appends, replying with that number; `r=99` here writes frame 2.
    #[test]
    fn numbered_frame_upload_reports_generated_id_and_actual_append_index() {
        let mut extractor = Extractor::default();
        let (root_response, _) = feed(&mut extractor, "a=t,I=31,f=24,s=1,v=1;AAAA");
        let id = root_response[0]
            .strip_prefix("\x1b_Gi=")
            .and_then(|value| value.strip_suffix(",I=31;OK\x1b\\"))
            .and_then(|value| value.parse::<u32>().ok())
            .expect("generated root id");
        let (response, animations) = feed(&mut extractor, "a=f,I=31,r=99,f=24,s=1,v=1;AAAA");
        assert_eq!(response.len(), 1);
        let header = response[0]
            .strip_prefix("\x1b_G")
            .and_then(|value| value.strip_suffix(";OK\x1b\\"))
            .expect("successful frame response");
        let fields: std::collections::HashMap<_, _> = header
            .split(',')
            .filter_map(|field| field.split_once('='))
            .collect();
        assert_eq!(fields.get("I"), Some(&"31"));
        assert_eq!(fields.get("r"), Some(&"2"));
        if let Some(response_id) = fields.get("i") {
            assert_eq!(response_id.parse::<u32>().unwrap(), id);
        }
        assert_eq!(animations, 1);
        assert_eq!(extractor.kitty().frames(id).len(), 1);
    }
    #[test]
    fn successful_animation_effect_precedes_its_reply() {
        for control in [
            "a=f,i=401,f=24,s=2,v=1;AAAAAAAA",
            "a=c,i=401,r=1,c=1,w=1,h=1,X=1,x=0,C=1",
        ] {
            let mut extractor = root();
            let mut events = Vec::new();
            extractor.feed_with(
                format!("\x1b_G{control}\x1b\\").as_bytes(),
                |_, chunk| match chunk {
                    Chunk::Animation { .. } => events.push("animation"),
                    Chunk::GraphicsReply(_) => events.push("reply"),
                    _ => {}
                },
            );
            assert_eq!(events, ["animation", "reply"]);
        }
    }

    #[test]
    fn successful_animation_with_a_reply_emits_raw_wire_bytes_once() {
        for control in [
            "a=f,i=401,f=24,s=2,v=1;AAAAAAAA",
            "a=c,i=401,r=1,c=1,w=1,h=1,X=1,x=0,C=1",
        ] {
            let mut extractor = root();
            extractor.set_raw_tap(true);
            let wire = format!("\x1b_G{control}\x1b\\").into_bytes();
            let mut raw_chunks = Vec::new();
            let mut replies = 0;
            extractor.feed_with(&wire, |_, chunk| match chunk {
                Chunk::Raw(bytes) => raw_chunks.push(bytes),
                Chunk::GraphicsReply(_) => replies += 1,
                _ => {}
            });
            assert_eq!(raw_chunks, [wire]);
            assert_eq!(replies, 1);
        }
    }
    #[test]
    fn omitted_composition_source_reports_a_missing_frame() {
        let mut extractor = root();
        feed(&mut extractor, "a=f,i=401,q=2,f=24,s=2,v=1;AAAAAAAA");
        assert_error(
            &feed(&mut extractor, "a=c,i=401,c=2,w=1,h=1,X=1,x=0,C=1"),
            "\x1b_Gi=401;ENOENT:",
        );
        assert_eq!(
            extractor.kitty().frames(401)[0].img.rgba.as_slice(),
            &[0, 0, 0, 255, 0, 0, 0, 255],
        );
        assert_eq!(
            extractor.kitty().image(401).unwrap().rgba.as_slice(),
            &[255, 0, 0, 255, 0, 0, 255, 255],
        );
    }

    #[test]
    fn missing_frame_background_is_not_replaced_with_transparent_pixels() {
        let mut extractor = root();
        assert_error(
            &feed(&mut extractor, "a=f,i=401,c=99,q=1,f=24,s=1,v=1;AAAA"),
            "\x1b_Gi=401;EINVAL:",
        );
        assert!(extractor.kitty().frames(401).is_empty());
    }

    #[test]
    fn zero_composition_frame_is_missing_instead_of_the_root() {
        for control in [
            "a=c,i=401,r=0,c=1,w=1,h=1,X=1,x=0,C=1,q=1",
            "a=c,i=401,r=1,c=0,w=1,h=1,X=1,x=0,C=1,q=1",
        ] {
            let mut extractor = root();
            assert_error(&feed(&mut extractor, control), "\x1b_Gi=401;ENOENT:");
            assert_eq!(
                extractor.kitty().image(401).unwrap().rgba.as_slice(),
                &[255, 0, 0, 255, 0, 0, 255, 255],
            );
        }
    }

    #[test]
    fn animation_control_before_upload_does_not_prime_future_playback() {
        let mut extractor = Extractor::default();
        assert_error(
            &feed(&mut extractor, "a=a,i=401,s=3,q=1"),
            "\x1b_Gi=401;ENOENT:",
        );
        assert!(extractor.kitty().animation(401).is_none());
        feed(&mut extractor, "a=t,i=401,q=2,f=24,s=1,v=1;AAAA");
        feed(&mut extractor, "a=f,i=401,q=2,f=24,s=1,v=1;AAAA");
        assert!(
            !extractor
                .kitty()
                .animation(401)
                .is_some_and(|state| state.running)
        );
    }

    #[test]
    fn out_of_bounds_frame_patch_is_not_clipped_or_retained() {
        let mut extractor = root();
        assert_error(
            &feed(&mut extractor, "a=f,i=401,x=1,q=1,f=24,s=2,v=1;AAAAAAAA"),
            "\x1b_Gi=401;EINVAL:",
        );
        assert!(extractor.kitty().frames(401).is_empty());
        assert_eq!(
            extractor.kitty().image(401).unwrap().rgba.as_slice(),
            &[255, 0, 0, 255, 0, 0, 255, 255],
        );
    }

    #[test]
    fn invalid_animation_control_selectors_preserve_current_frame_and_root_gap() {
        let mut extractor = root();
        feed(&mut extractor, "a=f,i=401,q=2,f=24,s=2,v=1;AAAAAAAA");
        assert!(
            feed(&mut extractor, "a=a,i=401,c=2,r=1,z=70,s=1")
                .0
                .is_empty()
        );
        assert!(feed(&mut extractor, "a=a,i=401,c=99,r=0,z=48").0.is_empty());
        let state = extractor.kitty().animation(401).unwrap();
        assert_eq!(state.current, 2);
        assert_eq!(state.root_gap, 70);
    }

    #[test]
    fn appended_partial_frame_does_not_implicitly_use_root_background() {
        for selector in ["c=0", "r=0", "r=99"] {
            let mut extractor = root();
            let (response, animations) = feed(
                &mut extractor,
                &format!("a=f,i=401,{selector},x=1,X=1,f=32,s=1,v=1;AAAA/w=="),
            );
            assert_eq!(response, ["\x1b_Gi=401,r=2;OK\x1b\\"]);
            assert_eq!(animations, 1);
            assert_eq!(
                extractor.kitty().frames(401)[0].img.rgba.as_slice(),
                &[0, 0, 0, 0, 0, 0, 0, 255],
            );
            assert_eq!(
                extractor.kitty().image(401).unwrap().rgba.as_slice(),
                &[255, 0, 0, 255, 0, 0, 255, 255],
            );
        }
    }

    #[test]
    fn zero_composition_dimensions_copy_the_full_image() {
        let mut extractor = root();
        feed(&mut extractor, "a=f,i=401,q=2,f=24,s=2,v=1;AAAAAAAA");
        let (response, animations) = feed(&mut extractor, "a=c,i=401,r=1,c=2,w=0,h=0,C=1");
        assert_eq!(response, ["\x1b_Gi=401;OK\x1b\\"]);
        assert_eq!(animations, 1);
        assert_eq!(
            extractor.kitty().frames(401)[0].img.rgba.as_slice(),
            &[255, 0, 0, 255, 0, 0, 255, 255],
        );
    }

    #[test]
    fn composition_scratch_does_not_require_extra_retained_storage() {
        let budget = crate::GraphicsBudget::isolated(crate::GraphicsLimits {
            image_bytes: 8,
            retained_bytes: 16,
            process_cpu_bytes: 64 * 1024,
            transient_cpu_bytes: 64 * 1024,
            ..crate::GraphicsLimits::default()
        })
        .expect("two retained frames fit");
        let mut extractor = Extractor::with_budget(budget.clone());
        feed(&mut extractor, "a=t,i=401,q=2,f=32,s=2,v=1;/wAA/wAA//8=");
        feed(&mut extractor, "a=f,i=401,q=2,f=24,s=2,v=1;AAAAAAAA");
        assert_eq!(budget.retained_cpu_bytes(), 16);
        let (response, animations) = feed(&mut extractor, "a=c,i=401,r=1,c=2,w=2,h=1,C=1");
        assert_eq!(response, ["\x1b_Gi=401;OK\x1b\\"]);
        assert_eq!(animations, 1);
        assert_eq!(
            extractor.kitty().frames(401)[0].img.rgba.as_slice(),
            &[255, 0, 0, 255, 0, 0, 255, 255],
        );
        assert_eq!(budget.retained_cpu_bytes(), 16);
    }

    #[test]
    fn private_output_filter_observe_matches_feed_across_chunk_splits() {
        use super::PrivateOutputFilter;
        let mut stream = Vec::from(&b"plain\x1b]0;public\x07more\x1b]"[..]);
        stream.extend_from_slice(crate::completion::PREFIX);
        stream.extend_from_slice(b"secret\x1b\\after\x1bP1q#0;2\x1b\\end");
        let stream = stream.as_slice();
        let mut expected = PrivateOutputFilter::default();
        let expected_bytes = expected.feed(stream, true);
        assert!(
            !expected_bytes
                .windows(b"secret".len())
                .any(|window| window == b"secret"),
            "private completion payload must be stripped"
        );
        assert!(
            expected_bytes
                .windows(b"public".len())
                .any(|window| window == b"public"),
            "public OSC output must remain visible"
        );

        for chunk_size in [1, 3, 7, 16, stream.len()] {
            let mut f_feed = PrivateOutputFilter::default();
            let mut f_obs = PrivateOutputFilter::default();
            let mut got_feed = Vec::new();
            let mut got_obs = Vec::new();
            for chunk in stream.chunks(chunk_size) {
                got_feed.extend(f_feed.feed(chunk, true));
                f_obs.observe(chunk, |slice| got_obs.extend_from_slice(slice));
            }
            assert_eq!(got_obs, expected_bytes, "chunk_size={chunk_size}");
            assert_eq!(got_obs, got_feed, "chunk_size={chunk_size}");
        }
    }

    #[test]
    fn extractor_feed_with_slices_matches_feed_with_and_recycles_pass_buffer() {
        use super::ChunkRef;
        let mut stream = vec![b'A'; 700];
        stream.extend_from_slice(b"\x1b]0;title\x07");
        stream.extend_from_slice(b"\x1b[31mshort\x1b[0m");
        stream.extend(std::iter::repeat_n(b'B', 900));
        stream.extend_from_slice(b"\x1b_Ga=t,i=41,q=2,f=24,s=1,v=1;AAAA\x1b\\tail");

        let collect_owned = |input: &[u8], chunk_size: usize| -> (Vec<u8>, Vec<u8>) {
            let mut ex = Extractor::new();
            let mut pass = Vec::new();
            let mut replies = Vec::new();
            for piece in input.chunks(chunk_size) {
                ex.feed_with(piece, |_, chunk| match chunk {
                    Chunk::Pass(b) | Chunk::Terminal(b) => pass.extend_from_slice(&b),
                    Chunk::GraphicsReply(r) => replies.extend_from_slice(r.encode().as_bytes()),
                    _ => {}
                });
            }
            (pass, replies)
        };

        let (want_pass, want_replies) = collect_owned(&stream, stream.len());
        for chunk_size in [1, 13, 64, 512, stream.len()] {
            let mut ex = Extractor::new();
            let mut got_pass = Vec::new();
            let mut got_replies = Vec::new();
            for piece in stream.chunks(chunk_size) {
                ex.feed_with_slices(piece, |_, chunk| match chunk {
                    ChunkRef::Pass(b) | ChunkRef::Terminal(b) => got_pass.extend_from_slice(b),
                    ChunkRef::Raw(_) => {}
                    ChunkRef::Other(other) => {
                        if let Chunk::GraphicsReply(r) = *other {
                            got_replies.extend_from_slice(r.encode().as_bytes());
                        }
                    }
                });
            }
            assert_eq!(got_pass, want_pass, "chunk_size={chunk_size}");
            assert_eq!(got_replies, want_replies, "chunk_size={chunk_size}");
        }
    }

    #[test]
    fn extractor_invalid_retransmission_emits_no_delete_chunk_and_preserves_image() {
        for (body, expected_error) in [
            ("a=t,i=401,f=32,s=1,v=1;AAAA", "\x1b_Gi=401;EINVAL:"),
            ("a=t,i=401,f=100;AAAA", "\x1b_Gi=401;EINVAL:"),
            ("a=t,i=401,f=99,s=1,v=1;AQID/w==", "\x1b_Gi=401;EINVAL:"),
            (
                "a=t,i=401,t=f,f=32,s=1,v=1;AQID/w==",
                "\x1b_Gi=401;ENOTSUP:",
            ),
            ("a=t,i=401,f=32,s=1,v=1,o=z;AAAA", "\x1b_Gi=401;EINVAL:"),
        ] {
            let mut extractor = root();
            let mut deletions = 0;
            let mut animations = 0;
            let mut replies = Vec::new();
            extractor.feed_with(
                format!("\x1b_G{body}\x1b\\").as_bytes(),
                |_, chunk| match chunk {
                    Chunk::DeleteImages(_) => deletions += 1,
                    Chunk::Animation { .. } => animations += 1,
                    Chunk::GraphicsReply(reply) => replies.push(reply.encode()),
                    _ => {}
                },
            );
            assert_eq!(deletions, 0, "{body}: must not emit DeleteImages");
            assert_error(&(replies, animations), expected_error);
            assert_eq!(
                extractor.kitty().image(401).unwrap().rgba.as_slice(),
                &[255, 0, 0, 255, 0, 0, 255, 255],
                "{body}: root pixels must survive failed replacement"
            );
        }
    }

    /// #976: the chunked form of the test above. Nothing is retired on the
    /// first chunk, and a final chunk that fails to decode retires nothing.
    #[test]
    fn extractor_invalid_chunked_retransmission_emits_no_delete_chunk_and_preserves_image() {
        for (first, last) in [
            ("a=t,i=401,f=32,s=2,v=1,m=1;/wAA", "i=401,m=0;/w=="),
            ("a=t,i=401,f=100,m=1;bm90", "i=401,m=0;IGFuIGltYWdl"),
            ("a=t,i=401,f=32,s=2,v=1,m=1;/wAA", "m=0;!!!"),
            ("a=t,i=401,f=100,m=1;bm90IGFuIGltYWdl", "m=0;"),
        ] {
            let mut extractor = root();
            let mut deletions = 0;
            let mut animations = 0;
            let mut replies = Vec::new();
            for body in [first, last] {
                extractor.feed_with(
                    format!("\x1b_G{body}\x1b\\").as_bytes(),
                    |_, chunk| match chunk {
                        Chunk::DeleteImages(_) => deletions += 1,
                        Chunk::Animation { .. } => animations += 1,
                        Chunk::GraphicsReply(reply) => replies.push(reply.encode()),
                        _ => {}
                    },
                );
            }
            assert_eq!(deletions, 0, "{first} {last}: must not emit DeleteImages");
            assert_error(&(replies, animations), "\x1b_Gi=401;EINVAL:");
            assert_eq!(
                extractor.kitty().image(401).unwrap().rgba.as_slice(),
                &[255, 0, 0, 255, 0, 0, 255, 255],
                "{first} {last}: root pixels must survive failed replacement"
            );
        }
    }

    #[test]
    fn slice_sink_does_not_retain_oversized_pass_or_terminal_buffers() {
        fn noop_sink(_: &mut Extractor, _: super::ChunkRef<'_>) {}
        let mut ex = Extractor::isolated();
        let mut sink = super::SliceSink(noop_sink);
        let oversized_pass = vec![b'x'; super::MAX_SEQ_RESYNC_BYTES + 1024];
        super::FeedSink::on_owned(&mut sink, &mut ex, Chunk::Pass(oversized_pass));
        assert!(
            ex.pass.capacity() <= super::MAX_SEQ_RESYNC_BYTES,
            "oversized pass buffer retained: {}",
            ex.pass.capacity()
        );

        let oversized_term = vec![0x1bu8; super::MAX_SEQ_RESYNC_BYTES + 64];
        super::FeedSink::on_owned(&mut sink, &mut ex, Chunk::Terminal(oversized_term));
        assert!(
            ex.escape_controls.capacity() <= super::MAX_SEQ_RESYNC_BYTES,
            "oversized terminal control buffer retained: {}",
            ex.escape_controls.capacity()
        );
    }

    #[test]
    fn append_seq_grows_geometrically_across_small_chunks_without_breaking_budget() {
        let budget = crate::GraphicsBudget::isolated(crate::GraphicsLimits::default()).unwrap();
        let mut ex = Extractor::with_budget(budget.clone());
        let total = 512 * 1024;
        let step = 4 * 1024;
        assert!(ex.feed(b"\x1b]0;").is_empty());
        let mut caps = Vec::new();
        for _ in 0..(total / step) {
            let chunk = vec![b'a'; step];
            assert!(ex.feed(&chunk).is_empty());
            let cap = ex.seq.capacity();
            if caps.last().copied() != Some(cap) {
                caps.push(cap);
            }
        }
        // Geometric growth hits ~11 reallocations for 512 KiB in 4 KiB slices rather than 128 linear ones.
        assert!(
            caps.len() <= 16,
            "expected geometric capacity growth, got {} reallocations: {caps:?}",
            caps.len()
        );
        let out = ex.feed(b"\x07");
        assert_eq!(out.len(), 1);
        assert!(matches!(&out[0], Chunk::Pass(p) if p.len() == 4 + total + 1));
        drop(out);
        drop(ex);
        assert_eq!(budget.usage(), (0, 0, 0, 0));

        // Exact-fit fallback: when transient budget allows `new_len` but not 2x `capacity`.
        let small_limits = crate::GraphicsLimits {
            transient_cpu_bytes: super::UNMETERED_SEQ_BYTES + 16 * 1024,
            ..crate::GraphicsLimits::default()
        };
        let tight_budget = crate::GraphicsBudget::isolated(small_limits).unwrap();
        let mut tight_ex = Extractor::with_budget(tight_budget.clone());
        let first = vec![b'b'; super::UNMETERED_SEQ_BYTES + 1];
        let mut start = b"\x1b]0;".to_vec();
        start.extend_from_slice(&first);
        assert!(tight_ex.feed(&start).is_empty());
        // Adding 4 KiB keeps total under UNMETERED + 16 KiB, whereas 2x capacity exceeds it;
        // exact-fit fallback must still succeed instead of bailing.
        let extra = vec![b'c'; 4096];
        assert!(tight_ex.feed(&extra).is_empty());
        let out = tight_ex.feed(b"\x07");
        assert_eq!(out.len(), 1);
        assert!(matches!(
            &out[0],
            Chunk::Pass(p) if p.len() == 4 + first.len() + extra.len() + 1
        ));
        drop(out);
        drop(tight_ex);
        assert_eq!(tight_budget.usage(), (0, 0, 0, 0));
    }

    #[test]
    fn deferred_graphics_reservation_covers_retained_capacity() {
        let budget = crate::GraphicsBudget::isolated(crate::GraphicsLimits {
            transient_cpu_bytes: 256 * 1024,
            ..crate::GraphicsLimits::default()
        })
        .unwrap();
        let mut ex = Extractor::with_budget(budget.clone());
        ex.set_graphics_deferred(true);

        let stream_deferred = |ex: &mut Extractor, id: u32| -> Option<super::DeferredGraphics> {
            let header = format!("\x1b_Ga=t,i={id},f=32,s=1,v=1;");
            assert!(ex.feed(header.as_bytes()).is_empty());
            let total = 70 * 1024;
            let step = 4096;
            let mut sent = 0;
            while sent < total {
                let len = (total - sent).min(step);
                let chunk = vec![b'A'; len];
                assert!(ex.feed(&chunk).is_empty());
                sent += len;
            }
            ex.feed(b"\x1b\\")
                .into_iter()
                .find_map(|chunk| match chunk {
                    Chunk::DeferredGraphics(graphics) => Some(graphics),
                    _ => None,
                })
        };

        let first = stream_deferred(&mut ex, 1).expect("first deferred graphics must succeed");
        let first_cap = first.bytes.capacity();
        assert!(
            first_cap > first.as_bytes().len(),
            "geometric growth should leave spare capacity: cap={first_cap}, len={}",
            first.as_bytes().len()
        );
        assert_eq!(budget.transient_usage().0, first_cap);

        let mut held = vec![first];
        let mut rejected = false;
        for id in 2..=6 {
            if let Some(graphics) = stream_deferred(&mut ex, id) {
                held.push(graphics);
            } else {
                rejected = true;
                break;
            }
        }
        assert!(
            rejected,
            "repeated deferred graphics must eventually hit transient_cpu_bytes limit"
        );
        let total_cap: usize = held.iter().map(|graphics| graphics.bytes.capacity()).sum();
        assert!(
            total_cap <= budget.limits().transient_cpu_bytes,
            "retained capacity {total_cap} exceeded transient budget {}",
            budget.limits().transient_cpu_bytes
        );
        assert_eq!(budget.transient_usage().0, total_cap);

        // Replay the first deferred string and drop the remainder; all budget must return.
        ex.set_graphics_deferred(false);
        let mut replayed = Vec::new();
        let mut iter = held.into_iter();
        if let Some(first) = iter.next() {
            ex.replay_graphics_with(first, |_, chunk| replayed.push(chunk));
        }
        drop(replayed);
        drop(iter);
        drop(ex);
        assert_eq!(budget.transient_usage().0, 0);
        assert_eq!(budget.usage(), (0, 0, 0, 0));
    }
}
