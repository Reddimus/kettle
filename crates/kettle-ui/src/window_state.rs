//! Per-window state.
//!
//! Everything that belongs to ONE OS window — the winit window handle, its
//! GPU renderer, its tab/pane multiplexer, and all input/overlay/animation
//! state — lives here. `App` (app.rs) keeps only process-global state (config,
//! event-loop proxy, control server, Lua engine, watchers) plus a
//! `BTreeMap<u64, WindowState>` keyed by a stable per-window sequence number.
//!
//! Dispatch contract: the `ApplicationHandler` entry points in app.rs REMOVE
//! the addressed window from the map, run the inner handler with disjoint
//! `&mut App` (globals) + `&mut WindowState` borrows, then reinsert it. That
//! take-out/put-back shape is what lets helper methods stay on `impl App`
//! (they receive `ws: &mut WindowState`) without aliasing the map.

use std::sync::Arc;
use std::time::Instant;

use winit::dpi::PhysicalPosition;
use winit::event::ElementState;
use winit::keyboard::{ModifiersState, PhysicalKey};
use winit::window::{CursorIcon, Window};

use kettle_render::Renderer;

use crate::app::{
    ConfirmDialogState, ContextMenuState, DividerClick, HintTarget, LinksScanKey, PaneDrag,
    SplitDrag, TitleEditState, ToastButton, ViState,
};
use crate::mux::Mux;
use crate::search_input::SearchState;

/// Track key presses consumed by Kettle UI and swallow only their matching
/// release. Kitty's event-type reporting makes releases observable by the
/// child process, so letting a UI-owned press disappear while its release leaks
/// would leave applications with an impossible input sequence.
pub(crate) fn track_consumed_key_release(
    suppressed: &mut std::collections::HashSet<PhysicalKey>,
    terminal_owned: &mut std::collections::HashSet<PhysicalKey>,
    physical_key: PhysicalKey,
    state: ElementState,
    press_consumed: bool,
) -> bool {
    match state {
        ElementState::Pressed => {
            if press_consumed && !terminal_owned.contains(&physical_key) {
                suppressed.insert(physical_key);
            }
            false
        }
        ElementState::Released => {
            terminal_owned.remove(&physical_key);
            suppressed.remove(&physical_key)
        }
    }
}

/// Record the point where a press is actually forwarded to the PTY. Routing
/// is decided after the preliminary modal check, so an unconsumed preliminary
/// pass cannot claim terminal ownership. Once a repeat reaches the PTY its
/// release must also reach the PTY, even if focus geometry changes again.
pub(crate) fn track_terminal_key_press(
    suppressed: &mut std::collections::HashSet<PhysicalKey>,
    terminal_owned: &mut std::collections::HashSet<PhysicalKey>,
    physical_key: PhysicalKey,
) {
    suppressed.remove(&physical_key);
    terminal_owned.insert(physical_key);
}

