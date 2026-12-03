//! A one-column symbol never inks the cells beside it: the configured font's
//! own symbol is preferred, and a glyph its face draws wider than the cell is
//! fitted to it. `⚠X` and `★X` keep `X` as drawn alone.

use crate::batching::{EmojiCellImages, GlyphPositioning, GlyphSource, emit_positioned_glyphs};
use crate::fonts::{
    GraphemeTextCache, MONO_SYMBOL_FAMILIES, SymbolFit, emoji_box, fit_symbol_pixels,
    fitted_symbol, resolve_text_symbol_family,
};
use crate::glyphpipe::GlyphSlot;
use crate::gpu_tests::gpu_test_guard;
use crate::headless_tests::{capture, focused, pane, snapshot_of};
use crate::visual_parity_tests::parity_scene;
use crate::*;

const SIZES: [f32; 3] = [13.0, 14.0, 17.0];
const SCALES: [f32; 3] = [1.0, 1.5, 2.0];

#[test]
fn symbols_are_fitted_but_not_letters_wide_text_or_icons() {
    for ch in [
        '\u{26a0}', '\u{2605}', '\u{2b06}', '\u{25cf}', '\u{2713}', '\u{2318}', '\u{23fa}',
        '\u{23ce}', '\u{2325}', '\u{2192}', '\u{2211}', '\u{2460}', '\u{2014}', '\u{2387}',
    ] {
        assert!(fitted_symbol(ch), "{ch:?} is a one-column symbol");
    }
    for ch in [
        'X',
        '*',
        '\u{e9}',
        '\u{df}',
        '\u{416}',
        '\u{3bb}',
        '\u{65e5}',
        '\u{1f600}',
        '\u{26a1}',
        // Box drawing, blocks, braille and legacy computing tile their cells.
        '\u{2500}',
        '\u{2588}',
        '\u{28ff}',
        '\u{1fb00}',
        // Nerd Font icons and Powerline are drawn wider than a cell on purpose.
        '\u{e0b0}',
        '\u{f015}',
        '\u{f0a2c}', // Zero width.
        '\u{fe0e}',
        '\u{20dd}',
    ] {
        assert!(!fitted_symbol(ch), "{ch:?} keeps its ink");
    }
}

/// Ink within an eighth of a column of the column's edges is the font's own;
/// wider ink is centred, and scaled at its aspect ratio into the cell's emoji
/// box when it does not fit.
#[test]
fn a_symbol_is_fitted_in_whole_pixels_inside_its_column() {
    for size in SIZES {
        for scale in SCALES {
            let (cw, ch) = (0.6 * size * scale, 1.25 * size * scale);
            for column in [0usize, 7, 16] {
                let cell = (12.25 + column as f32 * cw, 4.5 + 3.0 * ch, cw, ch);
                let (left, right) = ((cell.0 - 1e-3).ceil(), (cell.0 + cw + 1e-3).floor());
                let room = right - left;
                let overhang = (cw / 8.0).max(1.0);
                let what = format!("{size}px@{scale}x column {column}");
                let top = cell.1.round();
                // A font's own edge-to-edge symbol, antialiased past both edges.
                let own = [
                    left - overhang.floor(),
                    top,
                    room + 2.0 * overhang.floor(),
                    ch,
                ];
                assert_eq!(fit_symbol_pixels(cell, own), SymbolFit::Natural, "{what}");
                // Narrow enough, but set off to the right: centred, not scaled.
                let ink_w = (0.6 * cw).round();
                let off = [
                    left + (0.7 * cw).round(),
                    top + 2.0,
                    ink_w,
                    (0.5 * ch).round(),
                ];
                assert_eq!(
                    fit_symbol_pixels(cell, off),
                    SymbolFit::Moved((left + ((room - ink_w) / 2.0).floor()) as i32),
                    "{what}"
                );
                // STIX Two Math's U+26A0 at its shaped size, a flat wide glyph,
                // and one taller than the row.
                for ink in [(2.5, 1.0), (1.4, 0.5), (3.0, 0.15), (1.3, 1.6)] {
                    let (iw, ih) = ((ink.0 * cw).round(), (ink.1 * ch).round());
                    let iy = top + ((ch - ih) / 2.0).round() - 1.0;
                    let SymbolFit::Scaled([x, y, w, h]) =
                        fit_symbol_pixels(cell, [left, iy, iw, ih])
                    else {
                        panic!("{what} {ink:?}: an oversized symbol is scaled");
                    };
                    let (x, y, w, h) = (x as f32, y as f32, w as f32, h as f32);
                    let what = format!("{what} ink {ink:?} -> {x},{y} {w}x{h}");
                    assert!(x >= left && x + w <= right, "{what}: inside its column");
                    let (_, box_y, _, box_h) = emoji_box(cell);
                    let (box_top, box_bottom) =
                        ((box_y - 1e-3).ceil(), (box_y + box_h + 1e-3).floor());
                    assert!(
                        y >= box_top && y + h <= box_bottom,
                        "{what}: inside its row"
                    );
                    assert!(w < iw && h <= ih, "{what}: only ever smaller");
                    assert!(
                        (h - w * ih / iw).abs() <= 1.0 || (w - h * iw / ih).abs() <= 1.0,
                        "{what}: keeps its aspect"
                    );
                    assert!(
                        w == room || h == box_bottom - box_top,
                        "{what}: as large as the cell allows"
                    );
                    if ih <= box_h {
                        assert!(
                            ((y + h / 2.0) - (iy + ih / 2.0)).abs() <= 1.0,
                            "{what}: keeps its vertical middle"
                        );
                    }
                }
            }
        }
    }
}

