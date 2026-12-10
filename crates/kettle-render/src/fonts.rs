use super::{
    Arc, Attrs, AttrsList, Config, Family, FeatureTag, FontFeatures, FontSystem, Metrics, Renderer,
    Shaping, SwashCache, TextBuffer, Weight, fontdb,
};

pub(crate) fn emoji_presentation(base: char, marks: &[char]) -> bool {
    match marks
        .iter()
        .rev()
        .find(|c| matches!(c, '\u{fe0e}' | '\u{fe0f}'))
    {
        Some('\u{fe0f}') => true,
        Some('\u{fe0e}') => false,
        _ => alacritty_terminal::term::emoji_presentation(base),
    }
}

pub(crate) fn emoji_text(text: &str) -> bool {
    let mut chars = text[alacritty_terminal::term::grapheme_base_offset(text)..].chars();
    chars
        .next()
        .is_some_and(|base| emoji_presentation(base, &chars.collect::<Vec<_>>()))
}

/// The byte ranges of `text`'s graphemes presented as emoji: one carrying
/// U+FE0F, or a default-emoji base without U+FE0E. Each range is a whole
/// grapheme, so a flag's two regional indicators, a keycap or a ZWJ sequence
/// is shaped in one face.
pub(crate) fn emoji_grapheme_ranges(
    text: &str,
) -> impl Iterator<Item = std::ops::Range<usize>> + '_ {
    use unicode_segmentation::UnicodeSegmentation;
    text.grapheme_indices(true)
        .filter(|(_, grapheme)| !grapheme.is_ascii() && emoji_text(grapheme))
        .map(|(at, grapheme)| at..at + grapheme.len())
}

/// Set chrome `text` in `buffer` in `attrs`, asking for `emoji_family`, the
/// colour-emoji face, on each grapheme presented as emoji, as the grid's rows
/// do, and keeping `attrs` otherwise. The lines and line endings are the
/// ones `set_text` gives the text.
///
/// Text shaped in one family gets each missing codepoint from the first face
/// in cosmic-text's fallback cascade whose cmap has it. On Linux FreeSans
/// comes before Noto Color Emoji and has the regional indicators and U+2705,
/// so a flag in a tab title drew as two boxed letters and a check mark in
/// monochrome while the grid drew both in colour.
pub(crate) fn set_chrome_text<'a>(
    buffer: &mut TextBuffer,
    text: &str,
    attrs: &Attrs<'a>,
    emoji_family: Option<&'a str>,
) {
    buffer.set_text(text, attrs, Shaping::Advanced, None);
    let Some(family) = emoji_family.filter(|_| !text.is_ascii()) else {
        return;
    };
    // At the face's own weight: colour-emoji faces come in one regular
    // weight, and cosmic-text takes a named family only at exactly the
    // weight asked for. A bold title asking for it in bold went to the
    // cascade's bold text faces: on Ubuntu a keycap drew in FreeMono Bold.
    let emoji = attrs
        .clone()
        .family(Family::Name(family))
        .weight(Weight::NORMAL);
    for line in &mut buffer.lines {
        use unicode_width::UnicodeWidthStr;
        let mut spans = AttrsList::new(attrs);
        // Only an emoji sequence, two columns as `display_width` counts it:
        // U+FE0F after a base it does not apply to, such as a space or an
        // ellipsis, stays in the text face that one column was fitted for.
        let text = line.text();
        for range in emoji_grapheme_ranges(text).filter(|range| text[range.clone()].width() >= 2) {
            spans.add_span(range, &emoji);
        }
        if spans.spans_iter().next().is_some() {
            line.set_attrs_list(spans);
        }
    }
}

#[cfg(test)]
mod scalar_grapheme_classification_tests {
    use super::emoji_text;
    use crate::headless_tests::snapshot_of;
    use crate::{PaneSnapshot, Rgb, ShapedRow};
    use alacritty_terminal::term::cell::Flags;
    use unicode_segmentation::UnicodeSegmentation;

    fn scalar_row(input: &str) -> (PaneSnapshot, String) {
        let snap = snapshot_of(8, 1, input.as_bytes());
        assert!(!snap.has_graphemes());
        assert!(!snap.has_rtl());
        let mut text = String::new();
        // These default-style cells share the run that build_pane concatenates.
        for cell in snap.cells.iter().filter(|cell| cell.line == 0) {
            assert_eq!(cell.fg, snap.cells[0].fg);
            assert!(!cell.flags.intersects(Flags::BOLD | Flags::ITALIC));
            if !cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                text.push(cell.c);
                text.extend(cell.zerowidth());
            }
        }
        let runs = [(text, Rgb::new(255, 255, 255), false, false)];
        let shaped = ShapedRow::of(&runs);
        assert_eq!(shaped.runs, 1);
        let text = shaped.text(0, &runs[0].0).to_owned();
        (snap, text)
    }

    #[test]
    fn scalar_snapshot_caret_selector_before_thai_keeps_text_classification() {
        let input = "A\u{600}\u{a8fa}\u{fe0f}\u{e33}";
        let (snap, text) = scalar_row(input);
        assert!(snap.has_emoji(), "the row reaches the custom glyph emitter");
        assert_eq!(text, input);
        let groups: Vec<_> = text.graphemes(true).collect();
        assert_eq!(groups, ["A", "\u{600}\u{a8fa}\u{fe0f}\u{e33}"]);
        assert!(
            !emoji_text(groups[1]),
            "the scalar Thai group must not request emoji fitting"
        );
        assert_eq!(alacritty_terminal::term::grapheme_base_offset(groups[1]), 8);
    }

    #[test]
    fn scalar_snapshot_retained_caret_before_modifier_keeps_emoji_classification() {
        let input = "A\u{a8fa}\u{1f3fb}";
        let (snap, text) = scalar_row(input);
        assert!(snap.has_emoji());
        assert_eq!(text, input);
        let groups: Vec<_> = text.graphemes(true).collect();
        assert_eq!(groups, ["A", "\u{a8fa}\u{1f3fb}"]);
        assert!(
            emoji_text(groups[1]),
            "the scalar modifier group must retain emoji fitting"
        );
        assert_eq!(alacritty_terminal::term::grapheme_base_offset(groups[1]), 3);
    }

    #[test]
    fn scalar_snapshot_fresh_cursor_modifier_overwrites_unattached_caret() {
        let (snap, text) = scalar_row("\u{a8fa}\u{1f3fb}");
        assert_eq!(snap.cursor.point.column.0, 2);
        assert_eq!(snap.cells[0].c, '\u{1f3fb}');
        assert!(snap.cells[0].zerowidth().is_empty());
        assert_eq!(text, "\u{1f3fb}");
        assert!(emoji_text(&text));
    }

    #[test]
    fn owned_snapshot_caret_stays_the_shaping_anchor_after_mode_is_disabled() {
        let snap = snapshot_of(
            8,
            1,
            "\x1b[?2027h\u{600}\u{a8fa}\u{fe0f}\u{e33}\x1b[?2027lX".as_bytes(),
        );
        let cell = &snap.cells[0];
        assert!(cell.flags.contains(Flags::GRAPHEME));
        assert!(cell.flags.contains(Flags::WIDE_CHAR));
        assert_eq!(snap.cells[2].c, 'X');
        let text: String = std::iter::once(cell.c)
            .chain(cell.zerowidth().iter().copied())
            .collect();
        assert_eq!(text, "\u{600}\u{a8fa}\u{fe0f}\u{e33}");
        assert_eq!(
            alacritty_terminal::term::grapheme_shaping_base_offset(&text),
            2
        );
        assert_eq!(alacritty_terminal::term::grapheme_base_offset(&text), 8);
    }
}