const FRAME_RETRY_BASE: std::time::Duration = std::time::Duration::from_millis(16);
const FRAME_RETRY_MAX: std::time::Duration = std::time::Duration::from_secs(5);
const OCCLUDED_RETRY_MIN: std::time::Duration = std::time::Duration::from_millis(250);
const RENDERER_REBUILD_BASE: std::time::Duration = std::time::Duration::from_millis(100);
const RENDERER_REBUILD_MAX: std::time::Duration = std::time::Duration::from_secs(5);
const PTY_RESIZE_RETRY_BASE: std::time::Duration = std::time::Duration::from_millis(16);
const PTY_RESIZE_RETRY_MAX: std::time::Duration = std::time::Duration::from_secs(1);
const PTY_RESIZE_RETRY_LIMIT: u32 = 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FrameRecoveryAction {
    Redraw,
    RebuildRenderer,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FrameRecoveryPoll {
    Idle,
    /// A repair remains armed, but an invisible surface must not acquire or
    /// create GPU resources. A visibility/window-state event will poll again.
    Quiescent,
    Wait(std::time::Duration),
    Ready(FrameRecoveryAction),
}

#[derive(Clone, Copy, Debug)]
struct PendingFrameRecovery {
    action: FrameRecoveryAction,
    deadline: std::time::Instant,
}

/// Per-window frame liveness state.
///
/// Surface timeouts can themselves block inside a backend for close to a
/// second. Keeping retries as one-shot deadlines prevents PTY wakeups, cursor
/// animation, or already-queued redraw events from turning a persistent
/// timeout into an event-loop-blocking acquire loop. Renderer rebuilds use a
/// separate, longer backoff because allocating all retained GPU resources is
/// substantially more expensive than acquiring a frame.
#[derive(Debug, Default)]
pub(crate) struct FrameRecoveryState {
    pending: Option<PendingFrameRecovery>,
    transient_attempts: u32,
    renderer_attempts: u32,
}

impl FrameRecoveryState {
    pub(crate) fn schedule_transient_retry(&mut self, now: std::time::Instant) {
        self.transient_attempts = self.transient_attempts.saturating_add(1);
        let delay =
            capped_exponential_delay(FRAME_RETRY_BASE, FRAME_RETRY_MAX, self.transient_attempts);
        self.arm(FrameRecoveryAction::Redraw, now + delay);
    }

    pub(crate) fn schedule_occluded_retry(&mut self, now: std::time::Instant) {
        self.transient_attempts = self.transient_attempts.saturating_add(1);
        let delay =
            capped_exponential_delay(FRAME_RETRY_BASE, FRAME_RETRY_MAX, self.transient_attempts)
                .max(OCCLUDED_RETRY_MIN);
        self.arm(FrameRecoveryAction::Redraw, now + delay);
    }

    pub(crate) fn schedule_renderer_rebuild(&mut self, now: std::time::Instant) {
        self.renderer_attempts = self.renderer_attempts.saturating_add(1);
        // Recover the first isolated surface/resource failure on this event
        // turn. If rebuilding or the next frame fails again, progressively
        // back off until a frame actually presents.
        let delay = if self.renderer_attempts == 1 {
            std::time::Duration::ZERO
        } else {
            capped_exponential_delay(
                RENDERER_REBUILD_BASE,
                RENDERER_REBUILD_MAX,
                self.renderer_attempts - 1,
            )
        };
        self.arm(FrameRecoveryAction::RebuildRenderer, now + delay);
    }

    pub(crate) fn poll(
        &mut self,
        now: std::time::Instant,
        render_hidden: bool,
    ) -> FrameRecoveryPoll {
        let Some(pending) = self.pending else {
            return FrameRecoveryPoll::Idle;
        };
        if render_hidden {
            return FrameRecoveryPoll::Quiescent;
        }
        if now < pending.deadline {
            return FrameRecoveryPoll::Wait(pending.deadline.saturating_duration_since(now));
        }
        self.pending = None;
        FrameRecoveryPoll::Ready(pending.action)
    }

    pub(crate) fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn first_renderer_rebuild(&self) -> bool {
        self.renderer_attempts == 1
    }

    pub(crate) fn renderer_rebuild_pending(&self) -> bool {
        self.pending
            .is_some_and(|pending| pending.action == FrameRecoveryAction::RebuildRenderer)
    }

    /// A resize, restore, or compositor un-occlusion is new evidence that an
    /// armed repair can succeed. Keep it state-machine-driven, but make its
    /// deadline the current event turn instead of waiting out stale backoff.
    pub(crate) fn expedite(&mut self, now: std::time::Instant) {
        if let Some(pending) = self.pending.as_mut() {
            pending.deadline = now;
        }
    }

    /// Presentation is the only normal success signal strong enough to reset
    /// retry history. A successful renderer construction deliberately does not
    /// reset it: if the next frame fails identically, rebuilding must back off.
    pub(crate) fn presented(&mut self) {
        self.clear();
    }

    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    fn arm(&mut self, action: FrameRecoveryAction, deadline: std::time::Instant) {
        match self.pending.as_mut() {
            // Rebuilding subsumes a redraw; never let a later transient result
            // downgrade the stronger repair.
            Some(pending)
                if pending.action == FrameRecoveryAction::RebuildRenderer
                    && action == FrameRecoveryAction::Redraw => {}
            Some(pending) if pending.action == action => {
                pending.deadline = pending.deadline.max(deadline);
            }
            _ => {
                self.pending = Some(PendingFrameRecovery { action, deadline });
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum OutputPaintPhase {
    #[default]
    Idle,
    /// Output is dirty but still inside the current frame budget.
    Deferred,
    /// A deferred output redraw has been requested from winit.
    Queued,
    /// A redraw callback is attempting to present the deferred damage.
    Presenting,
}

/// Behavioral output-paint state machine.
///
/// A single phase, rather than independent booleans, cannot form a combination
/// that erases the sustained-flood signal or schedules a 1 ns wake loop while a
/// redraw is already queued.
#[derive(Debug, Default)]
pub(crate) struct OutputPaintPacer {
    phase: OutputPaintPhase,
}

impl OutputPaintPacer {
    pub(crate) fn defer(&mut self) {
        if self.phase == OutputPaintPhase::Idle {
            self.phase = OutputPaintPhase::Deferred;
        }
    }

    /// Mark a redraw request that will flush deferred output. Returns whether
    /// this call transitioned from deferred to newly queued.
    pub(crate) fn queue_deferred_redraw(&mut self) -> bool {
        if self.phase == OutputPaintPhase::Deferred {
            self.phase = OutputPaintPhase::Queued;
            true
        } else {
            false
        }
    }

    /// Consume a redraw callback. The return value is retained until frame
    /// outcome so flood accounting only advances on presentation.
    pub(crate) fn begin_frame(&mut self) -> bool {
        match self.phase {
            OutputPaintPhase::Deferred | OutputPaintPhase::Queued => {
                self.phase = OutputPaintPhase::Presenting;
                true
            }
            OutputPaintPhase::Idle | OutputPaintPhase::Presenting => false,
        }
    }

    pub(crate) fn presented(&mut self) {
        self.phase = OutputPaintPhase::Idle;
    }

    /// A frame that did not present retains output damage for the recovery
    /// deadline, but no longer claims a winit redraw is outstanding.
    pub(crate) fn presentation_failed(&mut self) {
        if self.phase == OutputPaintPhase::Presenting {
            self.phase = OutputPaintPhase::Deferred;
        }
    }

    /// A CPU window's frame was not drawn because the compositor had not
    /// taken the last one (`FrameOutcome::Paced`). The output stays dirty,
    /// and the presenter tick (`App::tick_cpu_presenter`) asks winit for the
    /// redraw once a frame can be drawn, so the redraw counts as queued and
    /// the pacer does not ask again meanwhile.
    pub(crate) fn paced(&mut self) {
        if self.phase == OutputPaintPhase::Presenting {
            self.phase = OutputPaintPhase::Queued;
        }
    }

    pub(crate) fn reset(&mut self) {
        self.phase = OutputPaintPhase::Idle;
    }

    pub(crate) fn is_deferred(&self) -> bool {
        matches!(
            self.phase,
            OutputPaintPhase::Deferred | OutputPaintPhase::Queued | OutputPaintPhase::Presenting
        )
    }

    pub(crate) fn redraw_queued(&self) -> bool {
        self.phase == OutputPaintPhase::Queued
    }
}

/// Pure per-window state machine for coalescing a monitor DPI transition with
/// its accompanying physical-size event.
///
/// On Windows, `WM_DPICHANGED` produces `ScaleFactorChanged` before the
/// `SetWindowPos`-driven `Resized`. Applying the new cell metrics to the old
/// physical size in the first event would transiently reflow every PTY, then
/// immediately reflow it back in the second event. Other winit backends are not
/// required to deliver that follow-up resize, so `AboutToWait` is a bounded
/// fallback once the renderer is usable.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DpiResizeEvent {
    ScaleFactorChanged,
    Resized {
        width: u32,
        height: u32,
        renderer_ready: bool,
    },
    AboutToWait {
        width: u32,
        height: u32,
        renderer_ready: bool,
    },
    RendererRebuilt {
        width: u32,
        height: u32,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DpiResizeAction {
    Defer,
    /// Keep the pending scale transition and schedule one more event-loop
    /// turn. This gives a backend's paired `Resized` event a chance to arrive
    /// before the bounded old-size fallback commits.
    DeferAndWake,
    ApplyLayout,
}

#[derive(Debug, Default)]
pub(crate) struct DpiResizeCoalescer {
    pending_scale_change: bool,
    fallback_turn_seen: bool,
}

impl DpiResizeCoalescer {
    pub(crate) fn on_event(&mut self, event: DpiResizeEvent) -> DpiResizeAction {
        match event {
            DpiResizeEvent::ScaleFactorChanged => {
                self.pending_scale_change = true;
                self.fallback_turn_seen = false;
                DpiResizeAction::Defer
            }
            DpiResizeEvent::Resized {
                width,
                height,
                renderer_ready,
            } => {
                if width == 0 || height == 0 || !renderer_ready {
                    return DpiResizeAction::Defer;
                }
                self.pending_scale_change = false;
                self.fallback_turn_seen = false;
                DpiResizeAction::ApplyLayout
            }
            DpiResizeEvent::AboutToWait {
                width,
                height,
                renderer_ready,
            } => {
                if !self.pending_scale_change || width == 0 || height == 0 || !renderer_ready {
                    return DpiResizeAction::Defer;
                }
                if !self.fallback_turn_seen {
                    self.fallback_turn_seen = true;
                    return DpiResizeAction::DeferAndWake;
                }
                self.pending_scale_change = false;
                self.fallback_turn_seen = false;
                DpiResizeAction::ApplyLayout
            }
            DpiResizeEvent::RendererRebuilt { width, height } => {
                if width == 0 || height == 0 {
                    return DpiResizeAction::Defer;
                }
                self.pending_scale_change = false;
                self.fallback_turn_seen = false;
                DpiResizeAction::ApplyLayout
            }
        }
    }

    pub(crate) fn render_allowed(&self) -> bool {
        !self.pending_scale_change
    }

    #[cfg(test)]
    fn is_pending(&self) -> bool {
        self.pending_scale_change
    }
}

/// Bounded retry state for a native PTY resize that failed after the local grid
/// accepted the desired geometry. Retries are deadline-driven so output/redraw
/// traffic cannot create a tight syscall loop, and stop after a finite burst;
/// any later real layout pass remains eligible to try again.
#[derive(Debug, Default)]
pub(crate) struct PtyResizeRetryState {
    deadline: Option<std::time::Instant>,
    attempts: u32,
}

impl PtyResizeRetryState {
    pub(crate) fn record_result(&mut self, now: std::time::Instant, failed: bool) {
        if !failed {
            *self = Self::default();
            return;
        }
        if self.deadline.is_some() || self.attempts >= PTY_RESIZE_RETRY_LIMIT {
            return;
        }
        self.attempts = self.attempts.saturating_add(1);
        let delay =
            capped_exponential_delay(PTY_RESIZE_RETRY_BASE, PTY_RESIZE_RETRY_MAX, self.attempts);
        self.deadline = Some(now + delay);
    }

    pub(crate) fn take_due(&mut self, now: std::time::Instant) -> bool {
        if self.deadline.is_none_or(|deadline| now < deadline) {
            return false;
        }
        self.deadline = None;
        true
    }

    pub(crate) fn remaining(&self, now: std::time::Instant) -> Option<std::time::Duration> {
        self.deadline
            .map(|deadline| deadline.saturating_duration_since(now))
    }
}

fn capped_exponential_delay(
    base: std::time::Duration,
    cap: std::time::Duration,
    attempt: u32,
) -> std::time::Duration {
    let shift = attempt.saturating_sub(1).min(16);
    base.saturating_mul(1_u32 << shift).min(cap)
}

/// The Peacock accent this window resolved and claimed.
pub(crate) struct WindowAccent {
    /// Authoritative process-local ownership, independent of presence I/O.
    pub(crate) local_claim: crate::window_accent::AccentClaim,
    /// The live color (recomputed from `slot` when the theme changes).
    pub(crate) color: kettle_config::Rgb,
    /// Index into `kettle_config::peacock_pool(theme)` — kept across theme
    /// switches so a window holds its position in the new theme's pool.
    pub(crate) slot: usize,
    /// Theme name and pool inputs the color was resolved against: the
    /// per-frame change detector. A palette edit can change the inputs while
    /// the theme name stays the same.
    pub(crate) theme_name: String,
    pub(crate) pool_candidates: [kettle_config::Rgb; 8],
    /// Cross-process presence claim; released when the window drops.
    pub(crate) presence: Option<crate::window_accent::AccentPresence>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ImePreeditOwner {
    Search,
    Terminal(u64),
    Other,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ImePreeditSession {
    pub(crate) owner: ImePreeditOwner,
    pub(crate) generation: u64,
    /// The focus generation at which the composition left the screen while
    /// its Commit could still arrive. Modal sessions stop guarding after the
    /// next focus move; terminal sessions guard until Commit or cancellation.
    pub(crate) ended: Option<u64>,
    /// An empty preedit may precede Commit; the next preedit starts fresh
    /// input if the old composition was cancelled after focus moved.
    pub(crate) empty_after_focus: bool,
}

/// How long the Shift hint stays on its pane.
pub(crate) const MOUSE_OVERRIDE_HINT_LIFETIME: std::time::Duration =
    std::time::Duration::from_secs(6);
/// The shortest time between two Shift hints in one window.
pub(crate) const MOUSE_OVERRIDE_HINT_GAP: std::time::Duration = std::time::Duration::from_secs(30);

/// The notice that Shift keeps a click for selection and the menu while a
/// program has mouse reporting on. It shows after a plain right-click went to
/// such a program: once per pane for each time the program turns reporting
/// on (the pane's own flag), and at most once every
/// `MOUSE_OVERRIDE_HINT_GAP` in a window.
#[derive(Debug, Default)]
pub(crate) struct MouseOverrideHint {
    last_shown: Option<std::time::Instant>,
    showing: Option<(u64, std::time::Instant)>,
}

impl MouseOverrideHint {
    /// A plain right-click press went to the program in `pane`. Show the hint
    /// unless the pane had it this session or the window had one too
    /// recently. A hint the window holds back leaves the pane unmarked, so
    /// it can still have its own later.
    pub(crate) fn right_click_reported(
        &mut self,
        pane: u64,
        pane_hinted: &mut bool,
        now: std::time::Instant,
    ) -> bool {
        if *pane_hinted
            || self
                .last_shown
                .is_some_and(|at| now.saturating_duration_since(at) < MOUSE_OVERRIDE_HINT_GAP)
        {
            return false;
        }
        *pane_hinted = true;
        self.last_shown = Some(now);
        self.showing = Some((pane, now + MOUSE_OVERRIDE_HINT_LIFETIME));
        true
    }

    /// The pane the hint shows on, until it expires or is dismissed.
    pub(crate) fn pane(&self) -> Option<u64> {
        self.showing.map(|(pane, _)| pane)
    }

    pub(crate) fn deadline(&self) -> Option<std::time::Instant> {
        self.showing.map(|(_, until)| until)
    }

    /// Take the hint down; a dismissed hint still counts for the gap.
    pub(crate) fn dismiss(&mut self) -> bool {
        self.showing.take().is_some()
    }

    /// Take the hint down once its time is up, saying whether it was.
    pub(crate) fn expire(&mut self, now: std::time::Instant) -> bool {
        self.deadline().is_some_and(|until| now >= until) && self.dismiss()
    }
}

/// How long a pointer that moved a theme picker selection must rest before
/// the window previews that theme, so a sweep across rows does not flash
/// every theme it crosses. The keyboard previews at once.
pub(crate) const THEME_HOVER_PREVIEW_DELAY: std::time::Duration =
    std::time::Duration::from_millis(150);

/// The open picker's list as the pointer and the wheel see it: the command
/// palette, theme, layout or SSH picker, whichever is open. Reset when one
/// opens.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct PickerView {
    /// The first row the list showed when it was last painted, or where the
    /// wheel left it. The list moves from there only as far as it must to
    /// keep the selection in view. `None` until it first paints.
    pub(crate) scroll: Option<usize>,
    /// Where the pointer was when the picker last saw it: at a hover, or when
    /// it opened, took a key or scrolled. Rows move under a pointer that
    /// stays put, so only a pointer somewhere else selects the row under it,
    /// and the keyboard's selection holds until the pointer really moves.
    pub(crate) pointer_seen: Option<PhysicalPosition<f64>>,
    /// The row under the pointer that a hover lights without selecting: the
    /// SSH launcher's Save or Remove row, which only a click or a deliberate
    /// Down selects.
    pub(crate) prelight: Option<usize>,
    /// Where a theme the pointer selected stands on its way to the window's
    /// preview; see `PointerPreview`.
    pub(crate) pointer_preview: PointerPreview,
    /// Clickable target hovered inside the theme picker's footer.
    pub(crate) footer_hover: Option<kettle_render::FooterHover>,
}

/// A theme picker selection the pointer made, which the window previews only
/// once the pointer rests on its row. The keyboard previews at once.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum PointerPreview {
    /// Nothing waits: the window wears the selection.
    #[default]
    None,
    /// The pointer is on the selected row: preview it at this instant if the
    /// pointer has not moved again by then. Each motion within the row, or a
    /// wheel step that moves the selection, sets a later one.
    At(std::time::Instant),
    /// The pointer left the row, or the window, before it rested. The window
    /// keeps the theme it wears until a key, or a rest on a row.
    Held,
}

/// How long "No hints here" stays on its pane.
pub(crate) const NO_HINTS_NOTICE_LIFETIME: std::time::Duration = std::time::Duration::from_secs(3);

/// Modifier-hold duration over which horizontal tab peek badges fade from
/// transparent (`0.0`) to opaque (`1.0`).
pub(crate) const TAB_HINT_PEEK_FADE: std::time::Duration = std::time::Duration::from_millis(255);

/// Frame step while fading horizontal tab peek badges in (`~60 fps`).
pub(crate) const TAB_HINT_PEEK_STEP: std::time::Duration = std::time::Duration::from_millis(16);

/// State machine driving the modifier-hold tab number badge fade (`0..255 ms`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TabHintPeek {
    #[default]
    Hidden,
    FadingIn {
        started: std::time::Instant,
        next_frame: std::time::Instant,
    },
    Visible,
    Suppressed,
}

impl TabHintPeek {
    /// Start fading in tab peek badges from `now`.
    pub(crate) fn begin(&mut self, now: std::time::Instant) {
        *self = Self::FadingIn {
            started: now,
            next_frame: (now + TAB_HINT_PEEK_STEP).min(now + TAB_HINT_PEEK_FADE),
        };
    }

    /// Suppress badges until modifiers are released (e.g. after pressing a key
    /// or hovering an actionable link). Returns `true` when visible badges hid.
    pub(crate) fn suppress(&mut self) -> bool {
        let was_visible = matches!(self, Self::FadingIn { .. } | Self::Visible);
        if !matches!(self, Self::Hidden) {
            *self = Self::Suppressed;
        }
        was_visible
    }

    /// Return to `Hidden` (used when modifiers are released or focus leaves).
    /// Returns `true` when visible badges cleared.
    pub(crate) fn reset(&mut self) -> bool {
        let was_visible = matches!(self, Self::FadingIn { .. } | Self::Visible);
        *self = Self::Hidden;
        was_visible
    }

    pub(crate) fn is_hidden(self) -> bool {
        matches!(self, Self::Hidden)
    }

    #[cfg(test)]
    pub(crate) fn is_suppressed(self) -> bool {
        matches!(self, Self::Suppressed)
    }

    /// `true` only while actively fading in and needing timer wakeups.
    pub(crate) fn is_active(self) -> bool {
        matches!(self, Self::FadingIn { .. })
    }

    /// Advance fade state at `now`, returning `(needs_redraw, next_wake)`.
    /// Under `reduced_motion`, skips intermediate frames and snaps at `255 ms`.
    pub(crate) fn poll(
        &mut self,
        now: std::time::Instant,
        reduced_motion: bool,
    ) -> (bool, Option<std::time::Instant>) {
        let Self::FadingIn {
            started,
            next_frame,
        } = self
        else {
            return (false, None);
        };
        let due = *started + TAB_HINT_PEEK_FADE;
        if now >= due {
            *self = Self::Visible;
            return (true, None);
        }
        if reduced_motion {
            return (false, Some(due));
        }
        if now >= *next_frame {
            *next_frame = (now + TAB_HINT_PEEK_STEP).min(due);
            return (true, Some(*next_frame));
        }
        (false, Some(*next_frame))
    }

    /// Current badge opacity (`0.0..=1.0`) at `now`.
    pub(crate) fn alpha(self, now: std::time::Instant, reduced_motion: bool) -> f32 {
        match self {
            Self::Hidden | Self::Suppressed => 0.0,
            Self::Visible => 1.0,
            Self::FadingIn { started, .. } => {
                if reduced_motion {
                    0.0
                } else {
                    let elapsed = now.saturating_duration_since(started).as_secs_f32();
                    (elapsed / TAB_HINT_PEEK_FADE.as_secs_f32()).clamp(0.0, 1.0)
                }
            }
        }
    }
}

/// The pane status that says quick select found nothing to label, so the
/// key that asked for it does not seem to do nothing.
#[derive(Debug, Default)]
pub(crate) struct NoHintsNotice {
    showing: Option<(u64, std::time::Instant)>,
}

impl NoHintsNotice {
    /// Show the notice on `pane` for `NO_HINTS_NOTICE_LIFETIME` from `now`.
    pub(crate) fn show(&mut self, pane: u64, now: std::time::Instant) {
        self.showing = Some((pane, now + NO_HINTS_NOTICE_LIFETIME));
    }

    /// The pane the notice shows on, until it expires or is dismissed.
    pub(crate) fn pane(&self) -> Option<u64> {
        self.showing.map(|(pane, _)| pane)
    }

    pub(crate) fn deadline(&self) -> Option<std::time::Instant> {
        self.showing.map(|(_, until)| until)
    }

    /// Take the notice down, saying whether it was up.
    pub(crate) fn dismiss(&mut self) -> bool {
        self.showing.take().is_some()
    }

    /// Take the notice down once its time is up, saying whether it was.
    pub(crate) fn expire(&mut self, now: std::time::Instant) -> bool {
        self.deadline().is_some_and(|until| now >= until) && self.dismiss()
    }
}

const MEDIA_RECEIPT_EXPANDED: std::time::Duration = std::time::Duration::from_secs(4);
const MEDIA_RECEIPT_LIFETIME: std::time::Duration = std::time::Duration::from_secs(30);
const MEDIA_RECEIPT_HARD_LIFETIME: std::time::Duration = std::time::Duration::from_secs(120);

pub(crate) struct PendingVideoPasteReceipt {
    pub(crate) pane_id: u64,
    pub(crate) generation: u64,
    pub(crate) request: crate::video_preview::VideoPasteRequest,
    pub(crate) remote: bool,
    pub(crate) prefer_top: bool,
    pub(crate) created_at: std::time::Instant,
    pub(crate) previous_receipt: Option<MediaPasteReceiptState>,
}

impl PendingVideoPasteReceipt {
    pub(crate) fn deadline(&self) -> std::time::Instant {
        self.created_at + crate::video_preview::PENDING_RECEIPT_TIMEOUT
    }

    pub(crate) fn expired(&self, now: std::time::Instant) -> bool {
        now >= self.deadline()
    }

    pub(crate) fn merge_drop(
        &mut self,
        pane_id: u64,
        request: &crate::video_preview::VideoPasteRequest,
        now: std::time::Instant,
    ) -> bool {
        self.pane_id == pane_id
            && self
                .request
                .merge_drop(request, now.saturating_duration_since(self.created_at))
    }
}

pub(crate) enum MediaPasteReceiptKind {
    Image {
        original_width: u32,
        original_height: u32,
    },
    Video {
        candidate: Box<crate::video_preview::VideoPasteCandidate>,
        generation: u64,
        preview_pending: bool,
        created_at: std::time::Instant,
    },
}

/// Window-local receipt for the exact media path Kettle queued. Keeping the
/// pane id here prevents a focus move from projecting the preview over another
/// split.
pub(crate) struct MediaPasteReceiptState {
    pub(crate) pane_id: u64,
    pub(crate) path: std::path::PathBuf,
    pub(crate) image: Option<kettle_core::ImageData>,
    pub(crate) kind: MediaPasteReceiptKind,
    pub(crate) remote: bool,
    /// Corner chosen when the receipt is created. Latching this keeps output
    /// that moves the terminal cursor from making the card jump mid-life.
    pub(crate) prefer_top: bool,
    expanded_until: std::time::Instant,
    expires_at: std::time::Instant,
    hard_expires_at: std::time::Instant,
    hover_started: Option<std::time::Instant>,
    collapsed: bool,
}

impl MediaPasteReceiptState {
    pub(crate) fn new_image(
        pane_id: u64,
        path: std::path::PathBuf,
        preview: crate::paste_image::PastedImagePreview,
        remote: bool,
        prefer_top: bool,
        now: std::time::Instant,
    ) -> Self {
        Self {
            pane_id,
            path,
            image: Some(preview.image),
            kind: MediaPasteReceiptKind::Image {
                original_width: preview.original_width,
                original_height: preview.original_height,
            },
            remote,
            prefer_top,
            expanded_until: now + MEDIA_RECEIPT_EXPANDED,
            expires_at: now + MEDIA_RECEIPT_LIFETIME,
            hard_expires_at: now + MEDIA_RECEIPT_HARD_LIFETIME,
            hover_started: None,
            collapsed: false,
        }
    }

    pub(crate) fn new_video(
        pane_id: u64,
        candidate: &crate::video_preview::VideoPasteCandidate,
        generation: u64,
        remote: bool,
        prefer_top: bool,
        now: std::time::Instant,
    ) -> Self {
        Self {
            pane_id,
            path: candidate.path().to_path_buf(),
            image: None,
            kind: MediaPasteReceiptKind::Video {
                candidate: Box::new(candidate.clone()),
                generation,
                preview_pending: true,
                created_at: now,
            },
            remote,
            prefer_top,
            expanded_until: now + MEDIA_RECEIPT_EXPANDED,
            expires_at: now + MEDIA_RECEIPT_LIFETIME,
            hard_expires_at: now + MEDIA_RECEIPT_HARD_LIFETIME,
            hover_started: None,
            collapsed: false,
        }
    }

    pub(crate) fn merge_drop(
        &mut self,
        pane_id: u64,
        candidate: &crate::video_preview::VideoPasteCandidate,
        now: std::time::Instant,
    ) -> bool {
        let MediaPasteReceiptKind::Video {
            candidate: retained,
            created_at,
            ..
        } = &mut self.kind
        else {
            return false;
        };
        if self.pane_id != pane_id
            || retained.source != crate::video_preview::VideoPasteSource::Drop
            || candidate.source != crate::video_preview::VideoPasteSource::Drop
            || candidate.path() == self.path
            || now.saturating_duration_since(*created_at) > std::time::Duration::from_millis(250)
        {
            return false;
        }
        retained.count = retained.count.saturating_add(candidate.count);
        true
    }

    pub(crate) fn finish_video_preview(
        &mut self,
        generation: u64,
        preview: Option<kettle_core::ImageData>,
    ) -> bool {
        let MediaPasteReceiptKind::Video {
            generation: active,
            preview_pending,
            ..
        } = &mut self.kind
        else {
            return false;
        };
        if *active != generation {
            return false;
        }
        *preview_pending = false;
        self.image = preview;
        true
    }

    pub(crate) fn expanded(&self, now: std::time::Instant) -> bool {
        self.hover_started.is_some() || (!self.collapsed && now < self.expanded_until)
    }

    pub(crate) fn live(&self, now: std::time::Instant) -> bool {
        now < self.hard_expires_at && (self.hover_started.is_some() || now < self.expires_at)
    }

    pub(crate) fn set_hover(&mut self, hovered: bool, now: std::time::Instant) -> bool {
        match (self.hover_started, hovered) {
            (None, true) => {
                self.hover_started = Some(now);
                true
            }
            (Some(started), false) => {
                let paused = now.saturating_duration_since(started);
                self.expanded_until = (self.expanded_until + paused).min(self.hard_expires_at);
                self.expires_at = (self.expires_at + paused).min(self.hard_expires_at);
                self.hover_started = None;
                true
            }
            _ => false,
        }
    }

    pub(crate) fn next_deadline(&self, now: std::time::Instant) -> Option<std::time::Instant> {
        if self.hover_started.is_some() {
            return (self.hard_expires_at > now).then_some(self.hard_expires_at);
        }
        [
            (!self.collapsed).then_some(self.expanded_until),
            Some(self.expires_at),
            Some(self.hard_expires_at),
        ]
        .into_iter()
        .flatten()
        .filter(|deadline| *deadline > now)
        .min()
    }

    pub(crate) fn mark_collapsed_if_due(&mut self, now: std::time::Instant) -> bool {
        if self.hover_started.is_none() && !self.collapsed && now >= self.expanded_until {
            self.collapsed = true;
            true
        } else {
            false
        }
    }
}

/// The SSH launcher's status line after a save or removal, and the query it
/// was set for. It shows while the query is unchanged, so the next edit
/// brings the key hint back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SshStatus {
    pub(crate) text: String,
    pub(crate) query: String,
    /// When true, show as a wrapped pinned status banner below the picker
    /// header (for longer config diagnostics that would drop in the header
    /// hint lane on default-sized windows).
    pub(crate) banner: bool,
}

/// The theme picker's query and selected row, and the theme it opened on. That
/// theme fixes the list's order while the preview changes the live theme and
/// is ticked; the window's theme before the picker is what Esc restores.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ThemePickerState {
    pub(crate) query: crate::text_editor::TextEditor,
    pub(crate) selected: usize,
    pub(crate) opened_on: String,
    /// The side the user chose on the picker's status line; `None` edits
    /// the side the window wears. See `theme_commit_plan`.
    pub(crate) slot: Option<kettle_render::ThemeSlot>,
}

/// One shelf item, with shared view state for the overlay and pinned lane.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PreviewPanel {
    pub(crate) item: u64,
    /// The rendered item, or its source.
    pub(crate) mode: kettle_render::MediaLaneMode,
    /// The canvas the user chose for the item, over its kind's own.
    pub(crate) canvas: Option<kettle_render::MediaCanvas>,
    /// The first source row and column in view.
    pub(crate) scroll: (usize, usize),
    /// What the lane last did, shown until the next thing it does.
    pub(crate) notice: Option<LaneNotice>,
    /// How the rendered item is zoomed and panned.
    pub(crate) view: kettle_render::MediaViewport,
    /// The page of the item's gallery asked for last and not yet shown, with
    /// the item's generation then: only that request's render is taken, and
    /// the next step counts from its page.
    pub(crate) page: Option<(u64, crate::media::PageAsk)>,
    /// Pre-play mute preference toggled before a video session is opened.
    pub(crate) pre_play_muted: bool,
}

impl PreviewPanel {
    /// A lane showing `item` rendered and fitted, on its kind's canvas.
    pub(crate) fn new(item: u64) -> Self {
        Self {
            item,
            mode: kettle_render::MediaLaneMode::Rendered,
            canvas: None,
            scroll: (0, 0),
            notice: None,
            view: kettle_render::MediaViewport::FIT,
            page: None,
            pre_play_muted: false,
        }
    }
}

/// A primary press on a lane's edge, which resizes the lane as it moves. The
/// lane repaints at once; its terminal's PTY is resized at most every
/// [`LANE_RESIZE_PTY_INTERVAL`], and once more when the drag ends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LaneResize {
    pub(crate) pane: u64,
    /// When the PTYs were last resized for it.
    pub(crate) resized: std::time::Instant,
    /// Whether the lane moved since.
    pub(crate) pending: bool,
}

/// How often a lane's edge drag resizes the PTYs.
pub(crate) const LANE_RESIZE_PTY_INTERVAL: std::time::Duration =
    std::time::Duration::from_millis(33);

/// A primary press on a lane's rendered item, which pans it once it moves
/// past a few pixels. The release is the lane's, wherever it lands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LaneDrag {
    pub(crate) pane: u64,
    pub(crate) item: (u64, u64),
    /// Where the press was, in physical pixels.
    pub(crate) from: (f64, f64),
    /// Where the pointer was at the last pan.
    pub(crate) last: (f64, f64),
    /// Past the threshold: the pointer's motion pans the item.
    pub(crate) panning: bool,
    /// Fraction of the video selected by a timeline drag, even before playback.
    pub(crate) scrub: Option<f64>,
}

