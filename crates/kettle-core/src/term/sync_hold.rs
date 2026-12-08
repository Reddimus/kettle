//! The frame hold of a DEC 2026 synchronized update.
//!
//! While an update is open the pane keeps showing its last frame. The PTY
//! reader records, under the terminal lock and after each parse, whether the
//! parse ended inside an update; the renderer reads that under the same lock
//! when it captures the pane, so the flag always describes the grid it sees.
//!
//! A hold lasts from the first parse that ends inside an update until the
//! reader publishes a read that ended outside one, which is when the renderer
//! is woken to draw the finished update. Several parses of one read can end
//! outside and then inside updates (the extractor splits a read around the
//! controls it handles); none of them ends the hold on its own.
//!
//! The hold is bounded twice. The parser ends an update at its own deadline
//! or byte cap. The hold also runs out [`SYNC_UPDATE_TIMEOUT`] after it
//! began, even when updates follow one another so closely that no read ends
//! between them, or a repeated BSU keeps moving the parser's deadline. Once
//! it has run out, the pane shows its live grid until the hold ends.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub(crate) use alacritty_terminal::vte::ansi::SYNC_UPDATE_TIMEOUT;

/// Whether a pane's frame is held, shared by its reader and its renderer.
pub(crate) struct SyncHold {
    held: AtomicBool,
    /// Moves with every parse that ends inside an update and every release,
    /// so two equal reads saw no update activity between them.
    changes: AtomicU64,
    /// A resize asked the reader to end the open update.
    end_requested: AtomicBool,
    /// Reader-owned: whether the last parse ended inside an update.
    open: AtomicBool,
    /// Reader-owned: when the current hold began, as nanoseconds after
    /// `epoch` plus one, or zero for none.
    since: AtomicU64,
    /// Reader-owned: the current hold ran out before it ended.
    ran_out: AtomicBool,
    epoch: Instant,
}

impl Default for SyncHold {
    fn default() -> Self {
        Self {
            held: AtomicBool::new(false),
            changes: AtomicU64::new(0),
            end_requested: AtomicBool::new(false),
            open: AtomicBool::new(false),
            since: AtomicU64::new(0),
            ran_out: AtomicBool::new(false),
            epoch: Instant::now(),
        }
    }
}

impl SyncHold {
    /// Whether the pane shows its last frame instead of its grid. Read it with
    /// the terminal lock held, so it matches the grid read under that lock.
    pub(crate) fn is_held(&self) -> bool {
        self.held.load(Ordering::Relaxed)
    }

    /// A counter that moves whenever a parse ends inside an update or the
    /// hold is released.
    pub(crate) fn changes(&self) -> u64 {
        self.changes.load(Ordering::Relaxed)
    }

    fn set_held(&self, held: bool) {
        if held || self.held.load(Ordering::Relaxed) {
            self.changes.fetch_add(1, Ordering::Relaxed);
        }
        self.held.store(held, Ordering::Relaxed);
    }

    /// Record, under the terminal lock, whether the parser stopped inside an
    /// update.
    pub(crate) fn commit(&self, update_open: bool) {
        self.open.store(update_open, Ordering::Relaxed);
        if !update_open {
            if self.held.load(Ordering::Relaxed) {
                self.set_held(false);
            }
            return;
        }
        if self.since.load(Ordering::Relaxed) == 0 {
            let began = u64::try_from(self.epoch.elapsed().as_nanos())
                .unwrap_or(u64::MAX - 1)
                .saturating_add(1);
            self.since.store(began, Ordering::Relaxed);
        }
        self.set_held(!self.ran_out.load(Ordering::Relaxed));
    }

    /// The reader published the pane's output. A read that ended outside an
    /// update ends the hold.
    pub(crate) fn published(&self) {
        if !self.open.load(Ordering::Relaxed) {
            self.since.store(0, Ordering::Relaxed);
            self.ran_out.store(false, Ordering::Relaxed);
        }
    }