/// Preserve aspect ratio and center ink inside the grid-owned rectangle.
pub(crate) fn fit_emoji((x, y, w, h): super::Rect4, ink: (f32, f32)) -> super::Rect4 {
    let scale = (w / ink.0).min(h / ink.1);
    let (iw, ih) = (ink.0 * scale, ink.1 * scale);
    (x + (w - iw) * 0.5, y + (h - ih) * 0.5, iw, ih)
}

/// The space an emoji keeps from the rows above and below, in physical
/// pixels: 1/16 of the row height, at least one pixel.
///
/// Measured against Ghostty in the C08 panel captures, its tallest emoji (👩‍💻,
/// 👨‍👩‍👧, 👍🏽) clear their row by one pixel at 17 and 21 px rows and its round
/// faces by two, while an emoji filling the whole row reads as clipped where
/// it meets the row above.
pub(crate) fn emoji_inset(line_height: f32) -> f32 {
    (line_height / 16.0).round().max(1.0)
}

/// The rectangle an emoji cluster in `cell` (its columns by the row height)
/// is fitted into: the cell less [`emoji_inset`] at the top and bottom.
pub(crate) fn emoji_box((x, y, w, h): super::Rect4) -> super::Rect4 {
    let inset = emoji_inset(h).min(((h - 1.0) / 2.0).max(0.0));
    (x, y + inset, w, h - 2.0 * inset)
}

/// The whole-pixel rectangle `[x, y, width, height]` an image of `ink` size
/// is drawn at inside `area`, or `None` when no whole pixel fits.
///
/// The image keeps its aspect ratio to the nearest pixel and is scaled to the
/// largest size that fits the whole pixels inside `area`, then centred with
/// whole-pixel offsets (any odd pixel goes below and to the right). Its ink
/// therefore never leaves `area`, and drawing it 1:1 needs no resampling on
/// the GPU.
pub(crate) fn fit_emoji_pixels(area: super::Rect4, ink: (f32, f32)) -> Option<[i32; 4]> {
    // Layout arithmetic leaves edges a hair off whole pixels (17.5 * 2.0 + 4.0).
    const SLACK: f32 = 1e-3;
    let (x, y, w, h) = area;
    let (left, top) = ((x - SLACK).ceil(), (y - SLACK).ceil());
    let (right, bottom) = ((x + w + SLACK).floor(), (y + h + SLACK).floor());
    let (room_w, room_h) = (right - left, bottom - top);
    if !(ink.0 > 0.0 && ink.1 > 0.0 && room_w >= 1.0 && room_h >= 1.0) {
        return None;
    }
    let scale = (room_w / ink.0).min(room_h / ink.1);
    let width = (ink.0 * scale).round().clamp(1.0, room_w);
    let height = (ink.1 * scale).round().clamp(1.0, room_h);
    Some([
        (left + ((room_w - width) / 2.0).floor()) as i32,
        (top + ((room_h - height) / 2.0).floor()) as i32,
        width as i32,
        height as i32,
    ])
}

/// Whether `ch` is a one-column symbol: looked for in the symbol faces when
/// the configured font lacks it ([`GraphemeTextCache::symbol_face`]), and
/// fitted to its cell when its face draws it wider ([`fit_symbol_pixels`]).
///
/// These are the symbol blocks (arrows, mathematical, technical, geometric,
/// miscellaneous symbols, dingbats and the like), which usually come from a
/// fallback face drawn at its own advance: STIX Two Math's U+26A0 is two and a
/// half columns. A script's letters and digits are not, nor is ASCII, so
/// italic and script overhangs keep their ink. Nor are box drawing, blocks,
/// braille and legacy computing, which tile their cells, or the Private Use
/// Area, whose Nerd Font icons are drawn wider than their cell on purpose.
pub(crate) fn fitted_symbol(ch: char) -> bool {
    use unicode_width::UnicodeWidthChar;
    matches!(
        u32::from(ch),
        0x2010..=0x24FF | 0x25A0..=0x27FF | 0x2900..=0x2BFF | 0x2E00..=0x2E7F | 0x1F000..=0x1FAFF
    ) && ch.width() == Some(1)
}

/// How the grid draws a [`fitted_symbol`] glyph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SymbolFit {
    /// As shaped: its ink keeps to its column.
    Natural,
    /// As shaped, moved to `x`: centred in its column.
    Moved(i32),
    /// Scaled to `[x, y, width, height]`: centred in its column.
    Scaled([i32; 4]),
}

