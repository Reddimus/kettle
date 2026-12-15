use super::{ImePreedit, PaneSnapshot};

/// Pixel rectangle `(x, y, w, h)`.
pub type Rect4 = (f32, f32, f32, f32);

pub(crate) fn row_thumb_floor(row_h: f32) -> f32 {
    (row_h * 0.5).round().max(4.0)
}

pub(crate) fn ime_preedit_rect(
    preedit: &ImePreedit,
    origin: (f32, f32),
    cell: (f32, f32),
    shaped_size: (f32, f32),
) -> Rect4 {
    let cells = unicode_width::UnicodeWidthStr::width(preedit.text.as_str()).max(1);
    (
        origin.0 + preedit.col as f32 * cell.0,
        origin.1 + preedit.row as f32 * cell.1,
        (cells as f32 * cell.0).max(shaped_size.0).ceil(),
        cell.1.max(shaped_size.1).ceil(),
    )
}

pub(crate) fn rects_overlap(a: Rect4, b: Rect4) -> bool {
    a.0 < b.0 + b.2 && a.0 + a.2 > b.0 && a.1 < b.1 + b.3 && a.1 + a.3 > b.1
}

/// Clamp a window size into the range `Surface::configure` will accept.
///
/// Zero panics, and anything above the device's announced
/// `max_texture_dimension_2d` fails validation and leaves a stale surface that
/// paints nothing. Raising the REQUESTED limit at device creation (see
/// [`live_device_limits`]) lifts this ceiling to whatever the hardware really
/// supports, so an 8K or multi-display window keeps its true size instead of
/// being clipped at wgpu's default 8192 -- but the clamp itself has to stay.
/// Dropping it would turn a gracefully clipped window into a broken surface on
/// any adapter whose genuine limit is smaller than the window.
pub(crate) fn live_surface_dimensions(width: u32, height: u32, max_dimension: u32) -> (u32, u32) {
    let max = max_dimension.max(1);
    (width.clamp(1, max), height.clamp(1, max))
}

/// Divide a bounded frame resource across independent panes in deterministic
/// round-robin order. Saturated or empty panes donate their unused share, so
/// the result consumes `min(sum(counts), limit)` slots without allowing the
/// first busy pane to starve every pane after it.
pub(crate) fn fair_placement_quotas(counts: &[usize], limit: usize) -> Vec<usize> {
    let mut quotas = vec![0; counts.len()];
    let mut remaining = limit;
    while remaining > 0 {
        let before = remaining;
        for (quota, count) in quotas.iter_mut().zip(counts.iter().copied()) {
            if *quota < count {
                *quota += 1;
                remaining -= 1;
                if remaining == 0 {
                    break;
                }
            }
        }
        if remaining == before {
            break;
        }
    }
    quotas
}

pub(crate) fn placement_is_visible(
    snap: &PaneSnapshot,
    placement: &kettle_core::Placement,
) -> bool {
    let row = i128::from(placement.abs_line) - i128::from(snapshot_viewport_top(snap));
    let start = row as f64 + placement.y_offset_cells;
    let height = placement.display_rows;
    snap.screen_lines != 0
        && start.is_finite()
        && height.is_finite()
        && height > 0.0
        && start < snap.screen_lines as f64
        && 0.0 < start + height
}

pub(crate) fn placement_intersects_clip(
    snap: &PaneSnapshot,
    placement: &kettle_core::Placement,
    origin: (f32, f32),
    cell: (f32, f32),
    clip: Option<[f32; 4]>,
) -> bool {
    let Some(clip) = clip else {
        return false;
    };
    let Some(row) = placement_viewport_row(snap, placement) else {
        return false;
    };
    let (rect, clip) = inline_placement_geometry(origin, row, cell, placement, clip);
    placement_is_visible(snap, placement)
        && [rect.0, rect.1, rect.2, rect.3]
            .into_iter()
            .all(f32::is_finite)
        && rect.2 > 0.0
        && rect.3 > 0.0
        && clip[3] > 0.0
        && rects_overlap(rect, (clip[0], clip[1], clip[2], clip[3]))
}

pub(crate) fn snapshot_viewport_top(snap: &PaneSnapshot) -> u64 {
    snap.history_origin
        .saturating_add(snap.history_size as u64)
        .saturating_sub(snap.display_offset.min(snap.history_size) as u64)
}

