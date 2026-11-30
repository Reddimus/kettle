//! Horizontal tab content and chrome, shared by painting and UI geometry.
use crate::{Rect4, TabBar, batching::rect, labels::display_width, quad::QuadInstance};
use kettle_config::{Rgb, TabBarPos};

/// Fit chrome text into a fixed titlebar band even when terminal text is zoomed.
pub fn tab_text_scale(band_height: f32, line_height: f32) -> f32 {
    (band_height.max(1.0) / line_height.max(1.0)).min(1.0)
}

/// Tab text metrics grown by `scale` for a control glyph in a `(width,
/// height)` button. The em stops at `CONTROL_GLYPH_FILL` of the button's
/// shorter side and the line at its height, so the glyph stays centred and
/// unclipped even in a side bar's half-width buttons; it is never drawn
/// smaller than the tab text.
pub(crate) fn control_glyph_metrics(
    text: glyphon::Metrics,
    scale: f32,
    button: (f32, f32),
) -> glyphon::Metrics {
    let (width, height) = button;
    let font_size = (text.font_size * scale)
        .min(width.min(height) * CONTROL_GLYPH_FILL)
        .max(text.font_size);
    let line_height =
        (text.line_height * font_size / text.font_size.max(1.0)).min(height.max(text.line_height));
    glyphon::Metrics::new(font_size, line_height)
}

/// Largest control-glyph em, as a share of its button's shorter side.
const CONTROL_GLYPH_FILL: f32 = 0.9;

pub struct HorizontalTabContent {
    pub title: Rect4,
    pub close: Rect4,
    pub hint: Option<Rect4>,
}

/// Room a `kind` marker takes before a tab's title: its box and a gap, in
/// device pixels at `scale`; nothing for a tab without one. The bell's box
/// is wider than the disc's and the ring's, so its lane is too.
pub fn activity_lane(kind: crate::TabActivity, scale: f32) -> f32 {
    use crate::TabActivity;
    match kind {
        TabActivity::Normal => 0.0,
        TabActivity::Bell => (15.0 * scale).round(),
        TabActivity::Output | TabActivity::Silent => (12.0 * scale).round(),
    }
}

/// Side of the square box the disc and the ring are drawn in, at 1x.
const ACTIVITY_MARKER: f32 = 8.0;

/// Side of the bell's box at 1x, about the tab title's cap height: an 8 px
/// box is too small for a bell to read as one.
const BELL_MARKER: f32 = 11.0;

/// Side of a `kind` marker's box in device pixels at `scale`.
fn marker_side(kind: crate::TabActivity, scale: f32) -> f32 {
    let side = if kind == crate::TabActivity::Bell {
        BELL_MARKER
    } else {
        ACTIVITY_MARKER
    };
    (side * scale).round().max(1.0)
}

/// Hidden controls reserve no hint or close space; title and activity take
/// priority. `activity_lane` is [`activity_lane`] for the tab's marker, which
/// is `0.0` for a tab without one.
pub fn horizontal_tab_content_layout(
    segment: Rect4,
    show_controls: bool,
    close_enabled: bool,
    activity_lane: f32,
    label: &str,
    hint: Option<&str>,
    cell_width: f32,
) -> HorizontalTabContent {
    let (x, y, w, h) = segment;
    let close_width = if show_controls && close_enabled && w >= h {
        h
    } else {
        0.0
    };
    let close = (
        x + w - close_width,
        y,
        close_width,
        if close_width > 0.0 { h } else { 0.0 },
    );
    let mut right = (if close_width > 0.0 {
        close.0
    } else {
        x + w - 8.0
    })
    .max(x);
    let left = (x + 8.0 + activity_lane.max(0.0)).min(right);
    let cw = cell_width.max(1.0);
    let hint = hint.filter(|_| show_controls).and_then(|hint| {
        let width = display_width(hint) as f32 * cw;
        let title_width = display_width(label) as f32 * cw;
        if title_width + cw + width <= right - left {
            let lane = (right - width, y, width, h);
            right -= width + cw;
            Some(lane)
        } else {
            None
        }
    });
    HorizontalTabContent {
        title: (left, y, right - left, h),
        close,
        hint,
    }
}

/// A strip's only tab, whose close button shows on hover alone. The title
/// lane is the same at rest and on hover, so the centred title holds still
/// when the button appears: it keeps clear of the button's slot at the
/// trailing end and gives up as much at the leading end, so the lane stays
/// centred on the tab as the resting title always was. Only the hovered
/// tab gets the `close` rect the button paints and hit-tests in.
pub fn hover_close_tab_content_layout(
    segment: Rect4,
    hovered: bool,
    close_enabled: bool,
    activity_lane: f32,
    label: &str,
    cell_width: f32,
) -> HorizontalTabContent {
    let mut content = horizontal_tab_content_layout(
        segment,
        true,
        close_enabled,
        activity_lane,
        label,
        None,
        cell_width,
    );
    let (x, _, w, _) = segment;
    let (left, y, width, h) = content.title;
    let right = left + width;
    let left = left.max(x + (x + w - right)).min(right);
    content.title = (left, y, right - left, h);
    if !hovered {
        content.close = (x + w, y, 0.0, 0.0);
    }
    content
}

/// Compact shortcut overlay pill anchored inside the leading edge of a
/// visible horizontal tab, vertically aligned with its title lane. Painted over
/// the tab surface when holding a go-to-tab modifier so resting tabs never
/// reserve inline hint width or shift titles.
pub fn tab_peek_badge_rect(
    segment: Rect4,
    inset_pill: bool,
    label: &str,
    cell: (f32, f32),
    scale: f32,
) -> Option<Rect4> {
    let (sx, sy, sw, sh) = segment;
    let scale = scale.max(0.5);
    if label.is_empty()
        || !sx.is_finite()
        || !sy.is_finite()
        || !sw.is_finite()
        || !sh.is_finite()
        || sx < -1000.0
        || sw <= 0.0
        || sh <= 0.0
    {
        return None;
    }
    let base = if inset_pill {
        tab_pill_rect(segment, scale)
    } else {
        segment
    };
    let (bx, by, bw, bh) = base;
    let (vert_top, vert_h) = if inset_pill {
        tab_pill_text_span(sy, sh, scale, false)
    } else {
        (by, bh)
    };
    let lead = (if inset_pill { 5.0 } else { 6.0 } * scale).round();
    let pad_x = (5.0 * scale).round().max(3.0);
    let pad_y = (1.5 * scale).round().max(1.0);
    let text_w = (display_width(label).max(1) as f32 * cell.0.max(1.0)).ceil();
    let line_h = cell.1.max(1.0);
    let mut pill_h = (line_h + pad_y * 2.0).min((vert_h - 2.0 * scale).max(1.0));
    // A pill tab's title is centred in the whole tab, not in the span above
    // the active tab's accent, so the badge centres on the title's text line
    // (as `tab_label_origin` places it in `tab_pill_title_lane`) and gives up
    // padding rather than reach into the accent's room.
    let line_mid = if inset_pill {
        let lane = tab_pill_title_lane(segment, scale, false, line_h);
        let mid = lane.1 + ((lane.3 - line_h) * 0.5).max(0.0) + line_h * 0.5;
        let room = (mid - vert_top).min(vert_top + vert_h - mid) * 2.0;
        pill_h = pill_h.min(room.max(line_h));
        mid
    } else {
        vert_top + vert_h * 0.5
    };
    let pill_h = pill_h.round().max(1.0);
    let pill_w = (text_w + pad_x * 2.0).max(pill_h).round();
    if lead + pill_w + (4.0 * scale).round() > bw {
        return None;
    }
    let x = (bx + lead).round();
    let top = vert_top.ceil();
    let y = (line_mid - pill_h * 0.5)
        .round()
        .clamp(top, (vert_top + vert_h - pill_h).floor().max(top));
    Some((x, y, pill_w, pill_h))
}

/// Contrast-verified accent fill and WCAG AA text ink for one tab peek badge
/// over `tab_background` (`tab_backing`).
pub(crate) fn tab_peek_badge_colors(
    theme: &kettle_config::Theme,
    accent: Rgb,
    tab_background: Rgb,
    tab_backing: crate::color::Backing,
    colors: &mut crate::chrome::Colors,
) -> (Rgb, Rgb) {
    let chip = crate::color::with_min_contrast_on_backing(
        crate::color::with_min_contrast(accent, tab_background, 1.8),
        tab_backing,
        1.8,
    );
    let on_ink = if crate::color::contrast_ratio(theme.foreground, chip)
        >= crate::color::contrast_ratio(theme.background, chip)
    {
        theme.foreground
    } else {
        theme.background
    };
    let text = colors.text(on_ink, chip);
    (chip, text)
}

/// Rounded pill quad for one tab peek badge blended smoothly from
/// `tab_background` to `fill` by `alpha` (`0.0..=1.0`).
pub(crate) fn push_tab_peek_badge_quads(
    quads: &mut Vec<QuadInstance>,
    badge: Rect4,
    fill: Rgb,
    tab_background: Rgb,
    alpha: f32,
    scale: f32,
) {
    let alpha = alpha.clamp(0.0, 1.0);
    if alpha <= 0.0 {
        return;
    }
    let painted = crate::color::over(tab_background, fill, f64::from(alpha), false);
    let radius = (badge.3 * 0.35).min(6.0 * scale.max(0.5));
    rounded_fill(quads, badge, radius, (true, true), (painted, 1.0), None);
}

/// Where a tab's `kind` activity marker draws: a box of [`marker_side`]
/// device pixels whose right edge leaves the lane's gap before the title text
/// at `label_left`, centred on the title line. `None` when the box would not
/// lie wholly inside the tab, so the painter never needs to work the
/// condition out again from title geometry.
pub(crate) fn activity_marker_rect(
    segment: Rect4,
    title: Rect4,
    label_left: f32,
    kind: crate::TabActivity,
    scale: f32,
) -> Option<Rect4> {
    let size = marker_side(kind, scale);
    let x = (label_left - activity_lane(kind, scale)).round();
    let y = (title.1 + title.3 * 0.5 - size * 0.5).round();
    let inside = x >= segment.0 - 0.5 && x + size <= segment.0 + segment.2 + 0.5;
    inside.then_some((x, y, size, size))
}

/// Coverage of a bell `side` pixels square, row by row, 0..=255: a round
/// dome whose sides flare out to a lip wider than the dome, one empty row,
/// and a clapper centred under the lip. Drawn rather than shaped, for the
/// gear's reasons. The dome is supersampled 4x4; the lip, the gap and the
/// clapper are whole device rows and the clapper whole columns, so at 1x
/// (11 px) the gap stays empty and the clapper solid instead of blurring
/// into the lip below the marker's contrast floor.
pub(crate) fn bell_mask(side: u32) -> Vec<u8> {
    const SAMPLES: u32 = 4;
    let s = side as f32;
    let unit = s / BELL_MARKER;
    let clapper_h = ((1.5 * unit).round() as u32).max(1);
    let gap = (unit.floor() as u32).max(1);
    let lip_h = (unit.round() as u32).max(1);
    let body_h = side.saturating_sub(clapper_h + gap + lip_h);
    // The clapper keeps the box's parity, so it is centred on whole pixels.
    let mut clapper_w = ((2.0 * unit).round() as u32).clamp(1, side);
    if (side - clapper_w) % 2 == 1 {
        clapper_w += 1;
    }
    let clapper_left = (side - clapper_w) / 2;
    let centre = s * 0.5;
    // From 2x the clapper's foot is round; below that it stays whole pixels.
    let clapper_radius = clapper_w as f32 * 0.5;
    let foot = (side >= 20).then_some(s - clapper_radius);
    let in_clapper = |x: f32, y: f32| {
        (x - centre).abs() <= clapper_radius
            && foot.is_none_or(|foot| y <= foot || (x - centre).hypot(y - foot) <= clapper_radius)
    };
    let (dome, flare, body) = (0.3 * s, 0.45 * s, body_h as f32);
    let half_width = |y: f32| {
        if y <= dome {
            (dome * dome - (dome - y) * (dome - y)).max(0.0).sqrt()
        } else {
            let t = ((y - dome) / (body - dome).max(1e-3)).clamp(0.0, 1.0);
            dome + (flare - dome) * t * t
        }
    };
    let coverage = |px: u32, py: u32, inside: &dyn Fn(f32, f32) -> bool| {
        let mut hits = 0;
        for sy in 0..SAMPLES {
            for sx in 0..SAMPLES {
                let x = px as f32 + (sx as f32 + 0.5) / SAMPLES as f32;
                let y = py as f32 + (sy as f32 + 0.5) / SAMPLES as f32;
                hits += u32::from(inside(x, y));
            }
        }
        (hits * 255 / (SAMPLES * SAMPLES)) as u8
    };
    let mut mask = Vec::with_capacity((side * side) as usize);
    for py in 0..side {
        for px in 0..side {
            mask.push(if py < body_h {
                coverage(px, py, &|x, y| (x - centre).abs() <= half_width(y))
            } else if py < body_h + lip_h {
                255
            } else if py < body_h + lip_h + gap
                || !(clapper_left..clapper_left + clapper_w).contains(&px)
            {
                0
            } else {
                coverage(px, py, &in_clapper)
            });
        }
    }
    mask
}

/// A bell's coverage for one side length, kept between frames.
#[derive(Default)]
pub(crate) struct BellMask {
    side: u32,
    mask: Vec<u8>,
}

impl BellMask {
    fn get(&mut self, side: u32) -> &[u8] {
        if self.side != side || self.mask.is_empty() {
            self.mask = bell_mask(side);
            self.side = side;
        }
        &self.mask
    }
}

/// `mask`, `side` pixels square, in `ink` with its top-left at `(left,
/// top)`, as one quad per run of equal coverage.
fn push_coverage(
    quads: &mut Vec<QuadInstance>,
    (left, top): (f32, f32),
    side: u32,
    mask: &[u8],
    ink: Rgb,
) {
    for (row, line) in mask.chunks(side.max(1) as usize).enumerate() {
        let mut start = 0;
        while start < line.len() {
            let coverage = line[start];
            let mut end = start + 1;
            while end < line.len() && line[end] == coverage {
                end += 1;
            }
            if coverage > 0 {
                quads.push(rect(
                    left + start as f32,
                    top + row as f32,
                    (end - start) as f32,
                    1.0,
                    ink,
                    f32::from(coverage) / 255.0,
                ));
            }
            start = end;
        }
    }
}

/// A tab's activity marker, told apart by shape as well as colour: a filled
/// disc for new output, a ring once the output stopped and a bell when the
/// bell rang. The ring's hole is filled with `tab_bg`, the flat full-height
/// fill behind the marker, so it is exact.
pub(crate) fn activity_marker_quads(
    quads: &mut Vec<QuadInstance>,
    kind: crate::TabActivity,
    marker: Rect4,
    scale: f32,
    (ink, tab_bg): (Rgb, Rgb),
    bell: &mut BellMask,
) {
    use crate::TabActivity;
    let (x, y, w, h) = marker;
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    match kind {
        TabActivity::Normal => {}
        TabActivity::Output => {
            rounded_fill(quads, marker, w * 0.5, (true, true), (ink, 1.0), None);
        }
        TabActivity::Silent => {
            rounded_fill(quads, marker, w * 0.5, (true, true), (ink, 1.0), None);
            let stroke = (2.0 * scale).round().max(1.0);
            let hole = (x + stroke, y + stroke, w - stroke * 2.0, h - stroke * 2.0);
            rounded_fill(quads, hole, hole.2 * 0.5, (true, true), (tab_bg, 1.0), None);
        }
        TabActivity::Bell => {
            let side = w.min(h).round().max(1.0) as u32;
            push_coverage(quads, (x.round(), y.round()), side, bell.get(side), ink);
        }
    }
}

/// Anchor to the actual control while keeping tooltips outside the header.
/// The GNOME header's `+` leads the strip, so its tooltip hangs under it
/// rather than at the far end where every other strip keeps `+`. A control
/// the UI names (`tooltip_anchor`) anchors it instead.
pub(crate) fn tooltip_anchor(bar: &TabBar) -> Rect4 {
    if let Some(anchor) = bar.tooltip_anchor {
        return anchor;
    }
    if bar.in_titlebar && !bar.linux_header {
        if bar.hovered_new_tab && !bar.pressed_new_tab {
            return bar.new_tab;
        }
        if bar.hovered_new_tab_menu && !bar.pressed_new_tab_menu {
            return bar.new_tab_menu;
        }
    }
    if bar.hovered_settings && !bar.pressed_settings && bar.settings.2 > 0.0 {
        return (bar.settings.0, bar.band.1, bar.settings.2, bar.band.3);
    }
    if bar.linux_header && bar.hovered_new_tab && !bar.pressed_new_tab && bar.new_tab.2 > 0.0 {
        return (bar.new_tab.0, bar.band.1, bar.new_tab.2, bar.band.3);
    }
    if bar.linux_header
        && bar.hovered_linux_new_tab_split_menu
        && !bar.pressed_linux_new_tab_split_menu
        && bar.linux_new_tab_split_menu.2 > 0.0
    {
        return (
            bar.linux_new_tab_split_menu.0,
            bar.band.1,
            bar.linux_new_tab_split_menu.2,
            bar.band.3,
        );
    }
    if bar.hovered_search && !bar.pressed_search && bar.search.2 > 0.0 {
        return (bar.search.0, bar.band.1, bar.search.2, bar.band.3);
    }
    bar.window_controls
        .iter()
        .find(|b| b.hovered && !b.pressed)
        .map_or(bar.band, |b| (b.rect.0, bar.band.1, b.rect.2, bar.band.3))
}

/// Keep a tooltip inside the window, below top chrome or above bottom chrome.
pub(crate) fn tooltip_rect(
    band: Rect4,
    surface: (f32, f32),
    text: (f32, f32),
    scale: f32,
) -> Rect4 {
    let w = (text.0 + 16.0 * scale).min(surface.0);
    let h = (text.1 + 8.0 * scale).min(surface.1);
    let x = (band.0 + band.2 - w - 8.0 * scale).clamp(0.0, (surface.0 - w).max(0.0));
    let (below, _) = tooltip_side(band, surface, scale);
    let y = if below {
        band.1 + band.3 + 4.0 * scale
    } else {
        band.1 - h - 4.0 * scale
    };
    (x, y.clamp(0.0, (surface.1 - h).max(0.0)), w, h)
}

/// The side of `anchor` a tooltip goes on, the one with more room in the
/// window (below on a tie), and the height it has there.
pub(crate) fn tooltip_side(anchor: Rect4, surface: (f32, f32), scale: f32) -> (bool, f32) {
    let gap = 4.0 * scale;
    let below = surface.1 - (anchor.1 + anchor.3) - gap;
    let above = anchor.1 - gap;
    if below >= above {
        (true, below)
    } else {
        (false, above)
    }
}

/// The most lines of `line_height` a tooltip hung from `anchor` shows: what
/// fits on the side [`tooltip_rect`] puts it, the one with more room, so it
/// never leaves the window or covers the control it names. At least one.
/// The renderer wraps it at the window's width, less its padding, first, so
/// this cap is the last resort of a text the window cannot hold.
pub(crate) fn tooltip_max_lines(
    anchor: Rect4,
    surface: (f32, f32),
    line_height: f32,
    scale: f32,
) -> usize {
    let (_, room) = tooltip_side(anchor, surface, scale);
    ((room - 8.0 * scale) / line_height.max(1.0))
        .floor()
        .max(1.0) as usize
}