/// What a lane says it did, in place of its hint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LaneNotice {
    ImageCopied,
    SourceCopied,
    CopyFailed,
    /// A copy runs, and another waits.
    CopyBusy,
    /// Rendering the item again on the canvas chosen.
    Rendering,
    /// Rendering the gallery page asked for.
    RenderingPage,
    /// Another page of a document is being drawn.
    RenderingDocumentPage,
    /// That render failed; the item shows as it was.
    RenderFailed,
    PageInput,
    PdfPasswordRequired,
    /// The file changed since the item was rendered.
    Changed,
    AnimationFailed,
    AnimationBusy,
    /// A video's silent preview could not be made.
    PreviewFailed,
    /// Its frames did not come within their two seconds.
    PreviewTimedOut,
    /// No decoder Kettle may use reads the video.
    PreviewNeedsDecoder,
    /// The system has no sandbox to decode the video in.
    PreviewNeedsSandbox,
    /// The video could not be opened or stopped while it played.
    VideoFailed,
    /// The video did not open in time.
    VideoTimedOut,
    /// No decoder Kettle may use plays this video.
    VideoNeedsDecoder,
    /// No sandbox to decode the video in.
    VideoNeedsSandbox,
}

/// The real pointer resting on a lane's picture: where, since when, and
/// whether a hover loop already started from this rest. Another starts only
/// after the pointer leaves and comes back.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LaneHover {
    pub(crate) pane: u64,
    /// Where the pointer rests, so that moving starts the rest again.
    pub(crate) at: Option<(f64, f64)>,
    pub(crate) since: std::time::Instant,
    pub(crate) used: bool,
}

/// The surface capabilities a window gets at creation. Winit fixes the
/// window's transparency and blur request then, and macOS keeps its native
/// material on the same alpha decision, so a later reload cannot add either.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct SurfaceCaps {
    /// The configured background needed an alpha surface.
    pub(crate) alpha: bool,
    /// The window asked the window system for blur.
    pub(crate) blur: bool,
}

impl SurfaceCaps {
    pub(crate) fn for_config(cfg: &kettle_config::Config) -> Self {
        Self {
            alpha: kettle_render::window_requires_alpha_surface(cfg),
            blur: cfg.window_blur,
        }
    }

    /// Whether the window must be created with these capabilities.
    pub(crate) fn transparent_window(self) -> bool {
        self.alpha || self.blur
    }

    /// Whether `cfg` needs a capability this window was created without, so
    /// only a new window can show it. Lowering the opacity of a window that is
    /// already translucent, or turning blur off, applies at once. Blur counts
    /// only where the session `can_blur`: a new window would not blur either.
    pub(crate) fn lacks_for(self, cfg: &kettle_config::Config, can_blur: bool) -> bool {
        let wanted = Self::for_config(cfg);
        (wanted.alpha && !self.alpha) || (can_blur && wanted.blur && !self.blur)
    }
}

/// A title-bar tab strip between two of its layouts: where an overflowing
/// strip is scrolled to, the hold a close with the pointer leaves on it, and
/// what it last laid out. Every layout reads and updates it, so painting,
/// hit tests, the wheel and the arrows see one strip.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct TitlebarStrip {
    /// The first tab an overflowing strip shows.
    pub(crate) first: usize,
    /// How many tabs fit between its arrows; 0 while it does not overflow.
    pub(crate) slots: usize,
    /// The tab width, the arrow width and the strip width last laid out.
    pub(crate) width: f32,
    pub(crate) arrow: f32,
    pub(crate) strip: f32,
    /// Outer lead offset, drag reserve/floor, and lane `(x, width)` used when
    /// laying out `strip`, so a pointer-close hold preserves absolute tab edges.
    pub(crate) lead: f32,
    pub(crate) drag: f32,
    pub(crate) floor: f32,
    pub(crate) lane: (u32, u32),
    /// The active tab, tab count, slots and strip width the last layout
    /// saw. When one of them changes the strip scrolls the active tab
    /// into view: a new tab, a tab chosen from the keyboard, a close, a
    /// resize or a display-scale change.
    pub(crate) seen: Option<(usize, usize, usize, u32)>,
    /// The tabs held after a close with the pointer.
    pub(crate) held: Option<HeldTabs>,
}

/// After a close with the pointer, the remaining tabs keep their width and
/// place while the pointer stays on the strip, so the next tab's close
/// button comes to rest under it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct HeldTabs {
    /// The tab count and strip width the hold applies to; any other lets go.
    pub(crate) tabs: usize,
    pub(crate) strip: u32,
    pub(crate) width: f32,
    pub(crate) arrow: f32,
    pub(crate) first: usize,
    /// Slots between the arrows, 0 when the strip did not overflow.
    pub(crate) slots: usize,
    pub(crate) lead: f32,
    pub(crate) drag: f32,
    pub(crate) floor: f32,
    pub(crate) lane: (u32, u32),
}

impl TitlebarStrip {
    /// The hold that keeps this strip, as laid out before a close with the
    /// pointer, for the `tabs` the close left. Nothing to hold before a
    /// first layout.
    pub(crate) fn held_after_close(&self, tabs: usize) -> Option<HeldTabs> {
        (self.strip > 0.0 && tabs > 0).then_some(HeldTabs {
            tabs,
            strip: self.strip.to_bits(),
            width: self.width,
            arrow: self.arrow,
            first: self.first,
            slots: self.slots,
            lead: self.lead,
            drag: self.drag,
            floor: self.floor,
            lane: self.lane,
        })
    }

    /// Scroll an overflowing strip `step` tabs toward its end, or toward its
    /// start when negative, as its arrows and the wheel do, leaving the
    /// active tab where it is. Says whether the strip moved.
    pub(crate) fn scroll(&mut self, step: isize, tabs: usize) -> bool {
        if self.slots == 0 {
            return false;
        }
        let first = self
            .first
            .saturating_add_signed(step)
            .min(tabs.saturating_sub(self.slots));
        self.held = None;
        let moved = first != self.first;
        self.first = first;
        moved
    }
}

/// How long a Settings toggle switch animates between states.
pub(crate) const SETTINGS_TOGGLE_ANIM_DURATION: std::time::Duration =
    std::time::Duration::from_millis(140);
/// How long a prompt-jump arrival wash stays visible.
pub(crate) const PROMPT_JUMP_HIGHLIGHT_DURATION: std::time::Duration =
    std::time::Duration::from_millis(450);
/// How long an Auto scrollbar eases between rest and active states.
pub(crate) const SCROLLBAR_EASE_DURATION: std::time::Duration =
    std::time::Duration::from_millis(120);

/// Active prompt-jump row highlight state for one pane.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PromptJumpHighlight {
    pub(crate) row: u64,
    pub(crate) started: std::time::Instant,
    pub(crate) reduce_motion: bool,
}

/// Active scrollbar rest/active transition for one pane.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ScrollbarEase {
    pub(crate) from: f32,
    pub(crate) to: f32,
    pub(crate) started: std::time::Instant,
}

impl ScrollbarEase {
    pub(crate) fn value_at(self, now: std::time::Instant) -> Option<f32> {
        let elapsed = now.saturating_duration_since(self.started);
        if elapsed >= SCROLLBAR_EASE_DURATION {
            return None;
        }
        let u = elapsed.as_secs_f32() / SCROLLBAR_EASE_DURATION.as_secs_f32();
        let eased = crate::motion::ease_out_cubic(u);
        Some(self.from + (self.to - self.from) * eased)
    }
}

pub(crate) fn settings_toggle_value_at(
    from: f32,
    to: f32,
    started: std::time::Instant,
    now: std::time::Instant,
) -> Option<f32> {
    let elapsed = now.saturating_duration_since(started);
    if elapsed >= SETTINGS_TOGGLE_ANIM_DURATION {
        return None;
    }
    let u = elapsed.as_secs_f32() / SETTINGS_TOGGLE_ANIM_DURATION.as_secs_f32();
    let eased = crate::motion::ease_out_cubic(u);
    Some(from + (to - from) * eased)
}

pub(crate) fn prompt_jump_alpha_at(
    highlight: PromptJumpHighlight,
    motion_allowed: bool,
    now: std::time::Instant,
) -> Option<f32> {
    let elapsed = now.saturating_duration_since(highlight.started);
    if elapsed >= PROMPT_JUMP_HIGHLIGHT_DURATION {
        return None;
    }
    if highlight.reduce_motion || !motion_allowed {
        Some(0.14)
    } else {
        let u = elapsed.as_secs_f32() / PROMPT_JUMP_HIGHLIGHT_DURATION.as_secs_f32();
        let eased = crate::motion::ease_out_cubic(u);
        Some(0.22 * (1.0 - eased))
    }
}

/// One match row produced by Find Across Panes & Tabs (`Action::StartGlobalSearch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GlobalSearchHit {
    pub(crate) tab_idx: usize,
    pub(crate) pane_id: u64,
    pub(crate) span: kettle_core::SearchSpan,
    pub(crate) history: (bool, u64, u64),
    pub(crate) columns: usize,
    pub(crate) reflow_generation: Option<u64>,
    pub(crate) location: String,
    pub(crate) snippet: String,
    pub(crate) match_bytes: std::ops::Range<usize>,
}

