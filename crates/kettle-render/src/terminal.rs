use super::builtin_glyphs::{self, BuiltinCell};
use super::theme::{INACTIVE_SELECTION_CONTRAST, SELECTION_CONTRAST, pane_inactive_amount};
use super::{
    Attrs, AttrsList, AttrsOwned, BufferLine, CellHighlight, Config, Family, Flags, FontFeatures,
    GColor, GlyphClip, GlyphInstance, GlyphPositioning, InlineCards, LineEnding, Metrics,
    PaneSnapshot, QuadInstance, Rect4, Renderer, Rgb, Shaping, Style, TextBuffer, TextRendererMode,
    Translator, Weight, Wrap, background_has_wallpaper, builtin_glyph_instance, card_scene,
    clip_quads, color, composed_bg_alpha, cursor_policy, emit_cell_locked_glyphs, font_features,
    inline_cards, inline_image_clip, pane_backdrop_rect, pane_grid_origin, pane_metrics, rect,
    resolved_cell_foreground_cached, resolved_highlight_foreground_cached, selection_row_span,
    visible_selection_rows,
};

/// A card a frame drew: its pane, its nonce, and the part of it inside its
/// pane in surface pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaintedCard {
    pub pane: u64,
    pub nonce: kettle_core::InlineNonce,
    pub rect: [f32; 4],
}

impl PaintedCard {
    /// Whether surface point (`x`, `y`) falls on it.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        let [left, top, width, height] = self.rect;
        x >= left && x < left + width && y >= top && y < top + height
    }
}

/// A search match in a pane's viewport.
///
/// `row` is always a viewport row, never an Alacritty grid line. Grid lines are
/// signed because history lives above line zero; callers should use
/// [`HighlightRect::from_grid_span`] instead of casting a grid line to `usize`.
/// Keeping that projection at this boundary prevents historical matches from
/// disappearing while the viewport is scrolled back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HighlightRect {
    pub col: usize,
    pub row: usize,
    pub width: usize,
    pub active: bool,
}

impl HighlightRect {
    /// Project a signed, grid-absolute match into the current viewport.
    ///
    /// Returns `None` when the span is above or below the visible screen. The
    /// addition is performed in `i64`, so a malicious/buggy offset cannot wrap
    /// a negative history line into a huge positive row.
    pub fn from_grid_span(
        grid_line: i32,
        display_offset: usize,
        screen_lines: usize,
        col: usize,
        width: usize,
        active: bool,
    ) -> Option<Self> {
        let row = i64::from(grid_line) + i64::try_from(display_offset).ok()?;
        let row = usize::try_from(row).ok()?;
        (row < screen_lines).then_some(Self {
            col,
            row,
            width: width.max(1),
            active,
        })
    }
}

/// Streaming lookup for sorted, non-overlapping viewport spans. The snapshot
/// cell walk and this cursor both move forward, keeping foreground projection
/// O(visible cells + visible spans) instead of O(cells × matches).
pub(crate) fn search_highlight_at(
    highlights: &[HighlightRect],
    cursor: &mut usize,
    row: i32,
    col: usize,
) -> Option<bool> {
    let row = usize::try_from(row).ok()?;
    while let Some(span) = highlights.get(*cursor) {
        let end = span.col.saturating_add(span.width.max(1));
        if span.row < row || (span.row == row && end <= col) {
            *cursor += 1;
        } else {
            break;
        }
    }
    let span = highlights.get(*cursor)?;
    (span.row == row && col >= span.col && col < span.col.saturating_add(span.width.max(1)))
        .then_some(span.active)
}

/// Where highlighted runs of cells start and end when the right-to-left or
/// Arabic text in them is drawn past their cell edges: the x of a run's left
/// side, keyed by its viewport row and first visual column, and of its right
/// side, keyed by its last.
#[derive(Default)]
pub(crate) struct HighlightReach {
    left: std::collections::HashMap<(i32, usize), f32>,
    right: std::collections::HashMap<(i32, usize), f32>,
}

impl HighlightReach {
    /// Add one viewport row's runs. `cells` are its highlighted cells sorted
    /// by visual column, each with whether it is right-to-left or Arabic
    /// text; `drawn` is the x span each visual column's text is drawn over. A
    /// run reaches only over that text, within `clip`, the pixel columns
    /// that keep the pane's text. The fills at a run's ends take its reach,
    /// whichever highlight they are, so the run's fill stays one block. Text
    /// drawn across a whole run reaches on into the gap beyond it, which
    /// that run's fill takes. Two runs reaching into the same gap meet
    /// halfway through their overlap.
    pub(crate) fn add_row(
        &mut self,
        cells: &[(i32, usize, bool)],
        drawn: &[Option<(f32, f32)>],
        (ox, cw): (f32, f32),
        clip: (f32, f32),
    ) {
        struct Run {
            row: i32,
            first: usize,
            last: usize,
            cells: (f32, f32),
            reach: (f32, f32),
        }
        let mut runs: Vec<Run> = cells
            .chunk_by(|a, b| b.1 == a.1 + 1)
            .map(|run| {
                let (first, last) = (run[0].1, run[run.len() - 1].1);
                let cells = (ox + first as f32 * cw, ox + (last + 1) as f32 * cw);
                let (left, right) = run
                    .iter()
                    .filter(|&&(_, _, rtl)| rtl)
                    .filter_map(|&(_, column, _)| drawn.get(column).copied().flatten())
                    .fold(cells, |(a, b), (left, right)| (a.min(left), b.max(right)));
                Run {
                    row: run[0].0,
                    first,
                    last,
                    cells,
                    reach: (left.max(clip.0), right.min(clip.1)),
                }
            })
            .collect();
        for index in 1..runs.len() {
            runs[index].reach.1 = runs[index].reach.1.max(runs[index - 1].reach.1);
        }
        for index in (1..runs.len()).rev() {
            runs[index - 1].reach.0 = runs[index - 1].reach.0.min(runs[index].reach.0);
        }
        for index in 1..runs.len() {
            let mut right = runs[index - 1].reach.1.min(runs[index].cells.0);
            let mut left = runs[index].reach.0.max(runs[index - 1].cells.1);
            if right > left {
                right = (right + left) / 2.0;
                left = right;
            }
            runs[index - 1].reach.1 = right;
            runs[index].reach.0 = left;
        }
        for run in runs {
            if run.reach.0 < run.cells.0 {
                self.left.insert((run.row, run.first), run.reach.0);
            }
            if run.reach.1 > run.cells.1 {
                self.right.insert((run.row, run.last), run.reach.1);
            }
        }
    }

    /// Widen `fill`, over visual columns `first..=last` of viewport `row`, to
    /// the text drawn there, and return the x its left and right sides moved
    /// to, if they moved. A fill no run reaches past is untouched.
    pub(crate) fn widen(
        &self,
        fill: &mut QuadInstance,
        row: i32,
        first: usize,
        last: usize,
    ) -> [Option<f32>; 2] {
        let mut moved = [None; 2];
        if let Some(&x) = self.left.get(&(row, first))
            && x < fill.pos[0]
        {
            fill.size[0] += fill.pos[0] - x;
            fill.pos[0] = x;
            moved[0] = Some(x);
        }
        if let Some(&x) = self.right.get(&(row, last))
            && x > fill.pos[0] + fill.size[0]
        {
            fill.size[0] = x - fill.pos[0];
            moved[1] = Some(x);
        }
        moved
    }
}

/// A hyperlink underline in a pane's viewport (grid coords).
#[derive(Clone, Copy)]
pub struct LinkRect {
    pub col: usize,
    pub row: usize,
    pub width: usize,
    pub hover: bool,
    pub explicit: bool,
}

/// A resting link underline's thickness, in pixels.
pub(crate) const LINK_REST_THICKNESS: f32 = 1.0;

/// A link's underline as `(dotted, thickness, alpha)`, or `None` for none.
///
/// The hovered link is a solid accent line at full opacity, whatever its
/// source. At rest an OSC 8 link is dotted: its text need not look like a
/// link, so the line is its only cue. A detected URL or path rests with no
/// line unless `link-underline = always`, which draws a thin dim one, so a
/// screen full of URLs stays quiet and the hovered link stands out.
pub(crate) fn link_decoration(
    link: &LinkRect,
    mode: kettle_config::LinkUnderline,
) -> Option<(bool, f32, f32)> {
    if link.hover {
        Some((false, 1.5, 1.0))
    } else if link.explicit || mode == kettle_config::LinkUnderline::Always {
        Some((link.explicit, LINK_REST_THICKNESS, 0.55))
    } else {
        None
    }
}

#[cfg(test)]
mod highlight_reach_tests {
    use super::*;

    #[test]
    fn runs_reach_over_their_right_to_left_ink_only_up_to_their_neighbours() {
        let (ox, cw) = (5.0, 10.0);
        let mut drawn = vec![None; 10];
        // Run 0..=1: its left cell overhangs past the pane's left edge.
        drawn[0] = Some((-3.0, 15.0));
        drawn[1] = Some((15.0, 25.0));
        // Run 3..=4 overhangs both ends, into the gap and toward run 6..=7.
        drawn[3] = Some((28.0, 40.0));
        drawn[4] = Some((45.0, 72.0));
        // Run 6..=7 is left-to-right text, whose overhang never counts.
        drawn[6] = Some((60.0, 90.0));
        let cells = [
            (2, 0, true),
            (2, 1, true),
            (2, 3, true),
            (2, 4, true),
            (2, 6, false),
            (2, 7, false),
        ];
        let mut reach = HighlightReach::default();
        reach.add_row(&cells, &drawn, (ox, cw), (0.0, 200.0));
        let fill = |first: usize, last: usize| {
            rect(
                ox + first as f32 * cw,
                0.0,
                (last + 1 - first) as f32 * cw,
                10.0,
                Rgb::new(0, 0, 0),
                1.0,
            )
        };
        let widened = |first: usize, last: usize| {
            let mut quad = fill(first, last);
            let moved = reach.widen(&mut quad, 2, first, last);
            (quad.pos[0], quad.pos[0] + quad.size[0], moved)
        };
        assert_eq!(
            widened(0, 1),
            (0.0, 25.0, [Some(0.0), None]),
            "clipped to the pane"
        );
        assert_eq!(
            widened(3, 4),
            (28.0, 65.0, [Some(28.0), Some(65.0)]),
            "short of 6..=7"
        );
        assert_eq!(widened(6, 7), (65.0, 85.0, [None, None]));
        // A one-cell fill at a run's end reaches with the run.
        assert_eq!(widened(4, 4), (45.0, 65.0, [None, Some(65.0)]));
        // Two runs reaching into the same one-cell gap, 15..25, overlap over
        // 18..22 and meet at its middle.
        let mut gap = vec![None; 3];
        gap[0] = Some((5.0, 22.0));
        gap[2] = Some((18.0, 35.0));
        reach.add_row(&[(5, 0, true), (5, 2, true)], &gap, (ox, cw), (0.0, 200.0));
        let (mut before, mut after) = (fill(0, 0), fill(2, 2));
        assert_eq!(reach.widen(&mut before, 5, 0, 0), [None, Some(20.0)]);
        assert_eq!(reach.widen(&mut after, 5, 2, 2), [Some(20.0), None]);
        assert_eq!(before.pos[0] + before.size[0], after.pos[0]);
        // Every other fill is untouched, bit for bit.
        for (row, first, last) in [(3, 0, 0), (3, 4, 4), (2, 1, 1), (2, 6, 6)] {
            let mut quad = fill(first, last);
            let before = (quad.pos, quad.size);
            assert_eq!(reach.widen(&mut quad, row, first, last), [None; 2]);
            assert_eq!((quad.pos, quad.size), before, "row {row} {first}..={last}");
        }
    }

    #[test]
    fn text_drawn_across_a_whole_run_reaches_on_past_it() {
        let (ox, cw) = (5.0, 10.0);
        let mut drawn = vec![None; 10];
        // Column 0's ligature is drawn over the one-cell runs at columns 2
        // and 5, ending in column 6; column 9's reaches back past column 3.
        drawn[0] = Some((5.0, 72.0));
        drawn[9] = Some((22.0, 105.0));
        let mut reach = HighlightReach::default();
        let cells = [(0, 0, true), (0, 2, false), (0, 5, false), (0, 8, false)];
        reach.add_row(&cells, &drawn, (ox, cw), (0.0, 200.0));
        reach.add_row(
            &[(1, 3, false), (1, 9, true)],
            &drawn,
            (ox, cw),
            (0.0, 200.0),
        );
        let widened = |row: i32, column: usize| {
            let mut quad = rect(
                ox + column as f32 * cw,
                0.0,
                cw,
                10.0,
                Rgb::new(0, 0, 0),
                1.0,
            );
            reach.widen(&mut quad, row, column, column);
            (quad.pos[0], quad.pos[0] + quad.size[0])
        };
        // Each fill reaches the next run, and the last one under the ink
        // takes the rest of it: 5..72 is covered without a gap.
        assert_eq!(widened(0, 0), (5.0, 25.0));
        assert_eq!(widened(0, 2), (25.0, 55.0));
        assert_eq!(widened(0, 5), (55.0, 72.0));
        assert_eq!(widened(0, 8), (85.0, 95.0), "past the ink");
        // Leftward the same way: 22..105 is covered.
        assert_eq!(widened(1, 3), (22.0, 45.0));
        assert_eq!(widened(1, 9), (45.0, 105.0));
    }
}

/// The leftmost visual column of the OSC 8 link whose dotted underline is
/// being drawn, kept across that link's cells. On a bidi row the column comes
/// from the link's visual runs, which allocate and sort one entry per cell, so
/// computing it per cell made a wide link quadratic in its width.
#[derive(Default)]
struct DottedLinkOrigin(Option<(usize, usize)>);

impl DottedLinkOrigin {
    /// The origin of the link at `link_index`, computed once per link.
    fn get(&mut self, link_index: usize, compute: impl FnOnce() -> usize) -> usize {
        match self.0 {
            Some((index, vcol)) if index == link_index => vcol,
            _ => {
                let vcol = compute();
                self.0 = Some((link_index, vcol));
                vcol
            }
        }
    }
}

#[cfg(test)]
mod dotted_link_origin_tests {
    use super::DottedLinkOrigin;