pub(crate) fn placement_viewport_row(
    snap: &PaneSnapshot,
    placement: &kettle_core::Placement,
) -> Option<i64> {
    let delta = i128::from(placement.abs_line) - i128::from(snapshot_viewport_top(snap));
    i64::try_from(delta).ok()
}

pub(crate) fn visible_abs_row_y(
    snap: &PaneSnapshot,
    abs_row: u64,
    grid_top: f32,
    ch: f32,
) -> Option<f32> {
    if snap.screen_lines == 0 || abs_row < snap.history_origin {
        return None;
    }
    let delta = i128::from(abs_row) - i128::from(snapshot_viewport_top(snap));
    let row = usize::try_from(delta).ok()?;
    if row >= snap.screen_lines {
        return None;
    }
    Some(grid_top + (row as f32) * ch)
}

pub(crate) fn inline_placement_geometry(
    (base_x, base_y): (f32, f32),
    row: i64,
    (cell_width, cell_height): (f32, f32),
    placement: &kettle_core::Placement,
    mut clip: [f32; 4],
) -> (Rect4, [f32; 4]) {
    let x = base_x + (placement.col as f32 + placement.x_offset_cells as f32) * cell_width;
    let y = base_y + (row as f32 + placement.y_offset_cells as f32) * cell_height;
    if placement
        .kitty_params
        .is_some_and(|params| params.columns == 0 && params.rows == 0)
    {
        // Align the original pixel grid before applying a fractional scroll
        // crop. The rounded PTY size cannot recover exact source dimensions.
        let (width, height) = placement.source_rect.map_or(
            (placement.img.width as f32, placement.img.height as f32),
            |rect| (rect.width, rect.height),
        );
        let (cut, visible) = placement.source_crop.map_or((0.0, height), |crop| {
            let Some((top, span)) = crop.normalized() else {
                return (0.0, 0.0);
            };
            // Snapping may shift a cut edge beyond its scroll margin.
            // The image pipeline clips destination and source together.
            let mut bottom = clip[1] + clip[3];
            if top > 0.0 {
                clip[1] = clip[1].max(y);
            }
            if crop.bottom > 0.0 {
                bottom = bottom.min(y + placement.display_rows as f32 * cell_height);
            }
            clip[3] = bottom - clip[1];
            (height * top as f32, height * span as f32)
        });
        return ((x.round(), (y - cut).round() + cut, width, visible), clip);
    }
    let width = placement.display_cols as f32 * cell_width;
    let height = placement.display_rows as f32 * cell_height;
    ((x, y, width, height), clip)
}

/// Intersect the owning pane's drawable body with its terminal grid viewport.
///
/// Inline images are cell-anchored terminal content: they must not paint the
/// pane border/titlebar, padding, sibling panes, or window chrome even when a
/// placement starts above the viewport or declares an oversized destination.
pub(crate) fn inline_image_clip(
    pane_body: (f32, f32, f32, f32),
    grid_origin: (f32, f32),
    grid_size: (usize, usize),
    cell_size: (f32, f32),
) -> Option<[f32; 4]> {
    let body = [pane_body.0, pane_body.1, pane_body.2, pane_body.3];
    let grid = [
        grid_origin.0,
        grid_origin.1,
        grid_size.0 as f32 * cell_size.0,
        grid_size.1 as f32 * cell_size.1,
    ];
    if !body.into_iter().chain(grid).all(f32::is_finite)
        || body[2] <= 0.0
        || body[3] <= 0.0
        || grid[2] <= 0.0
        || grid[3] <= 0.0
    {
        return None;
    }

    let x0 = body[0].max(grid[0]);
    let y0 = body[1].max(grid[1]);
    let x1 = (body[0] + body[2]).min(grid[0] + grid[2]);
    let y1 = (body[1] + body[3]).min(grid[1] + grid[3]);
    (x1 > x0 && y1 > y0).then_some([x0, y0, x1 - x0, y1 - y0])
}