pub(crate) struct WindowState {
    /// Stable per-window sequence number (1-based, process-lifetime unique).
    /// Exposed to agents via the ctl API and used as the map key. Never
    /// reused, so an agent holding a seq can't be aliased onto a new window.
    pub(crate) seq: u64,
    /// Known at creation, before an in-process quick terminal is registered.
    pub(crate) is_quick_terminal: bool,
    /// Declared BEFORE `window`: the renderer owns the wgpu `Surface` created
    /// from this window, and struct fields drop in declaration order — the
    /// surface must go before the `Arc<Window>` it borrows from.
    pub(crate) renderer: Option<Renderer>,
    /// Cell and surface size, in physical pixels, measured before the
    /// renderer exists, so the first pane can start while the GPU
    /// initializes. The renderer's own metrics win once it exists.
    pub(crate) startup_cell: Option<(f32, f32)>,
    pub(crate) startup_scale: f32,
    pub(crate) startup_surface: Option<(u32, u32)>,
    /// The fonts `startup_cell` was measured with, until the renderer takes
    /// them over.
    pub(crate) startup_fonts: Option<kettle_render::StartupFonts>,
    pub(crate) pre_launch: Option<crate::app::StartupMonitor>,
    /// macOS: the Core Animation layer that blinks the cursor, installed at
    /// the first hand-off. Declared before `window`, so it leaves the view's
    /// layer tree before the view goes.
    pub(crate) cursor_layer: Option<crate::macos_cursor_layer::CursorLayer>,
    pub(crate) native_fullscreen: Option<crate::native_fullscreen::NativeFullscreen>,
    // Shared titlebar-strip mode; the name predates Linux CSD support.
    pub(crate) macos_titlebar_tabs: bool,
    pub(crate) linux_titlebar: bool,
    pub(crate) pressed_window_control: Option<kettle_render::WindowControl>,
    pub(crate) hovered_window_control: Option<kettle_render::WindowControl>,
    /// The title-bar tab strip's scroll position and hold; layouts update
    /// it through a shared reference.
    pub(crate) titlebar_strip: std::cell::Cell<TitlebarStrip>,
    pub(crate) titlebar_click: Option<(std::time::Instant, f32, f32)>,
    /// The primary button is down in this window, as title-bar tracking saw.
    pub(crate) titlebar_pressed: bool,
    /// Kettle made the window unmovable because the pointer is over, or
    /// pressed, a title-bar control; see `titlebar_hold_after`.
    pub(crate) titlebar_window_held: bool,
    pub(crate) native_caption_drag: Option<crate::native_drag::NativeCaptionDrag>,
    pub(crate) window: Option<Arc<Window>>,
    pub(crate) native_material: Option<crate::native_material::NativeMaterial>,
    /// Native accessibility bridge. Constructed while the window is still
    /// hidden, before its first `set_visible(true)`.
    pub(crate) accessibility: Option<accesskit_winit::Adapter>,
    /// Accessibility updates are content-keyed and rate-limited so an active
    /// AT-SPI/UIA client cannot turn terminal repaint throughput into unbounded
    /// native accessibility traffic on the UI thread.
    pub(crate) accessibility_key: Option<u64>,
    /// Row node IDs stay stable across text-only accessibility updates.
    pub(crate) accessibility_text_rows:
        std::cell::RefCell<std::collections::HashMap<u64, Vec<accesskit::NodeId>>>,
    /// Per pane: where its output was last read for screen readers, and the
    /// latest announcement (its serial picks the live node's id).
    pub(crate) accessibility_output:
        std::cell::RefCell<std::collections::HashMap<u64, crate::app::OutputAnnouncement>>,
    pub(crate) accessibility_updated_at: Option<std::time::Instant>,
    pub(crate) accessibility_pending: bool,
    /// Short-lived thumbnail for a Kettle-created clipboard bitmap or an
    /// accepted video path. It is projected only while its owning pane remains
    /// focused and visible.
    pub(crate) media_paste_receipt: Option<MediaPasteReceiptState>,
    /// Accepted video path awaiting trust validation and poster extraction on
    /// the bounded background pipeline. It has no visible projection.
    pub(crate) pending_video_paste_receipt: Option<PendingVideoPasteReceipt>,
    /// A paste whose clipboard answer the window stopped waiting for, and
    /// where that answer goes (`App::poll_clipboard_wait`).
    pub(crate) clipboard_wait: Option<crate::app::ClipboardWait>,
    /// OS taskbar progress, driven by the focused pane's OSC 9;4
    /// state each frame (pwsh 7 / Windows Terminal parity). No-op off Windows.
    pub(crate) taskbar: crate::taskbar::Taskbar,
    /// True while an OS attention request (taskbar flash / dock
    /// bounce) is outstanding. winit's `request_user_attention(None)` doesn't
    /// reliably stop the Win11 taskbar flash, so we track outstanding requests
    /// and clear them directly via `Taskbar::clear_attention` on focus-gain.
    pub(crate) attention_active: bool,
    /// This window's tab/pane multiplexer. Panes are self-contained (PTY +
    /// reader thread + channels), so a tab can move between windows by
    /// moving its panes between Muxes — the PTYs never notice.
    pub(crate) mux: Mux,
    /// Scrollback search is OS-window chrome, not terminal/mux state. Keeping
    /// it here prevents one window's modal and editor focus from leaking into
    /// another and lets a tab move without carrying transient UI state.
    pub(crate) search: SearchState,
    /// Last query per pane, memory-only. Reopening search restores the pane's
    /// local query without persisting terminal contents to disk.
    pub(crate) search_queries: std::collections::HashMap<u64, String>,
    /// Rows resizes pushed off each pane's primary screen into its history
    /// while the search lane was open, starting with the lane's own opening.
    /// Closing the lane takes back only these, so the lines above stay where
    /// they were. It outlives retargeting, which rebuilds `search` without
    /// moving the lane.
    pub(crate) search_lane_pushed: std::collections::HashMap<u64, usize>,
    pub(crate) mods: ModifiersState,
    #[cfg(target_os = "macos")]
    pub(crate) macos_raw_mods: ModifiersState,
    #[cfg(target_os = "macos")]
    pub(crate) macos_left_option_pressed: bool,
    #[cfg(target_os = "macos")]
    pub(crate) macos_right_option_pressed: bool,
    /// Physical keys whose press was consumed by Kettle UI/keybindings. Their
    /// matching release must not leak to a Kitty-protocol client after the UI
    /// state that consumed the press has already closed.
    pub(crate) suppressed_key_releases: std::collections::HashSet<winit::keyboard::PhysicalKey>,
    /// Physical keys for which at least one press/repeat reached the PTY. This
    /// prevents a later geometry or modal transition from swallowing the
    /// matching release and leaving a Kitty-protocol client with a stuck key.
    pub(crate) terminal_owned_key_releases: std::collections::HashSet<winit::keyboard::PhysicalKey>,
    pub(crate) terminal_key_release_bytes:
        std::collections::HashMap<(PhysicalKey, u64), crate::app::TerminalKeyRelease>,
    pub(crate) terminal_key_recipients:
        std::collections::HashMap<PhysicalKey, std::collections::HashSet<u64>>,
    /// Keys whose press closed or replaced a Kettle modal (the search bar,
    /// palette, menu, a dialog, vi mode...), each until it is released. Their
    /// repeats are dropped instead of reaching whatever the modal uncovered,
    /// so holding Enter to confirm a paste cannot send the shell an extra
    /// Enter.
    pub(crate) closing_keys: std::collections::HashSet<winit::keyboard::PhysicalKey>,
    /// Active input-method composition and its byte-indexed selection range.
    /// Committed text is written to the PTY and this preedit is cleared.
    pub(crate) ime_preedit: Option<(String, Option<(usize, usize)>)>,
    /// Surface that owned the active composition. If ownership changes before
    /// Commit, the old composition is discarded instead of escaping across a
    /// modal boundary into Search or the terminal PTY.
    pub(crate) ime_preedit_owner: Option<ImePreeditSession>,
    /// Incremented whenever keyboard focus moves between Kettle-owned input surfaces. A delayed
    /// IME Commit is accepted only by the exact generation that received its Preedit.
    pub(crate) ime_focus_generation: u64,
    pub(crate) cursor: PhysicalPosition<f64>,
    /// Sub-detent wheel residue for this window. Precision touchpads and
    /// high-resolution wheels report a fraction of a detent per event; without
    /// carrying the remainder across events every one of them quantizes to zero
    /// and the wheel does nothing at all. Per-window because each OS window has
    /// its own independent pointer-event stream.
    pub(crate) wheel: crate::input::WheelAccum,
    /// The wheel's motion over a preview lane, apart from the terminal's.
    pub(crate) lane_wheel: crate::input::WheelAccum,
    /// A press on a lane's rendered item, until its release.
    pub(crate) lane_drag: Option<LaneDrag>,
    /// Last click inside a rendered lane/viewer canvas for double-click Fit <-> 200% zoom.
    pub(crate) lane_last_click: Option<(Instant, (u64, u64), f32, f32)>,
    /// A press on a lane's edge, until its release.
    pub(crate) lane_resize: Option<LaneResize>,
    /// The preview lane holding the keyboard (`focus_preview`), if one is.
    pub(crate) preview_focus: Option<crate::media::PreviewFocus>,
    pub(crate) preview_overlay: Option<crate::media::Overlay>,
    /// Each lane's sharper pixels for its zoomed view, by pane.
    pub(crate) lane_crops: std::collections::HashMap<u64, crate::media::LaneCrop>,
    /// Each lane's silent video preview, by pane: being made, playing, or
    /// its frames held while the poster shows.
    pub(crate) lane_previews: std::collections::HashMap<u64, crate::media::LanePreview>,
    /// Each lane's video playing, paused or stopped where it stood, by pane.
    pub(crate) lane_playbacks: std::collections::HashMap<u64, crate::media::LanePlayback>,
    /// The lane whose picture the real pointer rests on: what starts a
    /// hover preview.
    pub(crate) lane_hover: Option<LaneHover>,
    /// The lane button under the real pointer, by pane, whose chip is lit.
    pub(crate) lane_control_hover: Option<(u64, kettle_render::MediaLaneHit)>,
    /// The toast or notice button under the real pointer, which is lit.
    pub(crate) toast_control_hover: Option<kettle_render::Rect4>,
    pub(crate) selecting: bool,
    pub(crate) selection_hint_plain: bool,
    /// Pane that owns the active pointer selection gesture. Focus can
    /// move through ctl/Lua while a drag is live; pinning the id prevents the
    /// next frame from extending or scrolling an unrelated split.
    pub(crate) selecting_pane: Option<u64>,
    /// Vertical outer-client edge crossed by an active selection drag:
    /// `1` = top/history, `-1` = bottom/present, `0` = pointer inside or a
    /// horizontal exit. `CursorLeft` has no coordinate, so this latches the
    /// direction inferred from the last in-client position.
    pub(crate) selection_autoscroll_edge: i8,
    /// When selection autoscroll last scrolled a step, used to pace both
    /// redraw requests and viewport steps to ~30 fps on high-refresh displays.
    pub(crate) last_autoscroll_tick: Option<std::time::Instant>,
    /// Whether the pointer crossed the drag threshold after the current
    /// selection press. The inner auto-scroll zone is a drag affordance; a
    /// held click and sub-threshold jitter at the edge must remain inert.
    pub(crate) selection_dragged: bool,
    /// Physical cursor position of the current selection press. Some native
    /// backends deliver a duplicate cursor-moved event after mouse-down; the
    /// inner edge zone arms only after measured travel from this point.
    pub(crate) selection_drag_origin: Option<PhysicalPosition<f64>>,
    /// Mouse button that owns the active selection gesture. Shift+right-click
    /// extends an existing selection and may continue dragging, so its matching
    /// right-button release must end the gesture just like a left-button drag.
    pub(crate) selection_button: Option<u8>,
    /// Distance from the pointer to the dragged thumb's top edge. Keeping the
    /// grab offset prevents the thumb from jumping when a drag starts.
    pub(crate) scrollbar_drag_offset: Option<f32>,
    /// The pane whose scrollbar gutter is under the pointer.
    /// Drives the overlay scrollbar's bright (vs dim-at-rest) opacity with no
    /// fade timer, so it costs zero idle wakeups — just a single repaint on the
    /// hover-enter / hover-leave transition.
    pub(crate) scrollbar_hover: Option<u64>,
    /// In-progress mouse drag of a split divider. `Some`
    /// while the left button is held after a press landed on a divider seam;
    /// each CursorMoved recomputes the addressed split's ratio from the cursor.
    pub(crate) dragging_split: Option<SplitDrag>,
    /// The last primary divider press, cleared as soon as a drag moves it.
    pub(crate) divider_click: Option<DividerClick>,
    /// Cache key for the last viewport link-autodetect scan — see
    /// app.rs (`scan_links` re-scans only on output, resize, scroll, focus or
    /// cwd).
    pub(crate) links_scan_key: Option<LinksScanKey>,
    pub(crate) link_hover_key: Option<LinksScanKey>,
    /// Link group currently hovered on the last presented frame, so `CursorMoved`
    /// only redraws when link hover actually enters, switches, or leaves a link.
    pub(crate) hovered_link_group: Option<usize>,
    /// The buttons whose press a pane's program received, each with that
    /// pane, until its one release goes there too.
    pub(crate) held_buttons: crate::held_buttons::HeldButtons,
    /// Last `(pane, row, col)` reported to a mouse-tracking app, so
    /// cell-motion reports (1002/1003) fire only on a cell crossing. Pane
    /// identity is part of the key because wheel input can target a hovered
    /// split without moving keyboard focus; a report in one pane must never
    /// suppress the first same-coordinate report in another.
    pub(crate) last_mouse_cell: Option<(u64, usize, usize)>,
    pub(crate) links: Vec<kettle_core::Link>,
    /// `Some((query, selected))` while the SSH launcher is open. Selection
    /// indexes the rows `ssh_rows` builds: configured hosts, imported aliases,
    /// then Connect to the typed target.
    pub(crate) ssh_input: Option<(crate::text_editor::TextEditor, usize)>,
    /// `Host` aliases read from `~/.ssh/config` when the launcher last opened
    /// (`ssh-config-hosts`). Replaced on every open; never persisted.
    pub(crate) ssh_imported: Vec<String>,
    /// The launcher's status line; see [`SshStatus`]. Cleared on every open.
    pub(crate) ssh_status: Option<SshStatus>,
    /// The configured hosts the open launcher's selection was made against.
    /// When `cfg.ssh_hosts` no longer equals it, `sync_ssh_hosts` moves the
    /// selection back to row 0.
    pub(crate) ssh_hosts_shown: Vec<(String, String)>,
    /// Opening snapshot shared by every palette projection; None means discovery
    /// had not completed when it opened. Completion never changes this snapshot.
    pub(crate) palette_profiles: Option<Vec<String>>,
    /// `Some((query, selected))` while the command palette is open.
    pub(crate) palette_input: Option<(crate::text_editor::TextEditor, usize)>,
    /// The open palette lists only commands with a keyboard shortcut
    /// (`Action::ShowKeybinds`). Set on every open; read only while open.
    pub(crate) palette_bound_only: bool,
    /// `Action::OpenSettings` overlay navigation. `Some` while the
    /// in-app settings panel is open.
    pub(crate) settings_nav: Option<crate::settings::SettingsNav>,
    /// When `Some`, an inline text prompt (the image-path entry) is open
    /// over the settings panel; keystrokes route to it until Enter (persist) or
    /// Esc (cancel). Only meaningful while `settings_nav` is also `Some`.
    pub(crate) settings_text_edit: Option<crate::settings::SettingsTextEdit>,
    /// Active native OS file picker opened from Settings > Background.
    pub(crate) bg_file_picker: Option<crate::file_dialog::ActiveFilePicker>,
    /// True while Settings is open on cursor preferences (not typing in the
    /// search bar or capturing a keybind), releasing the steady cursor hold so
    /// live cursor changes and blinking preview immediately.
    pub(crate) settings_previewing_cursor: bool,
    /// The Settings hover the last presented frame shows, so a pointer move
    /// repaints only when what it is over differs. Each frame works it out
    /// afresh.
    pub(crate) settings_hover: Option<kettle_render::SettingsHover>,
    /// What this window's OS surface was created able to show. Settings asks
    /// for a new window while the config needs more than this
    /// (`settings::pending_apply`).
    pub(crate) surface_caps: SurfaceCaps,
    /// The animated-background frame index last requested for paint.
    /// The event loop requests a bg redraw only when the live frame index
    /// differs from this (an edge-trigger), so an animated wallpaper repaints at
    /// the GIF's fps instead of continuously.
    pub(crate) last_bg_frame: Option<usize>,
    /// Terminator parity: `Action::OpenLayoutPicker` modal state —
    /// (typed query, selected index) against `Session::list_layouts`.
    pub(crate) layout_picker_input: Option<(crate::text_editor::TextEditor, usize)>,
    /// Saved-layout names captured when the picker opens. The directory is
    /// refreshed for each opening, never on every painted frame.
    pub(crate) layout_picker_entries: Vec<String>,
    /// `Action::StartGlobalSearch` modal state: (typed query, selected row).
    pub(crate) global_search_input: Option<(crate::text_editor::TextEditor, usize)>,
    /// Cached hits for [`Self::global_search_query`].
    pub(crate) global_search_hits: Vec<GlobalSearchHit>,
    /// Query string that produced [`Self::global_search_hits`].
    pub(crate) global_search_query: String,
    /// `Action::OpenThemePicker` modal state. The selected theme previews
    /// live through `theme_preview`.
    pub(crate) theme_picker_input: Option<ThemePickerState>,
    /// Active quick-select hint mode: detected targets + typed prefix.
    pub(crate) hint_state: Option<(Vec<HintTarget>, String)>,
    /// Whether that quick select is for previews (`preview_link`): it labels
    /// only files a lane can show, and a pick previews the file.
    pub(crate) hint_preview: bool,
    /// Right-click context menu state (`Some` while open). Lives next
    /// to the other modal overlays — same close-all-modals discipline,
    /// same Esc-to-dismiss key route.
    pub(crate) context_menu: Option<ContextMenuState>,
    /// Live theme preview. While the theme picker is open, its selection is
    /// applied ephemerally to `cfg`; this holds the `(theme_name, theme)` it
    /// opened on, to restore when it closes without keeping a theme. Keeping
    /// one (`commit_theme`) clears it first. Reverted by the single post-event
    /// chokepoint in `window_event` (`theme_preview_change`).
    pub(crate) theme_preview: Option<(String, kettle_config::Theme)>,
    /// What each pane's preview lane shows, by pane, for the panes of this
    /// window that have one. Only a user action opens a lane; a push never
    /// does.
    pub(crate) preview_panels: std::collections::HashMap<u64, PreviewPanel>,
    /// The inline card, by pane and nonce, that took the primary press now
    /// held; its release over the same card opens the card's item.
    pub(crate) card_press: Option<(u64, kettle_core::InlineNonce)>,
    /// The pane whose jump-to-bottom button is under the pointer, where a
    /// press would reach it: it paints its hover fill. Repainted on the
    /// enter and leave edges only.
    pub(crate) scrollback_pill_hover: Option<u64>,
    /// The pane whose jump-to-bottom button took the primary press now
    /// held; its release over the same button returns the pane to live
    /// output.
    pub(crate) scrollback_pill_press: Option<u64>,
    pub(crate) toast_press: Option<ToastButton>,
    /// The cards on screen as of the last presented frame: since when each
    /// is where it is, and the instance that names it.
    pub(crate) card_sightings: crate::media::CardSightings,
    /// The card instance assistive technology moved focus to, until a key
    /// press returns it to the pane.
    pub(crate) card_focus: Option<u64>,
    /// A tab focused by assistive technology, until ordinary input resumes.
    pub(crate) tab_focus: Option<accesskit::NodeId>,
    /// Program notifications shown in this window: one on screen, a few
    /// waiting (see `crate::notification_toast`).
    pub(crate) notification_toasts: crate::notification_toast::ToastQueue,
    /// The notification toast control assistive technology focused; only
    /// then do Enter, Space, Tab and Escape belong to the toast.
    pub(crate) notification_toast_focus: Option<accesskit::NodeId>,
    /// The card a primary press at the pointer would take, for the hand
    /// cursor and the hover outline.
    pub(crate) card_hover: Option<kettle_render::PaintedCard>,
    /// When the card under a still pointer settles and takes the hand.
    pub(crate) card_settle_wake: Option<std::time::Instant>,
    /// Cards on screen changed since the pointer was last checked against
    /// them.
    pub(crate) card_hover_stale: bool,
    /// Where the physical pointer is over this window's client area, from
    /// native events only: a control client's moves set `cursor` but never
    /// this, so they cannot light a card the user is not pointing at.
    pub(crate) native_pointer: Option<PhysicalPosition<f64>>,
    /// When `Some`, the user is editing a window/tab/pane title via
    /// an inline overlay.
    pub(crate) editing_title: Option<TitleEditState>,
    pub(crate) dragging_modal_editor: bool,
    /// Set when something changed the layout the PTYs are sized against, so
    /// they need re-sizing before the next frame.
    ///
    /// Deliberately NOT named for chrome: `handle_action`'s tail marks it after
    /// every action, not only after a chrome-strip transition.
    ///
    /// Deferred rather than resized on the spot because `close_all_modals`
    /// runs immediately BEFORE most modal openers. Resizing there and again in
    /// the opener would send the child two `SIGWINCH`s (grow, then shrink) for
    /// a net change of zero on a title-edit -> title-edit replacement. Kettle
    /// paints no intermediate frame, but vim, tmux and htop observe both and
    /// redraw. Coalescing to one flush per frame makes the intermediate state
    /// unobservable no matter what a caller does next, without threading a
    /// "will install another modal" flag through seventeen call sites.
    pub(crate) pending_resize: bool,
    /// When `Some`, a confirm modal is open. Keyboard input routes
    /// to modal dispatch and the renderer paints the centered modal panel.
    pub(crate) confirm_dialog: Option<ConfirmDialogState>,
    /// A modal press owns its release even if a key dismisses the dialog first.
    pub(crate) confirm_pointer_release: bool,
    /// Button or checkbox stop hovered in the open confirm dialog.
    pub(crate) confirm_hover: Option<usize>,
    pub(crate) window_focused: bool,
    /// The pane that held the keyboard at the last focus-report
    /// reconciliation (DEC mode 1004), whether or not it asked for reports,
    /// or `None` while the window lacks OS focus. See
    /// `App::sync_pane_focus_reports`.
    pub(crate) focus_observed_pane: Option<u64>,
    /// The OS has reported this window's focus at least once.
    /// `window_focused` starts optimistically `true`; a focus report waits
    /// for the real answer, or a new window would claim focus-in before the
    /// OS gave it focus and then report it lost and regained.
    pub(crate) os_focus_known: bool,
    /// `true` while the window is fully hidden behind other windows
    /// (winit `WindowEvent::Occluded(true)`). Gates the animated-background
    /// wake so a covered window costs zero idle (alongside an `is_minimized`
    /// probe). Set back to `false` on un-occlude, which also forces a repaint.
    pub(crate) window_occluded: bool,
    /// True while the OS mouse cursor is hidden because the user is typing
    /// (`mouse-hide-while-typing`). Re-shown on the next mouse movement.
    pub(crate) mouse_hidden: bool,
    /// Last `CursorIcon` we pushed to the window — used to dedupe so we
    /// don't issue a `set_cursor` syscall on every CursorMoved event.
    pub(crate) last_cursor_icon: Option<CursorIcon>,
    /// Drag-to-reorder tab state. `true` while a left-mouse-button press in
    /// the tab bar is being held; cleared on release.
    pub(crate) tab_drag_active: bool,
    /// The overflow arrow a live tab drag rests on (`true` forward), and
    /// since when, or since the strip last scrolled for it.
    pub(crate) tab_drag_arrow: Option<(bool, std::time::Instant)>,
    /// Surface position where the in-window tab reorder gesture was armed.
    /// A click stays visually a click until movement crosses the drag-distance
    /// threshold; this prevents the drag ghost from flashing under a normal
    /// tab switch.
    pub(crate) tab_drag_press: Option<(f32, f32)>,
    /// Tab index currently held by a left-button click before release. This is
    /// a visual press state only; hit-test and drag behavior use the segment
    /// rects and `tab_drag_*` fields.
    pub(crate) tab_pressed_idx: Option<usize>,
    /// A tab close a press armed, to act on its release: the button (the
    /// primary on a tab's close button, the middle anywhere on a tab) and
    /// that tab's panes, so a release over a tab that has since moved or
    /// gone closes nothing.
    pub(crate) pressed_tab_close: Option<(u8, Vec<u64>)>,
    /// The last primary press on a tab's body: when, which tab, and where. A
    /// second press on the same tab within the double-click interval opens
    /// its title editor.
    pub(crate) tab_click: Option<(std::time::Instant, usize, f32, f32)>,
    /// Tab tear-off drag FSM state. Distinct from the in-window
    /// `tab_drag_active` reorder; both fire from the same mouse-down on the tab
    /// bar. Once the cursor crosses the band threshold, `maybe_tear_off` tears
    /// the tab into a new in-process window (a lone tab drags its window
    /// instead). On Wayland the tear waits for a release while DraggingOutside,
    /// and the compositor places the new window.
    pub(crate) detach_drag: crate::detach::DragState,
    /// Surface position of the tab-bar mouse-down that armed
    /// `detach_drag` — the origin the FSM's click-vs-drag distance is
    /// measured from. `None` while no tear-off gesture is armed.
    pub(crate) drag_press: Option<(f32, f32)>,
    /// Terminator parity: drag a terminal to another position within its tab.
    /// `Some(_)` from a left-press on a per-pane titlebar until the matching
    /// release. Armed, not live: the press only becomes a move once the pointer
    /// clears the slop radius, so a plain click on the titlebar still means
    /// "focus, then edit the title".
    pub(crate) pane_drag: Option<PaneDrag>,
    /// `Some(insertion index)` while a
    /// torn-off window is hovering this window's tab band. Draws the
    /// accent insertion marker, and — key affordance — MATERIALIZES the
    /// tab bar on a single-tab `tab-bar = auto` window (`tab_bar_h`
    /// treats a live dock preview as "show the bar") so the drop target
    /// is visible before the drop. Cleared when the hover leaves or the
    /// drag ends.
    pub(crate) dock_preview: Option<usize>,
    /// Index of the tab whose close-button (`✕`) zone the mouse cursor
    /// is currently over (pointer-cursor swap + hover-background quad).
    pub(crate) hovered_close_idx: Option<usize>,
    pub(crate) hovered_tab_idx: Option<usize>,
    /// Hovered half of the trailing horizontal new-tab control. Stored beside
    /// close hover so pointer motion repaints only when the visual state
    /// actually changes; `tab_bar()` forwards it to the renderer. A press on
    /// `+` arms it, and a release back on it opens the tab.
    pub(crate) pressed_new_tab: bool,
    pub(crate) pressed_new_tab_menu: bool,
    pub(crate) hovered_new_tab: bool,
    pub(crate) hovered_new_tab_menu: bool,
    pub(crate) hovered_linux_new_tab_split_menu: bool,
    pub(crate) pressed_linux_new_tab_split_menu: bool,
    /// The pointer is over, or pressed, the GNOME header's Find button. A
    /// press arms it; a release back on it opens or closes Find.
    pub(crate) hovered_search: bool,
    pub(crate) pressed_search: bool,
    /// The tab strip's overflow arrow under the pointer: `Some(true)` for
    /// forward, `Some(false)` for back.
    pub(crate) hovered_scroll_arrow: Option<bool>,
    /// Primary press held on a tab strip overflow arrow: `Some(true)` for
    /// forward, `Some(false)` for back.
    pub(crate) pressed_scroll_arrow: Option<bool>,
    /// Split divider seam path currently hovered by the native pointer.
    pub(crate) hovered_split_seam: Option<Vec<bool>>,
    /// True while the native pointer hovers the media paste receipt dismiss bar.
    pub(crate) media_paste_receipt_dismiss_hovered: bool,
    /// Grab offset from thumb top while dragging the Settings scrollbar.
    pub(crate) settings_scrollbar_drag: Option<f32>,
    /// Grab offset from thumb top while dragging the open picker's scrollbar.
    pub(crate) picker_scrollbar_drag: Option<f32>,
    /// True while the native pointer hovers the open picker's scrollbar track.
    pub(crate) picker_scrollbar_hover: bool,
    /// When the tooltip of the control under the pointer shows.
    pub(crate) tooltip: crate::tooltip::TooltipClock,
    /// The pointer is over the tab bar's update chip.
    /// What a screen reader calls the open context menu, when it is not the
    /// terminal's. Each new menu resets it.
    pub(crate) context_menu_a11y_label: Option<String>,
    /// The pane and stable row id the terminal menu was opened over, for its
    /// Select Command Output row. Taken by the menu's next action.
    pub(crate) context_menu_output_row: Option<(u64, u64)>,
    /// The open menu's pointer state and placement limit. Each new menu
    /// resets it.
    pub(crate) context_menu_session: crate::app::ContextMenuSession,
    /// Vi-mode (Alacritty parity): `Some(ViState)` while kettle is
    /// intercepting keys for vi-style navigation.
    pub(crate) vi_mode: Option<ViState>,
    /// Terminator parity (`key_scaled_zoom`): font size saved on
    /// entering scaled zoom so leave-zoom restores it exactly.
    pub(crate) scaled_zoom_prev_font_size: Option<f32>,
    /// The pane id we last fired the Lua focus-change event for.
    pub(crate) last_emitted_focus: Option<u64>,
    /// Last title we emitted a `title_changed` Lua event for,
    /// keyed by pane id. Self-prunes (only live panes are iterated).
    pub(crate) last_emitted_titles: std::collections::HashMap<u64, String>,
    /// The blink phase the scheduler holds: whether the cursor shows.
    pub(crate) blink_on: bool,
    /// The edge the current phase counts from; the next edge falls one
    /// `cursor-blink-interval` after it. A restart records it one interval
    /// ahead of the clock (`cursor_blink::restart_edge`), so it can be later
    /// than now while the cursor is held visible.
    pub(crate) last_blink: std::time::Instant,
    pub(crate) term_animation_active: bool,
    pub(crate) term_animation_tick_at: Option<std::time::Instant>,
    pub(crate) micro_animation_tick_at: Option<std::time::Instant>,
    /// The last keystroke, paste, focus change, or settings change. The cursor
    /// stops blinking `cursor-blink-timeout` after it. Output does not count.
    pub(crate) last_blink_activity: std::time::Instant,
    /// Who draws the blink, the GPU or the window server's layer, and
    /// whether the window has been quiet enough to hand it over.
    pub(crate) blink_layer: crate::cursor_blink::BlinkLayer,
    pub(crate) cursor_exit_log: crate::cursor_exit_log::CursorExitLog,
    /// When each pane last rang the bell, for the per-pane visual flash.
    /// Entries are dropped by the idle loop once `BELL_FLASH_DURATION` has
    /// passed, so a pane that closes mid-flash cannot leak one.
    pub(crate) bell_flashes: std::collections::HashMap<u64, std::time::Instant>,
    pub(crate) bell_flash_tick_at: Option<std::time::Instant>,
    /// Active Settings switch transitions keyed by setting key (`from, to, started`).
    pub(crate) settings_toggle_anims:
        std::collections::HashMap<&'static str, (f32, f32, std::time::Instant)>,
    /// Active prompt-jump arrival washes keyed by pane id.
    pub(crate) prompt_jump_highlights: std::collections::HashMap<u64, PromptJumpHighlight>,
    /// Active scrollbar ease transitions keyed by pane id.
    pub(crate) scrollbar_ease: std::collections::HashMap<u64, ScrollbarEase>,
    /// Last seen discrete scrollbar active state per pane, for transition detection.
    pub(crate) last_scrollbar_targets: std::collections::HashMap<u64, bool>,
    /// The pane whose unanswered focused bell the last repaint was asked to
    /// mark (`Mux::focused_bell_pane`), so a change repaints once.
    pub(crate) focused_bell_drawn: Option<u64>,
    /// Coalesce output-driven repaints. `last_paint` is when the last
    /// frame painted; `output_pacer` owns the deferred -> queued -> presenting
    /// transaction. Input/cursor paints bypass this state machine.
    pub(crate) last_paint: Option<std::time::Instant>,
    pub(crate) output_pacer: OutputPaintPacer,
    /// Consecutive output-coalesced frames — i.e. how
    /// sustained the current PTY-output flood is. `effective_output_budget`
    /// stretches the monitor-derived paint budget as this climbs, so fewer
    /// per-frame snapshots are taken under the `Term` lock the PTY reader
    /// needs; reset to 0 by any non-coalesced paint (`redraw`).
    pub(crate) flood_paints: u32,
    /// Output-coalescing base period for this window's current monitor.
    /// Derived from winit's millihertz refresh value and refreshed on monitor,
    /// DPI, and size transitions; windows on different displays pace
    /// independently.
    pub(crate) output_frame_budget: std::time::Duration,
    /// Last synchronous current-monitor refresh probe. Windows implements this
    /// through MonitorFromWindow/GetMonitorInfo/EnumDisplaySettings, so move
    /// storms rate-limit it and retain a trailing probe deadline.
    pub(crate) output_monitor: Option<winit::monitor::MonitorHandle>,
    pub(crate) output_refresh_probe_at: Option<std::time::Instant>,
    pub(crate) output_refresh_probe_pending: bool,
    pub(crate) last_click: Option<(std::time::Instant, Option<u64>, usize, usize, u8)>,
    /// Last OS window title set (dedupe `set_title` syscalls).
    pub(crate) last_title: String,
    /// A user-set window title that must survive redraws.
    ///
    /// `sync_window_title` recomputes the title from `window-title-format` on
    /// every redraw, so a plain `set_title` would revert within one frame.
    /// Terminator keeps an equivalent `forced` flag on its window so later
    /// `set_title` calls are ignored (window.py:1162-1198). `None` means
    /// "follow the format", which is how clearing the field restores automatic
    /// titles.
    pub(crate) window_title_override: Option<String>,
    /// Panes whose shell exited + cfg.exit_action requested restart, each
    /// respawned once its `due` passes. Drained AFTER drain_events; dedup'd
    /// on push.
    pub(crate) pending_pane_restarts: Vec<PendingPaneRestart>,
    /// Whether a visible-state window has already been shown. Startup creates
    /// the OS window hidden during renderer init, then reveals visible states
    /// once the surface is configured; `window_state = hidden` keeps this true
    /// so fallback reveal paths do not show it.
    pub(crate) window_shown: bool,
    /// Whether startup created this window. Only its reveal and its first
    /// presented frame go into the startup trace: a restored secondary
    /// window can present before the first window's pane has spawned.
    pub(crate) startup_window: bool,
    /// The last native window-theme hint this window was given via
    /// `Window::set_theme` (`None` = never synced). The hint keeps the OS
    /// titlebar — Windows DWM caption, Wayland Adwaita CSD, macOS appearance —
    /// matching the active palette. Cached so the redraw-time check is a
    /// compare and `set_theme` only fires when the answer changes; a lazy sync
    /// at redraw (vs. per-mutation-site calls) can't drift when a new
    /// theme-mutation path is added (Lua, preview, reload, schedule, ...).
    ///
    /// Per window rather than per process since #251: macOS can only take the
    /// hint once AppKit has built that window's caption, and windows reach
    /// that point at different times. See `app::native_theme_sync_is_due`.
    pub(crate) native_theme_synced: Option<Option<winit::window::Theme>>,
    /// The (dark, background) this window's panes last heard through DEC mode
    /// 2031, synced lazily at redraw like `native_theme_synced`. A new
    /// background is a colour change even when the theme stays dark.
    pub(crate) color_scheme_synced: Option<(bool, kettle_config::Rgb)>,
    /// Per-pane `Terminal::output_generation` values consumed by this
    /// window's last successfully presented frame. During genuine device loss,
    /// the redraw guard intentionally snapshots these without presentation so
    /// streaming output quiesces until process-wide recovery forces a redraw.
    /// The fan-out `UserEvent::Wakeup` compares against the live counters to
    /// decide whether THIS window has anything new to paint.
    pub(crate) seen_output_gen: std::collections::HashMap<u64, u64>,
    /// Recycled candidate map for the frame currently being built. It swaps
    /// with `seen_output_gen` only after presentation, so an acquire timeout or
    /// lost/occluded surface cannot silently consume terminal damage.
    pub(crate) pending_output_gen: std::collections::HashMap<u64, u64>,
    /// Deadline-driven retry and per-renderer repair state. Kept per window so
    /// one lost swapchain cannot falsely escalate or stall the healthy
    /// renderers sharing the same GPU device.
    pub(crate) frame_recovery: FrameRecoveryState,
    /// Deadline-driven retries for native PTY resize failures. Local terminal
    /// geometry may already reflect the desired layout, while CSI 14t continues
    /// to expose the last geometry actually accepted by the PTY.
    pub(crate) pty_resize_retry: PtyResizeRetryState,
    /// Runtime zoom, cell scale and any queued screenshot survive failed
    /// device rebuilds and DX12 surface replacements without a live renderer.
    pub(crate) renderer_recovery: Option<kettle_render::RendererRecoveryState>,
    /// A configured size accepted while no renderer could receive the reload.
    pub(crate) renderer_recovery_font_size: Option<f32>,
    pub(crate) screenshot_completion:
        Option<std::sync::mpsc::Receiver<Result<std::path::PathBuf, String>>>,
    /// Coalesces a monitor scale transition with its corresponding physical
    /// resize so PTYs observe one final grid, never an intermediate reflow.
    pub(crate) dpi_resize: DpiResizeCoalescer,
    /// Set by `Resized(0, 0)` while minimized. Some Windows APIs continue to
    /// expose a nonzero restore rect through `inner_size`; DPI fallback must
    /// not treat that stale rect as a usable surface.
    pub(crate) dpi_resize_surface_suspended: bool,
    /// This window's resolved Peacock accent claim.
    /// `None` while unresolved (first frame) or when the user opted out
    /// (`accent-color = theme`/`off`/`none` or a pinned hex). Kept in sync
    /// each frame by `App::sync_window_accent`.
    pub(crate) accent: Option<WindowAccent>,
    /// When the user last typed bytes into a PTY in this window. Output
    /// arriving within `TYPING_ECHO_WINDOW` of a keystroke paints IMMEDIATELY
    /// instead of through the output coalescer (`output_pacer`), whose
    /// WaitUntil deadline has ~16ms timer granularity on Windows and would make
    /// held-key echo visibly stutter. That redraw is not paced to the display
    /// (on macOS each wake can present its own FIFO frame), so a pane whose
    /// echoes arrive in two writes is held by `typed_echo`'s settle instead.
    pub(crate) last_typed: Option<std::time::Instant>,
    /// Typed-echo diagnostics: echoes, split echoes, and frames that showed
    /// the in-between state of a split echo (`ui_geometry.typed_echo`).
    pub(crate) typed_echo: crate::typed_echo::TypedEcho,
    /// Ghostty `resize-overlay` parity: `Some((cols, rows, armed_at))`
    /// while the transient size chip is visible; expires
    /// `RESIZE_OVERLAY_DURATION` after the last resize event.
    pub(crate) resize_overlay: Option<(u16, u16, std::time::Instant)>,
    /// What the chip says instead of the bare grid: the font size and grid
    /// after a font-size change (`App::show_font_size_chip`). A window
    /// resize and the chip's expiry clear it.
    pub(crate) resize_overlay_label: Option<String>,
    /// The Shift hint over a program that uses the mouse; see
    /// `MouseOverrideHint`.
    pub(crate) mouse_override_hint: MouseOverrideHint,
    /// "No hints here" after quick select found nothing; see `NoHintsNotice`.
    pub(crate) no_hints_notice: NoHintsNotice,
    /// Modifier-hold tab number badge fade state; see `TabHintPeek`.
    pub(crate) tab_hint_peek: TabHintPeek,
    /// Overlay surfaces' open and close transitions; see `SurfaceMotion`.
    pub(crate) surface_motion: crate::app::surface_motion::SurfaceMotion,
    /// The open picker's scroll, pointer and preview state; see `PickerView`.
    pub(crate) picker_view: PickerView,
    /// The first `Resized` after window creation is the initial
    /// placement, not a user resize — `resize-overlay = after-first`
    /// (the default) skips it.
    pub(crate) seen_first_resize: bool,
    /// Whether the window was fullscreen or maximized at its last committed
    /// resize: leaving either state shows no size chip either.
    pub(crate) resize_snapped: bool,
    // The fullscreen request can change before the compositor restores the panes.
    pub(crate) resize_fullscreen: bool,
    /// The physical size of the last committed resize; a commit at the same
    /// size leaves the size chip as it is.
    pub(crate) resized_to: Option<(u32, u32)>,
    /// When this WindowState was created. Session
    /// restore / `window-state = maximised` / tear-off creation deliver a
    /// short STORM of placement `Resized` events, not just one —
    /// `after-first` also swallows everything in the first moments after
    /// birth so a restored window doesn't flash a spurious size chip.
    pub(crate) spawned_at: std::time::Instant,
    /// Pooled per-pane render snapshots. `redraw` captures
    /// each visible pane's viewport into these UNDER the Term lock (a
    /// µs-scale flat copy) and drops the guard before the GPU frame, so the
    /// PTY reader threads don't stall behind shaping / surface-acquire /
    /// present. High-water pooled: each snapshot's `cells` Vec keeps its
    /// capacity across frames; truncated to the visible pane count.
    pub(crate) pane_snapshots: Vec<kettle_render::PaneSnapshot>,
    /// Pane id, output generation, and grid dimensions represented by each
    /// pooled snapshot. This makes the context-menu-only redraw fast path fail
    /// closed when output, layout, or font metrics changed.
    pub(crate) pane_snapshot_keys: Vec<(u64, u64, usize, usize)>,
    /// One-shot hint set only by context-menu visual state changes. The next
    /// redraw may reuse pane snapshots after validating `pane_snapshot_keys`;
    /// every subsequent window/user event clears the hint first.
    pub(crate) reuse_pane_snapshots_once: bool,
}

