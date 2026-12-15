use crate::{
    Rect4,
    labels::{display_width, fit_single_line_label, middle_ellipsis},
    rects_overlap,
};

const STATUS_TEXT_PADDING: f32 = 12.0;
const HINT_SEPARATOR: &str = " · ";
const HINT_SEPARATOR_COLUMNS: usize = 3;

/// Passive pane chrome. Bounds are shared by paint, accessibility and diagnostics;
/// it takes no terminal cells and never moves the terminal's IME anchor.
#[derive(Clone, Debug)]
pub struct PaneStatus {
    pub rect: Rect4,
    pub text: String,
    pub description: String,
    /// Full destination for assistive technology, absent for the hint legend.
    pub target: Option<String>,
    pub link_bounds: Option<Rect4>,
    pub selection_hint: bool,
}

impl PaneStatus {
    /// Add the open gesture only if the complete selection hint and gesture
    /// can share the status line.
    pub fn append_selection_link_gesture(&mut self, cell_width: f32, gesture: &str) {
        let columns = status_text_columns(self.rect.2, cell_width);
        let width =
            display_width(&self.description) + display_width(gesture) + HINT_SEPARATOR_COLUMNS;
        if width <= columns {
            self.description.push_str(HINT_SEPARATOR);
            self.description.push_str(gesture);
            self.text.clone_from(&self.description);
        }
    }

    /// Place the selection instructions beside the jump button or above it,
    /// below any kept-history label.
    pub fn place_scrolled_selection(&mut self, cell: (f32, f32), jump: Rect4, top: f32) {
        let (x, y, w, h) = self.rect;
        let gap = y + h - (jump.1 + jump.3);
        let side_width = jump.0 - gap - x;
        let width = self.text.lines().map(display_width).max().unwrap_or(0) as f32 * cell.0
            + STATUS_TEXT_PADDING;
        if width <= side_width && y >= top {
            let center = jump.1 + (jump.3 - h) * 0.5;
            self.rect = (jump.0 - gap - width, center.clamp(top, y), width, h);
        } else if jump.1 - top >= h {
            self.rect.1 = (jump.1 - gap - h).max(top);
        } else {
            let room = if jump.1 - top >= cell.1 {
                (x, top, w, jump.1 - top)
            } else {
                (x, top, side_width, y + h - top)
            };
            if let Some(fitted) = selection_hint_layout(room, cell, &self.description) {
                *self = fitted;
            } else {
                // Keep the full polite announcement even when no glyph fits.
                self.rect = (x, top, 0.0, 0.0);
                self.text.clear();
            }
        }
    }
}

fn status_text_columns(width: f32, cell_width: f32) -> usize {
    ((width - STATUS_TEXT_PADDING).max(0.0) / cell_width).floor() as usize
}

