//! What a pane held by a DEC 2026 synchronized update draws.
//!
//! The parser applies an update to the grid as it arrives, so the UI hands
//! the renderer a held pane's last snapshot again, images included, until
//! the update ends (`kettle-ui`'s `app::frame_hold` decides when). These
//! frames go through the real CPU frame path and pin the renderer's half:
//! drawing a snapshot depends on nothing but the snapshot, whatever the live
//! terminal, the other panes and the cursor blink did since.

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::Config as TermConfig;
use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};
use kettle_core::EventProxy;

use super::RendererBackend;
use crate::cpu_raster::pack;
use crate::gpu_tests::gpu_test_config;
use crate::headless_tests::{focused, pane, snapshot_of};
use crate::{PaneSnapshot, Renderer, StatusBar, TabBar};

const SIZE: (u32, u32) = (320, 120);
const HALF: usize = SIZE.0 as usize / 2;
const RED: u32 = pack(255, 0, 0, 255);

struct Size;

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        4
    }
    fn screen_lines(&self) -> usize {
        4
    }
    fn columns(&self) -> usize {
        16
    }
}

/// Draw `left` (focused) with `images` and `right` side by side; return the
/// pixels.
fn frame(
    renderer: &mut Renderer,
    cfg: &kettle_config::Config,
    (left, images): (&PaneSnapshot, &[kettle_core::Placement]),
    right: &PaneSnapshot,
    cursor_on: bool,
) -> Vec<u32> {
    let half = SIZE.0 as f32 / 2.0;
    let mut views = [pane(left, SIZE.0, SIZE.1), pane(right, SIZE.0, SIZE.1)];
    views[0].images = images;
    views[1].id = 2;
    views[1].focused = false;
    for (index, view) in views.iter_mut().enumerate() {
        view.rect = (index as f32 * half, 0.0, half, SIZE.1 as f32);
        view.terminal = view.rect;
    }
    let outcome = renderer
        .render_frame_with_status_and_pre_present(
            &views,
            &TabBar::hidden(),
            cfg,
            &focused(cursor_on),
            &StatusBar::hidden(),
            || {},
        )
        .expect("a CPU frame renders");
    // With no presenter the frame stays in the backend.
    assert!(matches!(outcome, crate::FrameOutcome::Occluded));
    renderer
        .cpu_presented_for_tests()
        .expect("a CPU frame")
        .pixels()
        .to_vec()
}

/// The left pane's pixels.
fn left_half(pixels: &[u32]) -> Vec<u32> {
    pixels
        .chunks(SIZE.0 as usize)
        .flat_map(|row| &row[..HALF])
        .copied()
        .collect()
}

fn right_half(pixels: &[u32]) -> Vec<u32> {
    pixels
        .chunks(SIZE.0 as usize)
        .flat_map(|row| &row[HALF..])
        .copied()
        .collect()
}

/// A red image two cells wide on the screen's second row.
fn red_image() -> kettle_core::Placement {
    kettle_core::Placement {
        abs_line: 1,
        col: 4,
        cell_cols: 2,
        cell_rows: 1,
        x_offset_cells: 0.0,
        y_offset_cells: 0.0,
        display_cols: 2.0,
        display_rows: 1.0,
        img: kettle_core::ImageData::new(1, 1, vec![255, 0, 0, 255]).expect("one pixel"),
        source_rect: None,
        source_crop: None,
        id: Some(7),
        placement_id: 0,
        natural_size: false,
        raster_grid_top: None,
        resize_geometry: None,
        z: 0,
    }
}

#[test]
fn a_held_snapshot_draws_its_frame_across_a_blink_and_another_panes_redraw() {
    let cfg = kettle_config::Config {
        background_opacity: 1.0,
        ..gpu_test_config()
    };
    let mut renderer =
        Renderer::headless_for_tests_on(RendererBackend::Cpu, &cfg, SIZE.0, SIZE.1, 1.0, false)
            .expect("a CPU renderer builds")
            .expect("a CPU renderer needs no adapter");
    let (tx, _rx) = crossbeam_channel::unbounded();
    let proxy = EventProxy::new(tx, std::sync::Arc::new(|| {}));
    let mut term = alacritty_terminal::Term::new(TermConfig::default(), &Size, proxy);
    let mut parser = Processor::<StdSyncHandler>::new();
    parser.advance(&mut term, b"OLD TEXT");
    let mut held = PaneSnapshot::default();
    held.capture(&term);
    let images = [red_image()];

    let before = frame(
        &mut renderer,
        &cfg,
        (&held, &images),
        &snapshot_of(16, 4, b"one"),
        true,
    );
    let red = left_half(&before).iter().filter(|&&p| p == RED).count();
    assert!(red > 0, "the held frame's image is drawn");

    // The update rewrites the grid and deletes the image, but the pane is
    // held: the UI draws `held` again while the other pane changes and the
    // cursor blinks off and on.
    parser.advance(&mut term, b"\x1b[?2026h\x1b[2J\x1b[HNEW");
    let other = snapshot_of(16, 4, b"two");
    let off = frame(&mut renderer, &cfg, (&held, &images), &other, false);
    assert_ne!(
        right_half(&off),
        right_half(&before),
        "the other pane redrew"
    );
    let on = frame(&mut renderer, &cfg, (&held, &images), &other, true);
    assert_eq!(
        left_half(&on),
        left_half(&before),
        "the held pane is unchanged"
    );

    // ESU ends the hold: the next frame captures the grid, with the images
    // the registries hold then (none: the update cleared the screen).
    parser.advance(&mut term, b"\x1b[?2026l");
    let mut live = PaneSnapshot::default();
    live.capture(&term);
    let after = frame(&mut renderer, &cfg, (&live, &[]), &other, true);
    assert_ne!(left_half(&after), left_half(&before), "the update is drawn");
    assert_eq!(
        left_half(&after).iter().filter(|&&p| p == RED).count(),
        0,
        "only the snapshot's images are drawn"
    );
}