/// What a video preview worker's answer did to a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VideoPreviewOutcome {
    /// Not this window's pending preview, or its pane is gone.
    Ignored,
    /// The pending preview had expired; nothing is shown.
    Expired,
    /// No poster; the pending preview ends and any shown receipt stays.
    Failed,
    /// The poster is this window's receipt now.
    Shown,
}

/// A paste receipt and pending video preview taken from a window with the
/// tab that owns them, to follow that tab into another window.
#[derive(Default)]
pub(crate) struct MovedPasteState {
    receipt: Option<MediaPasteReceiptState>,
    pending: Option<PendingVideoPasteReceipt>,
}

impl WindowState {
    /// Window-local lifecycle cleanup, even when the mux has no close events
    /// (a detached pane left this window without ending its process).
    pub(crate) fn take_closed_panes(&mut self) -> Vec<u64> {
        let panes = &self.mux.panes;
        self.accessibility_output
            .get_mut()
            .retain(|pane, _| panes.contains_key(pane));
        self.accessibility_text_rows
            .get_mut()
            .retain(|pane, _| panes.contains_key(pane));
        self.mux.take_closed_panes()
    }

    pub(crate) fn install_preview_overlay(&mut self, overlay: crate::media::Overlay) {
        self.dragging_split = None;
        self.tab_hint_peek.suppress();
        // The viewer takes the pointer: a button held under it
        // does not act on its release, even once the viewer has closed.
        self.cancel_button_presses();
        self.preview_overlay = Some(overlay);
    }

