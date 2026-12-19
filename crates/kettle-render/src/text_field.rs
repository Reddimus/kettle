//! Modal text uses search's shaping, grapheme clusters and selection geometry.
use super::{Attrs, Family, FontSystem, GColor, Metrics, Rect4, Shaping, TextBuffer};
use crate::search::{
    SearchBarSegment, SearchControl, clamped_editor_selection, cluster_spans, cluster_stops,
    segment_clusters, shape_search_segment, starts_right_to_left, stop_x,
};

#[derive(Clone, Debug, PartialEq)]
pub struct TextFieldOverlay {
    /// A contained picker header reserves room for the full query and a caret
    /// gap before fitting complete hint segments ending with the Esc action.
    pub picker_header: bool,
    /// What a picker's empty query field says it is for, in the secondary
    /// text colour. Paint only: it is never the field's value.
    pub placeholder: String,
    pub text: String,
    pub cursor_byte: usize,
    pub selection: Option<(usize, usize)>,
    pub horizontal_scroll: usize,
    pub rect: Rect4,
    pub prefix: String,
    pub hint: String,
    pub accent_palette: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextFieldLayout {
    pub editor: Rect4,
    pub text_left: f32,
    pub stops: Vec<(usize, f32)>,
    pub caret: Rect4,
    pub selection: Vec<Rect4>,
}

/// Prefixes fit at most 30% of the field. Picker headers never abbreviate the
/// final action or displace the full query; other fields may ellipsize hints.
/// An empty picker query's placeholder comes before the hint: the hint gives
/// way when only that lets the placeholder show, and is back once a query
/// replaces it. Measuring and painting share these strings and their clipped
/// slots.
pub fn text_field_labels(field: &TextFieldOverlay, cw: f32) -> (String, String) {
    let budget = if cw > 0.0 {
        (field.rect.2.max(0.0) * 0.3 / cw).floor() as usize
    } else {
        0
    };
    let prefix = super::fit_single_line_label(&field.prefix, budget);
    let hint = if field.picker_header {
        let hint = picker_header_hint(field, &prefix, cw);
        // The editor slot's width with and without the hint, as
        // `text_field_rects` lays it out.
        let prefix_w = super::display_width(&prefix) as f32 * cw;
        let hint_w = super::display_width(&hint) as f32 * cw;
        let crowds_placeholder = wants_placeholder(field, cw)
            && !placeholder_fits(&field.placeholder, field.rect.2 - prefix_w - hint_w, cw)
            && placeholder_fits(&field.placeholder, field.rect.2 - prefix_w, cw);
        if crowds_placeholder {
            String::new()
        } else {
            hint
        }
    } else {
        field_hint(&field.hint, budget)
    };
    (prefix, hint)
}

/// Columns a field keeps clear after its hint: the two its prefix keeps
/// before its text (`"  ▸ "`), and a picker header after its own hint. Title
/// edit spans the window, so without them the hint touches the window's edge.
const HINT_TRAILING_GAP: usize = 2;

/// A field's hint fitted to `budget` columns, its trailing gap included.
fn field_hint(hint: &str, budget: usize) -> String {
    let hint = super::fit_key_hint(hint, budget.saturating_sub(HINT_TRAILING_GAP));
    if hint.is_empty() {
        hint
    } else {
        format!("{hint}{:width$}", "", width = HINT_TRAILING_GAP)
    }
}

fn picker_header_hint(field: &TextFieldOverlay, prefix: &str, cw: f32) -> String {
    if !cw.is_finite() || cw <= 0.0 || !field.rect.2.is_finite() || field.hint.is_empty() {
        return String::new();
    }
    let reserved = super::display_width(prefix) + super::display_width(&field.text).max(1) + 4;
    let fits = |hint: &str| (reserved + super::display_width(hint)) as f32 * cw <= field.rect.2;
    if fits(&field.hint) {
        return format!("{}  ", field.hint);
    }
    let Some(last) = field
        .hint
        .strip_prefix('(')
        .and_then(|hint| hint.strip_suffix(')'))
        .and_then(|hint| hint.rsplit(" · ").next())
        .filter(|last| {
            last.strip_prefix("Esc ")
                .is_some_and(|action| !action.is_empty())
        })
    else {
        return String::new();
    };
    // Generic fields may ellipsize their last action. Pickers must keep it whole.
    let minimum = format!("({last})");
    if !fits(&minimum) {
        return String::new();
    }
    // Division can round an exactly fitting fractional-width column down.
    let columns = (field.rect.2 / cw).round() as usize;
    let columns = if columns as f32 * cw > field.rect.2 {
        columns.saturating_sub(1)
    } else {
        columns
    };
    let budget = columns
        .saturating_sub(reserved)
        .max(super::display_width(&minimum));
    let hint = super::fit_key_hint(&field.hint, budget);
    format!("{hint}  ")
}

/// Whether `field` would show a placeholder in a slot wide enough: a picker
/// header's empty query (an IME preedit counts as text) with one to show.
fn wants_placeholder(field: &TextFieldOverlay, cw: f32) -> bool {
    field.picker_header && field.text.is_empty() && !field.placeholder.is_empty() && cw > 0.0
}

/// Whether `placeholder` fits whole in an editor slot `width` wide, less its
/// 2 px inset and a two-column gap before the hint.
fn placeholder_fits(placeholder: &str, width: f32, cw: f32) -> bool {
    let columns = ((width.max(0.0) - 2.0) / cw).floor() - 2.0;
    columns >= super::display_width(placeholder) as f32
}

/// The placeholder a picker header paints in its empty editor slot: the
/// whole string when it fits the slot less a two-column gap before the hint,
/// otherwise nothing, since a cut-off "Type a c…" reads worse than an empty
/// field. The hint gives way to it first (see [`text_field_labels`]). Hidden
/// too while the field holds text (an IME preedit included) and outside
/// picker headers. Paint measures and draws this same string.
pub fn text_field_placeholder(field: &TextFieldOverlay, cw: f32) -> String {
    if !wants_placeholder(field, cw) {
        return String::new();
    }
    let editor = text_field_rects(field, cw)[1];
    if placeholder_fits(&field.placeholder, editor.2, cw) {
        field.placeholder.clone()
    } else {
        String::new()
    }
}

pub fn text_field_rects(field: &TextFieldOverlay, cw: f32) -> [Rect4; 3] {
    let (x, y, w, h) = field.rect;
    let (prefix, hint) = text_field_labels(field, cw);
    let prefix = super::display_width(&prefix) as f32 * cw;
    let hint = super::display_width(&hint) as f32 * cw;
    [
        (x, y, prefix, h),
        (x + prefix, y, (w - prefix - hint).max(0.0), h),
        (x + w - hint, y, hint, h),
    ]
}

/// Match fixed-height fields to their band for painting and pointer geometry.
pub fn text_field_cell_width(field: &TextFieldOverlay, cw: f32, line_height: f32) -> f32 {
    cw * crate::tab_text_scale(field.rect.3, line_height)
}

pub(crate) fn prepare_text_field(
    fonts: &mut FontSystem,
    buffer: &mut TextBuffer,
    field: &TextFieldOverlay,
    cw: f32,
    metrics: Metrics,
    family: &str,
) -> TextFieldLayout {
    prepare_text_field_with_selection(fonts, buffer, field, cw, metrics, family, None)
}

pub(crate) fn prepare_text_field_with_selection(
    fonts: &mut FontSystem,
    buffer: &mut TextBuffer,
    field: &TextFieldOverlay,
    cw: f32,
    metrics: Metrics,
    family: &str,
    selection_color: Option<GColor>,
) -> TextFieldLayout {
    let cw = text_field_cell_width(field, cw, metrics.line_height);
    let scale = crate::tab_text_scale(field.rect.3, metrics.line_height);
    let metrics = Metrics::new(metrics.font_size * scale, metrics.line_height * scale);
    let editor = text_field_rects(field, cw)[1];
    let segment = SearchBarSegment {
        control: Some(SearchControl::Editor),
        rect: editor,
        left: editor.0,
        text: field.text.clone(),
        rtl: starts_right_to_left(&field.text),
    };
    let selection = selection_color.and_then(|color| {
        clamped_editor_selection(&field.text, field.selection, 0)
            .map(|(start, end)| (start, end, color))
    });
    shape_search_segment(
        fonts,
        buffer,
        &segment,
        Metrics::new(metrics.font_size, editor.3.max(metrics.font_size)),
        Family::Name(family),
        true,
        selection,
    );
    let clusters = segment_clusters(buffer, &segment);
    let stops = cluster_stops(&clusters);
    layout_text_field(field, editor, &stops, &clusters)
}

fn layout_text_field(
    field: &TextFieldOverlay,
    editor: Rect4,
    stops: &[(usize, f32)],
    clusters: &[super::SearchEditorCluster],
) -> TextFieldLayout {
    let cursor_x = stop_x(stops, field.cursor_byte);
    let width = (editor.2 - 4.0).max(0.0);
    use unicode_segmentation::UnicodeSegmentation as _;
    use unicode_width::UnicodeWidthStr as _;
    let mut column = 0;
    let scroll_byte = field
        .text
        .grapheme_indices(true)
        .find_map(|(byte, g)| {
            if column >= field.horizontal_scroll {
                Some(byte)
            } else {
                column += g.width();
                None
            }
        })
        .unwrap_or(field.text.len());
    // A logical boundary can sit at the right edge of an RTL run. Never
    // displace fitting text, or scroll past the shaped text's overflow.
    let max_scroll = (clusters.iter().map(|c| c.right).fold(0.0_f32, f32::max) - width).max(0.0);
    let desired = stop_x(stops, scroll_byte).clamp(0.0, max_scroll);
    let scroll = desired.clamp((cursor_x - width).max(0.0), cursor_x.max(0.0));
    let mut text_left = editor.0 + 2.0 - scroll;
    // Scrolled text starts on a whole grapheme. A cluster cut by the
    // field's left edge (where painting clips, at a whole pixel) would leave
    // a sliver there that reads as a second caret, so it goes out of sight
    // with the caret still in view.
    let clip = editor.0.floor();
    if scroll > 0.0
        && let Some(cut) = clusters
            .iter()
            .find(|c| text_left + c.left < clip - 0.01 && text_left + c.right > clip + 0.01)
        && cut.right <= cursor_x
    {
        text_left = clip - cut.right;
    }
    let clamp = |x: f32| x.clamp(editor.0, editor.0 + editor.2);
    let selection = field.selection.map_or_else(Vec::new, |(a, b)| {
        cluster_spans(clusters, a.min(b), a.max(b))
            .into_iter()
            .filter_map(|(a, b)| {
                let (a, b) = (clamp(text_left + a), clamp(text_left + b));
                (b > a).then_some((a, editor.1 + 2.0, b - a, (editor.3 - 4.0).max(0.0)))
            })
            .collect()
    });
    TextFieldLayout {
        editor,
        text_left,
        stops: stops
            .iter()
            .map(|&(byte, x)| (byte, text_left + x))
            .collect(),
        caret: (
            clamp(text_left + cursor_x),
            editor.1 + 2.0,
            1.0_f32.min(editor.2),
            (editor.3 - 4.0).max(0.0),
        ),
        selection,
    }
}

impl super::Renderer {
    /// Shape the exact painter input for pointer and IME use, including preedit.
    pub fn measure_text_field(&mut self, field: &TextFieldOverlay) -> TextFieldLayout {
        let mut buffer = TextBuffer::new(&mut self.font_system, self.metrics);
        let cw = self.overlay_text_cell_width();
        prepare_text_field(
            &mut self.font_system,
            &mut buffer,
            field,
            cw,
            self.metrics,
            &self.font_family,
        )
    }
}

pub(crate) fn shape_field_label(
    fonts: &mut FontSystem,
    buffer: &mut TextBuffer,
    text: &str,
    height: f32,
    metrics: Metrics,
    family: &str,
) {
    let scale = crate::tab_text_scale(height, metrics.line_height);
    let font_size = metrics.font_size * scale;
    buffer.set_metrics(Metrics::new(font_size, height.max(font_size)));
    buffer.set_size(None, Some(height));
    buffer.set_text(
        text,
        &Attrs::new().family(Family::Name(family)),
        Shaping::Advanced,
        None,
    );
    buffer.shape_until_scroll(fonts, false);
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_segmentation::UnicodeSegmentation as _;

    #[test]
    fn fitting_rtl_text_stays_visible_at_every_caret_and_scroll_boundary() {
        let mut fonts = FontSystem::new();
        for face in kettle_config::font::all() {
            crate::load_bundled_font(&mut fonts, face);
        }
        let metrics = Metrics::new(13.0, 26.0);
        let mut buffer = TextBuffer::new(&mut fonts, metrics);
        buffer.set_wrap(glyphon::cosmic_text::Wrap::None);
        for text in [
            "\u{627}\u{644}\u{633}\u{644}\u{627}\u{645}",
            "\u{5e9}\u{5dc}\u{5d5}\u{5dd} abc",
        ] {
            for cursor in text
                .grapheme_indices(true)
                .map(|(i, _)| i)
                .chain([text.len()])
            {
                for horizontal_scroll in [0, 1, 20] {
                    let field = TextFieldOverlay {
                        picker_header: false,
                        placeholder: String::new(),
                        text: text.into(),
                        cursor_byte: cursor,
                        selection: Some((0, text.len())),
                        horizontal_scroll,
                        rect: (20.0, 30.0, 400.0, 26.0),
                        prefix: String::new(),
                        hint: String::new(),
                        accent_palette: 5,
                    };
                    let layout = prepare_text_field(
                        &mut fonts,
                        &mut buffer,
                        &field,
                        8.0,
                        metrics,
                        "JetBrains Mono",
                    );
                    assert!(
                        layout.stops.iter().all(|&(_, x)| x >= layout.editor.0 + 2.0
                            && x <= layout.editor.0 + layout.editor.2 - 2.0),
                        "{text:?}/{cursor}/{horizontal_scroll}: {:?}",
                        layout.stops
                    );
                    let clusters = segment_clusters(
                        &buffer,
                        &SearchBarSegment {
                            control: Some(SearchControl::Editor),
                            rect: layout.editor,
                            left: layout.editor.0,
                            text: text.into(),
                            rtl: starts_right_to_left(text),
                        },
                    );
                    assert!(
                        clusters
                            .iter()
                            .all(|c| layout.text_left + c.left >= layout.editor.0
                                && layout.text_left + c.right <= layout.editor.0 + layout.editor.2)
                    );
                    let selection_width: f32 = layout.selection.iter().map(|r| r.2).sum();
                    let shaped_width: f32 = cluster_spans(&clusters, 0, text.len())
                        .iter()
                        .map(|(a, b)| b - a)
                        .sum();
                    assert!(shaped_width > 0.0);
                    assert!((selection_width - shaped_width).abs() < 0.01);
                }
            }
        }
    }

    /// A long value scrolled to its end, as Settings' Image file prompt is
    /// while typing a path, starts on a whole grapheme: no glyph is cut by
    /// the field's left edge, where its leftover stroke read as a second
    /// caret. The caret stays in the field.
    #[test]
    fn scrolled_text_starts_on_a_whole_grapheme() {
        let mut fonts = FontSystem::new();
        for face in kettle_config::font::all() {
            crate::load_bundled_font(&mut fonts, face);
        }
        let metrics = Metrics::new(13.0, 26.0);
        let mut buffer = TextBuffer::new(&mut fonts, metrics);
        buffer.set_wrap(glyphon::cosmic_text::Wrap::None);
        let mut checked = 0;
        for text in [
            "/Users/someone/Pictures/Wallpapers/a-very-long-file-name.png",
            "\u{65e5}\u{672c}\u{8a9e}".repeat(12).as_str(),
        ] {
            let ends: Vec<usize> = text
                .grapheme_indices(true)
                .map(|(i, _)| i)
                .chain([text.len()])
                .collect();
            for width in 90..140 {
                for (cursor, horizontal_scroll) in [(text.len(), 0), (ends[ends.len() / 2], 9)] {
                    let field = TextFieldOverlay {
                        picker_header: false,
                        placeholder: String::new(),
                        text: text.into(),
                        cursor_byte: cursor,
                        selection: None,
                        horizontal_scroll,
                        rect: (20.5, 30.0, width as f32, 26.0),
                        prefix: String::new(),
                        hint: String::new(),
                        accent_palette: 5,
                    };
                    let layout = prepare_text_field(
                        &mut fonts,
                        &mut buffer,
                        &field,
                        8.0,
                        metrics,
                        "JetBrains Mono",
                    );
                    let clip = layout.editor.0.floor();
                    let clusters = segment_clusters(
                        &buffer,
                        &SearchBarSegment {
                            control: Some(SearchControl::Editor),
                            rect: layout.editor,
                            left: layout.editor.0,
                            text: text.into(),
                            rtl: false,
                        },
                    );
                    assert!(
                        layout.text_left < layout.editor.0,
                        "{text} {width}: scrolled"
                    );
                    for cluster in &clusters {
                        let (left, right) = (
                            layout.text_left + cluster.left,
                            layout.text_left + cluster.right,
                        );
                        assert!(
                            !(left < clip - 0.01 && right > clip + 0.01),
                            "{text} {width}: a cluster spans the edge at {clip}: {left}..{right}"
                        );
                    }
                    assert!(layout.caret.0 >= layout.editor.0);
                    assert!(layout.caret.0 + layout.caret.2 <= layout.editor.0 + layout.editor.2);
                    checked += 1;
                }
            }
        }
        assert_eq!(checked, 200);
    }

    #[test]
    fn modal_paint_hit_testing_and_caret_use_the_same_shaped_stops() {
        let mut fonts = FontSystem::new();
        for face in kettle_config::font::all() {
            crate::load_bundled_font(&mut fonts, face);
        }
        let metrics = Metrics::new(13.0, 26.0);
        let mut buffer = TextBuffer::new(&mut fonts, metrics);
        buffer.set_wrap(glyphon::cosmic_text::Wrap::None);
        for text in [
            "abcdefghijklmnopqrstuvwxyz",
            "a\u{301}\u{1f469}\u{200d}\u{1f4bb}\u{65e5}\u{672c}z",
            "\u{65e5}\u{672c}\u{8a9e}".repeat(20).as_str(),
            "\u{627}\u{644}\u{633}\u{644}\u{627}\u{645}",
            "\u{627}\u{644}\u{633}\u{644}\u{627}\u{645}"
                .repeat(20)
                .as_str(),
        ] {
            for cursor in text
                .grapheme_indices(true)
                .map(|(i, _)| i)
                .chain([text.len()])
            {
                let field = TextFieldOverlay {
                    picker_header: false,
                    placeholder: String::new(),
                    text: text.into(),
                    cursor_byte: cursor,
                    selection: Some((0, cursor)),
                    horizontal_scroll: 0,
                    rect: (20.0, 30.0, 100.0, 26.0),
                    prefix: String::new(),
                    hint: String::new(),
                    accent_palette: 5,
                };
                let layout = prepare_text_field(
                    &mut fonts,
                    &mut buffer,
                    &field,
                    8.0,
                    metrics,
                    "JetBrains Mono",
                );
                let painted_x = layout
                    .stops
                    .iter()
                    .find(|(byte, _)| *byte == cursor)
                    .unwrap()
                    .1;
                assert!((painted_x - layout.caret.0).abs() < 0.01);
                assert!(layout.caret.0 >= layout.editor.0);
                assert!(layout.caret.0 + layout.caret.2 <= layout.editor.0 + layout.editor.2);
                let nearest = layout
                    .stops
                    .iter()
                    .min_by(|a, b| (a.1 - painted_x).abs().total_cmp(&(b.1 - painted_x).abs()))
                    .unwrap();
                // Missing-glyph fonts can give distinct graphemes the same stop.
                assert!((nearest.1 - painted_x).abs() < 0.01);
                for &(x, y, w, h) in &layout.selection {
                    assert!(x >= layout.editor.0 && x + w <= layout.editor.0 + layout.editor.2);
                    assert!(y >= layout.editor.1 && y + h <= layout.editor.1 + layout.editor.3);
                }
            }
        }
    }

    #[test]
    fn long_hints_are_shortened_to_the_slot_they_are_painted_in() {
        let cw = 8.0;
        for width in [120.0, 400.0, 875.0, 2000.0] {
            let field = TextFieldOverlay {
                picker_header: false,
                placeholder: String::new(),
                text: "spilt".into(),
                cursor_byte: 3,
                selection: None,
                horizontal_scroll: 0,
                rect: (0.0, 0.0, width, 26.0),
                prefix: "⌘ ".into(),
                hint: "(Enter run · Tab/↑↓ select · Esc cancel)".into(),
                accent_palette: 5,
            };
            let (_, hint) = text_field_labels(&field, cw);
            let [_, _, slot] = text_field_rects(&field, cw);
            let painted = crate::display_width(&hint) as f32 * cw;
            assert!(painted <= slot.2 + 0.001, "{width}: {hint:?}");
            assert!(slot.2 <= width * 0.3 + 0.001);
            let fits = |hint: &str| (crate::display_width(hint) + 2) as f32 * cw <= width * 0.3;
            let shown = hint.trim_end();
            if fits(&field.hint) {
                assert_eq!(shown, field.hint);
            } else if fits("(Esc cancel)") {
                assert!(shown.ends_with("Esc cancel)"), "{width}: {hint:?}");
            } else {
                assert!(shown.ends_with('…'), "{width}: {hint:?}");
            }
        }
    }

    /// Title edit spans the window (`title_edit_rect_for`), so its hint must
    /// end two columns short of the field's right edge, as its `"  ▸ "`
    /// prefix starts two columns in, instead of touching the window's edge.
    #[test]
    fn a_field_hint_keeps_the_two_column_inset_its_prefix_keeps() {
        for language in [kettle_i18n::Language::En, kettle_i18n::Language::Es] {
            let tr = kettle_i18n::Translator::new(language);
            let hint = format!(
                "(Enter {} · Esc {})",
                tr.text(kettle_i18n::Text::EditHintApply),
                tr.text(kettle_i18n::Text::PickerHintCancel)
            );
            for (width, cw) in [(1280.0, 8.4), (1203.0, 8.4), (960.0, 8.0), (2560.0, 16.8)] {
                let field = TextFieldOverlay {
                    picker_header: false,
                    placeholder: String::new(),
                    text: "renamed tab".into(),
                    cursor_byte: 11,
                    selection: None,
                    horizontal_scroll: 0,
                    rect: (0.0, 0.0, width, 32.0),
                    prefix: crate::title_edit_prefix("Edit tab title:"),
                    hint: hint.clone(),
                    accent_palette: 3,
                };
                let (prefix, shown) = text_field_labels(&field, cw);
                assert!(prefix.starts_with("  "), "{prefix:?}");
                assert_eq!(shown, format!("{hint}  "), "{width}");
                let [_, editor, slot] = text_field_rects(&field, cw);
                assert!((slot.0 + slot.2 - width).abs() < 0.001);
                assert!((editor.0 + editor.2 - slot.0).abs() < 0.001);
                // The last painted glyph ends two columns inside the edge.
                let ink_end = slot.0 + crate::display_width(&hint) as f32 * cw;
                assert!(
                    (width - ink_end - 2.0 * cw).abs() < 0.001,
                    "{width}: {ink_end}"
                );
            }
            // A slot too narrow for the gap and any hint shows neither.
            let mut field = TextFieldOverlay {
                picker_header: false,
                placeholder: String::new(),
                text: String::new(),
                cursor_byte: 0,
                selection: None,
                horizontal_scroll: 0,
                rect: (0.0, 0.0, 8.0 * 6.0, 26.0),
                prefix: String::new(),
                hint: hint.clone(),
                accent_palette: 3,
            };
            assert!(text_field_labels(&field, 8.0).1.is_empty());
            field.hint.clear();
            field.rect.2 = 1280.0;
            assert!(text_field_labels(&field, 8.0).1.is_empty());
        }
    }

    #[test]
    fn narrow_key_hints_drop_segments_before_the_way_out() {
        let hint = "(Enter run · Tab/↑↓ select · Esc cancel)";
        assert_eq!(crate::fit_key_hint(hint, 40), hint);
        assert_eq!(crate::fit_key_hint(hint, 39), "(Enter run · Esc cancel)");
        assert_eq!(crate::fit_key_hint(hint, 24), "(Enter run · Esc cancel)");
        assert_eq!(crate::fit_key_hint(hint, 23), "(Esc cancel)");
        assert_eq!(crate::fit_key_hint(hint, 12), "(Esc cancel)");
        assert_eq!(crate::fit_key_hint(hint, 11), "(Esc cance…");
        assert_eq!(crate::fit_key_hint(hint, 0), "");
        // Middle segments go before leading ones.
        let ssh = "(Enter connect · Tab complete · ↑↓ select · Esc cancel)";
        assert_eq!(
            crate::fit_key_hint(ssh, 44),
            "(Enter connect · Tab complete · Esc cancel)"
        );
        assert_eq!(crate::fit_key_hint(ssh, 28), "(Enter connect · Esc cancel)");
        // Spanish keeps its way out too, and other text is a plain label.
        let tr = kettle_i18n::Translator::new(kettle_i18n::Language::Es);
        let es = format!(
            "(Enter {} · Tab/↑↓ {} · Esc {})",
            tr.text(kettle_i18n::Text::PickerHintRun),
            tr.text(kettle_i18n::Text::PickerHintSelect),
            tr.text(kettle_i18n::Text::PickerHintCancel)
        );
        assert_eq!(crate::fit_key_hint(&es, 20), "(Esc cancelar)");
        assert_eq!(crate::fit_key_hint("no hint shape", 6), "no hi…");
    }

    #[test]
    fn translated_prefixes_and_hints_leave_a_clipped_editor_slot() {
        for language in [kettle_i18n::Language::En, kettle_i18n::Language::Es] {
            let tr = kettle_i18n::Translator::new(language);
            for width in [0.0, 1.0, 40.0, 300.0, 800.0] {
                let field = TextFieldOverlay {
                    picker_header: false,
                    placeholder: String::new(),
                    text: String::new(),
                    cursor_byte: 0,
                    selection: None,
                    horizontal_scroll: 0,
                    rect: (0.0, 10.0, width, 26.0),
                    prefix: crate::theme_picker_prefix(&tr),
                    hint: tr.text(kettle_i18n::Text::PickerHintRestore).into(),
                    accent_palette: 5,
                };
                let [prefix, editor, hint] = text_field_rects(&field, 8.0);
                assert_eq!(editor.0, prefix.0 + prefix.2);
                assert!((editor.0 + editor.2 - hint.0).abs() < 0.001);
                assert!((hint.0 + hint.2 - width).abs() < 0.001);
                assert!(editor.2 >= width * 0.39);
            }
        }
    }

    #[test]
    fn selection_span_offsets_past_direction_mark_and_clears() {
        assert_eq!(
            clamped_editor_selection("\u{65e5}", Some((1, 2)), 0),
            Some((0, 3))
        );
        assert_eq!(clamped_editor_selection("\u{65e5}", Some((0, 3)), 3), None);
        let mut fonts = FontSystem::new();
        let metrics = Metrics::new(13.0, 26.0);
        let mut buffer = TextBuffer::new(&mut fonts, metrics);
        let mut field = TextFieldOverlay {
            picker_header: false,
            placeholder: String::new(),
            text: "abcd".into(),
            cursor_byte: 1,
            selection: Some((3, 1)),
            horizontal_scroll: 0,
            rect: (0.0, 0.0, 200.0, 26.0),
            prefix: String::new(),
            hint: String::new(),
            accent_palette: 4,
        };
        let ink = GColor::rgba(10, 20, 30, 128);
        prepare_text_field_with_selection(
            &mut fonts,
            &mut buffer,
            &field,
            8.0,
            metrics,
            "JetBrains Mono",
            Some(ink),
        );
        let got: Vec<_> = (0..4)
            .map(|i| buffer.lines[0].attrs_list().get_span(3 + i).color_opt)
            .collect();
        assert_eq!(got, vec![None, Some(ink), Some(ink), None]);
        field.selection = None;
        prepare_text_field_with_selection(
            &mut fonts,
            &mut buffer,
            &field,
            8.0,
            metrics,
            "JetBrains Mono",
            Some(ink),
        );
        assert!((0..4).all(|i| {
            buffer.lines[0]
                .attrs_list()
                .get_span(3 + i)
                .color_opt
                .is_none()
        }));
    }
}

#[cfg(test)]
mod picker_header_tests {
    use super::*;