pub(crate) fn background_image_rect(
    mode: &str,
    align_horiz: &str,
    align_vert: &str,
    surface: [f32; 2],
    image: [f32; 2],
) -> [f32; 4] {
    let [sw, sh] = surface;
    let [img_w, img_h] = image;
    let (w, h) = match mode {
        "center" => (img_w, img_h),
        "scale" => {
            let scale = (sw / img_w).min(sh / img_h);
            (img_w * scale, img_h * scale)
        }
        _ => return [0.0, 0.0, sw, sh],
    };
    let x = match align_horiz {
        "left" => 0.0,
        "right" => sw - w,
        _ => (sw - w) * 0.5,
    };
    let y = match align_vert {
        "top" => 0.0,
        "bottom" => sh - h,
        _ => (sh - h) * 0.5,
    };
    [x, y, w, h]
}

pub(crate) fn rect_covers_surface(rect: [f32; 4], surface: [f32; 2]) -> bool {
    let [x, y, width, height] = rect;
    let [surface_width, surface_height] = surface;
    rect.into_iter().chain(surface).all(f32::is_finite)
        && surface_width > 0.0
        && surface_height > 0.0
        && width > 0.0
        && height > 0.0
        && x <= 0.0
        && y <= 0.0
        && x + width >= surface_width
        && y + height >= surface_height
}

/// The grid rows of a selection that are actually on screen.
///
/// Selection endpoints are grid-absolute and a selection can cover the entire
/// scrollback: `Ctrl+A` in a pane holding a million lines of build output is one
/// gesture. Walking `start..=end` and skipping the offscreen rows inside the
/// loop cost a million iterations on EVERY repaint — every blink, every
/// keystroke — to draw at most `screen_lines` quads. Clamping first makes the
/// work proportional to what is drawn.
///
/// Returns an empty range when the selection is entirely off screen, which is
/// the ordinary case while scrolled away from it.
pub(crate) fn visible_selection_rows(
    start_line: i32,
    end_line: i32,
    display_offset: i32,
    screen_rows: i32,
) -> std::ops::RangeInclusive<i32> {
    // `vrow = r + display_offset` must land in `0..screen_rows`.
    let first = start_line.max(-display_offset);
    let last = end_line.min(screen_rows - display_offset - 1);
    first..=last
}

/// The inclusive `(first_col, last_col)` the mouse selection highlights on grid
/// row `r`. A **block** (Alt+drag) selection is a column rectangle: every row
/// spans the same `min(start_col, end_col)..=max(start_col, end_col)`, matching
/// the rectangular text that's copied. A **linear** selection wraps full lines:
/// the start row begins at the anchor and runs to `cols-1`, interior rows span
/// the whole width, and the end row runs from column 0 to the cursor.
///
/// Splitting this out of the inline `build_pane` loop is what makes the
/// block/linear distinction unit-testable: the highlight quad must match the
/// copied text, and a block selection drawn with the linear (full-line) spans
/// highlighted cells the copy never includes.
pub(crate) fn selection_row_span(
    r: i32,
    start: (i32, usize),
    end: (i32, usize),
    cols: usize,
    is_block: bool,
) -> (usize, usize) {
    if is_block {
        return (start.1.min(end.1), start.1.max(end.1));
    }
    let last_col = cols.saturating_sub(1);
    if start.0 == end.0 {
        (start.1, end.1)
    } else if r == start.0 {
        (start.1, last_col)
    } else if r == end.0 {
        (0, end.1)
    } else {
        (0, last_col)
    }
}

/// Cap a cell count so `requested * cell_px + chrome_px <= 8192` —
/// the wgpu per-side texture limit. Returns at least 1 so a degenerate
/// clamp (huge font + huge padding) doesn't produce a zero-cell PNG.
/// Pure so the arithmetic is unit-tested without standing up wgpu.
pub fn cap_axis_cells(requested: u32, cell_px: f32, chrome_px: f32) -> u32 {
    const MAX_TEXTURE_PX: f32 = 8192.0;
    let cell = cell_px.max(1.0); // never divide by zero
    let safe_body = (MAX_TEXTURE_PX - chrome_px).max(cell);
    let cap = (safe_body / cell).floor() as u32;
    requested.min(cap).max(1)
}

pub(crate) fn centered_text_origin(rect: Rect4, text_size: (f32, f32)) -> (f32, f32) {
    let (x, y, w, h) = rect;
    let (text_w, text_h) = text_size;
    (
        x + ((w - text_w) * 0.5).max(0.0),
        y + ((h - text_h) * 0.5).max(0.0),
    )
}

