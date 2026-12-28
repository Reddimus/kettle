use super::{
    PaneSnapshot, fair_placement_quotas, inline_image_clip, inline_placement_geometry,
    pane_backdrop_rect, pane_grid_origin, placement_viewport_row,
};
use kettle_core::{ImageData, Placement};

const CLIP: [f32; 4] = [0.0, 0.0, 1024.0, 768.0];

fn placement_at(abs_line: u64) -> Placement {
    Placement {
        abs_line,
        col: 0,
        cell_cols: 1,
        cell_rows: 1,
        x_offset_cells: 0.0,
        y_offset_cells: 0.0,
        display_cols: 1.0,
        display_rows: 1.0,
        img: ImageData::new(1, 1, vec![0, 0, 0, 0]).expect("pixel"),
        source_rect: None,
        source_crop: None,
        id: Some(1),
        placement_id: 0,
        natural_size: false,
        raster_grid_top: None,
        resize_geometry: None,
        z: 0,
    }
}

#[test]
fn busy_early_pane_cannot_starve_later_panes() {
    assert_eq!(fair_placement_quotas(&[256, 1], 256), vec![255, 1]);
    assert_eq!(
        fair_placement_quotas(&[256, 256, 256, 256], 256),
        vec![64, 64, 64, 64]
    );
    assert_eq!(fair_placement_quotas(&[0, 3, 100], 4), vec![0, 2, 2]);
}

#[test]
fn quotas_are_bounded_complete_and_deterministic() {
    for (counts, limit) in [
        (vec![], 10),
        (vec![0, 0], 10),
        (vec![1, 2, 3], 0),
        (vec![1, 2, 3], 99),
        (vec![5, 1, 8, 2], 9),
    ] {
        let first = fair_placement_quotas(&counts, limit);
        assert_eq!(first, fair_placement_quotas(&counts, limit));
        assert!(
            first
                .iter()
                .zip(&counts)
                .all(|(quota, count)| quota <= count)
        );
        assert_eq!(
            first.iter().sum::<usize>(),
            counts.iter().sum::<usize>().min(limit)
        );
    }
}

#[test]
fn natural_size_keeps_source_pixels_on_a_fractional_grid() {
    let mut placement = placement_at(0);
    placement.img = ImageData::new(240, 144, vec![0; 240 * 144 * 4]).unwrap();
    placement.natural_size = true;
    placement.display_cols = 240.0 * 111.0 / 932.0;
    placement.display_rows = 144.0 * 35.0 / 613.0;
    let rect = |p: &Placement| inline_placement_geometry((12.0, 12.0), 0, (8.4, 17.5), p, CLIP).0;
    assert_eq!(rect(&placement), (12.0, 12.0, 240.0, 144.0));
    placement.col = 1;
    assert_eq!(
        inline_placement_geometry((12.0, 12.0), 1, (8.4, 17.5), &placement, CLIP).0,
        (20.0, 30.0, 240.0, 144.0)
    );
    placement.col = 0;

    placement.source_rect = Some(kettle_core::ImageSourceRect {
        x: 10.0,
        y: 8.0,
        width: 120.0,
        height: 72.0,
    });
    placement.display_cols /= 2.0;
    placement.display_rows /= 2.0;
    assert_eq!(rect(&placement), (12.0, 12.0, 120.0, 72.0));

    placement.natural_size = false;
    placement.display_cols = 29.0;
    placement.display_rows = 8.0;
    assert_eq!(rect(&placement), (12.0, 12.0, 29.0 * 8.4, 140.0));
}

#[test]
fn a_snapped_pixel_beyond_the_reserved_rows_must_obey_kitty_visible_delete() {
    let snap = PaneSnapshot {
        history_size: 10,
        screen_lines: 5,
        ..PaneSnapshot::default()
    };
    let mut p = placement_at(0);
    p.id = None;
    p.natural_size = true;
    p.img = ImageData::new(1, 106, vec![0; 106 * 4]).unwrap();
    p.cell_rows = 10;
    p.display_rows = 10.0;
    let intersects = |placement: &Placement, cell_height| {
        super::geometry::placement_intersects_clip(
            &snap,
            placement,
            (0.0, 0.0),
            (10.0, cell_height),
            Some([0.0, 0.0, 100.0, 50.0]),
        )
    };
    assert!(intersects(&p, 10.51));
    assert!(!intersects(&p, 10.59));
    p.id = Some(1);
    assert!(!intersects(&p, 10.51));
    p.abs_line = 1;
    assert!(intersects(&p, 10.51));
}