    /// Every cell of a link gets the origin of its own link, computed once
    /// per link however wide it is.
    #[test]
    fn each_link_computes_its_origin_once() {
        let mut origin = DottedLinkOrigin::default();
        let mut computed = Vec::new();
        let mut seen = Vec::new();
        for (link_index, width, vcol) in [(1, 6400, 40), (2, 3, 7), (5, 1, 0)] {
            for _ in 0..width {
                seen.push(origin.get(link_index, || {
                    computed.push(link_index);
                    vcol
                }));
            }
        }

        assert_eq!(computed, [1, 2, 5]);
        assert_eq!(seen.len(), 6404);
        assert!(seen[..6400].iter().all(|&v| v == 40));
        assert_eq!(&seen[6400..], [7, 7, 7, 0]);
    }
}

#[cfg(test)]
mod link_decoration_tests {
    use super::*;
    use kettle_config::LinkUnderline;
    #[test]
    fn detected_explicit_and_hovered_links_have_distinct_decorations() {
        let mut link = LinkRect {
            col: 0,
            row: 0,
            width: 8,
            hover: false,
            explicit: false,
        };
        assert_eq!(link_decoration(&link, LinkUnderline::Hover), None);
        assert_eq!(
            link_decoration(&link, LinkUnderline::Always),
            Some((false, 1.0, 0.55))
        );
        link.explicit = true;
        for mode in [LinkUnderline::Hover, LinkUnderline::Always] {
            assert_eq!(link_decoration(&link, mode), Some((true, 1.0, 0.55)));
        }
        link.hover = true;
        for mode in [LinkUnderline::Hover, LinkUnderline::Always] {
            assert_eq!(link_decoration(&link, mode), Some((false, 1.5, 1.0)));
        }
        link.explicit = false;
        for mode in [LinkUnderline::Hover, LinkUnderline::Always] {
            assert_eq!(link_decoration(&link, mode), Some((false, 1.5, 1.0)));
        }
    }
}

pub(crate) fn unfocused_cursor_shape(
    shape: alacritty_terminal::vte::ansi::CursorShape,
    focused: bool,
    style: kettle_config::CursorUnfocusedStyle,
) -> alacritty_terminal::vte::ansi::CursorShape {
    use alacritty_terminal::vte::ansi::CursorShape;
    use kettle_config::CursorUnfocusedStyle;
    if focused || shape == CursorShape::Hidden {
        return shape;
    }
    match style {
        CursorUnfocusedStyle::Hollow => CursorShape::HollowBlock,
        CursorUnfocusedStyle::Hidden => CursorShape::Hidden,
        CursorUnfocusedStyle::Unchanged => shape,
    }
}

pub(crate) fn ime_cursor_shape(
    shape: alacritty_terminal::vte::ansi::CursorShape,
) -> alacritty_terminal::vte::ansi::CursorShape {
    use alacritty_terminal::vte::ansi::CursorShape;
    match shape {
        CursorShape::Hidden => CursorShape::Hidden,
        _ => CursorShape::Beam,
    }
}

/// What a pane does with broadcast input this frame. The UI derives it from
/// the window's broadcast scope (`compute_broadcast_targets`), so the renderer
/// never re-derives a scope.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PaneBroadcast {
    /// Broadcast input does not reach this pane: it keeps its normal border.
    #[default]
    Off,
    /// The focused pane while broadcast is on: what is typed here is sent.
    Sending,
    /// A pane that receives what is typed in the sending pane.
    Receiving,
}

/// One tiled pane to draw this frame.
pub struct PaneView<'a> {
    /// Process-global pane id. Used to keep renderer caches attached to the
    /// same terminal pane across split reorders and tab/window moves.
    pub id: u64,
    /// Pixel rect `(x, y, w, h)` within the surface: the pane's whole
    /// leaf, its titlebar and preview lane included.
    pub rect: (f32, f32, f32, f32),
    /// The pane's terminal within `rect`: its grid with the padding around
    /// it, clear of its titlebar and preview lane. Everything drawn from the
    /// terminal's cells is placed and clipped by this.
    pub terminal: (f32, f32, f32, f32),
    /// The pane's titlebar strip within `rect`, when it shows one.
    pub titlebar: Option<(f32, f32, f32, f32)>,
    /// Raw terminal state captured under the Term lock by `redraw` (µs-scale
    /// flat copy, pooled per window), borrowed here so the whole GPU frame
    /// runs with the lock released and the PTY reader never stalls behind
    /// shaping/acquire/present.
    pub snap: &'a PaneSnapshot,
    /// Per-pane registration; diagnostic snapshots may omit it.
    pub inline_cards: Option<&'a InlineCards>,
    pub tr: Translator,
    pub focused: bool,
    /// Decoded images placed in this pane (Sixel / kitty / iTerm2).
    ///
    /// Borrowed: the backing `Vec` lives in the per-frame
    /// `metas` collection for the whole frame — exactly like `snap` borrows
    /// the pooled snapshot — so the renderer reads it without a second
    /// per-pane clone.
    pub images: &'a [kettle_core::Placement],
    /// Terminator parity, per-pane-titlebar: the pane's title —
    /// rendered into the titlebar background quad (see
    /// `pick_titlebar_bg`) when cfg.show_titlebar = true. Borrowed
    /// from `metas`.
    pub title: &'a str,
    /// Prefix badges that belong immediately before the semantic title, such as
    /// `[RO] ` and the configured agent badge. Kept separate from `title` so
    /// cwd/path-aware fitting can replace only the title body.
    pub title_prefix: &'a str,
    /// Authoritative cwd-derived path for title fitting, when the app can
    /// prove the pane title is a placeholder or an already-truncated cwd
    /// suffix. Home-abbreviated by the caller.
    pub title_path: Option<&'a str>,
    /// Terminator parity, per-pane-titlebar: pane terminal size in
    /// cols × rows. Appended to the titlebar title text as `WxH`
    /// unless cfg.title_hide_sizetext is true.
    pub size_cols: u16,
    pub size_rows: u16,
    /// Terminator parity: bell-state indicator for the pane. When
    /// true and cfg.icon_bell is also true, a small dot renders in
    /// the titlebar.
    pub bell: bool,
    /// Remaining visual-bell flash for this pane, 1.0 the frame it rang
    /// down to 0.0 when the flash has decayed. Scales the configured
    /// `bell-flash-intensity` lightness step; only the pane that rang
    /// flashes, so a bell in a sibling split tells you which one it was.
    pub bell_flash: f32,
    /// Terminator parity, titlebar: optional named broadcast group.
    /// When `Some(name)`, the titlebar prefixes `[name]` (group
    /// label in brackets) before the pane title. Borrowed from
    /// `metas`.
    pub group_name: Option<&'a str>,
    /// Whether this pane sends or receives broadcast input; drives its
    /// border and per-pane titlebar colours.
    pub broadcast: PaneBroadcast,
}

/// The foreground glyph drawn on top of a focused solid block cursor this
/// frame. It is rendered in its own tiny renderer and 1-line buffer rather than
/// recolored into the pane text buffer, so a cursor blink does not mutate the
/// pane buffer and force the expensive whole-viewport `prepare`. The glyph
/// bitmap is already in the atlas (it is part of the visible pane text), so the
/// 1-glyph prepare never grows it.
pub(crate) struct PendingCursorGlyph {
    /// Surface-pixel top-left of the cursor cell.
    pub(crate) x: f32,
    pub(crate) y: f32,
    /// Owning row baseline, relative to the cursor cell top.
    pub(crate) row_baseline: f32,
    /// The character under the cursor (drawn in `color`).
    pub(crate) ch: char,
    /// Base plus the snapshot's bounded attached marks.
    pub(crate) text: String,
    /// Whether that cell carried an explicit U+FE0F. The cursor pass makes the
    /// same presentation choice the pane does and has to make it on the same
    /// evidence: `ch` alone cannot show a variation selector, so a qualified
    /// sequence would draw in colour underneath and monochrome on top.
    pub(crate) emoji_qualified: bool,
    pub(crate) attrs: AttrsOwned,
    /// Cursor foreground (theme `cursor_text`, or the cell bg under an OSC 12
    /// runtime cursor color so the inverted glyph follows reverse-video).
    pub(crate) color: Rgb,
    /// Pane rect `(x, y, w, h)`, narrowed to the cell for clustered text.
    pub(crate) clip: (f32, f32, f32, f32),
    /// The pane's positioned images when a mark moved or Arabic join sides
    /// require anchored glyphs and connectors (`batching::moved_cell_images`).
    /// The cursor draws these in `color` instead of the shaped `text`.
    pub(crate) marks: Vec<super::batching::CellImage>,
    /// The cell's glyph when Kettle draws it itself (box drawing, blocks,
    /// Powerline, braille), in `color`. The glyph pipeline draws it from the
    /// same mask as the pane, so this pass prepares no glyphon text for it;
    /// `ch` and `text` name it for the damage key.
    pub(crate) builtin: Option<BuiltinCell>,
    /// The cell's emoji cluster or fitted symbol, which the glyph pipeline
    /// draws from the pane's own images, so the cursor cannot change its size
    /// or crop.
    pub(crate) emoji: Option<EmojiCursorCell>,
}

/// An emoji cluster's images, or a symbol fitted to its cell, in the uploaded
/// pane instances: the pane's terminal rect, the cluster's buffer line
/// (viewport row) and grid column, and the instance range.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PaneEmojiCell {
    pub(crate) pane: [f32; 4],
    pub(crate) line: usize,
    pub(crate) column: usize,
    pub(crate) instances: std::ops::Range<u32>,
}

/// The emoji cluster under a block cursor, by the same address as
/// [`PaneEmojiCell`] (without the instances, which the upload decides).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct EmojiCursorCell {
    pub(crate) pane: [f32; 4],
    pub(crate) line: usize,
    pub(crate) column: usize,
}

/// The images the block cursor redraws for the emoji cluster at `cell`: the
/// pane's own uploaded `instances` of it, a monochrome one in the cursor text
/// `color`, with the pane rect that clips them and their instance range.
/// `None`, leaving the cell to the glyphon cursor pass, when the pane drew no
/// emoji cluster there or drew it as more images than the cursor buffer holds.
pub(crate) fn emoji_cursor_images(
    cells: &[PaneEmojiCell],
    instances: &[super::GlyphInstance],
    cell: EmojiCursorCell,
    color: Rgb,
) -> Option<(Vec<super::GlyphInstance>, [f32; 4], std::ops::Range<u32>)> {
    let images = cells.iter().find(|images| {
        images.pane == cell.pane && images.line == cell.line && images.column == cell.column
    })?;
    let range = images.instances.clone();
    if range.is_empty() || range.len() > super::glyphpipe::MAX_CURSOR_GLYPHS {
        return None;
    }
    let mut glyphs = instances
        .get(range.start as usize..range.end as usize)?
        .to_vec();
    for glyph in &mut glyphs {
        if glyph.kind == 1 {
            glyph.color = [
                f32::from(color.r) / 255.0,
                f32::from(color.g) / 255.0,
                f32::from(color.b) / 255.0,
                1.0,
            ];
        }
    }
    Some((glyphs, cell.pane, range))
}

pub(crate) fn invalidate_pane_titlebar_texts(texts: &mut [String]) {
    texts.iter_mut().for_each(String::clear);
}

pub(crate) fn cursor_glyph_top(cell_top: f32, row_baseline: f32, buffer: &TextBuffer) -> f32 {
    let own_baseline = buffer.layout_runs().next().map_or(0.0, |run| run.line_y);
    cell_top + row_baseline - own_baseline
}

/// The last successfully prepared cursor, including which renderer owns it.
#[derive(Default)]
pub(crate) struct CursorGlyphCache {
    pub(crate) key: Option<u64>,
    pub(crate) pane_emoji: bool,
}

impl CursorGlyphCache {
    pub(crate) fn changed(&self, key: Option<u64>, pane_emoji: bool) -> bool {
        self.key != key || self.pane_emoji != pane_emoji
    }

    pub(crate) fn record(&mut self, key: Option<u64>, pane_emoji: bool) {
        self.key = key;
        self.pane_emoji = pane_emoji;
    }

    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }
}

pub(crate) fn cursor_glyph_damage_key(
    cursor: Option<&PendingCursorGlyph>,
    metrics: Metrics,
    family: &str,
) -> Option<u64> {
    use std::hash::{Hash, Hasher};

    let cursor = cursor?;
    let mut hash = std::hash::DefaultHasher::new();
    cursor.x.to_bits().hash(&mut hash);
    cursor.y.to_bits().hash(&mut hash);
    cursor.row_baseline.to_bits().hash(&mut hash);
    cursor.ch.hash(&mut hash);
    cursor.text.hash(&mut hash);
    cursor.emoji_qualified.hash(&mut hash);
    cursor.attrs.hash(&mut hash);
    cursor.color.r.hash(&mut hash);
    cursor.color.g.hash(&mut hash);
    cursor.color.b.hash(&mut hash);
    cursor.clip.0.to_bits().hash(&mut hash);
    cursor.clip.1.to_bits().hash(&mut hash);
    cursor.clip.2.to_bits().hash(&mut hash);
    cursor.clip.3.to_bits().hash(&mut hash);
    for image in &cursor.marks {
        (image.raster_key(), image.rect).hash(&mut hash);
    }
    metrics.font_size.to_bits().hash(&mut hash);
    metrics.line_height.to_bits().hash(&mut hash);
    family.hash(&mut hash);
    Some(hash.finish())
}

impl Renderer {
    /// Release the image layers holding animation sheets while the window
    /// skips redraws. The next frame rebuilds them from the surviving previews.
    pub fn discard_hidden_animations(&mut self) {
        for (_, viewer, _) in self.animation_slots.drain(..) {
            if viewer {
                self.viewer_img = None;
            } else {
                self.lane_img = None;
            }
            self.last_scene = None;
        }
    }

