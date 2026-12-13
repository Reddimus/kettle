//! Scrollbar thumb geometry, drag mapping and tick rectangles shared by the
//! renderer and the UI.
//!
//! `rows` = visible lines, `hist` = scrollback lines, `off` = lines scrolled
//! back from the bottom (`0` = at the prompt). `total = rows + hist`.

/// The shortest thumb, in logical pixels: the overlay thumb length GTK's
/// terminals draw, so 10,000 lines of history still leave a thumb a pointer
/// can find. The renderer and the pointer scale it by the display's scale
/// factor, so both draw and grab the same thumb.
pub const MIN_THUMB_LOGICAL: f32 = 40.0;

/// The thumb's offset and height in track pixels, or `None` when all rows fit
/// or the track has no height. `minimum` uses the same pixel scale as `track`.
pub fn thumb_with_min(
    rows: usize,
    hist: usize,
    off: usize,
    track: f32,
    minimum: f32,
) -> Option<(f32, f32)> {
    let total = rows + hist;
    if total <= rows || !track.is_finite() || !minimum.is_finite() || track <= 0.0 {
        return None;
    }
    let h = (track * rows as f32 / total as f32)
        .max(minimum.max(1.0))
        .min(track);
    let travel = (track - h).max(0.0);
    let progress = off.min(hist) as f32 / hist as f32;
    let y = (1.0 - progress) * travel;
    Some((y, h))
}

/// Convert pointer Y to scroll offset while preserving where the user grabbed
/// the thumb. `grab` is the distance from the pointer to the thumb's top edge.
pub fn target_offset_for_drag(
    pointer_y: f32,
    grab: f32,
    track: f32,
    thumb_height: f32,
    hist: usize,
) -> usize {
    if hist == 0
        || !pointer_y.is_finite()
        || !grab.is_finite()
        || !track.is_finite()
        || !thumb_height.is_finite()
        || track <= 0.0
    {
        return 0;
    }
    let travel = (track - thumb_height).max(0.0);
    if travel == 0.0 {
        return 0;
    }
    let top = (pointer_y - grab).clamp(0.0, travel);
    let progress_from_top = top / travel;
    ((1.0 - progress_from_top) * hist as f32)
        .round()
        .clamp(0.0, hist as f32) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumb_none_when_everything_fits() {
        assert_eq!(thumb_with_min(40, 0, 0, 400.0, MIN_THUMB_LOGICAL), None);
        assert_eq!(thumb_with_min(40, 100, 0, 0.0, MIN_THUMB_LOGICAL), None);
    }

    #[test]
    fn thumb_size_and_position() {
        // 40 visible of 200 total over a 400px track → 1/5 = 80px thumb.
        let (y, h) = thumb_with_min(40, 160, 0, 400.0, MIN_THUMB_LOGICAL).unwrap();
        assert!((h - 80.0).abs() < 0.01);
        // off=0 = at the newest line → thumb pinned to the track bottom.
        assert!((y - (400.0 - h)).abs() < 0.01, "off=0 → bottom, got {y}");
        // Scrolled fully back (off == hist, oldest) → thumb at the top.
        let (y2, _) = thumb_with_min(40, 160, 160, 400.0, MIN_THUMB_LOGICAL).unwrap();
        assert_eq!(y2, 0.0, "off=hist → top of track");
    }

    #[test]
    fn drag_maps_and_clamps_the_thumb_top() {
        for (pointer_y, expected) in [
            (0.0, 160),
            (400.0, 0),
            (200.0, 60),
            (-50.0, 160),
            (9999.0, 0),
        ] {
            assert_eq!(
                target_offset_for_drag(pointer_y, 0.0, 400.0, 80.0, 160),
                expected
            );
        }
        assert_eq!(target_offset_for_drag(100.0, 0.0, 400.0, 80.0, 0), 0);
    }

    #[test]
    fn drag_preserves_pointer_grab_offset() {
        let (top, height) = thumb_with_min(40, 160, 80, 400.0, 24.0).unwrap();
        assert_eq!(top, 160.0);
        assert_eq!(height, 80.0);
        // Grabbing 20px into the thumb and not moving leaves the offset intact.
        assert_eq!(
            target_offset_for_drag(top + 20.0, 20.0, 400.0, height, 160),
            80
        );
        assert_eq!(target_offset_for_drag(20.0, 20.0, 400.0, height, 160), 160);
        assert_eq!(
            target_offset_for_drag(400.0 + 20.0, 20.0, 400.0, height, 160),
            0
        );
    }

    #[test]
    fn thumb_minimum_scales_with_caller() {
        let (_, logical) = thumb_with_min(1, 100_000, 0, 300.0, MIN_THUMB_LOGICAL).unwrap();
        let (_, one_x) = thumb_with_min(1, 100_000, 0, 500.0, 24.0).unwrap();
        let (_, two_x) = thumb_with_min(1, 100_000, 0, 1000.0, 48.0).unwrap();
        assert_eq!(logical, MIN_THUMB_LOGICAL);
        assert_eq!(one_x, 24.0);
        assert_eq!(two_x, 48.0);
    }
}

fn tick_rect_at_row(
    terminal: (f32, f32, f32, f32),
    column: (f32, f32),
    scale: f32,
    origin: u64,
    total: usize,
    row: u64,
    logical_height: f32,
) -> Option<[f32; 4]> {
    let (x, y, w, h) = terminal;
    let rel = row.checked_sub(origin)?;
    if total == 0
        || rel >= total as u64
        || !x.is_finite()
        || !y.is_finite()
        || !w.is_finite()
        || !h.is_finite()
        || !column.0.is_finite()
        || !column.1.is_finite()
        || !scale.is_finite()
        || !logical_height.is_finite()
        || w <= 0.0
        || h <= 0.0
        || scale <= 0.0
        || column.1 <= 0.0
    {
        return None;
    }
    let width = column.1.min(w);
    let left = column.0.max(x).min(x + w - width);
    let height = (logical_height * scale).min(h);
    let top = ((rel as f32 + 0.5) / total as f32 * h - height / 2.0).clamp(0.0, h - height);
    Some([left, y + top, width, height])
}