/// A glyph source whose every image is `natural` pixels, recording the
/// fitted images and cells the emit asks for.
struct Images<'a> {
    natural: [f32; 2],
    fitted: &'a mut Vec<[u32; 2]>,
    cells: &'a mut Vec<EmojiCellImages>,
}

impl GlyphSource for Images<'_> {
    fn slot(&mut self, _key: glyphon::cosmic_text::CacheKey) -> Option<GlyphSlot> {
        Some(GlyphSlot {
            kind: 1,
            atlas_x: 0.0,
            atlas_y: 0.0,
            w: self.natural[0],
            h: self.natural[1],
            left: 0,
            top: 10,
        })
    }

    fn fitted(
        &mut self,
        _key: glyphon::cosmic_text::CacheKey,
        natural: GlyphSlot,
        size: [u32; 2],
    ) -> Option<GlyphSlot> {
        assert_eq!([natural.w, natural.h], self.natural);
        self.fitted.push(size);
        Some(GlyphSlot {
            kind: 1,
            atlas_x: 100.0,
            atlas_y: 200.0,
            w: size[0] as f32,
            h: size[1] as f32,
            left: 0,
            top: 0,
        })
    }

    fn emoji_cell(&mut self, cell: EmojiCellImages) {
        self.cells.push(cell);
    }
}

fn bundled_fonts() -> FontSystem {
    let mut fonts = FontSystem::new_with_locale_and_db("en-US".into(), fontdb::Database::new());
    load_bundled_font(&mut fonts, kettle_config::font::REGULAR);
    fonts
}