    /// End armed title-bar and toast presses when a modal takes the pointer
    /// or a new primary press begins. The `▾` acts on press and is left showing.
    pub(crate) fn cancel_button_presses(&mut self) {
        if self.linux_titlebar {
            self.titlebar_click = None;
        }
        self.pressed_window_control = None;
        self.pressed_new_tab = false;
        self.pressed_search = false;
        self.pressed_tab_close = None;
        self.pressed_scroll_arrow = None;
        self.settings_scrollbar_drag = None;
        self.picker_scrollbar_drag = None;
        self.toast_press = None;
    }

    /// On focus loss, drop every title-bar button press and the window
    /// controls' hover: their releases may never come here.
    pub(crate) fn release_titlebar_buttons(&mut self) {
        self.cancel_button_presses();
        self.hovered_window_control = None;
        self.pressed_new_tab_menu = false;
        self.pressed_linux_new_tab_split_menu = false;
        self.hovered_linux_new_tab_split_menu = false;
        self.hovered_search = false;
    }

    /// When the pointer leaves the window no jump button is under it, and a
    /// press one took is over: its release may land outside, where the
    /// window never hears of it, and the button would stay pressed. Whether
    /// either was set, so the frame needs repainting.
    pub(crate) fn leave_scrollback_pill(&mut self) -> bool {
        let hovered = self.scrollback_pill_hover.take().is_some();
        let pressed = self.scrollback_pill_press.take().is_some();
        hovered || pressed
    }

    /// When the pointer leaves the window, nothing in the tab bar is under
    /// it or pressed any more, no tooltip shows and no lane or toast button
    /// is lit.
    pub(crate) fn leave_tab_bar(&mut self) {
        self.release_tab_hold();
        self.tooltip.hover(None, None, std::time::Instant::now());
        self.lane_control_hover = None;
        self.toast_control_hover = None;
        self.release_titlebar_buttons();
        self.hovered_close_idx = None;
        self.hovered_tab_idx = None;
        self.hovered_new_tab = false;
        self.hovered_new_tab_menu = false;
        self.hovered_linux_new_tab_split_menu = false;
        self.hovered_scroll_arrow = None;
        self.hovered_split_seam = None;
        self.media_paste_receipt_dismiss_hovered = false;
        self.picker_scrollbar_hover = false;
    }

    /// Scroll the title-bar strip to the active tab at its next layout,
    /// even when the active tab is the one it already had, as choosing a
    /// tab from the keyboard does.
    pub(crate) fn reveal_active_tab(&self) {
        let mut strip = self.titlebar_strip.get();
        strip.seen = None;
        self.titlebar_strip.set(strip);
    }

    /// Let go of the tabs a close with the pointer held, so the title-bar
    /// strip divides its room evenly again. Says whether any were held.
    pub(crate) fn release_tab_hold(&self) -> bool {
        let mut strip = self.titlebar_strip.get();
        let held = strip.held.take().is_some();
        self.titlebar_strip.set(strip);
        held
    }

    /// Point `cursor` back at the physical pointer before a native button or
    /// wheel acts there: a control client's move may have left it elsewhere.
    pub(crate) fn resume_native_pointer(&mut self) {
        if let Some(pointer) = self.native_pointer {
            self.cursor = pointer;
        }
    }

    /// Take the receipt and pending video preview that belong to `tab`'s
    /// panes, leaving another tab's receipt where it is. Pixels move without
    /// copying and the receipt keeps its lifetime; a hover pause ends because
    /// the pointer is no longer over it.
    pub(crate) fn take_moved_paste_state(
        &mut self,
        tab: &crate::mux::Tab,
        now: std::time::Instant,
    ) -> MovedPasteState {
        let mut moved = MovedPasteState {
            receipt: self
                .media_paste_receipt
                .take_if(|receipt| tab.root.contains(receipt.pane_id)),
            pending: self
                .pending_video_paste_receipt
                .take_if(|pending| tab.root.contains(pending.pane_id)),
        };
        if let Some(receipt) = &mut moved.receipt {
            receipt.set_hover(false, now);
        }
        if let Some(receipt) = moved
            .pending
            .as_mut()
            .and_then(|pending| pending.previous_receipt.as_mut())
        {
            receipt.set_hover(false, now);
        }
        self.accessibility_pending |= moved.receipt.is_some() || moved.pending.is_some();
        moved
    }

    /// Receive a moved tab's paste state. Each part that arrived replaces
    /// this window's: an incoming receipt is newer than the one shown, and an
    /// incoming pending preview is the one its tab is waiting for. A part that
    /// did not arrive stays, so another tab's pending preview still shows its
    /// poster and another tab's receipt stays until something replaces it.
    pub(crate) fn adopt_moved_paste_state(&mut self, moved: MovedPasteState) {
        self.put_moved_paste_state(moved);
    }

    /// Put back what a failed transfer took, leaving the rest as it is.
    pub(crate) fn restore_moved_paste_state(&mut self, moved: MovedPasteState) {
        self.put_moved_paste_state(moved);
    }

    fn put_moved_paste_state(&mut self, moved: MovedPasteState) {
        if let Some(receipt) = moved.receipt {
            self.media_paste_receipt = Some(receipt);
            self.accessibility_pending = true;
        }
        if let Some(pending) = moved.pending {
            self.pending_video_paste_receipt = Some(pending);
            self.accessibility_pending = true;
        }
    }

    /// Apply the worker's answer for `pane_id`'s video preview `generation`.
    /// A poster becomes this window's receipt. A failed preview drops only its
    /// own pending state: a receipt another tab brought here stays.
    pub(crate) fn finish_pending_video_preview(
        &mut self,
        pane_id: u64,
        generation: u64,
        candidate: Option<crate::video_preview::VideoPasteCandidate>,
        preview: Option<kettle_core::ImageData>,
        now: std::time::Instant,
    ) -> VideoPreviewOutcome {
        let Some(mut pending) = self.pending_video_paste_receipt.take() else {
            return VideoPreviewOutcome::Ignored;
        };
        if pending.pane_id != pane_id || pending.generation != generation {
            self.pending_video_paste_receipt = Some(pending);
            return VideoPreviewOutcome::Ignored;
        }
        // A late worker reply must not revive expired pending state.
        if pending.expired(now) {
            self.accessibility_pending = true;
            return VideoPreviewOutcome::Expired;
        }
        let Some(mut candidate) = candidate else {
            self.accessibility_pending = true;
            return VideoPreviewOutcome::Failed;
        };
        if !self.mux.panes.contains_key(&pane_id) {
            return VideoPreviewOutcome::Ignored;
        }
        candidate.count = pending.request.count;
        let mut receipt = pending.previous_receipt.take();
        if receipt
            .as_mut()
            .is_none_or(|prior| !prior.merge_drop(pane_id, &candidate, pending.created_at))
        {
            receipt = Some(MediaPasteReceiptState::new_video(
                pane_id,
                &candidate,
                generation,
                pending.remote,
                pending.prefer_top,
                pending.created_at,
            ));
        }
        if let Some(receipt) = receipt.as_mut() {
            receipt.finish_video_preview(generation, preview);
        }
        self.media_paste_receipt = receipt;
        self.accessibility_pending = true;
        VideoPreviewOutcome::Shown
    }

    /// Whether this window waits for that pane's video preview generation.
    pub(crate) fn expects_video_preview(&self, pane: u64, generation: u64) -> bool {
        self.pending_video_paste_receipt
            .as_ref()
            .is_some_and(|pending| pending.pane_id == pane && pending.generation == generation)
    }