    /// Panes whose animation frame could not be uploaded in the last draw.
    pub fn failed_animation_panes(&self) -> impl Iterator<Item = u64> + '_ {
        self.animation_slots
            .iter()
            .filter_map(|&(pane, viewer, slot)| {
                let layer = if viewer {
                    &self.viewer_img
                } else {
                    &self.lane_img
                };
                let drawn = layer
                    .as_ref()
                    .is_some_and(|layer| layer.drawn_item_indices().any(|index| index == slot));
                (!drawn).then_some(pane)
            })
    }

    /// The cards the last frame drew, whether or not it reached the screen.
    pub fn drawn_cards(&self) -> &[PaintedCard] {
        &self.drawn_cards
    }

    /// The cards on screen: those the last presented frame drew.
    pub fn painted_cards(&self) -> &[PaintedCard] {
        &self.painted_cards
    }

    /// The cards on screen whose image the last presented frame showed: the
    /// poster reached the GPU, not only the card's frame and status.
    pub fn shown_cards(&self) -> impl Iterator<Item = &PaintedCard> + '_ {
        self.painted_cards
            .iter()
            .zip(&self.painted_shown)
            .filter_map(|(card, shown)| shown.then_some(card))
    }

    /// Put the frame's cards on screen, as presented: where each is, and
    /// whether its image showed.
    pub(crate) fn commit_painted_cards(&mut self) {
        debug_assert_eq!(self.drawn_cards.len(), self.card_scene.shown.len());
        self.painted_cards.clone_from(&self.drawn_cards);
        self.painted_shown.clone_from(&self.card_scene.shown);
        self.painted_bidi.clone_from(&self.drawn_bidi);
    }

    /// What this frame painted, kept aside while the frame is held for the
    /// compositor (a CPU window's deferred frame): it reaches
    /// [`Self::commit_painted_cards`]'s state only when the frame is
    /// committed, so a frame built meanwhile and not drawn cannot stand in
    /// for it.
    pub(crate) fn hold_painted(&self, scene: crate::cursor_patch::SceneFacts) -> HeldPaint {
        debug_assert_eq!(self.drawn_cards.len(), self.card_scene.shown.len());
        HeldPaint {
            cards: self.drawn_cards.clone(),
            shown: self.card_scene.shown.clone(),
            bidi: self.drawn_bidi.clone(),
            scene,
        }
    }

    /// A held frame reached the screen: what it painted is now on screen.
    pub(crate) fn commit_held_paint(&mut self, held: HeldPaint) {
        self.painted_cards = held.cards;
        self.painted_shown = held.shown;
        self.painted_bidi = held.bidi;
        self.last_scene = Some(held.scene);
        self.frames_presented += 1;
    }

    /// The bidi layout of viewport row `row` in the pane drawn at `terminal`
    /// on screen, or `None` when that row is shown in logical order.
    pub fn painted_row_bidi(
        &self,
        terminal: (f32, f32, f32, f32),
        row: usize,
    ) -> Option<&kettle_core::bidi::RowBidi> {
        self.painted_bidi
            .iter()
            .find(|painted| painted.terminal == terminal)
            .and_then(|painted| painted.row(row))
    }

    /// The card on screen under surface point (`x`, `y`), if any.
    pub fn card_at(&self, x: f32, y: f32) -> Option<PaintedCard> {
        self.painted_cards
            .iter()
            .rev()
            .find(|card| card.contains(x, y))
            .copied()
    }

    /// Build one pane's cells, cursor and text, and keep every quad it adds
    /// inside the pane's terminal: a snapshot can be briefly larger than a
    /// terminal that has just shrunk for its preview lane, and its extra
    /// rows must not paint over the lane or past the pane.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_pane(
        &mut self,
        idx: usize,
        pv: &PaneView<'_>,
        cfg: &Config,
        inactive: f32,
        family: &str,
        window_focused: bool,
        cursor_focused: bool,
        composing: bool,
        search_highlights: &[HighlightRect],
        links: &[LinkRect],
        quads: &mut Vec<QuadInstance>,
        decorations: &mut Vec<QuadInstance>,
        pane_bases: &mut Vec<QuadInstance>,
        card_frame: &inline_cards::CardFrame,
        card_base: &mut Vec<QuadInstance>,
        card_cursors: &mut Vec<QuadInstance>,
    ) -> bool {
        // One pane's quads, and its rows shaped or reused.
        kettle_core::profile_span!("build_pane", pane = pv.id);
        let starts = (
            quads.len(),
            pane_bases.len(),
            card_base.len(),
            card_cursors.len(),
            decorations.len(),
        );
        let text_changed = self.build_pane_cells(
            idx,
            pv,
            cfg,
            inactive,
            family,
            window_focused,
            cursor_focused,
            composing,
            search_highlights,
            links,
            quads,
            decorations,
            pane_bases,
            card_frame,
            card_base,
            card_cursors,
        );
        clip_quads(&mut quads[starts.0..], pv.terminal);
        clip_quads(&mut decorations[starts.4..], pv.terminal);
        clip_quads(&mut pane_bases[starts.1..], pv.terminal);
        clip_quads(&mut card_base[starts.2..], pv.terminal);
        clip_quads(&mut card_cursors[starts.3..], pv.terminal);
        text_changed
    }

    /// Build one pane's text buffer + background/cursor/selection/search quads.
    #[allow(clippy::too_many_arguments)]
    fn build_pane_cells(
        &mut self,
        idx: usize,
        pv: &PaneView<'_>,
        cfg: &Config,
        inactive: f32,
        family: &str,
        window_focused: bool,
        cursor_focused: bool,
        composing: bool,
        search_highlights: &[HighlightRect],
        links: &[LinkRect],
        quads: &mut Vec<QuadInstance>,
        decorations: &mut Vec<QuadInstance>,
        pane_bases: &mut Vec<QuadInstance>,
        card_frame: &inline_cards::CardFrame,
        card_base: &mut Vec<QuadInstance>,
        card_cursors: &mut Vec<QuadInstance>,
    ) -> bool {
        // True iff this pane mutated its text buffer this frame (a row
        // reshaped, or the line count changed). When no pane changed, chrome
        // text is identical, and no overlay is open, `render_frame_with_status`
        // skips the whole-viewport glyphon `prepare` and re-renders the cached
        // glyph vertices. A cursor blink that doesn't touch text
        // (bar/underline/hollow, or any steady cursor) therefore costs no
        // reshape and no glyph re-encode.
        let mut text_changed = false;
        let theme = &cfg.theme;
        let (_, _, rw, rh) = pv.terminal;
        let (ox, oy) = pane_grid_origin(pv.terminal, (cfg.padding_x, cfg.padding_y));
        let cw = self.cell_w;
        let ch = self.cell_h;
        // Everything below reads the lock-free snapshot captured by `redraw`,
        // so the Term mutex is not held while we process it.
        let snap = pv.snap;
        let term_colors = &snap.colors;
        let cols = snap.columns;
        // Rows with right-to-left text are drawn in bidi display order: the
        // walk below stays logical, and every x it computes goes through the
        // row's visual column.
        self.pane_bidi[idx].update(snap, cfg.bidi);
        let row_maps = self.pane_bidi[idx].rows();
        let row_map = |vrow: i32| {
            usize::try_from(vrow)
                .ok()
                .and_then(|row| row_maps.get(row))
                .and_then(Option::as_deref)
        };
        let vis = |vrow: i32, col: usize| row_map(vrow).map_or(col, |map| map.visual(col));
        // Highlight foregrounds resolve against the fill painted below them.
        let selection_range = snap.selection;
        // Snapshot cells + selection carry
        // GRID-ABSOLUTE lines (negative when scrolled into history); the per-cell
        // bg/underline/strikeout quads and the selection-bg quad position by
        // VIEWPORT row, so convert with `viewport_row = grid_line + display_offset`
        // (alacritty's `point_to_viewport`). The text itself flows correctly off
        // relative line-break deltas, so only the quad Y needs this. No-op when
        // not scrolled (display_offset == 0).
        let display_off = snap.display_offset as i32;
        let screen_rows = snap.screen_lines as i32;
        let default_bg = color::pane_background(theme, term_colors);
        // A dimmed split's cell backgrounds show through the pane dimmer, while
        // its highlight fills are painted above it: highlights resolve against
        // the background as shown.
        let linear = self.config.format.is_srgb();
        let shown = |bg: Rgb| {
            if inactive > 0.0 {
                color::over(bg, theme.background, f64::from(inactive), linear)
            } else {
                bg
            }
        };
        let selection_fills = super::theme::PaneSelectionFills::new(
            theme,
            shown(default_bg),
            self.selection_backdrop_alpha,
            &mut self.minimum_contrast_cache,
        );
        let selection_bg = selection_fills.row(window_focused);
        let fill_contrast = if window_focused {
            SELECTION_CONTRAST
        } else {
            INACTIVE_SELECTION_CONTRAST
        };
        let mut outline_backdrops = selection_fills.outline(theme, window_focused).map(|_| {
            (
                selection_fills.outline_backdrop(),
                selection_fills.outline_backdrop(),
            )
        });
        let mut links: Vec<_> = links.iter().collect();
        links.sort_unstable_by_key(|link| (link.row, link.col));
        let dim_bg = if term_colors.reverse_video() {
            default_bg
        } else {
            theme.background
        };

        let bw = if cfg.handle_size < 0 {
            1.0
        } else {
            cfg.handle_size as f32
        };
        if let Some((bx, by, bwid, bhgt)) = pane_backdrop_rect(pv.terminal, bw) {
            let backdrop = rect(
                bx,
                by,
                bwid,
                bhgt,
                default_bg,
                composed_bg_alpha(cfg) as f32,
            );
            if background_has_wallpaper(cfg) {
                quads.push(backdrop);
            } else {
                pane_bases.push(backdrop);
            }
        }

        let fallback_clip = pane_backdrop_rect(pv.terminal, bw).and_then(|body| {
            inline_image_clip(body, (ox, oy), (cols, snap.screen_lines), (cw, ch))
        });

        // Take the pooled scratch (with last frame's String
        // buffers) instead of allocating fresh. `n` is the LOGICAL run count;
        // `spans` may hold extra slots from a busier prior frame, which we reuse
        // (clear + refill) before falling back to a push. Stored back to `self`
        // at the end of this method so the capacity recycles next frame.
        let mut spans = std::mem::take(&mut self.span_scratch);
        let mut span_line_breaks = std::mem::take(&mut self.span_breaks_scratch);
        span_line_breaks.clear();
        let mut n = 0usize;
        let mut cur_row = 0i32;
        let mut saw_styled_text = false;
        // The style of the run currently being appended to (`spans[n - 1]`), or
        // `None` when the next char must open a new run.
        let mut cur: Option<(Rgb, bool, bool)> = None;
        let mut search_highlight_cursor = 0usize;
        // Grapheme rows and bidi rows place each glyph by its cell's metadata
        // (a bidi row's cells carry their visual column).
        let bidi_rows = row_maps.iter().any(Option::is_some);
        let mut cell_positions: Vec<Option<Vec<CellGlyphSpan>>> =
            if snap.has_graphemes() || bidi_rows {
                vec![None; screen_rows.max(0) as usize]
            } else {
                Vec::new()
            };
        for (row, map) in row_maps.iter().enumerate() {
            if map.is_some()
                && let Some(positions) = cell_positions.get_mut(row)
            {
                positions.get_or_insert_with(Vec::new);
            }
        }
        if !cell_positions.is_empty() {
            // Mode 2027 flags every printed cell, but on the grid renderer a
            // row of single ASCII scalars draws exactly as it does with the
            // mode off (see
            // `grapheme_mode_draws_single_scalar_cells_as_without_it`), so
            // only a grapheme row that holds some other cell is placed cell
            // by cell. Per-cell spans make shaping the row several times
            // dearer, and full-screen output is mostly such rows. The legacy
            // renderer places a row without cell metadata continuously, so
            // there every grapheme row keeps its cells.
            let whole_ascii_rows = cfg.text_renderer == TextRendererMode::Grid;
            let mut grapheme_rows = vec![(false, !whole_ascii_rows); cell_positions.len()];
            for cell in &snap.cells {
                if let Ok(row) = usize::try_from(cell.line + display_off)
                    && let Some((grapheme, other)) = grapheme_rows.get_mut(row)
                {
                    *grapheme |= cell.flags.contains(Flags::GRAPHEME);
                    *other |= !cell.c.is_ascii()
                        || !cell.zerowidth().is_empty()
                        || cell.flags.intersects(
                            Flags::WIDE_CHAR
                                | Flags::WIDE_CHAR_SPACER
                                | Flags::LEADING_WIDE_CHAR_SPACER,
                        );
                }
            }
            for (positions, (grapheme, other)) in cell_positions.iter_mut().zip(grapheme_rows) {
                if grapheme && other {
                    positions.get_or_insert_with(Vec::new);
                }
            }
        }
        let mut row_bytes = 0;

        // Terminator parity, cursor_fg_color / cursor_bg_color: a
        // focused SOLID block cursor renders the block in `theme.cursor`
        // (cursor-color / cursor-bg-color) with the glyph UNDER it recolored to
        // `theme.cursor_text` (cursor-fg-color) — the standard "inverted cursor"
        // model. Identify that grid-absolute cell so the span builder recolors
        // exactly its glyph. Only the full Block shape covers the glyph (beam /
        // underline leave it visible, so they aren't recolored).
        use alacritty_terminal::vte::ansi::CursorShape as EShape;
        let cp = snap.cursor.point;
        // The terminal engine owns the scrollback-aware vi cursor point. Give
        // it a stable hollow shape regardless of the application's current
        // DECSCUSR cursor style so vi mode remains visually distinct without a
        // second, viewport-relative cursor model in the UI.
        let shape = if snap.vi_mode {
            EShape::HollowBlock
        } else {
            snap.cursor.shape
        };
        let shape = if composing {
            ime_cursor_shape(shape)
        } else {
            shape
        };
        let shape = unfocused_cursor_shape(shape, cursor_focused, cfg.cursor_unfocused_style);
        let cvrow = cp.line.0 + display_off;
        // Built in its on phase whatever the blink phase: the off phase skips
        // the cursor's quads at draw time (`cursor_quad_range`), so a blink
        // changes no uploaded instance and no prepared text.
        let base_draw_cursor = shape != EShape::Hidden && (0..screen_rows).contains(&cvrow);
        // Codex's native-Windows cursor compatibility shim applies to the
        // application's writing cursor, never to the user-controlled vi
        // cursor.
        let draw_cursor = !card_frame.suppress_point(snap, cp.line.0, cp.column.0)
            && if snap.vi_mode {
                base_draw_cursor
            } else {
                cursor_policy::cursor_draw_allowed(
                    snap,
                    cvrow,
                    base_draw_cursor,
                    cfg!(target_os = "windows"),
                )
            };
        let recolor_cursor_cell: Option<(i32, usize)> = {
            if draw_cursor && !snap.vi_mode && shape == EShape::Block {
                Some((cp.line.0, cp.column.0))
            } else {
                None
            }
        };
        // A wide (CJK/emoji) glyph under the cursor needs
        // a TWO-cell block — recoloring the glyph to cursor_text while the
        // 1-cell block covered only its left half left the right half drawn
        // in cursor_text on the default bg (invisible on Mocha, where
        // cursor_text == background). And a cursor parked on the SPACER half
        // re-anchors to the lead glyph one cell left. Discovered during the
        // cell walk (the display iterator is single-pass); `None` = narrow
        // cell, draw as before.
        let mut cursor_wide_quad: Option<(usize, f32)> = None;
        // Capture the glyph under a focused solid block cursor (with its
        // color) and draw it in the dedicated cursor-glyph pass on top of the
        // block. Recoloring it in the pane text buffer would dirty the cursor
        // row's shaping cache every blink and force a whole-viewport
        // re-prepare. This way the buffer stays byte-identical across a blink,
        // so the prepare is skipped.
        let mut cursor_glyph_capture: Option<(char, Rgb, &[char], AttrsOwned, bool)> = None;
        let mut cursor_builtin: Option<BuiltinCell> = None;
        // This pane's built-in glyph cells, refilled every frame into last
        // frame's allocation.
        let mut builtins = std::mem::take(&mut self.pane_builtins[idx]);
        builtins.clear();
        let mut fallback_run = None;
        // Per-cell fills, each with its viewport row and visual column.
        let mut search_quads = Vec::new();
        let mut highlight_decorations = Vec::new();
        let mut selection_cell_fills = Vec::new();
        // The highlighted cells of rows drawn in bidi order or holding Arabic
        // text: viewport row, visual column, and whether the cell is
        // right-to-left or Arabic text, whose drawn width its highlight
        // follows.
        let mut bidi_highlights = Vec::new();
        // Rows without a layout whose Arabic text is not strong right to
        // left, such as U+FDFD drawn many cells wide. Like the layouts, only
        // the normal screen with `bidi` on has them.
        let mut arabic_rows = Vec::new();
        if cfg.bidi
            && !snap.alt_screen
            && (selection_range.is_some() || !search_highlights.is_empty())
        {
            arabic_rows.resize(screen_rows.max(0) as usize, false);
            for cell in &snap.cells {
                if super::bidi_rows::is_arabic(cell.c)
                    && let Ok(row) = usize::try_from(cell.line + display_off)
                    && let Some(arabic) = arabic_rows.get_mut(row)
                {
                    *arabic = true;
                }
            }
        }

        // A link's cells are adjacent in this loop, so each link computes the
        // dotted underline's origin once instead of once per cell.
        let mut dotted_link_origin = DottedLinkOrigin::default();
        for (snapshot_index, sc) in snap.cells.iter().enumerate() {
            let row = sc.line;
            let col = sc.col;
            // Viewport row for quad placement; `row` (grid-absolute,
            // negative when scrolled) stays for the relative line-break deltas.
            let vrow = row + display_off;
            let map = row_map(vrow);
            let vcol = map.map_or(col, |map| map.visual(col));
            if row != cur_row {
                row_bytes = 0;
                cur = None; // runs never span a line break
                for _ in cur_row..row {
                    span_line_breaks.push(n);
                }
                cur_row = row;
            }

            let card_cell = card_frame.cell(snap, snapshot_index);
            let owned_cell = !matches!(card_cell, inline_cards::CardCell::Ordinary);
            let (fg_spec, bg_spec, flags) = if owned_cell {
                (sc.fg, sc.bg, Flags::empty())
            } else {
                color::special_attributes(sc.fg, sc.bg, sc.flags, theme, term_colors)
            };
            // Terminator parity, terminatorlib/config.py:111
            // `allow_bold`: when false, suppress bold attr entirely.
            // Useful on fonts without a bold companion.
            let bold = cfg.allow_bold && flags.contains(Flags::BOLD);
            let (raw_fg, raw_bg) = if flags.contains(Flags::INVERSE) {
                (bg_spec, fg_spec)
            } else {
                (fg_spec, bg_spec)
            };
            let raw_fg = if bold && cfg.bold_is_bright {
                color::bright_for_bold(raw_fg)
            } else {
                raw_fg
            };
            let mut fg = if owned_cell {
                theme.foreground
            } else {
                color::resolve(raw_fg, theme, term_colors)
            };
            let bg = if matches!(card_cell, inline_cards::CardCell::Inactive { .. }) {
                crate::theme::solid_blend(theme.foreground, theme.background, 6)
            } else if owned_cell {
                theme.background
            } else {
                color::resolve(raw_bg, theme, term_colors)
            };
            let selected = selection_range.is_some_and(|r| r.contains(sc.point()));
            let italic = flags.contains(Flags::ITALIC);
            saw_styled_text |= bold || italic;
            let hidden = flags.contains(Flags::HIDDEN);
            let mut dc = card_cell.glyph(sc.c, hidden);
            // A mirrored bracket or an Arabic contextual form, worked out in
            // logical order; the shaper then runs left to right.
            if !owned_cell
                && !hidden
                && let Some(shown) = map.and_then(|map| map.display_char(col))
            {
                dc = shown;
            }
            // Cells reordered next to each other were not neighbours in the
            // text: a zero-width non-joiner after a right-to-left cell keeps
            // a font ligature from joining across that seam.
            let guard = map.is_some_and(|map| map.guard_after(col));
            let mut marks: &[char] = if hidden || owned_cell {
                &[]
            } else {
                sc.zerowidth()
            };
            let text_presentation = flags.contains(Flags::GRAPHEME)
                && marks
                    .iter()
                    .rev()
                    .find(|&&c| matches!(c, '\u{fe0e}' | '\u{fe0f}'))
                    == Some(&'\u{fe0e}');
            let text_family = if text_presentation {
                let family = self.grapheme_text_cache.resolve(
                    &mut self.font_system,
                    cfg.family_for(bold, italic),
                    dc,
                    marks,
                );
                if family.is_none() {
                    dc = '\u{fffd}';
                    marks = &[];
                }
                family
            } else {
                None
            };
            // Box drawing, blocks, Powerline and braille are drawn from the
            // cell's own rectangle (see `builtin_glyphs`), so the shaper gets
            // a blank in their place: the font's glyph is never drawn, never
            // joins a ligature and never picks a fallback face for the row.
            // A cell with marks or two columns keeps the font, which composes
            // them.
            let builtin = (cfg.builtin_box_drawing
                && !owned_cell
                && !hidden
                && marks.is_empty()
                && !flags.contains(Flags::WIDE_CHAR)
                && builtin_glyphs::is_builtin(dc))
            .then(|| {
                let edges = (
                    ox + vcol as f32 * cw,
                    oy + vrow as f32 * ch,
                    ox + (vcol + 1) as f32 * cw,
                    oy + (vrow + 1) as f32 * ch,
                );
                (dc, edges)
            });
            if builtin.is_some() {
                dc = ' ';
            }
            if let Ok(row) = usize::try_from(vrow)
                && let Some(Some(positions)) = cell_positions.get_mut(row)
            {
                let end = row_bytes
                    + dc.len_utf8()
                    + marks.iter().map(|c| c.len_utf8()).sum::<usize>()
                    + if guard { '\u{200C}'.len_utf8() } else { 0 };
                positions.push(CellGlyphSpan {
                    bytes: row_bytes..end,
                    cell: super::geometry::GridGlyphCell {
                        column: vcol,
                        width: if flags.contains(Flags::WIDE_CHAR) {
                            2
                        } else {
                            1
                        },
                        // Mode 2027 flags every printed cell, even a lone
                        // ASCII scalar. Only a cell with attached marks is
                        // a cluster; the rest draw as with the mode off, so
                        // a ligature or overhanging glyph keeps its ink.
                        clustered: flags.contains(Flags::GRAPHEME) && !marks.is_empty(),
                        text_presentation,
                        single_image: cluster_needs_single_image(flags, dc, marks),
                        // Joined Arabic cells reach their partners' edges.
                        joins: if owned_cell || hidden || builtin.is_some() {
                            Default::default()
                        } else {
                            map.map(|map| map.joins(col)).unwrap_or_default()
                        },
                    },
                    family: text_family.clone(),
                });
                row_bytes = end;
            }
            // The same search pair drives the match background quads and the
            // terminal glyphs above them. Active matches use the configured
            // search fg/bg; inactive matches reuse the theme selection pair.
            // `search_highlight_at` advances once through sorted visible spans,
            // so this adds no match-count multiplier to the hot cell walk.
            let search =
                search_highlight_at(search_highlights, &mut search_highlight_cursor, vrow, col);
            let highlight = match search {
                Some(active) => CellHighlight::Search(active),
                None if selected && !window_focused => CellHighlight::InactiveSelection,
                None if selected => CellHighlight::Selection,
                None => CellHighlight::None,
            };
            if !matches!(highlight, CellHighlight::None)
                && (map.is_some()
                    || usize::try_from(vrow)
                        .ok()
                        .and_then(|row| arabic_rows.get(row))
                        == Some(&true))
            {
                let reaches =
                    map.is_some_and(|map| map.is_rtl(col)) || super::bidi_rows::is_arabic(sc.c);
                bidi_highlights.push((vrow, vcol, reaches));
            }
            let highlight_bg = if matches!(highlight, CellHighlight::None) {
                bg
            } else {
                shown(bg)
            };
            let cell_background = selection_fills.cell(
                highlight,
                cfg,
                theme,
                highlight_bg,
                &mut self.minimum_contrast_cache,
            );
            if matches!(
                highlight,
                CellHighlight::Selection | CellHighlight::InactiveSelection
            ) && !super::theme::user_selection_colors(theme)
                && color::contrast_ratio(cell_background, highlight_bg) < fill_contrast
            {
                outline_backdrops = Some(outline_backdrops.map_or(
                    (highlight_bg, highlight_bg),
                    |(low, high)| {
                        let l = color::relative_luminance(highlight_bg);
                        (
                            if l < color::relative_luminance(low) {
                                highlight_bg
                            } else {
                                low
                            },
                            if l > color::relative_luminance(high) {
                                highlight_bg
                            } else {
                                high
                            },
                        )
                    },
                ));
            }
            if matches!(
                card_cell,
                inline_cards::CardCell::Neutral
                    | inline_cards::CardCell::Unknown
                    | inline_cards::CardCell::Inactive { .. }
            ) {
                let backdrop = match highlight {
                    CellHighlight::None => bg,
                    _ => cell_background,
                };
                if let Some(clip) = fallback_clip {
                    card_scene::append_fallback_background(
                        card_base,
                        &mut fallback_run,
                        row,
                        col,
                        backdrop,
                        [ox + vcol as f32 * cw, oy + vrow as f32 * ch, cw, ch],
                        clip,
                    );
                }
            }
            // Highlight ink resolves against the fill painted under it.
            fg = if matches!(highlight, CellHighlight::None) {
                resolved_cell_foreground_cached(
                    fg,
                    bg,
                    highlight,
                    (flags.contains(Flags::DIM), bold),
                    cfg,
                    theme,
                    &mut self.minimum_contrast_cache,
                )
            } else {
                resolved_highlight_foreground_cached(
                    fg,
                    cell_background,
                    highlight,
                    cfg,
                    theme,
                    &mut self.minimum_contrast_cache,
                )
            };
            if inactive > 0.0 && matches!(highlight, CellHighlight::None) {
                fg = self.chrome_colors.inactive(
                    fg,
                    cell_background,
                    dim_bg,
                    inactive,
                    self.config.format.is_srgb(),
                );
            }
            // Recolor the glyph sitting under a focused solid block cursor.
            // The second arm catches a cursor parked on the spacer half of a
            // wide glyph: the glyph lives one cell LEFT (the WIDE_CHAR lead),
            // and the block must cover both columns starting there.
            let lead_of_cursor_spacer =
                recolor_cursor_cell == Some((row, col + 1)) && flags.contains(Flags::WIDE_CHAR);
            if recolor_cursor_cell == Some((row, col)) || lead_of_cursor_spacer {
                if flags.contains(Flags::WIDE_CHAR) {
                    cursor_wide_quad = Some((col, 2.0));
                }
                // The glyph keeps its NORMAL `fg` in the pane buffer; the
                // cursor pass draws this recolored copy on top of the block.
                // See `color::cursor_glyph_color` for which colour and why.
                let cursor_fg = color::cursor_glyph_color(theme, term_colors, bg);
                // The same face as the pane's span for this cell.
                let symbol_face = if text_presentation {
                    text_family
                        .clone()
                        .or_else(|| self.text_symbol_family.map(std::sync::Arc::from))
                } else {
                    self.grapheme_text_cache.symbol_face(
                        &mut self.font_system,
                        cfg.family_for(bold, italic),
                        dc,
                        marks.contains(&'\u{FE0F}'),
                        self.text_symbol_family,
                    )
                };
                let mut attrs = run_attrs(cfg, &font_features(cfg), cursor_fg, bold, italic);
                if let Some(symbol_family) = symbol_face.as_deref() {
                    attrs = attrs.family(Family::Name(symbol_family));
                } else if let Some(emoji_family) = self
                    .emoji_family
                    .filter(|_| !text_presentation && super::fonts::emoji_presentation(dc, marks))
                {
                    // The same choice as the pane's span for this cell.
                    attrs = attrs
                        .family(Family::Name(emoji_family))
                        .weight(Weight::NORMAL)
                        .style(Style::Normal);
                }
                if cursor_focused {
                    // A symbol the grid may fit to its cell is looked up among
                    // the pane's drawn images like an emoji; one drawn as
                    // shaped is not among them and keeps the glyphon pass.
                    let emoji = builtin.is_none()
                        && ((!text_presentation && super::fonts::emoji_presentation(dc, marks))
                            || super::fonts::fitted_symbol(dc));
                    cursor_glyph_capture =
                        Some((dc, cursor_fg, marks, AttrsOwned::new(&attrs), emoji));
                    cursor_builtin =
                        builtin.map(|(glyph, edges)| BuiltinCell::new(glyph, edges, cursor_fg));
                } else {
                    fg = cursor_fg;
                }
            }

            if bg != default_bg {
                quads.push(rect(
                    ox + vcol as f32 * cw,
                    oy + vrow as f32 * ch,
                    cw,
                    ch,
                    bg,
                    1.0,
                ));
            }
            // The row's selection quad carries the pane's fill. A selected cell
            // that fill does not stand out from gets its own on top
            // (`PaneSelectionFills::cell`).
            if matches!(
                highlight,
                CellHighlight::Selection | CellHighlight::InactiveSelection
            ) && cell_background != selection_bg
            {
                selection_cell_fills.push((
                    rect(
                        ox + vcol as f32 * cw,
                        oy + vrow as f32 * ch,
                        cw,
                        ch,
                        cell_background,
                        1.0,
                    ),
                    vrow,
                    vcol,
                ));
            }
            if search.is_some() {
                search_quads.push((
                    rect(
                        ox + vcol as f32 * cw,
                        oy + vrow as f32 * ch,
                        cw,
                        ch,
                        cell_background,
                        1.0,
                    ),
                    vrow,
                    vcol,
                ));
            }
            // SGR 4 underline family / SGR 9 strikeout, both engine-tracked
            // (see the `sgr_underline_dim_strike` test).
            //
            // Underline color: SGR 58 (`\e[58;2;r;g;bm` / `[58;5;Nm`) sets
            // a per-cell `underline_color`, used by neovim spell-check to
            // draw red squiggles on otherwise-normal text. Resolve it via
            // the same path as fg/bg; fall back to `fg` when unset.
            //
            // Underline style: alacritty exposes five style bits (UNDERLINE,
            // DOUBLE_UNDERLINE, UNDERCURL, DOTTED_UNDERLINE, DASHED_UNDERLINE),
            // all reached via `Flags::ALL_UNDERLINES` and mutually exclusive
            // (alacritty_terminal clears the others whenever SGR 4 sets a new
            // sub-style; see `term/mod.rs`'s `Attr::Underline*` arms).
            // `push_underline_quads` draws each style as a distinct shape,
            // including DOUBLE_UNDERLINE's second line; see its doc comment
            // for the undercurl approximation's limits.
            let line_color = sc
                .underline_color
                .map(|c| {
                    let line = color::resolve(c, theme, term_colors);
                    if matches!(highlight, CellHighlight::None) {
                        self.chrome_colors.inactive(
                            line,
                            cell_background,
                            dim_bg,
                            inactive,
                            self.config.format.is_srgb(),
                        )
                    } else {
                        resolved_highlight_foreground_cached(
                            line,
                            cell_background,
                            highlight,
                            cfg,
                            theme,
                            &mut self.minimum_contrast_cache,
                        )
                    }
                })
                .unwrap_or(fg);
            let decoration_quads = if !matches!(highlight, CellHighlight::None) {
                &mut highlight_decorations
            } else if inactive > 0.0 {
                &mut *decorations
            } else {
                &mut *quads
            };
            push_cell_decorations(
                decoration_quads,
                (ox + vcol as f32 * cw, oy + vrow as f32 * ch, cw, ch),
                vcol,
                flags,
                fg,
                line_color,
            );
            // The link underline under this cell, if any.
            let link_index =
                links.partition_point(|link| (link.row as i32, link.col) <= (vrow, col));
            if let Some(link) = link_index.checked_sub(1).map(|index| links[index])
                && link.row as i32 == vrow
                && col < link.col.saturating_add(link.width)
                // OSC 8 links rest dotted, detected links rest with no line
                // unless `link-underline = always` draws a thin dim one, and the
                // hovered link is a solid accent line (`link_decoration`).
                && let Some((dotted, thickness, rest_alpha)) =
                    link_decoration(link, cfg.link_underline)
            {
                // Over a highlight the line keeps its shape but is drawn at the
                // resting weight in the cell's text colour at full strength, as
                // an SGR underline under that text would: link blue, the hover
                // accent or a heavier line would compete with the fill. It stays
                // drawn because an OSC 8 link's text need not look like a link.
                let (ink, alpha, thickness, target) = if matches!(highlight, CellHighlight::None) {
                    let ink = if link.hover {
                        self.ui_accent(cfg, theme)
                    } else {
                        theme.palette[4]
                    };
                    (ink, rest_alpha, thickness, &mut *quads)
                } else {
                    (fg, 1.0, LINK_REST_THICKNESS, &mut highlight_decorations)
                };
                let cell_x = ox + vcol as f32 * cw;
                let y = oy + (vrow + 1) as f32 * ch - thickness;
                if dotted {
                    // Dots keep one phase across the link's cells, from the
                    // link's leftmost drawn cell.
                    let step = (3.0 * self.scale).max(1.0);
                    let link_vcol = dotted_link_origin.get(link_index, || {
                        map.map_or(link.col, |map| {
                            map.visual_runs(link.col..=link.col + link.width.saturating_sub(1))
                                .first()
                                .map_or(link.col, |run| run.start)
                        })
                    });
                    let link_x = ox + link_vcol as f32 * cw;
                    let mut x = link_x + ((cell_x - link_x) / step).ceil() * step;
                    while x < cell_x + cw {
                        let width = self.scale.min(cell_x + cw - x);
                        target.push(rect(x, y, width, thickness, ink, alpha));
                        x += step;
                    }
                } else {
                    target.push(rect(cell_x, y, cw, thickness, ink, alpha));
                }
            }
            if let Some((glyph, edges)) = builtin {
                builtins.push(BuiltinCell::new(glyph, edges, fg));
            }
            // Combining (zero-width) marks layered on this cell — a decomposed
            // accent (`e`+U+0301), an emoji ZWJ sequence, a variation selector.
            // Append them right after the base char so the shaper composes the
            // full grapheme; skip on a HIDDEN cell (the base became a space, so
            // the marks have nothing to attach to).
            match cur {
                Some((f, cb, ci)) if f == fg && cb == bold && ci == italic => {
                    // Same style — extend the current run (the last live span).
                    spans[n - 1].0.push(dc);
                    spans[n - 1].0.extend(marks.iter().copied());
                    if guard {
                        spans[n - 1].0.push('\u{200C}');
                    }
                }
                _ => {
                    // New run: reuse the pooled slot's String if one exists
                    // (clearing keeps its capacity), else push a fresh entry.
                    if n < spans.len() {
                        let slot = &mut spans[n];
                        slot.0.clear();
                        slot.0.push(dc);
                        slot.0.extend(marks.iter().copied());
                        if guard {
                            slot.0.push('\u{200C}');
                        }
                        slot.1 = fg;
                        slot.2 = bold;
                        slot.3 = italic;
                    } else {
                        let mut s = String::new();
                        s.push(dc);
                        s.extend(marks.iter().copied());
                        if guard {
                            s.push('\u{200C}');
                        }
                        spans.push((s, fg, bold, italic));
                    }
                    n += 1;
                    cur = Some((fg, bold, italic));
                }
            }
        }
        if saw_styled_text {
            self.ensure_bundled_style_faces();
        }
        // A built-in cell holds a blank in the shaped text, so a change to
        // its glyph, colour or place reshapes nothing; it still has to
        // re-emit the pane's glyph instances.
        let builtin_key = {
            use std::hash::{Hash, Hasher};
            let mut h = std::hash::DefaultHasher::new();
            builtins.hash(&mut h);
            h.finish()
        };
        if self.pane_builtin_keys[idx] != builtin_key {
            self.pane_builtin_keys[idx] = builtin_key;
            text_changed = true;
        }
        self.pane_builtins[idx] = builtins;

        // Lay out the text buffer. Advance lines by the grid's
        // `cell_h` (which includes the cfg.cell_height multiplier) so the text
        // rows stay locked to the cursor/quad row step — see `pane_metrics`.
        let pm = pane_metrics(self.metrics.font_size, self.cell_h);
        let buf = &mut self.pane_buffers[idx];
        // Both calls below are no-ops when the values are unchanged
        // (cosmic-text's `set_metrics_and_size` early-outs on equality), so
        // steady-state frames don't relayout; a zoom / pane-resize relayouts
        // internally while PRESERVING each line's shaping cache.
        let buffer_height = (rh - cfg.padding_y * 2.0).max(1.0);
        let height_changed = buf.size().1 != Some(buffer_height) || buf.metrics() != pm;
        buf.set_metrics(pm);
        buf.set_size(
            Some((rw - cfg.padding_x * 2.0).max(1.0)),
            Some(buffer_height),
        );
        // Terminal rows are hard-wrapped by the VT engine at `cols`; the renderer
        // must NEVER soft-wrap. Wrap::None keeps exactly one layout run per buffer
        // line so a too-wide fallback glyph can't push the line onto a
        // phantom second visual row. cosmic-text no-ops this when unchanged.
        buf.set_wrap(Wrap::None);
        let ff = font_features(cfg);
        // Copied out before the `&mut self` borrows below.
        let text_symbol_family = self.text_symbol_family;
        let emoji_family = self.emoji_family;
        let default_attrs = Attrs::new()
            .family(Family::Name(family))
            .font_features(ff.clone());
        // Always Advanced: it is the only shaping mode that walks
        // cosmic-text's platform font-fallback cascade (CJK, emoji, symbols),
        // so Basic would tofu-box every fallback glyph. The ligature toggle is
        // fully expressed as OpenType features (`font_features()` emits
        // liga/clig/calt/dlig=0 when off), so it needs no shaping-mode switch.
        // Cost is bounded by the per-line shaping cache below: only rows whose
        // content changed re-shape.
        let shaping = Shaping::Advanced;

        // Keep buffer lines row-aligned and reshape only when a row key changes.
        // The key includes rendered runs; the style key below covers shaping
        // inputs such as font variants, ligatures, and features. `reset_new`
        // is required for a new row or style because `set_text` does not change
        // a line's shaping mode.
        use std::hash::{Hash, Hasher};
        let style_key = {
            let mut h = std::hash::DefaultHasher::new();
            for (b, i) in [(false, false), (true, false), (false, true), (true, true)] {
                cfg.family_for(b, i).hash(&mut h);
            }
            cfg.font_ligatures.hash(&mut h);
            cfg.bidi.hash(&mut h);
            cfg.builtin_box_drawing.hash(&mut h);
            for f in &cfg.font_features {
                f.tag.hash(&mut h);
                f.value.hash(&mut h);
            }
            h.finish()
        };
        if self.pane_style_keys[idx] != style_key {
            self.pane_style_keys[idx] = style_key;
            // Wipe the row keys: every row below re-sets via `reset_new`,
            // which is what propagates a changed font stack / feature set.
            self.pane_line_keys[idx].clear();
        }
        let rows = screen_rows.max(0) as usize;
        let old_lines = buf.lines.len();
        while buf.lines.len() < rows {
            let mut line = BufferLine::new(
                String::new(),
                LineEnding::Lf,
                AttrsList::new(&default_attrs),
                shaping,
            );
            // A terminal row is laid out by the grid: right-to-left rows are
            // already in display order through their cells' columns, so the
            // shaper must not reorder or re-mirror them.
            line.set_ltr_override(true);
            buf.lines.push(line);
        }
        buf.lines.truncate(rows);
        // Every row, including the line the buffer was created with: a no-op
        // once set.
        for line in &mut buf.lines {
            line.set_ltr_override(true);
        }
        // A grow/shrink changes the prepared area set, so the cached glyph
        // vertices can no longer be reused.
        text_changed |= buf.lines.len() != old_lines;
        let keys = &mut self.pane_line_keys[idx];
        keys.truncate(rows);
        let mut row_text = std::mem::take(&mut self.line_text_scratch);
        // Row r's runs are `spans[breaks[r-1]..breaks[r]]`. `span_line_breaks`
        // records the live run count at each row transition (one entry per
        // crossed row, `rows - 1` total).
        let row_end = |row: usize| span_line_breaks.get(row).copied().unwrap_or(n).min(n);
        let row_runs = |row: usize| {
            let end = row_end(row);
            let start = row.checked_sub(1).map_or(0, row_end);
            &spans[start.min(end)..end]
        };
        let row_positions = |row: usize| {
            cell_positions
                .get(row)
                .and_then(Option::as_deref)
                .unwrap_or_default()
        };
        // Shape each row only up to its last inked cell (see `ShapedRow`).
        // The key covers exactly what is shaped, so recolouring the blanks
        // after that cell reshapes nothing.
        let row_keys: Vec<u64> = (0..rows)
            .map(|row| {
                ShapedRow::of(row_runs(row)).key_with_positions(row_runs(row), row_positions(row))
            })
            .collect();
        // Rows that need no shaping of their own: a row whose key another
        // row had last frame (scrolled output) takes a copy of that row's
        // shaped line, taken before any row is rewritten; a row whose key an
        // earlier row has this frame takes that row's line once it is shaped.
        use std::collections::HashMap;
        let mut plan = vec![RowPlan::Shape; rows];
        let mut moved_lines: HashMap<usize, (usize, BufferLine)> = HashMap::new();
        if row_keys
            .iter()
            .enumerate()
            .any(|(row, key)| keys.get(row) != Some(key))
        {
            let mut last_frame: HashMap<u64, usize> = HashMap::with_capacity(keys.len());
            for (row, &key) in keys.iter().enumerate().take(buf.lines.len()) {
                // Only reuse rows that already have a layout: moving an
                // unlaid-out `Cached::Empty` line saves no shaping work and
                // does not trigger `Buffer::resolve_dirty()`.
                if buf.lines[row].layout_opt().is_some() {
                    last_frame.entry(key).or_insert(row);
                }
            }
            let mut this_frame: HashMap<u64, usize> = HashMap::with_capacity(rows);
            for (row, &key) in row_keys.iter().enumerate() {
                let first = *this_frame.entry(key).or_insert(row);
                plan[row] = if keys.get(row) == Some(&key) {
                    RowPlan::Kept
                } else if first < row {
                    RowPlan::Copy(first)
                } else if let Some(&from) = last_frame.get(&key) {
                    // The last row to take a line moves it; the others copy.
                    moved_lines
                        .entry(from)
                        .and_modify(|(last, _)| *last = row)
                        .or_insert_with(|| (row, buf.lines[from].clone()));
                    RowPlan::Move(from)
                } else {
                    RowPlan::Shape
                };
            }
        } else {
            plan.fill(RowPlan::Kept);
        }
        let last_shifts = if moved_lines.is_empty() {
            Vec::new()
        } else {
            self.pane_mark_shifts[idx].clone()
        };
        let mut moved_rows = Vec::new();
        let mut copied_rows = Vec::new();
        let mut grapheme_rows_to_validate = Vec::new();
        let mut reshaped_rows = Vec::new();
        // Record which buffer lines actually yielded a visible LayoutRun last
        // frame: cosmic-text's `shape_until_scroll` can populate `layout_opt`
        // for a clipped boundary row that `layout_runs()` skips, so
        // `replace_unsupported_graphemes` only validated rows present here.
        let prev_visible_rows: Vec<bool> = if !height_changed
            && cell_positions
                .iter()
                .any(|p| p.as_deref().is_some_and(|v| !v.is_empty()))
        {
            let mut visible = vec![false; buf.lines.len()];
            for run in buf.layout_runs() {
                if let Some(slot) = visible.get_mut(run.line_i) {
                    *slot = true;
                }
            }
            visible
        } else {
            Vec::new()
        };
        for (row, &key) in row_keys.iter().enumerate() {
            let runs = row_runs(row);
            let shaped = ShapedRow::of(runs);
            let positions = row_positions(row);
            let prev = keys.get(row).copied();
            // A kept or moved line was already validated only if it yielded a
            // visible LayoutRun last frame; a copied line clones `first` after
            // `first` is validated.
            let source_visible = match plan[row] {
                RowPlan::Kept => prev_visible_rows.get(row).copied().unwrap_or(false),
                RowPlan::Move(from) => prev_visible_rows.get(from).copied().unwrap_or(false),
                RowPlan::Shape | RowPlan::Copy(_) => false,
            };
            if planned_grapheme_row_needs_validation(
                plan[row],
                !positions.is_empty(),
                source_visible,
                height_changed,
            ) {
                grapheme_rows_to_validate.push(row);
            }
            if plan[row] == RowPlan::Kept {
                continue;
            }
            // This row changes — the buffer's glyph vertices will differ.
            text_changed = true;
            if keys.len() <= row {
                keys.push(key);
            } else {
                keys[row] = key;
            }
            match plan[row] {
                RowPlan::Move(from) => {
                    let line = match moved_lines.get(&from) {
                        Some(&(last, _)) if last == row => {
                            moved_lines.remove(&from).map(|(_, line)| line)
                        }
                        Some((_, line)) => Some(line.clone()),
                        None => None,
                    };
                    if let Some(line) = line {
                        buf.lines[row] = line;
                    }
                    moved_rows.push((row, from));
                    continue;
                }
                RowPlan::Copy(first) => {
                    copied_rows.push((row, first));
                    continue;
                }
                RowPlan::Kept | RowPlan::Shape => {}
            }
            reshaped_rows.push(row);
            row_text.clear();
            let mut attrs_list = AttrsList::new(&default_attrs);
            for (i, (text, fg, bold, italic)) in runs[..shaped.runs].iter().enumerate() {
                let text = shaped.text(i, text);
                let s = row_text.len();
                row_text.push_str(text);
                let a = run_attrs(cfg, &ff, *fg, *bold, *italic);
                // Mirror `set_rich_text`: only record a span when it differs
                // from the row defaults (fewer spans = cheaper compares).
                if a != attrs_list.defaults() {
                    attrs_list.add_span(s..row_text.len(), &a);
                }
                // Ask for a text face on the cells Unicode renders as text by
                // default. Nothing in the stack below consults
                // `Emoji_Presentation`: cosmic-text takes the first family in
                // the cascade whose cmap has the codepoint, and on macOS that
                // is Apple Color Emoji for anything the text faces lack. `⏺`
                // U+23FA is one cell wide, so a square colour bitmap both
                // reads wrong and covers the next column. A symbol the run's
                // own family has stays in it; one it lacks goes to a
                // monospaced face before the cascade (`symbol_face`).
                // Narrower spans are added after the run's own, so they win.
                if !text.is_ascii() {
                    let mut at = s;
                    let mut chars = text.chars().peekable();
                    while let Some(ch) = chars.next() {
                        let len = ch.len_utf8();
                        // The cell's zero-width marks follow its base char in
                        // this run, so U+FE0F is simply the next one. It is the
                        // user asking for emoji presentation explicitly, and
                        // overriding that would be the same class of bug in the
                        // other direction.
                        let qualified = chars.peek() == Some(&'\u{FE0F}');
                        if let Some(face) = self.grapheme_text_cache.symbol_face(
                            &mut self.font_system,
                            cfg.family_for(*bold, *italic),
                            ch,
                            qualified,
                            text_symbol_family,
                        ) {
                            let text_attrs = run_attrs(cfg, &ff, *fg, *bold, *italic)
                                .family(Family::Name(&face));
                            attrs_list.add_span(at..at + len, &text_attrs);
                        }
                        at += len;
                    }
                }
                // And the colour-emoji face for a grapheme presented as emoji:
                // one carrying U+FE0F, or a default-emoji base without U+FE0E.
                // Text faces have many emoji-capable symbols (U+2764, U+263A,
                // keycap digits), and on Linux a monochrome symbol face can
                // precede the colour one in the cascade even for U+1F600. The
                // span covers the whole grapheme, so a keycap or ZWJ sequence
                // is shaped in one face.
                if let Some(emoji_family) = emoji_family
                    && !text.is_ascii()
                {
                    for range in super::fonts::emoji_grapheme_ranges(text) {
                        let emoji_attrs = run_attrs(cfg, &ff, *fg, *bold, *italic)
                            .family(Family::Name(emoji_family))
                            .weight(Weight::NORMAL)
                            .style(Style::Normal);
                        attrs_list.add_span(s + range.start..s + range.end, &emoji_attrs);
                    }
                }
            }
            apply_cell_positions(
                &mut attrs_list,
                positions,
                row_text.len(),
                text_symbol_family,
            );
            shaped.push_pad(&mut row_text, &mut attrs_list, cfg, &ff);
            if prev.is_some() {
                buf.lines[row].set_text(&row_text, LineEnding::Lf, attrs_list);
            } else {
                buf.lines[row].reset_new(row_text.as_str(), LineEnding::Lf, attrs_list, shaping);
            }
        }
        self.line_text_scratch = row_text;
        self.rows_shaped += reshaped_rows.len() as u64;
        // Shapes whatever the loop dirtied; cached rows walk their warm
        // layout caches. (The buffer's scroll provably stays at the default
        // (0, 0.0) on this path: `shape_until_scroll` only moves it when
        // `scroll.vertical` is already non-zero or `scroll.line > 0`, and
        // nothing here sets either.)
        buf.shape_until_scroll(&mut self.font_system, false);
        if rows > old_lines {
            for row in old_lines..rows {
                if (row as f32) * pm.line_height > buffer_height {
                    break;
                }
                if buf.lines[row].layout_opt().is_none() {
                    buf.line_layout(&mut self.font_system, row);
                }
            }
        }
        let replaced = replace_unsupported_graphemes(
            buf,
            &mut self.font_system,
            &mut self.swash,
            &grapheme_rows_to_validate,
        );
        text_changed |= replaced;
        if replaced {
            buf.shape_until_scroll(&mut self.font_system, false);
            reshaped_rows.extend_from_slice(&grapheme_rows_to_validate);
        }
        for &(row, first) in &copied_rows {
            buf.lines[row] = buf.lines[first].clone();
        }
        // Fallback mark placement is a function of the shaped row alone, in
        // ems, so it is redone only for the rows shaped above. A relayout
        // (zoom, resize) keeps it. A row past the buffer's height has no
        // layout yet; it is placed once a relayout gives it one.
        let shifts = &mut self.pane_mark_shifts[idx];
        shifts.resize_with(rows, Default::default);
        for &(row, from) in &moved_rows {
            shifts[row] = last_shifts.get(from).cloned().flatten();
        }
        for &row in &reshaped_rows {
            shifts[row] = None;
        }
        for &(row, _) in &copied_rows {
            shifts[row] = None;
        }
        self.mark_cache.use_features(&ff);
        for (row, (line, shifts)) in buf.lines.iter().zip(shifts.iter_mut()).enumerate() {
            if shifts.is_none()
                && !copied_rows.iter().any(|&(copy, _)| copy == row)
                && let Some(layout) = line.layout_opt().and_then(|layout| layout.first())
            {
                *shifts = Some(super::mark_fallback::line_shifts(
                    &layout.glyphs,
                    line.text(),
                    &mut self.font_system,
                    &mut self.swash,
                    &mut self.mark_cache,
                ));
            }
        }
        for &(row, first) in &copied_rows {
            shifts[row] = shifts[first].clone();
        }
        // Right-to-left and Arabic text can be drawn wider than its cells: a
        // wide Arabic final overhangs its open side, a wide isolated letter
        // or ligature its right. A highlighted run reaches as far as that
        // text is drawn.
        let mut reach = HighlightReach::default();
        if bidi_highlights.iter().any(|&(_, _, rtl)| rtl) {
            bidi_highlights.sort_unstable_by_key(|&(row, column, _)| (row, column));
            let positioning = if cfg.text_renderer == TextRendererMode::Grid {
                GlyphPositioning::Grid(cw)
            } else {
                GlyphPositioning::GraphemeRows(cw)
            };
            // Inside both the pane rect, which clips its quads, and the
            // pixel columns its glyph scissor keeps (`glyphpipe::pane_scissor`
            // truncates the rect's left edge and width).
            let (left, right) = (pv.terminal.0.max(0.0), pv.terminal.0 + pv.terminal.2);
            let clip = (
                left,
                right.min(left.trunc() + (right - left).max(0.0).trunc()),
            );
            let mut drawn = Vec::new();
            for cells in bidi_highlights.chunk_by(|a, b| a.0 == b.0) {
                let Ok(line) = usize::try_from(cells[0].0) else {
                    continue;
                };
                if !cells.iter().any(|&(_, _, rtl)| rtl) {
                    continue;
                }
                drawn.clear();
                drawn.resize(cols, None);
                for (column, width, left, right) in super::batching::drawn_cell_spans(
                    &self.pane_buffers[idx],
                    &self.pane_mark_shifts[idx],
                    line,
                    (ox, oy),
                    cw,
                    positioning,
                    &mut self.glyph_pipeline,
                    &mut self.swash,
                    &mut self.font_system,
                    &mut self.glyph_char_starts,
                ) {
                    for span in drawn.iter_mut().skip(column).take(width) {
                        *span = Some(span.map_or((left, right), |(a, b): (f32, f32)| {
                            (a.min(left), b.max(right))
                        }));
                    }
                }
                reach.add_row(cells, &drawn, (ox, cw), clip);
            }
        }
        // Selection. A block (Alt+drag) selection draws a per-row COLUMN
        // rectangle so the highlight matches the rectangular text that's copied;
        // a linear selection wraps full lines. `selection_row_span` encodes both.
        let mut selection_runs = Vec::new();
        if let Some(sel) = snap.selection {
            let (s, e) = (sel.start, sel.end);
            for r in visible_selection_rows(s.line.0, e.line.0, display_off, screen_rows) {
                // Selection lines are grid-absolute; map to the viewport row.
                let vrow = r + display_off;
                debug_assert!((0..screen_rows).contains(&vrow));
                let (c0, c1) = selection_row_span(
                    r,
                    (s.line.0, s.column.0),
                    (e.line.0, e.column.0),
                    cols,
                    sel.is_block,
                );
                let w = (c1 + 1).saturating_sub(c0).max(1);
                let target = if inactive > 0.0 {
                    &mut *decorations
                } else {
                    &mut *quads
                };
                // A logical span over reordered text covers several runs of
                // drawn cells.
                let runs = row_map(vrow).map_or_else(
                    || std::iter::once(c0..c0 + w).collect(),
                    |map| map.visual_runs(c0..=c0 + w - 1),
                );
                for run in runs {
                    let mut fill = rect(
                        ox + run.start as f32 * cw,
                        oy + vrow as f32 * ch,
                        run.len() as f32 * cw,
                        ch,
                        selection_bg,
                        1.0,
                    );
                    let last = run.end.max(run.start + 1) - 1;
                    let moved = reach.widen(&mut fill, vrow, run.start, last);
                    target.push(fill);
                    selection_runs.push(super::selection_outline::SelectionRun {
                        row: vrow,
                        columns: run,
                        moved,
                    });
                }
            }
        }

        let cell_fills =
            selection_cell_fills
                .into_iter()
                .chain(search_quads)
                .map(|(mut fill, row, column)| {
                    reach.widen(&mut fill, row, column, column);
                    fill
                });
        if inactive > 0.0 {
            decorations.extend(cell_fills);
        } else {
            quads.extend(cell_fills);
        }
        decorations.extend(highlight_decorations);
        if let Some((low, high)) = outline_backdrops {
            let ink =
                color::with_min_contrast_on_both(selection_bg, low, high, SELECTION_CONTRAST, true);
            selection_runs.sort_by_key(|run| (run.row, run.columns.start));
            let target = if inactive > 0.0 {
                &mut *decorations
            } else {
                &mut *quads
            };
            super::selection_outline::append_outline(
                target,
                &selection_runs,
                (ox, oy),
                (cw, ch),
                self.scale,
                ink,
            );
        }

        // The focused cursor blinks; inactive outlines remain steady.
        // Shape comes from the engine's live `RenderableContent.cursor.shape`
        // which DECSCUSR (`CSI Ps SP q`) updates per-pane — vim/neovim/fish
        // use this to flip between block/underline/beam for normal/insert/
        // replace modes. The engine is seeded from `cfg.cursor_style` at pane
        // creation so the default still matches the user's config.
        // DEC ?25l (vim, less, fzf) reaches us as `EShape::Hidden`, which
        // `draw_cursor` excludes, so outside vi mode it hides every shape,
        // including the HollowBlock outline.
        // The cursor point is grid-absolute, including alacritty's native vi
        // cursor. When scrolled back (`display_offset > 0`) it must convert to
        // a viewport row like the cells and selection already do above — else
        // a phantom cursor block paints over unrelated scrollback.
        if draw_cursor {
            // A wide glyph under a solid block cursor widens the
            // block to both columns (and a spacer-parked cursor re-anchors to
            // the lead glyph's cell). `cursor_wide_quad` is only ever set on
            // the focused solid-Block path, so beam/underline/hollow shapes
            // and unfocused windows are untouched.
            let (bcol, bcells) = cursor_wide_quad.unwrap_or((cp.column.0, 1.0));
            // A two-column character keeps its lead on the left when
            // reordered, so the lead's visual column is the block's left edge.
            let bx = ox + vis(cvrow, bcol) as f32 * cw;
            // In right-to-left text a cell's logical start is its right edge.
            let beam_right = row_map(cvrow).is_some_and(|map| map.is_rtl(cp.column.0));
            let by = oy + cvrow as f32 * ch;
            // OSC 12 cursor color override (stored in `term_colors[258]`)
            // takes precedence over the theme, the same precedence rule the
            // OSC 4/10/11/12 *query* path returns.
            let cursor_color = if snap.vi_mode {
                // Keep vi navigation distinct from both the application
                // cursor and broadcast-mode yellow.
                theme.palette[5]
            } else {
                color::cursor_block_color(theme, term_colors)
            };
            let on_card_fallback = matches!(
                card_frame.cell_at(snap, cp.line.0, cp.column.0),
                inline_cards::CardCell::Neutral
                    | inline_cards::CardCell::Unknown
                    | inline_cards::CardCell::Inactive { .. }
            );
            let cursor_quads = if on_card_fallback {
                card_cursors
            } else if !cursor_focused {
                decorations
            } else {
                quads
            };
            let cursor_start = cursor_quads.len() as u32;
            // Vi mode and inactive panes can use HollowBlock. DECSCUSR selects
            // block, beam or underline; focus never changes the engine's state.
            if shape == EShape::HollowBlock {
                cursor_quads.push(rect(bx, by, cw, 1.0, cursor_color, 1.0));
                cursor_quads.push(rect(bx, by + ch - 1.0, cw, 1.0, cursor_color, 1.0));
                cursor_quads.push(rect(bx, by, 1.0, ch, cursor_color, 1.0));
                cursor_quads.push(rect(bx + cw - 1.0, by, 1.0, ch, cursor_color, 1.0));
            } else {
                let (cwidth, alpha, cheight, yoff) = match shape {
                    EShape::Beam => (cw * 0.15, 1.0, ch, 0.0),
                    EShape::Underline => (cw, 1.0, 2.0, ch - 2.0),
                    // A focused block cursor is solid. The inverted glyph under
                    // it is drawn in the dedicated cursor-glyph pass (see below),
                    // not recolored into the pane buffer, so a blink does not
                    // reshape the row. `bcells` widens it over a wide
                    // (CJK/emoji) glyph so the right half stays covered.
                    EShape::Block | EShape::HollowBlock | EShape::Hidden => {
                        (cw * bcells, 1.0, ch, 0.0)
                    }
                };
                let cx = if shape == EShape::Beam && beam_right {
                    bx + cw - cwidth
                } else {
                    bx
                };
                cursor_quads.push(rect(cx, by + yoff, cwidth, cheight, cursor_color, alpha));
                // Queue the inverted foreground glyph to be
                // drawn ON TOP of the solid block in its own pass. Only the
                // full Block shape covers the glyph; beam/underline leave it
                // visible in its normal color, so they need no overdraw.
                if matches!(shape, EShape::Block)
                    && let Some((gch, gcolor, gmarks, gattrs, gemoji)) = cursor_glyph_capture
                {
                    self.pending_cursor_glyph = Some(PendingCursorGlyph {
                        x: bx,
                        y: by,
                        row_baseline: 0.0,
                        ch: cursor_builtin.map_or(gch, |cell| cell.ch),
                        text: match cursor_builtin {
                            Some(cell) => cell.ch.to_string(),
                            None => std::iter::once(gch).chain(gmarks.iter().copied()).collect(),
                        },
                        emoji_qualified: gmarks.contains(&'\u{FE0F}'),
                        attrs: gattrs,
                        color: gcolor,
                        clip: if super::fonts::emoji_presentation(gch, gmarks) {
                            let left = bx.max(pv.terminal.0);
                            let right = (bx + cw * bcells).min(pv.terminal.0 + pv.terminal.2);
                            (left, pv.terminal.1, (right - left).max(0.0), pv.terminal.3)
                        } else {
                            pv.terminal
                        },
                        marks: Vec::new(),
                        builtin: cursor_builtin,
                        emoji: (gemoji && cursor_builtin.is_none())
                            .then(|| usize::try_from(cvrow).ok())
                            .flatten()
                            .map(|line| EmojiCursorCell {
                                pane: [pv.terminal.0, pv.terminal.1, pv.terminal.2, pv.terminal.3],
                                line,
                                column: vis(cvrow, bcol),
                            }),
                    });
                }
            }
            // vi mode's cursor never blinks, so only an application cursor
            // gets a range the off phase can skip.
            if !snap.vi_mode && cursor_focused {
                let range = Some(cursor_start..cursor_quads.len() as u32);
                if on_card_fallback {
                    self.card_cursor_quad_range = range;
                } else {
                    self.cursor_quad_range = range;
                }
            }
        }

        let buf = &self.pane_buffers[idx];
        if cursor_focused
            && recolor_cursor_cell.is_some()
            && let Some(cursor) = self.pending_cursor_glyph.as_mut()
            && cursor.builtin.is_none()
            && let Some(line) = usize::try_from(cvrow)
                .ok()
                .and_then(|row| buf.lines.get(row))
            && let Some((range, attrs, cell)) =
                line.attrs_list().spans_iter().find_map(|(range, attrs)| {
                    super::geometry::GridGlyphCell::from_metadata(attrs.metadata)
                        .filter(|cell| {
                            cell.clustered
                                && cell.column <= vis(cvrow, cp.column.0)
                                && vis(cvrow, cp.column.0) < cell.column + cell.width
                        })
                        .map(|cell| (range, attrs, cell))
                })
        {
            let text = &line.text()[range.clone()];
            cursor.ch = text.chars().next().unwrap_or(' ');
            cursor.text = text.to_owned();
            cursor.emoji_qualified = text.contains('\u{fe0f}');
            cursor.attrs = AttrsOwned::new(&attrs.as_attrs().metadata(0).color(GColor::rgb(
                cursor.color.r,
                cursor.color.g,
                cursor.color.b,
            )));
            let left = cursor.x.round().max(cursor.clip.0);
            let right = (cursor.x + cell.width as f32 * cw)
                .round()
                .min(cursor.clip.0 + cursor.clip.2);
            cursor.clip = (left, cursor.clip.1, (right - left).max(0.0), cursor.clip.3);
            let offset = alacritty_terminal::term::grapheme_shaping_base_offset(text);
            if offset > 0
                && let Some(run) = buf.layout_runs().find(|run| run.line_i == cvrow as usize)
            {
                let glyphs: Vec<_> = run
                    .glyphs
                    .iter()
                    .filter(|glyph| glyph.metadata == attrs.metadata)
                    .collect();
                let byte = range.start + offset;
                if let Some(base) = glyphs
                    .iter()
                    .find(|glyph| glyph.start <= byte && byte < glyph.end)
                    && let Some(origin) = glyphs.iter().map(|glyph| glyph.x).min_by(f32::total_cmp)
                {
                    cursor.x -= base.x - origin;
                }
            }
        }
        if draw_cursor
            && cursor_focused
            && matches!(shape, EShape::Block)
            && let Some(cursor) = self.pending_cursor_glyph.as_mut()
            && let Some(run) = buf.layout_runs().find(|run| run.line_i == cvrow as usize)
        {
            cursor.row_baseline = run.line_y - cvrow as f32 * ch;
        }
        // A mark the grid moved in the cursor's cell: the cursor pass draws
        // the pane's own images of that cell, where the pane drew them.
        if (cfg.text_renderer == TextRendererMode::Grid || row_map(cvrow).is_some())
            && draw_cursor
            && cursor_focused
            && matches!(shape, EShape::Block)
            && let Some(cursor) = self.pending_cursor_glyph.as_mut()
            && let Ok(row) = usize::try_from(cvrow)
        {
            let logical_column = cursor_wide_quad.map_or(cp.column.0, |(column, _)| column);
            let column = vis(cvrow, logical_column);
            let joined = row_map(cvrow).is_some_and(|map| {
                let joins = map.joins(logical_column);
                joins.left || joins.right
            });
            cursor.marks = super::batching::moved_cell_images(
                buf,
                &self.pane_mark_shifts[idx],
                (row, column),
                joined,
                (ox, oy),
                cw,
                if cfg.text_renderer == TextRendererMode::Grid {
                    GlyphPositioning::Grid(cw)
                } else {
                    GlyphPositioning::GraphemeRows(cw)
                },
                &mut self.font_system,
                &mut self.swash,
                &mut self.glyph_char_starts,
            );
            if row_map(cvrow).is_some_and(|map| {
                let joins = map.joins(cp.column.0);
                joins.left || joins.right
            }) {
                let left = (ox + column as f32 * cw).round().max(cursor.clip.0);
                let right = (ox
                    + (column as f32 + cursor_wide_quad.map_or(1.0, |(_, width)| width)) * cw)
                    .round()
                    .min(cursor.clip.0 + cursor.clip.2);
                cursor.clip = (left, cursor.clip.1, (right - left).max(0.0), cursor.clip.3);
            }
        }
        // Return the scratch (with its grown String buffers) to the pool for the
        // next frame/pane.
        self.span_scratch = spans;
        self.span_breaks_scratch = span_line_breaks;
        text_changed
    }

    /// Walk each pane buffer routed through the glyph pipeline. Grid mode
    /// emits ONE pinned glyph instance per laid-out glyph, positioned at its
    /// grid cell (`pane_origin + col*cell_w`) instead of cosmic-text's
    /// continuous advance. Rasterization, the cache key, and the vertical /
    /// bearing math are byte-identical to glyphon (see `glyphpipe.rs`); only
    /// the X differs from the legacy path. A primary-face monospace glyph
    /// already has advance == cell_w, so its position is unchanged. The drift
    /// cases (fallback punctuation, Nerd icons, color emoji, CJK, ligatures,
    /// mismatched-width bold/italic) are what get pinned.
    pub(crate) fn emit_pane_glyphs(
        &mut self,
        panes: &[PaneView<'_>],
        cfg: &Config,
        out: &mut Vec<GlyphInstance>,
        clips: &mut Vec<GlyphClip>,
    ) {
        kettle_core::profile_span!("emit_pane_glyphs");
        let pad_x = cfg.padding_x;
        let pad_y = cfg.padding_y;
        // Split `*self` into disjoint field borrows so the glyph pipeline (mut),
        // the swash cache + font system (mut, for rasterization), the shaped pane
        // buffers (shared) and the scratch all coexist during the walk.
        let Self {
            glyph_pipeline,
            swash,
            font_system,
            pane_buffers,
            glyph_char_starts,
            emoji_cells,
            device,
            cell_w,
            pane_bidi,
            pane_mark_shifts,
            pane_builtins,
            builtin_strokes,
            builtin_mask,
            ..
        } = self;
        let cw = *cell_w;
        let device = device.handle();
        emoji_cells.clear();
        let mut pane_emoji = Vec::new();

        for (i, pv) in panes.iter().enumerate() {
            let inactive = pane_inactive_amount(pv, panes.len(), cfg);
            // Bidi rows carry visual columns in their cells, like grapheme
            // rows, so Legacy mode cell-locks them too.
            let graphemes =
                pv.snap.has_graphemes() || pane_bidi.get(i).is_some_and(|bidi| bidi.any());
            // Other Legacy panes ride glyphon, but their built-in cells are
            // drawn here in every mode: the pane text holds blanks there.
            let font_glyphs = !(cfg.text_renderer == TextRendererMode::Legacy
                && inactive == 0.0
                && !graphemes
                && !pv.snap.has_emoji());
            let builtins = pane_builtins.get(i).map_or(&[][..], Vec::as_slice);
            if !font_glyphs && builtins.is_empty() {
                continue;
            }
            let (rx, ry, rw, rh) = pv.terminal;
            let (ox, oy) = pane_grid_origin(pv.terminal, (pad_x, pad_y));
            // This pane's glyphs form one contiguous instance range; record it
            // with the pane rect so `draw` can scissor-clip text to the pane.
            let clip_start = out.len() as u32;
            // Per-pane default fg (OSC 10 / theme), the fallback for a glyph with
            // no explicit color span. Mirrors the glyphon pane TextArea's
            // `default_color`.
            let pane_fg = color::resolve_query(256, &cfg.theme, &pv.snap.colors)
                .unwrap_or(cfg.theme.foreground);
            let dim_bg = if pv.snap.colors.reverse_video() {
                color::resolve_query(257, &cfg.theme, &pv.snap.colors)
                    .unwrap_or(cfg.theme.background)
            } else {
                cfg.theme.background
            };
            let default_color = GColor::rgb(pane_fg.r, pane_fg.g, pane_fg.b);

            let buf = &pane_buffers[i];
            // Each cell contributes a base scalar and any attached marks.
            // The shared emit keeps those marks on their base cell's column.
            if font_glyphs {
                emit_cell_locked_glyphs(
                    out,
                    buf,
                    pane_mark_shifts.get(i).map_or(&[], Vec::as_slice),
                    (ox, oy),
                    cw,
                    if cfg.text_renderer == TextRendererMode::Grid {
                        GlyphPositioning::Grid(cw)
                    } else if graphemes {
                        GlyphPositioning::GraphemeRows(cw)
                    } else {
                        GlyphPositioning::Continuous
                    },
                    default_color,
                    glyph_pipeline,
                    swash,
                    font_system,
                    device,
                    glyph_char_starts,
                    &mut pane_emoji,
                );
                emoji_cells.extend(pane_emoji.drain(..).map(|cell| PaneEmojiCell {
                    pane: [rx, ry, rw, rh],
                    line: cell.line,
                    column: cell.column,
                    instances: cell.instances.start as u32..cell.instances.end as u32,
                }));
            }
            for cell in builtins {
                if let Some(glyph) = builtin_glyph_instance(
                    cell,
                    *builtin_strokes,
                    glyph_pipeline,
                    device,
                    builtin_mask,
                ) {
                    out.push(glyph);
                }
            }
            for glyph in &mut out[clip_start as usize..] {
                glyph.dim_color(dim_bg, inactive);
            }
            clips.push(GlyphClip {
                rect: [rx, ry, rw, rh],
                start: clip_start,
                count: out.len() as u32 - clip_start,
            });
        }
    }
}

