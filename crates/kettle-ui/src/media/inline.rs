//! Inline cards as a harness prints them: the block of placeholder cells
//! under a tool call and the caption beneath it, all built by Kettle. Nothing
//! here comes from the harness or the sender except the file's name, which is
//! sanitized before it can reach a caption.

use kettle_core::{InlineMarker, InlineNonce};

/// Fewest and most rows a card spans.
const CARD_ROWS: (usize, usize) = (3, 8);
/// Fewest columns a card spans when the pane has room, so narrow portrait
/// posters keep room for the click tip and video duration pill without clipping.
const MIN_CARD_COLUMNS: usize = 16;
/// Longest caption kept, before it is fitted to the pane's width.
pub(crate) const MAX_CAPTION_BYTES: usize = 512;

/// The size in cells of a card `harness` prints, for an image of `image`
/// pixels in a pane of `pane` (columns, lines) with cells of `cell` pixels:
/// a quarter of the pane's lines, from three to eight rows, and the columns
/// that keep the image's shape, within the width the harness prints without
/// wrapping. `None` when the pane cannot hold a card with its label and
/// caption.
pub(crate) fn card_size(
    harness: kettle_render::CardHarness,
    pane: (usize, usize),
    cell: (f32, f32),
    image: (u32, u32),
) -> Option<(u8, u8)> {
    let (columns, lines) = pane;
    let (cell_width, cell_height) = cell;
    let (width, height) = image;
    let finite = |value: f32| value.is_finite() && value > 0.0;
    if !finite(cell_width) || !finite(cell_height) || width == 0 || height == 0 {
        return None;
    }
    // One column is left free: a harness wraps a line that reaches the edge.
    let room = columns
        .checked_sub(harness.left() + 1)?
        .min(usize::from(kettle_render::MAX_CARD_COLUMNS));
    let rows = (lines / 4).clamp(CARD_ROWS.0, CARD_ROWS.1);
    // The label above, which must print on one line, and the caption below
    // take a line each.
    let label = harness.label_columns();
    if room == 0 || columns <= label || lines < rows + 2 {
        return None;
    }
    let shaped = rows as f32 * cell_height / cell_width * width as f32 / height as f32;
    let card_columns = (shaped.round() as usize).clamp(MIN_CARD_COLUMNS.min(room), room);
    Some((u8::try_from(rows).ok()?, u8::try_from(card_columns).ok()?))
}

/// The message a harness prints under the call: an empty first line, which
/// follows the hook's label, then the card's rows of placeholder cells and
/// its caption, each on a line of its own.
pub(crate) fn card_message(nonce: InlineNonce, size: (u8, u8), caption: &str) -> Option<String> {
    let (rows, columns) = size;
    let mut message = String::with_capacity(
        usize::from(rows) * (usize::from(columns) * 20 + 1) + caption.len() + 1,
    );
    for row in 0..rows {
        message.push('\n');
        for column in 0..columns {
            message.push_str(&InlineMarker { row, column, nonce }.encode()?);
        }
    }
    message.push('\n');
    message.push_str(caption);
    Some(message)
}

fn caption_kind(kind: super::ItemKind) -> &'static str {
    match kind {
        super::ItemKind::Media(kettle_media::MediaKind::Raster) => "image",
        other => other.as_str(),
    }
}

// A dense card with contrasting ink supplies its own background. A silhouette
// still needs a contrasting matte, however much of the image it fills.
pub(super) fn svg_default_canvas(image: &kettle_core::ImageData) -> kettle_render::MediaCanvas {
    use kettle_render::MediaCanvas;
    let pixels = image.rgba.as_slice().as_chunks::<4>().0;
    let mut opaque = 0usize;
    let mut visible = 0u64;
    let mut luma = 0u64;
    let (mut darkest, mut lightest) = (255_000, 0);
    for &[r, g, b, a] in pixels {
        opaque += usize::from(a >= 240);
        if a >= 32 {
            visible += 1;
            let level = 213 * u64::from(r) + 715 * u64::from(g) + 72 * u64::from(b);
            luma += level;
            darkest = darkest.min(level);
            lightest = lightest.max(level);
        }
    }
    if opaque == pixels.len() {
        MediaCanvas::White
    } else if opaque * 2 >= pixels.len() && lightest >= darkest + 80_000 {
        MediaCanvas::Theme
    } else if visible > 0 && luma >= visible * 140_000 {
        MediaCanvas::Dark
    } else {
        MediaCanvas::White
    }
}