/// Where a [`fitted_symbol`] glyph whose shaped-size image the grid would
/// draw at `ink` (`[x, y, width, height]`, whole pixels) goes in its
/// one-column `cell` (`x, y, column width, row height`).
///
/// Ink within an eighth of a column (at least a pixel) of the column's edges
/// is the font's own: antialiasing, or a symbol drawn edge to edge. Wider ink
/// is centred in the column, scaled down at its aspect ratio when it does not
/// fit, so it never reaches the next cell. A scaled image keeps its vertical
/// middle, where its font put it on the line, inside the cell's
/// [`emoji_box`].
pub(crate) fn fit_symbol_pixels(cell: super::Rect4, ink: [f32; 4]) -> SymbolFit {
    const SLACK: f32 = 1e-3;
    let (x, _, w, _) = cell;
    let (left, right) = ((x - SLACK).ceil(), (x + w + SLACK).floor());
    let [ix, iy, iw, ih] = ink;
    let overhang = (w / 8.0).max(1.0);
    let room_w = right - left;
    if (ix >= left - overhang && ix + iw <= right + overhang)
        || !(room_w >= 1.0 && iw > 0.0 && ih > 0.0)
    {
        return SymbolFit::Natural;
    }
    if iw <= room_w {
        return SymbolFit::Moved((left + ((room_w - iw) / 2.0).floor()) as i32);
    }
    let (_, y, _, h) = emoji_box(cell);
    let (top, bottom) = ((y - SLACK).ceil(), (y + h + SLACK).floor());
    let room_h = (bottom - top).max(1.0);
    let scale = (room_w / iw).min(room_h / ih);
    let width = (iw * scale).round().clamp(1.0, room_w);
    let height = (ih * scale).round().clamp(1.0, room_h);
    let y = (iy + (ih - height) / 2.0)
        .round()
        .clamp(top, (top + room_h - height).max(top));
    SymbolFit::Scaled([
        (left + ((room_w - width) / 2.0).floor()) as i32,
        y as i32,
        width as i32,
        height as i32,
    ])
}

pub(crate) fn emoji_cursor_transform(
    buffer: &TextBuffer,
    fonts: &mut FontSystem,
    swash: &mut SwashCache,
    cell: super::Rect4,
) -> Option<(f32, f32, f32)> {
    if !(cell.2 > 0.0 && cell.3 > 0.0) {
        return None;
    }
    let run = buffer.layout_runs().next()?;
    if !emoji_text(run.text) {
        return None;
    }
    let mut bounds = (
        f32::INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
    );
    for glyph in run.glyphs {
        if glyph.glyph_id == 0 {
            return None;
        }
        let physical = glyph.physical((0.0, 0.0), 1.0);
        if let Some(image) = swash.get_image_uncached(fonts, physical.cache_key)
            && image.placement.width > 0
            && image.placement.height > 0
        {
            let x = (physical.x + image.placement.left) as f32;
            let y = run.line_y.round() + (physical.y - image.placement.top) as f32;
            bounds.0 = bounds.0.min(x);
            bounds.1 = bounds.1.min(y);
            bounds.2 = bounds.2.max(x + image.placement.width as f32);
            bounds.3 = bounds.3.max(y + image.placement.height as f32);
        }
    }
    let (w, h) = (bounds.2 - bounds.0, bounds.3 - bounds.1);
    if !(w > 0.0 && h > 0.0) {
        return None;
    }
    let fitted = fit_emoji(emoji_box(cell), (w, h));
    let scale = fitted.2 / w;
    Some((
        fitted.0 - bounds.0 * scale,
        fitted.1 - bounds.1 * scale,
        scale,
    ))
}

/// Monochrome faces that carry text-presentation symbols, most specific first.
///
/// A colour-emoji face is deliberately absent: it is what these steer away
/// from. Only a family the system actually has is used, so an unusual install
/// keeps its existing fallback cascade rather than tofu-boxing anything. A
/// cell tries its own font and [`MONO_SYMBOL_FAMILIES`] first.
///
/// On macOS, Apple Symbols' glyphs are sized for a line of text, while STIX
/// Two Math, the only one with U+23FA, draws many symbols over two columns
/// wide (U+26A0 is two and a half), so it comes last.
#[cfg(target_os = "macos")]
const TEXT_SYMBOL_FAMILIES: &[&str] = &["Apple Symbols", "STIX Two Math"];

#[cfg(target_os = "windows")]
const TEXT_SYMBOL_FAMILIES: &[&str] = &["Segoe UI Symbol"];

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
const TEXT_SYMBOL_FAMILIES: &[&str] = &[
    "Noto Sans Symbols2",
    "Noto Sans Symbols 2",
    "Symbola",
    "DejaVu Sans",
];

/// The system's stock monospaced faces, tried for a symbol the configured
/// font lacks before any other face: their symbols are drawn for a terminal
/// cell. cosmic-text's own cascade tries proportional faces first (`.SF NS`
/// on macOS, Noto Sans and DejaVu Sans elsewhere), while Core Text, which
/// macOS terminals use, falls back to Menlo first.
#[cfg(target_os = "macos")]
pub(crate) const MONO_SYMBOL_FAMILIES: &[&str] = &["Menlo"];

#[cfg(target_os = "windows")]
pub(crate) const MONO_SYMBOL_FAMILIES: &[&str] = &["Consolas"];

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(crate) const MONO_SYMBOL_FAMILIES: &[&str] = &["DejaVu Sans Mono", "Noto Sans Mono"];

/// The codepoint the candidate faces are probed with.
///
/// Being installed is not enough. A stock Ubuntu runner has DejaVu Sans and
/// DejaVu Sans does not have U+23FA, so requesting it there resolves nothing
/// and shaping falls straight back through the cascade to the colour face,
/// which is the state this whole change exists to leave. One probe is
/// deliberate rather than exhaustive: this is the codepoint the defect was
/// reported against, and a family that lacks it is not a useful text-symbol
/// face here. A host where no candidate passes keeps the cascade it had.
pub(crate) const TEXT_SYMBOL_PROBE: char = '\u{23FA}';