/// AppKit's decorated-window bottom radius in logical points. The renderer
/// multiplies by the live scale factor, so the visible curve stays concentric
/// with the native mask on both Retina and non-Retina displays.
pub(crate) const MACOS_WINDOW_CORNER_RADIUS_POINTS: f32 = 16.0;

const PANE_EDGE_EPSILON: f32 = 1.0;

pub(crate) const OUTLINE_TOP_LEFT: u32 = 1;

pub(crate) const OUTLINE_TOP_RIGHT: u32 = 1 << 1;

pub(crate) const OUTLINE_BOTTOM_RIGHT: u32 = 1 << 2;

pub(crate) const OUTLINE_BOTTOM_LEFT: u32 = 1 << 3;

/// Whether a pane is outlined. With more than one pane the focused one carries
/// the accent and the rest the divider colour; a lone pane is outlined only
/// while broadcast input reaches it (it sends, or another window's group sends
/// to it), where the yellow frame is the warning.
pub(crate) fn pane_border_visible(pane_count: usize, broadcast: bool) -> bool {
    pane_count > 1 || broadcast
}

/// The part of `area` clear of the `border`-wide outline strips along the
/// edges of the pane `leaf`; `None` when nothing is left.
pub(crate) fn clear_of_outline(area: Rect4, leaf: Rect4, border: f32) -> Option<Rect4> {
    let border = border.max(0.0);
    let (lx, ly, lw, lh) = leaf;
    let (ax, ay, aw, ah) = area;
    let left = ax.max(lx + border);
    let top = ay.max(ly + border);
    let right = (ax + aw).min(lx + lw - border);
    let bottom = (ay + ah).min(ly + lh - border);
    (right > left && bottom > top).then_some((left, top, right - left, bottom - top))
}

/// The rects that dim `area` clear of a receiving pane's outline: the
/// `border`-wide strips along `leaf`'s edges and, at each corner
/// `corner_mask` rounds with `radius` (clamped as the outline shader clamps
/// it), the arc the shader draws there. In a rounded corner's rows the dim
/// stops at the arc's inner edge, one row of at most a pixel at a time, so
/// the arc keeps its contrast while the pane behind it is dimmed.
pub(crate) fn dim_clear_of_outline(
    area: Rect4,
    leaf: Rect4,
    border: f32,
    radius: f32,
    corner_mask: u32,
) -> Vec<Rect4> {
    let Some(base) = clear_of_outline(area, leaf, border) else {
        return Vec::new();
    };
    let (lx, ly, lw, lh) = leaf;
    let radius = radius.min(lw.min(lh) * 0.5).max(0.0);
    if corner_mask & 0b1111 == 0 || radius <= border {
        return vec![base];
    }
    let (bx, by, bw, bh) = base;
    let (bx1, by1) = (bx + bw, by + bh);
    let top_end = if corner_mask & (OUTLINE_TOP_LEFT | OUTLINE_TOP_RIGHT) != 0 {
        (ly + radius).clamp(by, by1)
    } else {
        by
    };
    let bottom_start = if corner_mask & (OUTLINE_BOTTOM_RIGHT | OUTLINE_BOTTOM_LEFT) != 0 {
        (ly + lh - radius).clamp(top_end, by1)
    } else {
        by1
    };
    let mut out = Vec::new();
    if bottom_start > top_end {
        out.push((bx, top_end, bw, bottom_start - top_end));
    }
    // The stroke's inner edge: the outline's centreline radius (`radius`
    // less half the border) less half the border and half a pixel of
    // antialiasing.
    let inner = (radius - border - 0.5).max(0.0);
    // (bit, centre x, centre y, on the left, at the top)
    let corners = [
        (OUTLINE_TOP_LEFT, lx + radius, ly + radius, true, true),
        (
            OUTLINE_TOP_RIGHT,
            lx + lw - radius,
            ly + radius,
            false,
            true,
        ),
        (
            OUTLINE_BOTTOM_RIGHT,
            lx + lw - radius,
            ly + lh - radius,
            false,
            false,
        ),
        (
            OUTLINE_BOTTOM_LEFT,
            lx + radius,
            ly + lh - radius,
            true,
            false,
        ),
    ];
    for (y0, y1) in [(by, top_end), (bottom_start, by1)] {
        let mut y = y0;
        while y < y1 {
            let next = (y.floor() + 1.0).min(y1);
            let middle = (y + next) * 0.5;
            let (mut x0, mut x1) = (bx, bx1);
            for (bit, cx, cy, left, top) in corners {
                let in_box = if top { middle < cy } else { middle > cy };
                if corner_mask & bit == 0 || !in_box {
                    continue;
                }
                let dy = (middle - cy).abs();
                let half = if dy < inner {
                    (inner * inner - dy * dy).sqrt()
                } else {
                    0.0
                };
                if left {
                    x0 = x0.max(cx - half);
                } else {
                    x1 = x1.min(cx + half);
                }
            }
            if x1 > x0 {
                out.push((x0, y, x1 - x0, next - y));
            }
            y = next;
        }
    }
    out
}