/// Backdrop behind transparent pixels on an inline card: adaptive canvas for
/// SVGs, checkerboard for rasters containing transparent pixels, theme otherwise.
pub(crate) fn inline_card_canvas(
    kind: super::ItemKind,
    image: &kettle_core::ImageData,
) -> kettle_render::MediaCanvas {
    match kind {
        super::ItemKind::Media(kettle_media::MediaKind::Svg) => svg_default_canvas(image),
        super::ItemKind::Media(kettle_media::MediaKind::Raster)
            if image
                .rgba
                .as_slice()
                .as_chunks::<4>()
                .0
                .iter()
                .any(|px| px[3] < 255) =>
        {
            kettle_render::MediaCanvas::Checker
        }
        _ => kettle_render::MediaCanvas::Theme,
    }
}

// The thumbnail follows page changes, but the caption stays in scrollback.
pub(crate) fn card_caption(
    name: Option<&str>,
    kind: impl Into<super::ItemKind>,
    size: (u32, u32),
    duration_ms: Option<u64>,
    page: Option<kettle_media::PageOf>,
    columns: usize,
) -> String {
    let kind = kind.into();
    let (width, height) = size;
    let mut detail = match (kind.file(), duration_ms) {
        _ if matches!(kind, super::ItemKind::CheckingFile(_)) => "file checking".to_owned(),
        _ if kind == super::ItemKind::FailedFile => "file unavailable".to_owned(),
        (Some(facts), _) => format!(
            "{} {}",
            caption_kind(kind),
            kettle_ctl::show::size_label(facts.bytes)
        ),
        (None, Some(ms)) => format!(
            "{} {width}x{height} {}",
            caption_kind(kind),
            kettle_render::duration_label(ms)
        ),
        (None, None)
            if kind == super::ItemKind::Media(kettle_media::MediaKind::Markdown)
                && page.is_none() =>
        {
            format!("markdown diagrams only {width}x{height}")
        }
        (None, None) => format!("{} {width}x{height}", caption_kind(kind)),
    };
    let name = name.map(caption_name).filter(|name| !name.is_empty());
    if let Some(page) = page.filter(|page| page.count > 1) {
        let number = format!("{}/{}", u64::from(page.index) + 1, page.count);
        let initial = format!("initial page {number}");
        let full = format!("{detail} ({initial})");
        let prefix = name.as_deref().map_or(0, |name| cell_width(name) + 3);
        detail = if prefix + cell_width(&full) <= columns {
            full
        } else if cell_width(&initial) <= columns {
            initial
        } else {
            number
        };
    }
    let room = columns.saturating_sub(cell_width(&detail) + 3);
    match name {
        Some(name) if room > 0 => format!("{} - {detail}", fit(&name, room)),
        _ => fit(&detail, columns),
    }
}

/// A file's name as a caption may hold it: no control, format, separator,
/// private-use or zero-width character, so it cannot break the caption's
/// line or forge a card's marks, and no longer than [`MAX_CAPTION_BYTES`].
pub(crate) fn caption_name(name: &str) -> String {
    let mut kept = String::new();
    for character in name.chars() {
        let code = u32::from(character);
        let private = (0xE000..=0xF8FF).contains(&code) || code >= 0xF_0000;
        let zero_width = unicode_width::UnicodeWidthChar::width(character).is_none_or(|w| w == 0);
        let format = crate::app::is_bidi_format_char(character)
            || matches!(character, '\u{2028}' | '\u{2029}' | '\u{061C}');
        if character.is_control() || private || zero_width || format {
            continue;
        }
        if kept.len() + character.len_utf8() > MAX_CAPTION_BYTES {
            break;
        }
        kept.push(character);
    }
    kept
}

fn cell_width(text: &str) -> usize {
    text.chars()
        .map(|c| unicode_width::UnicodeWidthChar::width(c).unwrap_or(0))
        .sum()
}

