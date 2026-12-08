//! Short open and close transitions for overlay surfaces.
//!
//! Each surface's transition follows whether it is open, frame by frame. An
//! open or close starts one when motion is allowed, and snaps otherwise.
//! The first frame of either already differs from the frame before it, so a
//! transition never delays the first visible change after an input, and a
//! settled surface asks for no frames.

use std::time::{Duration, Instant};

/// How long a surface takes to open.
pub(crate) const OPEN: Duration = Duration::from_millis(140);
/// How long a surface takes to close: a little faster than it opens.
pub(crate) const CLOSE: Duration = Duration::from_millis(110);
/// Frame step while a transition runs (~60 fps), as the toast fade and the
/// tab badges use.
pub(crate) const FRAME: Duration = Duration::from_millis(16);
/// How much of a surface the first frame of its open shows.
const OPEN_FROM: f32 = 0.6;
/// How much of a surface the first frame of its close still shows.
const CLOSE_FROM: f32 = 0.65;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Settled,
    Opening {
        started: Instant,
        next_frame: Instant,
    },
    Closing {
        started: Instant,
        next_frame: Instant,
    },
}

/// One surface's open or close transition.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Transition {
    open: bool,
    phase: Phase,
}

impl Transition {
    /// Follow the surface's open state at `now`. An edge starts a transition
    /// when `motion` is allowed and snaps otherwise. Returns `true` when a
    /// close started, so the caller keeps drawing what the surface last
    /// showed.
    pub(crate) fn sync(&mut self, open: bool, now: Instant, motion: bool) -> bool {
        if open == self.open {
            return false;
        }
        self.open = open;
        if !motion {
            self.phase = Phase::Settled;
            return false;
        }
        let next_frame = now + FRAME;
        self.phase = if open {
            Phase::Opening {
                started: now,
                next_frame,
            }
        } else {
            Phase::Closing {
                started: now,
                next_frame,
            }
        };
        !open
    }

    /// Open the surface afresh at `now`: another surface took its place in
    /// the same frame (one picker for another).
    pub(crate) fn reopen(&mut self, now: Instant, motion: bool) {
        self.open = false;
        self.phase = Phase::Settled;
        self.sync(true, now, motion);
    }

    /// End any transition where it is headed.
    pub(crate) fn snap(&mut self) {
        self.phase = Phase::Settled;
    }

    /// Whether a transition runs and needs frames.
    #[cfg(test)]
    pub(crate) fn is_active(self) -> bool {
        !matches!(self.phase, Phase::Settled)
    }

    /// Whether the surface has closed and still fades out.
    pub(crate) fn is_closing(self) -> bool {
        matches!(self.phase, Phase::Closing { .. })
    }

    /// Advance at `now`, returning `(needs_redraw, next_wake)`. Without
    /// `motion` a running transition snaps to its end in one frame. A
    /// settled transition returns `(false, None)`: no frame, no timer.
    pub(crate) fn poll(&mut self, now: Instant, motion: bool) -> (bool, Option<Instant>) {
        let (started, next_frame, length) = match &mut self.phase {
            Phase::Settled => return (false, None),
            Phase::Opening {
                started,
                next_frame,
            } => (*started, next_frame, OPEN),
            Phase::Closing {
                started,
                next_frame,
            } => (*started, next_frame, CLOSE),
        };
        let end = started + length;
        if !motion || now >= end {
            self.phase = Phase::Settled;
            return (true, None);
        }
        if now >= *next_frame {
            *next_frame = (now + FRAME).min(end);
            return (true, Some(*next_frame));
        }
        (false, Some(*next_frame))
    }

    /// How much of the surface shows at `now`: `1.0` open and settled,
    /// `0.0` gone. Eased out, from `OPEN_FROM` on an open's first frame and
    /// `CLOSE_FROM` on a close's.
    pub(crate) fn shown(self, now: Instant) -> f32 {
        match self.phase {
            Phase::Settled => {
                if self.open {
                    1.0
                } else {
                    0.0
                }
            }
            Phase::Opening { started, .. } => {
                OPEN_FROM + (1.0 - OPEN_FROM) * super::ease_out_cubic(progress(started, now, OPEN))
            }
            Phase::Closing { started, .. } => {
                CLOSE_FROM * (1.0 - super::ease_out_cubic(progress(started, now, CLOSE)))
            }
        }
    }
}