    /// When the current hold runs out, unless it already has.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        let since = self.since.load(Ordering::Relaxed);
        if since == 0 || self.ran_out.load(Ordering::Relaxed) {
            return None;
        }
        Some(self.epoch + Duration::from_nanos(since - 1) + SYNC_UPDATE_TIMEOUT)
    }

    /// The hold ran out: show the live grid until it ends.
    pub(crate) fn run_out(&self) {
        self.ran_out.store(true, Ordering::Relaxed);
        self.set_held(false);
    }

    /// A resize ends the open update, as Ghostty, foot and kitty do. The pane
    /// shows its resized grid at once; the reader ends the parser's update
    /// before it parses anything else.
    pub(crate) fn end_for_resize(&self) {
        self.end_requested.store(true, Ordering::Release);
        self.set_held(false);
    }

    /// Take a resize's request to end the open update. The reader calls this
    /// under the terminal lock before it parses.
    pub(crate) fn take_end_request(&self) -> bool {
        self.end_requested.load(Ordering::Relaxed)
            && self.end_requested.swap(false, Ordering::AcqRel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hold_lasts_until_a_closed_read_is_published() {
        let hold = SyncHold::default();
        assert!(!hold.is_held());
        assert_eq!(hold.deadline(), None);

        let before = Instant::now();
        hold.commit(true);
        assert!(hold.is_held());
        let deadline = hold.deadline().expect("a hold has a deadline");
        assert!(deadline >= before + SYNC_UPDATE_TIMEOUT);
        assert!(deadline <= Instant::now() + SYNC_UPDATE_TIMEOUT);

        // Another parse inside an update keeps the hold's start.
        hold.commit(true);
        assert_eq!(hold.deadline(), Some(deadline));

        // A parse that ends outside an update releases the frame, but only a
        // publication ends the hold.
        hold.commit(false);
        assert!(!hold.is_held());
        assert_eq!(hold.deadline(), Some(deadline));
        hold.published();
        assert_eq!(hold.deadline(), None);
    }

    /// The extractor can split one read between ESU and the next BSU, so a
    /// read's parses end outside and then inside an update. Until a closed
    /// read is published the hold keeps its start, so it still runs out.
    #[test]
    fn reads_split_between_updates_keep_the_hold_start() {
        let hold = SyncHold::default();
        hold.commit(true);
        let deadline = hold.deadline().unwrap();
        for _ in 0..3 {
            hold.commit(false);
            hold.commit(true);
            assert!(hold.is_held());
            // The read ended inside an update: no publication, same start.
            assert_eq!(hold.deadline(), Some(deadline));
        }
    }

    #[test]
    fn a_hold_that_ran_out_stays_released_until_it_ends() {
        let hold = SyncHold::default();
        hold.commit(true);
        hold.run_out();
        assert!(!hold.is_held());
        assert_eq!(hold.deadline(), None, "it ran out once");

        // Publishing inside the update does not end it.
        hold.published();
        hold.commit(true);
        assert!(!hold.is_held(), "back-to-back updates stay released");

        hold.commit(false);
        hold.published();
        hold.commit(true);
        assert!(hold.is_held(), "the next update is held again");
        assert!(hold.deadline().is_some());
    }

    #[test]
    fn the_change_counter_moves_with_update_activity_only() {
        let hold = SyncHold::default();
        let idle = hold.changes();
        hold.commit(false);
        hold.published();
        assert_eq!(hold.changes(), idle, "output outside updates");
        hold.commit(true);
        let opened = hold.changes();
        assert_ne!(opened, idle);
        hold.commit(true);
        assert_ne!(hold.changes(), opened, "every parse inside an update");
        let open = hold.changes();
        hold.commit(false);
        assert_ne!(hold.changes(), open, "the release");
    }

    #[test]
    fn a_resize_releases_the_hold_and_asks_the_reader_once() {
        let hold = SyncHold::default();
        hold.commit(true);
        assert!(!hold.take_end_request());
        hold.end_for_resize();
        assert!(!hold.is_held());
        assert!(hold.take_end_request());
        assert!(!hold.take_end_request(), "taken once");
    }
}