/// Dash length and gap of a receiving pane's outline, in physical pixels: 6
/// and 4 logical pixels, and at least three and two border widths so a wide
/// `handle-size` still reads as dashes rather than blocks.
pub(crate) fn broadcast_dash(scale: f32, border: f32) -> (f32, f32) {
    let dash = (6.0 * scale).max(3.0 * border).round().max(1.0);
    let gap = (4.0 * scale).max(2.0 * border).round().max(1.0);
    (dash, gap)
}

/// The dashes along one outline edge `len` pixels long, as `(offset, length)`.
/// The first starts at 0 and the last ends at `len`, so each corner of the
/// outline is a solid join. The gaps stretch, never below `gap`, to make the
/// count fit; an edge too short for two dashes is drawn solid. Offsets are
/// not rounded: a quad and the outline shader's `fitted_dash_on` then cover
/// the same pixel centres, on whole and fractional edges alike.
pub(crate) fn fitted_dashes(len: f32, dash: f32, gap: f32) -> impl Iterator<Item = (f32, f32)> {
    let len = len.max(0.0);
    let count = if dash > 0.0 && gap > 0.0 && len >= 2.0 * dash + gap {
        ((len + gap) / (dash + gap)).floor() as usize
    } else {
        1
    };
    let step = if count > 1 {
        (len - dash) / (count - 1) as f32
    } else {
        0.0
    };
    (0..count).map(move |k| {
        if count == 1 {
            (0.0, len)
        } else if k + 1 == count {
            // Exactly at the far corner, whatever `step` rounded to.
            (len - dash, dash)
        } else {
            (k as f32 * step, dash)
        }
    })
}

/// A receiving pane's dashed outline: each dash on its four edges, `border`
/// wide and inside `rect`, where the solid outline's four strips lie.
pub(crate) fn dashed_outline_rects(
    rect: Rect4,
    border: f32,
    (dash, gap): (f32, f32),
) -> impl Iterator<Item = Rect4> {
    let (x, y, w, h) = rect;
    let horizontal = fitted_dashes(w, dash, gap).flat_map(move |(offset, length)| {
        [
            (x + offset, y, length, border),
            (x + offset, y + h - border, length, border),
        ]
    });
    let vertical = fitted_dashes(h, dash, gap).flat_map(move |(offset, length)| {
        [
            (x, y + offset, border, length),
            (x + w - border, y + offset, border, length),
        ]
    });
    horizontal.chain(vertical)
}

pub(crate) fn pane_bottom_window_corner_mask(
    rect: (f32, f32, f32, f32),
    surface: (f32, f32),
    rounded_window_corners: bool,
) -> u32 {
    if !rounded_window_corners {
        return 0;
    }
    let (x, y, width, height) = rect;
    let (surface_width, surface_height) = surface;
    if (y + height - surface_height).abs() > PANE_EDGE_EPSILON {
        return 0;
    }
    let mut mask = 0;
    if x.abs() <= PANE_EDGE_EPSILON {
        mask |= OUTLINE_BOTTOM_LEFT;
    }
    if (x + width - surface_width).abs() <= PANE_EDGE_EPSILON {
        mask |= OUTLINE_BOTTOM_RIGHT;
    }
    mask
}

/// Surface-pixel origin of a pane's terminal grid: inside the padding of its
/// terminal rectangle, which the layout has already carved clear of the
/// pane's titlebar (above or below) and preview lane.
pub fn pane_grid_origin(terminal: (f32, f32, f32, f32), padding: (f32, f32)) -> (f32, f32) {
    (terminal.0 + padding.0, terminal.1 + padding.1)
}