/// `text` cut to `columns` display columns, ending with an ellipsis when
/// anything was cut.
fn fit(text: &str, columns: usize) -> String {
    use unicode_width::UnicodeWidthChar as _;
    if cell_width(text) <= columns {
        return text.to_owned();
    }
    let mut kept = String::new();
    let mut width = 0;
    for character in text.chars() {
        let next = character.width().unwrap_or(0);
        if width + next + 1 > columns {
            break;
        }
        kept.push(character);
        width += next;
    }
    if columns > 0 {
        kept.push('…');
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use kettle_media::MediaKind;

    #[test]
    fn a_card_takes_a_quarter_of_the_pane_and_keeps_the_images_shape() {
        // 80x40 pane, cells twice as tall as wide, a 4:3 image.
        let (rows, columns) = card_size(
            kettle_render::CardHarness::ClaudeHook,
            (80, 40),
            (8.0, 16.0),
            (640, 480),
        )
        .unwrap();
        assert_eq!(rows, 8, "a quarter of 40 lines, at most eight");
        assert_eq!(columns, 21, "8 rows × 2 × 4/3");
        // A tall 9:16 portrait still keeps at least MIN_CARD_COLUMNS when the pane has room.
        let (_, portrait) = card_size(
            kettle_render::CardHarness::ClaudeHook,
            (80, 40),
            (8.0, 16.0),
            (900, 1600),
        )
        .unwrap();
        assert_eq!(usize::from(portrait), MIN_CARD_COLUMNS);
        assert_eq!(
            card_size(
                kettle_render::CardHarness::ClaudeHook,
                (80, 12),
                (8.0, 16.0),
                (640, 480)
            )
            .unwrap()
            .0,
            3
        );
        // A very wide image fills the room left of the edge, and no more.
        let (_, wide) = card_size(
            kettle_render::CardHarness::ClaudeHook,
            (80, 40),
            (8.0, 16.0),
            (10_000, 10),
        )
        .unwrap();
        assert_eq!(
            usize::from(wide),
            80 - kettle_render::CardHarness::ClaudeHook.left() - 1
        );
        let (_, widest) = card_size(
            kettle_render::CardHarness::ClaudeHook,
            (400, 40),
            (8.0, 16.0),
            (10_000, 10),
        )
        .unwrap();
        assert_eq!(widest, kettle_render::MAX_CARD_COLUMNS);
        // A pane that cannot hold the rows with a label and caption has none,
        // nor one too narrow to print the label on one line.
        assert_eq!(
            card_size(
                kettle_render::CardHarness::ClaudeHook,
                (80, 4),
                (8.0, 16.0),
                (640, 480)
            ),
            None
        );
        let label = kettle_render::CardHarness::ClaudeHook.label_columns();
        assert_eq!(label, 61);
        assert_eq!(
            card_size(
                kettle_render::CardHarness::ClaudeHook,
                (label, 40),
                (8.0, 16.0),
                (640, 480)
            ),
            None
        );
        assert!(
            card_size(
                kettle_render::CardHarness::ClaudeHook,
                (label + 1, 40),
                (8.0, 16.0),
                (640, 480)
            )
            .is_some()
        );
        assert_eq!(
            card_size(
                kettle_render::CardHarness::ClaudeHook,
                (6, 40),
                (8.0, 16.0),
                (640, 480)
            ),
            None
        );
        assert_eq!(
            card_size(
                kettle_render::CardHarness::ClaudeHook,
                (80, 40),
                (0.0, 16.0),
                (640, 480)
            ),
            None
        );
        // Codex starts its rows a column further left, so a card there can
        // be a column wider, and its short label fits a narrow pane.
        let codex = kettle_render::CardHarness::CodexHook;
        let (_, wide) = card_size(codex, (80, 40), (8.0, 16.0), (10_000, 10)).unwrap();
        assert_eq!(usize::from(wide), 80 - 4 - 1);
        assert!(card_size(codex, (20, 40), (8.0, 16.0), (640, 480)).is_some());
        assert_eq!(card_size(codex, (5, 40), (8.0, 16.0), (640, 480)), None);
        // Its label prints `↳ Hook · ` over nine columns, so a pane no wider
        // gets no card.
        assert_eq!(codex.label_columns(), 9);
        assert_eq!(card_size(codex, (9, 40), (8.0, 16.0), (640, 480)), None);
        assert!(card_size(codex, (10, 40), (8.0, 16.0), (640, 480)).is_some());
        assert_eq!(
            card_size(
                kettle_render::CardHarness::ClaudeHook,
                (80, 40),
                (8.0, 16.0),
                (0, 480)
            ),
            None
        );
    }

    #[test]
    fn the_message_is_the_cards_rows_then_its_caption() {
        let nonce = InlineNonce::new([1, 2, 3, 4, 5, 6]).unwrap();
        let message = card_message(nonce, (3, 4), "plot.png - raster 64x48").unwrap();
        let lines: Vec<&str> = message.split('\n').collect();
        assert_eq!(
            lines.len(),
            5,
            "a leading break, three rows and the caption"
        );
        assert_eq!(lines[0], "", "the rows start on the line after the label");
        for (row, line) in lines[1..4].iter().enumerate() {
            assert_eq!(
                line.chars().filter(|&c| c == '\u{10eeee}').count(),
                4,
                "{row}"
            );
            let expected: String = (0..4)
                .map(|column| {
                    InlineMarker {
                        row: row as u8,
                        column,
                        nonce,
                    }
                    .encode()
                    .unwrap()
                })
                .collect();
            assert_eq!(*line, expected);
        }
        assert_eq!(lines[4], "plot.png - raster 64x48");
        // An eight-row, widest card stays within what Claude Code prints whole.
        let widest = card_message(nonce, (8, kettle_render::MAX_CARD_COLUMNS), "x").unwrap();
        assert!(
            widest.encode_utf16().count() <= kettle_ctl::show::MAX_INLINE_MESSAGE_UTF16,
            "{}",
            widest.encode_utf16().count()
        );
    }

    #[test]
    fn a_caption_names_the_file_and_fits_one_line() {
        assert_eq!(
            card_caption(
                Some("plot.png"),
                MediaKind::Raster,
                (640, 480),
                None,
                None,
                80
            ),
            "plot.png - image 640x480"
        );
        assert_eq!(
            card_caption(None, MediaKind::Svg, (64, 48), None, None, 80),
            "svg 64x48",
            "no file, no name"
        );
        let file = crate::media::ItemKind::File(crate::media::file_card::FileFacts {
            bytes: 2_400_000,
            identity: kettle_media::PathIdentity {
                dev: 1,
                ino: 2,
                size: 2_400_000,
                mtime_seconds: 3,
                mtime_nanos: 4,
            },
            why: crate::media::FileWhy::Unsupported,
        });
        assert_eq!(
            card_caption(Some("report.docx"), file, (0, 0), None, None, 80),
            "report.docx - file 2.4 MB",
            "a file says its size, never a picture's"
        );
        let long = card_caption(
            Some(&"x".repeat(200)),
            MediaKind::Svg,
            (1, 2),
            None,
            None,
            30,
        );
        assert!(
            unicode_width::UnicodeWidthStr::width(long.as_str()) <= 30,
            "{long}"
        );
        assert!(long.ends_with("… - svg 1x2"), "{long}");
        let tight = card_caption(
            Some("plot.png"),
            MediaKind::Raster,
            (640, 480),
            None,
            None,
            8,
        );
        assert_eq!(
            card_caption(
                Some("clip.webm"),
                MediaKind::Video,
                (1280, 720),
                Some(12_400),
                None,
                80
            ),
            "clip.webm - video 1280x720 0:12",
            "a video's own size and length"
        );
        assert_eq!(
            card_caption(None, MediaKind::Markdown, (640, 480), None, None, 80),
            "markdown diagrams only 640x480"
        );
        let page = |index, count| Some(kettle_media::PageOf { index, count });
        for (width, expected) in [
            (80, "report.pdf - pdf 816x1056 (initial page 3/12)"),
            (30, "report.pdf - initial page 3/12"),
            (17, "initial page 3/12"),
            (4, "3/12"),
        ] {
            assert_eq!(
                card_caption(
                    Some("report.pdf"),
                    MediaKind::Pdf,
                    (816, 1056),
                    None,
                    page(2, 12),
                    width
                ),
                expected
            );
        }
        assert_eq!(
            card_caption(None, MediaKind::Pdf, (816, 1056), None, page(0, 1), 80),
            "pdf 816x1056"
        );
        assert!(
            unicode_width::UnicodeWidthStr::width(tight.as_str()) <= 8,
            "{tight}"
        );
    }

    #[test]
    fn a_ligature_filename_fits_terminal_cells() {
        let name = format!("{}.png", "\u{0644}\u{0627}".repeat(30));
        let caption = card_caption(Some(&name), MediaKind::Raster, (1, 1), None, None, 75);
        let cells: usize = caption
            .chars()
            .map(|c| unicode_width::UnicodeWidthChar::width(c).unwrap_or(0))
            .sum();
        assert!(
            cells <= 75,
            "caption occupies {cells} terminal cells, exceeding 75"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_ligature_filename_is_recognized_after_terminal_parsing() {
        let (tx, _rx) = crossbeam_channel::unbounded();
        let terminal = kettle_core::Terminal::new(
            &["/bin/cat".into()],
            None,
            0,
            80,
            20,
            8,
            16,
            false,
            Default::default(),
            None,
            tx,
            std::sync::Arc::new(|| {}),
        )
        .unwrap();
        let name = format!("{}.png", "\u{0644}\u{0627}".repeat(30));
        let caption = card_caption(Some(&name), MediaKind::Raster, (1, 1), None, None, 75);
        let nonce = InlineNonce::new([1, 2, 3, 4, 5, 6]).unwrap();
        let text = kettle_render::cli_card_text(nonce, (3, 12), &caption, 0).unwrap();
        let mut cards = kettle_render::InlineCards::default();
        cards
            .insert(
                nonce,
                kettle_render::CardSpec {
                    rows: 3,
                    columns: 12,
                    harness: kettle_render::CardHarness::Cli,
                    caption,
                    poster: None,
                    duration_ms: None,
                    canvas: kettle_render::MediaCanvas::Theme,
                },
            )
            .unwrap();
        assert!(terminal.apply_local_output(text.as_bytes()));
        let mut snapshot = kettle_render::PaneSnapshot::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            snapshot.capture_with_card_marks(&terminal.term.lock().unwrap(), true);
            if snapshot.cells.iter().any(|cell| cell.c == 'i') {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "terminal did not parse the card"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let placements = cards.placements(&snapshot);
        terminal.kill().unwrap();
        assert_eq!(
            placements.len(),
            1,
            "wrapped caption prevented card recognition"
        );
        assert_eq!(placements[0].nonce, nonce);
    }

    #[test]
    fn a_caption_name_cannot_forge_marks_or_break_its_line() {
        let forged = format!(
            "a{}\u{0305}b\nc\u{202e}d\u{2028}e\u{200b}f\u{e000}g",
            '\u{10eeee}'
        );
        assert_eq!(caption_name(&forged), "abcdefg");
        assert!(caption_name(&"é".repeat(400)).len() <= MAX_CAPTION_BYTES);
    }

    #[test]
    fn svg_default_canvas_keeps_ink_visible_on_any_theme() {
        use kettle_render::MediaCanvas;
        let img = |rgba| kettle_core::ImageData::new(4, 4, rgba).unwrap();
        // Rounded dark card: transparent corners, >=50% opaque dark interior.
        let mut rounded = vec![0u8; 4 * 4 * 4];
        for y in 0..4 {
            for x in 0..4 {
                let corner = (x == 0 || x == 3) && (y == 0 || y == 3);
                if !corner {
                    let i = (y * 4 + x) * 4;
                    rounded[i..i + 4].copy_from_slice(&[24, 28, 38, 255]);
                }
            }
        }
        let mut silhouette = rounded.clone();
        for pixel in silhouette.as_chunks_mut::<4>().0 {
            pixel[..3].fill(0);
        }
        rounded[20..24].copy_from_slice(&[240, 245, 255, 255]);
        assert_eq!(svg_default_canvas(&img(rounded)), MediaCanvas::Theme);
        assert_eq!(svg_default_canvas(&img(silhouette)), MediaCanvas::White);
        // Dark line art on transparent background keeps white paper.
        let mut line_art = vec![0u8; 4 * 4 * 4];
        for i in 0..4 {
            line_art[i * 4..i * 4 + 4].copy_from_slice(&[20, 20, 20, 255]);
        }
        assert_eq!(svg_default_canvas(&img(line_art)), MediaCanvas::White);
        // White strokes disappear on a light theme or white paper.
        let mut white_art = vec![0u8; 4 * 4 * 4];
        for i in 0..4 {
            white_art[i * 4..i * 4 + 4].copy_from_slice(&[240, 240, 245, 255]);
        }
        assert_eq!(svg_default_canvas(&img(white_art)), MediaCanvas::Dark);
    }
}