/// Only a lone symbol is fitted: letters, wide text, Nerd Font icons, box
/// drawing and a symbol carrying a mark keep their shaped images and places,
/// whatever their size.
#[test]
fn the_grid_emit_fits_lone_symbols_and_nothing_else() {
    let mut fonts = bundled_fonts();
    let attrs = Attrs::new().family(Family::Name(kettle_config::font::FAMILY));
    // One glyph per scalar, in column order (none of these is wide in a raw
    // buffer: the grid's spacer cells are not in it).
    let text = "\u{26a0}X\u{e9}\u{416}\u{f015}\u{2500}\u{2605}\u{26a0}\u{301}Y\u{2b06}";
    let symbols = [0usize, 6, 9];
    for size in SIZES {
        for scale in SCALES {
            let (font, cw, ch) = (size * scale, 0.6 * size * scale, 1.25 * size * scale);
            let mut buf = TextBuffer::new(&mut fonts, Metrics::new(font, ch));
            buf.set_size(Some(1000.0), Some(ch * 2.0));
            buf.set_wrap(Wrap::None);
            buf.set_text(text, &attrs, Shaping::Advanced, None);
            buf.shape_until_scroll(&mut fonts, false);
            let origin = (12.25, 4.5);
            let emit = |natural: [f32; 2]| {
                let (mut fitted, mut cells) = (Vec::new(), Vec::new());
                let mut out = Vec::new();
                emit_positioned_glyphs(
                    &mut out,
                    &buf,
                    &[],
                    origin,
                    cw,
                    GlyphPositioning::Grid(cw),
                    None,
                    GColor::rgb(255, 255, 255),
                    &mut Vec::new(),
                    Images {
                        natural,
                        fitted: &mut fitted,
                        cells: &mut cells,
                    },
                );
                (out, fitted, cells)
            };
            let what = format!("{size}px@{scale}x");
            // Images that fit their cell change nothing.
            let small = [(0.5 * cw).floor(), (0.5 * ch).floor()];
            let (shaped, fitted, cells) = emit(small);
            assert!(fitted.is_empty() && cells.is_empty(), "{what}");
            // Images three columns wide: the symbols alone are fitted.
            let big = [(3.0 * cw).round(), (1.2 * ch).round()];
            let (drawn, fitted, cells) = emit(big);
            assert_eq!(drawn.len(), shaped.len(), "{what}");
            let columns: Vec<usize> = cells.iter().map(|cell| cell.column).collect();
            assert_eq!(columns, symbols, "{what}: the fitted cells");
            assert_eq!(fitted.len(), symbols.len(), "{what}");
            let glyph_columns: Vec<usize> = {
                let run = buf.layout_runs().next().unwrap();
                run.glyphs
                    .iter()
                    .map(|glyph| {
                        text[..glyph.start]
                            .chars()
                            .filter(|c| *c != '\u{301}')
                            .count()
                    })
                    .collect()
            };
            for (index, (glyph, shaped)) in drawn.iter().zip(&shaped).enumerate() {
                let column = glyph_columns[index];
                let what = format!("{what} glyph {index} (column {column})");
                if let Some(cell) = cells.iter().find(|cell| cell.column == column) {
                    assert_eq!(cell.instances, index..index + 1, "{what}");
                    let left = (origin.0 + column as f32 * cw).ceil();
                    let right = (origin.0 + (column + 1) as f32 * cw).floor();
                    assert!(
                        glyph.pos[0] >= left && glyph.pos[0] + glyph.size[0] <= right,
                        "{what}: {:?} {:?} inside its column",
                        glyph.pos,
                        glyph.size
                    );
                    assert_eq!(
                        glyph.uv,
                        [100.0, 200.0],
                        "{what}: drawn from its fitted image"
                    );
                    assert_eq!(glyph.uv_size, glyph.size, "{what}: drawn 1:1");
                } else {
                    assert_eq!(glyph.pos, shaped.pos, "{what}: in its shaped place");
                    assert_eq!(glyph.size, big, "{what}: at its shaped size");
                    assert_eq!(glyph.uv_size, big, "{what}");
                }
            }
        }
    }
}