/// Shape `text` into `buffer`, wrapped at the width it is given, in at most
/// `max_lines` lines. A longer text keeps what its first lines hold, cut
/// between graphemes, and ends with an ellipsis, preserving an optional
/// trailing shortcut `suffix` when present at the end of `text`.
pub(crate) fn shape_tooltip<'a>(
    font_system: &mut glyphon::FontSystem,
    buffer: &mut glyphon::Buffer,
    text: &str,
    suffix: Option<&str>,
    attrs: &glyphon::Attrs<'a>,
    emoji_family: Option<&'a str>,
    max_lines: usize,
) {
    use unicode_segmentation::UnicodeSegmentation;
    let max_lines = max_lines.max(1);
    let mut shape = |buffer: &mut glyphon::Buffer, text: &str| {
        crate::fonts::set_chrome_text(buffer, text, attrs, emoji_family);
        buffer.shape_until_scroll(font_system, false);
        buffer.layout_runs().count()
    };
    if shape(buffer, text) <= max_lines {
        return;
    }
    let suffix = suffix
        .filter(|s| !s.is_empty() && text.ends_with(s))
        .unwrap_or("");
    let body = &text[..text.len() - suffix.len()];
    // Where the last line that fits ends, within the non-suffix body.
    let mut end = buffer
        .layout_runs()
        .nth(max_lines - 1)
        .filter(|run| run.line_i == 0)
        .and_then(|run| run.glyphs.iter().map(|glyph| glyph.end).max())
        .unwrap_or(0)
        .min(body.len());
    while !body.is_char_boundary(end) {
        end -= 1;
    }
    let full_kept = body[..end].trim_end();
    if shape(buffer, &format!("{full_kept}\u{2026}{suffix}")) <= max_lines {
        return;
    }
    let starts: Vec<usize> = full_kept.grapheme_indices(true).map(|(i, _)| i).collect();
    let (mut lo, mut hi, mut best) = (0usize, starts.len(), None);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let candidate = format!("{}\u{2026}{suffix}", full_kept[..starts[mid]].trim_end());
        if shape(buffer, &candidate) <= max_lines {
            best = Some(mid);
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    if let Some(best) = best {
        let candidate = format!("{}\u{2026}{suffix}", full_kept[..starts[best]].trim_end());
        shape(buffer, &candidate);
        return;
    }
    if !suffix.is_empty() && shape(buffer, suffix.trim_start()) <= max_lines {
        return;
    }
    shape(buffer, "\u{2026}");
}

pub(crate) fn tab_label_origin(lane: Rect4, label: &str, cell: (f32, f32)) -> (f32, f32) {
    crate::geometry::centered_text_origin(
        lane,
        (display_width(label) as f32 * cell.0.max(1.0), cell.1),
    )
}

/// Where an overflow scroll arrow's glyph draws in its button. Down a side
/// bar it is centred in its row. Across a top or bottom bar it keeps a 4 px
/// lead from the button's edge and shares the tab titles' text line: the
/// button spans the segments' band, so centring one line of tab text in it
/// lands where `tab_label_origin` puts the titles at any bar height.
pub(crate) fn scroll_arrow_origin(
    button: Rect4,
    vertical: bool,
    glyph_width: f32,
    line_height: f32,
) -> (f32, f32) {
    let (left, top) = crate::geometry::centered_text_origin(button, (glyph_width, line_height));
    if vertical {
        (left, top)
    } else {
        (button.0 + 4.0, top)
    }
}

/// Rounded silhouettes in the existing ordered quad layer. Only the corner
/// bands need slicing; the terminal-facing edge remains square and flush.
pub(crate) fn rounded_fill(
    quads: &mut Vec<QuadInstance>,
    bounds: Rect4,
    radius: f32,
    corners: (bool, bool),
    fill: (Rgb, f32),
    accent: Option<(Rgb, f32, bool)>,
) {
    let (x, y, w, h) = bounds;
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let radius = radius.clamp(0.0, (w * 0.5).min(h * 0.5));
    let rows = radius.ceil().max(1.0) as usize;
    let band = radius / rows as f32;
    let stripe = |q: &mut Vec<QuadInstance>, bx, by, bw, bh| {
        q.push(rect(bx, by, bw, bh, fill.0, fill.1));
        if let Some((color, thickness, bottom)) = accent {
            let a = if bottom {
                (y + h - thickness).max(by)
            } else {
                by
            };
            let b = if bottom {
                by + bh
            } else {
                (y + thickness).min(by + bh)
            };
            if b > a {
                q.push(rect(bx, a, bw, b - a, color, 1.0));
            }
        }
    };
    let top = if corners.0 { radius } else { 0.0 };
    let bottom = if corners.1 { radius } else { 0.0 };
    stripe(quads, x, y + top, w, h - top - bottom);
    for i in 0..rows {
        let dy = i as f32 * band;
        let d = radius - dy - band * 0.5;
        let inset = radius - (radius * radius - d * d).max(0.0).sqrt();
        if corners.0 {
            stripe(quads, x + inset, y + dy, w - inset * 2.0, band);
        }
        if corners.1 {
            stripe(quads, x + inset, y + h - dy - band, w - inset * 2.0, band);
        }
    }
}

/// What a tab's title sits on: the terminal's colour on the active tab, the
/// strip's hover fill on a hovered horizontal tab, the strip otherwise. The
/// painter fills with it and resolves the tab's text against it.
pub(crate) fn tab_title_background(
    active: bool,
    hovered: bool,
    vertical: bool,
    active_bg: Rgb,
    strip: Rgb,
    foreground: Rgb,
) -> Rgb {
    if active {
        active_bg
    } else if hovered && !vertical {
        crate::chrome::strip_hover(strip, foreground, false)
    } else {
        strip
    }
}

/// Whether a horizontal tab paints as the active tab and as the hovered
/// one. The GNOME header's lone title is neither: it sits on the header.
pub(crate) fn tab_paint_state(bar: &TabBar, tab: &crate::TabSeg) -> (bool, bool) {
    if bar.lone_title {
        (false, false)
    } else {
        (tab.active, bar.hovered_tab_idx == Some(tab.idx))
    }
}

/// The least contrast the GNOME header's bottom hairline keeps against the
/// header above it and the terminal below it: the tab dividers' 1.5:1, so it
/// reads as an edge without competing with the tabs.
pub(crate) const HEADER_HAIRLINE_CONTRAST: f64 = 1.5;

/// The hairline under the GNOME header: the foreground faintly over the
/// header, resolved to [`HEADER_HAIRLINE_CONTRAST`] against both the header
/// and `canvas`, the terminal's own colour. Without it a dark header and a
/// dark terminal read as one band, and the top padding as a cramped gap.
pub(crate) fn header_hairline(strip: Rgb, canvas: Rgb, foreground: Rgb) -> Rgb {
    crate::color::with_min_contrast_on_both(
        crate::color::over(strip, foreground, 0.10, false),
        strip,
        canvas,
        HEADER_HAIRLINE_CONTRAST,
        false,
    )
}

/// Whether `bar`'s active and hovered tabs paint as pills inset in the
/// strip: a macOS title bar strip or a GNOME header with tabs. Their hit
/// rects still span the whole band; only the paint floats, so the tabs'
/// edges never line up with the vertical pane splits below the strip.
pub(crate) fn inset_pill_tabs(bar: &TabBar) -> bool {
    bar.in_titlebar && !bar.lone_title
}

/// Gap between a pill and the band's top and bottom edges at 1x.
const TAB_PILL_V_PAD: f32 = 4.0;
/// Gap between a pill and its tab's leading and trailing edges at 1x.
const TAB_PILL_H_PAD: f32 = 3.0;
/// Corner radius of a pill, and of the strip's other rounded fills, at 1x.
const TAB_PILL_RADIUS: f32 = 6.0;
/// Smallest side a pill shrinks to on a tiny tab, at 1x.
const TAB_PILL_MIN: f32 = 4.0;

/// The pill a title bar tab paints inside its hit rect `tab`: inset
/// [`TAB_PILL_V_PAD`] from the band's top and bottom and [`TAB_PILL_H_PAD`]
/// from the tab's sides, in whole device pixels. The insets shrink on a tiny
/// tab so the pill keeps at least [`TAB_PILL_MIN`] points per side. The
/// insets are symmetric, so the pill shares the tab's centre and the title
/// and close glyph centred in the tab stay centred in it.
pub(crate) fn tab_pill_rect(tab: Rect4, scale: f32) -> Rect4 {
    let (x, y, w, h) = tab;
    let min = TAB_PILL_MIN * scale;
    let v = (TAB_PILL_V_PAD * scale)
        .round()
        .min(((h - min) * 0.5).max(0.0).floor());
    let hp = (TAB_PILL_H_PAD * scale)
        .round()
        .min(((w - min) * 0.5).max(0.0).floor());
    (x + hp, y + v, w - hp * 2.0, h - v * 2.0)
}

/// The active pill's accent: a bar `2` device pixels per point thick on the
/// pill's terminal-facing edge, inset from that edge by the same amount and
/// from its sides by the corner radius, so it stays on the pill's straight
/// run and never reaches the strip's edge. `None` on a pill too small for it.
pub(crate) fn tab_pill_accent_rect(pill: Rect4, scale: f32, bottom_strip: bool) -> Option<Rect4> {
    let (x, y, w, h) = pill;
    let thickness = (2.0 * scale).round().max(1.0);
    let inset = (2.0 * scale).round();
    let radius = (TAB_PILL_RADIUS * scale).min(w * 0.5).min(h * 0.5);
    let width = w - radius * 2.0;
    if width < thickness || h < thickness + inset * 2.0 {
        return None;
    }
    let top = if bottom_strip {
        y + inset
    } else {
        y + h - inset - thickness
    };
    Some((x + radius, top, width, thickness))
}

/// Vertical span `(top, height)` inside an inset titlebar pill that stays clear
/// of the inner accent bar by at least one point (`gap`).
pub(crate) fn tab_pill_text_span(
    band_y: f32,
    band_height: f32,
    scale: f32,
    bottom_strip: bool,
) -> (f32, f32) {
    let pill = tab_pill_rect(
        (
            0.0,
            band_y,
            (TAB_PILL_RADIUS * 2.0 + 16.0) * scale,
            band_height,
        ),
        scale,
    );
    let gap = scale.round().max(1.0);
    let accent_room = match tab_pill_accent_rect(pill, scale, bottom_strip) {
        Some(accent) => {
            let room = if bottom_strip {
                accent.1 + accent.3 - pill.1
            } else {
                pill.1 + pill.3 - accent.1
            };
            room.max(0.0) + gap
        }
        None => 0.0,
    };
    let clear_top = if bottom_strip {
        pill.1 + accent_room
    } else {
        pill.1
    };
    (clear_top, (pill.3 - accent_room).max(1.0))
}

/// Fit titlebar tab text into the band, or into the pill's clear text span when
/// `inset_pills` paints an inner accent inside the pill so enlarged text
/// stays clear of the accent.
pub fn titlebar_tab_text_scale(
    band_height: f32,
    line_height: f32,
    scale: f32,
    inset_pills: bool,
) -> f32 {
    if inset_pills {
        tab_text_scale(
            tab_pill_text_span(0.0, band_height, scale, false).1,
            line_height,
        )
    } else {
        tab_text_scale(band_height, line_height)
    }
}

/// Vertical lane for a titlebar pill label: keeps `title_rect` unchanged when
/// centering `line_height` already clears the inner accent, and shifts it just
/// enough otherwise so titles never cross the accent.
pub(crate) fn tab_pill_title_lane(
    title_rect: Rect4,
    scale: f32,
    bottom_strip: bool,
    line_height: f32,
) -> Rect4 {
    let (clear_top, clear_h) = tab_pill_text_span(title_rect.1, title_rect.3, scale, bottom_strip);
    let centered_top = title_rect.1 + ((title_rect.3 - line_height) * 0.5).max(0.0);
    let max_top = (clear_top + clear_h - line_height).max(clear_top);
    let clamped_top = centered_top.clamp(clear_top, max_top);
    if (clamped_top - centered_top).abs() < 1e-3 {
        return title_rect;
    }
    (
        title_rect.0,
        clamped_top,
        title_rect.2,
        line_height.min(clear_h),
    )
}

/// The hover chip behind a tab's close glyph in its `close` rect. It keeps
/// 5 px off the rect's edges, and on a pill tab at least one point inside
/// the pill too, so the chip never pokes past the pill's top, bottom or end.
/// A pill's chip also stays above the span the active tab's accent takes,
/// square and centred on the glyph, so hovering the close button never cuts
/// the accent.
pub(crate) fn close_hover_rect(close: Rect4, pill: bool, scale: f32) -> Rect4 {
    let (x, y, w, h) = close;
    if !pill {
        return (x + 5.0, y + 5.0, (w - 10.0).max(0.0), (h - 10.0).max(0.0));
    }
    let inset = 5.0_f32.max((TAB_PILL_V_PAD * scale).round() + scale.round().max(1.0));
    let (clear_top, clear_h) = tab_pill_text_span(y, h, scale, false);
    let (cx, cy) = (x + w * 0.5, y + h * 0.5);
    let half = ((w - inset * 2.0) * 0.5)
        .min((h - inset * 2.0) * 0.5)
        .min(clear_top + clear_h - cy)
        .max(0.0);
    (cx - half, cy - half, half * 2.0, half * 2.0)
}

/// The hairline's spans along the bottom of the header `band`, one device
/// pixel per point thick: the full width, less the active tab, which joins
/// the terminal below it. A lone title is no tab, so the line runs under it,
/// and a title bar strip's pill tabs float above it, so it runs under them.
pub(crate) fn header_hairline_rects(bar: &TabBar, band: Rect4, scale: f32) -> Vec<Rect4> {
    let (x, y, w, h) = band;
    let thickness = scale.round().max(1.0).min(h);
    let top = y + h - thickness;
    let mut rects = Vec::new();
    if bar.header_height > 0.0 && bar.header_height < h {
        rects.push((x, y + bar.header_height - thickness, w, thickness));
    }
    if inset_pill_tabs(bar) {
        rects.push((x, top, w, thickness));
        return rects;
    }
    let gap = bar
        .segments
        .iter()
        .find(|tab| tab_paint_state(bar, tab).0)
        .map(|tab| (tab.rect.0.max(x), (tab.rect.0 + tab.rect.2).min(x + w)))
        .filter(|(start, end)| end > start);
    match gap {
        Some((start, end)) => rects.extend(
            [(x, start), (end, x + w)]
                .into_iter()
                .filter(|(left, right)| right > left)
                .map(|(left, right)| (left, top, right - left, thickness)),
        ),
        None => rects.push((x, top, w, thickness)),
    }
    rects
}

/// The fills behind the new-tab controls at rest. A plain strip's `▾` sits
/// just left of `+`, and one fill spans the pair so no strip shows between
/// them. The GNOME header's `+` leads the strip with `≡` at its far end, so
/// each gets its own fill rather than a span across the tabs between them.
pub(crate) fn new_tab_control_fills(plus: Rect4, menu: Rect4) -> Vec<Rect4> {
    if menu.2 <= 0.0 {
        return vec![plus];
    }
    if menu.0 <= plus.0 {
        return vec![(menu.0, plus.1, plus.0 + plus.2 - menu.0, plus.3)];
    }
    vec![plus, menu]
}

pub(crate) struct HorizontalTabQuads {
    pub chrome: Vec<QuadInstance>,
    /// Translucent tab backgrounds, including their opaque accent line.
    /// Use the terminal's replacing base layer unless a wallpaper is present.
    pub surface: Vec<QuadInstance>,
    /// The hairline between a header or title bar strip and the terminal.
    /// Painted after the strip's own buttons, whose fills span the band, so
    /// none of them breaks the line.
    pub separator: Vec<QuadInstance>,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn horizontal_tab_quads(
    bar: &TabBar,
    band: Rect4,
    theme: &kettle_config::Theme,
    background: (Rgb, f32),
    chrome: Rgb,
    accent: Rgb,
    pos: TabBarPos,
    scale: f32,
) -> HorizontalTabQuads {
    let mut quads = Vec::new();
    let bounds = band;
    let mut band = if bar.linux_rounded_top_corners && pos == TabBarPos::Top {
        let mut rounded = Vec::new();
        rounded_fill(
            &mut rounded,
            bounds,
            12.0 * scale,
            (true, false),
            (chrome, 1.0),
            None,
        );
        rounded
    } else {
        vec![rect(band.0, band.1, band.2, band.3, chrome, 1.0)]
    };
    let mut surface = Vec::new();
    let bottom = pos == TabBarPos::Bottom;
    let pills = inset_pill_tabs(bar);
    let hover = tab_title_background(false, true, false, background.0, chrome, theme.foreground);
    let divider = crate::chrome::tab_detail(chrome, theme.foreground, false);
    for (i, tab) in bar.segments.iter().enumerate() {
        let (active, hovered) = tab_paint_state(bar, tab);
        if active || hovered {
            let start = quads.len();
            let fill = if active { background } else { (hover, 1.0) };
            if pills {
                let pill = tab_pill_rect(tab.rect, scale);
                rounded_fill(
                    &mut quads,
                    pill,
                    TAB_PILL_RADIUS * scale,
                    (true, true),
                    fill,
                    None,
                );
                if active && let Some((x, y, w, h)) = tab_pill_accent_rect(pill, scale, bottom) {
                    quads.push(rect(x, y, w, h, accent, 1.0));
                }
            } else {
                rounded_fill(
                    &mut quads,
                    tab.rect,
                    TAB_PILL_RADIUS * scale,
                    (!bottom, bottom),
                    fill,
                    active.then_some((accent, (3.0 * scale).round(), bottom)),
                );
            }
            if active && background.1 < 1.0 {
                // Cut with the actual surface slices so the rounded corners'
                // outside stays chrome without painting beneath the tab.
                for quad in quads.drain(start..) {
                    crate::quad::exclude_rect(
                        &mut band,
                        (quad.pos[0], quad.pos[1], quad.size[0], quad.size[1]),
                    );
                    surface.push(quad);
                }
            }
        }
        if !active
            && !hovered
            && let Some(next) = bar.segments.get(i + 1)
            && tab_paint_state(bar, next) == (false, false)
            && (tab.rect.0 + tab.rect.2 - next.rect.0).abs() < 1.0
        {
            let (x, y, w, h) = tab.rect;
            // Between pills the divider spans the pill interior rather than
            // the band, so it lines up with the pills on either side.
            let inset = if pills {
                tab_pill_rect(tab.rect, scale).1 - y + (3.0 * scale).round()
            } else {
                6.0
            };
            quads.push(rect(
                x + w - 1.0,
                y + inset,
                1.0,
                (h - inset * 2.0).max(0.0),
                divider,
                1.0,
            ));
        }
    }
    band.extend(quads);
    let mut separator = Vec::new();
    if bar.linux_header || pills {
        let line = header_hairline(chrome, background.0, theme.foreground);
        for (x, y, w, h) in header_hairline_rects(bar, bounds, scale) {
            separator.push(rect(x, y, w, h, line, 1.0));
        }
    }
    HorizontalTabQuads {
        chrome: band,
        surface,
        separator,
    }
}

/// Side of the Settings gear's ink box at 1x, in pixels.
const GEAR_SIDE: f32 = 14.0;

/// Coverage of a gear `side` pixels square, row by row, 0..=255. Drawn
/// rather than shaped: U+2699 can fall back to a colour emoji and its weight
/// depends on the installed fonts. A ring of eight square teeth around a
/// hole; the ring is wide enough at 1x to hold fully covered pixels.
pub(crate) fn gear_mask(side: u32) -> Vec<u8> {
    const SAMPLES: u32 = 4;
    let s = side as f32;
    let (outer, body, hole, half_tooth) = (0.48 * s, 0.32 * s, 0.19 * s, 0.105 * s);
    let centre = s * 0.5;
    let inside = |x: f32, y: f32| {
        let (dx, dy) = (x - centre, y - centre);
        let r = dx.hypot(dy);
        if r < hole || r > outer {
            return false;
        }
        if r <= body {
            return true;
        }
        // Distance from the nearest tooth's centre line, at 0, 45, 90... deg.
        let step = std::f32::consts::FRAC_PI_4;
        let angle = dy.atan2(dx);
        let off = angle - (angle / step).round() * step;
        r * off.sin().abs() <= half_tooth
    };
    let mut mask = Vec::with_capacity((side * side) as usize);
    for py in 0..side {
        for px in 0..side {
            let mut hits = 0;
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let x = px as f32 + (sx as f32 + 0.5) / SAMPLES as f32;
                    let y = py as f32 + (sy as f32 + 0.5) / SAMPLES as f32;
                    hits += u32::from(inside(x, y));
                }
            }
            mask.push((hits * 255 / (SAMPLES * SAMPLES)) as u8);
        }
    }
    mask
}

/// A gear's coverage for one side length, kept between frames.
#[derive(Default)]
pub(crate) struct GearMask {
    side: u32,
    mask: Vec<u8>,
}

impl GearMask {
    fn get(&mut self, side: u32) -> &[u8] {
        if self.side != side || self.mask.is_empty() {
            self.mask = gear_mask(side);
            self.side = side;
        }
        &self.mask
    }
}

/// The Settings gear in `ink`, centred in `button` and snapped to whole
/// pixels, as one quad per run of equal coverage. Nothing for a zero rect.
pub(crate) fn push_settings_gear(
    quads: &mut Vec<QuadInstance>,
    button: Rect4,
    ink: Rgb,
    scale: f32,
    cache: &mut GearMask,
) {
    let (x, y, w, h) = button;
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    // An even side keeps the centre on a pixel corner, so the four
    // axis-aligned teeth cover whole pixels.
    let side = ((GEAR_SIDE * scale.max(0.5)).min(w.min(h) - 4.0) * 0.5).floor() * 2.0;
    if side < 8.0 {
        return;
    }
    let left = (x + (w - side) * 0.5).round();
    let top = (y + (h - side) * 0.5).round();
    let n = side as u32;
    push_coverage(quads, (left, top), n, cache.get(n), ink);
}

/// Whether the strip's menu button is the GNOME header's main menu, which
/// is drawn as GNOME's `open-menu` icon rather than shaped as the `▾` glyph.
/// Its tooltip and screen-reader name follow the same test.
pub(crate) fn main_menu_icon(bar: &TabBar) -> bool {
    bar.linux_header && bar.new_tab_menu.2 > 0.0 && bar.new_tab_menu.3 > 0.0
}

/// One of the GNOME header's flat icon buttons as the painter draws it.
pub(crate) struct HeaderIconButton {
    pub icon: crate::header_icons::HeaderIcon,
    pub rect: Rect4,
    pub hovered: bool,
    pub pressed: bool,
    /// Shown toggled on: Find while it is open.
    pub toggled: bool,
}