/// Colour-emoji faces, most preferred first.
///
/// U+FE0F asks for emoji presentation, but cosmic-text takes the first family
/// in the cascade whose cmap has the codepoint. Text faces carry many
/// emoji-capable symbols (U+2764 HEAVY BLACK HEART, U+263A WHITE SMILING FACE,
/// the digits of keycaps), so without a request for this face `❤️` drew as a
/// monochrome text heart.
#[cfg(target_os = "macos")]
const EMOJI_FAMILIES: &[&str] = &["Apple Color Emoji"];

#[cfg(target_os = "windows")]
const EMOJI_FAMILIES: &[&str] = &["Segoe UI Emoji"];

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
const EMOJI_FAMILIES: &[&str] = &["Noto Color Emoji", "Twemoji", "JoyPixels", "EmojiOne Color"];

/// The codepoint the colour-emoji candidates are probed with: a text-default
/// symbol that text faces carry too, the case the request exists for.
pub(crate) const EMOJI_PROBE: char = '\u{2764}';

/// The first [`TEXT_SYMBOL_FAMILIES`] entry this system has AND that carries a
/// glyph for [`TEXT_SYMBOL_PROBE`].
pub(crate) fn resolve_text_symbol_family(font_system: &mut FontSystem) -> Option<&'static str> {
    first_family_with(font_system, TEXT_SYMBOL_FAMILIES, TEXT_SYMBOL_PROBE)
}

/// The first [`EMOJI_FAMILIES`] entry this system has AND that carries a glyph
/// for [`EMOJI_PROBE`].
pub(crate) fn resolve_emoji_family(font_system: &mut FontSystem) -> Option<&'static str> {
    first_family_with(font_system, EMOJI_FAMILIES, EMOJI_PROBE)
}

fn first_family_with(
    font_system: &mut FontSystem,
    families: &[&'static str],
    probe: char,
) -> Option<&'static str> {
    for wanted in families.iter().copied() {
        let ids: Vec<fontdb::ID> = font_system
            .db()
            .faces()
            .filter(|face| {
                face.families
                    .iter()
                    .any(|(family, _)| family.eq_ignore_ascii_case(wanted))
            })
            .map(|face| face.id)
            .collect();
        for id in ids {
            // `Font::unicode_codepoints` is empty unless cosmic-text's
            // `monospace_fallback` feature is on, which it is not here, so ask
            // the face's own character map instead.
            if font_system
                .get_font(id, fontdb::Weight::NORMAL)
                .is_some_and(|font| font.as_swash().charmap().map(probe) != 0)
            {
                return Some(wanted);
            }
        }
    }
    None
}

/// VS15 may request a text glyph even for default emoji. Use a verified
/// monochrome face that covers the cluster's spacing scalars: the cell's own,
/// a [`MONO_SYMBOL_FAMILIES`] one, then a [`TEXT_SYMBOL_FAMILIES`] one.
/// Otherwise the caller can draw a replacement without changing the stored
/// grid text.
pub(crate) fn grapheme_text_family(
    font_system: &mut FontSystem,
    primary: &str,
    base: char,
    marks: &[char],
) -> Option<String> {
    first_monochrome_family(
        font_system,
        std::iter::once(primary)
            .chain(MONO_SYMBOL_FAMILIES.iter().copied())
            .chain(TEXT_SYMBOL_FAMILIES.iter().copied()),
        base,
        marks,
    )
}

/// The first of `primary` and [`MONO_SYMBOL_FAMILIES`] with a monochrome face
/// that has `ch`.
fn monospaced_symbol_family(
    font_system: &mut FontSystem,
    primary: &str,
    ch: char,
) -> Option<String> {
    first_monochrome_family(
        font_system,
        std::iter::once(primary).chain(MONO_SYMBOL_FAMILIES.iter().copied()),
        ch,
        &[],
    )
}

fn first_monochrome_family<'a>(
    font_system: &mut FontSystem,
    families: impl IntoIterator<Item = &'a str>,
    base: char,
    marks: &[char],
) -> Option<String> {
    use unicode_width::UnicodeWidthChar;
    for family in families {
        let ids: Vec<_> = font_system
            .db()
            .faces()
            .filter(|face| {
                face.families
                    .iter()
                    .any(|(name, _)| name.eq_ignore_ascii_case(family))
            })
            .map(|face| face.id)
            .collect();
        for id in ids {
            if font_system
                .get_font(id, fontdb::Weight::NORMAL)
                .is_some_and(|font| {
                    let face = font.as_swash();
                    if [b"COLR", b"CBDT", b"sbix", b"SVG "]
                        .iter()
                        .any(|tag| face.table(u32::from_be_bytes(**tag)).is_some())
                    {
                        return false;
                    }
                    let cmap = face.charmap();
                    std::iter::once(base)
                        .chain(marks.iter().copied())
                        .filter(|c| c.width().is_some_and(|width| width > 0))
                        .all(|c| cmap.map(c) != 0)
                })
            {
                return Some(family.to_owned());
            }
        }
    }
    None
}

type MarkFamilies = std::collections::HashMap<Vec<char>, Option<Arc<str>>>;

#[derive(Default)]
pub(crate) struct GraphemeTextCache {
    families: std::collections::HashMap<Arc<str>, std::collections::HashMap<char, MarkFamilies>>,
    len: usize,
}

impl GraphemeTextCache {
    fn resolve_with(
        &mut self,
        primary: &str,
        base: char,
        marks: &[char],
        resolve: impl FnOnce() -> Option<Arc<str>>,
    ) -> Option<Arc<str>> {
        if let Some(family) = self
            .families
            .get(primary)
            .and_then(|bases| bases.get(&base))
            .and_then(|entries| entries.get(marks))
        {
            return family.clone();
        }
        let family = resolve();
        if self.len >= 1024 {
            self.clear();
        }
        self.families
            .entry(Arc::from(primary))
            .or_default()
            .entry(base)
            .or_default()
            .insert(marks.to_vec(), family.clone());
        self.len += 1;
        family
    }