/// The interior of a pane's terminal to paint with its own default
/// background: the terminal rectangle `(x, y, w, h)` inset by the border
/// width `bw`, so the backdrop never overpaints the focus border, the
/// titlebar or the preview lane beside it. `None` when the interior would be
/// empty (a degenerate pane, or a border at least half its size).
pub(crate) fn pane_backdrop_rect(
    terminal: (f32, f32, f32, f32),
    bw: f32,
) -> Option<(f32, f32, f32, f32)> {
    let (rx, ry, rw, rh) = terminal;
    let bwid = (rw - 2.0 * bw).max(0.0);
    let bhgt = (rh - 2.0 * bw).max(0.0);
    (bwid > 0.0 && bhgt > 0.0).then_some((rx + bw, ry + bw, bwid, bhgt))
}

pub(crate) fn pane_titlebar_rect(
    pane: Rect4,
    allocated: Option<Rect4>,
    border: f32,
) -> Option<Rect4> {
    let (x, y, w, h) = allocated?;
    let (px, py, pw, ph) = pane_backdrop_rect(pane, border)?;
    let left = x.max(px);
    let top = y.max(py);
    let right = (x + w).min(px + pw);
    let bottom = (y + h).min(py + ph);
    (right > left && bottom > top).then_some((left, top, right - left, bottom - top))
}

/// Grid column of the cluster a laid-out glyph belongs to (cell-locked
/// rendering). `char_starts[k]` is the byte offset of cell k's base scalar,
/// including wide-char spacers but excluding attached zero-width marks.
/// A mark's cluster start therefore maps to the same column as its base.
pub(crate) fn glyph_grid_col(char_starts: &[u32], cluster_start: usize) -> usize {
    char_starts
        .partition_point(|&bs| (bs as usize) <= cluster_start)
        .saturating_sub(1)
}

/// Grid ownership carried through shaping, including clusters with several
/// spacing scalars. Zero metadata retains the legacy codepoint mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct GridGlyphCell {
    pub column: usize,
    pub width: usize,
    pub clustered: bool,
    pub text_presentation: bool,
    pub single_image: bool,
    /// The visual sides a joined Arabic cell connects on.
    pub joins: kettle_core::bidi::Joins,
}