/// Attrs for one style run: the family picks the bold/italic variant
/// (`cfg.family_for`), the color is the run's resolved fg, weight/style
/// mirror the SGR bold/italic bits. The per-line shaping cache builds one
/// row's `AttrsList` at a time, so unchanged rows never construct an `Attrs`.
pub(crate) fn run_attrs<'a>(
    cfg: &'a Config,
    ff: &FontFeatures,
    fg: Rgb,
    bold: bool,
    italic: bool,
) -> Attrs<'a> {
    let mut a = Attrs::new()
        .family(Family::Name(cfg.family_for(bold, italic)))
        .font_features(ff.clone())
        .color(GColor::rgb(fg.r, fg.g, fg.b));
    if bold {
        a = a.weight(Weight::BOLD);
    }
    if italic {
        a = a.style(Style::Italic);
    }
    a
}

/// The row's inked extent and the faces of its trailing U+0020 cells.
/// Interior spaces and spaces carrying combining marks stay in the extent.
/// One blank per cut face preserves the maximum ascent and descent that
/// cosmic-text uses for the baseline, including configured variant families.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ShapedRow {
    /// Runs shaped, from the start of the row.
    pub(crate) runs: usize,
    /// Bytes shaped of the last of those runs.
    pub(crate) last_len: usize,
    /// The faces of the cut blanks, one bit per `(bold, italic)` pair (see
    /// `ShapedRow::face_bit`). Each bit adds one pad blank after the runs.
    pub(crate) pad_faces: u8,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct CellGlyphSpan {
    pub bytes: std::ops::Range<usize>,
    pub cell: super::geometry::GridGlyphCell,
    pub family: Option<std::sync::Arc<str>>,
}