fn progress(started: Instant, now: Instant, length: Duration) -> f32 {
    now.saturating_duration_since(started).as_secs_f32() / length.as_secs_f32()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn an_open_shows_the_surface_on_its_first_frame_and_eases_to_settled() {
        let t0 = Instant::now();
        let mut transition = Transition::default();
        assert_eq!(transition.shown(t0), 0.0);
        assert!(!transition.sync(true, t0, true));
        assert!(transition.is_active());
        assert!(!transition.is_closing());
        // The input's own frame already shows the surface clearly.
        assert_eq!(transition.shown(t0), OPEN_FROM);
        let mut last = OPEN_FROM;
        for ms in [16, 32, 64, 100, 139] {
            let shown = transition.shown(t0 + ms * MS);
            assert!(shown > last && shown < 1.0, "{ms} ms: {shown}");
            last = shown;
        }
        // Ease-out: most of the way there by the halfway mark.
        assert!(transition.shown(t0 + OPEN / 2) > 0.9);
        assert_eq!(transition.shown(t0 + OPEN), 1.0);
        assert_eq!(transition.poll(t0 + OPEN, true), (true, None));
        assert!(!transition.is_active());
        assert_eq!(transition.shown(t0 + OPEN), 1.0);
    }

    #[test]
    fn a_close_starts_below_full_and_fades_out_a_little_faster() {
        let t0 = Instant::now();
        let mut transition = Transition::default();
        transition.sync(true, t0, true);
        transition.snap();
        assert_eq!(transition.shown(t0), 1.0);
        let t1 = t0 + Duration::from_secs(1);
        assert!(transition.sync(false, t1, true));
        assert!(transition.is_closing());
        assert_eq!(transition.shown(t1), CLOSE_FROM);
        assert!(transition.shown(t1 + 50 * MS) < CLOSE_FROM);
        assert_eq!(transition.shown(t1 + CLOSE), 0.0);
        assert!(CLOSE <= OPEN);
        assert_eq!(transition.poll(t1 + CLOSE, true), (true, None));
        assert!(!transition.is_active());
        assert_eq!(transition.shown(t1 + CLOSE), 0.0);
    }

    #[test]
    fn frames_are_paced_and_end_at_the_transition_end() {
        let t0 = Instant::now();
        let mut transition = Transition::default();
        transition.sync(true, t0, true);
        // Nothing due before the first step: wait for it.
        assert_eq!(
            transition.poll(t0 + 5 * MS, true),
            (false, Some(t0 + FRAME))
        );
        assert_eq!(
            transition.poll(t0 + FRAME, true),
            (true, Some(t0 + 2 * FRAME))
        );
        // The last step lands on the end, not past it.
        let near_end = t0 + OPEN - 4 * MS;
        assert_eq!(transition.poll(near_end, true), (true, Some(t0 + OPEN)));
        assert_eq!(transition.poll(t0 + OPEN, true), (true, None));
    }

    #[test]
    fn reduced_motion_snaps_and_schedules_nothing() {
        let t0 = Instant::now();
        let mut transition = Transition::default();
        assert!(!transition.sync(true, t0, false));
        assert!(!transition.is_active());
        assert_eq!(transition.shown(t0), 1.0);
        assert_eq!(transition.poll(t0, false), (false, None));
        // A close keeps nothing to fade out.
        assert!(!transition.sync(false, t0, false));
        assert_eq!(transition.shown(t0), 0.0);
        assert_eq!(transition.poll(t0, false), (false, None));
        // Reduce Motion turned on mid-transition ends it on the next poll.
        transition.sync(true, t0, true);
        assert_eq!(transition.poll(t0 + MS, false), (true, None));
        assert!(!transition.is_active());
        assert_eq!(transition.shown(t0 + MS), 1.0);
    }

    #[test]
    fn a_settled_surface_asks_for_no_frames() {
        let t0 = Instant::now();
        let mut transition = Transition::default();
        assert_eq!(transition.poll(t0, true), (false, None));
        transition.sync(true, t0, true);
        let mut now = t0;
        let mut frames = 0;
        while let (redraw, Some(wake)) = transition.poll(now, true) {
            frames += usize::from(redraw);
            now = wake;
        }
        // Each frame step, then nothing more.
        assert!((7..=10).contains(&frames), "{frames}");
        assert_eq!(transition.poll(now, true), (false, None));
        assert_eq!(
            transition.poll(now + Duration::from_secs(60), true),
            (false, None)
        );
        // Staying open, or staying closed, starts nothing.
        assert!(!transition.sync(true, now, true));
        assert!(!transition.is_active());
    }

    #[test]
    fn reopening_restarts_the_open() {
        let t0 = Instant::now();
        let mut transition = Transition::default();
        transition.sync(true, t0, true);
        let t1 = t0 + 100 * MS;
        transition.reopen(t1, true);
        assert_eq!(transition.shown(t1), OPEN_FROM);
        assert!(!transition.is_closing());
        // Reopening during a close opens again.
        transition.sync(false, t1, true);
        assert!(transition.is_closing());
        transition.sync(true, t1 + MS, true);
        assert!(!transition.is_closing());
        assert_eq!(transition.shown(t1 + MS), OPEN_FROM);
    }
}