    pub(crate) fn resolve(
        &mut self,
        fonts: &mut FontSystem,
        primary: &str,
        base: char,
        marks: &[char],
    ) -> Option<Arc<str>> {
        self.resolve_with(primary, base, marks, || {
            grapheme_text_family(fonts, primary, base, marks).map(Arc::from)
        })
    }

    /// The family a cell set in `primary` asks for to draw its one-column
    /// `ch`, or `None` to leave `ch` to `primary` and the cascade. `qualified`
    /// is a U+FE0F after it, which asks for the emoji face instead.
    ///
    /// The configured font's own symbol is sized for its cells, so it comes
    /// first. A text-presentation codepoint
    /// ([`single_column_text_presentation`]) is looked up as with U+FE0E,
    /// which is what it means, and `text_face`, the face
    /// [`resolve_text_symbol_family`] chose, is asked for when no face has it,
    /// which keeps it off the colour-emoji face. Any other [`fitted_symbol`],
    /// or any symbol on a system without that face, goes only to a
    /// [`MONO_SYMBOL_FAMILIES`] face, or to the cascade when none has it.
    pub(crate) fn symbol_face(
        &mut self,
        fonts: &mut FontSystem,
        primary: &str,
        ch: char,
        qualified: bool,
        text_face: Option<&str>,
    ) -> Option<Arc<str>> {
        if qualified || ch.is_ascii() {
            return None;
        }
        let presentation = single_column_text_presentation(ch);
        let family = match text_face {
            Some(fallback) if presentation => self
                .resolve(fonts, primary, ch, &['\u{FE0E}'])
                .or_else(|| Some(Arc::from(fallback))),
            _ if presentation || fitted_symbol(ch) => {
                // VS15 graphemes always carry their selector, so this key is
                // the monospaced lookup's alone.
                self.resolve_with(primary, ch, &[], || {
                    monospaced_symbol_family(fonts, primary, ch).map(Arc::from)
                })
            }
            _ => None,
        };
        family.filter(|family| **family != *primary)
    }

    fn clear(&mut self) {
        self.families.clear();
        self.len = 0;
    }
}

#[cfg(test)]
mod grapheme_cache_tests {
    use super::*;

    #[test]
    fn text_family_resolution_reuses_hits_and_misses_until_fonts_change() {
        for found in [false, true] {
            let mut cache = GraphemeTextCache::default();
            let mut probes = 0;
            let mut previous = None;
            for _ in 0..100 {
                let family = cache.resolve_with("primary", 'x', &['\u{fe0e}'], || {
                    probes += 1;
                    found.then(|| Arc::<str>::from("symbols"))
                });
                if let (Some(a), Some(b)) = (&previous, &family) {
                    assert!(Arc::ptr_eq(a, b), "cached family names must be shared");
                }
                previous = family;
            }
            assert_eq!(
                probes, 1,
                "identical cells repeated font database resolution"
            );
            cache.clear();
            cache.resolve_with("primary", 'x', &['\u{fe0e}'], || {
                probes += 1;
                None
            });
            assert_eq!(probes, 2, "font changes must invalidate cached misses too");
        }
    }
    #[test]
    fn text_family_cache_is_bounded_and_keys_include_family_and_cluster() {
        let mut cache = GraphemeTextCache::default();
        for n in 0..2050u32 {
            cache.resolve_with("primary", char::from_u32(n).unwrap(), &[], || None);
            assert!(cache.len <= 1024);
        }
        cache.resolve_with("primary", 'x', &[], || Some(Arc::from("one")));
        assert_eq!(cache.resolve_with("other", 'x', &[], || None), None);
        assert_eq!(
            cache.resolve_with("primary", 'x', &['\u{fe0e}'], || None),
            None
        );
        assert_eq!(
            cache
                .resolve_with("primary", 'x', &[], || panic!("cached"))
                .as_deref(),
            Some("one")
        );
    }
}

/// Whether this codepoint is emoji-capable, text by default, and occupies one
/// column.
///
/// Derived from the width table rather than a vendored `Emoji_Presentation`
/// list. Every `Emoji_Presentation=Yes` codepoint is East Asian Wide, so
/// `unicode-width` reports two columns for it, and `unicode-width` also widens
/// an emoji-capable codepoint to two when U+FE0F follows. One column alone and
/// two with U+FE0F therefore means `Emoji=Yes` with `Emoji_Presentation=No`.
/// `⏺` U+23FA is one; `⏰` U+23F0 is not, because it is already two columns.
///
/// **One column is part of the rule, not an accident of the derivation.** A
/// handful of default-text emoji are East Asian Wide and stay at two columns
/// with or without U+FE0F, U+3030 and U+1F202 among them, and width cannot tell
/// those apart from `Emoji_Presentation=Yes`. They are out of scope here: a
/// colour glyph in a two-column cell occupies the space it was given, so it
/// neither overflows nor misaligns anything. This guards against a two-cell
/// colour bitmap painted into a one-cell slot.
///
/// Nothing here decides how a cell is drawn on its own. It only says which
/// cells must not be handed to a colour-emoji face, which is a font-selection
/// question the shaper answers.
pub(crate) fn single_column_text_presentation(ch: char) -> bool {
    use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
    // ASCII is the overwhelming majority of terminal output and none of it is
    // emoji-capable, so this is the early-out that keeps the row walk cheap.
    if ch.is_ascii() || ch.width() != Some(1) {
        return false;
    }
    // At most four bytes for the base plus three for U+FE0F.
    let mut buf = [0u8; 8];
    let base = ch.encode_utf8(&mut buf).len();
    let mut selector = [0u8; 4];
    let vs16 = '\u{FE0F}'.encode_utf8(&mut selector).len();
    buf[base..base + vs16].copy_from_slice(&selector[..vs16]);
    std::str::from_utf8(&buf[..base + vs16]).is_ok_and(|qualified| qualified.width() == 2)
}