#[test]
fn kitty_auto_size_keeps_texels_aligned_after_margin_scrolling() {
    let mut placement = placement_at(0);
    placement.img = ImageData::new(120, 72, vec![0; 120 * 72 * 4]).unwrap();
    placement.natural_size = true;
    placement.source_crop = Some(kettle_core::ImageSourceCrop {
        top: 0.09375,
        height: 0.78125,
        bottom: 0.125,
    });
    placement.display_cols = 120.0 * 111.0 / 932.0;
    placement.display_rows = 56.25 * 35.0 / 613.0;
    let (rect, clip) = inline_placement_geometry((12.0, 12.0), 0, (8.4, 17.5), &placement, CLIP);
    assert_eq!(rect, (12.0, 11.75, 120.0, 56.25));
    assert_eq!(clip[1], 12.0);
}

#[test]
fn a_top_only_kitty_crop_preserves_the_last_snapped_texel() {
    let mut placement = placement_at(1);
    placement.img = ImageData::new(10, 30, vec![0; 10 * 30 * 4]).unwrap();
    placement.natural_size = true;
    placement.display_rows = 23.0 * 5.0 / 53.0;
    placement.source_crop = Some(kettle_core::ImageSourceCrop {
        top: 0.7,
        height: 2.3,
        bottom: 0.0,
    });
    let ((_, y, _, height), clip) =
        inline_placement_geometry((0.0, 0.0), 1, (10.0, 10.5), &placement, CLIP);
    assert_eq!(y + height, 34.0);
    assert!(clip[1] + clip[3] > 33.5);
}

#[test]
fn kitty_auto_size_clips_the_last_texel_at_the_scroll_margin() {
    let mut placement = placement_at(3);
    placement.img = ImageData::new(120, 64, vec![0; 120 * 64 * 4]).unwrap();
    placement.natural_size = true;
    placement.display_rows = 3.0;
    placement.source_crop = Some(kettle_core::ImageSourceCrop {
        top: 0.0,
        height: 3.0,
        bottom: 64.0 * 35.0 / 613.0 - 3.0,
    });
    let ((x, y, width, height), clip) =
        inline_placement_geometry((12.0, 12.0), 3, (8.4, 17.5), &placement, CLIP);
    let instance = super::imgpipe::ImageItem::placement(
        [x, y, width, height],
        placement.img,
        placement.source_rect,
        placement.source_crop,
        clip,
    )
    .instance()
    .unwrap();
    assert_eq!(instance.pos[1] + instance.size[1], 117.0);
    assert_eq!(instance.uv_size[1] * 64.0, instance.size[1]);
}

#[test]
fn kitty_offsets_and_fractional_extent_reach_the_gpu_destination() {
    let placement = Placement {
        abs_line: 12,
        col: 3,
        cell_cols: 3,
        cell_rows: 2,
        x_offset_cells: 0.25,
        y_offset_cells: 0.5,
        display_cols: 2.75,
        display_rows: 1.5,
        img: ImageData::new(1, 1, vec![0, 0, 0, 0]).expect("pixel"),
        source_rect: None,
        source_crop: None,
        id: Some(1),
        placement_id: 2,
        natural_size: false,
        raster_grid_top: None,
        resize_geometry: None,
        z: 0,
    };
    assert_eq!(
        inline_placement_geometry((100.0, 200.0), 2, (10.0, 20.0), &placement, CLIP).0,
        (132.5, 250.0, 27.5, 30.0)
    );
}

fn placement_is_visible(snap: &PaneSnapshot, p: &Placement) -> bool {
    super::geometry::placement_intersects_clip(
        snap,
        p,
        (0.0, 0.0),
        (10.0, 20.0),
        Some([0.0, 0.0, 100.0, snap.screen_lines as f32 * 20.0]),
    )
}

#[test]
fn monotonic_history_origin_prevents_capped_scrollback_aliasing() {
    let mut snap = PaneSnapshot {
        history_origin: 100,
        history_size: 3,
        display_offset: 0,
        screen_lines: 3,
        ..PaneSnapshot::default()
    };
    let current = placement_at(103);
    assert!(placement_is_visible(&snap, &current));
    assert_eq!(placement_viewport_row(&snap, &current), Some(0));

    let stale_legacy_coordinate = placement_at(3);
    assert!(!placement_is_visible(&snap, &stale_legacy_coordinate));
    assert_eq!(
        placement_viewport_row(&snap, &stale_legacy_coordinate),
        Some(-100)
    );

    snap.display_offset = 2;
    let retained_history = placement_at(101);
    assert!(placement_is_visible(&snap, &retained_history));
    assert_eq!(placement_viewport_row(&snap, &retained_history), Some(0));
}