/// Command tick rectangle in physical pixels. This overlay never moves the
/// terminal grid. Failure ticks are thicker as well as differently colored.
/// `column` is the scrollbar's column, its left edge and width, so a tick
/// lies across the bar the pane paints; the tick stays inside the terminal.
pub fn command_tick_rect(
    terminal: (f32, f32, f32, f32),
    column: (f32, f32),
    scale: f32,
    origin: u64,
    total: usize,
    mark: crate::term::CommandMark,
) -> Option<[f32; 4]> {
    let logical_height = if mark.exit_code == 0 { 2.0 } else { 4.0 };
    tick_rect_at_row(
        terminal,
        column,
        scale,
        origin,
        total,
        mark.row,
        logical_height,
    )
}

/// Search match tick rectangle in physical pixels. The focused match renders
/// thicker than surrounding match ticks without moving the terminal grid.
pub fn search_tick_rect(
    terminal: (f32, f32, f32, f32),
    column: (f32, f32),
    scale: f32,
    origin: u64,
    total: usize,
    row: u64,
    focused: bool,
) -> Option<[f32; 4]> {
    let logical_height = if focused { 3.0 } else { 2.0 };
    tick_rect_at_row(terminal, column, scale, origin, total, row, logical_height)
}

#[cfg(test)]
mod command_tick_tests {
    use super::*;
    use crate::term::CommandMark;

    #[test]
    fn ticks_share_bounded_geometry_at_every_scale_and_history_origin() {
        for scale in [1.0, 1.5, 2.0] {
            let rect = (20.0, 40.0, 200.0 * scale, 100.0 * scale);
            let column = (rect.0 + rect.2 - 8.0 * scale, 6.0 * scale);
            for (row, code) in [(500, 0), (599, 7)] {
                let [x, y, w, h] = command_tick_rect(
                    rect,
                    column,
                    scale,
                    500,
                    100,
                    CommandMark {
                        row,
                        exit_code: code,
                    },
                )
                .unwrap();
                assert!(x >= rect.0 && x + w <= rect.0 + rect.2);
                assert!(y >= rect.1 && y + h <= rect.1 + rect.3);
                assert_eq!(h, if code == 0 { 2.0 * scale } else { 4.0 * scale });
                assert_eq!((x, w), column, "a tick lies across the bar's column");
            }
            assert!(
                command_tick_rect(
                    rect,
                    column,
                    scale,
                    500,
                    100,
                    CommandMark {
                        row: 499,
                        exit_code: 0
                    }
                )
                .is_none()
            );
            assert!(
                command_tick_rect(
                    rect,
                    column,
                    scale,
                    500,
                    100,
                    CommandMark {
                        row: 600,
                        exit_code: 0
                    }
                )
                .is_none()
            );
            let unfocused_search =
                search_tick_rect(rect, column, scale, 500, 100, 520, false).unwrap();
            let focused_search =
                search_tick_rect(rect, column, scale, 500, 100, 520, true).unwrap();
            assert_eq!(unfocused_search[3], 2.0 * scale);
            assert_eq!(focused_search[3], 3.0 * scale);
            assert!(
                unfocused_search[1] >= rect.1
                    && unfocused_search[1] + unfocused_search[3] <= rect.1 + rect.3
            );
            assert!(
                focused_search[1] >= rect.1
                    && focused_search[1] + focused_search[3] <= rect.1 + rect.3
            );
            assert!(search_tick_rect(rect, column, scale, 500, 100, 499, true).is_none());
            assert!(search_tick_rect(rect, column, scale, 500, 100, 600, false).is_none());
        }
    }

    #[test]
    fn non_finite_geometry_returns_none_without_panicking() {
        let mark = CommandMark {
            row: 50,
            exit_code: 0,
        };
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            for (terminal, column, scale) in [
                ((bad, 0.0, 100.0, 100.0), (90.0, 6.0), 1.0),
                ((0.0, bad, 100.0, 100.0), (90.0, 6.0), 1.0),
                ((0.0, 0.0, bad, 100.0), (90.0, 6.0), 1.0),
                ((0.0, 0.0, 100.0, bad), (90.0, 6.0), 1.0),
                ((0.0, 0.0, 100.0, 100.0), (bad, 6.0), 1.0),
                ((0.0, 0.0, 100.0, 100.0), (90.0, bad), 1.0),
                ((0.0, 0.0, 100.0, 100.0), (90.0, 6.0), bad),
            ] {
                assert!(search_tick_rect(terminal, column, scale, 0, 100, 50, false).is_none());
                assert!(command_tick_rect(terminal, column, scale, 0, 100, mark).is_none());
            }
            assert!(thumb_with_min(40, 100, 0, bad, MIN_THUMB_LOGICAL).is_none());
            assert!(thumb_with_min(40, 100, 0, 400.0, bad).is_none());
            assert_eq!(target_offset_for_drag(bad, 0.0, 400.0, 80.0, 160), 0);
            assert_eq!(target_offset_for_drag(100.0, bad, 400.0, 80.0, 160), 0);
            assert_eq!(target_offset_for_drag(100.0, 0.0, bad, 80.0, 160), 0);
            assert_eq!(target_offset_for_drag(100.0, 0.0, 400.0, bad, 160), 0);
        }
    }
}