/// The face a symbol is asked for in: the bundled font's own `⚠` rather than
/// the text-symbol face's two-and-a-half-column one, and a symbol neither it
/// nor Unicode's text presentation covers only from a monospaced face.
#[test]
fn the_configured_font_keeps_its_own_symbols() {
    let mut fonts = FontSystem::new();
    load_bundled_font(&mut fonts, kettle_config::font::REGULAR);
    let text_face = resolve_text_symbol_family(&mut fonts);
    let primary = kettle_config::font::FAMILY;
    let mut cache = GraphemeTextCache::default();
    for ch in ['\u{26a0}', '\u{25cf}', '\u{2318}', '\u{2713}'] {
        for face in [text_face, Some("STIX Two Math"), None] {
            assert_eq!(
                cache.symbol_face(&mut fonts, primary, ch, false, face),
                None,
                "{ch:?} stays in the bundled font"
            );
        }
    }
    // U+FE0F asks for the emoji face; ASCII is never redirected.
    assert_eq!(
        cache.symbol_face(&mut fonts, primary, '\u{23fa}', true, Some("STIX Two Math")),
        None
    );
    assert_eq!(
        cache.symbol_face(&mut fonts, primary, '*', false, text_face),
        None
    );
    // The bundled font has no U+23FA: a text face is asked for, the chosen
    // one when no other has it.
    let bullet = cache.symbol_face(
        &mut fonts,
        primary,
        '\u{23fa}',
        false,
        Some("STIX Two Math"),
    );
    assert!(
        bullet.as_deref().is_some_and(|face| face != primary),
        "{bullet:?}"
    );
    // Nor U+2605, which is not text-presentation: a monospaced face or the
    // cascade, never a proportional symbol face.
    let star = cache.symbol_face(&mut fonts, primary, '\u{2605}', false, text_face);
    assert!(
        star.as_deref()
            .is_none_or(|face| MONO_SYMBOL_FAMILIES.contains(&face)),
        "{star:?}"
    );
}

/// A headless frame of `text` at `size` px and `scale`, with the host's
/// fonts (`system`) or the bundled font alone, its columns `cell_width` of
/// their measured width.
fn frame(
    size: f32,
    scale: f32,
    system: bool,
    cell_width: f32,
    text: &str,
    overlay: &Overlay,
) -> Option<(Renderer, Config, image::RgbaImage)> {
    let mut cfg = crate::gpu_tests::gpu_test_config();
    cfg.font_size = size;
    cfg.cell_width = cell_width;
    cfg.text_renderer = TextRendererMode::Grid;
    cfg.minimum_contrast = 1.0;
    // Opaque black and white survive the sRGB round trip exactly, and a block
    // cursor in the background colour leaves no trace of its own.
    cfg.background_opacity = 1.0;
    cfg.theme.background = Rgb::new(0, 0, 0);
    cfg.theme.foreground = Rgb::new(255, 255, 255);
    cfg.theme.cursor = cfg.theme.background;
    cfg.theme.cursor_text = cfg.theme.foreground;
    let (w, h) = ((400.0 * scale) as u32, (120.0 * scale) as u32);
    let mut renderer = crate::visual_parity_tests::renderer_with(&cfg, w, h, scale, false)
        .expect("headless renderer builds")?;
    if !system {
        renderer.font_system = bundled_fonts();
        renderer.text_symbol_family = None;
        renderer.emoji_family = None;
        renderer.remeasure_cell();
    }
    let snap = snapshot_of(20, 4, text.as_bytes());
    let image = capture(&mut renderer, &cfg, &[pane(&snap, w, h)], overlay);
    Some((renderer, cfg, image))
}

/// The pixels of row 0 in the whole surface columns between `from` and `to`.
fn band(
    image: &image::RgbaImage,
    cfg: &Config,
    renderer: &Renderer,
    from: f32,
    to: f32,
) -> Vec<u8> {
    let x0 = from.max(0.0).ceil() as u32;
    let x1 = (to.max(0.0).floor() as u32).min(image.width());
    let y0 = cfg.padding_y.floor() as u32;
    let y1 = ((cfg.padding_y + renderer.cell_h).ceil() as u32).min(image.height());
    let mut pixels = Vec::new();
    for y in y0..y1 {
        for x in x0..x1 {
            pixels.extend_from_slice(&image.get_pixel(x, y).0);
        }
    }
    pixels
}