#[cfg(test)]
thread_local! {
    static GRID_GLYPH_METADATA_DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl GridGlyphCell {
    #[cfg(test)]
    pub(crate) fn metadata_decode_count() -> usize {
        GRID_GLYPH_METADATA_DECODES.get()
    }

    pub fn metadata(self) -> usize {
        self.column
            .checked_add(1)
            .and_then(|column| column.checked_mul(128))
            .map_or(0, |column| {
                column
                    | self.width
                    | (usize::from(self.clustered) << 2)
                    | (usize::from(self.text_presentation) << 3)
                    | (usize::from(self.single_image) << 4)
                    | (usize::from(self.joins.left) << 5)
                    | (usize::from(self.joins.right) << 6)
            })
    }

    pub fn from_metadata(metadata: usize) -> Option<Self> {
        #[cfg(test)]
        GRID_GLYPH_METADATA_DECODES.with(|count| count.set(count.get() + 1));
        let column = (metadata >> 7).checked_sub(1)?;
        let width = metadata & 3;
        matches!(width, 1 | 2).then_some(Self {
            column,
            width,
            clustered: metadata & 4 != 0,
            text_presentation: metadata & 8 != 0,
            single_image: metadata & 16 != 0,
            joins: kettle_core::bidi::Joins {
                left: metadata & 32 != 0,
                right: metadata & 64 != 0,
            },
        })
    }
}

pub(crate) fn glyph_grid_col_with_metadata(
    char_starts: &[u32],
    cluster_start: usize,
    metadata: usize,
) -> usize {
    GridGlyphCell::from_metadata(metadata).map_or_else(
        || glyph_grid_col(char_starts, cluster_start),
        |cell| cell.column,
    )
}

/// Cell-locked logical pen X (physical px), snapped to an integer pixel so the
/// glyph is crisp and shares one subpixel-bin (x_bin = 0) cache slot regardless
/// of cell: the grid cell's left edge plus any intra-cluster `x_offset` (kept so
/// a combining mark still stacks on its base). It replaces cosmic-text's
/// advance-accumulated `glyph.x`. The two agree for a primary-face monospace
/// glyph (advance == cell_w), so only advance-mismatched glyphs (fallback / CJK /
/// ligature) move.
pub(crate) fn cell_locked_pen_x(cell_left: f32, x_offset_px: f32) -> f32 {
    (cell_left + x_offset_px).round()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_split_or_broadcast_panes_are_outlined() {
        assert!(!pane_border_visible(1, false), "a lone pane has no frame");
        assert!(
            pane_border_visible(1, true),
            "broadcast keeps its warning frame"
        );
        assert!(
            pane_border_visible(2, false),
            "split panes keep their borders"
        );
    }

    /// A receiving pane's dashes start and end at every corner, so the
    /// outline still reads as a frame, and stretch their gaps rather than
    /// shrink them, so they never run together into the sender's solid line.
    #[test]
    fn broadcast_dashes_fit_each_edge_between_its_corners() {
        let (dash, gap) = broadcast_dash(1.0, 1.0);
        assert_eq!((dash, gap), (6.0, 4.0));
        assert_eq!(broadcast_dash(2.0, 1.0), (12.0, 8.0), "dashes scale");
        assert_eq!(
            broadcast_dash(1.0, 10.0),
            (30.0, 20.0),
            "a wide handle keeps dashes longer than they are wide"
        );
        // Whole and fractional edges: an uneven split or a fractional scale
        // gives fractional pane edges.
        for len in (0..=4200).map(|n| n as f32 / 7.0) {
            let dashes: Vec<_> = fitted_dashes(len, dash, gap).collect();
            assert_eq!(dashes[0].0, 0.0, "len {len}: first dash at the corner");
            let (last, length) = *dashes.last().unwrap();
            assert!(
                (last + length - len).abs() <= len * f32::EPSILON,
                "len {len}: last dash ends at the corner, not {}",
                last + length
            );
            if len < 2.0 * dash + gap {
                assert_eq!(dashes, [(0.0, len)], "len {len}: too short for a gap");
                continue;
            }
            assert!(dashes.len() >= 2, "len {len}");
            for pair in dashes.windows(2) {
                let ((a, la), (b, _)) = (pair[0], pair[1]);
                assert_eq!(la, dash, "len {len}");
                let between = b - (a + la);
                assert!(
                    between >= gap - 1e-3 && between <= dash + 2.0 * gap,
                    "len {len}: gap {between} in {dashes:?}"
                );
            }
        }
    }

    /// A receiving pane at a rounded window corner is dimmed up to the arc
    /// the outline shader draws there and no further: no dim rect reaches
    /// the stroke, and the pane inside the arc is still dimmed.
    #[test]
    fn the_dim_stops_at_a_rounded_corner_arc() {
        let leaf = (0.0, 30.0, 300.0, 200.0);
        let (border, radius) = (1.0, 32.0);
        let mask = OUTLINE_BOTTOM_LEFT | OUTLINE_BOTTOM_RIGHT;
        let dims = dim_clear_of_outline(leaf, leaf, border, radius, mask);
        let covered = |x: f32, y: f32| {
            dims.iter()
                .any(|&(dx, dy, dw, dh)| x >= dx && x < dx + dw && y >= dy && y < dy + dh)
        };
        let (lx, ly, lw, lh) = leaf;
        let centreline = radius - border * 0.5;
        for (cx, cy, sx) in [
            (lx + radius, ly + lh - radius, -1.0),
            (lx + lw - radius, ly + lh - radius, 1.0),
        ] {
            for step in 0..=90 {
                let angle = (step as f32).to_radians();
                // The stroke, from its centreline to its inner edge.
                for r in [centreline, centreline - border * 0.5] {
                    let (x, y) = (cx + sx * r * angle.cos(), cy + r * angle.sin());
                    assert!(!covered(x, y), "the arc at ({x}, {y}) is dimmed");
                }
                // Well inside the arc the pane is dimmed.
                let r = centreline - 3.0;
                let (x, y) = (cx + sx * r * angle.cos(), cy + r * angle.sin());
                assert!(covered(x, y), "({x}, {y}) inside the arc is not dimmed");
            }
        }
        // Clear of the strips everywhere, and the middle is one rect.
        for &(x, y, w, h) in &dims {
            assert!(x >= lx + border && x + w <= lx + lw - border, "{x} {w}");
            assert!(y >= ly + border && y + h <= ly + lh - border, "{y} {h}");
        }
        assert!(covered(150.0, 130.0));
        // Square corners: the rectangle inside the strips, as before.
        assert_eq!(
            dim_clear_of_outline(leaf, leaf, border, radius, 0),
            vec![clear_of_outline(leaf, leaf, border).unwrap()]
        );
    }

    /// The dashes lie on the four strips the solid outline paints, cover
    /// every corner, and leave gaps: less ink than the sender's outline.
    #[test]
    fn a_dashed_outline_lies_on_the_solid_outlines_strips() {
        let pane = (100.0, 40.0, 301.0, 157.0);
        let border = 1.0;
        let dashes: Vec<_> =
            dashed_outline_rects(pane, border, broadcast_dash(1.0, border)).collect();
        let (x, y, w, h) = pane;
        let strips = [
            (x, y, w, border),
            (x, y + h - border, w, border),
            (x, y, border, h),
            (x + w - border, y, border, h),
        ];
        let inside = |(dx, dy, dw, dh): Rect4, (sx, sy, sw, sh): Rect4| {
            dx >= sx && dy >= sy && dx + dw <= sx + sw && dy + dh <= sy + sh
        };
        for dash in &dashes {
            assert!(
                strips.iter().any(|strip| inside(*dash, *strip)),
                "{dash:?} is off the outline"
            );
        }
        for corner in [
            (x, y),
            (x + w - 1.0, y),
            (x, y + h - 1.0),
            (x + w - 1.0, y + h - 1.0),
        ] {
            assert!(
                dashes
                    .iter()
                    .any(|&d| inside((corner.0, corner.1, 1.0, 1.0), d)),
                "corner {corner:?} is not drawn"
            );
        }
        let area = |rects: &[Rect4]| rects.iter().map(|r| r.2 * r.3).sum::<f32>();
        let ratio = area(&dashes) / area(&strips);
        assert!(
            (0.4..0.8).contains(&ratio),
            "dashes cover {ratio} of the solid outline"
        );
    }

    #[test]
    fn overlap_requires_positive_intersection_on_both_axes() {
        let rect = (10.0, 20.0, 30.0, 40.0);
        assert!(rects_overlap(rect, rect));
        assert!(rects_overlap(rect, (15.0, 25.0, 5.0, 5.0)));
        assert!(rects_overlap(rect, (39.0, 59.0, 5.0, 5.0)));
        assert!(!rects_overlap(rect, (41.0, 25.0, 5.0, 5.0)));
        assert!(!rects_overlap(rect, (15.0, 61.0, 5.0, 5.0)));
    }

    #[test]
    fn touching_edges_and_corners_do_not_overlap() {
        let rect = (10.0, 20.0, 30.0, 40.0);
        for other in [
            (40.0, 20.0, 10.0, 40.0),
            (0.0, 20.0, 10.0, 40.0),
            (10.0, 60.0, 30.0, 10.0),
            (10.0, 10.0, 30.0, 10.0),
            (40.0, 60.0, 10.0, 10.0),
        ] {
            assert!(!rects_overlap(rect, other));
            assert!(!rects_overlap(other, rect));
        }
    }

    #[test]
    fn thumb_floor_rounds_half_a_row_with_a_four_pixel_minimum() {
        for height in [-10.0, 0.0, 6.0, 8.0] {
            assert_eq!(row_thumb_floor(height), 4.0);
        }
        assert_eq!(row_thumb_floor(9.0), 5.0);
        assert_eq!(row_thumb_floor(15.0), 8.0);
        assert_eq!(row_thumb_floor(20.0), 10.0);
    }

    #[test]
    fn viewport_top_clamps_scroll_offset_and_saturates_history_origin() {
        let mut snap = PaneSnapshot {
            history_origin: 100,
            history_size: 20,
            display_offset: 5,
            ..PaneSnapshot::default()
        };
        assert_eq!(snapshot_viewport_top(&snap), 115);
        snap.display_offset = 30;
        assert_eq!(snapshot_viewport_top(&snap), 100);
        snap.history_origin = u64::MAX - 5;
        snap.display_offset = 0;
        assert_eq!(snapshot_viewport_top(&snap), u64::MAX);
    }
}