/// What a pane row needs this frame (`build_pane_cells`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RowPlan {
    /// Its line already holds this content.
    Kept,
    /// The line this row number held last frame.
    Move(usize),
    /// The line of this earlier row, once shaped.
    Copy(usize),
    /// Shape it.
    Shape,
}

pub(crate) fn apply_cell_positions(
    attrs: &mut AttrsList,
    positions: &[CellGlyphSpan],
    len: usize,
    text_family: Option<&str>,
) {
    for position in positions
        .iter()
        .take_while(|position| position.bytes.start < len)
    {
        let owned = AttrsOwned::new(&attrs.get_span(position.bytes.start));
        let mut cell_attrs = owned.as_attrs().metadata(position.cell.metadata());
        if position.cell.text_presentation
            && let Some(family) = position.family.as_deref().or(text_family)
        {
            cell_attrs = cell_attrs.family(Family::Name(family));
        }
        attrs.add_span(
            position.bytes.start..position.bytes.end.min(len),
            &cell_attrs,
        );
    }
}

pub(crate) fn grapheme_row_needs_validation(
    has_graphemes: bool,
    cached: bool,
    height_changed: bool,
) -> bool {
    has_graphemes && (!cached || height_changed)
}

pub(crate) fn planned_grapheme_row_needs_validation(
    plan: RowPlan,
    has_graphemes: bool,
    source_visible: bool,
    height_changed: bool,
) -> bool {
    match plan {
        // `first < row` is validated and re-shaped before copied rows clone it.
        RowPlan::Copy(_) => false,
        RowPlan::Shape => grapheme_row_needs_validation(has_graphemes, false, height_changed),
        RowPlan::Kept | RowPlan::Move(_) => {
            grapheme_row_needs_validation(has_graphemes, source_visible, height_changed)
        }
    }
}