/// The hover status for a link to `target`, kept off the `hovered` link's
/// cells: bottom left of `pane`, else bottom right, else just above the
/// link's top row, else not shown, so the link's own text stays readable.
///
/// Where the bottom edge or that place would cover `cursor_row`, the row
/// holding the visible text cursor (the prompt and what is being typed),
/// the status tries the top edge first: top left, top right, then just
/// below a link that blocks both. The top holds the oldest output in view,
/// which matters least, where the row above a prompt holds the newest.
/// Only where all three cover the link or the cursor does the usual place
/// apply, which may then cover the cursor's row.
pub fn link_status_layout(
    pane: Rect4,
    cell: (f32, f32),
    target: &str,
    gesture: &str,
    hovered: &[Rect4],
    cursor_row: Option<Rect4>,
) -> Option<PaneStatus> {
    let (cw, ch) = cell;
    if cw <= 0.0 || ch <= 0.0 || pane.2 < cw * 4.0 || pane.3 < ch {
        return None;
    }
    let columns = status_text_columns(pane.2, cw);
    let gesture_width = display_width(gesture) + 3;
    let text = if columns > gesture_width + 3 {
        format!(
            "{} | {gesture}",
            middle_ellipsis(target, columns - gesture_width)
        )
    } else {
        if pane.3 < ch * 2.0 {
            return None;
        }
        format!(
            "{}\n{}",
            middle_ellipsis(target, columns),
            fit_single_line_label(gesture, columns)
        )
    };
    let width = (text.lines().map(display_width).max().unwrap_or(0) as f32 * cw
        + STATUS_TEXT_PADDING)
        .min(pane.2);
    let height = text.lines().count() as f32 * ch;
    let (left, right) = (pane.0, pane.0 + pane.2 - width);
    let bottom = pane.1 + pane.3 - height;
    let covers_link = |rect: Rect4| hovered.iter().any(|link| rects_overlap(rect, *link));
    let covers_cursor = |rect: Rect4| cursor_row.is_some_and(|row| rects_overlap(rect, row));
    let bottom_left = (left, bottom, width, height);
    let usual = 'usual: {
        if !covers_link(bottom_left) {
            break 'usual Some(bottom_left);
        }
        let bottom_right = (right, bottom, width, height);
        if !covers_link(bottom_right) {
            break 'usual Some(bottom_right);
        }
        // On a very narrow pane neither corner may be free. Move above the
        // hovered row rather than hide the destination's visible text.
        let top = hovered.iter().map(|r| r.1).fold(bottom, f32::min);
        (top - height >= pane.1).then_some((right, top - height, width, height))
    };
    let under_link = hovered.iter().map(|r| r.1 + r.3).fold(pane.1, f32::max);
    let top_edge = (covers_cursor(bottom_left) || usual.is_some_and(covers_cursor))
        .then(|| {
            [(left, pane.1), (right, pane.1), (right, under_link)]
                .map(|(x, y)| (x, y, width, height))
                .into_iter()
                .find(|&rect| {
                    rect.1 + rect.3 <= pane.1 + pane.3 && !covers_link(rect) && !covers_cursor(rect)
                })
        })
        .flatten();
    let rect = top_edge.or(usual)?;
    Some(PaneStatus {
        rect,
        text,
        description: format!("{target} | {gesture}"),
        target: Some(target.to_string()),
        selection_hint: false,
        link_bounds: hovered.iter().copied().reduce(|left, right| {
            let (x, y) = (left.0.min(right.0), left.1.min(right.1));
            (
                x,
                y,
                (left.0 + left.2).max(right.0 + right.2) - x,
                (left.1 + left.3).max(right.1 + right.3) - y,
            )
        }),
    })
}

pub fn hint_legend_layout(pane: Rect4, cell: (f32, f32), legend: &str) -> Option<PaneStatus> {
    let (cw, ch) = cell;
    if cw <= 0.0 || ch <= 0.0 || pane.2 <= STATUS_TEXT_PADDING || pane.3 < ch {
        return None;
    }
    let columns = status_text_columns(pane.2, cw);
    let mut lines: Vec<String> = Vec::new();
    for segment in legend.split(HINT_SEPARATOR) {
        if let Some(last) = lines.last_mut()
            && display_width(last) + display_width(segment) + HINT_SEPARATOR_COLUMNS <= columns
        {
            last.push_str(HINT_SEPARATOR);
            last.push_str(segment);
        } else {
            lines.push(fit_single_line_label(segment, columns));
        }
    }
    let max_lines = (pane.3 / ch).floor() as usize;
    if lines.len() > max_lines {
        // Keep cancellation available even when only one row fits.
        let cancel = lines.pop().unwrap_or_default();
        lines.truncate(max_lines.saturating_sub(1));
        lines.push(cancel);
    }
    let height = lines.len() as f32 * ch;
    Some(PaneStatus {
        rect: (pane.0, pane.1 + pane.3 - height, pane.2, height),
        text: lines.join("\n"),
        description: legend.to_string(),
        target: None,
        selection_hint: false,
        link_bounds: None,
    })
}

pub fn selection_hint_layout(pane: Rect4, cell: (f32, f32), text: &str) -> Option<PaneStatus> {
    let mut status = hint_legend_layout(pane, cell, text)?;
    status.selection_hint = true;
    Some(status)
}

