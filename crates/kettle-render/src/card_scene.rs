//! Card draw lists derived from owned geometry; no terminal locks or decoders.

use crate::quad::QuadInstance;
use crate::rounded_surface::RoundedSurface;
use crate::{
    MediaCanvas, PaneSnapshot,
    imgpipe::ImageItem,
    inline_cards::{CardFrame, CardVisual, InlineCards},
};
use kettle_config::Rgb;

/// Dark scrim opacity behind inline video play badges (white glyph 5.0:1 over pure white in linear light).
pub(crate) const PLAY_SCRIM_ALPHA: f32 = 0.84;
/// Dark scrim opacity behind inline duration pills and click tips (white text 5.0:1 over pure white in linear light).
pub(crate) const CARD_SCRIM_ALPHA: f32 = 0.84;

#[derive(Default)]
pub(crate) struct CardScene {
    pub base: Vec<QuadInstance>,
    pub posters: Vec<ImageItem>,
    poster_failures: Vec<Option<CardLabel>>,
    pub decoration: Vec<QuadInstance>,
    pub surfaces: Vec<RoundedSurface>,
    pub cursors: Vec<QuadInstance>,
    pub labels: Vec<CardLabel>,
    /// Each drawn card's nonce and the part of it on screen, in surface
    /// pixels, in the order drawn.
    pub drawn: Vec<(kettle_core::InlineNonce, [f32; 4])>,
    /// For each poster, the index in `drawn` of its card.
    poster_cards: Vec<usize>,
    /// For each drawn card, whether its image is in the frame: its poster
    /// reached the GPU. Set by `apply_upload_results`.
    pub shown: Vec<bool>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CardLabelColor {
    /// Primary text on the elevated card surface (`Pending`, `Unavailable`).
    Primary,
    /// Secondary muted text on the terminal gutter (`Kettle`, harness name).
    Muted,
    /// Pure white text over a dark scrim (`Duration`, `Tip`).
    OnDarkScrim,
}

#[derive(Clone, Copy)]
pub(crate) struct CardLabel {
    pub rect: [f32; 4],
    pub kind: CardLabelKind,
    pub color: CardLabelColor,
    pub tr: kettle_i18n::Translator,
    pub scale: f32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CardLabelKind {
    Brand,
    /// The harness that printed the card.
    Harness(crate::CardHarness),
    Pending,
    Unavailable,
    /// The one-time tip that a click opens the card.
    Tip,
    /// A video's length, in ms, on its poster's foot.
    Duration(u64),
}
impl CardLabel {
    pub fn text(&self) -> std::borrow::Cow<'static, str> {
        match self.kind {
            CardLabelKind::Brand => "Kettle".into(),
            CardLabelKind::Harness(harness) => harness.name().into(),
            CardLabelKind::Pending => self.tr.text(kettle_i18n::Text::InlineCardPending).into(),
            CardLabelKind::Unavailable => self
                .tr
                .text(kettle_i18n::Text::InlineCardUnavailable)
                .into(),
            CardLabelKind::Tip => self.tr.text(kettle_i18n::Text::InlineCardTip).into(),
            CardLabelKind::Duration(ms) => duration_label(ms).into(),
        }
    }
}

/// A video's length as a player shows it: `m:ss`, or `h:mm:ss` from an hour.
pub fn duration_label(ms: u64) -> String {
    let seconds = ms / 1000;
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Circular scrim and centered SDF play triangle bounds for `target`, scaled
/// to `scale`. `None` when the poster is too small to hold the badge.
fn play_badge([x, y, width, height]: [f32; 4], scale: f32) -> Option<([f32; 4], [f32; 4])> {
    let side = (width.min(height) * 0.34).clamp(18.0 * scale, 52.0 * scale);
    if width < side || height < side {
        return None;
    }
    let (cx, cy) = (x + width * 0.5, y + height * 0.5);
    let circle = [cx - side * 0.5, cy - side * 0.5, side, side];
    let icon_side = side * 0.56;
    let icon = [
        cx - icon_side * 0.5,
        cy - icon_side * 0.5,
        icon_side,
        icon_side,
    ];
    Some((circle, icon))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CardBadgeState {
    Ready,
    Pending,
    Failed,
}

pub(crate) struct CardGeometry {
    pub grid_origin: [f32; 2],
    pub cell: [f32; 2],
    pub clip: [f32; 4],
    pub scale: f32,
    pub tr: kettle_i18n::Translator,
}

pub(crate) struct CardColors {
    pub gutter_background: Rgb,
    pub surface: Rgb,
    pub border: Rgb,
    pub skeleton: Rgb,
    pub selection: Rgb,
}

#[derive(Clone, Copy)]
pub(crate) struct FallbackRun {
    line: i32,
    first_column: usize,
    last_column: usize,
    index: usize,
    color: Rgb,
    rect: [f32; 4],
}

/// Merge grid-adjacent cells before clipping, preserving partial edge cells.
pub(crate) fn append_fallback_background(
    base: &mut Vec<QuadInstance>,
    run: &mut Option<FallbackRun>,
    line: i32,
    column: usize,
    color: Rgb,
    rect: [f32; 4],
    clip: [f32; 4],
) {
    if let Some(previous) = run
        && previous.line == line
        && previous.last_column.checked_add(1) == Some(column)
        && previous.color == color
    {
        let mut extended = previous.rect;
        extended[2] = (column - previous.first_column + 1) as f32 * rect[2];
        if let Some(clipped) = intersect(extended, clip) {
            base[previous.index] = quad(clipped, color, 1.0);
            previous.last_column = column;
            return;
        }
    }
    *run = None;
    if let Some(clipped) = intersect(rect, clip) {
        let index = base.len();
        base.push(quad(clipped, color, 1.0));
        *run = Some(FallbackRun {
            line,
            first_column: column,
            last_column: column,
            index,
            color,
            rect,
        });
    }
}

impl CardScene {
    pub fn clear(&mut self) {
        self.base.clear();
        self.posters.clear();
        self.poster_failures.clear();
        self.decoration.clear();
        self.surfaces.clear();
        self.cursors.clear();
        self.labels.clear();
        self.drawn.clear();
        self.poster_cards.clear();
        self.shown.clear();
    }

    pub fn apply_upload_results(&mut self, drawn: impl Iterator<Item = usize>) {
        let mut drawn = drawn.peekable();
        self.shown.clear();
        self.shown.resize(self.drawn.len(), false);
        for (index, failure) in self.poster_failures.iter().enumerate() {
            if drawn.peek().copied() == Some(index) {
                drawn.next();
                if let Some(&card) = self.poster_cards.get(index) {
                    self.shown[card] = true;
                }
            } else if let Some(failure) = failure {
                self.labels.push(*failure);
            }
        }
    }

    /// Append one pane's accepted blocks. A failed GPU upload still leaves its
    /// neutral background and owned badge; no stale terminal image is revealed.
    pub fn append(
        &mut self,
        cards: &InlineCards,
        frame: &CardFrame,
        snap: &PaneSnapshot,
        geometry: &CardGeometry,
        colors: &CardColors,
    ) {
        let [cw, ch] = geometry.cell;
        if !cw.is_finite() || !ch.is_finite() || cw <= 0.0 || ch <= 0.0 {
            return;
        }
        let scale = if geometry.scale.is_finite() && geometry.scale > 0.0 {
            geometry.scale
        } else {
            1.0
        };
        let border_w = (1.0 * scale).round().max(1.0);
        let Ok(offset) = i32::try_from(snap.display_offset) else {
            return;
        };
        for block in &frame.blocks {
            let Some(visual) = cards.visual(block.nonce) else {
                continue;
            };
            let Some(row) = block.line.checked_add(offset) else {
                continue;
            };
            let rect = [
                geometry.grid_origin[0] + block.column as f32 * cw,
                geometry.grid_origin[1] + row as f32 * ch,
                f32::from(block.columns) * cw,
                f32::from(block.rows) * ch,
            ];
            let Some(clipped) = intersect(rect, geometry.clip) else {
                continue;
            };
            self.drawn.push((block.nonce, clipped));
            self.base.push(quad(clipped, colors.surface, 1.0));
            let state = match visual {
                CardVisual::Ready(image) => {
                    if let Some(target) = letterbox(rect, image.width, image.height, border_w) {
                        self.append_canvas(target, cards.canvas(block.nonce), scale, geometry.clip);
                        self.posters.push(ImageItem::placement(
                            target,
                            image,
                            None,
                            None,
                            geometry.clip,
                        ));
                        self.poster_cards.push(self.drawn.len() - 1);
                        let failure = status_label_rect(clipped, ch, border_w, false)
                            .filter(|_| intersect(target, geometry.clip).is_some())
                            .map(|rect| CardLabel {
                                rect,
                                kind: CardLabelKind::Unavailable,
                                color: CardLabelColor::Primary,
                                tr: geometry.tr,
                                scale: 1.0,
                            });
                        self.poster_failures.push(failure);
                        if let Some(ms) = cards.duration(block.nonce) {
                            let duration = (cards.tip() != Some(block.nonce)).then_some(ms);
                            self.append_video(target, duration, ch, cw, scale, geometry);
                        }
                    }
                    CardBadgeState::Ready
                }
                CardVisual::Pending => CardBadgeState::Pending,
                CardVisual::Failed => CardBadgeState::Failed,
            };
            if state == CardBadgeState::Pending {
                for skeleton in skeleton_bars(rect, ch, scale).into_iter().flatten() {
                    if let Some(skeleton) = intersect(skeleton, geometry.clip) {
                        self.base.push(quad(skeleton, colors.skeleton, 0.75));
                    }
                }
            }
            let badge = [
                geometry.grid_origin[0],
                rect[1],
                block.column as f32 * cw,
                rect[3],
            ];
            // Fit each name independently in the four or five terminal columns.
            let gutter_pad = scale.round().min(badge[2] * 0.05);
            if let Some(badge) = intersect(badge, geometry.clip) {
                self.decoration
                    .push(quad(badge, colors.gutter_background, 1.0));
                for (row, kind) in [CardLabelKind::Brand, CardLabelKind::Harness(block.harness)]
                    .into_iter()
                    .enumerate()
                {
                    if row > 0 && badge[3] < (row + 1) as f32 * ch {
                        continue;
                    }
                    if let Some(label) = intersect(
                        [
                            badge[0] + gutter_pad,
                            badge[1] + row as f32 * ch,
                            (badge[2] - 2.0 * gutter_pad).max(0.0),
                            ch.min(badge[3]),
                        ],
                        geometry.clip,
                    ) {
                        let columns = if row == 0 {
                            "Kettle".len()
                        } else {
                            block.harness.name().len()
                        };
                        let label_scale = (label[2] / (columns as f32 * cw)).clamp(0.45, 0.9);
                        self.labels.push(CardLabel {
                            rect: label,
                            kind,
                            color: CardLabelColor::Muted,
                            tr: geometry.tr,
                            scale: label_scale,
                        });
                    }
                }
            }
            // The tip sits on a dark scrim strip along the card's foot, over
            // its image, so white text reads cleanly on any light or dark poster.
            if state == CardBadgeState::Ready
                && cards.tip() == Some(block.nonce)
                && let Some(strip) = status_label_rect(clipped, ch, border_w, true)
            {
                self.decoration
                    .push(quad(strip, Rgb::new(0, 0, 0), CARD_SCRIM_ALPHA));
                self.labels.push(CardLabel {
                    rect: strip,
                    kind: CardLabelKind::Tip,
                    color: CardLabelColor::OnDarkScrim,
                    tr: geometry.tr,
                    scale: 1.0,
                });
            }
            if state != CardBadgeState::Ready {
                let kind = if state == CardBadgeState::Pending {
                    CardLabelKind::Pending
                } else {
                    CardLabelKind::Unavailable
                };
                if let Some(label) =
                    status_label_rect(clipped, ch, border_w, state == CardBadgeState::Pending)
                {
                    self.labels.push(CardLabel {
                        rect: label,
                        kind,
                        color: CardLabelColor::Primary,
                        tr: geometry.tr,
                        scale: 1.0,
                    });
                }
            }
            if let Some(selection) = snap.selection {
                for r in 0..usize::from(block.rows) {
                    let line = block.line + r as i32;
                    let mut run_start = None;
                    for col in 0..=usize::from(block.columns) {
                        let selected = col < usize::from(block.columns)
                            && selection.contains(kettle_core::Point::new(
                                kettle_core::Line(line),
                                kettle_core::Column(block.column + col),
                            ));
                        if selected && run_start.is_none() {
                            run_start = Some(col);
                        }
                        if !selected && let Some(start) = run_start.take() {
                            let tint = [
                                rect[0] + start as f32 * cw,
                                rect[1] + r as f32 * ch,
                                (col - start) as f32 * cw,
                                ch,
                            ];
                            if let Some(tint) = intersect(tint, geometry.clip) {
                                self.decoration.push(quad(tint, colors.selection, 0.25));
                            }
                        }
                    }
                }
            }
            for edge in borders(rect, border_w) {
                if let Some(edge) = intersect(edge, geometry.clip) {
                    self.decoration.push(quad(edge, colors.border, 1.0));
                }
            }
        }
    }
}

impl CardScene {
    /// Paint a contrasting matte strictly inside the snapped poster pixels when
    /// the card carries transparent artwork (SVGs or transparent rasters).
    fn append_canvas(&mut self, target: [f32; 4], canvas: MediaCanvas, scale: f32, clip: [f32; 4]) {
        if canvas == MediaCanvas::Theme {
            return;
        }
        let left = target[0].ceil();
        let top = target[1].ceil();
        let width = (target[0] + target[2]).floor() - left;
        let height = (target[1] + target[3]).floor() - top;
        let Some(clipped) = intersect([left, top, width, height], clip) else {
            return;
        };
        match canvas {
            MediaCanvas::Theme => {}
            MediaCanvas::White => {
                self.base.push(quad(clipped, Rgb::new(255, 255, 255), 1.0));
            }
            MediaCanvas::Dark => self
                .base
                .push(quad(clipped, crate::media_lane::DARK_MATTE, 1.0)),
            MediaCanvas::Checker => {
                self.base
                    .push(quad(clipped, Rgb::new(0xee, 0xee, 0xee), 1.0));
                let square = (6.0 * scale).round().max(4.0);
                for (sx, sy, sw, sh) in crate::media_lane::checker_squares(
                    (clipped[0], clipped[1], clipped[2], clipped[3]),
                    square,
                ) {
                    self.base
                        .push(quad([sx, sy, sw, sh], Rgb::new(0xcc, 0xcc, 0xcc), 1.0));
                }
            }
        }
    }

    /// A video poster's antialiased play glyph over its middle, and its
    /// duration pill on its foot's right, each on a dark scrim so white ink
    /// reads cleanly over both bright and dark video frames.
    fn append_video(
        &mut self,
        target: [f32; 4],
        ms: Option<u64>,
        ch: f32,
        cw: f32,
        scale: f32,
        geometry: &CardGeometry,
    ) {
        if let Some((circle, icon)) = play_badge(target, scale)
            && contains_rect(geometry.clip, circle)
        {
            self.surfaces.push(RoundedSurface {
                pos: [circle[0], circle[1]],
                size: [circle[2], circle[3]],
                fill: [0.0, 0.0, 0.0, 1.0],
                stroke: [0.0, 0.0, 0.0, 1.0],
                params: [circle[3] * 0.5, 0.0, 4.0, PLAY_SCRIM_ALPHA],
            });
            self.surfaces.push(RoundedSurface {
                pos: [icon[0], icon[1]],
                size: [icon[2], icon[3]],
                fill: [1.0, 1.0, 1.0, 1.0],
                stroke: [1.0, 1.0, 1.0, 1.0],
                params: [0.0, 0.0, 1.0, 0.0],
            });
        }
        let text_scale = 0.8;
        let Some(ms) = ms else {
            return;
        };
        let text = duration_label(ms);
        let width = (text.len() as f32 + 1.0) * cw * text_scale;
        let height = ch * text_scale;
        let margin = (3.0 * scale).round().max(2.0);
        let [x, y, w, h] = target;
        if w < width + margin * 2.0 || h < height + margin * 2.0 {
            return;
        }
        let rect = [
            x + w - width - margin,
            y + h - height - margin,
            width,
            height,
        ];
        if let Some(clipped) = intersect(rect, geometry.clip) {
            if contains_rect(geometry.clip, rect) {
                let radius = (3.0 * scale).min(height * 0.45);
                self.surfaces.push(RoundedSurface {
                    pos: [rect[0], rect[1]],
                    size: [rect[2], rect[3]],
                    fill: [0.0, 0.0, 0.0, 1.0],
                    stroke: [0.0, 0.0, 0.0, 1.0],
                    params: [radius, 0.0, 4.0, CARD_SCRIM_ALPHA],
                });
            } else {
                self.decoration
                    .push(quad(clipped, Rgb::new(0, 0, 0), CARD_SCRIM_ALPHA));
            }
            self.labels.push(CardLabel {
                rect: clipped,
                kind: CardLabelKind::Duration(ms),
                color: CardLabelColor::OnDarkScrim,
                tr: geometry.tr,
                scale: text_scale,
            });
        }
    }
}

// Keep status text in the visible body when either end scrolls out of view.
fn status_label_rect(
    [x, y, width, height]: [f32; 4],
    line_height: f32,
    inset: f32,
    pending: bool,
) -> Option<[f32; 4]> {
    if width <= inset * 2.0 {
        return None;
    }
    let spare = (height - line_height).max(0.0);
    Some([
        x + inset,
        y + if pending { spare } else { spare * 0.5 },
        width - inset * 2.0,
        line_height.min(height),
    ])
}

fn skeleton_bars(
    [x, y, width, height]: [f32; 4],
    line_height: f32,
    scale: f32,
) -> [Option<[f32; 4]>; 3] {
    let pad = (4.0 * scale).round().max(4.0);
    let top_pad = (2.0 * scale).round().max(2.0);
    let available = height - line_height - pad;
    if available < line_height || width < pad * 3.0 {
        return [None; 3];
    }
    let step = available / 4.0;
    let thickness = (step * 0.4).min(3.0 * scale).max(2.0);
    std::array::from_fn(|index| {
        let fraction = [0.8, 0.6, 0.45][index];
        Some([
            x + pad,
            y + top_pad + step * (index + 1) as f32 - thickness * 0.5,
            (width - pad * 2.0) * fraction,
            thickness,
        ])
    })
}

fn quad([x, y, width, height]: [f32; 4], color: Rgb, alpha: f32) -> QuadInstance {
    QuadInstance {
        pos: [x, y],
        size: [width, height],
        color: [
            f32::from(color.r) / 255.0,
            f32::from(color.g) / 255.0,
            f32::from(color.b) / 255.0,
            alpha,
        ],
    }
}

fn contains_rect(outer: [f32; 4], inner: [f32; 4]) -> bool {
    outer.into_iter().chain(inner).all(f32::is_finite)
        && inner[2] > 0.0
        && inner[3] > 0.0
        && inner[0] >= outer[0]
        && inner[1] >= outer[1]
        && inner[0] + inner[2] <= outer[0] + outer[2]
        && inner[1] + inner[3] <= outer[1] + outer[3]
}

fn intersect(a: [f32; 4], b: [f32; 4]) -> Option<[f32; 4]> {
    if a.into_iter().chain(b).any(|v| !v.is_finite())
        || a[2] <= 0.0
        || a[3] <= 0.0
        || b[2] <= 0.0
        || b[3] <= 0.0
    {
        return None;
    }
    let x = a[0].max(b[0]);
    let y = a[1].max(b[1]);
    let width = (a[0] + a[2]).min(b[0] + b[2]) - x;
    let height = (a[1] + a[3]).min(b[1] + b[3]) - y;
    (width > 0.0 && height > 0.0).then_some([x, y, width, height])
}

fn borders([x, y, w, h]: [f32; 4], thickness: f32) -> [[f32; 4]; 4] {
    let width = thickness.min(w);
    let height = thickness.min(h);
    [
        [x, y, w, height],
        [x, y + h - height, w, height],
        [x, y, width, h],
        [x + w - width, y, width, h],
    ]
}

fn letterbox(
    [x, y, w, h]: [f32; 4],
    source_width: u32,
    source_height: u32,
    inset: f32,
) -> Option<[f32; 4]> {
    if source_width == 0 || source_height == 0 || w <= inset * 2.0 || h <= inset * 2.0 {
        return None;
    }
    let scale =
        ((w - inset * 2.0) / source_width as f32).min((h - inset * 2.0) / source_height as f32);
    let width = source_width as f32 * scale;
    let height = source_height as f32 * scale;
    Some([x + (w - width) * 0.5, y + (h - height) * 0.5, width, height])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn adjacent_fallback_cells_share_one_clipped_background() {
        let mut base = Vec::new();
        let mut run = None;
        let color = Rgb::new(10, 20, 30);
        for column in 0..256 {
            append_fallback_background(
                &mut base,
                &mut run,
                0,
                column,
                color,
                [column as f32 * 8.0, 0.0, 8.0, 16.0],
                [0.0, 0.0, 2048.0, 16.0],
            );
        }
        assert_eq!(base.len(), 1);
        assert_eq!(base[0].size, [2048.0, 16.0]);
        base.clear();
        run = None;
        for column in 0..4 {
            append_fallback_background(
                &mut base,
                &mut run,
                0,
                column,
                color,
                [column as f32 * 8.0, 0.0, 8.0, 16.0],
                [3.0, 2.0, 17.0, 10.0],
            );
        }
        assert_eq!(base.len(), 1);
        assert_eq!(base[0].pos, [3.0, 2.0]);
        assert_eq!(base[0].size, [17.0, 10.0]);
    }

    #[test]
    fn fallback_runs_stop_at_color_row_or_column_gaps() {
        let mut base = Vec::new();
        let mut run = None;
        let a = Rgb::new(1, 2, 3);
        let b = Rgb::new(4, 5, 6);
        for (line, column, color) in [(0, 0, a), (0, 1, b), (0, 3, b), (1, 4, b)] {
            append_fallback_background(
                &mut base,
                &mut run,
                line,
                column,
                color,
                [column as f32 * 8.0, line as f32 * 16.0, 8.0, 16.0],
                [0.0, 0.0, 100.0, 100.0],
            );
        }
        assert_eq!(base.len(), 4);
        assert!(base.iter().all(|quad| quad.size == [8.0, 16.0]));
    }

    fn test_geometry(clip: [f32; 4]) -> CardGeometry {
        CardGeometry {
            grid_origin: [0.0, 0.0],
            cell: [8.0, 16.0],
            clip,
            scale: 1.0,
            tr: kettle_i18n::Translator::default(),
        }
    }

    fn test_colors() -> CardColors {
        CardColors {
            gutter_background: Rgb::new(10, 10, 10),
            surface: Rgb::new(22, 22, 22),
            border: Rgb::new(255, 0, 0),
            skeleton: Rgb::new(60, 60, 60),
            selection: Rgb::new(0, 0, 255),
        }
    }

    #[test]
    fn pending_skeleton_is_static_and_never_enters_status_label_or_short_card() {
        let bars = skeleton_bars([40.0, 16.0, 96.0, 48.0], 16.0, 1.0);
        assert!(bars.iter().all(Option::is_some));
        for bar in bars.into_iter().flatten() {
            assert!(bar[0] >= 40.0 && bar[0] + bar[2] <= 136.0);
            assert!(bar[1] >= 16.0 && bar[1] + bar[3] < 48.0);
        }
        assert_eq!(skeleton_bars([0.0, 0.0, 96.0, 16.0], 16.0, 1.0), [None; 3]);
    }

    #[test]
    fn portrait_and_landscape_posters_letterbox_inside_the_permanent_frame() {
        assert_eq!(
            letterbox([10.0, 20.0, 102.0, 52.0], 200, 100, 1.0),
            Some([11.0, 21.0, 100.0, 50.0])
        );
        assert_eq!(
            letterbox([10.0, 20.0, 102.0, 52.0], 100, 200, 1.0),
            Some([48.5, 21.0, 25.0, 50.0])
        );
        assert!(letterbox([0.0, 0.0, 2.0, 20.0], 1, 1, 1.0).is_none());
    }
    #[test]
    fn card_clip_never_expands_into_adjacent_panes() {
        assert_eq!(
            intersect([10.0, 20.0, 100.0, 60.0], [0.0, 0.0, 50.0, 50.0]),
            Some([10.0, 20.0, 40.0, 30.0])
        );
        assert!(intersect([50.0, 50.0, 20.0, 20.0], [0.0, 0.0, 50.0, 50.0]).is_none());
        assert!(intersect([f32::NAN, 0.0, 10.0, 10.0], [0.0, 0.0, 50.0, 50.0]).is_none());
    }
    /// Each drawn card is recorded with the part of it on screen, which is
    /// where a press is the card's.
    #[test]
    fn a_drawn_card_is_recorded_with_its_visible_part() {
        let (cards, snap, nonce) = crate::inline_cards::tests::fixture();
        let mut frame = CardFrame::default();
        cards.recognize_into(&snap, &mut frame);
        let drawn = |clip: [f32; 4]| {
            let mut scene = CardScene::default();
            scene.append(&cards, &frame, &snap, &test_geometry(clip), &test_colors());
            scene.drawn
        };
        assert_eq!(
            drawn([0.0, 0.0, 640.0, 128.0]),
            [(nonce, [40.0, 16.0, 96.0, 48.0])]
        );
        assert_eq!(
            drawn([0.0, 0.0, 640.0, 40.0]),
            [(nonce, [40.0, 16.0, 96.0, 24.0])]
        );
        assert!(drawn([0.0, 100.0, 640.0, 28.0]).is_empty(), "off screen");
        let card = crate::PaintedCard {
            pane: 1,
            nonce,
            rect: [40.0, 16.0, 96.0, 48.0],
        };
        assert!(card.contains(40.0, 16.0) && card.contains(135.9, 63.9));
        assert!(!card.contains(136.0, 20.0) && !card.contains(50.0, 64.0));
        assert!(!card.contains(39.9, 20.0) && !card.contains(50.0, 15.9));
    }

    /// Codex leaves a four-column gutter; its brand and harness names still
    /// fit whole, so neither is cut to "Kett…".
    #[test]
    fn gutter_labels_fit_a_four_column_codex_gutter() {
        let (cards, snap) = crate::inline_cards::tests::codex_fixture();
        let mut frame = CardFrame::default();
        cards.recognize_into(&snap, &mut frame);
        let mut scene = CardScene::default();
        let cw = 8.0;
        scene.append(
            &cards,
            &frame,
            &snap,
            &test_geometry([0.0, 0.0, 640.0, 256.0]),
            &test_colors(),
        );
        let gutter: Vec<_> = scene
            .labels
            .iter()
            .filter(|label| matches!(label.kind, CardLabelKind::Brand | CardLabelKind::Harness(_)))
            .collect();
        assert_eq!(gutter.len(), 2);
        for label in gutter {
            assert!(label.scale >= 0.625);
            if matches!(label.kind, CardLabelKind::Harness(_)) {
                assert!(label.scale >= 0.75);
            }
            let needed = label.text().chars().count() as f32 * cw * label.scale;
            assert!(
                needed <= label.rect[2] + 0.01,
                "{:?} needs {needed} of {}",
                label.text(),
                label.rect[2]
            );
        }
    }

    #[test]
    fn selected_pending_card_keeps_the_full_gutter_and_frame_above_tint() {
        let (cards, mut snap, _) = crate::inline_cards::tests::fixture();
        let mut frame = CardFrame::default();
        cards.recognize_into(&snap, &mut frame);
        snap.selection = Some(alacritty_terminal::selection::SelectionRange::new(
            kettle_core::Point::new(kettle_core::Line(1), kettle_core::Column(5)),
            kettle_core::Point::new(kettle_core::Line(3), kettle_core::Column(16)),
            true,
        ));
        let mut scene = CardScene::default();
        scene.append(
            &cards,
            &frame,
            &snap,
            &test_geometry([0.0, 0.0, 640.0, 128.0]),
            &test_colors(),
        );
        assert_eq!(scene.labels.len(), 3);
        assert_eq!(scene.labels[0].kind, CardLabelKind::Brand);
        assert_eq!(scene.labels[0].rect, [1.0, 16.0, 38.0, 16.0]);
        assert_eq!(
            scene.labels[1].kind,
            CardLabelKind::Harness(crate::CardHarness::ClaudeHook)
        );
        assert_eq!(scene.labels[1].rect, [1.0, 32.0, 38.0, 16.0]);
        assert_eq!(scene.labels[2].kind, CardLabelKind::Pending);
        assert_eq!(scene.labels[2].rect, [41.0, 48.0, 94.0, 16.0]);
        assert_eq!(scene.base.len(), 4);
        assert!(
            scene.base[1..]
                .iter()
                .all(|bar| bar.pos[1] + bar.size[1] < scene.labels[2].rect[1])
        );
        assert!(scene.posters.is_empty());
        assert_eq!(scene.decoration.len(), 8); // Gutter, three tint runs, four edges.
        assert!(
            scene.decoration[1..4]
                .iter()
                .all(|quad| quad.color[3] == 0.25)
        );
        assert!(
            scene.decoration[4..]
                .iter()
                .all(|quad| quad.color == [1.0, 0.0, 0.0, 1.0])
        );
        let capacities = (
            scene.base.capacity(),
            scene.decoration.capacity(),
            scene.labels.capacity(),
        );
        scene.clear();
        assert!(scene.base.is_empty() && scene.decoration.is_empty() && scene.labels.is_empty());
        assert_eq!(
            capacities,
            (
                scene.base.capacity(),
                scene.decoration.capacity(),
                scene.labels.capacity()
            )
        );
    }

    #[test]
    fn opening_tip_and_video_duration_do_not_overlap() {
        let (mut cards, snap, nonce) = crate::inline_cards::tests::fixture();
        cards.remove(nonce);
        let poster = kettle_core::ImageData::new(160, 90, vec![255; 160 * 90 * 4]).unwrap();
        cards
            .insert(
                nonce,
                crate::CardSpec {
                    rows: 3,
                    columns: 12,
                    harness: crate::CardHarness::ClaudeHook,
                    caption: "diagram.png - raster 640x480".into(),
                    poster: Some(crate::CardPoster::new(&poster)),
                    duration_ms: Some(12_400),
                    canvas: MediaCanvas::Theme,
                },
            )
            .unwrap();
        cards.set_tip(Some(nonce));
        let mut frame = CardFrame::default();
        cards.recognize_into(&snap, &mut frame);
        let mut scene = CardScene::default();
        scene.append(
            &cards,
            &frame,
            &snap,
            &test_geometry([0.0, 0.0, 2000.0, 2000.0]),
            &test_colors(),
        );
        let tip = scene
            .labels
            .iter()
            .find(|label| matches!(label.kind, CardLabelKind::Tip))
            .unwrap();
        for duration in scene
            .labels
            .iter()
            .filter(|label| matches!(label.kind, CardLabelKind::Duration(_)))
        {
            assert!(
                intersect(tip.rect, duration.rect).is_none(),
                "opening tip overlaps video duration"
            );
        }
    }

    /// A video card shows a play glyph inside its poster and its duration on
    /// the poster's foot; any other card shows neither.
    #[test]
    fn a_video_card_shows_play_and_its_length() {
        let (mut cards, snap, nonce) = crate::inline_cards::tests::fixture();
        let mut frame = CardFrame::default();
        cards.recognize_into(&snap, &mut frame);
        let poster = kettle_core::ImageData::new_with_budget(
            160,
            90,
            vec![255; 160 * 90 * 4],
            &kettle_core::GraphicsBudget::previews(),
        );
        let scene_for = |cards: &InlineCards| {
            let mut scene = CardScene::default();
            scene.append(
                cards,
                &frame,
                &snap,
                &test_geometry([0.0, 0.0, 2000.0, 2000.0]),
                &test_colors(),
            );
            scene
        };
        cards.set_poster(nonce, poster.as_ref());
        let plain = scene_for(&cards);
        assert!(
            plain
                .labels
                .iter()
                .all(|label| !matches!(label.kind, CardLabelKind::Duration(_)))
        );
        cards.remove(nonce);
        cards
            .insert(
                nonce,
                crate::CardSpec {
                    rows: 3,
                    columns: 12,
                    harness: crate::CardHarness::ClaudeHook,
                    // The caption the fixture's terminal printed.
                    caption: "diagram.png - raster 640x480".into(),
                    poster: poster.as_ref().map(crate::CardPoster::new),
                    duration_ms: Some(12_400),
                    canvas: MediaCanvas::Theme,
                },
            )
            .unwrap();
        let mut frame = CardFrame::default();
        cards.recognize_into(&snap, &mut frame);
        let mut scene = CardScene::default();
        scene.append(
            &cards,
            &frame,
            &snap,
            &test_geometry([0.0, 0.0, 2000.0, 2000.0]),
            &test_colors(),
        );
        let duration: Vec<_> = scene
            .labels
            .iter()
            .filter(|label| matches!(label.kind, CardLabelKind::Duration(_)))
            .collect();
        assert_eq!(duration.len(), 1);
        assert_eq!(duration[0].text(), "0:12");
        let target = scene.posters[0].test_rect();
        let inside = |[x, y, w, h]: [f32; 4]| {
            x >= target[0] - 0.01
                && y >= target[1] - 0.01
                && x + w <= target[0] + target[2] + 0.01
                && y + h <= target[1] + target[3] + 0.01
        };
        assert!(inside(duration[0].rect), "on the poster");
        assert_eq!(duration[0].color, CardLabelColor::OnDarkScrim);
        // Antialiased SDF play circle + white triangle + rounded duration pill.
        assert_eq!(
            scene.surfaces.len(),
            3,
            "circle scrim, SDF play, duration pill"
        );
        assert_eq!(scene.surfaces[0].params[2], 4.0);
        assert_eq!(scene.surfaces[1].params[2], 1.0);
        assert_eq!(scene.surfaces[1].fill, [1.0, 1.0, 1.0, 1.0]);
        assert!(
            scene
                .surfaces
                .iter()
                .all(|s| inside([s.pos[0], s.pos[1], s.size[0], s.size[1]]))
        );
        assert!(plain.surfaces.is_empty());
        assert_eq!(duration_label(3_725_000), "1:02:05");
        assert_eq!(duration_label(400), "0:00");
    }

    #[test]
    fn transparent_card_canvases_paint_strictly_inside_poster_bounds() {
        let (mut cards, snap, nonce) = crate::inline_cards::tests::fixture();
        let poster = kettle_core::ImageData::new(160, 90, vec![0; 160 * 90 * 4]).unwrap();
        cards.set_poster(nonce, Some(&poster));
        let mut frame = CardFrame::default();
        cards.recognize_into(&snap, &mut frame);

        cards.set_canvas(nonce, MediaCanvas::Theme);
        let mut theme_scene = CardScene::default();
        theme_scene.append(
            &cards,
            &frame,
            &snap,
            &test_geometry([0.0, 0.0, 2000.0, 2000.0]),
            &test_colors(),
        );
        assert_eq!(
            theme_scene.base.len(),
            1,
            "opaque theme cards emit no canvas quads"
        );

        cards.set_canvas(nonce, MediaCanvas::White);
        let mut white_scene = CardScene::default();
        white_scene.append(
            &cards,
            &frame,
            &snap,
            &test_geometry([0.0, 0.0, 2000.0, 2000.0]),
            &test_colors(),
        );
        assert_eq!(
            white_scene.base.len(),
            2,
            "SVG card paints one white matte quad"
        );
        assert_eq!(white_scene.base[1].color, [1.0, 1.0, 1.0, 1.0]);

        cards.set_canvas(nonce, MediaCanvas::Checker);
        let mut checker_scene = CardScene::default();
        checker_scene.append(
            &cards,
            &frame,
            &snap,
            &test_geometry([0.0, 0.0, 2000.0, 2000.0]),
            &test_colors(),
        );
        assert!(
            checker_scene.base.len() > 2,
            "transparent raster paints checker matte"
        );
        let target = checker_scene.posters[0].test_rect();
        for quad in &checker_scene.base[1..] {
            assert!(quad.pos[0] >= target[0] && quad.pos[1] >= target[1]);
            assert!(quad.pos[0] + quad.size[0] <= target[0] + target[2]);
            assert!(quad.pos[1] + quad.size[1] <= target[1] + target[3]);
        }
    }

    /// The tip that a click opens a card shows on its foot, over a
    /// backdrop, only on the card holding it and only once its image is
    /// ready; only a registered card can hold it, and removing the card
    /// takes it away.
    #[test]
    fn the_tip_shows_on_its_ready_card_only() {
        let (mut cards, snap, nonce) = crate::inline_cards::tests::fixture();
        let mut frame = CardFrame::default();
        cards.recognize_into(&snap, &mut frame);
        let scene_for = |cards: &InlineCards| {
            let mut scene = CardScene::default();
            scene.append(
                cards,
                &frame,
                &snap,
                &test_geometry([0.0, 0.0, 2000.0, 2000.0]),
                &test_colors(),
            );
            scene
        };
        let tips = |scene: &CardScene| {
            scene
                .labels
                .iter()
                .filter(|label| label.kind == CardLabelKind::Tip)
                .copied()
                .collect::<Vec<_>>()
        };
        cards.set_tip(Some(nonce));
        assert!(tips(&scene_for(&cards)).is_empty(), "not while pending");
        let poster = kettle_core::ImageData::new_with_budget(
            2,
            1,
            vec![255; 8],
            &kettle_core::GraphicsBudget::previews(),
        );
        cards.set_poster(nonce, poster.as_ref());
        let scene = scene_for(&cards);
        let tip = tips(&scene);
        assert_eq!(tip.len(), 1);
        assert_eq!(tip[0].text(), "Click to open");
        let (_, drawn) = scene.drawn[0];
        assert!(
            tip[0].rect[0] >= drawn[0]
                && tip[0].rect[1] >= drawn[1]
                && tip[0].rect[0] + tip[0].rect[2] <= drawn[0] + drawn[2]
                && tip[0].rect[1] + tip[0].rect[3] <= drawn[1] + drawn[3],
            "on the card"
        );
        assert!(scene.decoration.len() > scene_for(&InlineCards::default()).decoration.len());
        cards.set_tip(None);
        assert!(tips(&scene_for(&cards)).is_empty());
        let other = kettle_core::InlineNonce::new([6, 5, 4, 3, 2, 1]).unwrap();
        cards.set_tip(Some(other));
        assert_eq!(cards.tip(), None, "only a registered card");
        // A tip held by another card, not on screen, leaves this one plain.
        cards
            .insert(
                other,
                crate::CardSpec {
                    rows: 3,
                    columns: 12,
                    harness: crate::CardHarness::ClaudeHook,
                    caption: "other.png - raster 2x1".into(),
                    poster: None,
                    duration_ms: None,
                    canvas: MediaCanvas::Theme,
                },
            )
            .unwrap();
        cards.set_tip(Some(other));
        assert!(tips(&scene_for(&cards)).is_empty(), "not on another card");
        cards.set_tip(Some(nonce));
        cards.remove(nonce);
        assert_eq!(cards.tip(), None, "removal takes the tip");
    }

    #[test]
    fn declined_upload_has_visible_status_and_accepted_upload_does_not() {
        let mut scene = CardScene {
            poster_failures: vec![Some(CardLabel {
                rect: [1.0, 2.0, 80.0, 16.0],
                kind: CardLabelKind::Unavailable,
                color: CardLabelColor::Primary,
                tr: kettle_i18n::Translator::default(),
                scale: 1.0,
            })],
            ..CardScene::default()
        };
        scene.apply_upload_results(std::iter::empty());
        assert_eq!(scene.labels.len(), 1);
        assert_eq!(scene.labels[0].text(), "Unavailable");
        scene.labels.clear();
        scene.apply_upload_results(std::iter::once(0));
        assert!(scene.labels.is_empty());
    }

    #[test]
    fn clipped_letterbox_margin_is_not_an_upload_failure() {
        let (mut cards, snap, nonce) = crate::inline_cards::tests::fixture();
        let poster = kettle_core::ImageData::new_with_budget(
            1,
            2,
            vec![255; 8],
            &kettle_core::GraphicsBudget::previews(),
        );
        cards.set_poster(nonce, poster.as_ref());
        let mut frame = CardFrame::default();
        cards.recognize_into(&snap, &mut frame);
        for (clip, should_fail) in [
            ([40.0, 32.0, 20.0, 16.0], false),
            ([75.0, 32.0, 20.0, 16.0], true),
        ] {
            let mut scene = CardScene::default();
            scene.append(&cards, &frame, &snap, &test_geometry(clip), &test_colors());
            assert_eq!(scene.posters.len(), 1);
            scene.apply_upload_results(std::iter::empty());
            assert_eq!(
                scene
                    .labels
                    .iter()
                    .any(|label| label.kind == CardLabelKind::Unavailable),
                should_fail
            );
        }
    }

    #[test]
    fn decoded_poster_is_owned_by_scene_and_released_when_lists_clear() {
        let (mut cards, snap, nonce) = crate::inline_cards::tests::fixture();
        let account = kettle_core::GraphicsBudget::independent(kettle_core::GraphicsLimits {
            image_bytes: 8,
            retained_bytes: 8,
            process_cpu_bytes: 8,
            transient_cpu_bytes: 8,
            process_gpu_bytes: 8,
            ..kettle_core::GraphicsLimits::default()
        })
        .unwrap();
        let poster = kettle_core::ImageData::new_with_budget(2, 1, vec![255; 8], &account).unwrap();
        cards.set_poster(nonce, Some(&poster));
        let mut frame = CardFrame::default();
        cards.recognize_into(&snap, &mut frame);
        let mut scene = CardScene::default();
        scene.append(
            &cards,
            &frame,
            &snap,
            &test_geometry([0.0, 0.0, 640.0, 128.0]),
            &test_colors(),
        );
        assert_eq!(scene.posters.len(), 1);
        assert_eq!(scene.labels.len(), 2);
        assert!(
            scene.labels.iter().all(|label| matches!(
                label.kind,
                CardLabelKind::Brand | CardLabelKind::Harness(_)
            ))
        );
        assert!(kettle_core::ImageData::new_with_budget(1, 1, vec![0; 4], &account).is_none());
        // The shelf lets its pixels go; the frame still holds them.
        drop(poster);
        assert!(kettle_core::ImageData::new_with_budget(1, 1, vec![0; 4], &account).is_none());
        scene.clear();
        assert!(kettle_core::ImageData::new_with_budget(2, 1, vec![0; 8], &account).is_some());
    }

    fn partial_card_keeps_visible_brand_and_status(line: i32) {
        for state in [
            CardBadgeState::Pending,
            CardBadgeState::Failed,
            CardBadgeState::Ready,
        ] {
            let (mut cards, snap, nonce) = crate::inline_cards::tests::fixture();
            let poster = kettle_core::ImageData::new_with_budget(
                2,
                1,
                vec![255; 8],
                &kettle_core::GraphicsBudget::previews(),
            )
            .unwrap();
            match state {
                CardBadgeState::Pending => {}
                CardBadgeState::Failed => {
                    cards.set_poster(nonce, None);
                }
                CardBadgeState::Ready => {
                    cards.set_poster(nonce, Some(&poster));
                }
            }
            let mut frame = CardFrame::default();
            cards.recognize_into(&snap, &mut frame);
            assert_eq!(frame.blocks.len(), 1);
            frame.blocks[0].line = line;
            let mut scene = CardScene::default();
            scene.append(
                &cards,
                &frame,
                &snap,
                &test_geometry([0.0, 0.0, 640.0, 128.0]),
                &test_colors(),
            );
            if state == CardBadgeState::Ready {
                assert_eq!(scene.posters.len(), 1);
                scene.apply_upload_results(std::iter::empty());
            }
            let y = if line < 0 { 0.0 } else { 112.0 };
            let brand = scene
                .labels
                .iter()
                .find(|label| label.kind == CardLabelKind::Brand)
                .unwrap_or_else(|| {
                    panic!("visible card lost Kettle badge at line {line} for {state:?}")
                });
            assert_eq!(brand.rect, [1.0, y, 38.0, 16.0]);
            let kind = if state == CardBadgeState::Pending {
                CardLabelKind::Pending
            } else {
                CardLabelKind::Unavailable
            };
            let status = scene
                .labels
                .iter()
                .find(|label| label.kind == kind)
                .unwrap_or_else(|| {
                    panic!("visible card lost {kind:?} at line {line} for {state:?}")
                });
            assert_eq!(status.rect, [41.0, y, 94.0, 16.0]);
            assert!(
                scene
                    .labels
                    .iter()
                    .all(|label| label.rect[1] >= 0.0 && label.rect[1] + label.rect[3] <= 128.0)
            );
        }
    }

    #[test]
    fn card_with_only_last_row_visible_keeps_brand_and_typed_status() {
        partial_card_keeps_visible_brand_and_status(-2);
    }

    #[test]
    fn card_with_only_first_row_visible_keeps_brand_and_typed_status() {
        partial_card_keeps_visible_brand_and_status(7);
    }
}