#[test]
fn empty_viewport_never_admits_an_image_placement() {
    let snap = PaneSnapshot {
        history_origin: 100,
        history_size: 3,
        display_offset: 0,
        screen_lines: 0,
        ..PaneSnapshot::default()
    };
    let mut spanning = placement_at(100);
    spanning.cell_rows = 10;
    spanning.display_rows = 10.0;
    assert!(!placement_is_visible(&snap, &spanning));
}

#[test]
fn inline_image_clip_excludes_padding_titlebar_and_pane_edges() {
    // A 200x120 pane at (10, 30) with a 20px titlebar, which the layout
    // has already carved off the terminal: top, then bottom.
    let below_title = (10.0, 50.0, 200.0, 100.0);
    let above_title = (10.0, 30.0, 200.0, 100.0);
    let padding = (8.0, 8.0);
    // Pane interior after a 1px border and 20px top titlebar.
    let pane_body = pane_backdrop_rect(below_title, 1.0).expect("pane body");
    let top_origin = pane_grid_origin(below_title, padding);
    // The grid starts another 8px inside the pane and is wider/taller than
    // the remaining body. The intersection must start at the grid (so no
    // padding/titlebar paint) and end at the pane body (so no sibling/chrome
    // bleed).
    assert_eq!(
        inline_image_clip(pane_body, top_origin, (30, 10), (8.0, 16.0)),
        Some([18.0, 58.0, 191.0, 91.0])
    );
    assert_eq!(
        inline_image_clip(pane_body, top_origin, (30, 0), (8.0, 16.0)),
        None
    );

    let bottom_title_body = pane_backdrop_rect(above_title, 1.0).expect("bottom-title pane body");
    let bottom_origin = pane_grid_origin(above_title, padding);
    assert_eq!(
        inline_image_clip(bottom_title_body, bottom_origin, (30, 10), (8.0, 16.0)),
        Some([18.0, 38.0, 191.0, 91.0]),
        "moving the titlebar must translate the grid and clip together, \
             not shrink the drawable image viewport"
    );
}

#[test]
fn relative_image_offset_keeps_a_fragment_visible_above_the_viewport() {
    let snap = PaneSnapshot {
        history_origin: 100,
        screen_lines: 3,
        ..PaneSnapshot::default()
    };
    let mut child = placement_at(99);
    child.y_offset_cells = 0.5;
    child.display_rows = 1.0;
    assert!(
        placement_is_visible(&snap, &child),
        "visible lower half of relative image was culled"
    );
    assert_eq!(
        inline_placement_geometry((0.0, 0.0), -1, (10.0, 20.0), &child, CLIP).0,
        (0.0, -10.0, 10.0, 20.0)
    );
    child.y_offset_cells = 0.0;
    assert!(!placement_is_visible(&snap, &child));
}

#[test]
fn offscreen_relative_children_do_not_consume_the_visible_placement_quota() {
    let snap = PaneSnapshot {
        history_origin: 100,
        columns: 10,
        screen_lines: 3,
        ..PaneSnapshot::default()
    };
    let mut placements = vec![placement_at(100); 257];
    for child in &mut placements[1..256] {
        child.col = 11;
    }
    placements[256].placement_id = 999;
    let selected = placements
        .iter()
        .filter(|placement| {
            super::geometry::placement_intersects_clip(
                &snap,
                placement,
                (0.0, 0.0),
                (10.0, 20.0),
                Some([0.0, 0.0, 100.0, 60.0]),
            )
        })
        .take(256)
        .collect::<Vec<_>>();
    assert!(
        selected
            .iter()
            .any(|placement| placement.placement_id == 999),
        "offscreen children consumed the visible placement quota"
    );
    assert_eq!(selected.len(), 2);
}

/// An image as large as the per-image cap allows draws: the CPU layer admits
/// what the terminal admitted, though its padded texture rows would exceed
/// the cap. A 65x1 image is 260 bytes decoded and 512 padded.
#[test]
fn an_image_at_the_decoded_cap_is_drawn() {
    use crate::imgpipe::{CpuImageLayer, ImageItem};
    use kettle_core::{GraphicsBudget, GraphicsLimits};
    let budget = GraphicsBudget::independent(GraphicsLimits {
        image_bytes: 260,
        ..GraphicsLimits::default()
    })
    .expect("valid limits");
    let mut layer = CpuImageLayer::new(budget, 1).expect("CPU layer");
    let image = ImageData::new(65, 1, vec![255; 65 * 4]).expect("pixels");
    let pane = [0.0, 0.0, 65.0, 1.0];
    layer.upload(&[ImageItem::placement(
        [0.0, 0.0, 65.0, 1.0],
        image,
        None,
        None,
        pane,
    )]);
    assert_eq!(layer.drawn_item_indices().count(), 1);
}