pub(crate) fn load_bundled_font(font_system: &mut FontSystem, face: &'static [u8]) {
    font_system
        .db_mut()
        .load_font_source(fontdb::Source::Binary(Arc::new(face)));
}

impl Renderer {
    /// Line height used by chrome text buffers. Terminal rows may be shorter
    /// or taller via `cell-height`, so overlay geometry must not infer this
    /// value from `cell_h` when budgeting safety text.
    pub fn overlay_text_line_height(&self) -> f32 {
        self.metrics.line_height
    }

    /// Measured advance used by chrome text. Terminal columns may be narrowed
    /// or widened via `cell-width`, but overlay glyphs keep their natural
    /// advance, so safety-copy budgets must not divide by `cell_w` directly.
    pub fn overlay_text_cell_width(&self) -> f32 {
        self.cell_w / self.cell_scale_w.max(0.01)
    }

    pub fn set_font_size(&mut self, size: f32) {
        self.last_scene = None;
        self.font_size = clamp_font_size(size);
        // Re-derive physical metrics at the current DPI scale so a
        // font-size change (zoom, reload) keeps HiDPI scaling applied.
        self.metrics = metrics_for(self.font_size, self.scale);
        self.remeasure_cell();
    }

    /// The current *logical* font size (the user-facing pt value, before the
    /// DPI multiply). Zoom keybinds step this rather than
    /// back-deriving it from the now-physical `cell_h`, which would otherwise
    /// double-apply the scale factor.
    pub fn font_size(&self) -> f32 {
        self.font_size
    }

    /// The face this renderer requests for codepoints Unicode renders as text
    /// when neither the configured font nor a monospaced system face has
    /// them, or `None` when the system has no candidate that carries them.
    ///
    /// Surfaced through `ui_geometry` because the answer depends entirely on
    /// which fonts the host has. A verification scenario that asserts the
    /// bullet is monochrome is asserting something the host may be unable to
    /// produce, and it should say so rather than fail.
    pub fn text_presentation_face(&self) -> Option<&'static str> {
        self.text_symbol_family
    }

    /// The family of each monospaced face this renderer has loaded, once per
    /// face, read from its font database rather than a new system scan.
    pub fn monospace_families(&self) -> impl Iterator<Item = &str> {
        self.font_system
            .db()
            .faces()
            .filter(|face| face.monospaced)
            .filter_map(|face| face.families.first())
            .map(|(family, _)| family.as_str())
    }

    /// Update the device-pixel scale factor (DPI). Wired to winit's
    /// `ScaleFactorChanged`, fired at startup and whenever the window moves to
    /// a monitor with a different scale. Recomputes physical metrics from the
    /// unchanged *logical* `font_size` and re-measures the cell, so glyphs keep
    /// the same visual size across DPI changes. No-op when the scale is
    /// unchanged. The caller must re-grid afterward (cell_w/cell_h change),
    /// e.g. via `App::resize_all`.
    pub fn set_scale(&mut self, scale: f32) {
        self.last_scene = None;
        let s = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        if (self.scale - s).abs() < f32::EPSILON {
            return;
        }
        self.scale = s;
        self.metrics = metrics_for(self.font_size, s);
        self.remeasure_cell();
        // A CPU window's buffer extent depends on the scale (an integer
        // scale rounds it up to a multiple), even at an unchanged size.
        self.resize_cpu_surface();
    }

    /// Update the primary font family and re-measure the cell. Called by
    /// `reload_config` so a `font-family = …` change in the user's config
    /// takes effect at runtime, not only the `font-size` part of a reload.
    pub fn set_font_family(&mut self, family: String) {
        self.last_scene = None;
        if self.font_family.as_ref() == family.as_str() {
            return;
        }
        self.font_family = family.into();
        self.remeasure_cell();
    }

    /// Re-derive `cell_w`/`cell_h` from the current `font_family` + `metrics`
    /// using the same measurer the constructor used. Extracted so font-size
    /// and font-family updates share one implementation; otherwise the two
    /// setters would drift on which fields they touch.
    pub(crate) fn remeasure_cell(&mut self) {
        let family = self.font_family.clone();
        let m = self.metrics;
        let mut measure = TextBuffer::new(&mut self.font_system, m);
        let (cw, ch) = measure_cell(&mut self.font_system, &mut measure, &family, m);
        // Apply the configured cell_width/cell_height
        // multipliers AFTER measurement so a font-family or font-
        // size change preserves the user's chosen scale.
        self.cell_w = cw * self.cell_scale_w.max(0.01);
        self.cell_h = ch * self.cell_scale_h.max(0.01);
        self.builtin_strokes = super::builtin_glyphs::Strokes::new(
            underline_em(&mut self.font_system, &family),
            m.font_size,
        );
        // The cell-locked glyph cache keys bake in the physical font size; a
        // size / scale / family change makes every cached slot stale, so drop
        // them (the atlas textures keep their allocation; the packer resets).
        self.glyph_pipeline.clear();
        self.swash = SwashCache::new();
        self.grid_glyphs_dirty = true;
    }

    /// Terminator parity (`cell_width` / `cell_height`):
    /// update the cell-scale multipliers + re-measure. Called by the
    /// App's `reload_config` path when the user reloads with a new
    /// `cell-width` / `cell-height` value. No-op when the requested
    /// scale matches the current one.
    pub fn set_cell_scale(&mut self, w: f32, h: f32) {
        self.last_scene = None;
        let w = w.max(0.01);
        let h = h.max(0.01);
        if (self.cell_scale_w - w).abs() < f32::EPSILON
            && (self.cell_scale_h - h).abs() < f32::EPSILON
        {
            return;
        }
        self.cell_scale_w = w;
        self.cell_scale_h = h;
        self.remeasure_cell();
    }

    pub(crate) fn ensure_bundled_style_faces(&mut self) {
        if self.bundled_style_faces_loaded {
            return;
        }
        for face in [
            kettle_config::font::BOLD,
            kettle_config::font::ITALIC,
            kettle_config::font::BOLD_ITALIC,
        ] {
            load_bundled_font(&mut self.font_system, face);
        }
        self.grapheme_text_cache.clear();
        self.mark_cache.clear();
        self.bundled_style_faces_loaded = true;
        self.pane_style_keys.fill(0);
        self.pane_line_keys.iter_mut().for_each(Vec::clear);
        self.chrome_style_key = 0;
    }
}

