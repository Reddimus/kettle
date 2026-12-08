//! Whole frames with overlay surfaces part of the way through their
//! transitions, on the CPU backend: a reveal reaches every part of the
//! layer it belongs to, moves it, and leaves a settled frame as it was.

use std::ops::Range;

use glyphon::Color as GColor;
use kettle_config::{Config, Rgb};

use crate::backend::RendererBackend;
use crate::gpu_tests::{gpu_test_config, gpu_test_guard};
use crate::headless_tests::{capture, focused, pane, snapshot_of};
use crate::{
    ConfirmDialogButton, ConfirmDialogDetail, ConfirmDialogFinding, ConfirmDialogOverlay,
    ContextMenu, ContextMenuRow, Overlay, OverlayMotion, PaneSnapshot, Renderer, Reveal,
    SettingsOverlay, SettingsRow, TextBuffer, TextFieldOverlay, ThemeFollow, ThemePickerFooter,
    ThemeSlot, menu, theme_footer_height,
};

const SIZE: (u32, u32) = (480, 240);

/// A CPU renderer kept across frames, so the frames of a transition share
/// its shaping caches as a window's do.
struct Scene {
    renderer: Renderer,
    cfg: Config,
    snap: PaneSnapshot,
    size: (u32, u32),
}

impl Scene {
    /// The caller holds `gpu_test_guard`.
    fn new(size: (u32, u32), terminal: &[u8]) -> Self {
        let cfg = gpu_test_config();
        let renderer =
            Renderer::headless_for_tests_on(RendererBackend::Cpu, &cfg, size.0, size.1, 1.0, false)
                .expect("builds")
                .expect("a CPU renderer needs no adapter");
        Self {
            renderer,
            cfg,
            snap: snapshot_of(40, 8, terminal),
            size,
        }
    }

    fn draw(&mut self, overlay: &Overlay) -> image::RgbaImage {
        let panes = [pane(&self.snap, self.size.0, self.size.1)];
        capture(&mut self.renderer, &self.cfg, &panes, overlay)
    }

    /// Every glyph shaped with a colour of its own in the buffers of the
    /// animated surfaces: picker rows and the theme footer, Settings, and
    /// the confirmation dialog.
    fn run_inks(&self) -> Vec<GColor> {
        let r = &self.renderer;
        r.context_menu_buffers
            .iter()
            .chain(&r.theme_footer_buffers)
            .chain(&r.settings_buffers)
            .chain(r.confirmation_text.buffers())
            .flat_map(TextBuffer::layout_runs)
            .flat_map(|run| run.glyphs.iter().filter_map(|glyph| glyph.color_opt))
            .collect()
    }

    /// The keys that decide whether a picker row, a footer line or a
    /// Settings item is reshaped.
    fn shape_keys(&self) -> (Vec<u64>, Vec<u64>, Vec<u64>) {
        let r = &self.renderer;
        (
            r.context_menu_match_keys.clone(),
            r.theme_footer_keys.clone(),
            r.settings_texts.clone(),
        )
    }
}

fn frame(overlay: &Overlay) -> image::RgbaImage {
    let _serialized = gpu_test_guard();
    Scene::new(SIZE, b"$ ls\r\nkettle\r\n$ ").draw(overlay)
}

/// An unfocused window, so an open menu or dialog leaves the terminal
/// cursor as it was.
fn unfocused() -> Overlay {
    Overlay::default()
}

fn menu() -> ContextMenu {
    let row = |label: &str, hint: &str| ContextMenuRow {
        label: label.into(),
        enabled: true,
        hint: hint.into(),
        ..Default::default()
    };
    ContextMenu {
        status: None,
        picker_header_height: 0.0,
        picker_footer: None,
        anchor: (60.0, 40.0),
        rows: vec![
            row("Copy", "Ctrl+Shift+C"),
            row("Paste", ""),
            row("Find", ""),
        ],
        highlight: 0,
        scroll_offset: 0,
        panel_w_clamped: 260.0,
        panel_h_clamped: 0.0,
        a11y_label: None,
    }
}