    /// A fresh window's state, before its OS window / renderer exist
    /// (`resumed` / `open_window` fill those in). The `Mux` is built by the
    /// caller because its construction flags (`lua_output_subscribed`,
    /// `record_lossless`) are process-global decisions made in `run_with`.
    pub(crate) fn new(seq: u64, mux: Mux) -> Self {
        Self {
            seq,
            is_quick_terminal: false,
            renderer: None,
            startup_cell: None,
            startup_scale: 1.0,
            startup_surface: None,
            startup_fonts: None,
            pre_launch: None,
            cursor_layer: None,
            window: None,
            native_fullscreen: None,
            native_caption_drag: None,
            macos_titlebar_tabs: false,
            linux_titlebar: false,
            pressed_window_control: None,
            hovered_window_control: None,
            titlebar_strip: std::cell::Cell::new(TitlebarStrip::default()),
            titlebar_click: None,
            titlebar_pressed: false,
            titlebar_window_held: false,
            native_material: None,
            accessibility: None,
            accessibility_key: None,
            accessibility_text_rows: Default::default(),
            accessibility_output: Default::default(),
            accessibility_updated_at: None,
            accessibility_pending: false,
            media_paste_receipt: None,
            pending_video_paste_receipt: None,
            clipboard_wait: None,
            taskbar: crate::taskbar::Taskbar::new(),
            attention_active: false,
            mux,
            search: SearchState::default(),
            search_queries: std::collections::HashMap::new(),
            search_lane_pushed: std::collections::HashMap::new(),
            mods: ModifiersState::empty(),
            #[cfg(target_os = "macos")]
            macos_raw_mods: ModifiersState::empty(),
            #[cfg(target_os = "macos")]
            macos_left_option_pressed: false,
            #[cfg(target_os = "macos")]
            macos_right_option_pressed: false,
            suppressed_key_releases: std::collections::HashSet::new(),
            terminal_owned_key_releases: std::collections::HashSet::new(),
            terminal_key_release_bytes: std::collections::HashMap::new(),
            terminal_key_recipients: std::collections::HashMap::new(),
            closing_keys: std::collections::HashSet::new(),
            ime_preedit: None,
            ime_preedit_owner: None,
            ime_focus_generation: 0,
            cursor: PhysicalPosition::new(0.0, 0.0),
            wheel: crate::input::WheelAccum::default(),
            lane_wheel: crate::input::WheelAccum::default(),
            lane_drag: None,
            lane_last_click: None,
            lane_resize: None,
            preview_focus: None,
            preview_overlay: None,
            lane_crops: std::collections::HashMap::new(),
            lane_previews: std::collections::HashMap::new(),
            lane_playbacks: std::collections::HashMap::new(),
            lane_hover: None,
            lane_control_hover: None,
            toast_control_hover: None,
            selecting: false,
            selection_hint_plain: false,
            selecting_pane: None,
            selection_autoscroll_edge: 0,
            last_autoscroll_tick: None,
            selection_dragged: false,
            selection_drag_origin: None,
            selection_button: None,
            scrollbar_drag_offset: None,
            scrollbar_hover: None,
            dragging_split: None,
            divider_click: None,
            links_scan_key: None,
            link_hover_key: None,
            hovered_link_group: None,
            held_buttons: crate::held_buttons::HeldButtons::default(),
            last_mouse_cell: None,
            links: Vec::new(),
            ssh_input: None,
            ssh_imported: Vec::new(),
            ssh_status: None,
            ssh_hosts_shown: Vec::new(),
            palette_input: None,
            palette_profiles: None,
            palette_bound_only: false,
            settings_nav: None,
            settings_text_edit: None,
            bg_file_picker: None,
            settings_previewing_cursor: false,
            settings_hover: None,
            surface_caps: SurfaceCaps::default(),
            last_bg_frame: None,
            layout_picker_input: None,
            layout_picker_entries: Vec::new(),
            global_search_input: None,
            global_search_hits: Vec::new(),
            global_search_query: String::new(),
            theme_picker_input: None,
            hint_state: None,
            hint_preview: false,
            context_menu: None,
            theme_preview: None,
            preview_panels: std::collections::HashMap::new(),
            card_press: None,
            scrollback_pill_hover: None,
            scrollback_pill_press: None,
            toast_press: None,
            card_sightings: crate::media::CardSightings::default(),
            card_focus: None,
            tab_focus: None,
            notification_toasts: Default::default(),
            notification_toast_focus: None,
            card_hover: None,
            card_settle_wake: None,
            card_hover_stale: false,
            native_pointer: None,
            editing_title: None,
            dragging_modal_editor: false,
            pending_resize: false,
            confirm_dialog: None,
            confirm_pointer_release: false,
            confirm_hover: None,
            window_focused: true,
            focus_observed_pane: None,
            os_focus_known: false,
            window_occluded: false,
            mouse_hidden: false,
            last_cursor_icon: None,
            tab_drag_active: false,
            tab_drag_arrow: None,
            tab_drag_press: None,
            tab_pressed_idx: None,
            pressed_tab_close: None,
            tab_click: None,
            detach_drag: crate::detach::DragState::default(),
            drag_press: None,
            pane_drag: None,
            dock_preview: None,
            hovered_close_idx: None,
            hovered_tab_idx: None,
            pressed_new_tab: false,
            pressed_new_tab_menu: false,
            hovered_new_tab: false,
            hovered_new_tab_menu: false,
            hovered_linux_new_tab_split_menu: false,
            pressed_linux_new_tab_split_menu: false,
            hovered_search: false,
            pressed_search: false,
            hovered_scroll_arrow: None,
            pressed_scroll_arrow: None,
            hovered_split_seam: None,
            media_paste_receipt_dismiss_hovered: false,
            settings_scrollbar_drag: None,
            picker_scrollbar_drag: None,
            picker_scrollbar_hover: false,
            tooltip: crate::tooltip::TooltipClock::default(),
            context_menu_a11y_label: None,
            context_menu_output_row: None,
            context_menu_session: Default::default(),
            vi_mode: None,
            scaled_zoom_prev_font_size: None,
            last_emitted_focus: None,
            last_emitted_titles: std::collections::HashMap::new(),
            blink_on: true,
            last_blink: std::time::Instant::now(),
            term_animation_active: false,
            term_animation_tick_at: None,
            micro_animation_tick_at: None,
            last_blink_activity: std::time::Instant::now(),
            blink_layer: crate::cursor_blink::BlinkLayer::default(),
            cursor_exit_log: crate::cursor_exit_log::CursorExitLog::default(),
            bell_flashes: std::collections::HashMap::new(),
            bell_flash_tick_at: None,
            settings_toggle_anims: std::collections::HashMap::new(),
            prompt_jump_highlights: std::collections::HashMap::new(),
            scrollbar_ease: std::collections::HashMap::new(),
            last_scrollbar_targets: std::collections::HashMap::new(),
            focused_bell_drawn: None,
            last_paint: None,
            output_pacer: OutputPaintPacer::default(),
            flood_paints: 0,
            output_frame_budget: std::time::Duration::from_nanos(16_666_667),
            output_monitor: None,
            output_refresh_probe_at: None,
            output_refresh_probe_pending: false,
            last_click: None,
            last_title: String::new(),
            window_title_override: None,
            pending_pane_restarts: Vec::new(),
            window_shown: false,
            startup_window: false,
            native_theme_synced: None,
            color_scheme_synced: None,
            seen_output_gen: std::collections::HashMap::new(),
            pending_output_gen: std::collections::HashMap::new(),
            frame_recovery: FrameRecoveryState::default(),
            pty_resize_retry: PtyResizeRetryState::default(),
            renderer_recovery: None,
            renderer_recovery_font_size: None,
            screenshot_completion: None,
            dpi_resize: DpiResizeCoalescer::default(),
            dpi_resize_surface_suspended: false,
            accent: None,
            last_typed: None,
            typed_echo: crate::typed_echo::TypedEcho::default(),
            resize_overlay: None,
            resize_overlay_label: None,
            mouse_override_hint: MouseOverrideHint::default(),
            no_hints_notice: NoHintsNotice::default(),
            tab_hint_peek: TabHintPeek::default(),
            surface_motion: Default::default(),
            picker_view: PickerView::default(),
            seen_first_resize: false,
            resize_snapped: false,
            resize_fullscreen: false,
            resized_to: None,
            spawned_at: std::time::Instant::now(),
            pane_snapshots: Vec::new(),
            pane_snapshot_keys: Vec::new(),
            reuse_pane_snapshots_once: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::keyboard::{KeyCode, PhysicalKey};

    /// A native button acts at the physical pointer after a control client
    /// moved the cursor, and a pointer outside the window leaves the cursor
    /// where it was.
    #[test]
    fn native_input_resumes_at_the_physical_pointer() {
        let mut ws = WindowState::new(1, Mux::new());
        let control = PhysicalPosition::new(300.0, 40.0);
        ws.cursor = control;
        ws.resume_native_pointer();
        assert_eq!(ws.cursor, control, "no native pointer, no change");
        let pointer = PhysicalPosition::new(12.5, 80.0);
        ws.native_pointer = Some(pointer);
        ws.resume_native_pointer();
        assert_eq!(ws.cursor, pointer);
    }

    /// The first plain right-click a program reports raises the hint; the
    /// same pane does not raise it again while its program keeps the mouse,
    /// and no pane raises another in the window for 30 s.
    #[test]
    fn the_mouse_override_hint_is_once_per_pane_session_and_every_30_s_per_window() {
        let now = std::time::Instant::now();
        let mut hint = MouseOverrideHint::default();
        let (mut first, mut second) = (false, false);
        assert!(hint.right_click_reported(1, &mut first, now));
        assert!(first);
        assert_eq!(hint.pane(), Some(1));
        let later = now + std::time::Duration::from_secs(1);
        assert!(!hint.right_click_reported(1, &mut first, later));
        assert!(!hint.right_click_reported(2, &mut second, later));
        assert!(!second, "a hint the window held back leaves the pane free");
        assert_eq!(hint.pane(), Some(1), "a held-back hint takes no turn");
        assert!(!hint.expire(now + std::time::Duration::from_secs(5)));
        assert!(hint.expire(now + MOUSE_OVERRIDE_HINT_LIFETIME));
        assert_eq!(hint.pane(), None);
        let after_gap = now + MOUSE_OVERRIDE_HINT_GAP;
        assert!(
            !hint.right_click_reported(1, &mut first, after_gap),
            "once per session"
        );
        assert!(hint.right_click_reported(2, &mut second, after_gap));
        assert_eq!(hint.pane(), Some(2));
        assert!(hint.dismiss());
        assert_eq!(hint.deadline(), None);
        // The program turned reporting off and on again: a new session, but
        // the dismissed hint still holds the window's gap.
        first = false;
        let soon = after_gap + std::time::Duration::from_secs(1);
        assert!(!hint.right_click_reported(1, &mut first, soon));
        assert!(hint.right_click_reported(1, &mut first, after_gap + MOUSE_OVERRIDE_HINT_GAP));
    }

    fn moving_tab(pane: u64) -> crate::mux::Tab {
        crate::mux::Tab {
            root: crate::mux::Node::Leaf(pane),
            focus: pane,
            title_override: None,
            zoomed: false,
            last_output_at: None,
            last_seen_at: None,
            bell: false,
            scaled_zoom_owner: false,
            generated_group_name: None,
            lanes: Default::default(),
        }
    }

    fn moving_image_receipt(pane: u64, now: std::time::Instant) -> MediaPasteReceiptState {
        MediaPasteReceiptState::new_image(
            pane,
            std::path::PathBuf::from("managed.png"),
            crate::paste_image::PastedImagePreview {
                image: kettle_core::ImageData::solid(2, 1, [255, 0, 0, 255]).unwrap(),
                original_width: 2,
                original_height: 1,
            },
            false,
            true,
            now,
        )
    }

    fn moving_pending_video(pane: u64, now: std::time::Instant) -> PendingVideoPasteReceipt {
        PendingVideoPasteReceipt {
            pane_id: pane,
            generation: 41,
            request: crate::video_preview::VideoPasteRequest::from_user_paths(
                &[std::env::current_dir().unwrap().join("missing.mp4")],
                crate::video_preview::VideoPasteSource::Drop,
            )
            .unwrap(),
            remote: false,
            prefer_top: true,
            created_at: now,
            previous_receipt: None,
        }
    }

    #[test]
    fn moved_tab_keeps_preview_pixels_and_original_lifetime() {
        let now = std::time::Instant::now();
        let mut donor = WindowState::new(1, Mux::new());
        let mut target = WindowState::new(2, Mux::new());
        donor.media_paste_receipt = Some(moving_image_receipt(7, now));
        let pixels = donor
            .media_paste_receipt
            .as_ref()
            .unwrap()
            .image
            .as_ref()
            .unwrap()
            .rgba
            .as_ptr();
        let expiry = donor.media_paste_receipt.as_ref().unwrap().expires_at;
        let state = donor.take_moved_paste_state(&moving_tab(7), now);
        target.adopt_moved_paste_state(state);
        assert!(donor.media_paste_receipt.is_none());
        let receipt = target.media_paste_receipt.as_ref().unwrap();
        assert_eq!(receipt.pane_id, 7);
        assert_eq!(
            receipt.expires_at, expiry,
            "moving must not restart its lifetime"
        );
        assert_eq!(
            receipt.image.as_ref().unwrap().rgba.as_ptr(),
            pixels,
            "pixels move without copying"
        );
        assert!(donor.accessibility_pending && target.accessibility_pending);
    }

    #[test]
    fn pending_video_follows_tear_and_dock_with_its_exact_generation() {
        let now = std::time::Instant::now();
        let tab = moving_tab(7);
        let mut donor = WindowState::new(1, Mux::new());
        let mut torn = WindowState::new(2, Mux::new());
        donor.pending_video_paste_receipt = Some(moving_pending_video(7, now));
        let deadline = donor
            .pending_video_paste_receipt
            .as_ref()
            .unwrap()
            .deadline();
        torn.adopt_moved_paste_state(donor.take_moved_paste_state(&tab, now));
        assert!(!donor.expects_video_preview(7, 41));
        assert!(torn.expects_video_preview(7, 41));
        assert!(!torn.expects_video_preview(7, 40));
        assert!(!torn.expects_video_preview(8, 41));
        donor.adopt_moved_paste_state(torn.take_moved_paste_state(&tab, now));
        assert!(!torn.expects_video_preview(7, 41));
        assert!(donor.expects_video_preview(7, 41));
        assert_eq!(
            donor
                .pending_video_paste_receipt
                .as_ref()
                .unwrap()
                .deadline(),
            deadline
        );
    }

    #[test]
    fn failed_transfer_restores_pending_without_discarding_another_tabs_receipt() {
        let now = std::time::Instant::now();
        let mut donor = WindowState::new(1, Mux::new());
        donor.media_paste_receipt = Some(moving_image_receipt(8, now));
        donor.pending_video_paste_receipt = Some(moving_pending_video(7, now));
        let state = donor.take_moved_paste_state(&moving_tab(7), now);
        assert_eq!(donor.media_paste_receipt.as_ref().unwrap().pane_id, 8);
        assert!(donor.pending_video_paste_receipt.is_none());
        donor.restore_moved_paste_state(state);
        assert_eq!(donor.media_paste_receipt.as_ref().unwrap().pane_id, 8);
        assert!(donor.expects_video_preview(7, 41));
        let mut target = WindowState::new(2, Mux::new());
        target.media_paste_receipt = Some(moving_image_receipt(9, now));
        target.adopt_moved_paste_state(donor.take_moved_paste_state(&moving_tab(99), now));
        assert_eq!(
            target.media_paste_receipt.as_ref().unwrap().pane_id,
            9,
            "empty incoming state keeps existing target receipt"
        );
    }

    /// Each part of a moved tab's paste state replaces only its own part of
    /// the target's, so neither tab loses what it is showing or waiting for.
    #[test]
    fn adopting_one_part_keeps_the_other_tabs_part() {
        let now = std::time::Instant::now();
        // A pending preview arrives where another tab's receipt shows.
        let mut donor = WindowState::new(1, Mux::new());
        donor.pending_video_paste_receipt = Some(moving_pending_video(7, now));
        let mut target = WindowState::new(2, Mux::new());
        target.media_paste_receipt = Some(moving_image_receipt(9, now));
        target.adopt_moved_paste_state(donor.take_moved_paste_state(&moving_tab(7), now));
        assert_eq!(target.media_paste_receipt.as_ref().unwrap().pane_id, 9);
        assert!(target.expects_video_preview(7, 41));

        // A receipt arrives where another tab waits for its preview.
        let mut donor = WindowState::new(3, Mux::new());
        donor.media_paste_receipt = Some(moving_image_receipt(8, now));
        let mut target = WindowState::new(4, Mux::new());
        target.pending_video_paste_receipt = Some(moving_pending_video(7, now));
        target.adopt_moved_paste_state(donor.take_moved_paste_state(&moving_tab(8), now));
        assert_eq!(target.media_paste_receipt.as_ref().unwrap().pane_id, 8);
        assert!(
            target.expects_video_preview(7, 41),
            "the other tab's poster must still land when it completes"
        );
        assert!(target.accessibility_pending);
    }

    /// A failed preview ends only its own pending state; an expired one shows
    /// nothing; a reply for another generation changes nothing.
    #[test]
    fn a_failed_preview_keeps_another_tabs_receipt() {
        let now = std::time::Instant::now();
        let mut window = WindowState::new(1, Mux::new());
        window.media_paste_receipt = Some(moving_image_receipt(9, now));
        window.pending_video_paste_receipt = Some(moving_pending_video(7, now));
        assert_eq!(
            window.finish_pending_video_preview(7, 40, None, None, now),
            VideoPreviewOutcome::Ignored
        );
        assert!(window.expects_video_preview(7, 41));
        assert_eq!(
            window.finish_pending_video_preview(7, 41, None, None, now),
            VideoPreviewOutcome::Failed
        );
        assert!(!window.expects_video_preview(7, 41));
        assert_eq!(
            window.media_paste_receipt.as_ref().unwrap().pane_id,
            9,
            "another tab's receipt survives this tab's failed preview"
        );

        let mut window = WindowState::new(2, Mux::new());
        window.pending_video_paste_receipt = Some(moving_pending_video(7, now));
        let late = now + crate::video_preview::PENDING_RECEIPT_TIMEOUT;
        assert_eq!(
            window.finish_pending_video_preview(7, 41, None, None, late),
            VideoPreviewOutcome::Expired
        );
        assert!(window.media_paste_receipt.is_none());
        assert!(window.pending_video_paste_receipt.is_none());
    }

    #[test]
    fn moving_receipt_releases_hover_pause_without_resetting_hard_expiry() {
        let now = std::time::Instant::now();
        let mut donor = WindowState::new(1, Mux::new());
        let mut receipt = moving_image_receipt(7, now);
        let hard_expiry = receipt.hard_expires_at;
        receipt.set_hover(true, now);
        donor.media_paste_receipt = Some(receipt);
        let moved =
            donor.take_moved_paste_state(&moving_tab(7), now + std::time::Duration::from_secs(2));
        let receipt = moved.receipt.unwrap();
        assert!(receipt.hover_started.is_none());
        assert_eq!(receipt.hard_expires_at, hard_expiry);
    }

    #[test]
    fn image_receipt_collapses_expires_and_pauses_while_hovered() {
        let now = std::time::Instant::now();
        let preview = crate::paste_image::PastedImagePreview {
            image: kettle_core::ImageData::solid(16, 8, [10, 20, 30, 255]).unwrap(),
            original_width: 1600,
            original_height: 800,
        };
        let mut receipt = MediaPasteReceiptState::new_image(
            7,
            std::path::PathBuf::from("managed.png"),
            preview,
            false,
            true,
            now,
        );
        assert!(receipt.expanded(now));
        assert!(!receipt.mark_collapsed_if_due(now + std::time::Duration::from_millis(3_999)));
        assert!(receipt.mark_collapsed_if_due(now + std::time::Duration::from_secs(4)));
        assert!(!receipt.expanded(now + std::time::Duration::from_secs(4)));

        assert!(receipt.set_hover(true, now + std::time::Duration::from_secs(10)));
        assert!(receipt.expanded(now + std::time::Duration::from_secs(35)));
        assert!(receipt.live(now + std::time::Duration::from_secs(35)));
        assert!(receipt.set_hover(false, now + std::time::Duration::from_secs(20)));
        assert!(
            receipt.live(now + std::time::Duration::from_secs(39)),
            "ten hovered seconds extend the 30-second lifetime"
        );
        assert!(!receipt.live(now + std::time::Duration::from_secs(40)));
    }

    #[test]
    fn image_receipt_hover_cannot_extend_past_the_hard_lifetime() {
        let now = std::time::Instant::now();
        let preview = crate::paste_image::PastedImagePreview {
            image: kettle_core::ImageData::solid(16, 8, [10, 20, 30, 255]).unwrap(),
            original_width: 1600,
            original_height: 800,
        };
        let mut receipt = MediaPasteReceiptState::new_image(
            7,
            std::path::PathBuf::from("managed.png"),
            preview,
            false,
            true,
            now,
        );

        assert!(receipt.set_hover(true, now + std::time::Duration::from_secs(10)));
        assert!(receipt.live(now + std::time::Duration::from_secs(119)));
        assert!(
            !receipt.live(now + std::time::Duration::from_secs(120)),
            "hover must not leave permanent chrome over terminal cells"
        );
        assert_eq!(
            receipt.next_deadline(now + std::time::Duration::from_secs(10)),
            Some(now + std::time::Duration::from_secs(120)),
            "a hovered receipt still needs a wake-up at the hard deadline"
        );
    }

    #[test]
    fn video_receipt_batches_only_adjacent_drops_and_ignores_stale_posters() {
        let dir = crate::test_tempdir();
        let first_path = dir.path().join("first.mp4");
        let second_path = dir.path().join("second.webm");
        let third_path = dir.path().join("third.mov");
        for (path, bytes) in [
            (&first_path, b"first".as_slice()),
            (&second_path, b"second".as_slice()),
            (&third_path, b"third".as_slice()),
        ] {
            std::fs::write(path, bytes).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
            }
        }
        let first = crate::video_preview::VideoPasteCandidate::from_user_paths(
            &[first_path],
            crate::video_preview::VideoPasteSource::Drop,
        )
        .unwrap();
        let second = crate::video_preview::VideoPasteCandidate::from_user_paths(
            &[second_path],
            crate::video_preview::VideoPasteSource::Drop,
        )
        .unwrap();
        let late = crate::video_preview::VideoPasteCandidate::from_user_paths(
            std::slice::from_ref(&third_path),
            crate::video_preview::VideoPasteSource::Drop,
        )
        .unwrap();
        let clipboard = crate::video_preview::VideoPasteCandidate::from_user_paths(
            std::slice::from_ref(&third_path),
            crate::video_preview::VideoPasteSource::Clipboard,
        )
        .unwrap();
        let now = std::time::Instant::now();
        let mut receipt = MediaPasteReceiptState::new_video(7, &first, 41, false, true, now);

        assert!(receipt.merge_drop(7, &second, now + std::time::Duration::from_millis(100)));
        let MediaPasteReceiptKind::Video { candidate, .. } = &receipt.kind else {
            panic!("fixture must remain a video receipt");
        };
        assert_eq!(candidate.count, 2);
        assert_eq!(receipt.path, first.path().to_path_buf());
        assert!(!receipt.merge_drop(8, &second, now + std::time::Duration::from_millis(150)));
        let MediaPasteReceiptKind::Video { candidate, .. } = &receipt.kind else {
            panic!("fixture must remain a video receipt");
        };
        assert_eq!(candidate.count, 2, "another pane cannot change this card");
        assert!(!receipt.merge_drop(7, &late, now + std::time::Duration::from_millis(251)));
        assert!(!receipt.merge_drop(7, &clipboard, now + std::time::Duration::from_millis(150)));
        assert!(
            !receipt.finish_video_preview(40, kettle_core::ImageData::solid(2, 1, [1, 2, 3, 255]),),
            "a stale worker generation must not replace the first video's poster"
        );
        assert!(receipt.image.is_none());
        assert!(
            receipt.finish_video_preview(41, kettle_core::ImageData::solid(2, 1, [1, 2, 3, 255]),)
        );
        assert!(receipt.image.is_some());
    }

    #[test]
    fn pending_video_receipt_coalesces_drop_events_without_file_system_access() {
        let root = std::env::current_dir().unwrap();
        let first = crate::video_preview::VideoPasteRequest::from_user_paths(
            &[root.join("missing-first.mp4")],
            crate::video_preview::VideoPasteSource::Drop,
        )
        .unwrap();
        let second = crate::video_preview::VideoPasteRequest::from_user_paths(
            &[root.join("missing-second.webm")],
            crate::video_preview::VideoPasteSource::Drop,
        )
        .unwrap();
        let clipboard = crate::video_preview::VideoPasteRequest::from_user_paths(
            &[root.join("missing-third.mov")],
            crate::video_preview::VideoPasteSource::Clipboard,
        )
        .unwrap();
        let now = std::time::Instant::now();
        let mut pending = PendingVideoPasteReceipt {
            pane_id: 7,
            generation: 41,
            request: first,
            remote: false,
            prefer_top: true,
            created_at: now,
            previous_receipt: None,
        };

        assert!(pending.merge_drop(7, &second, now + std::time::Duration::from_millis(100)));
        assert_eq!(pending.request.count, 2);
        assert!(!pending.merge_drop(8, &second, now + std::time::Duration::from_millis(150)));
        assert!(!pending.merge_drop(7, &clipboard, now + std::time::Duration::from_millis(150)));
        assert!(!pending.merge_drop(7, &second, now + std::time::Duration::from_millis(251)));
    }

    #[test]
    fn pending_video_receipt_expires_when_a_worker_never_replies() {
        let root = std::env::current_dir().unwrap();
        let request = crate::video_preview::VideoPasteRequest::from_user_paths(
            &[root.join("missing.mp4")],
            crate::video_preview::VideoPasteSource::Clipboard,
        )
        .unwrap();
        let now = std::time::Instant::now();
        let pending = PendingVideoPasteReceipt {
            pane_id: 7,
            generation: 41,
            request,
            remote: false,
            prefer_top: true,
            created_at: now,
            previous_receipt: None,
        };

        assert!(!pending.expired(pending.deadline() - std::time::Duration::from_nanos(1)));
        assert!(pending.expired(pending.deadline()));
    }

    #[test]
    fn output_wake_stays_latched_through_defer_queue_and_one_restore_frame() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_for_gate = wakes.clone();
        let gate = kettle_core::event::OutputWakeGate::new(Arc::new(move || {
            wakes_for_gate.fetch_add(1, Ordering::SeqCst);
        }));
        let mut pacer = OutputPaintPacer::default();

        for _ in 0..10_000 {
            gate.request();
        }
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        pacer.defer();
        assert!(pacer.queue_deferred_redraw());
        assert!(!pacer.queue_deferred_redraw());
        for _ in 0..10_000 {
            gate.request();
        }
        assert_eq!(
            wakes.load(Ordering::SeqCst),
            1,
            "the pane latch must remain closed for the whole deferred frame budget"
        );

        // App::redraw acknowledges before it snapshots generations. Output
        // racing after that point owns a fresh wake and cannot be lost.
        gate.acknowledge();
        assert!(pacer.begin_frame());
        assert!(gate.request());
        assert_eq!(wakes.load(Ordering::SeqCst), 2);
        pacer.presented();

        // Hiding converts that racing pending wake to one dirty bit. Any
        // amount of hidden output stays silent, and restore publishes one
        // wake whose deferred frame can only be queued once.
        gate.set_enabled(false);
        pacer.reset();
        for _ in 0..10_000 {
            gate.request();
        }
        assert_eq!(wakes.load(Ordering::SeqCst), 2);
        gate.set_enabled(true);
        assert_eq!(wakes.load(Ordering::SeqCst), 3);
        pacer.defer();
        assert!(pacer.queue_deferred_redraw());
        assert!(!pacer.queue_deferred_redraw());
        gate.acknowledge();
        assert!(pacer.begin_frame());
        pacer.presented();
        assert!(!pacer.is_deferred());
    }

