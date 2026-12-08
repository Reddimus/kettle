//! The frame hold of a DEC 2026 synchronized update.
//!
//! While an update is open the pane keeps showing its last frame. The PTY
//! reader records, under the terminal lock and after each parse, whether the
//! parse ended inside an update; the renderer reads that under the same lock
//! when it captures the pane, so the flag always describes the grid it sees.
//!
//! The hold is bounded twice. The parser ends an update at its own deadline
//! or byte cap. The hold also ends [`SYNC_UPDATE_TIMEOUT`] after it began,
//! even when updates follow one another so closely that no parse ends between
//! them, or a repeated BSU keeps moving the parser's deadline. Once it has
//! run out, the pane shows its live grid until a parse ends outside an
//! update.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub(crate) use alacritty_terminal::vte::ansi::SYNC_UPDATE_TIMEOUT;

/// Whether a pane's frame is held, shared by its reader and its renderer.
pub(crate) struct SyncHold {
    held: AtomicBool,
    /// A resize asked the reader to end the open update.
    end_requested: AtomicBool,
    /// Reader-owned: when the current hold began, as nanoseconds after
    /// `epoch` plus one, or zero for none.
    since: AtomicU64,
    /// Reader-owned: the current hold ran out before its update ended.
    ran_out: AtomicBool,
    epoch: Instant,
}

impl Default for SyncHold {
    fn default() -> Self {
        Self {
            held: AtomicBool::new(false),
            end_requested: AtomicBool::new(false),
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

    /// Record, under the terminal lock, whether the parser stopped inside an
    /// update.
    pub(crate) fn commit(&self, update_open: bool) {
        if !update_open {
            if self.since.load(Ordering::Relaxed) != 0 || self.held.load(Ordering::Relaxed) {
                self.since.store(0, Ordering::Relaxed);
                self.ran_out.store(false, Ordering::Relaxed);
                self.held.store(false, Ordering::Relaxed);
            }
            return;
        }
        if self.since.load(Ordering::Relaxed) == 0 {
            let began = u64::try_from(self.epoch.elapsed().as_nanos())
                .unwrap_or(u64::MAX - 1)
                .saturating_add(1);
            self.since.store(began, Ordering::Relaxed);
        }
        self.held
            .store(!self.ran_out.load(Ordering::Relaxed), Ordering::Relaxed);
    }

    /// When the current hold runs out, unless it already has.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        let since = self.since.load(Ordering::Relaxed);
        if since == 0 || self.ran_out.load(Ordering::Relaxed) {
            return None;
        }
        Some(self.epoch + Duration::from_nanos(since - 1) + SYNC_UPDATE_TIMEOUT)
    }

    /// The hold ran out: show the live grid until the update ends.
    pub(crate) fn run_out(&self) {
        self.ran_out.store(true, Ordering::Relaxed);
        self.held.store(false, Ordering::Relaxed);
    }

    /// A resize ends the open update, as Ghostty, foot and kitty do. The pane
    /// shows its resized grid at once; the reader ends the parser's update
    /// before it parses anything else.
    pub(crate) fn end_for_resize(&self) {
        self.end_requested.store(true, Ordering::Release);
        self.held.store(false, Ordering::Relaxed);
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
    fn a_hold_lasts_while_parses_end_inside_an_update() {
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

        hold.commit(false);
        assert!(!hold.is_held());
        assert_eq!(hold.deadline(), None);
    }

    #[test]
    fn a_hold_that_ran_out_stays_released_until_its_update_ends() {
        let hold = SyncHold::default();
        hold.commit(true);
        hold.run_out();
        assert!(!hold.is_held());
        assert_eq!(hold.deadline(), None, "it ran out once");

        hold.commit(true);
        assert!(!hold.is_held(), "back-to-back updates stay released");

        hold.commit(false);
        hold.commit(true);
        assert!(hold.is_held(), "the next update is held again");
        assert!(hold.deadline().is_some());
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