/// The GNOME header's flat buttons that show a symbolic icon: `+` as
/// `tab-new`, Find as `edit-find` and the main menu as `open-menu`, with
/// each one's state. Buttons the header left out have a zero rect and are
/// skipped.
pub(crate) fn header_icon_buttons(bar: &TabBar) -> impl Iterator<Item = HeaderIconButton> {
    use crate::header_icons::HeaderIcon;
    let button = |icon, rect, hovered, pressed, toggled| HeaderIconButton {
        icon,
        rect,
        hovered,
        pressed,
        toggled,
    };
    [
        button(
            HeaderIcon::TabNew,
            bar.new_tab,
            bar.hovered_new_tab,
            bar.pressed_new_tab,
            false,
        ),
        button(
            HeaderIcon::Find,
            bar.search,
            bar.hovered_search,
            bar.pressed_search,
            bar.search_open,
        ),
        button(
            HeaderIcon::MainMenu,
            bar.new_tab_menu,
            bar.hovered_new_tab_menu,
            bar.pressed_new_tab_menu,
            bar.new_tab_menu_open,
        ),
    ]
    .into_iter()
    .filter(|b| b.rect.2 > 0.0 && b.rect.3 > 0.0)
}

/// The fill behind one of the strip's flat buttons, or `None` at rest: the
/// strip's hover fill under the pointer and a deeper one pressed. A button
/// toggled on (Find while it is open) keeps a fill at rest, `tab_detail`'s
/// 1.5:1, deepening to 1.8:1 under the pointer, as GNOME fills a checked
/// flat button.
/// The hover fill of each overflow arrow the pointer is over, as the
/// strip's other flat buttons have: `(button, fill)`.
pub(crate) fn scroll_arrow_fills(
    bar: &TabBar,
    strip: Rgb,
    fg: Rgb,
) -> impl Iterator<Item = (Rect4, Rgb)> {
    [
        (bar.scroll_left, bar.hovered_scroll_left),
        (bar.scroll_right, bar.hovered_scroll_right),
    ]
    .into_iter()
    .filter(|(button, _)| button.2 > 0.0 && button.3 > 0.0)
    .filter_map(move |(button, hovered)| {
        flat_button_fill(strip, fg, hovered, false, false).map(|fill| (button, fill))
    })
}