/// OpenType features to shape pane text with: the coarse ligature toggle
/// expressed as `liga/clig/calt/dlig = 0` when off, then the user's explicit
/// `font-feature` overrides applied on top (so they can re-enable or tune
/// individual features). Cited: Ghostty `font-feature`, kitty `font_features`.
pub(crate) fn font_features(cfg: &Config) -> FontFeatures {
    let mut ff = FontFeatures::new();
    if !cfg.font_ligatures {
        for tag in [b"liga", b"clig", b"calt", b"dlig"] {
            ff.disable(FeatureTag::new(tag));
        }
    }
    for f in &cfg.font_features {
        ff.set(FeatureTag::new(&f.tag), f.value);
    }
    ff
}

/// Sanitize a font size against the renderer's safe range. 5.0 is the
/// floor below which cosmic-text's metrics become numerically unstable
/// (sub-pixel cell dims, antialiasing falls apart); 72.0 is the ceiling
/// above which a typical 1080p window's worth of cells exceeds the wgpu
/// 8192-px-per-side texture limit. Shared by `Renderer::new` and
/// `set_font_size` so the startup path and the runtime path can't
/// drift on which sizes they accept. Pure so the bounds are unit-tested
/// without standing up wgpu.
pub fn clamp_font_size(size: f32) -> f32 {
    // `f32::clamp` passes NaN through, and cosmic-text would silently turn it
    // into zero-sized cells. Route NaN to the floor instead.
    if size.is_nan() {
        return 5.0;
    }
    size.clamp(5.0, 72.0)
}

/// Build glyphon [`Metrics`] for a *logical* `font_size` at a given
/// device-pixel `scale` (the window's `scale_factor`). glyphon shapes and
/// rasterizes in the same coordinate space as the wgpu surface, which winit
/// sizes in **physical** pixels, so a logical `font_size` must be multiplied
/// by the scale factor or text renders at `1/scale` of its intended size on
/// HiDPI displays. The line height is 1.25 times the size. `scale` is
/// sanitized (NaN / ≤0 → 1.0) so a bogus value can't produce zero-sized cells.
pub fn metrics_for(font_size: f32, scale: f32) -> Metrics {
    let s = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let px = font_size * s;
    Metrics::new(px, px * 1.25)
}

/// Metrics for a terminal PANE's text buffer. The glyph size stays
/// `font_size` (the DPI-scaled px from `metrics_for`), but the LINE HEIGHT is
/// the grid's actual row height `cell_h` — which already folds in the 1.25
/// line-height ratio AND any `cfg.cell_height` multiplier. The
/// cursor and selection/vi quads step by `cell_h` per row (`by = oy + line *
/// ch`), so the text must advance by the same `cell_h`; laying it out at the
/// unscaled `metrics.line_height` instead drifts a fraction of a row per line —
/// a full row off near the bottom of a tall window whenever `cell_height != 1`.
pub fn pane_metrics(font_size: f32, cell_h: f32) -> Metrics {
    Metrics::new(font_size, cell_h)
}

/// The fonts and cell size a window needs before its GPU exists.
///
/// A pane's grid depends only on the cell size, so loading these first lets
/// the first pane start while the GPU initializes. A renderer built with them
/// takes them over instead of enumerating the system fonts a second time.
pub struct StartupFonts {
    pub(crate) font_system: FontSystem,
    pub(crate) text_symbol_family: Option<&'static str>,
    pub(crate) emoji_family: Option<&'static str>,
    /// Physical-pixel cell size, with `cell-width` and `cell-height` applied.
    pub cell: (f32, f32),
    /// The inputs `cell` was measured from.
    key: StartupFontsKey,
}

#[derive(Clone, Debug, PartialEq)]
struct StartupFontsKey {
    family: String,
    font_size: f32,
    scale: f32,
    cell_width: f32,
    cell_height: f32,
}

impl StartupFontsKey {
    fn new(cfg: &Config, scale: f32) -> Self {
        Self {
            family: cfg.font_family.clone(),
            font_size: clamp_font_size(cfg.font_size),
            scale,
            cell_width: cfg.cell_width,
            cell_height: cfg.cell_height,
        }
    }
}

/// The system fonts, before the display's scale is known.
///
/// Nothing here depends on the scale, so these can be loaded on another
/// thread while the event loop starts. [`PreparedFonts::measure`] then
/// measures the cell once the scale is known.
pub struct PreparedFonts {
    font_system: FontSystem,
    text_symbol_family: Option<&'static str>,
    emoji_family: Option<&'static str>,
    /// Families [`PreparedFonts::warm_family`] has already shaped.
    pub(crate) warm: Vec<String>,
}

impl PreparedFonts {
    /// Enumerate the system fonts, load the bundled face, and resolve the
    /// text-presentation face.
    pub fn enumerate() -> Self {
        let t_font_system = std::time::Instant::now();
        let mut font_system = FontSystem::new();
        let font_system_ms = t_font_system.elapsed().as_secs_f64() * 1000.0;
        let t_bundled = std::time::Instant::now();
        load_bundled_font(&mut font_system, kettle_config::font::REGULAR);
        // Resolved once: fontdb is already populated and the answer cannot
        // change while the renderer lives.
        let text_symbol_family = resolve_text_symbol_family(&mut font_system);
        let emoji_family = resolve_emoji_family(&mut font_system);
        log::info!(
            "renderer init: text-presentation face {text_symbol_family:?}, emoji face {emoji_family:?}"
        );
        // Split, because `FontSystem::new()` is the one people suspect (it
        // enumerates system fonts) and a combined figure cannot exonerate it.
        log::info!(
            "renderer init: FontSystem::new {font_system_ms:.1}ms, bundled font {:.1}ms",
            t_bundled.elapsed().as_secs_f64() * 1000.0
        );
        Self {
            font_system,
            text_symbol_family,
            emoji_family,
            warm: Vec::new(),
        }
    }