/// Keep the legend near the bottom without hiding chips on the last row.
/// Dense panes can fill every row; paint keeps their chips above the legend.
pub fn avoid_hint_labels(status: &mut PaneStatus, pane: Rect4, labels: &[Rect4]) {
    let mut candidate = status.rect;
    while let Some(top) = labels
        .iter()
        .filter(|label| rects_overlap(candidate, **label))
        .map(|label| label.1)
        .min_by(f32::total_cmp)
    {
        candidate.1 = top - candidate.3;
        if candidate.1 < pane.1 {
            return;
        }
    }
    status.rect = candidate;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hover_pill_elides_the_middle_and_avoids_the_link() {
        let pane = (20.0, 30.0, 800.0, 320.0);
        let target = format!("https://host/{}/file.rs", "x".repeat(160));
        let left = link_status_layout(pane, (8.0, 16.0), &target, "Ctrl+click to open", &[], None)
            .unwrap();
        assert_eq!(left.rect.0, 20.0);
        assert!(left.text.starts_with("https://host/"));
        assert!(left.text.contains('…'));
        assert!(left.text.ends_with("/file.rs | Ctrl+click to open"));
        assert_eq!(left.target.as_deref(), Some(target.as_str()));
        let right = link_status_layout(
            pane,
            (8.0, 16.0),
            "https://x.test",
            "Click to open",
            &[(20.0, 334.0, 80.0, 16.0)],
            None,
        )
        .unwrap();
        assert!(right.rect.0 > 20.0);
        assert_eq!(right.rect.0 + right.rect.2, 820.0);
        assert!(!rects_overlap(right.rect, (20.0, 334.0, 80.0, 16.0)));
    }
    #[test]
    fn narrow_pill_moves_above_a_full_width_link() {
        let pane = (0.0, 0.0, 120.0, 64.0);
        let link = (0.0, 48.0, 120.0, 16.0);
        let pill = link_status_layout(
            pane,
            (8.0, 16.0),
            "https://x.test/long",
            "Click to open",
            &[link],
            None,
        )
        .unwrap();
        assert!(!rects_overlap(pill.rect, link));
        assert!(
            link_status_layout(
                (0.0, 0.0, 120.0, 16.0),
                (8.0, 16.0),
                "x",
                "open",
                &[(0.0, 0.0, 120.0, 16.0)],
                None
            )
            .is_none()
        );
    }
    /// The prompt on the bottom row of a pane whose last row leaves less
    /// room below it than the status needs (a 779-pixel pane, 12-pixel
    /// padding, 17.5-pixel rows): the status moves to the top rather than
    /// cover what is being typed. With room in the padding, or with the
    /// cursor elsewhere, it keeps the bottom.
    #[test]
    fn hover_status_keeps_off_the_cursor_row() {
        let pane = (0.0, 0.0, 1403.0, 779.0);
        let cell = (8.4, 17.5);
        let row = |index: f32| (0.0, 12.0 + index * 17.5, 1403.0, 17.5);
        let target = format!(
            "file:///tmp/tree/{}/unit56.service",
            "application/sdu".repeat(4)
        );
        let gesture = "Ctrl+click to open";
        let link = (12.0, row(38.0).1, 600.0, 17.5);
        let place = |cursor| {
            link_status_layout(pane, cell, &target, gesture, &[link], cursor)
                .unwrap()
                .rect
        };
        let bottom = place(None);
        assert_eq!((bottom.0, bottom.1 + bottom.3), (0.0, 779.0));
        assert!(rects_overlap(bottom, row(42.0)), "the reported overlap");
        let moved = place(Some(row(42.0)));
        assert_eq!((moved.0, moved.1), (0.0, 0.0), "top left");
        assert_eq!((moved.2, moved.3), (bottom.2, bottom.3));
        assert!(!rects_overlap(moved, row(42.0)) && !rects_overlap(moved, link));
        assert_eq!(place(Some(row(20.0))), bottom, "a cursor up the pane");
        // A pane whose padding holds the whole status keeps it at the bottom.
        let roomy = (0.0, 0.0, 1403.0, 800.0);
        let status = link_status_layout(roomy, cell, &target, gesture, &[link], Some(row(43.0)))
            .unwrap()
            .rect;
        assert_eq!(status.1 + status.3, 800.0);
        assert!(!rects_overlap(status, row(43.0)));
        // A link on the top row: the top right is free of it.
        let short = link_status_layout(
            pane,
            cell,
            "https://x.test",
            gesture,
            &[(12.0, 12.0, 120.0, 17.5)],
            Some(row(42.0)),
        )
        .unwrap()
        .rect;
        assert_eq!((short.0 + short.2, short.1), (1403.0, 0.0), "top right");
        // A link across the top row: just below it.
        let top_link = (0.0, 12.0, 1403.0, 17.5);
        let under = link_status_layout(pane, cell, &target, gesture, &[top_link], Some(row(42.0)))
            .unwrap()
            .rect;
        assert_eq!(
            (under.0 + under.2, under.1),
            (1403.0, 29.5),
            "below the link"
        );
        // A link across the cursor's own row: the top, not the row above,
        // which holds the newest output.
        let cursor_link = (0.0, row(42.0).1, 1403.0, 17.5);
        let typed = link_status_layout(pane, cell, &target, gesture, &[cursor_link], None)
            .unwrap()
            .rect;
        assert_eq!(
            typed.1 + typed.3,
            cursor_link.1,
            "just above, with no cursor"
        );
        let typed = link_status_layout(
            pane,
            cell,
            &target,
            gesture,
            &[cursor_link],
            Some(row(42.0)),
        )
        .unwrap()
        .rect;
        assert_eq!((typed.0, typed.1), (0.0, 0.0), "top left");
        // The prompt just above a link across the bottom row (a status bar):
        // the place above the link is the prompt's row, so the top again.
        let bar = link_status_layout(
            pane,
            cell,
            &target,
            gesture,
            &[cursor_link],
            Some(row(41.0)),
        )
        .unwrap()
        .rect;
        assert_eq!((bar.0, bar.1), (0.0, 0.0), "top left, over a status bar");
        // Where every top place covers the link or the cursor, the link
        // still wins: a link wrapped over the top two of three rows.
        let small = (0.0, 0.0, 1403.0, 52.5);
        let wrapped = [(0.0, 0.0, 1403.0, 17.5), (0.0, 17.5, 1403.0, 17.5)];
        let stuck = link_status_layout(
            small,
            cell,
            &target,
            gesture,
            &wrapped,
            Some((0.0, 35.0, 1403.0, 17.5)),
        )
        .unwrap()
        .rect;
        assert_eq!(stuck.1, 35.0, "the bottom, over the cursor");
    }
    #[test]
    fn legend_is_contained_in_the_pane() {
        let legend = hint_legend_layout(
            (50.0, 20.0, 400.0, 200.0),
            (8.0, 16.0),
            "Label: copy | Esc to cancel",
        )
        .unwrap();
        assert_eq!(legend.rect, (50.0, 204.0, 400.0, 16.0));
        assert!(legend.text.contains("Esc to cancel"));
    }
    #[test]
    fn legend_moves_clear_of_bottom_row_labels_and_keeps_cancel_when_wrapped() {
        let pane = (0.0, 0.0, 400.0, 200.0);
        let mut legend = hint_legend_layout(
            pane,
            (8.0, 16.0),
            "Label: open URL / copy text · Shift+label: copy URL / open path · Esc to cancel",
        )
        .unwrap();
        assert!(legend.text.ends_with("Esc to cancel"));
        assert!(legend.text.contains("Shift+label"));
        assert!(legend.text.contains('\n'));
        let label = (0.0, 184.0, 8.0, 16.0);
        avoid_hint_labels(&mut legend, pane, &[label]);
        assert!(!rects_overlap(legend.rect, label));
        assert!(legend.rect.1 >= pane.1);
    }
    #[test]
    fn wrapped_hover_accessibility_bounds_cover_every_segment() {
        let pill = link_status_layout(
            (0.0, 0.0, 800.0, 400.0),
            (8.0, 16.0),
            "https://x.test/a/long/path",
            "Ctrl+click to open",
            &[(80.0, 16.0, 320.0, 16.0), (0.0, 32.0, 120.0, 16.0)],
            None,
        )
        .unwrap();
        assert_eq!(pill.link_bounds, Some((0.0, 16.0, 400.0, 32.0)));
    }
}