pub(crate) fn flat_button_fill(
    strip: Rgb,
    fg: Rgb,
    hovered: bool,
    pressed: bool,
    toggled: bool,
) -> Option<Rgb> {
    match (toggled, hovered) {
        (false, false) => None,
        (false, true) => Some(crate::chrome::strip_hover(strip, fg, pressed)),
        (true, hovered) => Some(crate::chrome::tab_detail(strip, fg, hovered || pressed)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TabActivity;

    #[test]
    fn fixed_titlebar_text_fits_at_large_terminal_zoom() {
        for scale in [1.0, 2.0] {
            for height in [12.0, 28.0, 48.0, 96.0] {
                let line = height * scale;
                let factor = tab_text_scale(28.0 * scale, line);
                assert!(factor > 0.0 && factor <= 1.0);
                assert!(line * factor <= 28.0 * scale);
                assert_eq!(factor, if height <= 28.0 { 1.0 } else { 28.0 / height });
            }
        }
    }

    #[test]
    fn control_glyphs_grow_past_tab_text_but_fit_their_button() {
        for font_size in [10.0_f32, 13.0, 20.0, 40.0] {
            let text = glyphon::Metrics::new(font_size, font_size * 1.25);
            // Square strip buttons, GNOME's header and a 40 px side bar's
            // half-width `▾` and `+`.
            for (width, height) in [
                (20.0_f32, 20.0_f32),
                (28.0, 28.0),
                (46.0, 46.0),
                (20.0, 45.5),
            ] {
                let side = width.min(height);
                for scale in [1.5, 2.0] {
                    let glyph = control_glyph_metrics(text, scale, (width, height));
                    assert!(glyph.font_size >= text.font_size);
                    assert!(glyph.font_size <= (text.font_size * scale).max(text.font_size));
                    assert!(glyph.line_height <= height.max(text.line_height));
                    if text.font_size * scale <= side * 0.9 {
                        assert_eq!(glyph.font_size, text.font_size * scale);
                    } else {
                        assert!(glyph.font_size <= (side * 0.9).max(text.font_size));
                    }
                }
            }
        }
    }

    #[test]
    fn horizontal_single_tab_controls_render_from_shared_geometry() {
        let source = crate::production_source();
        let close = source
            .split_once("if s.close.2 <= 0.0")
            .unwrap()
            .1
            .split_once("let (cx, cy, ccw, cch) = s.close;")
            .unwrap()
            .0;
        assert!(!close.contains("s.active"));
        assert!(!close.contains("hovered_tab_idx"));
    }

    #[test]
    fn horizontal_controls_keep_strip_text_metrics_and_contrast() {
        let source = crate::production_source();
        // The close ×, + and ▾ are small shapes, so they draw larger than tab
        // text (TAB_CLOSE_GLYPH_SCALE, TAB_CONTROL_GLYPH_SCALE).
        for (buffer, metrics) in [
            ("tabbar_buffer", "control_metrics"),
            ("new_tab_arrow_buffer", "control_metrics"),
            ("tab_close_buffer", "close_metrics"),
        ] {
            assert!(source.contains(&format!("self.{buffer}.set_metrics({metrics});")));
            assert!(source.contains(&format!("buffer: &self.{buffer},")));
        }
        for statement in [
            "let plus_fg = self.chrome_colors.tab_text(plus_fg, background, overlay.window_focused);",
            "let arrow_fg = self.chrome_colors.tab_text(arrow_fg, background, overlay.window_focused);",
            "let close_fg = self.chrome_colors.tab_close(close_fg, close_background, close_backing, overlay.window_focused,);",
            "let hint_fg = self.chrome_colors.tab_hint(fg, tab_background, tab_backing);",
        ] {
            assert!(
                source
                    .split_whitespace()
                    .collect::<String>()
                    .contains(&statement.split_whitespace().collect::<String>()),
                "missing contrast resolution: {statement}"
            );
        }
    }

    #[test]
    fn horizontal_single_tab_controls_follow_hover_and_tab_count() {
        for count in [1, 2] {
            for hovered in [false, true] {
                let visible = count > 1 || hovered;
                let content = horizontal_tab_content_layout(
                    (0.0, 0.0, 320.0, 28.0),
                    visible,
                    true,
                    0.0,
                    "shell",
                    Some("Cmd+1"),
                    8.0,
                );
                assert_eq!(
                    content.hint.is_some(),
                    visible,
                    "count={count}, hover={hovered}"
                );
                assert_eq!(content.close.2 > 0.0, visible);
                if !visible {
                    assert_eq!(content.title, (8.0, 0.0, 304.0, 28.0));
                    assert_eq!(
                        tab_label_origin(content.title, "shell", (8.0, 16.0)),
                        (140.0, 6.0)
                    );
                }
            }
        }
    }

    /// The 6.0 render check: hovering a strip's only tab moved its title
    /// about 20 px left as the close button appeared, because the title
    /// re-centred in the narrower lane. The lane is now the same at rest and
    /// on hover, centred on the tab where the resting title always sat, and
    /// clear of the button's slot.
    #[test]
    fn a_lone_tabs_title_holds_still_when_hover_shows_its_close_button() {
        for scale in [1.0, 2.0] {
            let cell = (8.0 * scale, 16.0 * scale);
            for (x, w, h) in [(84.0, 1100.0, 28.0), (0.0, 320.0, 32.0), (10.0, 90.0, 28.0)] {
                let tab = (x * scale, 0.0, w * scale, h * scale);
                for label in [
                    "shell",
                    "~/Repos/kettle/crates/kettle-render/src",
                    "目录窗口",
                ] {
                    for lane in [0.0, activity_lane(crate::TabActivity::Bell, scale)] {
                        let context = format!("scale {scale} tab {tab:?} {label:?} lane {lane}");
                        let rest =
                            hover_close_tab_content_layout(tab, false, true, lane, label, cell.0);
                        let hover =
                            hover_close_tab_content_layout(tab, true, true, lane, label, cell.0);
                        assert_eq!(rest.title, hover.title, "{context}");
                        assert_eq!(
                            tab_label_origin(rest.title, label, cell),
                            tab_label_origin(hover.title, label, cell),
                            "{context}"
                        );
                        assert!(rest.hint.is_none() && hover.hint.is_none(), "{context}");
                        assert_eq!(rest.close.2, 0.0, "{context}: no button at rest");
                        assert_eq!(hover.close.2, tab.3, "{context}: the button on hover");
                        let (lx, _, lw, _) = hover.title;
                        assert!(lw >= 0.0 && lx >= tab.0, "{context}");
                        assert!(
                            lx + lw <= hover.close.0 + 1e-3,
                            "{context}: clear of the button"
                        );
                        if lane == 0.0 {
                            assert!(
                                ((lx + lw * 0.5) - (tab.0 + tab.2 * 0.5)).abs() < 1e-3,
                                "{context}: centred on the tab"
                            );
                            // A resting title that fits sits where it did
                            // before the lane made room for the button.
                            let old = horizontal_tab_content_layout(
                                tab, false, true, 0.0, label, None, cell.0,
                            );
                            if display_width(label) as f32 * cell.0 <= lw {
                                assert_eq!(
                                    tab_label_origin(rest.title, label, cell),
                                    tab_label_origin(old.title, label, cell),
                                    "{context}"
                                );
                            }
                        }
                    }
                }
            }
        }
        // With close buttons off, nothing appears and the lane is the full one.
        let tab = (84.0, 0.0, 1100.0, 28.0);
        let off = hover_close_tab_content_layout(tab, true, false, 0.0, "shell", 8.0);
        assert_eq!(off.close.2, 0.0);
        assert_eq!(
            off.title,
            horizontal_tab_content_layout(tab, false, false, 0.0, "shell", None, 8.0).title
        );
    }

    #[test]
    fn horizontal_content_places_controls_only_when_visible() {
        for width in [24.0, 40.0, 80.0, 160.0, 320.0] {
            for active in [false, true] {
                for hovered in [false, true] {
                    for enabled in [false, true] {
                        let c = horizontal_tab_content_layout(
                            (10.0, 20.0, width, 28.0),
                            active || hovered,
                            enabled,
                            0.0,
                            "shell",
                            Some("Cmd+1"),
                            8.0,
                        );
                        let close = enabled && (active || hovered) && width >= 28.0;
                        assert_eq!(c.close.2 > 0.0, close);
                        assert!(c.title.0 >= 10.0 && c.title.0 + c.title.2 <= 10.0 + width);
                        if close {
                            assert!(c.title.0 + c.title.2 <= c.close.0);
                        }
                        let available = width - 8.0 - if close { 28.0 } else { 8.0 };
                        assert_eq!(c.hint.is_some(), (active || hovered) && available >= 88.0);
                        if let Some(hint) = c.hint {
                            assert!(c.title.0 + c.title.2 + 8.0 <= hint.0);
                            assert_eq!(
                                hint.0 + hint.2,
                                if close { c.close.0 } else { 10.0 + width - 8.0 }
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn horizontal_content_prioritizes_title_and_activity_over_hint() {
        // The marker lane scales with the display: 12 px at 1x, 24 at 2x for
        // the disc and the ring, 15 and 30 for the wider bell.
        assert_eq!(activity_lane(TabActivity::Normal, 2.0), 0.0);
        for (scale, lane, bell) in [
            (1.0_f32, 12.0_f32, 15.0_f32),
            (1.5, 18.0, 23.0),
            (2.0, 24.0, 30.0),
        ] {
            assert_eq!(activity_lane(TabActivity::Silent, scale), lane);
            assert_eq!(activity_lane(TabActivity::Bell, scale), bell);
            for width in [80.0, 160.0, 320.0] {
                let (width, height) = (width * scale, 28.0 * scale);
                let full = horizontal_tab_content_layout(
                    (0.0, 0.0, width, height),
                    true,
                    true,
                    0.0,
                    "shell",
                    None,
                    8.0 * scale,
                );
                let dot = horizontal_tab_content_layout(
                    (0.0, 0.0, width, height),
                    true,
                    true,
                    activity_lane(TabActivity::Output, scale),
                    "a very long title that needs an ellipsis",
                    Some("Cmd+1"),
                    8.0 * scale,
                );
                assert_eq!(dot.title.0, full.title.0 + lane, "scale {scale}");
                assert!(dot.hint.is_none());
                assert_eq!(dot.close, full.close);
            }
        }
    }

    /// The marker box sits in the lane before the title at every scale, for
    /// a plain strip's tab and for a lone titlebar tab whose title lane is
    /// centred on the window. A paint condition worked out again from title
    /// geometry once hid every marker at 2x.
    #[test]
    fn activity_marker_rect_paints_beside_the_title_at_every_scale() {
        for (kind, scale) in [TabActivity::Output, TabActivity::Bell]
            .into_iter()
            .flat_map(|kind| [1.0_f32, 1.5, 2.0].map(|scale| (kind, scale)))
        {
            let cell = (8.0 * scale, 16.0 * scale);
            let size = marker_side(kind, scale);
            assert_eq!(
                size,
                (if kind == TabActivity::Bell { 11.0 } else { 8.0 } * scale).round()
            );
            let height = 28.0 * scale;
            // (segment, centre of a lone titlebar tab's title lane)
            let cases = [
                ((0.0, 0.0, 160.0 * scale, height), None),
                ((78.0 * scale, 0.0, 240.0 * scale, height), None),
                (
                    (78.0 * scale, 0.0, 320.0 * scale, height),
                    Some(300.0 * scale),
                ),
                ((90.0 * scale, 32.0 * scale, 120.0 * scale, height), None),
            ];
            for (segment, centre) in cases {
                for label in ["shell", "a very long title that fills its whole lane"] {
                    let mut content = horizontal_tab_content_layout(
                        segment,
                        true,
                        true,
                        activity_lane(kind, scale),
                        label,
                        Some("Cmd+1"),
                        cell.0,
                    );
                    if let Some(centre) = centre {
                        // The lone-tab centring `centered_title_lane` does.
                        let lane = content.title;
                        let half = (centre - lane.0).min(lane.0 + lane.2 - centre).max(0.0);
                        assert!(half > 0.0, "the centre lies in the lane");
                        content.title = (centre - half, lane.1, half * 2.0, lane.3);
                    }
                    let (label_left, _) = tab_label_origin(content.title, label, cell);
                    let marker =
                        activity_marker_rect(segment, content.title, label_left, kind, scale)
                            .unwrap_or_else(|| {
                                panic!("no {kind:?} at {scale}x for {label:?} in {segment:?}")
                            });
                    let case = format!("{kind:?} {scale}x, {label:?}, {segment:?}: {marker:?}");
                    assert_eq!((marker.2, marker.3), (size, size), "{case}");
                    assert!(marker.0 >= segment.0 - 0.5, "{case}");
                    assert!(marker.0 + marker.2 <= segment.0 + segment.2 + 0.5, "{case}");
                    assert!(
                        marker.0 + marker.2 <= label_left - 4.0 * scale + 0.5,
                        "{case}: touches the title at {label_left}"
                    );
                    assert!(marker.1 >= segment.1 && marker.1 + marker.3 <= segment.1 + segment.3);
                }
            }
            // A tab too narrow for the lane draws no marker outside itself.
            let narrow = (40.0, 0.0, activity_lane(kind, scale) - 1.0, height);
            let content = horizontal_tab_content_layout(
                narrow,
                true,
                true,
                activity_lane(kind, scale),
                "shell",
                None,
                cell.0,
            );
            let (label_left, _) = tab_label_origin(content.title, "shell", cell);
            assert_eq!(
                activity_marker_rect(narrow, content.title, label_left, kind, scale),
                None,
                "{kind:?} {scale}x"
            );
        }
    }

    /// Which device pixels of `marker` are painted `ink`.
    fn marker_grid(kind: TabActivity, scale: f32, ink: Rgb, tab_bg: Rgb) -> Vec<Vec<bool>> {
        let marker = activity_marker_rect(
            (0.0, 0.0, 200.0 * scale, 28.0 * scale),
            (
                8.0 * scale + activity_lane(kind, scale),
                0.0,
                100.0 * scale,
                28.0 * scale,
            ),
            40.0 * scale,
            kind,
            scale,
        )
        .expect("room for a marker");
        let mut quads = vec![rect(0.0, 0.0, 200.0 * scale, 28.0 * scale, tab_bg, 1.0)];
        activity_marker_quads(
            &mut quads,
            kind,
            marker,
            scale,
            (ink, tab_bg),
            &mut BellMask::default(),
        );
        let ink = rect(0.0, 0.0, 1.0, 1.0, ink, 1.0).color;
        (0..marker.3 as usize)
            .map(|row| {
                (0..marker.2 as usize)
                    .map(|col| {
                        sample(
                            &quads,
                            marker.0 + col as f32 + 0.5,
                            marker.1 + row as f32 + 0.5,
                        ) == Some(ink)
                    })
                    .collect()
            })
            .collect()
    }

    /// (left, top, width, height) of the painted pixels.
    fn painted_bounds(grid: &[Vec<bool>]) -> (usize, usize, usize, usize) {
        let rows: Vec<usize> = (0..grid.len())
            .filter(|&r| grid[r].contains(&true))
            .collect();
        let cols: Vec<usize> = (0..grid[0].len())
            .filter(|&c| grid.iter().any(|row| row[c]))
            .collect();
        let (top, bottom) = (rows[0], *rows.last().unwrap());
        let (left, right) = (cols[0], *cols.last().unwrap());
        (left, top, right - left + 1, bottom - top + 1)
    }

    /// Output, Silent and Bell differ by shape, so a reader who cannot tell
    /// the theme's cyan, grey and yellow apart still can tell them apart.
    #[test]
    fn activity_markers_differ_by_shape_not_only_colour() {
        let (ink, tab_bg) = (Rgb::new(0xe0, 0xaf, 0x68), Rgb::new(0x14, 0x15, 0x1d));
        let mut bounds_1x = Vec::new();
        for scale in [1.0_f32, 2.0] {
            let grids: Vec<_> = [TabActivity::Output, TabActivity::Silent, TabActivity::Bell]
                .into_iter()
                .map(|kind| marker_grid(kind, scale, ink, tab_bg))
                .collect();
            let [output, silent, bell] = [&grids[0], &grids[1], &grids[2]];
            let side = output.len();
            assert_eq!(side, (8.0 * scale).round() as usize);
            let c = side / 2;
            assert!(output[c][c], "{scale}x: Output's centre is filled");
            assert!(!silent[c][c], "{scale}x: Silent's centre is the tab");
            assert!(silent[0][c] && silent[c][0], "{scale}x: Silent has a rim");
            // The bell's box is its own size; its lip spans it and an empty
            // row parts the clapper from the lip.
            let bell_side = bell.len();
            assert_eq!(bell_side, (11.0 * scale).round() as usize);
            let width = |row: &Vec<bool>| row.iter().filter(|&&p| p).count();
            let widths: Vec<usize> = bell.iter().map(width).collect();
            // `max_by_key` keeps the last of equals: the lip's bottom row.
            let lip = (0..bell_side).max_by_key(|&r| widths[r]).unwrap();
            assert_eq!(widths[lip], bell_side, "{scale}x: the lip spans the box");
            assert_eq!(
                widths[lip + 1],
                0,
                "{scale}x: a gap under the lip: {bell:?}"
            );
            assert!(
                widths[lip + 1..].iter().any(|&w| w > 0),
                "{scale}x: a clapper: {bell:?}"
            );
            assert_ne!(output, silent);
            assert_ne!(output, bell);
            assert_ne!(silent, bell);
            let none = marker_grid(TabActivity::Normal, scale, ink, tab_bg);
            assert!(none.iter().flatten().all(|&p| !p), "Normal draws nothing");
            let bounds: Vec<_> = grids.iter().map(|g| painted_bounds(g)).collect();
            if scale == 1.0 {
                bounds_1x = bounds;
            } else {
                // The disc and the ring: the bell's antialiased dome has
                // whole pixels of its own at each size.
                for (two, one) in bounds.iter().zip(&bounds_1x).take(2) {
                    assert_eq!(
                        (two.2, two.3),
                        (one.2 * 2, one.3 * 2),
                        "the 2x marker is twice the 1x one"
                    );
                }
                assert_eq!(bounds[2].2, bounds_1x[2].2 * 2, "the bell's lip doubles");
            }
        }
    }

    /// The bell at the sizes it is drawn at (1x, between 1x and 2x, and
    /// 2x): a round dome, its widest row (the lip) low in the box and wider
    /// than anything above it, an empty gap, then a clapper centred under
    /// the lip, all mirror-symmetric. At 1x the lip, the gap and the clapper
    /// are whole pixels, so antialiasing cannot blur the clapper into the
    /// lip. The triangle it replaces fails the dome test, and a filled box
    /// the gap test.
    #[test]
    fn the_bell_mask_has_a_dome_a_lip_a_gap_and_a_clapper_at_every_size() {
        for side in [11_u32, 15, 16, 17, 22] {
            let n = side as usize;
            let mask = bell_mask(side);
            assert_eq!(mask.len(), n * n);
            let rows: Vec<&[u8]> = mask.chunks(n).collect();
            let widths: Vec<f32> = rows
                .iter()
                .map(|row| row.iter().map(|&c| f32::from(c) / 255.0).sum())
                .collect();
            // The last of the widest rows, so a two-row lip counts once.
            let lip = (0..n)
                .max_by(|&a, &b| widths[a].total_cmp(&widths[b]))
                .unwrap();
            let lip_width = widths[lip];
            let case = format!("{side} px: {widths:?}");
            assert!(
                widths[n / 4] >= 0.45 * lip_width,
                "{case}: a round dome is wide a quarter of the way down"
            );
            assert!(
                (lip as f32 + 0.5) / side as f32 >= 2.0 / 3.0,
                "{case}: the lip is in the lower third"
            );
            let first_lip = (0..=lip)
                .rev()
                .take_while(|&r| widths[r] == lip_width)
                .last();
            assert!(
                widths[..first_lip.unwrap()].iter().all(|&w| w < lip_width),
                "{case}: the lip is wider than the dome"
            );
            let gap: Vec<usize> = (lip + 1..n).take_while(|&r| widths[r] == 0.0).collect();
            assert!(!gap.is_empty(), "{case}: an empty row under the lip");
            let clapper: Vec<usize> = (lip + 1 + gap.len()..n).collect();
            assert!(!clapper.is_empty(), "{case}: a clapper under the gap");
            for &r in &clapper {
                let cols: Vec<usize> = (0..n).filter(|&c| rows[r][c] > 0).collect();
                assert!(!cols.is_empty(), "{case}: clapper row {r} is painted");
                let (left, right) = (cols[0], *cols.last().unwrap());
                assert_eq!(left, n - 1 - right, "{case}: the clapper is centred");
                assert!(widths[r] <= 0.5 * lip_width, "{case}: a clapper, not a lip");
            }
            for (r, row) in rows.iter().enumerate() {
                let half = |cells: &[u8]| cells.iter().map(|&c| u32::from(c)).sum::<u32>();
                let (left, right) = (half(&row[..n / 2]), half(&row[n - n / 2..]));
                assert!(
                    left.abs_diff(right) <= 255,
                    "{case}: row {r} is symmetric within a pixel"
                );
            }
            if side == 11 {
                assert!(rows[lip].iter().all(|&c| c == 255), "1x: a solid lip");
                for &r in gap.iter().chain(&clapper) {
                    assert!(
                        rows[r].iter().all(|&c| c == 0 || c == 255),
                        "1x: row {r} is whole pixels: {:?}",
                        rows[r]
                    );
                }
                assert_eq!(gap.len(), 1, "1x: one full gap row");
            }
        }
    }

    #[test]
    fn the_bell_mask_is_kept_per_side_length() {
        let mut cache = BellMask::default();
        assert_eq!(cache.get(11), bell_mask(11).as_slice());
        assert_eq!(cache.get(22), bell_mask(22).as_slice());
        assert_eq!(cache.get(11).len(), 121);
    }

    /// The horizontal painter places and draws markers through the tested
    /// functions, not a threshold of its own.
    #[test]
    fn horizontal_tab_markers_paint_through_the_marker_rect() {
        let source = crate::production_source();
        let block = source
            .split_once("let (centered_left, label_top) = tab_strip::tab_label_origin(")
            .expect("horizontal text pass")
            .1
            .split_once("let close_fg = if hovered {")
            .expect("close glyph colours follow the marker")
            .0;
        assert!(block.contains("tab_strip::activity_marker_rect("));
        assert!(block.contains("tab_strip::activity_marker_quads("));
        // Marker ink is resolved against the tab it sits on.
        assert!(block.contains("chrome::activity_ink(theme, s.activity)"));
        let compact = block.split_whitespace().collect::<String>();
        assert!(compact.contains("self.chrome_colors.tab_marker(ink,tab_background,"));
        for raw in ["theme.palette[3]", "theme.palette[6]", "theme.palette[8]"] {
            assert!(!block.contains(raw), "raw marker ink {raw}");
        }
        assert!(!block.contains(">= 20.0"));
        assert!(!block.contains("centered_left - 10.0"));
    }

    #[test]
    fn horizontal_narrow_activity_lane_stays_before_close() {
        for width in [0.0, 8.0, 24.0, 28.0, 30.0, 40.0] {
            let content = horizontal_tab_content_layout(
                (0.0, 0.0, width, 28.0),
                true,
                true,
                activity_lane(TabActivity::Bell, 1.0),
                "shell",
                Some("Cmd+1"),
                8.0,
            );
            assert!(content.title.2 >= 0.0);
            if content.close.2 > 0.0 {
                assert!(content.title.0 + content.title.2 <= content.close.0);
            }
        }
    }

    #[test]
    fn horizontal_labels_center_and_ellipsize_without_overlapping_controls() {
        for label in [
            "shell",
            "Configuración de la terminal",
            "/home/user/projects/flight-event-line-server-go",
        ] {
            for width in [40.0, 80.0, 160.0, 320.0, 640.0] {
                let content = horizontal_tab_content_layout(
                    (0.0, 0.0, width, 28.0),
                    true,
                    true,
                    0.0,
                    label,
                    Some("Cmd+1"),
                    8.0,
                );
                let fitted =
                    crate::fit_tab_segment_title(label, None, 0, "{title}", content.title.2, 8.0);
                let (x, y) = tab_label_origin(content.title, &fitted, (8.0, 16.0));
                let ink_width = display_width(&fitted) as f32 * 8.0;
                assert!(x >= content.title.0);
                assert!(x + ink_width <= content.title.0 + content.title.2);
                assert_eq!(y, 6.0);
                assert!((x - content.title.0 - (content.title.2 - ink_width) * 0.5).abs() < 0.01);
                if display_width(label) as f32 * 8.0 <= content.title.2 {
                    assert_eq!(fitted, label);
                }
            }
        }
        let fits = horizontal_tab_content_layout(
            (0.0, 0.0, 124.0, 28.0),
            true,
            true,
            0.0,
            "shell",
            Some("Cmd+1"),
            8.0,
        );
        assert_eq!(fits.hint, Some((56.0, 0.0, 40.0, 28.0)));
        let narrow = horizontal_tab_content_layout(
            (0.0, 0.0, 123.5, 28.0),
            true,
            true,
            0.0,
            "shell",
            Some("Cmd+1"),
            8.0,
        );
        assert!(narrow.hint.is_none());
    }

    fn sample(quads: &[QuadInstance], x: f32, y: f32) -> Option<[f32; 4]> {
        quads
            .iter()
            .rev()
            .find(|q| {
                x >= q.pos[0]
                    && x < q.pos[0] + q.size[0]
                    && y >= q.pos[1]
                    && y < q.pos[1] + q.size[1]
            })
            .map(|q| q.color)
    }

    /// The strip's opaque layer as the painter stacks it: the band and its
    /// tabs, then the separator over the strip's buttons.
    fn painted(quads: &HorizontalTabQuads) -> Vec<QuadInstance> {
        quads
            .chrome
            .iter()
            .chain(&quads.separator)
            .copied()
            .collect()
    }

    #[test]
    fn horizontal_translucent_active_surface_matches_terminal_alpha() {
        use kettle_config::{BackgroundType, Config, Theme};

        for name in ["TokyoNight Night", "TokyoNight Day"] {
            let theme = Theme::by_name(name);
            assert_eq!(theme.is_dark(), name == "TokyoNight Night");
            for pos in [TabBarPos::Top, TabBarPos::Bottom] {
                for scale in [1.0, 1.5, 2.0] {
                    let mut bar = TabBar::hidden();
                    let bounds = (78.0 * scale, 20.0, 160.0 * scale, 28.0 * scale);
                    bar.segments.push(crate::TabSeg {
                        idx: 0,
                        rect: bounds,
                        title_rect: bounds,
                        hint: None,
                        close: (0.0, 0.0, 0.0, 0.0),
                        title: String::new(),
                        path: None,
                        active: true,
                        activity: TabActivity::Normal,
                    });
                    for (background_type, opacity, darkness) in [
                        (BackgroundType::Solid, 1.0, 0.5),
                        (BackgroundType::Solid, 0.86, 0.5),
                        (BackgroundType::Transparent, 0.86, 0.5),
                        (BackgroundType::Solid, 0.0, 0.5),
                    ] {
                        let cfg = Config {
                            background_type,
                            background_opacity: opacity,
                            background_darkness: darkness,
                            ..Config::default()
                        };
                        let alpha = crate::composed_bg_alpha(&cfg) as f32;
                        let chrome = theme.palette[8];
                        let band = (0.0, 20.0, 400.0 * scale, 28.0 * scale);
                        let quads = horizontal_tab_quads(
                            &bar,
                            band,
                            &theme,
                            (theme.background, alpha),
                            chrome,
                            theme.accent,
                            pos,
                            scale,
                        );
                        let (x, y, w, h) = bounds;
                        let middle = (x + w * 0.5, y + h * 0.5);
                        let expected = rect(0.0, 0.0, 1.0, 1.0, theme.background, alpha).color;
                        if alpha == 1.0 {
                            assert!(quads.surface.is_empty());
                            assert_eq!(quads.chrome[0].pos, [band.0, band.1]);
                            assert_eq!(quads.chrome[0].size, [band.2, band.3]);
                            assert!(quads.chrome.iter().all(|q| q.color[3] == 1.0));
                            assert_eq!(sample(&quads.chrome, middle.0, middle.1), Some(expected));
                        } else {
                            assert!(sample(&quads.chrome, middle.0, middle.1).is_none());
                            assert_eq!(sample(&quads.surface, middle.0, middle.1), Some(expected));
                            // Every surface pixel has a chrome hole; outside the rounded
                            // silhouette the band still covers the titlebar and strip.
                            for py in y as u32..(y + h) as u32 {
                                for px in 0..band.2 as u32 {
                                    let (px, py) = (px as f32 + 0.5, py as f32 + 0.5);
                                    assert_ne!(
                                        sample(&quads.surface, px, py).is_some(),
                                        sample(&quads.chrome, px, py).is_some(),
                                        "{name}, {pos:?}, alpha={alpha}, scale={scale}, {px},{py}"
                                    );
                                }
                            }
                        }
                        let edge = if pos == TabBarPos::Top {
                            y + 0.5
                        } else {
                            y + h - 0.5
                        };
                        let accent_layer = if alpha == 1.0 {
                            &quads.chrome
                        } else {
                            &quads.surface
                        };
                        assert_eq!(
                            sample(accent_layer, middle.0, edge),
                            Some(rect(0.0, 0.0, 1.0, 1.0, theme.accent, 1.0).color)
                        );
                        assert_eq!(
                            sample(&quads.chrome, x + 0.1, edge),
                            Some(rect(0.0, 0.0, 1.0, 1.0, chrome, 1.0).color)
                        );
                        assert_eq!(
                            sample(&quads.chrome, 10.0, middle.1),
                            Some(rect(0.0, 0.0, 1.0, 1.0, chrome, 1.0).color)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn inactive_tab_separator_contrasts_with_resolved_chrome() {
        use kettle_config::{BackgroundType, ChromeBackground, Config, Theme};

        for name in ["Builtin Dark", "Builtin Light"] {
            let theme = Theme::by_name(name);
            let mut bar = TabBar::hidden();
            for i in 0..3 {
                bar.segments.push(crate::TabSeg {
                    idx: i,
                    rect: (i as f32 * 160.0, 0.0, 160.0, 28.0),
                    title_rect: (i as f32 * 160.0 + 8.0, 0.0, 144.0, 28.0),
                    hint: None,
                    close: (0.0, 0.0, 0.0, 0.0),
                    title: "shell".into(),
                    path: None,
                    active: i == 0,
                    activity: TabActivity::Normal,
                });
            }
            for background_type in [BackgroundType::Solid, BackgroundType::Image] {
                for chrome_background in [
                    ChromeBackground::Theme,
                    ChromeBackground::Black,
                    ChromeBackground::White,
                    ChromeBackground::Auto,
                ] {
                    let cfg = Config {
                        background_type,
                        chrome_background,
                        ..Config::default()
                    };
                    let chrome = crate::resolve_chrome_bg(&cfg, &theme, Some(theme.foreground));
                    for pos in [TabBarPos::Top, TabBarPos::Bottom] {
                        let quads = horizontal_tab_quads(
                            &bar,
                            (0.0, 0.0, 480.0, 28.0),
                            &theme,
                            (theme.background, 1.0),
                            chrome,
                            theme.accent,
                            pos,
                            1.0,
                        );
                        let divider = quads
                            .chrome
                            .iter()
                            .find(|q| q.pos[0] == 319.0 && q.size[0] == 1.0)
                            .expect("separator between the two inactive tabs");
                        let rgb = Rgb::new(
                            (divider.color[0] * 255.0).round() as u8,
                            (divider.color[1] * 255.0).round() as u8,
                            (divider.color[2] * 255.0).round() as u8,
                        );
                        assert!(
                            crate::color::contrast_ratio(rgb, chrome) >= 1.5,
                            "{name}, {background_type:?}, {chrome_background:?}, {pos:?}: invisible separator"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn shortcut_hint_fits_natural_advance_with_narrow_terminal_cells() {
        use crate::{Attrs, Family, FontSystem, Metrics, Shaping, TextBuffer};

        let mut fonts = FontSystem::new();
        for face in kettle_config::font::all() {
            crate::load_bundled_font(&mut fonts, face);
        }
        let metrics = Metrics::new(16.0, 20.0);
        let mut buffer = TextBuffer::new(&mut fonts, metrics);
        let attrs = Attrs::new().family(Family::Name(kettle_config::font::FAMILY));
        buffer.set_text("M", &attrs, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut fonts, false);
        let natural_advance = buffer.layout_runs().next().unwrap().line_w;
        for cell_scale in [0.5, 1.0, 2.0] {
            let terminal_cell_width = natural_advance * cell_scale;
            let text_advance = terminal_cell_width / cell_scale;
            let hint = "Alt+1".to_string();
            let content = horizontal_tab_content_layout(
                (0.0, 0.0, 320.0, 32.0),
                true,
                true,
                activity_lane(TabActivity::Bell, 1.0),
                "shell",
                Some(&hint),
                text_advance,
            );
            let lane = content.hint.expect("a wide tab has room for Alt+1");
            assert!((lane.2 - 5.0 * natural_advance).abs() < 0.001);
            buffer.set_size(Some(lane.2), Some(lane.3));
            buffer.set_text(&hint, &attrs, Shaping::Advanced, None);
            buffer.shape_until_scroll(&mut fonts, false);
            let runs: Vec<_> = buffer.layout_runs().collect();
            assert_eq!(
                runs.len(),
                1,
                "Alt+1 must not wrap at cell-width={cell_scale}"
            );
            assert_eq!(
                runs[0].glyphs.len(),
                5,
                "all hint glyphs must remain visible"
            );
            assert!(runs[0].line_w <= lane.2 + 0.001);
            assert!(content.title.0 + content.title.2 < lane.0);
            assert_eq!(lane.0 + lane.2, content.close.0);
        }
    }

    #[test]
    fn horizontal_active_surface_joins_terminal_and_inactive_has_no_fill() {
        for name in ["Builtin Dark", "Builtin Light"] {
            let theme = kettle_config::Theme::by_name(name);
            for pos in [TabBarPos::Top, TabBarPos::Bottom] {
                let mut bar = TabBar::hidden();
                for i in 0..3 {
                    bar.segments.push(crate::TabSeg {
                        idx: i,
                        rect: (i as f32 * 160.0, 0.0, 160.0, 28.0),
                        title_rect: (8.0, 0.0, 100.0, 28.0),
                        hint: None,
                        close: (0.0, 0.0, 0.0, 0.0),
                        title: "shell".into(),
                        path: None,
                        active: i == 0,
                        activity: TabActivity::Normal,
                    });
                }
                let accent = theme.palette[4];
                let q = horizontal_tab_quads(
                    &bar,
                    (0.0, 0.0, 480.0, 28.0),
                    &theme,
                    (theme.background, 1.0),
                    theme.palette[0],
                    accent,
                    pos,
                    1.0,
                );
                let q = &q.chrome[1..];
                assert_eq!(
                    sample(q, 80.0, 14.0),
                    Some(rect(0.0, 0.0, 1.0, 1.0, theme.background, 1.0).color)
                );
                let edge = if pos == TabBarPos::Top { 0.5 } else { 27.5 };
                assert_eq!(
                    sample(q, 80.0, edge),
                    Some(rect(0.0, 0.0, 1.0, 1.0, accent, 1.0).color)
                );
                assert!(sample(q, 0.1, edge).is_none());
                assert!(sample(q, 0.1, 28.0 - edge).is_some());
                assert!(sample(q, 240.0, 14.0).is_none());
                assert!(sample(q, 159.5, 14.0).is_some());
                assert!(sample(q, 319.5, 14.0).is_some());
                bar.hovered_tab_idx = Some(1);
                let hover = horizontal_tab_quads(
                    &bar,
                    (0.0, 0.0, 480.0, 28.0),
                    &theme,
                    (theme.background, 1.0),
                    theme.palette[0],
                    accent,
                    pos,
                    1.0,
                );
                let hover = &hover.chrome[1..];
                assert!(sample(hover, 240.0, 14.0).is_some());
                // Separator at the hovered tab's trailing edge disappears.
                assert!(!hover.iter().any(|q| q.pos[0] == 319.0 && q.size[0] == 1.0));
            }
        }
    }

    /// The active tab's bar is three device pixels per point on its outer
    /// edge, top or bottom, and a hovered tab gets none. It was a bare 2 px,
    /// one point on a Retina display.
    #[test]
    fn active_accent_is_three_scaled_pixels() {
        let theme = kettle_config::Theme::by_name("TokyoNight Night");
        let accent = Rgb::new(0xff, 0x00, 0xff);
        let accent_color = rect(0.0, 0.0, 1.0, 1.0, accent, 1.0).color;
        for scale in [1.0_f32, 1.5, 2.0] {
            let h = (28.0 * scale).round();
            for pos in [TabBarPos::Top, TabBarPos::Bottom] {
                let mut bar = TabBar::hidden();
                for i in 0..2 {
                    let r = (i as f32 * 160.0 * scale, 0.0, 160.0 * scale, h);
                    bar.segments.push(crate::TabSeg {
                        idx: i,
                        rect: r,
                        title_rect: r,
                        hint: None,
                        close: (0.0, 0.0, 0.0, 0.0),
                        title: "shell".into(),
                        path: None,
                        active: i == 0,
                        activity: TabActivity::Normal,
                    });
                }
                bar.hovered_tab_idx = Some(1);
                let quads = horizontal_tab_quads(
                    &bar,
                    (0.0, 0.0, 320.0 * scale, h),
                    &theme,
                    (theme.background, 1.0),
                    theme.palette[0],
                    accent,
                    pos,
                    scale,
                );
                let rows: Vec<u32> = (0..h as u32)
                    .filter(|&y| {
                        sample(&quads.chrome, 80.0 * scale, y as f32 + 0.5) == Some(accent_color)
                    })
                    .collect();
                let thickness = (3.0 * scale).round() as u32;
                let expected: Vec<u32> = if pos == TabBarPos::Top {
                    (0..thickness).collect()
                } else {
                    (h as u32 - thickness..h as u32).collect()
                };
                assert_eq!(rows, expected, "{scale}x, {pos:?}");
                let hovered = bar.segments[1].rect;
                assert!(
                    !quads.chrome.iter().any(|q| q.color == accent_color
                        && q.pos[0] >= hovered.0
                        && q.pos[0] < hovered.0 + hovered.2),
                    "{scale}x, {pos:?}: the hovered tab has no bar"
                );
            }
        }
    }

    fn header_tab(idx: usize, rect: Rect4, active: bool) -> crate::TabSeg {
        crate::TabSeg {
            idx,
            rect,
            title_rect: rect,
            hint: None,
            close: (0.0, 0.0, 0.0, 0.0),
            title: "fixture".into(),
            path: None,
            active,
            activity: TabActivity::Normal,
        }
    }

    /// A GNOME header 800 points wide at `scale` with `tabs` tabs, the first
    /// active: one is a 400-point window title, more are 240-point tabs. The
    /// header replaces the title bar, as the UI marks it.
    fn gnome_header(tabs: usize, scale: f32) -> TabBar {
        let h = 46.0 * scale;
        let mut bar = TabBar::hidden();
        bar.in_titlebar = true;
        bar.linux_header = true;
        bar.lone_title = tabs == 1;
        bar.height = h;
        bar.band = (0.0, 0.0, 800.0 * scale, h);
        for i in 0..tabs {
            let x = if tabs == 1 {
                200.0
            } else {
                40.0 + i as f32 * 240.0
            };
            let w = if tabs == 1 { 400.0 } else { 240.0 };
            bar.segments
                .push(header_tab(i, (x * scale, 0.0, w * scale, h), i == 0));
        }
        bar
    }

    /// A lone GNOME-header title is the header itself: inside its rect there
    /// is no tab surface, accent line or hover fill, opaque or over a
    /// translucent window, and its top edge samples as the header. A second
    /// tab brings the active pill's fill and 2-pixel accent back.
    #[test]
    fn lone_header_title_paints_no_surface_accent_or_hover() {
        let cfg = kettle_config::Config::default();
        let accent = Rgb::new(0xff, 0x00, 0xff);
        let accent_color = rect(0.0, 0.0, 1.0, 1.0, accent, 1.0).color;
        for name in ["TokyoNight Night", "Kettle Day"] {
            let theme = kettle_config::Theme::by_name(name);
            let strip = crate::resolve_chrome_bg(&cfg, &theme, None);
            let header = rect(0.0, 0.0, 1.0, 1.0, strip, 1.0).color;
            for scale in [1.0_f32, 2.0] {
                for alpha in [1.0_f32, 0.86] {
                    for hovered in [false, true] {
                        let mut bar = gnome_header(1, scale);
                        bar.hovered_tab_idx = hovered.then_some(0);
                        let band = bar.band;
                        let quads = horizontal_tab_quads(
                            &bar,
                            band,
                            &theme,
                            (theme.background, alpha),
                            strip,
                            accent,
                            TabBarPos::Top,
                            scale,
                        );
                        let case = format!("{name} {scale}x alpha={alpha} hovered={hovered}");
                        assert!(quads.surface.is_empty(), "{case}: a tab surface");
                        assert!(
                            !quads.chrome.iter().any(|q| q.color == accent_color),
                            "{case}: an accent line"
                        );
                        let (x, _, w, h) = bar.segments[0].rect;
                        for px in [x + 0.5, x + w * 0.5, x + w - 0.5] {
                            // Above the header's bottom hairline.
                            for py in [0.5, 3.0 * scale - 0.5, h * 0.5, h - 2.0 * scale] {
                                assert_eq!(
                                    sample(&quads.chrome, px, py),
                                    Some(header),
                                    "{case}: ({px}, {py}) is not the header"
                                );
                            }
                        }
                    }
                }
                let bar = gnome_header(2, scale);
                let quads = horizontal_tab_quads(
                    &bar,
                    bar.band,
                    &theme,
                    (theme.background, 1.0),
                    strip,
                    accent,
                    TabBarPos::Top,
                    scale,
                );
                let active = bar.segments[0].rect;
                let rows = (0..active.3 as u32)
                    .filter(|&y| {
                        sample(&quads.chrome, active.0 + active.2 * 0.5, y as f32 + 0.5)
                            == Some(accent_color)
                    })
                    .count();
                assert_eq!(rows, (2.0 * scale).round() as usize, "{name} {scale}x");
            }
        }
    }

    /// The lone title's text is resolved against the header it sits on, as
    /// the painter resolves it: the header's text colour at 4.5:1 or better
    /// in a focused window, and faded halfway, as GNOME fades an unfocused
    /// header, to no less than 3:1, in both default themes. Resolved colours,
    /// not glyph pixels: local fonts would hide a CI difference.
    #[test]
    fn lone_header_title_ink_reads_against_the_header() {
        let cfg = kettle_config::Config::default();
        for name in ["TokyoNight Night", "Kettle Day"] {
            let theme = kettle_config::Theme::by_name(name);
            let strip = crate::resolve_chrome_bg(&cfg, &theme, None);
            assert_ne!(
                strip, theme.background,
                "{name}: header and terminal differ"
            );
            let bar = gnome_header(1, 1.0);
            let tab = &bar.segments[0];
            assert_eq!(tab_paint_state(&bar, tab), (false, false));
            let mut colors = crate::chrome::Colors::default();
            let focused = colors.tab_text(theme.foreground, strip, true);
            let unfocused = colors.tab_text(theme.foreground, strip, false);
            let (lit, dim) = (
                crate::color::contrast_ratio(focused, strip),
                crate::color::contrast_ratio(unfocused, strip),
            );
            assert!(lit >= 4.5 - 1e-9, "{name}: focused {lit:.2}:1");
            assert!(dim >= 3.0 - 1e-9, "{name}: unfocused {dim:.2}:1");
            assert!(dim < lit, "{name}: an unfocused title is dimmer");
        }
        // The painter draws the lone title from its own buffer in this ink.
        let source = crate::production_source()
            .split_whitespace()
            .collect::<String>();
        assert!(source.contains(
            "iftabbar.lone_title{letink=self.chrome_colors.tab_text(fg,chrome_strip_bg,overlay.window_focused);\
             let(left,top)=header_title::header_title_origin(s.title_rect,self.header_title_width,"
        ));
        assert!(source.contains("buffer:&self.header_title_buffer,"));
    }

    /// The hairline under the GNOME header keeps 1.5:1 against the header
    /// and the terminal, one device pixel per point thick on the header's
    /// last row. It runs the full width under a lone title and under the
    /// pill tabs, which float above it, and a plain strip has none.
    #[test]
    fn gnome_header_hairline_separates_it_from_the_terminal() {
        let cfg = kettle_config::Config::default();
        for name in ["TokyoNight Night", "Kettle Day"] {
            let theme = kettle_config::Theme::by_name(name);
            let strip = crate::resolve_chrome_bg(&cfg, &theme, None);
            let line = header_hairline(strip, theme.background, theme.foreground);
            for against in [strip, theme.background] {
                let ratio = crate::color::contrast_ratio(line, against);
                assert!(
                    ratio >= HEADER_HAIRLINE_CONTRAST - 1e-9,
                    "{name}: {ratio:.2}:1"
                );
            }
            let line_color = rect(0.0, 0.0, 1.0, 1.0, line, 1.0).color;
            let header = rect(0.0, 0.0, 1.0, 1.0, strip, 1.0).color;
            for scale in [1.0_f32, 1.5, 2.0] {
                for tabs in [1, 2] {
                    let bar = gnome_header(tabs, scale);
                    let (_, _, w, h) = bar.band;
                    let quads = horizontal_tab_quads(
                        &bar,
                        bar.band,
                        &theme,
                        (theme.background, 1.0),
                        strip,
                        theme.accent,
                        TabBarPos::Top,
                        scale,
                    );
                    let painted = painted(&quads);
                    let thickness = scale.round();
                    let case = format!("{name} {scale}x {tabs} tabs");
                    let column = |x: f32| {
                        (0..h as u32)
                            .filter(|&y| sample(&painted, x, y as f32 + 0.5) == Some(line_color))
                            .collect::<Vec<_>>()
                    };
                    let bottom: Vec<u32> = (h as u32 - thickness as u32..h as u32).collect();
                    let active = bar.segments[0].rect;
                    for x in [0.5, w * 0.5, w - 0.5, active.0 + active.2 * 0.5] {
                        assert_eq!(column(x), bottom, "{case}: x={x}");
                        assert_eq!(
                            sample(&painted, x, h - thickness - 0.5),
                            Some(header),
                            "{case}: x={x}"
                        );
                    }
                    let mut plain = bar;
                    plain.linux_header = false;
                    plain.in_titlebar = false;
                    plain.lone_title = false;
                    let quads = horizontal_tab_quads(
                        &plain,
                        plain.band,
                        &theme,
                        (theme.background, 1.0),
                        strip,
                        theme.accent,
                        TabBarPos::Top,
                        scale,
                    );
                    assert!(quads.separator.is_empty(), "{case}: a plain strip");
                    assert!(
                        !quads.chrome.iter().any(|q| q.color == line_color),
                        "{case}: a plain strip has no hairline"
                    );
                }
            }
        }
    }

    /// The GNOME header's `+` leads the strip, so its tooltip hangs under
    /// it, inside the window, at 1x and 2x. Every other strip keeps `+` at
    /// its end and its tooltip where it was.
    #[test]
    fn gnome_header_plus_tooltip_hangs_under_the_leading_plus() {
        for scale in [1.0_f32, 2.0] {
            let width = 800.0 * scale;
            let mut bar = gnome_header(2, scale);
            bar.new_tab = (8.0 * scale, 9.0 * scale, 28.0 * scale, 28.0 * scale);
            bar.new_tab_menu = (
                width - 180.0 * scale,
                9.0 * scale,
                28.0 * scale,
                28.0 * scale,
            );
            bar.hovered_new_tab = true;
            let anchor = tooltip_anchor(&bar);
            assert_eq!(anchor, (bar.new_tab.0, 0.0, bar.new_tab.2, bar.band.3));
            let tip = tooltip_rect(
                anchor,
                (width, 600.0 * scale),
                (160.0 * scale, 20.0 * scale),
                scale,
            );
            assert!(
                tip.0 >= 0.0 && tip.0 <= bar.new_tab.0 + bar.new_tab.2,
                "{tip:?}"
            );
            assert_eq!(tip.1, 50.0 * scale);
            bar.pressed_new_tab = true;
            assert_eq!(tooltip_anchor(&bar), bar.band);
            bar.pressed_new_tab = false;
            bar.linux_header = false;
            bar.in_titlebar = false;
            assert_eq!(tooltip_anchor(&bar), bar.band);
        }
    }

    /// The resting fill behind the new-tab controls covers the `▾ +` pair on
    /// a plain strip, but the GNOME header's `+` and `≡` each get their own:
    /// a span between them would paint the header over the tabs.
    #[test]
    fn new_tab_control_fills_never_span_the_tabs() {
        for scale in [1.0_f32, 2.0] {
            let side = 28.0 * scale;
            let plus = (752.0 * scale, 0.0, side, side);
            let arrow = (720.0 * scale, 0.0, side, side);
            assert_eq!(
                new_tab_control_fills(plus, arrow),
                vec![(arrow.0, 0.0, plus.0 + side - arrow.0, side)]
            );
            assert_eq!(
                new_tab_control_fills(plus, (0.0, 0.0, 0.0, 0.0)),
                vec![plus]
            );
            let plus = (8.0 * scale, 9.0 * scale, side, side);
            let menu = (620.0 * scale, 9.0 * scale, side, side);
            let fills = new_tab_control_fills(plus, menu);
            assert_eq!(fills, vec![plus, menu]);
            assert!(fills.iter().all(|r| r.2 > 0.0 && r.3 > 0.0));
            let between = (plus.0 + plus.2 + menu.0) * 0.5;
            assert!(
                !fills
                    .iter()
                    .any(|r| between >= r.0.min(r.0 + r.2) && between < r.0.max(r.0 + r.2)),
                "{fills:?} covers the tabs at {between}"
            );
        }
    }

    /// The GNOME header's `+`, Find and `≡` are GNOME's `tab-new`,
    /// `edit-find` and `open-menu` symbolic icons, drawn as coverage masks 16
    /// points square, centred on whole pixels in their 34-point flat buttons
    /// at 1x and 2x, in the ink the painter resolved. No other strip draws
    /// them, and the painter never shapes a `+` or `≡` glyph in the header.
    #[test]
    fn gnome_header_plus_find_and_menu_are_symbolic_masks() {
        use crate::header_icons::{HeaderIcon, IconMasks, header_icon_mask, push_header_icon};
        let ink = Rgb::new(0xc0, 0xca, 0xf5);
        let painted = rect(0.0, 0.0, 1.0, 1.0, ink, 1.0).color;
        for scale in [1.0_f32, 2.0] {
            let mut bar = gnome_header(1, scale);
            bar.new_tab = (7.0 * scale, 6.0 * scale, 34.0 * scale, 34.0 * scale);
            bar.new_tab_menu = (700.0 * scale, 6.0 * scale, 34.0 * scale, 34.0 * scale);
            bar.search = (660.0 * scale, 6.0 * scale, 34.0 * scale, 34.0 * scale);
            bar.search_open = true;
            let buttons: Vec<_> = header_icon_buttons(&bar).collect();
            assert_eq!(
                buttons
                    .iter()
                    .map(|b| (b.icon, b.rect, b.toggled))
                    .collect::<Vec<_>>(),
                vec![
                    (HeaderIcon::TabNew, bar.new_tab, false),
                    (HeaderIcon::Find, bar.search, true),
                    (HeaderIcon::MainMenu, bar.new_tab_menu, false)
                ]
            );
            bar.new_tab_menu_open = true;
            assert!(
                header_icon_buttons(&bar)
                    .find(|b| b.icon == HeaderIcon::MainMenu)
                    .is_some_and(|b| b.toggled)
            );
            bar.new_tab_menu_open = false;
            assert!(main_menu_icon(&bar));
            let mut masks = IconMasks::default();
            for HeaderIconButton {
                icon, rect: button, ..
            } in buttons
            {
                let mut quads = Vec::new();
                push_header_icon(&mut quads, icon, button, ink, scale, &mut masks);
                let side = 16.0 * scale;
                let left = (button.0 + (button.2 - side) * 0.5).round();
                let top = (button.1 + (button.3 - side) * 0.5).round();
                // Exactly the mask, one quad per run, from its corner.
                let mask = header_icon_mask(icon, side as u32);
                let covered: f32 = quads.iter().map(|q| q.size[0] * q.color[3]).sum();
                let expected: f32 = mask.iter().map(|&c| f32::from(c) / 255.0).sum();
                assert!((covered - expected).abs() < 0.5, "{icon:?} at {scale}x");
                for q in &quads {
                    assert_eq!(q.color[..3], painted[..3]);
                    assert!(q.pos[0] >= left && q.pos[0] + q.size[0] <= left + side);
                    assert!(q.pos[1] >= top && q.pos[1] + q.size[1] <= top + side);
                    assert_eq!((q.pos[0].fract(), q.pos[1].fract()), (0.0, 0.0));
                }
                let centre = (button.0 + button.2 * 0.5, button.1 + button.3 * 0.5);
                assert!((left + side * 0.5 - centre.0).abs() <= 0.5);
                assert!((top + side * 0.5 - centre.1).abs() <= 0.5);
            }
            bar.new_tab_menu = (0.0, 0.0, 0.0, 0.0);
            bar.search = (0.0, 0.0, 0.0, 0.0);
            assert_eq!(header_icon_buttons(&bar).count(), 1);
            assert!(!main_menu_icon(&bar), "no menu button, no icon");
        }
        let mut plain = gnome_header(2, 1.0);
        plain.linux_header = false;
        plain.new_tab_menu = (620.0, 0.0, 28.0, 28.0);
        assert!(!main_menu_icon(&plain), "a plain strip keeps its ▾");
        let source = crate::production_source()
            .split_whitespace()
            .collect::<String>();
        assert!(source.contains(
            "iftabbar.linux_header{forbuttonintab_strip::header_icon_buttons(tabbar){letbackground=tab_strip::flat_button_fill("
        ));
        assert!(source.contains("//TheGNOMEheader's`+`isdrawnwiththestrip'squadsinstead.if!tabbar.linux_header{areas.push(TextArea{buffer:&self.tabbar_buffer,"));
        assert!(!source.contains("\"≡\""), "a shaped ≡ glyph");
    }

    /// A flat button has no fill at rest, the strip's hover fill under the
    /// pointer and a deeper one pressed. Find, toggled on while Find is
    /// open, keeps a fill at rest that shows (1.5:1 against the header) and
    /// deepens under the pointer, and its icon's ink keeps 4.5:1 against
    /// every one of those fills, focused, in both default themes. The
    /// painter fills every strip button, Find included, from this one rule.
    #[test]
    fn a_toggled_find_button_keeps_a_fill_its_icon_reads_on() {
        let cfg = kettle_config::Config::default();
        for name in ["TokyoNight Night", "Kettle Day"] {
            let theme = kettle_config::Theme::by_name(name);
            let strip = crate::resolve_chrome_bg(&cfg, &theme, None);
            let fg = theme.foreground;
            assert_eq!(flat_button_fill(strip, fg, false, false, false), None);
            assert_eq!(
                flat_button_fill(strip, fg, true, false, false),
                Some(crate::chrome::strip_hover(strip, fg, false))
            );
            let toggled = flat_button_fill(strip, fg, false, false, true).unwrap();
            let hovered = flat_button_fill(strip, fg, true, false, true).unwrap();
            let pressed = flat_button_fill(strip, fg, true, true, true).unwrap();
            let ratio = |c| crate::color::contrast_ratio(c, strip);
            assert!(
                ratio(toggled) >= 1.5 - 1e-9,
                "{name}: {:.2}:1",
                ratio(toggled)
            );
            assert!(ratio(hovered) > ratio(toggled), "{name}");
            assert!(ratio(pressed) >= ratio(hovered), "{name}");
            let mut colors = crate::chrome::Colors::default();
            for fill in [toggled, hovered, pressed] {
                for (ink, focused, floor) in
                    [(fg, true, 4.5), (theme.accent, true, 4.5), (fg, false, 3.0)]
                {
                    let ink = colors.tab_text(ink, fill, focused);
                    let r = crate::color::contrast_ratio(ink, fill);
                    assert!(r >= floor - 0.01, "{name}: {r:.2}:1 on {fill:?}");
                }
            }
        }
        let source = crate::production_source()
            .split_whitespace()
            .collect::<String>();
        assert!(source.contains("ifbounds.2>0.0&&letSome(fill)=tab_strip::flat_button_fill("));
    }

    /// Find's tooltip hangs under Find, inside the window, at 1x and 2x,
    /// and none shows while it is pressed or absent.
    #[test]
    fn find_tooltip_hangs_under_the_find_button() {
        for scale in [1.0_f32, 2.0] {
            let width = 800.0 * scale;
            let mut bar = gnome_header(1, scale);
            bar.search = (
                width - 128.0 * scale,
                6.0 * scale,
                34.0 * scale,
                34.0 * scale,
            );
            bar.hovered_search = true;
            let anchor = tooltip_anchor(&bar);
            assert_eq!(anchor, (bar.search.0, 0.0, bar.search.2, bar.band.3));
            let tip = tooltip_rect(
                anchor,
                (width, 600.0 * scale),
                (120.0 * scale, 20.0 * scale),
                scale,
            );
            assert!(tip.0 >= 0.0 && tip.0 + tip.2 <= width, "{tip:?}");
            assert!(tip.0 + tip.2 <= bar.search.0 + bar.search.2, "{tip:?}");
            assert_eq!(tip.1, 50.0 * scale);
            bar.pressed_search = true;
            assert_eq!(tooltip_anchor(&bar), bar.band);
            bar.pressed_search = false;
            bar.search = (0.0, 0.0, 0.0, 0.0);
            assert_eq!(tooltip_anchor(&bar), bar.band);
        }
    }

    /// A hovered tab is shaded at about 1.3:1, less than half the active
    /// tab's bar, so hovering never looks like selecting. The hover was a
    /// 1.5:1 fill (#343641 in TokyoNight Night), as loud as the unfocused bar.
    /// The fill painted is the colour the tab's text is resolved against.
    #[test]
    fn hovered_tab_is_quieter_than_the_active_accent() {
        let cfg = kettle_config::Config::default();
        let mut failures = Vec::new();
        for name in kettle_config::Theme::list() {
            let theme = kettle_config::Theme::by_name(name);
            let strip = crate::resolve_chrome_bg(&cfg, &theme, None);
            let mut bar = TabBar::hidden();
            for i in 0..2 {
                let r = (i as f32 * 160.0, 0.0, 160.0, 28.0);
                bar.segments.push(crate::TabSeg {
                    idx: i,
                    rect: r,
                    title_rect: r,
                    hint: None,
                    close: (0.0, 0.0, 0.0, 0.0),
                    title: "shell".into(),
                    path: None,
                    active: i == 0,
                    activity: TabActivity::Normal,
                });
            }
            bar.hovered_tab_idx = Some(1);
            let accent = crate::chrome::tab_accent(
                theme.accent,
                strip,
                theme.background,
                theme.foreground,
                true,
            );
            let quads = horizontal_tab_quads(
                &bar,
                (0.0, 0.0, 320.0, 28.0),
                &theme,
                (theme.background, 1.0),
                strip,
                accent,
                TabBarPos::Top,
                1.0,
            );
            let text_bg = tab_title_background(
                false,
                true,
                false,
                theme.background,
                strip,
                theme.foreground,
            );
            let painted = sample(&quads.chrome, 240.0, 14.0);
            if painted != Some(rect(0.0, 0.0, 1.0, 1.0, text_bg, 1.0).color) {
                failures.push(format!("{name}: painted {painted:?}, text on {text_bg:?}"));
            }
            let hover = crate::color::contrast_ratio(text_bg, strip);
            let bar_ratio = crate::color::contrast_ratio(accent, strip);
            if !(1.3 - 1e-6..=1.4).contains(&hover) || bar_ratio < 2.0 * hover {
                failures.push(format!(
                    "{name}: hover {hover:.2}:1, active bar {bar_ratio:.2}:1"
                ));
            }
        }
        assert!(
            failures.is_empty(),
            "{} themes: {}",
            failures.len(),
            failures
                .iter()
                .take(10)
                .cloned()
                .collect::<Vec<_>>()
                .join("; ")
        );
        // Every hover site on the strip paints the shared token; only the
        // tooltip's edge still uses the divider's 1.5:1 detail.
        let source = crate::production_source();
        assert_eq!(
            source.matches("tab_detail(").count(),
            1,
            "a stray 1.5:1 hover"
        );
        assert!(source.contains("let edge = chrome::tab_detail(fill, theme.foreground, false);"));
    }

    /// The painter builds every tab bar, horizontal and vertical, from one
    /// resolved accent.
    #[test]
    fn tab_bars_paint_the_resolved_accent() {
        let source = crate::production_source()
            .split_whitespace()
            .collect::<String>();
        assert!(source.contains("lettab_accent=chrome::tab_accent("));
        let vertical = source
            .split_once("quads.push(rect(x,seg_y,w,seg_h,default_bg,1.0));")
            .expect("vertical active tab")
            .1
            .split_once("ifcfg.tab_bar_pos.is_vertical(){")
            .expect("vertical separator follows")
            .0;
        assert!(vertical.contains("(3.0*self.scale).round(),seg_h,tab_accent,"));
        assert!(!vertical.contains("theme.palette[3]"));
        assert!(!vertical.contains("ui_accent("));
    }

    /// An overflowing top or bottom strip's `‹` / `›` share the tab titles'
    /// text line. 6.0's 46 px GNOME header drew them 4 px under the band's
    /// top, about 9 px above the titles centred in the same band.
    #[test]
    fn overflow_chevrons_centre_on_the_tab_title_line() {
        for scale in [1.0_f32, 1.5, 2.0] {
            // (band height, tab text line): the Linux header bar, the plain
            // strip, and a macOS titlebar whose zoomed text is fitted down.
            for (band, line) in [(46.0_f32, 18.0_f32), (28.0, 17.0), (28.0, 40.0)] {
                for top in [0.0_f32, 32.0] {
                    let (y, h) = (top * scale, band * scale);
                    let line = line * scale * tab_text_scale(h, line * scale);
                    let cell = (8.0 * scale, line);
                    let segment = (8.0 * scale + h, y, 120.0 * scale, h);
                    let content = horizontal_tab_content_layout(
                        segment, true, true, 0.0, "fixture", None, cell.0,
                    );
                    let (_, title_top) = tab_label_origin(content.title, "fixture", cell);
                    for button in [(8.0 * scale, y, h, h), (1450.0 * scale, y, h * 0.5, h)] {
                        let (left, chevron_top) =
                            scroll_arrow_origin(button, false, 2.0 * cell.0, line);
                        assert_eq!(left, button.0 + 4.0);
                        let (chevron, title) = (chevron_top + line * 0.5, title_top + line * 0.5);
                        assert!(
                            (chevron - title).abs() <= 1.0,
                            "scale {scale}, band {band} at {top}: chevron centre {chevron}, \
                             title centre {title}"
                        );
                    }
                }
            }
        }
        // A side bar's `⌃` / `⌄` stay centred in their rows.
        let row = (0.0, 40.0, 180.0, 28.0);
        assert_eq!(
            scroll_arrow_origin(row, true, 10.0, 16.0),
            crate::geometry::centered_text_origin(row, (10.0, 16.0))
        );
        // The painter places both arrows through this helper.
        let source = crate::production_source()
            .split_whitespace()
            .collect::<String>();
        assert!(source.contains("tab_strip::scroll_arrow_origin(rect,vertical,glyph_w,tab_ch);"));
        assert!(!source.contains("tabbar.y+4.0"));
    }
}

#[cfg(test)]
mod tooltip_tests {
    use super::*;

    #[test]
    fn tooltip_stays_inside_narrow_top_and_bottom_windows() {
        for scale in [1.0, 2.0] {
            for bottom in [false, true] {
                let band = (
                    78.0 * scale,
                    if bottom { 232.0 * scale } else { 0.0 },
                    342.0 * scale,
                    28.0 * scale,
                );
                let (x, y, w, h) = tooltip_rect(
                    band,
                    (420.0 * scale, 260.0 * scale),
                    (220.0 * scale, 20.0 * scale),
                    scale,
                );
                assert!(x >= 0.0 && x + w <= 420.0 * scale);
                assert!(y >= 0.0 && y + h <= 260.0 * scale);
                if bottom {
                    assert!(y + h < band.1);
                } else {
                    assert!(y > band.1 + band.3);
                }
            }
        }
    }
}

/// The GNOME header's window buttons as libadwaita draws them: a disc
/// [`WINDOW_BUTTON_DISC`](crate::header_icons::WINDOW_BUTTON_DISC) points
/// across centred in each target, and the window's symbolic glyph on it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn window_control_quads(
    quads: &mut Vec<QuadInstance>,
    bar: &TabBar,
    fg: Rgb,
    bg: Rgb,
    scale: f32,
    focused: bool,
    colors: &mut crate::chrome::Colors,
    masks: &mut crate::header_icons::IconMasks,
) {
    use crate::header_icons::{HeaderIcon, push_header_icon, push_mask, window_button_disc};
    for button in &bar.window_controls {
        let (_, _, w, h) = button.rect;
        if w <= 0.0 || h <= 0.0 {
            continue;
        }
        let (fill, glyph) =
            window_control_colors(fg, bg, button.hovered, button.pressed, focused, colors);
        let disc = window_button_disc(button.rect, scale);
        if disc.2 < 12.0 * scale {
            continue;
        }
        let side = disc.2 as u32;
        push_mask(
            quads,
            masks.get(HeaderIcon::Disc, side),
            side,
            (disc.0, disc.1),
            fill,
        );
        push_header_icon(
            quads,
            HeaderIcon::for_window_control(button.action),
            disc,
            glyph,
            scale,
            masks,
        );
    }
}

/// How strongly a window button's disc shows the header's foreground, as
/// libadwaita's `alpha(currentColor, …)`: at rest, hovered and pressed.
const WINDOW_BUTTON_FILL: [f64; 3] = [0.10, 0.15, 0.30];

/// The least contrast the disc keeps against the header in the same three
/// states, so it shows on a pale header too and each state reads stronger
/// than the one before.
const WINDOW_BUTTON_FILL_FLOOR: [f64; 3] = [1.15, 1.4, 2.0];

/// A window button's disc and glyph colours. The disc is the foreground
/// over the header, deeper hovered and deeper still pressed; the glyph is
/// the foreground at 4.5:1 against the disc. An unfocused window shows both
/// at about half strength, as libadwaita fades its header controls, with the
/// glyph still at 3:1.
pub(crate) fn window_control_colors(
    fg: Rgb,
    bg: Rgb,
    hovered: bool,
    pressed: bool,
    focused: bool,
    colors: &mut crate::chrome::Colors,
) -> (Rgb, Rgb) {
    let state = if pressed { 2 } else { usize::from(hovered) };
    let fill = crate::color::with_min_contrast(
        crate::color::over(bg, fg, WINDOW_BUTTON_FILL[state], false),
        bg,
        WINDOW_BUTTON_FILL_FLOOR[state],
    );
    let fill = if focused {
        fill
    } else {
        crate::color::over(fill, bg, 0.5, false)
    };
    (fill, colors.tab_text(fg, fill, focused))
}

#[cfg(test)]
mod window_control_tests {
    use super::*;
    use crate::{WindowControl as C, WindowControlButton};

    #[test]
    fn linux_header_button_tooltips_follow_left_and_right_controls() {
        for scale in [1.0, 1.5, 2.0] {
            let mut bar = TabBar::hidden();
            bar.band = (0.0, 0.0, 800.0 * scale, 46.0 * scale);
            for x in [9.0, 763.0] {
                bar.window_controls = vec![WindowControlButton {
                    action: C::Close,
                    rect: (x * scale, 9.0 * scale, 28.0 * scale, 28.0 * scale),
                    label: String::new(),
                    hovered: true,
                    pressed: false,
                }];
                let anchor = tooltip_anchor(&bar);
                assert_eq!(anchor.0, x * scale);
                let bounds = tooltip_rect(
                    anchor,
                    (800.0 * scale, 600.0 * scale),
                    (160.0 * scale, 20.0 * scale),
                    scale,
                );
                assert_eq!(bounds.1, 50.0 * scale);
                assert!(bounds.0 >= 0.0 && bounds.0 + bounds.2 <= 800.0 * scale);
                if x < 400.0 {
                    assert_eq!(bounds.0, 0.0);
                }
                bar.window_controls[0].pressed = true;
                assert_eq!(tooltip_anchor(&bar), bar.band);
                bar.window_controls[0].hovered = false;
                assert_eq!(tooltip_anchor(&bar), bar.band);
            }
        }
    }

    #[test]
    fn settings_gear_mask_is_kept_per_side_length() {
        let mut cache = GearMask::default();
        assert_eq!(cache.get(16), gear_mask(16).as_slice());
        let first = cache.mask.as_ptr();
        cache.get(16);
        assert_eq!(cache.mask.as_ptr(), first, "re-rasterized at the same side");
        assert_eq!(cache.get(32).len(), 32 * 32);
        assert_eq!(cache.side, 32);
    }

    #[test]
    fn settings_gear_tooltip_hangs_under_the_gear_inside_the_window() {
        for scale in [1.0, 2.0] {
            let width = 640.0 * scale;
            let mut bar = TabBar::hidden();
            bar.band = (78.0 * scale, 0.0, width - 78.0 * scale, 32.0 * scale);
            let gear = (width - 124.0 * scale, 0.0, 32.0 * scale, 32.0 * scale);
            bar.settings = gear;
            bar.hovered_settings = true;
            let anchor = tooltip_anchor(&bar);
            assert_eq!(anchor, (gear.0, 0.0, gear.2, bar.band.3));
            for text in [80.0, 900.0] {
                let bounds = tooltip_rect(
                    anchor,
                    (width, 400.0 * scale),
                    (text * scale, 20.0 * scale),
                    scale,
                );
                assert!(
                    bounds.0 >= 0.0 && bounds.0 + bounds.2 <= width,
                    "{bounds:?}"
                );
                assert_eq!(bounds.1, 36.0 * scale);
                if text < 100.0 {
                    // Ends under the gear, not at the window's far edge.
                    assert!(bounds.0 + bounds.2 <= gear.0 + gear.2);
                }
            }
            bar.pressed_settings = true;
            assert_eq!(tooltip_anchor(&bar), bar.band);
            bar.pressed_settings = false;
            bar.settings = (0.0, 0.0, 0.0, 0.0);
            assert_eq!(tooltip_anchor(&bar), bar.band);
        }
    }

    /// The disc behind a window button is the header's foreground faintly
    /// over the header, deeper hovered and deeper still pressed, and its
    /// glyph keeps 4.5:1 against the disc in a focused window and 3:1 in an
    /// unfocused one, where disc and glyph both fade toward the header. Both
    /// default themes, and every bundled one for the glyph's floor.
    #[test]
    fn window_button_discs_and_glyphs_keep_their_contrast() {
        use crate::color::contrast_ratio;
        for name in kettle_config::Theme::list() {
            let theme = kettle_config::Theme::by_name(name);
            let mut colors = crate::chrome::Colors::default();
            let bg = crate::resolve_chrome_bg(&Default::default(), &theme, None);
            let fg = theme.foreground;
            let default_theme = ["TokyoNight Night", "Kettle Day"].contains(&name);
            for focused in [true, false] {
                let mut previous = 1.0;
                for (hovered, pressed) in [(false, false), (true, false), (true, true)] {
                    let (fill, glyph) =
                        window_control_colors(fg, bg, hovered, pressed, focused, &mut colors);
                    let case =
                        format!("{name} focused={focused} hovered={hovered} pressed={pressed}");
                    let floor = if focused { 4.5 } else { 3.0 };
                    let ratio = contrast_ratio(glyph, fill);
                    assert!(ratio >= floor - 0.01, "{case}: glyph {ratio:.2}:1");
                    assert_eq!(glyph, colors.tab_text(fg, fill, focused), "{case}");
                    let disc = contrast_ratio(fill, bg);
                    assert!(
                        disc > previous,
                        "{case}: disc {disc:.2}:1 after {previous:.2}:1"
                    );
                    previous = disc;
                    if default_theme && focused {
                        let at_least =
                            [1.15, 1.4, 2.0][usize::from(hovered) + usize::from(pressed)];
                        assert!(disc >= at_least - 0.01, "{case}: disc {disc:.2}:1");
                    }
                    if !focused {
                        // Dimmed: the disc is quieter, the glyph no louder,
                        // than in a focused window.
                        let (lit, lit_glyph) =
                            window_control_colors(fg, bg, hovered, pressed, true, &mut colors);
                        assert!(disc < contrast_ratio(lit, bg), "{case}");
                        assert!(
                            ratio <= contrast_ratio(lit_glyph, lit) + 0.01,
                            "{case}: dimmed glyph {ratio:.2}:1"
                        );
                    }
                }
            }
        }
    }

    /// Each window button paints a 24-point disc centred in its target and
    /// its glyph centred on the disc, everything inside the target, at 1x,
    /// 1.5x and 2x, hovered or not, for every action.
    #[test]
    fn window_buttons_paint_a_disc_and_glyph_inside_their_targets() {
        use crate::header_icons::window_button_disc;
        for scale in [1.0_f32, 1.5, 2.0] {
            for action in [C::Minimize, C::Maximize, C::Restore, C::Close] {
                for hovered in [false, true] {
                    let mut bar = TabBar::hidden();
                    let target = (750.0 * scale, 6.0 * scale, 34.0 * scale, 34.0 * scale);
                    bar.window_controls = vec![WindowControlButton {
                        action,
                        rect: target,
                        label: String::new(),
                        hovered,
                        pressed: hovered,
                    }];
                    let (fg, bg) = (Rgb::new(255, 255, 255), Rgb::new(0, 0, 0));
                    let mut colors = Default::default();
                    let (fill, glyph) =
                        window_control_colors(fg, bg, hovered, hovered, true, &mut colors);
                    let mut quads = Vec::new();
                    window_control_quads(
                        &mut quads,
                        &bar,
                        fg,
                        bg,
                        scale,
                        true,
                        &mut colors,
                        &mut Default::default(),
                    );
                    let disc = window_button_disc(target, scale);
                    let bounds = |color: Rgb| {
                        let painted = rect(0.0, 0.0, 1.0, 1.0, color, 1.0).color;
                        let mine: Vec<_> = quads
                            .iter()
                            .filter(|q| q.color[..3] == painted[..3])
                            .collect();
                        assert!(!mine.is_empty(), "{action:?} at {scale}x paints {color:?}");
                        let l = mine.iter().map(|q| q.pos[0]).fold(f32::MAX, f32::min);
                        let t = mine.iter().map(|q| q.pos[1]).fold(f32::MAX, f32::min);
                        let r = mine
                            .iter()
                            .map(|q| q.pos[0] + q.size[0])
                            .fold(f32::MIN, f32::max);
                        let b = mine
                            .iter()
                            .map(|q| q.pos[1] + q.size[1])
                            .fold(f32::MIN, f32::max);
                        (l, t, r - l, b - t)
                    };
                    let case = format!("{action:?} at {scale}x hovered={hovered}");
                    assert_eq!(bounds(fill), disc, "{case}: the disc");
                    assert_eq!(disc.2, (24.0 * scale).round(), "{case}");
                    let ink = bounds(glyph);
                    let centre = |r: Rect4| (r.0 + r.2 * 0.5, r.1 + r.3 * 0.5);
                    let (gx, gy) = centre(ink);
                    let (dx, dy) = centre(disc);
                    // Centred across; minimize's bar sits low, as GNOME's does.
                    assert!((gx - dx).abs() <= 1.0, "{case}: {ink:?}");
                    if action != C::Minimize {
                        assert!((gy - dy).abs() <= 1.0, "{case}: {ink:?}");
                    }
                    assert!(
                        ink.0 >= disc.0
                            && ink.1 >= disc.1
                            && ink.0 + ink.2 <= disc.0 + disc.2
                            && ink.1 + ink.3 <= disc.1 + disc.3,
                        "{case}: {ink:?} outside {disc:?}"
                    );
                    // Glyph ink 6 to 10 points across, inside the disc.
                    assert!(ink.2.max(ink.3) >= 6.0 * scale - 0.01, "{case}: {ink:?}");
                    assert!(ink.2.max(ink.3) <= 10.0 * scale + 0.01, "{case}: {ink:?}");
                    for q in &quads {
                        assert!(
                            q.pos[0] >= target.0
                                && q.pos[0] + q.size[0] <= target.0 + target.2 + 0.01
                                && q.pos[1] >= target.1
                                && q.pos[1] + q.size[1] <= target.1 + target.3 + 0.01,
                            "{case}"
                        );
                    }
                }
            }
        }
    }
}

/// CPU geometry shared by the renderer and the compact-header paint tests.
pub(crate) fn joined_new_tab_quads(
    bar: &TabBar,
    chrome: Rgb,
    foreground: Rgb,
    scale: f32,
) -> Vec<QuadInstance> {
    let mut quads = Vec::new();
    let mac_joined = bar.in_titlebar && !bar.linux_header && bar.new_tab_menu.2 > 0.0;
    let linux_split =
        bar.linux_header && bar.linux_new_tab_split_menu.2 > 0.0 && bar.new_tab.2 > 0.0;
    if !mac_joined && !linux_split {
        return quads;
    }
    let (plus, menu, menu_hovered, menu_pressed, menu_open, group_hovered, inset_pill) =
        if mac_joined {
            let pill_h = (22.0 * scale).min(bar.new_tab.3);
            let pill_y = bar.new_tab.1 + (bar.new_tab.3 - pill_h) * 0.5;
            let p = (bar.new_tab.0, pill_y, bar.new_tab.2, pill_h);
            let m = (bar.new_tab_menu.0, pill_y, bar.new_tab_menu.2, pill_h);
            (
                p,
                m,
                bar.hovered_new_tab_menu,
                bar.pressed_new_tab_menu,
                bar.new_tab_menu_open,
                bar.hovered_new_tab || bar.hovered_new_tab_menu || bar.new_tab_menu_open,
                true,
            )
        } else {
            (
                bar.new_tab,
                bar.linux_new_tab_split_menu,
                bar.hovered_linux_new_tab_split_menu,
                bar.pressed_linux_new_tab_split_menu,
                bar.linux_new_tab_split_menu_open,
                bar.hovered_new_tab
                    || bar.hovered_linux_new_tab_split_menu
                    || bar.linux_new_tab_split_menu_open,
                false,
            )
        };
    let left = plus.0.min(menu.0);
    let right = (plus.0 + plus.2).max(menu.0 + menu.2);
    let group = (left, plus.1, right - left, plus.3);
    if group_hovered {
        let fill = joined_group_fill_color(chrome, foreground);
        rounded_fill(
            &mut quads,
            group,
            6.0 * scale,
            (true, true),
            (fill, 1.0),
            None,
        );
    }
    for (bounds, hovered, pressed, toggled) in [
        (plus, bar.hovered_new_tab, bar.pressed_new_tab, false),
        (menu, menu_hovered, menu_pressed, menu_open),
    ] {
        if let Some(fill) = flat_button_fill(chrome, foreground, hovered, pressed, toggled) {
            rounded_fill(
                &mut quads,
                bounds,
                6.0 * scale,
                (true, true),
                (fill, 1.0),
                None,
            );
        }
    }
    let divider_inset = if inset_pill { 4.0 * scale } else { 6.0 * scale };
    let divider = crate::chrome::tab_detail(chrome, foreground, false);
    quads.push(rect(
        menu.0,
        menu.1 + divider_inset,
        scale.min(menu.2),
        (menu.3 - divider_inset * 2.0).max(0.0),
        divider,
        1.0,
    ));
    quads
}

fn joined_group_fill_color(chrome: Rgb, foreground: Rgb) -> Rgb {
    crate::color::over(
        chrome,
        crate::chrome::strip_hover(chrome, foreground, false),
        0.45,
        false,
    )
}

fn joined_group_fill(bar: &TabBar, chrome: Rgb, foreground: Rgb) -> Option<Rgb> {
    (bar.hovered_new_tab || bar.hovered_new_tab_menu || bar.new_tab_menu_open)
        .then(|| joined_group_fill_color(chrome, foreground))
}

pub(crate) fn joined_control_background(
    bar: &TabBar,
    chrome: Rgb,
    foreground: Rgb,
    menu: bool,
) -> Rgb {
    let (hovered, pressed, toggled) = if menu {
        (
            bar.hovered_new_tab_menu,
            bar.pressed_new_tab_menu,
            bar.new_tab_menu_open,
        )
    } else {
        (bar.hovered_new_tab, bar.pressed_new_tab, false)
    };
    flat_button_fill(chrome, foreground, hovered, pressed, toggled)
        .or_else(|| joined_group_fill(bar, chrome, foreground))
        .unwrap_or(chrome)
}

pub(crate) fn titlebar_joined_control_ink_bg(
    bar: &TabBar,
    chrome: Rgb,
    foreground: Rgb,
    menu: bool,
) -> Rgb {
    joined_control_background(bar, chrome, foreground, menu)
}

pub(crate) fn linux_split_plus_background(bar: &TabBar, chrome: Rgb, foreground: Rgb) -> Rgb {
    flat_button_fill(
        chrome,
        foreground,
        bar.hovered_new_tab,
        bar.pressed_new_tab,
        false,
    )
    .or_else(|| {
        (bar.hovered_new_tab
            || bar.hovered_linux_new_tab_split_menu
            || bar.linux_new_tab_split_menu_open)
            .then(|| joined_group_fill_color(chrome, foreground))
    })
    .unwrap_or(chrome)
}

pub(crate) fn linux_split_menu_background(bar: &TabBar, chrome: Rgb, foreground: Rgb) -> Rgb {
    flat_button_fill(
        chrome,
        foreground,
        bar.hovered_linux_new_tab_split_menu,
        bar.pressed_linux_new_tab_split_menu,
        bar.linux_new_tab_split_menu_open,
    )
    .or_else(|| {
        (bar.hovered_new_tab
            || bar.hovered_linux_new_tab_split_menu
            || bar.linux_new_tab_split_menu_open)
            .then(|| joined_group_fill_color(chrome, foreground))
    })
    .unwrap_or(chrome)
}

#[cfg(test)]
mod compact_header_tests {
    use super::*;

    fn bar(scale: f32) -> TabBar {
        let mut bar = TabBar::hidden();
        bar.in_titlebar = true;
        bar.band = (78.0 * scale, 0.0, 1202.0 * scale, 32.0 * scale);
        bar.new_tab = (1212.0 * scale, 0.0, 32.0 * scale, 32.0 * scale);
        bar.new_tab_menu = (1244.0 * scale, 0.0, 28.0 * scale, 32.0 * scale);
        bar
    }

    #[test]
    fn compact_header_divider_shared_hover_and_open_menu_are_painted() {
        let bg = Rgb::new(30, 30, 30);
        let fg = Rgb::new(220, 220, 220);
        for scale in [1.0, 1.5, 2.0] {
            let mut bar = bar(scale);
            let idle = joined_new_tab_quads(&bar, bg, fg, scale);
            assert_eq!(idle.len(), 1);
            assert_eq!(idle[0].pos, [1244.0 * scale, 9.0 * scale]);
            assert_eq!(idle[0].size, [scale, 14.0 * scale]);
            bar.hovered_new_tab = true;
            let hovered = joined_new_tab_quads(&bar, bg, fg, scale);
            assert!(hovered.iter().any(|q| q.pos[0] <= bar.new_tab.0
                && q.pos[0] + q.size[0] >= bar.new_tab_menu.0 + bar.new_tab_menu.2
                && q.pos[1] >= 5.0 * scale
                && q.pos[1] + q.size[1] <= 27.0 * scale
                && q.color[3] == 1.0));
            // Every painted quad of the inset pill stays vertically inside 5..27 pt.
            assert!(hovered.iter().all(
                |q| q.pos[1] >= 5.0 * scale - 0.5 && q.pos[1] + q.size[1] <= 27.0 * scale + 0.5
            ));
            bar.hovered_new_tab = false;
            bar.new_tab_menu_open = true;
            let open = joined_new_tab_quads(&bar, bg, fg, scale);
            assert!(open.len() > idle.len());
            assert!(open.iter().any(|q| q.pos[0] <= bar.new_tab.0
                && q.pos[0] + q.size[0] >= bar.new_tab_menu.0 + bar.new_tab_menu.2));
            let toggled_fill = flat_button_fill(bg, fg, false, false, true).unwrap();
            let toggled_color = rect(0.0, 0.0, 1.0, 1.0, toggled_fill, 1.0).color;
            let toggled_quads: Vec<_> = open[..open.len() - 1]
                .iter()
                .filter(|q| q.color == toggled_color)
                .collect();
            assert!(!toggled_quads.is_empty());
            assert!(toggled_quads.iter().all(|q| q.pos[0] >= bar.new_tab_menu.0));
        }
    }

    #[test]
    fn linux_split_menu_quads_and_rounded_top_corners_paint_when_enabled() {
        let bg = Rgb::new(30, 30, 30);
        let fg = Rgb::new(220, 220, 220);
        for scale in [1.0, 2.0] {
            let mut bar = TabBar::hidden();
            bar.in_titlebar = true;
            bar.linux_header = true;
            bar.linux_rounded_top_corners = true;
            bar.height = 46.0 * scale;
            bar.band = (0.0, 0.0, 800.0 * scale, bar.height);
            bar.new_tab = (8.0 * scale, 6.0 * scale, 34.0 * scale, 34.0 * scale);
            bar.linux_new_tab_split_menu = (42.0 * scale, 6.0 * scale, 22.0 * scale, 34.0 * scale);
            bar.hovered_linux_new_tab_split_menu = true;
            let split = joined_new_tab_quads(&bar, bg, fg, scale);
            assert!(split.len() >= 3);
            bar.hovered_linux_new_tab_split_menu = false;
            bar.linux_new_tab_split_menu_open = true;
            let split_open = joined_new_tab_quads(&bar, bg, fg, scale);
            assert!(split_open.iter().any(|q| q.pos[0] <= bar.new_tab.0
                && q.pos[0] + q.size[0]
                    >= bar.linux_new_tab_split_menu.0 + bar.linux_new_tab_split_menu.2));
            assert_eq!(
                linux_split_plus_background(&bar, bg, fg),
                joined_group_fill_color(bg, fg)
            );
            assert_eq!(
                linux_split_menu_background(&bar, bg, fg),
                flat_button_fill(bg, fg, false, false, true).unwrap()
            );
            let hquads = horizontal_tab_quads(
                &bar,
                bar.band,
                &kettle_config::Theme::by_name("TokyoNight Night"),
                (bg, 1.0),
                bg,
                Rgb::new(0x7a, 0xa2, 0xf7),
                TabBarPos::Top,
                scale,
            );
            assert!(
                hquads.chrome.len() > 1,
                "rounded top strip uses multiple slices"
            );
        }
    }

    #[test]
    fn compact_header_tooltips_follow_halves_and_spanish_stays_in_window() {
        for scale in [1.0, 2.0] {
            let mut bar = bar(scale);
            for menu in [false, true] {
                bar.hovered_new_tab = !menu;
                bar.hovered_new_tab_menu = menu;
                let anchor = tooltip_anchor(&bar);
                assert_eq!(anchor, if menu { bar.new_tab_menu } else { bar.new_tab });
                let tooltip = tooltip_rect(
                    anchor,
                    (1280.0 * scale, 820.0 * scale),
                    (240.0 * scale, 20.0 * scale),
                    scale,
                );
                assert!(tooltip.0 >= 0.0 && tooltip.0 + tooltip.2 <= 1280.0 * scale);
            }
        }
    }

    #[test]
    fn compact_header_plain_and_gnome_paint_guards() {
        for linux in [false, true] {
            let mut bar = bar(1.0);
            bar.in_titlebar = linux;
            bar.linux_header = linux;
            bar.hovered_new_tab = true;
            bar.new_tab_menu_open = true;
            assert!(
                joined_new_tab_quads(&bar, Rgb::new(30, 30, 30), Rgb::new(220, 220, 220), 1.0)
                    .is_empty()
            );
            if !linux {
                assert_eq!(tooltip_anchor(&bar), bar.band);
            }
        }
    }
}

#[cfg(test)]
mod compact_header_contrast_tests {
    use super::*;
    #[test]
    fn compact_header_glyph_contrast_uses_the_painted_open_and_shared_background() {
        let strip = Rgb::new(30, 30, 30);
        let fg = Rgb::new(80, 80, 80);
        let mut bar = TabBar::hidden();
        bar.in_titlebar = true;
        bar.new_tab_menu_open = true;
        let background = joined_control_background(&bar, strip, fg, true);
        assert_ne!(background, strip);
        assert_eq!(
            background,
            flat_button_fill(strip, fg, false, false, true).unwrap()
        );
        let mut colors = crate::chrome::Colors::default();
        let ink = colors.tab_text(fg, background, true);
        assert!(crate::color::contrast_ratio(ink, background) >= 4.5);
        bar.new_tab_menu_open = false;
        bar.hovered_new_tab = true;
        let shared = joined_control_background(&bar, strip, fg, true);
        assert_ne!(shared, strip);
        assert_eq!(shared, joined_group_fill(&bar, strip, fg).unwrap());
        let ink = colors.tab_text(fg, shared, true);
        assert!(crate::color::contrast_ratio(ink, shared) >= 4.5);
        let source = crate::production_source();
        assert_eq!(
            source
                .matches("tab_strip::joined_control_background(")
                .count(),
            2
        );
    }
}

#[cfg(test)]
mod scroll_arrow_tests {
    use super::*;

    /// Should 11 of the 6.0 UI review: an overflow arrow under the pointer
    /// takes the strip's flat-button hover fill, only while hovered and
    /// only where the strip has one, and its glyph is resolved against it.
    #[test]
    fn overflow_arrows_prelight_like_the_other_flat_buttons() {
        let strip = Rgb::new(30, 30, 36);
        let fg = Rgb::new(220, 220, 220);
        let mut bar = TabBar::hidden();
        bar.scroll_left = (0.0, 0.0, 20.0, 28.0);
        bar.scroll_right = (580.0, 0.0, 20.0, 28.0);
        assert_eq!(scroll_arrow_fills(&bar, strip, fg).count(), 0);
        bar.hovered_scroll_right = true;
        let fills: Vec<_> = scroll_arrow_fills(&bar, strip, fg).collect();
        assert_eq!(
            fills,
            vec![(
                bar.scroll_right,
                flat_button_fill(strip, fg, true, false, false).unwrap()
            )]
        );
        assert!(crate::color::contrast_ratio(fills[0].1, strip) >= 1.3 - 1e-6);
        // A strip that does not overflow has no arrow to light.
        bar.scroll_right = (0.0, 0.0, 0.0, 0.0);
        assert_eq!(scroll_arrow_fills(&bar, strip, fg).count(), 0);
        let src: String = crate::production_source().split_whitespace().collect();
        assert!(src.contains(
            "for(bounds,fill)intab_strip::scroll_arrow_fills(tabbar,chrome_strip_bg,theme.foreground)"
        ));
        assert!(src.contains(
            "letbackground=tab_strip::scroll_arrow_fills(tabbar,chrome_strip_bg,fg).find(|(button,_)|*button==rect)"
        ));
    }

    /// A control the UI names anchors the tooltip; without one the strip's
    /// hovered button does, as before.
    #[test]
    fn a_named_anchor_places_the_tooltip_under_that_control() {
        let mut bar = TabBar::hidden();
        bar.band = (0.0, 0.0, 640.0, 28.0);
        assert_eq!(tooltip_anchor(&bar), bar.band);
        bar.tooltip_anchor = Some((580.0, 0.0, 20.0, 28.0));
        assert_eq!(tooltip_anchor(&bar), (580.0, 0.0, 20.0, 28.0));
        let (x, y, w, _) = tooltip_rect(tooltip_anchor(&bar), (640.0, 400.0), (90.0, 16.0), 1.0);
        assert!(y >= 28.0, "below the strip");
        assert!(x + w <= 600.0, "ends inside the arrow's end");
    }

    /// Defect 5 of the 6.0 final review: a tab's full title, 511 characters
    /// of `WWWWWW `, wrapped to 13 lines in a 420 by 160 window; the tooltip
    /// was clamped to the window, its last lines cut off, and it covered the
    /// tab it names. It now keeps the lines that fit below the tab, ending in
    /// an ellipsis, and stays clear of the tab.
    #[test]
    fn a_long_tooltip_ends_in_an_ellipsis_beside_its_control() {
        let mut fonts = glyphon::FontSystem::new();
        let (line, surface) = (17.5, (420.0, 160.0));
        let mut buffer = glyphon::Buffer::new(&mut fonts, glyphon::Metrics::new(13.0, line));
        buffer.set_size(Some(surface.0 - 16.0), None);
        let title: String = "WWWWWW ".repeat(80).chars().take(511).collect();
        let attrs = glyphon::Attrs::new();
        let anchor = (100.0, 0.0, 120.0, 28.0);
        shape_tooltip(
            &mut fonts,
            &mut buffer,
            &title,
            None,
            &attrs,
            None,
            usize::MAX,
        );
        let whole = buffer.layout_runs().count();
        let max = tooltip_max_lines(anchor, surface, line, 1.0);
        assert!(whole > max, "the fixture is longer than the room: {whole}");
        shape_tooltip(&mut fonts, &mut buffer, &title, None, &attrs, None, max);
        let lines = buffer.layout_runs().count();
        assert!(lines >= 1 && lines <= max, "{lines} of {max}");
        let shown: String = buffer.lines.iter().map(|line| line.text()).collect();
        let kept = shown.strip_suffix('\u{2026}').expect("ends in an ellipsis");
        assert!(title.starts_with(kept) && kept.len() > 100, "{shown:?}");
        let width = buffer
            .layout_runs()
            .map(|run| run.line_w)
            .fold(0.0, f32::max);
        let (_, y, _, h) = tooltip_rect(anchor, surface, (width, line * lines as f32), 1.0);
        assert!(y >= anchor.1 + anchor.3, "covers the tab at {y}");
        assert!(y + h <= surface.1, "leaves the window: {}", y + h);
        // Hung from a control low in the window it goes above, as clear.
        let low = (100.0, 132.0, 120.0, 28.0);
        let max = tooltip_max_lines(low, surface, line, 1.0);
        shape_tooltip(&mut fonts, &mut buffer, &title, None, &attrs, None, max);
        let lines = buffer.layout_runs().count();
        let (_, y, _, h) = tooltip_rect(low, surface, (width, line * lines as f32), 1.0);
        assert!(y >= 0.0 && y + h <= low.1, "covers the control: {y} {h}");
        // A short text is shown whole.
        shape_tooltip(&mut fonts, &mut buffer, "New Tab", None, &attrs, None, max);
        assert_eq!(buffer.lines[0].text(), "New Tab");
        let src: String = crate::production_source().split_whitespace().collect();
        assert!(src.contains(
            "letmax_lines=tab_strip::tooltip_max_lines(anchor,(sw,sh),tab_ch,self.scale);"
        ));
        assert!(src.contains(
            "tab_strip::shape_tooltip(&mutself.font_system,&mutself.tab_tooltip_buffer,"
        ));
    }

    /// Long titles with a bound go-to-tab shortcut keep that suffix visible
    /// after the ellipsis when the tooltip wraps and truncates.
    #[test]
    fn a_long_tooltip_keeps_its_shortcut_suffix_after_the_ellipsis() {
        let mut fonts = glyphon::FontSystem::new();
        let (line, surface) = (17.5, (420.0, 160.0));
        let mut buffer = glyphon::Buffer::new(&mut fonts, glyphon::Metrics::new(13.0, line));
        buffer.set_size(Some(surface.0 - 16.0), None);
        let title: String = "WWWWWW ".repeat(80).chars().take(511).collect();
        let attrs = glyphon::Attrs::new();
        let anchor = (100.0, 0.0, 120.0, 28.0);
        let max = tooltip_max_lines(anchor, surface, line, 1.0);

        for sfx in ["  \u{2318}2", "  Alt+2"] {
            let full = format!("{title}{sfx}");
            shape_tooltip(&mut fonts, &mut buffer, &full, Some(sfx), &attrs, None, max);
            let lines = buffer.layout_runs().count();
            assert!(lines >= 1 && lines <= max, "{lines} of {max}");
            let shown: String = buffer.lines.iter().map(|l| l.text()).collect();
            let expected_end = format!("\u{2026}{sfx}");
            let kept = shown
                .strip_suffix(&expected_end)
                .unwrap_or_else(|| panic!("expected suffix {expected_end:?} in {shown:?}"));
            assert!(title.starts_with(kept) && kept.len() > 100, "{shown:?}");
            let width = buffer
                .layout_runs()
                .map(|run| run.line_w)
                .fold(0.0, f32::max);
            let (_, y, _, h) = tooltip_rect(anchor, surface, (width, line * lines as f32), 1.0);
            assert!(y >= anchor.1 + anchor.3, "covers the tab at {y}");
            assert!(y + h <= surface.1, "leaves the window: {}", y + h);
        }

        // Literal trailing text without an explicit suffix truncates normally.
        let with_literal_tail = format!("{title}  tail");
        shape_tooltip(
            &mut fonts,
            &mut buffer,
            &with_literal_tail,
            None,
            &attrs,
            None,
            max,
        );
        let literal_shown: String = buffer.lines.iter().map(|l| l.text()).collect();
        assert!(literal_shown.ends_with('\u{2026}'));
        assert!(!literal_shown.ends_with("  tail"));

        // On an ultra-narrow single-line box where ellipsis + suffix wraps,
        // fall back to showing the trimmed shortcut itself.
        buffer.set_size(None, None);
        crate::fonts::set_chrome_text(&mut buffer, "\u{2318}2", &attrs, None);
        buffer.shape_until_scroll(&mut fonts, false);
        let key_w = buffer.layout_runs().map(|r| r.line_w).fold(0.0, f32::max);
        crate::fonts::set_chrome_text(&mut buffer, "\u{2026}  \u{2318}2", &attrs, None);
        buffer.shape_until_scroll(&mut fonts, false);
        let both_w = buffer.layout_runs().map(|r| r.line_w).fold(0.0, f32::max);
        assert!(both_w > key_w);
        buffer.set_size(Some((key_w + both_w) * 0.5), None);
        shape_tooltip(
            &mut fonts,
            &mut buffer,
            "Long tab title  \u{2318}2",
            Some("  \u{2318}2"),
            &attrs,
            None,
            1,
        );
        assert_eq!(buffer.layout_runs().count(), 1);
        assert_eq!(buffer.lines[0].text(), "\u{2318}2");

        let src: String = crate::production_source().split_whitespace().collect();
        assert!(src.contains("self.tab_tooltip_suffix!=tabbar.tooltip_suffix"));
        assert!(src.contains("tabbar.tooltip_suffix.as_deref(),"));
    }

    /// Finding 5 of the second 6.0 review: a long title's tooltip should use
    /// as much of the window as it can before its ellipsis. It wraps at the
    /// window's width, less its padding, and goes on the side of its control
    /// with more room, which for a control in the window's top half need not
    /// be below; the whole title shows where the window can hold it, and the
    /// ellipsis is left for a window that cannot.
    #[test]
    fn a_long_tooltip_takes_the_side_with_more_room_and_the_whole_width() {
        // A tall control whose top is in the top half but with more room
        // above it than below.
        let surface = (420.0, 300.0);
        let tall = (100.0, 100.0, 120.0, 120.0);
        let (below, room) = tooltip_side(tall, surface, 1.0);
        assert!(!below && room == 96.0, "{below} {room}");
        assert_eq!(tooltip_max_lines(tall, surface, 17.5, 1.0), 5);
        let (_, y, _, h) = tooltip_rect(tall, surface, (300.0, 5.0 * 17.5), 1.0);
        assert!(y >= 0.0 && y + h <= tall.1, "above, clear of it: {y} {h}");
        // The tab strip's tab, at the top: below, as before.
        let tab = (100.0, 0.0, 120.0, 28.0);
        assert!(tooltip_side(tab, surface, 1.0).0);
        // A window wide and tall enough holds the whole long title: no
        // ellipsis.
        let mut fonts = glyphon::FontSystem::new();
        let line = 17.5;
        let mut buffer = glyphon::Buffer::new(&mut fonts, glyphon::Metrics::new(13.0, line));
        let title: String = "WWWWWW ".repeat(80).chars().take(511).collect();
        let window = (1280.0, 800.0);
        buffer.set_size(Some(window.0 - 16.0), None);
        let max = tooltip_max_lines(tab, window, line, 1.0);
        shape_tooltip(
            &mut fonts,
            &mut buffer,
            &title,
            None,
            &glyphon::Attrs::new(),
            None,
            max,
        );
        let shown: String = buffer.lines.iter().map(|line| line.text()).collect();
        assert_eq!(shown, title, "the whole title");
        let src: String = crate::production_source().split_whitespace().collect();
        assert!(src.contains("letwrap_width=(sw-16.0*self.scale).max(1.0);"));
    }
}

#[cfg(test)]
mod inset_pill_tests {
    use super::*;
    use crate::TabActivity;

    fn sample(quads: &[QuadInstance], x: f32, y: f32) -> Option<[f32; 4]> {
        quads
            .iter()
            .rev()
            .find(|q| {
                x >= q.pos[0]
                    && x < q.pos[0] + q.size[0]
                    && y >= q.pos[1]
                    && y < q.pos[1] + q.size[1]
            })
            .map(|q| q.color)
    }

    fn color(c: Rgb) -> [f32; 4] {
        rect(0.0, 0.0, 1.0, 1.0, c, 1.0).color
    }

    /// A macOS title bar strip at `scale`: the band starts after the
    /// traffic lights and holds three 160-point tabs, the first active and
    /// the second hovered, split evenly as the UI lays them out.
    fn titlebar(scale: f32) -> TabBar {
        titlebar_with(scale, 3)
    }

    /// [`titlebar`] with `tabs` 160-point tabs.
    fn titlebar_with(scale: f32, tabs: usize) -> TabBar {
        let h = 32.0 * scale;
        let mut bar = TabBar::hidden();
        bar.in_titlebar = true;
        bar.height = h;
        bar.band = (78.0 * scale, 0.0, 560.0 * scale, h);
        for i in 0..tabs {
            let r = ((78.0 + i as f32 * 160.0) * scale, 0.0, 160.0 * scale, h);
            bar.segments.push(crate::TabSeg {
                idx: i,
                rect: r,
                title_rect: r,
                hint: None,
                close: (r.0 + r.2 - h, 0.0, h, h),
                title: "shell".into(),
                path: None,
                active: i == 0,
                activity: TabActivity::Normal,
            });
        }
        bar.hovered_tab_idx = Some(1);
        bar
    }

    fn paint(bar: &TabBar, alpha: f32, scale: f32) -> (HorizontalTabQuads, kettle_config::Theme) {
        let theme = kettle_config::Theme::by_name("TokyoNight Night");
        let quads = horizontal_tab_quads(
            bar,
            (0.0, 0.0, 720.0 * scale, bar.height),
            &theme,
            (theme.background, alpha),
            theme.palette[0],
            Rgb::new(0xff, 0x00, 0xff),
            TabBarPos::Top,
            scale,
        );
        (quads, theme)
    }

    #[test]
    fn pill_insets_and_tiny_tabs_keep_a_minimum_size() {
        for scale in [1.0_f32, 1.5, 2.0] {
            let tab = (100.0, 0.0, 160.0 * scale, 32.0 * scale);
            let (x, y, w, h) = tab_pill_rect(tab, scale);
            let (v, hp) = ((4.0 * scale).round(), (3.0 * scale).round());
            assert_eq!(
                (x, y, w, h),
                (100.0 + hp, v, tab.2 - hp * 2.0, tab.3 - v * 2.0)
            );
            // Symmetric insets keep the tab's centre, where its title and
            // close glyph are centred.
            assert_eq!(x + w * 0.5, tab.0 + tab.2 * 0.5);
            assert_eq!(y + h * 0.5, tab.1 + tab.3 * 0.5);
            for side in [0.0_f32, 1.0, 4.0, 6.0, 9.0, 12.0] {
                let side = side * scale;
                let (_, _, pw, ph) = tab_pill_rect((0.0, 0.0, side, side), scale);
                let floor = (4.0 * scale).min(side);
                assert!(pw >= floor && ph >= floor, "{scale}x {side}: {pw}x{ph}");
                assert!(pw <= side && ph <= side);
            }
        }
    }

    /// The active and hovered tabs paint pills with all four corners
    /// rounded, clear of the band's top and bottom and of the tab's sides,
    /// so no tab edge reaches the pane splits under the strip. The active
    /// pill's accent sits inside it, off its bottom edge.
    #[test]
    fn titlebar_tabs_paint_inset_pills_rounded_on_all_corners() {
        for scale in [1.0_f32, 1.5, 2.0] {
            let bar = titlebar(scale);
            let (quads, theme) = paint(&bar, 1.0, scale);
            let painted: Vec<QuadInstance> = quads
                .chrome
                .iter()
                .chain(&quads.separator)
                .copied()
                .collect();
            let strip = color(theme.palette[0]);
            let accent = color(Rgb::new(0xff, 0x00, 0xff));
            let hover = color(crate::chrome::strip_hover(
                theme.palette[0],
                theme.foreground,
                false,
            ));
            for (i, fill) in [(0, color(theme.background)), (1, hover)] {
                let tab = bar.segments[i].rect;
                let pill = tab_pill_rect(tab, scale);
                let (cx, cy) = (tab.0 + tab.2 * 0.5, tab.1 + tab.3 * 0.5);
                let case = format!("{scale}x tab {i}");
                assert_eq!(sample(&quads.chrome, cx, cy), Some(fill), "{case}");
                // Clear of the band's top and bottom and the tab's sides.
                assert_eq!(
                    sample(&quads.chrome, cx, pill.1 - 0.5),
                    Some(strip),
                    "{case}"
                );
                assert_eq!(
                    sample(&quads.chrome, cx, pill.1 + pill.3 + 0.5),
                    Some(strip),
                    "{case}"
                );
                assert_eq!(
                    sample(&quads.chrome, pill.0 - 0.5, cy),
                    Some(strip),
                    "{case}"
                );
                assert_eq!(
                    sample(&quads.chrome, pill.0 + pill.2 + 0.5, cy),
                    Some(strip),
                    "{case}"
                );
                // All four corners are cut.
                for (px, py) in [
                    (pill.0 + 0.5, pill.1 + 0.5),
                    (pill.0 + pill.2 - 0.5, pill.1 + 0.5),
                    (pill.0 + 0.5, pill.1 + pill.3 - 0.5),
                    (pill.0 + pill.2 - 0.5, pill.1 + pill.3 - 0.5),
                ] {
                    assert_eq!(sample(&quads.chrome, px, py), Some(strip), "{case} corner");
                }
                // The bottom row under every tab is the separator, not a tab.
                assert_ne!(sample(&painted, cx, tab.3 - 0.5), Some(fill), "{case}");
            }
            let active = tab_pill_rect(bar.segments[0].rect, scale);
            let rows: Vec<f32> = (0..bar.height as u32)
                .map(|y| y as f32 + 0.5)
                .filter(|&y| sample(&quads.chrome, active.0 + active.2 * 0.5, y) == Some(accent))
                .collect();
            assert_eq!(rows.len(), (2.0 * scale).round() as usize, "{scale}x");
            assert!(
                rows.iter()
                    .all(|&y| y > active.1 && y < active.1 + active.3)
            );
            assert!(rows[rows.len() - 1] < active.1 + active.3 - (2.0 * scale).round());
            // The accent keeps off the pill's rounded ends.
            assert_ne!(sample(&quads.chrome, active.0 + 1.0, rows[0]), Some(accent));
            let hovered = bar.segments[1].rect;
            assert!(
                !quads
                    .chrome
                    .iter()
                    .any(|q| q.color == accent && q.pos[0] >= hovered.0),
                "{scale}x: the hovered pill has no accent"
            );
        }
    }

    /// The hairline under a title bar strip with tabs runs the full width,
    /// unbroken under the pills, in the header's 1.5:1 colour, as the last
    /// layer so the strip's buttons cannot break it.
    #[test]
    fn titlebar_separator_runs_the_full_width_under_the_pills() {
        for scale in [1.0_f32, 2.0] {
            let bar = titlebar(scale);
            let band = (0.0, 0.0, 720.0 * scale, bar.height);
            let thickness = scale.round();
            assert_eq!(
                header_hairline_rects(&bar, band, scale),
                vec![(0.0, bar.height - thickness, band.2, thickness)]
            );
            let (quads, theme) = paint(&bar, 1.0, scale);
            let line = header_hairline(theme.palette[0], theme.background, theme.foreground);
            assert_eq!(quads.separator.len(), 1);
            assert_eq!(quads.separator[0].color, color(line));
            assert_eq!(quads.separator[0].pos, [0.0, bar.height - thickness]);
            assert_eq!(quads.separator[0].size, [band.2, thickness]);
            for against in [theme.palette[0], theme.background] {
                assert!(
                    crate::color::contrast_ratio(line, against) >= HEADER_HAIRLINE_CONTRAST - 1e-9
                );
            }
            // The GNOME header with tabs runs it unbroken too.
            let mut header = bar;
            header.linux_header = true;
            assert_eq!(header_hairline_rects(&header, band, scale).len(), 1);
            // A plain strip has none and keeps its gap logic for headers.
            header.in_titlebar = false;
            assert_eq!(header_hairline_rects(&header, band, scale).len(), 2);
            header.linux_header = false;
            assert!(paint(&header, 1.0, scale).0.separator.is_empty());
        }
    }

    /// Over a translucent window the active pill's fill and accent move to
    /// the surface layer and the band is cut by exactly those quads: every
    /// pixel of the band is painted by one layer, never both or neither,
    /// and the surface stays inside the pill.
    #[test]
    fn translucent_pill_cuts_the_band_with_its_own_quads() {
        for scale in [1.0_f32, 1.5, 2.0] {
            let bar = titlebar(scale);
            let (quads, theme) = paint(&bar, 0.86, scale);
            let pill = tab_pill_rect(bar.segments[0].rect, scale);
            assert!(!quads.surface.is_empty());
            for q in &quads.surface {
                assert!(
                    q.pos[0] >= pill.0 - 0.01
                        && q.pos[1] >= pill.1 - 0.01
                        && q.pos[0] + q.size[0] <= pill.0 + pill.2 + 0.01
                        && q.pos[1] + q.size[1] <= pill.1 + pill.3 + 0.01,
                    "{scale}x: surface outside the pill"
                );
            }
            let expected = rect(0.0, 0.0, 1.0, 1.0, theme.background, 0.86).color;
            assert_eq!(
                sample(&quads.surface, pill.0 + pill.2 * 0.5, pill.1 + pill.3 * 0.5),
                Some(expected)
            );
            for py in 0..bar.height as u32 {
                for px in 0..(720.0 * scale) as u32 {
                    let (px, py) = (px as f32 + 0.5, py as f32 + 0.5);
                    assert_ne!(
                        sample(&quads.surface, px, py).is_some(),
                        sample(&quads.chrome, px, py).is_some(),
                        "{scale}x: {px},{py}"
                    );
                }
            }
        }
    }

    /// Dividers between resting tabs span the pill interior, and the close
    /// button's hover chip stays inside the pill at every scale.
    #[test]
    fn dividers_and_close_hover_fit_the_pill() {
        for scale in [1.0_f32, 1.5, 2.0] {
            let mut bar = titlebar_with(scale, 4);
            bar.hovered_tab_idx = None;
            let (quads, _) = paint(&bar, 1.0, scale);
            let second = bar.segments[1].rect;
            let divider = quads
                .chrome
                .iter()
                .find(|q| q.size[0] == 1.0 && q.pos[0] == second.0 + second.2 - 1.0)
                .expect("a divider between resting tabs");
            let inset = (4.0 * scale).round() + (3.0 * scale).round();
            assert_eq!(divider.pos[1], inset, "{scale}x");
            assert_eq!(divider.size[1], second.3 - inset * 2.0, "{scale}x");
            for tab in &bar.segments {
                let pill = tab_pill_rect(tab.rect, scale);
                let chip = close_hover_rect(tab.close, true, scale);
                assert!(chip.2 > 0.0 && chip.3 > 0.0);
                assert!(
                    chip.0 >= pill.0
                        && chip.1 > pill.1
                        && chip.0 + chip.2 < pill.0 + pill.2
                        && chip.1 + chip.3 < pill.1 + pill.3,
                    "{scale}x: chip {chip:?} outside pill {pill:?}"
                );
            }
            let close = bar.segments[0].close;
            assert_eq!(
                close_hover_rect(close, false, scale),
                (close.0 + 5.0, close.1 + 5.0, close.2 - 10.0, close.3 - 10.0)
            );
        }
    }

    /// A strip outside the title bar keeps its band-high tabs: the active
    /// tab joins the terminal with its accent on the band's outer edge,
    /// dividers keep their 6 px inset, and nothing separates it.
    #[test]
    fn plain_strip_keeps_band_high_tabs() {
        for scale in [1.0_f32, 2.0] {
            let mut bar = titlebar(scale);
            bar.in_titlebar = false;
            bar.hovered_tab_idx = None;
            let (quads, theme) = paint(&bar, 1.0, scale);
            assert!(quads.separator.is_empty());
            let tab = bar.segments[0].rect;
            let cx = tab.0 + tab.2 * 0.5;
            assert_eq!(
                sample(&quads.chrome, cx, 0.5),
                Some(color(Rgb::new(0xff, 0x00, 0xff)))
            );
            assert_eq!(
                sample(&quads.chrome, cx, tab.3 - 0.5),
                Some(color(theme.background))
            );
            let second = bar.segments[1].rect;
            let divider = quads
                .chrome
                .iter()
                .find(|q| q.size[0] == 1.0 && q.pos[0] == second.0 + second.2 - 1.0)
                .expect("a divider between resting tabs");
            assert_eq!(divider.pos[1], 6.0);
            assert_eq!(divider.size[1], second.3 - 12.0);
        }
    }

    #[test]
    fn enlarged_titlebar_text_clears_pill_accent_without_shifting_tall_strips() {
        for scale in [1.0_f32, 1.5, 2.0] {
            for band in [28.0_f32, 32.0, 38.0, 46.0] {
                for font_size in [14.0_f32, 24.0, 48.0] {
                    let bh = band * scale;
                    let raw_line = font_size * 1.25 * scale;
                    let text_scale = titlebar_tab_text_scale(bh, raw_line, scale, true);
                    let scaled_line = raw_line * text_scale;
                    let tab = (78.0 * scale, 0.0, 180.0 * scale, bh);
                    let title_rect = (86.0 * scale, 0.0, 140.0 * scale, bh);
                    let pill = tab_pill_rect(tab, scale);
                    let accent = tab_pill_accent_rect(pill, scale, false).unwrap();
                    let gap = scale.round().max(1.0);
                    let (clear_top, clear_h) = tab_pill_text_span(0.0, bh, scale, false);
                    assert!(
                        scaled_line <= clear_h + 1e-3,
                        "{scale}x band {band} font {font_size}: line {scaled_line} > clear {clear_h}"
                    );
                    let lane = tab_pill_title_lane(title_rect, scale, false, scaled_line);
                    let (_, label_top) =
                        tab_label_origin(lane, "Hgypq", (8.0 * scale * text_scale, scaled_line));
                    assert!(
                        label_top >= clear_top - 1e-3 && label_top >= pill.1 - 1e-3,
                        "{scale}x band {band} font {font_size}: label_top {label_top} < pill.1 {}",
                        pill.1
                    );
                    assert!(
                        label_top + scaled_line <= accent.1 - gap + 1e-3,
                        "{scale}x band {band} font {font_size}: bottom {} enters accent {} (gap {gap})",
                        label_top + scaled_line,
                        accent.1
                    );
                    if (band == 38.0 || band == 46.0) && font_size == 14.0 {
                        assert_eq!(text_scale, 1.0);
                        assert_eq!(lane, title_rect);
                    }
                }
            }
            assert_eq!(
                titlebar_tab_text_scale(28.0 * scale, 24.0 * 1.25 * scale, scale, false),
                tab_text_scale(28.0 * scale, 24.0 * 1.25 * scale)
            );
        }
    }

    #[test]
    fn two_row_gnome_header_draws_two_hairlines_and_keeps_pills_in_row_two() {
        for scale in [1.0_f32, 1.5, 2.0] {
            let header_h = 46.0 * scale;
            let row_h = 36.0 * scale;
            let total_h = header_h + row_h;
            let w = 1000.0 * scale;
            let mut bar = TabBar::hidden();
            bar.in_titlebar = true;
            bar.linux_header = true;
            bar.height = total_h;
            bar.header_height = header_h;
            bar.band = (0.0, 0.0, w, total_h);
            bar.header_title_rect = Some((120.0 * scale, 0.0, 760.0 * scale, header_h));
            for i in 0..2 {
                let r = (i as f32 * 500.0 * scale, header_h, 500.0 * scale, row_h);
                bar.segments.push(crate::TabSeg {
                    idx: i,
                    rect: r,
                    title_rect: r,
                    hint: None,
                    close: (r.0 + r.2 - row_h, header_h, row_h, row_h),
                    title: format!("tab {i}"),
                    path: None,
                    active: i == 0,
                    activity: TabActivity::Normal,
                });
            }
            let thickness = scale.round();
            assert_eq!(
                header_hairline_rects(&bar, bar.band, scale),
                vec![
                    (0.0, header_h - thickness, w, thickness),
                    (0.0, total_h - thickness, w, thickness),
                ]
            );
            let theme = kettle_config::Theme::by_name("TokyoNight Night");
            let strip = theme.palette[0];
            let accent = Rgb::new(0xff, 0x00, 0xff);
            let quads = horizontal_tab_quads(
                &bar,
                bar.band,
                &theme,
                (theme.background, 0.86),
                strip,
                accent,
                TabBarPos::Top,
                scale,
            );
            assert_eq!(quads.separator.len(), 2, "{scale}x");
            assert!(!quads.surface.is_empty(), "{scale}x");
            let pill0 = tab_pill_rect(bar.segments[0].rect, scale);
            assert!(pill0.1 > header_h);
            for q in &quads.surface {
                assert!(
                    q.pos[1] >= pill0.1 - 0.01 && q.pos[1] + q.size[1] <= pill0.1 + pill0.3 + 0.01
                );
            }
            assert_eq!(
                sample(&quads.chrome, 250.0 * scale, header_h * 0.5),
                Some(color(strip)),
                "{scale}x: Row 1 stays uniform header chrome"
            );
        }
    }

    #[test]
    fn tab_peek_badge_fits_inside_inset_pill_and_handles_fade_alphas() {
        for scale in [1.0_f32, 1.5, 2.0] {
            let segment = (78.0 * scale, 0.0, 180.0 * scale, 32.0 * scale);
            let cell = (8.0 * scale, 16.0 * scale);
            let pill = tab_pill_rect(segment, scale);
            let (_, clear_h) = tab_pill_text_span(segment.1, segment.3, scale, false);

            for (inset, label) in [(true, "1"), (false, "9"), (true, "F1")] {
                let badge = tab_peek_badge_rect(segment, inset, label, cell, scale)
                    .unwrap_or_else(|| panic!("badge {label} inset={inset} at {scale}x"));
                if inset {
                    assert!(badge.0 >= pill.0 && badge.0 + badge.2 <= pill.0 + pill.2);
                    assert!(badge.1 >= pill.1 && badge.1 + badge.3 <= pill.1 + pill.3);
                    assert!(badge.3 <= clear_h);
                } else {
                    assert_eq!(badge.0, (segment.0 + 6.0 * scale).round());
                }
                assert!(badge.2 >= badge.3);

                let tab_bg = Rgb::new(0x1a, 0x1b, 0x26);
                let fill = Rgb::new(0x7a, 0xa2, 0xf7);
                let mut zero_q = Vec::new();
                push_tab_peek_badge_quads(&mut zero_q, badge, fill, tab_bg, 0.0, scale);
                assert!(zero_q.is_empty(), "0ms fade emits no badge quads");

                let mut mid_q = Vec::new();
                push_tab_peek_badge_quads(&mut mid_q, badge, fill, tab_bg, 0.5, scale);
                assert!(!mid_q.is_empty());

                let mut full_q = Vec::new();
                push_tab_peek_badge_quads(&mut full_q, badge, fill, tab_bg, 1.0, scale);
                assert!(!full_q.is_empty());
                assert!(full_q.iter().all(|q| q.color[3] == 1.0));
                assert_ne!(mid_q[mid_q.len() / 2].color, full_q[full_q.len() / 2].color);
            }

            let parked = (-100_000.0, 0.0, 180.0 * scale, 32.0 * scale);
            assert_eq!(tab_peek_badge_rect(parked, true, "1", cell, scale), None);
            let narrow = (0.0, 0.0, 12.0 * scale, 32.0 * scale);
            assert_eq!(tab_peek_badge_rect(narrow, true, "1", cell, scale), None);
            assert_eq!(tab_peek_badge_rect(segment, true, "", cell, scale), None);
        }
    }

    /// A pill tab's peek badge shares its title's text line: the badge label,
    /// placed as the renderer places it, starts where the title does, and
    /// the badge stays clear of the active tab's accent. The GNOME header's
    /// strip (36 pt tabs, 17.5 pt lines) once put the digit 2.5 px above the
    /// title.
    #[test]
    fn tab_peek_badge_centres_on_the_title_line_clear_of_the_accent() {
        for scale in [1.0_f32, 1.5, 2.0] {
            let cases = [
                (
                    (0.0, 46.0 * scale, 533.0 * scale, 36.0 * scale),
                    (8.4 * scale, 17.5 * scale),
                ),
                (
                    (78.0 * scale, 0.0, 180.0 * scale, 32.0 * scale),
                    (8.0 * scale, 16.0 * scale),
                ),
            ];
            for (segment, cell) in cases {
                let badge = tab_peek_badge_rect(segment, true, "1", cell, scale)
                    .unwrap_or_else(|| panic!("badge at {scale}x"));
                let lane = tab_pill_title_lane(segment, scale, false, cell.1);
                let (_, title_top) = tab_label_origin(lane, "shell", cell);
                let label_top = badge.1 + ((badge.3 - cell.1) * 0.5).max(0.0);
                assert!(
                    (label_top - title_top).abs() <= 0.5,
                    "{scale}x {segment:?}: badge label top {label_top} vs title top {title_top}"
                );
                let accent = tab_pill_accent_rect(tab_pill_rect(segment, scale), scale, false)
                    .expect("accent");
                let gap = scale.round().max(1.0);
                assert!(
                    badge.1 + badge.3 <= accent.1 - gap + 1e-3,
                    "{scale}x {segment:?}: badge {badge:?} reaches accent {accent:?}"
                );
                assert!(badge.3 >= cell.1.round() && badge.2 >= badge.3);
            }
        }
    }

    /// Hovering the active pill tab's close button leaves its accent whole:
    /// the chip stays above the accent, square and centred on the glyph.
    #[test]
    fn close_hover_chip_leaves_the_active_accent_whole() {
        for scale in [1.0_f32, 1.5, 2.0] {
            for (y, h) in [(46.0 * scale, 36.0 * scale), (0.0, 32.0 * scale)] {
                let close = (400.0 * scale, y, h, h);
                let pill = tab_pill_rect((0.0, y, 400.0 * scale + h, h), scale);
                let accent = tab_pill_accent_rect(pill, scale, false).expect("accent");
                let chip = close_hover_rect(close, true, scale);
                assert!(
                    chip.1 + chip.3 <= accent.1 - scale.round().max(1.0) + 1e-3,
                    "{scale}x: chip {chip:?} covers accent {accent:?}"
                );
                assert!(chip.2 > 0.0 && (chip.2 - chip.3).abs() < 1e-3, "{chip:?}");
                assert!((chip.0 + chip.2 * 0.5 - (close.0 + close.2 * 0.5)).abs() < 1e-3);
                assert!((chip.1 + chip.3 * 0.5 - (close.1 + close.3 * 0.5)).abs() < 1e-3);
            }
        }
    }

    #[test]
    fn tab_peek_badge_colors_meet_wcag_aa_across_all_bundled_themes() {
        let mut colors = crate::chrome::Colors::default();
        let mut failures = Vec::new();
        for name in kettle_config::Theme::list() {
            let theme = kettle_config::Theme::by_name(name);
            let tab_bg = theme.background;
            let backing = crate::color::Backing::opaque(tab_bg);
            for accent in [
                theme.accent,
                theme.palette[3],
                theme.palette[4],
                theme.background,
                theme.foreground,
            ] {
                let (fill, ink) =
                    tab_peek_badge_colors(&theme, accent, tab_bg, backing, &mut colors);
                let chip_ratio = crate::color::contrast_ratio(fill, tab_bg);
                if chip_ratio < 1.8 - 0.05 {
                    failures.push(format!("{name} chip={accent:?}: {chip_ratio:.3}:1"));
                }
                let text_ratio = crate::color::contrast_ratio(ink, fill);
                if text_ratio < crate::chrome::TEXT_CONTRAST {
                    failures.push(format!("{name} text={accent:?}: {text_ratio:.3}:1"));
                }
            }
        }
        assert!(
            failures.is_empty(),
            "{} badge contrast failures: {}",
            failures.len(),
            failures.into_iter().take(10).collect::<Vec<_>>().join("; ")
        );
    }
}