fn dialog() -> ConfirmDialogOverlay {
    ConfirmDialogOverlay {
        heading: "Close this tab?".into(),
        body: "A program is still running.".into(),
        buttons: vec![
            ConfirmDialogButton {
                label: "Cancel".into(),
                ..Default::default()
            },
            ConfirmDialogButton {
                label: "Close".into(),
                destructive: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// The topmost row where `a` and `b` differ.
fn first_changed_row(a: &image::RgbaImage, b: &image::RgbaImage) -> Option<u32> {
    (0..a.height()).find(|&y| (0..a.width()).any(|x| a.get_pixel(x, y) != b.get_pixel(x, y)))
}

fn with(motion: OverlayMotion, overlay: Overlay) -> Overlay {
    Overlay { motion, ..overlay }
}

const GONE: Reveal = Reveal {
    opacity: 0.0,
    offset: (0.0, 0.0),
    closing: false,
};

#[test]
fn a_menu_at_no_opacity_draws_nothing() {
    let bare = frame(&unfocused());
    let shown = Overlay {
        context_menu: Some(menu()),
        ..unfocused()
    };
    let settled = frame(&shown);
    assert_ne!(settled, bare, "the menu draws");
    let gone = frame(&with(
        OverlayMotion {
            menu: GONE,
            ..Default::default()
        },
        Overlay {
            context_menu: Some(menu()),
            ..unfocused()
        },
    ));
    // Its panel, shadow, selection, labels and hints all fade with it.
    assert_eq!(gone, bare);
}

#[test]
fn a_menu_part_of_the_way_in_sits_above_its_place() {
    let bare = frame(&unfocused());
    let settled = frame(&Overlay {
        context_menu: Some(menu()),
        ..unfocused()
    });
    let opening = frame(&with(
        OverlayMotion {
            menu: Reveal {
                opacity: 1.0,
                offset: (0.0, -8.0),
                closing: false,
            },
            ..Default::default()
        },
        Overlay {
            context_menu: Some(menu()),
            ..unfocused()
        },
    ));
    let top = first_changed_row(&settled, &bare).expect("the menu draws");
    let moved = first_changed_row(&opening, &bare).expect("the menu draws");
    assert_eq!(moved + 8, top);
}

#[test]
fn a_dialog_and_its_backdrop_fade_together() {
    let bare = frame(&unfocused());
    let settled = frame(&Overlay {
        confirm_dialog: Some(dialog()),
        ..unfocused()
    });
    assert_ne!(settled, bare);
    let gone = frame(&with(
        OverlayMotion {
            confirm: GONE,
            ..Default::default()
        },
        Overlay {
            confirm_dialog: Some(dialog()),
            ..unfocused()
        },
    ));
    assert_eq!(gone, bare);
    // Half way, the backdrop dims the corner less than when settled.
    let half = frame(&with(
        OverlayMotion {
            confirm: Reveal {
                opacity: 0.5,
                offset: (0.0, 10.0),
                closing: false,
            },
            ..Default::default()
        },
        Overlay {
            confirm_dialog: Some(dialog()),
            ..unfocused()
        },
    ));
    let corner = |image: &image::RgbaImage| {
        let p = image.get_pixel(SIZE.0 - 3, SIZE.1 - 3);
        u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2])
    };
    let (bare, half, settled) = (corner(&bare), corner(&half), corner(&settled));
    assert!(settled < half && half < bare, "{settled} < {half} < {bare}");
}

#[test]
fn a_closing_surface_no_longer_holds_the_keyboard() {
    let open = Overlay {
        context_menu: Some(menu()),
        ..focused(true)
    };
    assert!(open.modal_owns_focus());
    let closing = with(
        OverlayMotion {
            menu: Reveal {
                closing: true,
                ..Reveal::SHOWN
            },
            ..Default::default()
        },
        Overlay {
            context_menu: Some(menu()),
            ..focused(true)
        },
    );
    assert!(!closing.modal_owns_focus());
}

#[test]
fn settings_and_the_find_bar_at_no_opacity_draw_nothing() {
    let bare = frame(&unfocused());
    let settings = || crate::SettingsOverlay {
        categories: vec!["Appearance".into(), "Behavior".into()],
        label_cols: 18,
        value_cols: 12,
        rows: vec![crate::SettingsRow {
            label: "Cursor blink".into(),
            value: "On".into(),
            group: "Cursor".into(),
            control: crate::SettingsControl::Toggle(true),
            value_cols: 6,
            ..Default::default()
        }],
        title: "Settings".into(),
        search_placeholder: "Search".into(),
        reset_label: "Reset".into(),
        ..Default::default()
    };
    let shown = frame(&Overlay {
        settings: Some(settings()),
        ..unfocused()
    });
    assert_ne!(shown, bare);
    let gone = frame(&with(
        OverlayMotion {
            settings: GONE,
            ..Default::default()
        },
        Overlay {
            settings: Some(settings()),
            ..unfocused()
        },
    ));
    assert_eq!(gone, bare);

    let search = || crate::SearchOverlay {
        query: "kettle".into(),
        cursor_byte: 6,
        ..Default::default()
    };
    let shown = frame(&Overlay {
        search: Some(search()),
        ..unfocused()
    });
    assert_ne!(shown, bare);
    let gone = frame(&with(
        OverlayMotion {
            search: GONE,
            ..Default::default()
        },
        Overlay {
            search: Some(search()),
            ..unfocused()
        },
    ));
    assert_eq!(gone, bare);
}

/// Room for a theme picker's footer, Settings' key hints and a paste dialog.
const LARGE: (u32, u32) = (720, 560);

/// The theme picker with a query: its rows' matched characters and its
/// footer's runs have colours of their own.
fn picker(motion: Reveal) -> Overlay {
    let cell = (8.4, 17.0);
    let row_h = menu::row_height(cell.1);
    let rows: Vec<ContextMenuRow> = ["Dracula", "Nord", "Kettle Day"]
        .into_iter()
        .map(|label| ContextMenuRow {
            label: label.into(),
            enabled: true,
            matched_chars: Some(std::iter::once(0..1).collect()),
            ..Default::default()
        })
        .collect();
    let width = 640.0;
    let footer = ThemePickerFooter {
        follow: ThemeFollow::System,
        editing: Some(ThemeSlot::Dark),
        dark_theme: "TokyoNight Night".into(),
        light_theme: "Kettle Day".into(),
        fixed_theme: "Dracula".into(),
        minimum_contrast: 0.0,
        sample: kettle_config::Theme::by_name("Dracula"),
        show_sample: true,
        status_lines: 2,
        height: theme_footer_height(cell.1, true, 2),
        min_columns: (0, 0),
        cell,
        hovered: None,
    };
    let rows_h = rows.len() as f32 * row_h;
    Overlay {
        context_menu: Some(ContextMenu {
            status: None,
            picker_header_height: 30.0,
            picker_footer: Some(footer),
            anchor: (40.0, 50.0),
            rows,
            highlight: 0,
            scroll_offset: 0,
            panel_w_clamped: width,
            panel_h_clamped: rows_h,
            a11y_label: None,
        }),
        text_field: Some(TextFieldOverlay {
            picker_header: true,
            placeholder: String::new(),
            text: "d".into(),
            cursor_byte: 1,
            selection: None,
            horizontal_scroll: 0,
            rect: (40.0, 20.0, width, 30.0),
            prefix: "  > ".into(),
            hint: "Esc".into(),
            accent_palette: 5,
        }),
        motion: OverlayMotion {
            menu: motion,
            text_field: motion,
            ..Default::default()
        },
        ..unfocused()
    }
}

/// Settings with key hints: each key and what it does is a run of its own
/// colour.
fn settings(motion: Reveal) -> Overlay {
    Overlay {
        settings: Some(SettingsOverlay {
            categories: vec!["Appearance".into(), "Behavior".into()],
            label_cols: 18,
            value_cols: 12,
            rows: vec![SettingsRow {
                label: "Cursor blink".into(),
                value: "On".into(),
                group: "Cursor".into(),
                control: crate::SettingsControl::Toggle(true),
                value_cols: 6,
                ..Default::default()
            }],
            title: "Settings".into(),
            search_placeholder: "Search".into(),
            reset_label: "Reset".into(),
            hints: vec![
                ("Esc".into(), "Close".into()),
                ("Ctrl+F".into(), "Search".into()),
            ],
            ..Default::default()
        }),
        motion: OverlayMotion {
            settings: motion,
            ..Default::default()
        },
        ..unfocused()
    }
}

/// A paste dialog whose preview marks an escape sequence with a warning
/// chip, its text in the warning colour.
fn paste(motion: Reveal) -> Overlay {
    let button = |label: &str| ConfirmDialogButton {
        label: label.into(),
        ..Default::default()
    };
    Overlay {
        confirm_dialog: Some(ConfirmDialogOverlay {
            heading: "Confirm paste".into(),
            body: "This text contains ESC[201~, the code that ends a bracketed paste.".into(),
            buttons: vec![
                button("Cancel"),
                ConfirmDialogButton {
                    destructive: true,
                    ..button("Paste")
                },
            ],
            detail: Some(ConfirmDialogDetail {
                preview: "printf 'x'ESC[201~; echo injected".into(),
                preview_tokens: vec![Range { start: 10, end: 13 }],
                summary: vec!["1\u{a0}escape sequence".into()],
                findings: vec![ConfirmDialogFinding {
                    token: "ESC[201~".into(),
                    meaning: "ends bracketed paste".into(),
                    count: "\u{d7}1".into(),
                    removed: false,
                }],
                more: String::new(),
                policy: "Paste protection: Automatic".into(),
                link: "Paste settings".into(),
                link_access_key: None,
                description: String::new(),
            }),
            ..Default::default()
        }),
        motion: OverlayMotion {
            confirm: motion,
            ..Default::default()
        },
        ..unfocused()
    }
}

/// A surface with coloured runs, by name, at a reveal.
type Fixture = (&'static str, fn(Reveal) -> Overlay);

const COLOURED: [Fixture; 3] = [("picker", picker), ("settings", settings), ("paste", paste)];

fn faded(opacity: f32) -> Reveal {
    Reveal {
        opacity,
        ..Reveal::SHOWN
    }
}

/// Pixels `frame` paints in one of `inks`, give or take 1, where `bare`
/// does not.
fn painted_in(frame: &image::RgbaImage, bare: &image::RgbaImage, inks: &[Rgb]) -> usize {
    let near = |p: &image::Rgba<u8>| {
        inks.iter().any(|ink| {
            [ink.r, ink.g, ink.b]
                .into_iter()
                .zip(p.0)
                .all(|(want, got)| want.abs_diff(got) <= 1)
        })
    };
    frame
        .enumerate_pixels()
        .filter(|(x, y, p)| near(p) && !near(bare.get_pixel(*x, *y)))
        .count()
}

/// Matched characters, key hints, a warning chip and the theme footer are
/// shaped in colours of their own, which a text area's default colour never
/// reaches. Each fades with its surface: gone at no opacity, and part of the
/// way in, not one coloured glyph draws at full alpha.
#[test]
fn coloured_runs_fade_with_their_surface() {
    let _serialized = gpu_test_guard();
    for (name, overlay) in COLOURED {
        let mut scene = Scene::new(LARGE, b"");
        let bare = scene.draw(&unfocused());
        let settled = scene.draw(&overlay(Reveal::SHOWN));
        let inks = scene.run_inks();
        assert!(!inks.is_empty(), "{name}: shapes runs of their own colour");
        assert!(inks.iter().all(|ink| ink.a() == u8::MAX), "{name}");
        let rgb: Vec<Rgb> = inks.iter().map(|c| Rgb::new(c.r(), c.g(), c.b())).collect();
        assert!(
            painted_in(&settled, &bare, &rgb) > 0,
            "{name}: settled, its runs reach their own colour"
        );

        let gone = scene.draw(&overlay(faded(0.0)));
        assert!(gone == bare, "{name}: nothing draws at no opacity");

        let half = faded(0.5);
        let frame = scene.draw(&overlay(half));
        let inks = scene.run_inks();
        assert!(
            inks.iter().all(|ink| ink.a() == half.alpha()),
            "{name}: every run is shaped at the surface's alpha"
        );
        assert_eq!(
            painted_in(&frame, &bare, &rgb),
            0,
            "{name}: part of the way in, no run draws at full alpha"
        );
    }
}

/// A transition reshapes the coloured runs at each alpha. The first settled
/// frame after it reshapes them opaque again, and from then on the surface
/// keys, shapes, prepares and draws as one that never animated.
#[test]
fn a_settled_frame_after_a_transition_matches_one_that_never_animated() {
    let _serialized = gpu_test_guard();
    for (name, overlay) in COLOURED {
        let mut still = Scene::new(LARGE, b"");
        let expected = still.draw(&overlay(Reveal::SHOWN));

        let mut moving = Scene::new(LARGE, b"");
        for (opacity, dy) in [(0.6, -6.0), (0.85, -2.4), (0.97, -0.4)] {
            moving.draw(&overlay(Reveal {
                opacity,
                offset: (0.0, dy),
                closing: false,
            }));
        }
        let settled = moving.draw(&overlay(Reveal::SHOWN));
        assert!(settled == expected, "{name}: the settled frame");
        assert_eq!(moving.run_inks(), still.run_inks(), "{name}: shaped inks");
        assert_eq!(moving.shape_keys(), still.shape_keys(), "{name}: keys");

        // The next settled frame: no key moves, so nothing is reshaped, and
        // text is prepared as often as for a surface that never animated.
        let keys = moving.shape_keys();
        let prepared = |scene: &mut Scene| {
            let before = scene.renderer.text_prepares;
            let frame = scene.draw(&overlay(Reveal::SHOWN));
            (frame, scene.renderer.text_prepares - before)
        };
        let (again, moving_prepares) = prepared(&mut moving);
        let (_, still_prepares) = prepared(&mut still);
        assert!(again == expected, "{name}: the next settled frame");
        assert_eq!(moving.shape_keys(), keys, "{name}: nothing reshaped");
        assert_eq!(moving_prepares, still_prepares, "{name}: text prepares");
    }
}