parity_scene! {
/// `X⚠X` draws both `X`s exactly as it does with the `⚠` in the background
/// colour, give or take the font's own antialiased overhang at the symbol's
/// edges, so the symbol inks nothing of theirs, and still draws the symbol:
/// with the host's faces, and with a column narrower than the bundled font's
/// `⚠`, which must be scaled. The comparison row keeps the symbol's face, as
/// a face with a taller ascent moves the whole row's baseline.
fn a_symbol_never_inks_its_neighbours_cells() {
    let _serial = gpu_test_guard();
    let cases = [
        (true, 1.0, "\u{26a0}"),
        (true, 1.0, "\u{2605}"),
        (true, 1.0, "\u{2b06}"),
        (true, 1.0, "\u{23fa}"),
        (true, 1.0, "\u{2387}"),
        (false, 0.6, "\u{26a0}"),
        (false, 0.6, "\u{25cf}"),
    ];
    for scale in [1.0, 2.0] {
        for size in [13.0, 17.0] {
            for (system, cell_width, symbol) in cases {
                let with = format!("X{symbol}X\x1b[?25l");
                let Some((renderer, cfg, drawn)) =
                    frame(size, scale, system, cell_width, &with, &focused(false))
                else {
                    eprintln!("SYMBOL_FIT_GPU_SKIP: no GPU adapter on this host");
                    return;
                };
                let hidden = format!("X\x1b[38;2;0;0;0m{symbol}\x1b[39mX\x1b[?25l");
                let (_, _, blank) =
                    frame(size, scale, system, cell_width, &hidden, &focused(false))
                        .expect("adapter");
                let cw = renderer.cell_w;
                let overhang = (cw / 8.0).max(1.0).ceil();
                let (left, right) = (cfg.padding_x + cw, cfg.padding_x + 2.0 * cw);
                let what = format!("{symbol:?} {size}px@{scale}x cell-width {cell_width}");
                assert!(
                    band(&drawn, &cfg, &renderer, 0.0, left - overhang)
                        == band(&blank, &cfg, &renderer, 0.0, left - overhang),
                    "{what}: the symbol inked the cell before it"
                );
                let end = cfg.padding_x + 6.0 * cw;
                assert!(
                    band(&drawn, &cfg, &renderer, right + overhang, end)
                        == band(&blank, &cfg, &renderer, right + overhang, end),
                    "{what}: the symbol inked the cell after it"
                );
                let inked = band(&drawn, &cfg, &renderer, left, right)
                    != band(&blank, &cfg, &renderer, left, right);
                // The host's faces may not cover every symbol (CI installs
                // only DejaVu, which lacks U+23FA and U+2387). The bundled
                // font's cases must always draw.
                if system && !inked {
                    eprintln!("SYMBOL_FIT_FONT_SKIP: {what}: no host face covers it");
                    continue;
                }
                assert!(inked, "{what}: the symbol was not drawn");
            }
        }
    }
}
}

parity_scene! {
/// The default font's own `⚠` is drawn, not the text-symbol face's.
fn the_warning_sign_comes_from_the_configured_font() {
    let _serial = gpu_test_guard();
    let Some((renderer, _, _)) = frame(13.0, 1.0, true, 1.0, "\u{26a0}X\x1b[?25l", &focused(false))
    else {
        eprintln!("SYMBOL_FACE_GPU_SKIP: no GPU adapter on this host");
        return;
    };
    let run = renderer.pane_buffers[0].layout_runs().next().expect("row 0");
    let glyph = &run.glyphs[0];
    assert_eq!(&run.text[glyph.start..glyph.end], "\u{26a0}");
    let face = renderer.font_system.db().face(glyph.font_id).expect("face");
    assert!(
        face.families
            .iter()
            .any(|(family, _)| family == kettle_config::font::FAMILY),
        "U+26A0 drawn in {:?}",
        face.families
    );
}
}