    #[test]
    fn a_paced_frame_keeps_its_output_dirty_and_its_redraw_queued() {
        let mut pacer = OutputPaintPacer::default();
        pacer.defer();
        assert!(pacer.queue_deferred_redraw());
        assert!(pacer.begin_frame());
        pacer.paced();
        assert!(pacer.is_deferred(), "the output was not drawn");
        assert!(
            pacer.redraw_queued(),
            "the presenter tick asks for the redraw; the pacer does not"
        );
        assert!(!pacer.queue_deferred_redraw());
        assert!(pacer.begin_frame(), "the redraw flushes the output");
        pacer.presented();
        assert!(!pacer.is_deferred());
        // A paced frame that drew no output leaves the pacer alone.
        let mut idle = OutputPaintPacer::default();
        idle.paced();
        assert!(!idle.is_deferred());
    }

    #[test]
    fn frame_timeout_retries_are_one_shot_deadlines_with_a_cap() {
        let mut recovery = FrameRecoveryState::default();
        let mut now = std::time::Instant::now();
        let mut last_delay = std::time::Duration::ZERO;

        for _ in 0..12 {
            recovery.schedule_transient_retry(now);
            let FrameRecoveryPoll::Wait(delay) = recovery.poll(now, false) else {
                panic!("a timeout must not request an immediate redraw");
            };
            assert!(delay >= last_delay);
            assert!(delay <= FRAME_RETRY_MAX);
            assert_eq!(
                recovery.poll(now + delay, false),
                FrameRecoveryPoll::Ready(FrameRecoveryAction::Redraw)
            );
            assert_eq!(recovery.poll(now + delay, false), FrameRecoveryPoll::Idle);
            last_delay = delay;
            now += delay;
        }

        assert_eq!(last_delay, FRAME_RETRY_MAX);
    }

    #[test]
    fn frame_retry_stays_armed_but_quiescent_while_hidden_minimized_or_occluded() {
        let mut recovery = FrameRecoveryState::default();
        let now = std::time::Instant::now();
        recovery.schedule_transient_retry(now);
        let deadline = now + FRAME_RETRY_BASE;

        assert_eq!(recovery.poll(deadline, true), FrameRecoveryPoll::Quiescent);
        assert!(recovery.has_pending());
        assert_eq!(
            recovery.poll(deadline, false),
            FrameRecoveryPoll::Ready(FrameRecoveryAction::Redraw)
        );

        let mut occluded = FrameRecoveryState::default();
        occluded.schedule_occluded_retry(now);
        assert_eq!(
            occluded.poll(now, false),
            FrameRecoveryPoll::Wait(OCCLUDED_RETRY_MIN)
        );
        assert_eq!(
            occluded.poll(now + OCCLUDED_RETRY_MIN, true),
            FrameRecoveryPoll::Quiescent
        );
    }

    #[test]
    fn renderer_rebuilds_back_off_until_a_frame_presents() {
        let mut recovery = FrameRecoveryState::default();
        let now = std::time::Instant::now();

        recovery.schedule_renderer_rebuild(now);
        assert_eq!(
            recovery.poll(now, false),
            FrameRecoveryPoll::Ready(FrameRecoveryAction::RebuildRenderer)
        );

        // Constructing a replacement is not proof that it can present. A
        // repeated surface/render failure therefore receives the next delay.
        recovery.schedule_renderer_rebuild(now);
        assert_eq!(
            recovery.poll(now, false),
            FrameRecoveryPoll::Wait(RENDERER_REBUILD_BASE)
        );

        recovery.expedite(now);
        assert_eq!(
            recovery.poll(now, false),
            FrameRecoveryPoll::Ready(FrameRecoveryAction::RebuildRenderer)
        );
        recovery.presented();
        recovery.schedule_renderer_rebuild(now);
        assert_eq!(
            recovery.poll(now, false),
            FrameRecoveryPoll::Ready(FrameRecoveryAction::RebuildRenderer)
        );
    }

    #[test]
    fn renderer_rebuild_supersedes_a_pending_surface_retry() {
        let mut recovery = FrameRecoveryState::default();
        let now = std::time::Instant::now();
        recovery.schedule_transient_retry(now);
        recovery.schedule_renderer_rebuild(now);

        assert_eq!(
            recovery.poll(now, false),
            FrameRecoveryPoll::Ready(FrameRecoveryAction::RebuildRenderer)
        );
    }

    #[test]
    fn dpi_scale_then_resize_commits_exactly_one_layout() {
        let mut coalescer = DpiResizeCoalescer::default();
        let events = [
            DpiResizeEvent::ScaleFactorChanged,
            DpiResizeEvent::Resized {
                width: 3000,
                height: 2000,
                renderer_ready: true,
            },
        ];

        let layout_commits = events
            .into_iter()
            .filter(|event| coalescer.on_event(*event) == DpiResizeAction::ApplyLayout)
            .count();

        assert_eq!(layout_commits, 1);
        assert!(!coalescer.is_pending());
    }

    #[test]
    fn dpi_scale_suppresses_intermediate_redraw_until_resize_commit() {
        let mut coalescer = DpiResizeCoalescer::default();
        assert!(coalescer.render_allowed());
        assert_eq!(
            coalescer.on_event(DpiResizeEvent::ScaleFactorChanged),
            DpiResizeAction::Defer
        );
        assert!(
            !coalescer.render_allowed(),
            "a queued RedrawRequested must not snapshot or paint new-scale metrics \
             against the old surface/grid"
        );
        assert_eq!(
            coalescer.on_event(DpiResizeEvent::Resized {
                width: 3000,
                height: 2000,
                renderer_ready: true,
            }),
            DpiResizeAction::ApplyLayout
        );
        assert!(coalescer.render_allowed());
    }

    #[test]
    fn pty_resize_failures_retry_on_bounded_exponential_deadlines() {
        let mut retry = PtyResizeRetryState::default();
        let mut now = std::time::Instant::now();
        let mut previous = std::time::Duration::ZERO;

        for _ in 0..PTY_RESIZE_RETRY_LIMIT {
            retry.record_result(now, true);
            let wait = retry.remaining(now).expect("failure arms a retry");
            assert!(wait >= previous);
            assert!(wait <= PTY_RESIZE_RETRY_MAX);
            assert!(!retry.take_due(now));
            now += wait;
            assert!(retry.take_due(now));
            previous = wait;
        }

        retry.record_result(now, true);
        assert!(
            retry.remaining(now).is_none(),
            "a persistent dead PTY must not keep the event loop on a timer forever"
        );

        retry.record_result(now, false);
        retry.record_result(now, true);
        assert_eq!(
            retry.remaining(now),
            Some(PTY_RESIZE_RETRY_BASE),
            "a successful native resize resets retry history"
        );
    }

    #[test]
    fn dpi_resize_stays_pending_while_minimized_or_renderer_unavailable() {
        let mut coalescer = DpiResizeCoalescer::default();
        // A normal resize must not reflow against fallback 800x600/8x16
        // geometry while the renderer is absent during GPU recovery.
        assert_eq!(
            coalescer.on_event(DpiResizeEvent::Resized {
                width: 3000,
                height: 2000,
                renderer_ready: false,
            }),
            DpiResizeAction::Defer
        );
        assert_eq!(
            coalescer.on_event(DpiResizeEvent::ScaleFactorChanged),
            DpiResizeAction::Defer
        );
        assert_eq!(
            coalescer.on_event(DpiResizeEvent::Resized {
                width: 0,
                height: 0,
                renderer_ready: true,
            }),
            DpiResizeAction::Defer
        );
        assert_eq!(
            coalescer.on_event(DpiResizeEvent::Resized {
                width: 3000,
                height: 2000,
                renderer_ready: false,
            }),
            DpiResizeAction::Defer
        );
        assert_eq!(
            coalescer.on_event(DpiResizeEvent::AboutToWait {
                width: 3000,
                height: 2000,
                renderer_ready: false,
            }),
            DpiResizeAction::Defer
        );
        assert_eq!(
            coalescer.on_event(DpiResizeEvent::RendererRebuilt {
                width: 0,
                height: 0,
            }),
            DpiResizeAction::Defer
        );
        assert!(coalescer.is_pending());

        assert_eq!(
            coalescer.on_event(DpiResizeEvent::RendererRebuilt {
                width: 3000,
                height: 2000,
            }),
            DpiResizeAction::ApplyLayout
        );
        assert!(!coalescer.is_pending());
    }

    #[test]
    fn dpi_about_to_wait_is_only_a_pending_scale_fallback() {
        let usable_fallback = DpiResizeEvent::AboutToWait {
            width: 3000,
            height: 2000,
            renderer_ready: true,
        };
        let mut coalescer = DpiResizeCoalescer::default();

        assert_eq!(coalescer.on_event(usable_fallback), DpiResizeAction::Defer);
        coalescer.on_event(DpiResizeEvent::ScaleFactorChanged);
        assert_eq!(
            coalescer.on_event(usable_fallback),
            DpiResizeAction::DeferAndWake
        );
        assert_eq!(
            coalescer.on_event(usable_fallback),
            DpiResizeAction::ApplyLayout
        );
        assert_eq!(coalescer.on_event(usable_fallback), DpiResizeAction::Defer);
    }

    #[test]
    fn dpi_paired_resize_wins_over_one_turn_fallback() {
        let mut coalescer = DpiResizeCoalescer::default();
        assert_eq!(
            coalescer.on_event(DpiResizeEvent::ScaleFactorChanged),
            DpiResizeAction::Defer
        );
        assert_eq!(
            coalescer.on_event(DpiResizeEvent::AboutToWait {
                width: 2400,
                height: 1600,
                renderer_ready: true,
            }),
            DpiResizeAction::DeferAndWake
        );
        assert_eq!(
            coalescer.on_event(DpiResizeEvent::Resized {
                width: 3000,
                height: 2000,
                renderer_ready: true,
            }),
            DpiResizeAction::ApplyLayout
        );
        assert!(!coalescer.is_pending());
        assert_eq!(
            coalescer.on_event(DpiResizeEvent::AboutToWait {
                width: 3000,
                height: 2000,
                renderer_ready: true,
            }),
            DpiResizeAction::Defer,
            "the paired resize must consume the transition exactly once"
        );
    }

    #[test]
    fn dpi_minimized_restore_rect_never_drives_fallback_layout() {
        let mut coalescer = DpiResizeCoalescer::default();
        coalescer.on_event(DpiResizeEvent::ScaleFactorChanged);
        assert_eq!(
            coalescer.on_event(DpiResizeEvent::Resized {
                width: 0,
                height: 0,
                renderer_ready: true,
            }),
            DpiResizeAction::Defer
        );
        // App marks the fallback renderer_ready=false while its last resize
        // event was zero, even if Window::inner_size exposes a restore rect.
        assert_eq!(
            coalescer.on_event(DpiResizeEvent::AboutToWait {
                width: 3000,
                height: 2000,
                renderer_ready: false,
            }),
            DpiResizeAction::Defer
        );
        assert_eq!(
            coalescer.on_event(DpiResizeEvent::Resized {
                width: 3000,
                height: 2000,
                renderer_ready: true,
            }),
            DpiResizeAction::ApplyLayout
        );
    }

    #[test]
    fn consumed_press_swallows_exactly_its_matching_release() {
        let mut suppressed = std::collections::HashSet::new();
        let mut terminal_owned = std::collections::HashSet::new();
        let consumed = PhysicalKey::Code(KeyCode::KeyK);
        let unrelated = PhysicalKey::Code(KeyCode::KeyJ);

        assert!(!track_consumed_key_release(
            &mut suppressed,
            &mut terminal_owned,
            consumed,
            ElementState::Pressed,
            true
        ));
        assert!(suppressed.contains(&consumed));
        assert!(!track_consumed_key_release(
            &mut suppressed,
            &mut terminal_owned,
            unrelated,
            ElementState::Released,
            false
        ));
        assert!(track_consumed_key_release(
            &mut suppressed,
            &mut terminal_owned,
            consumed,
            ElementState::Released,
            false
        ));
        assert!(!suppressed.contains(&consumed));
        assert!(!track_consumed_key_release(
            &mut suppressed,
            &mut terminal_owned,
            consumed,
            ElementState::Released,
            false
        ));
    }

    #[test]
    fn unconsumed_press_does_not_suppress_release() {
        let mut suppressed = std::collections::HashSet::new();
        let mut terminal_owned = std::collections::HashSet::new();
        let key = PhysicalKey::Code(KeyCode::KeyA);
        assert!(!track_consumed_key_release(
            &mut suppressed,
            &mut terminal_owned,
            key,
            ElementState::Pressed,
            false
        ));
        assert!(!track_consumed_key_release(
            &mut suppressed,
            &mut terminal_owned,
            key,
            ElementState::Released,
            false
        ));
    }

    #[test]
    fn terminal_owned_repeat_clears_an_earlier_consumed_press() {
        let mut suppressed = std::collections::HashSet::new();
        let mut terminal_owned = std::collections::HashSet::new();
        let key = PhysicalKey::Code(KeyCode::ArrowUp);

        assert!(!track_consumed_key_release(
            &mut suppressed,
            &mut terminal_owned,
            key,
            ElementState::Pressed,
            true
        ));
        assert!(suppressed.contains(&key));

        // Adaptive focus can consume the first press, move to the edge, then
        // pass the next auto-repeat press through to the terminal.
        track_terminal_key_press(&mut suppressed, &mut terminal_owned, key);
        assert!(!suppressed.contains(&key));
        assert!(terminal_owned.contains(&key));
        assert!(!track_consumed_key_release(
            &mut suppressed,
            &mut terminal_owned,
            key,
            ElementState::Released,
            false
        ));
        assert!(!terminal_owned.contains(&key));
    }

    #[test]
    fn ui_repeat_cannot_swallow_a_terminal_owned_release() {
        let mut suppressed = std::collections::HashSet::new();
        let mut terminal_owned = std::collections::HashSet::new();
        let key = PhysicalKey::Code(KeyCode::ArrowUp);

        track_terminal_key_press(&mut suppressed, &mut terminal_owned, key);
        assert!(!track_consumed_key_release(
            &mut suppressed,
            &mut terminal_owned,
            key,
            ElementState::Pressed,
            true,
        ));
        assert!(!suppressed.contains(&key));
        assert!(!track_consumed_key_release(
            &mut suppressed,
            &mut terminal_owned,
            key,
            ElementState::Released,
            false,
        ));
        assert!(!terminal_owned.contains(&key));
    }
}

#[cfg(test)]
mod surface_caps_tests {
    use super::SurfaceCaps;
    use kettle_config::{BackgroundType, Config};

    fn config(opacity: f32, blur: bool) -> Config {
        Config {
            background_type: BackgroundType::Solid,
            background_opacity: opacity,
            window_blur: blur,
            ..Config::default()
        }
    }

    #[test]
    fn lowering_opacity_of_a_translucent_window_applies_without_a_new_window() {
        // The Linux default: 99% with blur requested (unavailable on GNOME).
        let created = SurfaceCaps::for_config(&config(0.99, true));
        assert!(created.transparent_window());
        assert!(!created.lacks_for(&config(0.59, true), true));
        assert!(!created.lacks_for(&config(0.2, false), true));
        assert!(!created.lacks_for(&config(1.0, true), true));
    }

    #[test]
    fn an_opaque_window_needs_a_new_window_to_turn_translucent() {
        let created = SurfaceCaps::for_config(&config(1.0, false));
        assert!(!created.transparent_window());
        assert!(created.lacks_for(&config(0.8, false), true));
        assert!(!created.lacks_for(&config(1.0, false), true));
    }

    #[test]
    fn turning_blur_on_needs_a_new_window_and_turning_it_off_does_not() {
        let without_blur = SurfaceCaps::for_config(&config(0.86, false));
        assert!(without_blur.lacks_for(&config(0.86, true), true));
        let with_blur = SurfaceCaps::for_config(&config(0.86, true));
        assert!(!with_blur.lacks_for(&config(0.86, false), true));
    }

    #[test]
    fn blur_alone_keeps_an_opaque_background_window_short_of_alpha() {
        // macOS keeps its native material on the creation-time alpha decision,
        // which blur does not change, so a 100% window still needs a new one.
        let created = SurfaceCaps::for_config(&config(1.0, true));
        assert!(created.transparent_window());
        assert!(created.lacks_for(&config(0.7, true), true));
    }

    /// Where the session cannot blur (X11 without a blur protocol, GNOME),
    /// turning blur on asks for no new window: one would not blur either.
    /// A translucent background it also needs still does.
    #[test]
    fn blur_the_session_cannot_show_needs_no_new_window() {
        let created = SurfaceCaps::for_config(&config(1.0, false));
        assert!(created.lacks_for(&config(1.0, true), true));
        assert!(!created.lacks_for(&config(1.0, true), false));
        assert!(created.lacks_for(&config(0.8, true), false));
    }

    #[test]
    fn a_window_state_without_a_window_assumes_no_capabilities() {
        assert!(SurfaceCaps::default().lacks_for(&config(0.5, false), true));
    }
}

/// A pane `exit-action = restart` respawns, in a new tab, once `due` passes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PendingPaneRestart {
    pub(crate) pane: u64,
    pub(crate) due: std::time::Instant,
    /// The delay this respawn waits, handed to the pane it spawns.
    pub(crate) backoff: Option<std::time::Duration>,
}
