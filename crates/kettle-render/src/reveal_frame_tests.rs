//! Whole frames with overlay surfaces part of the way through their
//! transitions, on the CPU backend: a reveal reaches every part of the
//! layer it belongs to, moves it, and leaves a settled frame as it was.

use crate::backend::RendererBackend;
use crate::gpu_tests::{gpu_test_config, gpu_test_guard};
use crate::headless_tests::{capture, focused, pane, snapshot_of};
use crate::{
    ConfirmDialogButton, ConfirmDialogOverlay, ContextMenu, ContextMenuRow, Overlay, OverlayMotion,
    Renderer, Reveal,
};

const SIZE: (u32, u32) = (480, 240);

fn frame(overlay: &Overlay) -> image::RgbaImage {
    let _serialized = gpu_test_guard();
    let cfg = gpu_test_config();
    let mut renderer =
        Renderer::headless_for_tests_on(RendererBackend::Cpu, &cfg, SIZE.0, SIZE.1, 1.0, false)
            .expect("builds")
            .expect("a CPU renderer needs no adapter");
    let snap = snapshot_of(40, 8, b"$ ls\r\nkettle\r\n$ ");
    capture(&mut renderer, &cfg, &[pane(&snap, SIZE.0, SIZE.1)], overlay)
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