pub(crate) fn replace_unsupported_graphemes(
    buffer: &mut TextBuffer,
    fonts: &mut super::FontSystem,
    swash: &mut super::SwashCache,
    rows: &[usize],
) -> bool {
    use super::geometry::GridGlyphCell;
    use std::collections::{HashMap, HashSet};
    let mut replacements = Vec::new();
    for run in buffer
        .layout_runs()
        .filter(|run| rows.binary_search(&run.line_i).is_ok())
    {
        let mut images: HashMap<usize, usize> = buffer.lines[run.line_i]
            .attrs_list()
            .spans_iter()
            .filter_map(|(_, attrs)| {
                GridGlyphCell::from_metadata(attrs.metadata)
                    .filter(|cell| cell.single_image)
                    .map(|_| (attrs.metadata, 0))
            })
            .collect();
        for glyph in run.glyphs {
            if let Some(count) = images.get_mut(&glyph.metadata) {
                let key = glyph.physical((0.0, 0.0), 1.0).cache_key;
                if swash
                    .get_image_uncached(fonts, key)
                    .as_ref()
                    .is_some_and(|image| image.placement.width > 0 && image.placement.height > 0)
                {
                    *count += 1;
                }
            }
        }
        let bad: HashSet<_> = images
            .into_iter()
            .filter(|(_, count)| *count != 1)
            .map(|(metadata, _)| metadata)
            .collect();
        if !bad.is_empty() {
            replacements.push((run.line_i, bad));
        }
    }
    let changed = !replacements.is_empty();
    for (row, bad) in replacements {
        let line = &buffer.lines[row];
        let mut text = String::new();
        let mut attrs = AttrsList::new(&line.attrs_list().defaults());
        let mut replaced = HashSet::new();
        for (byte, ch) in line.text().char_indices() {
            let style = line.attrs_list().get_span(byte);
            let ch = if bad.contains(&style.metadata) {
                if !replaced.insert(style.metadata) {
                    continue;
                }
                '\u{fffd}'
            } else {
                ch
            };
            let start = text.len();
            text.push(ch);
            attrs.add_span(start..text.len(), &style);
        }
        let ending = line.ending();
        buffer.lines[row].set_text(text, ending, attrs);
    }
    changed
}