    fn field(hint: &str) -> TextFieldOverlay {
        TextFieldOverlay {
            picker_header: true,
            placeholder: String::new(),
            text: "año".into(),
            cursor_byte: 4,
            selection: None,
            horizontal_scroll: 0,
            rect: (16.0, 70.0, 720.0, 30.0),
            prefix: "  ⌘ ".into(),
            hint: hint.into(),
            accent_palette: 5,
        }
    }

    /// The command palette's key hint, as the UI builds it, in `tr`.
    fn palette_hint(tr: &kettle_i18n::Translator) -> String {
        use kettle_i18n::Text;
        format!(
            "(Enter {} · Tab/↑↓ {} · Esc {})",
            tr.text(Text::PickerHintRun),
            tr.text(Text::PickerHintSelect),
            tr.text(Text::PickerHintCancel)
        )
    }

    /// A palette header `width` px wide holding `text`, with `placeholder`,
    /// `hint` and the palette's `⌘` prefix.
    fn palette_field(placeholder: &str, hint: &str, text: &str, width: f32) -> TextFieldOverlay {
        TextFieldOverlay {
            picker_header: true,
            placeholder: placeholder.into(),
            text: text.into(),
            cursor_byte: text.len(),
            selection: None,
            horizontal_scroll: 0,
            rect: (10.0, 10.0, width, 30.0),
            prefix: "  \u{2318} ".into(),
            hint: hint.into(),
            accent_palette: 5,
        }
    }