parity_scene! {
/// The block cursor over a fitted symbol draws the pane's own image of it, so
/// moving the cursor onto it changes no pixel when the block is the
/// background colour.
fn the_block_cursor_draws_the_fitted_symbol() {
    let _serial = gpu_test_guard();
    for scale in [1.0, 2.0] {
        for size in [13.0, 17.0] {
            let away = "\u{26a0}X\x1b[3;1H";
            let over = "\u{26a0}X\x1b[1;1H";
            let Some((renderer, cfg, reference)) = frame(size, scale, false, 0.6, away, &focused(true))
            else {
                eprintln!("SYMBOL_CURSOR_GPU_SKIP: no GPU adapter on this host");
                return;
            };
            let (renderer_over, _, actual) =
                frame(size, scale, false, 0.6, over, &focused(true)).expect("adapter");
            assert!(
                renderer_over.cursor_emoji_bounds.is_some(),
                "{size}px@{scale}x: the cursor draws the pane's fitted image"
            );
            let what = format!("{size}px@{scale}x");
            let left = cfg.padding_x.floor();
            let right = cfg.padding_x + 3.0 * renderer.cell_w;
            assert!(
                band(&reference, &cfg, &renderer, left, right)
                    == band(&actual, &cfg, &renderer, left, right),
                "{what}: the cursor changed the symbol's pixels"
            );
        }
    }
}
}

parity_scene! {
/// Letters, wide text, emoji and Nerd Font icons are not fitted: only the
/// emoji is drawn from a fitted image, and every other glyph 1:1 at its
/// shaped size.
fn letters_wide_text_emoji_and_icons_keep_their_images() {
    let _serial = gpu_test_guard();
    let text = "Ab\u{e7}\u{416}\u{65e5}\u{672c}\u{1f600}\u{f015} X\x1b[?25l";
    let Some((renderer, _, _)) = frame(13.0, 1.0, true, 1.0, text, &focused(false)) else {
        eprintln!("SYMBOL_FIT_GPU_SKIP: no GPU adapter on this host");
        return;
    };
    let fitted: Vec<usize> = renderer.emoji_cells.iter().map(|cell| cell.column).collect();
    let emoji = if renderer.emoji_family.is_some() { vec![8] } else { Vec::new() };
    assert!(
        fitted.iter().all(|column| emoji.contains(column)),
        "only the emoji is fitted: {fitted:?}"
    );
    let emoji_images: Vec<_> = renderer
        .emoji_cells
        .iter()
        .flat_map(|cell| cell.instances.clone())
        .collect();
    for (index, glyph) in renderer.glyph_instances.iter().enumerate() {
        if !emoji_images.contains(&(index as u32)) {
            assert_eq!(glyph.uv_size, glyph.size, "glyph {index} is drawn 1:1");
        }
    }
}
}

#[test]
fn ui_prefix_and_icon_glyphs_exist_in_both_bundled_fonts() {
    use read_fonts::{FontRef, TableProvider};

    let jb = FontRef::from_index(kettle_config::font::REGULAR, 0)
        .expect("bundled JetBrains Mono font")
        .cmap()
        .expect("JetBrains Mono cmap");
    let fira = FontRef::from_index(
        include_bytes!("../../../assets/fonts/fira-sans/FiraSans-Regular.ttf"),
        0,
    )
    .expect("bundled Fira Sans font")
    .cmap()
    .expect("Fira Sans cmap");

    let tr = kettle_i18n::Translator::new(kettle_i18n::Language::En);
    let samples = [
        (
            "title_edit_prefix",
            crate::title_edit_prefix("Edit tab title:"),
        ),
        ("theme_picker_prefix", crate::theme_picker_prefix(&tr)),
        ("layout_picker_prefix", crate::layout_picker_prefix(&tr)),
        (
            "prefix_icons",
            format!(
                "{}{}{}",
                crate::TITLE_EDIT_ICON,
                crate::THEME_PICKER_ICON,
                crate::LAYOUT_PICKER_ICON
            ),
        ),
    ];
    for (name, sample) in samples {
        for ch in sample.chars() {
            assert!(
                jb.map_codepoint(ch).is_some(),
                "{name}: U+{:04X} ({ch:?}) missing from bundled JetBrains Mono",
                ch as u32
            );
            assert!(
                fira.map_codepoint(ch).is_some(),
                "{name}: U+{:04X} ({ch:?}) missing from bundled Fira Sans",
                ch as u32
            );
        }
    }
}