impl ShapedRow {
    /// The pad's colour. A blank draws no ink, so a fixed colour changes
    /// nothing on screen and keeps a recolour of the cut blanks out of the
    /// shaper's input.
    const PAD_FG: Rgb = Rgb::new(0, 0, 0);

    pub(crate) fn of(runs: &[(String, Rgb, bool, bool)]) -> Self {
        let mut pad_faces = 0;
        for (i, (text, _, bold, italic)) in runs.iter().enumerate().rev() {
            let inked = text.trim_end_matches(' ').len();
            if inked < text.len() {
                pad_faces |= Self::face_bit(*bold, *italic);
            }
            if inked > 0 {
                return Self {
                    runs: i + 1,
                    last_len: inked,
                    pad_faces,
                };
            }
        }
        Self {
            runs: 0,
            last_len: 0,
            pad_faces: 0,
        }
    }

    /// The bit of the `(bold, italic)` face in `pad_faces`.
    pub(crate) fn face_bit(bold: bool, italic: bool) -> u8 {
        1 << (u8::from(bold) | (u8::from(italic) << 1))
    }

    /// The shaped part of the run at `index`, one of the first `self.runs`.
    pub(crate) fn text(self, index: usize, text: &str) -> &str {
        if index + 1 == self.runs {
            &text[..self.last_len]
        } else {
            text
        }
    }

