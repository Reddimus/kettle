//! A pane held by a DEC 2026 synchronized update keeps showing its last
//! frame.
//!
//! The parser keeps applying the update to the grid, so a redraw for any
//! other reason (a cursor blink, typing, another pane, an overlay fading)
//! must not capture the grid while the update is open. Each frame takes the
//! snapshots the last frame drew, by pane, and either draws a held pane's
//! snapshot again, images included, or recaptures it.
//!
//! A held pane with no frame of its own (a tab just shown, a new split) is
//! captured as it is: there is no earlier frame of it to keep. A held frame
//! whose size no longer matches the grid is recaptured too, though a resize
//! normally ends the update first.

use kettle_render::PaneSnapshot;

/// What identifies a pane's snapshot between frames: the pane, the output
/// generation the frame sampled, and the captured columns and rows.
pub(super) type SnapshotKey = (u64, u64, usize, usize);

/// What one frame draws for a pane.
pub(super) enum PaneFrame {
    /// The last frame's snapshot, unchanged, with its key.
    Held(SnapshotKey, PaneSnapshot),
    /// A pooled snapshot to capture the grid into, and whether it is the
    /// pane's own from its last frame.
    Capture(PaneSnapshot, bool),
}

/// The last frame's snapshots, for this frame to hold or recapture.
pub(super) struct SnapshotPool {
    entries: Vec<Option<(Option<SnapshotKey>, PaneSnapshot)>>,
}

impl SnapshotPool {
    /// `snapshots[i]` was drawn under `keys[i]`; a snapshot without a key has
    /// no pane.
    pub(super) fn new(snapshots: Vec<PaneSnapshot>, keys: Vec<SnapshotKey>) -> Self {
        let mut keys = keys.into_iter();
        Self {
            entries: snapshots
                .into_iter()
                .map(|snapshot| Some((keys.next(), snapshot)))
                .collect(),
        }
    }

    /// Decide what to draw for `pane`, whose terminal is locked: `held` is
    /// [`kettle_core::Terminal::frame_held`] and `grid` its live columns and
    /// rows. `drawn` lists the panes this frame draws; a snapshot owned by
    /// one of them is never handed to another.
    pub(super) fn frame_for(
        &mut self,
        pane: u64,
        held: bool,
        grid: (usize, usize),
        drawn: &[u64],
    ) -> PaneFrame {
        match self.take_own(pane) {
            Some((key, snapshot)) if held && (snapshot.columns, snapshot.screen_lines) == grid => {
                PaneFrame::Held(key, snapshot)
            }
            Some((_, snapshot)) => PaneFrame::Capture(snapshot, true),
            None => PaneFrame::Capture(self.take_spare(drawn), false),
        }
    }

    fn take_own(&mut self, pane: u64) -> Option<(SnapshotKey, PaneSnapshot)> {
        self.entries
            .iter_mut()
            .find(|entry| matches!(entry, Some((Some(key), _)) if key.0 == pane))
            .and_then(Option::take)
            .and_then(|(key, snapshot)| Some((key?, snapshot)))
    }

    /// A snapshot no pane drawn this frame owns, to reuse its allocations.
    fn take_spare(&mut self, drawn: &[u64]) -> PaneSnapshot {
        let mut snapshot = self
            .entries
            .iter_mut()
            .find(|entry| {
                matches!(entry, Some((key, _)) if key.is_none_or(|key| !drawn.contains(&key.0)))
            })
            .and_then(Option::take)
            .map(|(_, snapshot)| snapshot)
            .unwrap_or_default();
        snapshot.images.clear();
        snapshot.command_marks.clear();
        snapshot
    }
}

/// Capture `pane`'s frame from its grid, or keep its last one while a
/// synchronized update holds it. Returns the snapshot, its key and whether
/// it is held; `None` when the terminal lock is poisoned.
///
/// `output_generation` is the generation this frame sampled for the pane. A
/// held frame keeps the key, images and scrollbar marks it was captured
/// with. A captured one reads its images through `images` after the capture,
/// and its marks.
pub(super) fn pane_frame(
    pool: &mut SnapshotPool,
    (id, pane): (u64, &crate::mux::Pane),
    output_generation: u64,
    drawn: &[u64],
    typed_echo: &mut crate::typed_echo::TypedEcho,
    images: impl FnOnce() -> Vec<kettle_core::Placement>,
) -> Option<(PaneSnapshot, SnapshotKey, bool)> {
    use kettle_core::Dimensions;
    let term = {
        // Waiting for the PTY reader to finish its parse.
        kettle_core::profile_span!("term_lock");
        pane.term.term.lock().ok()?
    };
    let grid = (term.grid().columns(), term.grid().screen_lines());
    let (mut snapshot, own) = match pool.frame_for(id, pane.term.frame_held(&term), grid, drawn) {
        PaneFrame::Held(key, snapshot) => return Some((snapshot, key, true)),
        PaneFrame::Capture(snapshot, own) => (snapshot, own),
    };
    {
        // Opened here rather than inside the capture: a span there costs its
        // per-cell copy 11% in instructions with `profiling` on, by changing
        // its code.
        kettle_core::profile_span!("snapshot");
        snapshot.capture_with_card_marks(&term, pane.inline_cards.needs_marks());
    }
    // Under the lock, unlike the staged generation, so output published
    // after this capture is newer than it.
    typed_echo.note_capture(id, pane.term.output_generation());
    let captured = pane.term.frame_hold_changes();
    drop(term); // lock released: the render is lock-free
    // The images and marks are read after the lock. An update that began
    // since may have changed them part way, so the pane's own snapshot then
    // keeps the ones it was last drawn with.
    let (images, marks) = (images(), pane.term.command_marks());
    if !own || pane.term.frame_hold_changes() == captured {
        snapshot.images = images;
        snapshot.command_marks = marks;
    }
    let key = (
        id,
        output_generation,
        snapshot.columns,
        snapshot.screen_lines,
    );
    Some((snapshot, key, false))
}

#[cfg(test)]
#[path = "frame_hold_tests.rs"]
mod tests;