    /// Shape the cell probe in `family` once, so that measuring it later
    /// finds cosmic-text's font matches and faces already loaded: those for
    /// the default attributes every text buffer starts with, and those for
    /// `family`.
    ///
    /// Bold is not warmed. The first styled cell loads the bundled bold
    /// faces, and adding a face clears cosmic-text's match cache.
    pub fn warm_family(&mut self, family: &str) {
        if self.warm.iter().any(|warm| warm == family) {
            return;
        }
        // Matches and faces do not depend on the size, so any metrics do.
        let metrics = metrics_for(13.0, 1.0);
        let mut probe = TextBuffer::new(&mut self.font_system, metrics);
        measure_cell(&mut self.font_system, &mut probe, family, metrics);
        self.warm.push(family.to_owned());
    }

    /// Measure the cell for `cfg` at `scale`, the display's scale factor.
    pub fn measure(self, cfg: &Config, scale: f32) -> StartupFonts {
        let Self {
            mut font_system,
            text_symbol_family,
            emoji_family,
            ..
        } = self;
        let key = StartupFontsKey::new(cfg, scale);
        let metrics = metrics_for(key.font_size, scale);
        let mut measure = TextBuffer::new(&mut font_system, metrics);
        let (cell_w, cell_h) = measure_cell(&mut font_system, &mut measure, &key.family, metrics);
        // `cell-width` and `cell-height` are clamped to [0.5, 3.0] at parse
        // time, so the cell cannot degenerate to 0 here.
        let cell = (
            cell_w * key.cell_width.max(0.01),
            cell_h * key.cell_height.max(0.01),
        );
        StartupFonts {
            font_system,
            text_symbol_family,
            emoji_family,
            cell,
            key,
        }
    }
}

// The font preload builds these on its own thread and hands them to the
// event-loop thread.
const _: () = {
    const fn assert_send<T: Send>() {}
    assert_send::<PreparedFonts>();
    assert_send::<StartupFonts>();
};

impl StartupFonts {
    /// Enumerate the system fonts, load the bundled face, and measure the
    /// cell for `cfg` at `scale`, the display's scale factor.
    pub fn load(cfg: &Config, scale: f32) -> Self {
        PreparedFonts::enumerate().measure(cfg, scale)
    }

    /// These fonts, measured for `cfg` at `scale` instead. The system fonts
    /// are not enumerated again.
    pub fn remeasure(self, cfg: &Config, scale: f32) -> Self {
        let Self {
            font_system,
            text_symbol_family,
            emoji_family,
            ..
        } = self;
        PreparedFonts {
            font_system,
            text_symbol_family,
            emoji_family,
            warm: Vec::new(),
        }
        .measure(cfg, scale)
    }

    /// Whether these fonts were measured for `cfg` at `scale`.
    pub fn matches(&self, cfg: &Config, scale: f32) -> bool {
        self.key == StartupFontsKey::new(cfg, scale)
    }
}

/// The underline thickness of `family`'s regular face as a fraction of its
/// em, or `None` when no installed face matches or it reports none. Built-in
/// box drawing sizes its strokes from it.
pub(crate) fn underline_em(font_system: &mut FontSystem, family: &str) -> Option<f32> {
    let id = font_system.db().query(&fontdb::Query {
        families: &[fontdb::Family::Name(family)],
        ..Default::default()
    })?;
    let font = font_system.get_font(id, fontdb::Weight::NORMAL)?;
    let metrics = font.metrics();
    let underline = metrics.underline?;
    (metrics.units_per_em > 0).then(|| underline.thickness / f32::from(metrics.units_per_em))
}

/// The terminal cell of the bundled JetBrains Mono, the default font, at
/// `font_px` logical pixels and `scale`, measured as the renderer measures
/// it: no GPU and no system fonts. For layout checks of text-sized surfaces.
pub fn bundled_cell_size(font_px: f32, scale: f32) -> (f32, f32) {
    let mut db = fontdb::Database::new();
    for face in kettle_config::font::all() {
        db.load_font_source(fontdb::Source::Binary(Arc::new(face)));
    }
    let mut fs = FontSystem::new_with_locale_and_db("en-US".into(), db);
    let metrics = metrics_for(font_px, scale);
    let mut buf = TextBuffer::new(&mut fs, metrics);
    measure_cell(&mut fs, &mut buf, "JetBrains Mono", metrics)
}

pub(crate) fn measure_cell(
    fs: &mut FontSystem,
    buf: &mut TextBuffer,
    family: &str,
    metrics: Metrics,
) -> (f32, f32) {
    buf.set_metrics(metrics);
    // Size the measure box from the (physical) metrics so the probe never
    // wraps. At a large font on a high-DPI display the physical font size can
    // be ~200px, making the 10-glyph probe ~1300px wide. If it wrapped,
    // `line_w` would cover only the first line and `cell_w` would come out too
    // narrow, mis-gridding the terminal. A monospace `M` is ~0.6em, so 10 fit
    // in ~6em; 20em + slack never wraps at any size or scale.
    let box_w = metrics.font_size * 20.0 + 100.0;
    let box_h = metrics.line_height * 2.0 + 100.0;
    buf.set_size(Some(box_w), Some(box_h));
    buf.set_text(
        "MMMMMMMMMM",
        &Attrs::new().family(Family::Name(family)),
        Shaping::Advanced,
        None,
    );
    buf.shape_until_scroll(fs, false);
    let mut w = metrics.font_size * 0.6;
    if let Some(run) = buf.layout_runs().next()
        && run.line_w > 0.0
    {
        w = run.line_w / 10.0;
    }
    (w, metrics.line_height)
}