    /// The row key: the shaped part of each run with its colour and face,
    /// then the pad's faces. The cut blanks' colours do not reach it, so a
    /// row whose trailing blanks only change colour keeps its key and is not
    /// reshaped.
    pub(crate) fn key(self, runs: &[(String, Rgb, bool, bool)]) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::hash::DefaultHasher::new();
        for (i, (text, fg, bold, italic)) in runs[..self.runs].iter().enumerate() {
            self.text(i, text).hash(&mut h);
            (fg.r, fg.g, fg.b).hash(&mut h);
            (bold, italic).hash(&mut h);
        }
        self.pad_faces.hash(&mut h);
        h.finish()
    }

    pub(crate) fn key_with_positions(
        self,
        runs: &[(String, Rgb, bool, bool)],
        positions: &[CellGlyphSpan],
    ) -> u64 {
        use std::hash::{Hash, Hasher};
        let key = self.key(runs);
        if positions.is_empty() {
            return key;
        }
        let len: usize = runs[..self.runs]
            .iter()
            .enumerate()
            .map(|(i, (text, ..))| self.text(i, text).len())
            .sum();
        let mut hash = std::hash::DefaultHasher::new();
        key.hash(&mut hash);
        for position in positions
            .iter()
            .take_while(|position| position.bytes.start < len)
        {
            position.hash(&mut hash);
        }
        hash.finish()
    }

    /// Appends the pad after the shaped runs: one blank per face in
    /// `pad_faces`, each with that face's attrs from `run_attrs`, the source
    /// the runs and the style key use, in the fixed pad colour.
    pub(crate) fn push_pad(
        self,
        row_text: &mut String,
        attrs_list: &mut AttrsList,
        cfg: &Config,
        ff: &FontFeatures,
    ) {
        for (bold, italic) in [(false, false), (true, false), (false, true), (true, true)] {
            if self.pad_faces & Self::face_bit(bold, italic) != 0 {
                let s = row_text.len();
                row_text.push(' ');
                let a = run_attrs(cfg, ff, Self::PAD_FG, bold, italic);
                attrs_list.add_span(s..row_text.len(), &a);
            }
        }
    }
}

pub(crate) fn push_cell_decorations(
    quads: &mut Vec<QuadInstance>,
    cell: Rect4,
    col: usize,
    flags: Flags,
    fg: Rgb,
    line_color: Rgb,
) {
    if flags.contains(Flags::HIDDEN) {
        return;
    }
    let (x, y, cw, ch) = cell;
    if flags.intersects(Flags::ALL_UNDERLINES) {
        push_underline_quads(quads, x, y, cw, ch, col, flags, line_color);
    }
    if flags.contains(Flags::STRIKEOUT) {
        quads.push(rect(x, y + ch * 0.5, cw, 1.0, fg, 1.0));
    }
    if flags.contains(Flags::OVERLINE) {
        quads.push(rect(x, y, cw, 1.0, fg, 1.0));
    }
}

pub(crate) fn cluster_needs_single_image(flags: Flags, first: char, marks: &[char]) -> bool {
    if !flags.contains(Flags::GRAPHEME)
        || !marks
            .iter()
            .any(|c| *c == '\u{200d}' || matches!(c, '\u{1f3fb}'..='\u{1f3ff}'))
    {
        return false;
    }
    let text: String = std::iter::once(first)
        .chain(marks.iter().copied())
        .collect();
    super::fonts::emoji_text(&text)
}

/// Draws one cell's underline segment(s), giving each `Flags::ALL_UNDERLINES`
/// style its own shape instead of one straight 1px line. This renderer's only
/// chrome/cell primitive is the axis-aligned quad (`QuadInstance`/`rect`), so
/// every style here is built from small rects rather than a real path/curve:
///
/// - UNDERCURL is a stepped zigzag (a triangle wave built from 1px-tall quads)
///   spanning a 2-cell period. `col` (the run's ABSOLUTE grid column, not
///   cell-local) phases each cell's 4 segments into its half of that period,
///   so a run of undercurl cells shows one continuous wave. A smooth sine
///   would need a dedicated shader/SDF path in `quad.rs`, but the zigzag is
///   still visibly distinct from a straight line. Undercurl must remain visible
///   for Neovim/AstroNvim diagnostic underlines; see docs/testing/manual-checks.md.
/// - DOTTED_UNDERLINE / DASHED_UNDERLINE tile short marks with gaps across
///   the cell (sparser + shorter marks for dotted, longer + denser for
///   dashed). They phase on the absolute `x` pixel position rather than `col`,
///   because a mark width in px doesn't generally divide `cw` evenly.
#[allow(clippy::too_many_arguments)]
pub(crate) fn push_underline_quads(
    quads: &mut Vec<QuadInstance>,
    x: f32,
    y: f32,
    cw: f32,
    ch: f32,
    col: usize,
    flags: Flags,
    color: Rgb,
) {
    let base_y = y + ch - 2.0;
    if flags.contains(Flags::UNDERCURL) {
        const STEPS_PER_CELL: usize = 4;
        // A symmetric 8-step (2-cell) triangle wave, amplitude 2px around
        // the baseline: rises 0→1→2, falls 2→1→0→-1→-2, rises back to 0.
        // Amplitude is capped at 2px because the underline band itself is
        // only ~2-4px tall on typical cell sizes — a larger amplitude would
        // collide with the glyph above or the row below.
        const OFFSETS: [f32; 8] = [0.0, 1.0, 2.0, 1.0, 0.0, -1.0, -2.0, -1.0];
        // Shift up 1 px so the +2 trough (phase 2) stays inside the row.
        let curl_y = y + ch - 3.0;
        let seg_w = (cw / STEPS_PER_CELL as f32).max(1.0);
        for i in 0..STEPS_PER_CELL {
            // `col` phases each cell into its half of the shared 8-step
            // period, so cell N+1 continues cell N's wave instead of every
            // cell restarting at step 0.
            let phase = (col * STEPS_PER_CELL + i) % OFFSETS.len();
            let seg_x = x + i as f32 * seg_w;
            // The last segment eats any rounding remainder so the segments
            // tile the FULL cell width with no sub-pixel gap at the right
            // edge (cw isn't necessarily an exact multiple of STEPS_PER_CELL).
            let this_w = if i + 1 == STEPS_PER_CELL {
                (x + cw - seg_x).max(1.0)
            } else {
                seg_w
            };
            quads.push(rect(
                seg_x,
                curl_y + OFFSETS[phase],
                this_w,
                1.0,
                color,
                1.0,
            ));
        }
    } else if flags.contains(Flags::DOTTED_UNDERLINE) {
        // Short marks (1px) with a 2px gap.
        push_gapped_line(quads, x, base_y, cw, 3.0, 1.0, color);
    } else if flags.contains(Flags::DASHED_UNDERLINE) {
        // Longer marks (3.5px) with a denser 6px pitch — reads as "dashed"
        // rather than "dotted" at a glance.
        push_gapped_line(quads, x, base_y, cw, 6.0, 3.5, color);
    } else {
        // Plain UNDERLINE (and DOUBLE_UNDERLINE's primary line, below) is a
        // solid line.
        quads.push(rect(x, base_y, cw, 1.0, color, 1.0));
    }
    if flags.contains(Flags::DOUBLE_UNDERLINE) {
        quads.push(rect(x, y + ch - 4.0, cw, 1.0, color, 1.0));
    }
}

/// Tiles `mark_w`-wide, 1px-tall quads at `pitch` intervals across
/// `[x, x + cw)`, phased on the absolute `x` pixel position (not the cell's
/// local origin) so a run of same-styled cells shows one continuous gapped
/// line rather than each cell restarting the pattern at its own left edge.
fn push_gapped_line(
    quads: &mut Vec<QuadInstance>,
    x: f32,
    y: f32,
    cw: f32,
    pitch: f32,
    mark_w: f32,
    color: Rgb,
) {
    if pitch <= 0.0 || cw <= 0.0 {
        return;
    }
    let end = x + cw;
    let mut sx = (x / pitch).floor() * pitch;
    while sx < end {
        let seg_x = sx.max(x);
        let seg_end = (sx + mark_w).min(end);
        if seg_end > seg_x {
            quads.push(rect(seg_x, y, seg_end - seg_x, 1.0, color, 1.0));
        }
        sx += pitch;
    }
}

/// A held frame's painted state; see [`Renderer::hold_painted`].
pub(crate) struct HeldPaint {
    cards: Vec<PaintedCard>,
    shown: Vec<bool>,
    bidi: Vec<crate::PaintedBidi>,
    scene: crate::cursor_patch::SceneFacts,
}