    #[test]
    fn picker_hint_fallback_preserves_complete_actions_at_exact_boundaries() {
        for (full, middle, last, columns) in [
            (
                "(Enter run · Tab/↑↓ select · Esc cancel)",
                "(Enter run · Esc cancel)",
                "(Esc cancel)",
                [51.0, 35.0, 23.0],
            ),
            (
                "(Enter ejecutar · Tab/↑↓ seleccionar · Esc cancelar)",
                "(Enter ejecutar · Esc cancelar)",
                "(Esc cancelar)",
                [63.0, 42.0, 25.0],
            ),
        ] {
            for cw in [5.69, 7.25, 7.37, 8.0, 8.3, 9.6, 13.0] {
                for (cols, expected, below) in [
                    (columns[0], full, middle),
                    (columns[1], middle, last),
                    (columns[2], last, ""),
                ] {
                    for offset in [-0.01, 0.0, 0.01] {
                        let mut field = field(full);
                        field.rect.2 = cols * cw + offset;
                        let expected = if offset < 0.0 { below } else { expected };
                        let expected = if expected.is_empty() {
                            String::new()
                        } else {
                            format!("{expected}  ")
                        };
                        assert_eq!(
                            text_field_labels(&field, cw).1,
                            expected,
                            "{cw}/{cols}/{offset}"
                        );
                        let [prefix, editor, hint] = text_field_rects(&field, cw);
                        assert_eq!(editor.0, prefix.0 + prefix.2);
                        assert!((editor.0 + editor.2 - hint.0).abs() < 0.001);
                        assert!((hint.0 + hint.2 - field.rect.0 - field.rect.2).abs() < 0.001);
                        if !expected.is_empty() {
                            assert!(editor.2 + 0.001 >= 5.0 * cw);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn picker_hint_fallback_budgets_the_entire_projected_query() {
        let mut field = field("(Enter run · Tab/↑↓ select · Esc cancel)");
        field.rect.2 = 168.0;
        field.text.clear();
        field.cursor_byte = 0;
        assert_eq!(text_field_labels(&field, 8.0).1, "(Esc cancel)  ");
        field.rect.2 -= 0.01;
        assert!(text_field_labels(&field, 8.0).1.is_empty());
        field.rect.2 = 328.0;
        for query in ["a\u{301}", "界", "👩‍💻", "שלום abc", "año"] {
            field.text = query.into();
            for scroll in [0, 1, 100] {
                field.horizontal_scroll = scroll;
                field.cursor_byte = query.len();
                field.selection = Some((0, query.len()));
                let hint = text_field_labels(&field, 8.0).1;
                assert!(hint.ends_with("Esc cancel)  "), "{query:?}: {hint:?}");
                assert!(!hint.contains('…'));
                let editor = text_field_rects(&field, 8.0)[1];
                assert!(editor.2 >= (crate::display_width(query).max(1) + 2) as f32 * 8.0);
            }
        }
        field.text = "long projected query including preedit ".repeat(4);
        for cursor in [0, field.text.len()] {
            field.cursor_byte = cursor;
            assert!(text_field_labels(&field, 8.0).1.is_empty());
            assert_eq!(text_field_rects(&field, 8.0)[1].2, 296.0);
        }
    }

    #[test]
    fn picker_hint_fallback_does_not_reinterpret_other_hint_shapes() {
        for hint in [
            "",
            "plain hint",
            "(Enter run · Other action)",
            "Enter run · Esc cancel",
        ] {
            let mut field = field(hint);
            assert_eq!(text_field_labels(&field, 8.0).1.trim_end(), hint);
            field.rect.2 = 80.0;
            assert!(text_field_labels(&field, 8.0).1.is_empty());
        }
        for cw in [0.0, -8.0, f32::INFINITY, f32::NAN] {
            assert!(
                text_field_labels(&field("(Enter run · Esc cancel)"), cw)
                    .1
                    .is_empty()
            );
        }
    }

    /// The palette's placeholders (the command palette's and the keyboard
    /// shortcut list's), in either language, show whole in the editor slot
    /// with a two-column gap before the hint, or not at all; a typed query,
    /// an IME preedit or a non-picker field shows none.
    #[test]
    fn picker_placeholder_fits_its_slot_and_never_reaches_the_hint() {
        use kettle_i18n::{Language, Text, Translator};
        for language in [Language::En, Language::Es] {
            let tr = Translator::new(language);
            let hint = palette_hint(&tr);
            for placeholder in [
                Text::PickerPlaceholderCommand,
                Text::PickerPlaceholderShortcuts,
            ]
            .map(|text| tr.text(text))
            {
                for cw in [7.0_f32, 8.0, 9.6, 16.0] {
                    for width in [120.0_f32, 200.0, 300.0, 360.0, 448.0, 560.0, 720.0, 1440.0] {
                        let mut field = palette_field(placeholder, &hint, "", width);
                        let shown = text_field_placeholder(&field, cw);
                        let [_, editor, hint_slot] = text_field_rects(&field, cw);
                        let right = editor.0 + 2.0 + crate::display_width(&shown) as f32 * cw;
                        assert!(
                            right + 2.0 * cw <= hint_slot.0 + 0.001,
                            "{language:?} {cw}/{width}: {shown:?} reaches the hint"
                        );
                        // Whole or not at all, never cut off.
                        assert!(shown.is_empty() || shown == placeholder, "{shown:?}");
                        let room = ((editor.2 - 2.0) / cw).floor() - 2.0;
                        let fits = room >= crate::display_width(placeholder) as f32;
                        assert_eq!(!shown.is_empty(), fits, "{language:?} {cw}/{width}");
                        if width >= 1440.0 && cw <= 9.6 {
                            assert_eq!(shown, placeholder, "{language:?} {cw}");
                        }
                        field.text = "x".into();
                        assert_eq!(text_field_placeholder(&field, cw), "");
                        field.text = String::new();
                        field.picker_header = false;
                        assert_eq!(text_field_placeholder(&field, cw), "");
                    }
                }
            }
        }
    }

    /// An empty picker query's placeholder comes before the key hint. For
    /// both palette placeholders in either language, the placeholder shows
    /// whenever the header has room for it without the hint. The hint gives
    /// way only to a placeholder that would not fit beside it, and is back
    /// once a query is typed. At the widest picker card (720 px) and the
    /// default 14 pt cell (8.4 px), each placeholder shows whole: the
    /// Spanish keyboard-shortcut list's once lost to the hint at every width.
    #[test]
    fn an_empty_picker_header_gives_its_hint_up_before_its_placeholder() {
        use kettle_i18n::{Language, Text, Translator};
        for language in [Language::En, Language::Es] {
            let tr = Translator::new(language);
            let hint = palette_hint(&tr);
            for placeholder in [
                Text::PickerPlaceholderCommand,
                Text::PickerPlaceholderShortcuts,
            ]
            .map(|text| tr.text(text))
            {
                let width_of = |text: &str| crate::display_width(text) as f32;
                for cw in [7.0_f32, 8.0, 8.4, 9.6, 16.0] {
                    for width in [
                        120.0_f32, 200.0, 300.0, 360.0, 448.0, 560.0, 640.0, 720.0, 1440.0,
                    ] {
                        let empty = palette_field(placeholder, &hint, "", width);
                        let typed = palette_field(placeholder, &hint, "x", width);
                        let alone = palette_field(placeholder, "", "", width);
                        let shown = text_field_placeholder(&empty, cw);
                        assert_eq!(
                            shown,
                            text_field_placeholder(&alone, cw),
                            "{language:?} {placeholder:?} {cw}/{width}: the hint crowds it out"
                        );
                        let empty_hint = text_field_labels(&empty, cw).1;
                        let typed_hint = text_field_labels(&typed, cw).1;
                        if empty_hint != typed_hint {
                            // The hint gave way: the placeholder shows, and
                            // would not have fitted beside it.
                            assert!(empty_hint.is_empty(), "{language:?} {cw}/{width}");
                            assert_eq!(shown, placeholder, "{language:?} {cw}/{width}");
                            let beside = text_field_rects(&typed, cw)[1].2;
                            let room = ((beside - 2.0) / cw).floor() - 2.0;
                            assert!(room < width_of(placeholder), "{language:?} {cw}/{width}");
                        }
                    }
                }
                let widest = palette_field(placeholder, &hint, "", 720.0);
                assert_eq!(
                    text_field_placeholder(&widest, 8.4),
                    placeholder,
                    "{language:?}"
                );
            }
        }
    }
    #[test]
    fn picker_hint_is_complete_or_absent_without_overlapping_query() {
        for hint in [
            "Enter run · Tab/↑↓ select · Esc cancel",
            "Enter ejecutar · Tab/↑↓ seleccionar · Esc cancelar",
        ] {
            let mut field = TextFieldOverlay {
                picker_header: true,
                placeholder: String::new(),
                text: "año".into(),
                cursor_byte: 4,
                selection: None,
                horizontal_scroll: 0,
                rect: (16.0, 70.0, 720.0, 30.0),
                prefix: "  ⌘ ".into(),
                hint: hint.into(),
                accent_palette: 5,
            };
            assert_eq!(text_field_labels(&field, 8.0).1.trim_end(), hint);
            let slots = text_field_rects(&field, 8.0);
            assert!(slots[1].2 >= 5.0 * 8.0);
            assert_eq!(slots[1].0 + slots[1].2, slots[2].0);
            field.rect.2 = 328.0;
            assert!(text_field_labels(&field, 8.0).1.is_empty());
            field.rect.2 = 720.0;
            field.text = "query".repeat(30);
            assert!(text_field_labels(&field, 8.0).1.is_empty());
        }
    }
}

#[cfg(test)]
mod review_tests {
    use super::*;
    #[test]
    fn review_large_title_editor_scales_input_and_hint_shaping() {
        let mut fonts = FontSystem::new();
        for face in kettle_config::font::all() {
            crate::load_bundled_font(&mut fonts, face);
        }
        for scale in [1.0, 2.0] {
            let metrics = Metrics::new(72.0 * scale, 90.0 * scale);
            let mut buffer = TextBuffer::new(&mut fonts, metrics);
            buffer.set_wrap(glyphon::cosmic_text::Wrap::None);
            let field = TextFieldOverlay {
                picker_header: false,
                placeholder: String::new(),
                text: "Rename".into(),
                cursor_byte: 3,
                selection: Some((0, 3)),
                horizontal_scroll: 0,
                rect: (78.0 * scale, 0.0, 640.0 * scale, 28.0 * scale),
                prefix: "Title: ".into(),
                hint: "(Enter apply Esc cancel)".into(),
                accent_palette: 3,
            };
            let layout = prepare_text_field(
                &mut fonts,
                &mut buffer,
                &field,
                43.2 * scale,
                metrics,
                "JetBrains Mono",
            );
            let cw = text_field_cell_width(&field, 43.2 * scale, metrics.line_height);
            assert!((cw - 13.44 * scale).abs() < 0.001);
            let slots = text_field_rects(&field, cw);
            assert_eq!(layout.editor, slots[1]);
            assert!((slots[0].2 - 7.0 * cw).abs() < 0.001);
            assert!(buffer.metrics().font_size <= field.rect.3);
            assert_eq!(buffer.metrics().line_height, field.rect.3);
            assert!(!buffer.layout_runs().next().unwrap().glyphs.is_empty());
            let cursor_x = layout.stops.iter().find(|(b, _)| *b == 3).unwrap().1;
            assert_eq!(cursor_x, layout.caret.0);
            let mut hint = TextBuffer::new(&mut fonts, metrics);
            shape_field_label(
                &mut fonts,
                &mut hint,
                "Esc cancel",
                field.rect.3,
                metrics,
                "JetBrains Mono",
            );
            assert!(hint.metrics().font_size <= field.rect.3);
            assert_eq!(hint.metrics().line_height, field.rect.3);
            assert_eq!(hint.layout_runs().count(), 1);
        }
    }
}
