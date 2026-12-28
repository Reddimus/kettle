#[test]
fn animation_graphics_frame_and_composition_replies_preserve_core_refresh() {
    for synchronized in [false, true] {
        let mut harness = SyncGraphicsHarness::new();
        harness.feed(b"\x1b_Ga=T,i=401,q=2,f=24,s=1,v=1,C=1;AAAA\x1b\\");
        assert!(ordinary_reply_bytes(&harness).is_empty());
        if synchronized {
            harness.feed(b"\x1b[?2026h");
        }
        harness.feed(b"\x1b_Ga=f,i=401,f=24,s=1,v=1;/wAA\x1b\\");
        if synchronized {
            harness.feed(b"\x1b[?2026l");
        }
        assert_eq!(ordinary_reply_bytes(&harness), ["\x1b_Gi=401,r=2;OK\x1b\\"]);
        assert_eq!(
            harness.anims.lock().unwrap().get(&401).unwrap().imgs[1]
                .rgba
                .as_slice(),
            &[255, 0, 0, 255]
        );
        if synchronized {
            harness.feed(b"\x1b[?2026h");
        }
        harness.feed(b"\x1b_Ga=c,i=401,r=1,c=2,w=1,h=1,C=1\x1b\\");
        if synchronized {
            harness.feed(b"\x1b[?2026l");
        }
        assert_eq!(ordinary_reply_bytes(&harness), ["\x1b_Gi=401;OK\x1b\\"]);
        let animations = harness.anims.lock().unwrap();
        let animation = animations.get(&401).unwrap();
        assert_eq!(animation.imgs.len(), 2);
        assert_eq!(animation.imgs[0].rgba.as_slice(), &[0, 0, 0, 255]);
        assert_eq!(animation.imgs[1].rgba.as_slice(), &[0, 0, 0, 255]);
    }
}

use super::fuzzing::{SyncGraphicsHarness, registries};
use super::{
    GraphicsEvent, GraphicsEventBatch, GraphicsRegistries, GraphicsScroll, GraphicsScrollDirection,
    ImageHistoryPruner, Images, PTY_PUMP_QUEUE_DEPTH, ParseContext, Placement, PtyGeometry,
    RelEntry, SharedTerm, SyncFlushContext, TermSize, VersionedPtyGeometry, VirtualEntry,
    advance_terminal_bytes_with_commit_hook, apply_graphics_batch, apply_graphics_event,
    chunk_needs_graphics_gate, clear_reflowed_regular_placements, commit_local_geometry,
    receive_pty_chunk, recompute_image_placements, scroll_regular_placements,
};
use crate::event::{OutputWakeGate, TermEvent};
use crate::{EventProxy, ImageData, Waker};
use alacritty_terminal::Term;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::Config as TermConfig;
use alacritty_terminal::vte::ansi::Processor;
use kettle_vt::{Chunk, Extractor, PlacementGeometry, PlacementParams};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

fn image(channel: u8) -> ImageData {
    ImageData::new(1, 1, vec![channel, 0, 0, 255]).expect("test pixel")
}

fn placement(id: u32) -> Placement {
    Placement {
        abs_line: id as u64,
        col: 0,
        cell_cols: 1,
        cell_rows: 1,
        x_offset_cells: 0.0,
        y_offset_cells: 0.0,
        display_cols: 1.0,
        display_rows: 1.0,
        img: image(id as u8),
        source_rect: None,
        source_crop: None,
        id: Some(id),
        placement_id: 1,
        natural_size: true,
        raster_grid: None,
        resize_geometry: Some(PlacementGeometry::Kitty(PlacementParams::default())),
        z: 0,
    }
}

fn virtual_entry(id: u32) -> VirtualEntry {
    VirtualEntry {
        img: image(id as u8),
        placement_id: 1,
        cols: 1,
        rows: 1,
        z: 0,
    }
}

fn relative_entry(id: u32) -> RelEntry {
    RelEntry {
        img: image(id as u8),
        parent_img: 1,
        parent_placement: 1,
        h: 0,
        v: 0,
        z: 0,
        params: PlacementParams::default(),
    }
}

fn ordinary_reply_bytes(harness: &SyncGraphicsHarness) -> Vec<String> {
    harness
        .replies
        .try_iter()
        .filter_map(|event| match event {
            TermEvent::PtyWrite(reply) => Some(reply),
            _ => None,
        })
        .collect()
}

#[test]
fn sixel_reserves_whole_cells_but_draws_only_the_raster() {
    let mut pane = SyncGraphicsHarness::sized(20, 12, TermConfig::default(), true);
    pane.geometry.lock().unwrap().geometry = PtyGeometry::new(20, 12, 192, 216);
    let before = pane.hold.generation();
    pane.feed(b"\x1bPq#0;2;100;0;0#0!12~\x1b\\");
    assert_ne!(pane.hold.generation(), before);
    pane.feed(b"X");
    let images = pane.images.lock().unwrap();
    let placed = &images[0];
    assert_eq!((placed.cell_cols, placed.cell_rows), (2, 1));
    assert!(placed.natural_size);
    close(placed.display_cols, 1.25);
    close(placed.display_rows, 1.0 / 3.0);
    drop(images);
    assert_eq!(pane.term.lock().unwrap().grid()[Line(1)][Column(0)].c, 'X');
    pane.resize(20, 12, 0);
    let images = pane.images.lock().unwrap();
    close(images[0].display_cols, 1.2);
    close(images[0].display_rows, 0.6);
}

#[test]
fn iterm_inline_box_controls_render_extent_and_following_text() {
    // A 30 x 12 RGB PNG. The pane has 10 x 20 pixel cells.
    let png = "iVBORw0KGgoAAAANSUhEUgAAAB4AAAAMCAIAAAD6TJplAAAAGklEQVR4nGMoV2KgEaKVuaNGjxo9avQgMhoAqdHXKYanVEwAAAAASUVORK5CYII=";
    for (args, cells, drawn) in [
        ("width=8;height=auto", (8, 2), (8.0, 1.6)),
        ("height=45px", (12, 3), (11.25, 2.25)),
        ("width=100px", (10, 2), (10.0, 2.0)),
        (
            "width=120%;height=5;preserveAspectRatio=0",
            (18, 5),
            (18.0, 4.5),
        ),
        (
            "width=4;height=512;preserveAspectRatio=0",
            (2, 256),
            (2.0, 256.0),
        ),
        ("width=25%;height=50%", (5, 6), (5.0, 1.0)),
        (
            "width=25%;height=50%;preserveAspectRatio=0",
            (5, 6),
            (5.0, 6.0),
        ),
        ("width=15;height=1", (15, 1), (5.0, 1.0)),
        ("width=65px;preserveAspectRatio=0", (7, 2), (6.5, 1.3)),
        ("width=3", (3, 1), (3.0, 0.6)),
        ("width=auto;height=auto", (1, 1), (1.0, 0.2)),
        ("", (3, 1), (3.0, 0.6)),
    ] {
        for synchronized in [false, true] {
            let rows = 12.max(cells.1 + 1);
            let mut pane = SyncGraphicsHarness::sized(20, rows, TermConfig::default(), true);
            pane.geometry.lock().unwrap().geometry = PtyGeometry::from_cell_size(20, rows, 10, 20);
            let column = if args == "width=auto;height=auto" {
                19
            } else {
                2
            };
            pane.feed(&[b' '; 19][..column]);
            let osc = format!("\x1b]1337;File=inline=1;{args}:{png}\x07");
            if synchronized {
                pane.feed(b"\x1b[?2026h");
            }
            let before = pane.hold.generation();
            pane.feed(osc.as_bytes());
            assert_ne!(pane.hold.generation(), before);
            assert_eq!(pane.hold.is_held(), synchronized);
            if synchronized {
                pane.feed(b"\x1b[?2026l");
            }
            let images = pane.images.lock().unwrap();
            let [placed] = images.as_slice() else {
                panic!("expected one image for {args}")
            };
            assert_eq!((placed.col, placed.abs_line), (column, 0));
            assert_eq!((placed.cell_cols, placed.cell_rows), cells, "{args}");
            assert_eq!(placed.natural_size, args.is_empty(), "{args}");
            close(placed.display_cols, drawn.0);
            close(placed.display_rows, drawn.1);
            assert_eq!(
                (placed.img.width, placed.img.height, placed.img.byte_len()),
                (30, 12, 1440)
            );
            drop(images);

            pane.feed(b"X");
            let term = pane.term.lock().unwrap();
            assert_eq!(
                term.grid()[Line(cells.1 as i32)][Column(0)].c,
                'X',
                "{args}"
            );
        }
    }
}

#[test]
fn ordinary_graphics_no_cursor_movement_is_an_accepted_placement() {
    for synchronized in [false, true] {
        let mut harness = SyncGraphicsHarness::new();
        harness.feed(b"\x1b[4;2H");
        if synchronized {
            harness.feed(b"\x1b[?2026h");
        }
        harness.feed(b"\x1b_Ga=T,i=381,p=9,f=24,s=1,v=1,r=3,C=1;AAAA\x1b\\");
        if synchronized {
            harness.feed(b"\x1b[?2026l");
        }
        assert_eq!(ordinary_reply_bytes(&harness), ["\x1b_Gi=381,p=9;OK\x1b\\"]);
        assert_eq!(harness.active_ids(), [381]);
        let term = harness.term.lock().unwrap();
        assert_eq!(term.grid().cursor.point, Point::new(Line(3), Column(1)));
        assert_eq!(term.grid().history_size(), 0);
    }
}

#[test]
fn ordinary_graphics_invalid_crop_is_not_acknowledged_as_placed() {
    for synchronized in [false, true] {
        let mut harness = SyncGraphicsHarness::new();
        harness.feed(b"\x1b_Ga=t,i=382,q=2,f=24,s=1,v=1;AAAA\x1b\\");
        assert!(ordinary_reply_bytes(&harness).is_empty());
        if synchronized {
            harness.feed(b"\x1b[?2026h");
        }
        harness.feed(b"\x1b_Ga=p,i=382,p=10,q=1,x=1,C=1\x1b\\");
        if synchronized {
            harness.feed(b"\x1b[?2026l");
        }
        let responses = ordinary_reply_bytes(&harness);
        assert_eq!(responses.len(), 1);
        assert!(responses[0].starts_with("\x1b_Gi=382,p=10;EINVAL:"));
        assert!(responses[0].ends_with("\x1b\\"));
        assert!(harness.active_ids().is_empty());
    }
}

#[test]
fn named_placement_changes_form_only_after_admission() {
    for synchronized in [false, true] {
        let mut harness = SyncGraphicsHarness::new();
        harness.feed(b"\x1b_Ga=T,i=7,p=1,q=2,f=32,s=1,v=1,C=1;AQID/w==\x1b\\");
        harness.feed(b"\x1b_Ga=T,i=8,p=2,q=2,f=32,s=1,v=1,C=1;CQgH/w==\x1b\\");
        for (command, form) in [
            ("a=p,i=7,p=1,P=8,Q=2,H=1,C=1", 2),
            ("a=p,i=7,p=1,U=1,c=1,r=1", 1),
            ("a=p,i=7,p=1,P=8,Q=2,H=1,C=1", 2),
            ("a=p,i=7,p=1,C=1", 0),
            ("a=p,i=7,p=1,U=1,c=1,r=1", 1),
            ("a=p,i=7,p=1,C=1", 0),
        ] {
            if synchronized {
                harness.feed(b"\x1b[?2026h");
            }
            harness.feed(format!("\x1b_G{command}\x1b\\").as_bytes());
            if synchronized {
                harness.feed(b"\x1b[?2026l");
            }
            assert_eq!(ordinary_reply_bytes(&harness), ["\x1b_Gi=7,p=1;OK\x1b\\"]);
            assert_eq!(harness.active_ids().contains(&7), form == 0);
            assert_eq!(
                harness.virtuals.lock().unwrap().contains_key(&(7, 1)),
                form == 1
            );
            assert_eq!(
                harness.relatives.lock().unwrap().contains_key(&(7, 1)),
                form == 2
            );
            if synchronized {
                harness.feed(b"\x1b[?2026h");
            }
            harness.feed(b"\x1b_Ga=p,i=7,p=1,P=8,Q=99,q=1,C=1\x1b\\");
            if synchronized {
                harness.feed(b"\x1b[?2026l");
            }
            let replies = ordinary_reply_bytes(&harness);
            assert_eq!(replies.len(), 1);
            assert!(replies[0].starts_with("\x1b_Gi=7,p=1;ENOPARENT:"));
            assert_eq!(harness.active_ids().contains(&7), form == 0);
            assert_eq!(
                harness.virtuals.lock().unwrap().contains_key(&(7, 1)),
                form == 1
            );
            assert_eq!(
                harness.relatives.lock().unwrap().contains_key(&(7, 1)),
                form == 2
            );
        }
    }
}

#[test]
fn ordinary_graphics_rejected_crop_preserves_an_existing_physical_placement() {
    for synchronized in [false, true] {
        let mut harness = SyncGraphicsHarness::new();
        harness.feed(b"\x1b_Ga=T,i=392,p=18,q=2,f=24,s=1,v=1,c=2,r=1,C=1;AAAA\x1b\\");
        assert!(ordinary_reply_bytes(&harness).is_empty());
        if synchronized {
            harness.feed(b"\x1b[?2026h");
        }
        harness.feed(b"\x1b_Ga=p,i=392,p=18,q=1,x=1,c=9,r=3,C=1\x1b\\");
        if synchronized {
            harness.feed(b"\x1b[?2026l");
        }
        let replies = ordinary_reply_bytes(&harness);
        assert_eq!(replies.len(), 1);
        assert!(replies[0].starts_with("\x1b_Gi=392,p=18;EINVAL:"));
        assert!(replies[0].ends_with("\x1b\\"));
        let images = harness.images.lock().unwrap();
        assert_eq!(images.len(), 1);
        let previous = &images[0];
        assert_eq!((previous.id, previous.placement_id), (Some(392), 18));
        let Some(PlacementGeometry::Kitty(params)) = previous.resize_geometry else {
            panic!("lost original Kitty geometry")
        };
        assert_eq!((params.source_x, params.columns, params.rows), (0, 2, 1));
    }
}

#[test]
fn ordinary_graphics_virtual_acknowledgement_follows_registration() {
    let mut harness = SyncGraphicsHarness::new();
    // Inside an update the reply follows registration at once.
    harness.feed(b"\x1b[?2026h\x1b_Ga=T,i=383,p=11,U=1,c=2,r=3,f=24,s=1,v=1;AAAA\x1b\\");
    assert_eq!(
        ordinary_reply_bytes(&harness),
        ["\x1b_Gi=383,p=11;OK\x1b\\"]
    );
    let virtuals = harness.virtuals.lock().unwrap();
    let placement = virtuals
        .get(&(383, 11))
        .expect("accepted virtual placement");
    assert_eq!((placement.cols, placement.rows), (2, 3));
    assert!(harness.active_ids().is_empty());
}

#[test]
fn ordinary_graphics_missing_explicit_parent_does_not_acknowledge_success() {
    for synchronized in [false, true] {
        let mut harness = SyncGraphicsHarness::new();
        harness.feed(b"\x1b_Ga=T,i=384,p=12,q=2,f=24,s=1,v=1,C=1;AAAA\x1b\\");
        harness.feed(b"\x1b_Ga=t,i=385,q=2,f=24,s=1,v=1;AAAA\x1b\\");
        assert!(ordinary_reply_bytes(&harness).is_empty());
        if synchronized {
            harness.feed(b"\x1b[?2026h");
        }
        harness.feed(b"\x1b_Ga=p,i=385,p=13,P=384,Q=99,q=1\x1b\\");
        if synchronized {
            harness.feed(b"\x1b[?2026l");
        }
        let replies = ordinary_reply_bytes(&harness);
        assert_eq!(replies.len(), 1);
        assert!(replies[0].starts_with("\x1b_Gi=385,p=13;ENOPARENT:"));
        assert!(replies[0].ends_with("\x1b\\"));
        assert_eq!(harness.active_ids(), [384]);
        assert!(!harness.relatives.lock().unwrap().contains_key(&(385, 13)));
    }
}

#[test]
fn ordinary_graphics_combined_transmission_keeps_a_relative_destination() {
    let mut harness = SyncGraphicsHarness::new();
    harness.feed(b"\x1b_Ga=T,i=386,p=14,q=2,f=24,s=1,v=1,C=1;AAAA\x1b\\");
    harness.feed(b"\x1b_Ga=T,i=387,p=15,P=386,Q=14,H=1,V=1,f=24,s=1,v=1;AQID\x1b\\");
    assert_eq!(
        ordinary_reply_bytes(&harness),
        ["\x1b_Gi=387,p=15;OK\x1b\\"]
    );
    assert_eq!(harness.active_ids(), [386]);
    let relatives = harness.relatives.lock().unwrap();
    let relative = relatives
        .get(&(387, 15))
        .expect("accepted relative destination");
    assert_eq!(
        (
            relative.parent_img,
            relative.parent_placement,
            relative.h,
            relative.v
        ),
        (386, 14, 1, 1)
    );
}

#[test]
fn cyclic_form_replacement_preserves_the_concrete_origin() {
    for synchronized in [false, true] {
        for virtual_origin in [false, true] {
            for descendant in [false, true] {
                for parent_placement in [0, 1] {
                    let mut harness = SyncGraphicsHarness::new();
                    harness.feed(b"\x1b_Ga=T,i=1,p=1,q=2,f=24,s=1,v=1,C=1;AAAA\x1b\\");
                    if virtual_origin {
                        harness.feed(b"\x1b_Ga=p,i=1,p=1,U=1,c=1,r=1,q=2\x1b\\");
                        harness.feed("\x1b[38;2;0;0;1m\u{10eeee}\u{305}\u{305}\u{305}".as_bytes());
                    }
                    if descendant {
                        harness.feed(b"\x1b_Ga=T,i=2,p=1,P=1,Q=1,q=2,f=24,s=1,v=1;AAAA\x1b\\");
                    }
                    assert!(ordinary_reply_bytes(&harness).is_empty());
                    if synchronized {
                        harness.feed(b"\x1b[?2026h");
                    }
                    let parent = if descendant { 2 } else { 1 };
                    harness.feed(
                        format!("\x1b_Ga=p,i=1,p=1,P={parent},Q={parent_placement},q=1\x1b\\")
                            .as_bytes(),
                    );
                    if synchronized {
                        harness.feed(b"\x1b[?2026l");
                    }
                    let replies = ordinary_reply_bytes(&harness);
                    assert_eq!(replies.len(), 1);
                    assert!(
                        replies[0].starts_with("\x1b_Gi=1,p=1;EINVAL:"),
                        "{replies:?}"
                    );
                    assert!(!harness.relatives.lock().unwrap().contains_key(&(1, 1)));
                    if virtual_origin {
                        assert!(harness.virtuals.lock().unwrap().contains_key(&(1, 1)));
                    } else {
                        assert_eq!(harness.active_ids(), [1]);
                    }
                }
            }
        }
    }
}

#[test]
fn z_index_delete_removes_relatives_with_offscreen_virtual_parents() {
    for synchronized in [false, true] {
        let mut harness = SyncGraphicsHarness::new();
        harness.feed(b"\x1b_Ga=T,i=1,p=1,U=1,c=1,r=1,q=2,f=24,s=1,v=1;AAAA\x1b\\");
        harness.feed("\x1b[38;2;0;0;1m\u{10eeee}\u{305}\u{305}\u{305}".as_bytes());
        assert_eq!(
            super::Terminal::placeholder_cells_from_term(&harness.term.lock().unwrap()).len(),
            1
        );
        harness.feed(b"\x1b_Ga=T,i=2,p=1,P=1,Q=1,z=5,q=2,f=24,s=1,v=1;AAAA\x1b\\");
        harness.feed(b"\r\n\r\n\r\n\r\n");
        assert!(
            super::Terminal::placeholder_cells_from_term(&harness.term.lock().unwrap()).is_empty()
        );
        assert!(harness.relatives.lock().unwrap().contains_key(&(2, 1)));
        if synchronized {
            harness.feed(b"\x1b[?2026h");
        }
        harness.feed(b"\x1b_Ga=d,d=z,z=5\x1b\\");
        if synchronized {
            harness.feed(b"\x1b[?2026l");
        }
        assert!(
            !harness.relatives.lock().unwrap().contains_key(&(2, 1)),
            "z-index deletion must not require a visible parent"
        );
        assert!(harness.virtuals.lock().unwrap().contains_key(&(1, 1)));
    }
}

#[test]
fn ordinary_graphics_cyclic_relative_update_preserves_its_previous_parent() {
    for synchronized in [false, true] {
        for parent_placement in [0, 1] {
            let mut harness = SyncGraphicsHarness::new();
            harness.feed(b"\x1b_Ga=T,i=1,p=1,q=2,f=24,s=1,v=1,C=1;AAAA\x1b\\");
            harness.feed(b"\x1b_Ga=T,i=2,p=1,P=1,Q=1,q=2,f=24,s=1,v=1;AAAA\x1b\\");
            harness.feed(b"\x1b_Ga=T,i=3,p=1,P=2,Q=1,q=2,f=24,s=1,v=1;AAAA\x1b\\");
            assert_eq!(harness.relatives.lock().unwrap().len(), 2);
            assert!(ordinary_reply_bytes(&harness).is_empty());
            if synchronized {
                harness.feed(b"\x1b[?2026h");
            }
            harness.feed(
                format!("\x1b_Ga=p,i=2,p=1,P=3,Q={parent_placement},H=2,q=1\x1b\\").as_bytes(),
            );
            if synchronized {
                harness.feed(b"\x1b[?2026l");
            }
            let replies = ordinary_reply_bytes(&harness);
            assert_eq!(replies.len(), 1);
            assert!(replies[0].starts_with("\x1b_Gi=2,p=1;EINVAL:"));
            let relatives = harness.relatives.lock().unwrap();
            let previous = relatives.get(&(2, 1)).unwrap();
            assert_eq!(
                (previous.parent_img, previous.parent_placement, previous.h),
                (1, 1, 0)
            );
            assert_eq!(relatives.get(&(3, 1)).unwrap().parent_img, 2);
            drop(relatives);
            harness.feed(b"\x1b_Ga=d,d=i,i=1,p=1\x1b\\");
            assert!(harness.relatives.lock().unwrap().is_empty());
        }
    }
}

#[test]
fn ordinary_graphics_rejected_relative_update_preserves_its_previous_parent() {
    let mut harness = SyncGraphicsHarness::new();
    harness.feed(b"\x1b_Ga=T,i=388,p=16,q=2,f=24,s=1,v=1,C=1;AAAA\x1b\\");
    harness.feed(b"\x1b_Ga=t,i=389,q=2,f=24,s=1,v=1;AQID\x1b\\");
    harness.feed(b"\x1b_Ga=p,i=389,p=17,P=388,Q=16,H=1,q=2\x1b\\");
    harness.feed(b"\x1b_Ga=p,i=389,p=17,P=388,Q=99,H=2,q=1\x1b\\");
    let replies = ordinary_reply_bytes(&harness);
    assert_eq!(replies.len(), 1);
    assert!(replies[0].starts_with("\x1b_Gi=389,p=17;ENOPARENT:"));
    let relatives = harness.relatives.lock().unwrap();
    let previous = relatives
        .get(&(389, 17))
        .expect("previous accepted placement");
    assert_eq!(
        (previous.parent_img, previous.parent_placement, previous.h),
        (388, 16, 1)
    );
    drop(relatives);
    harness.feed(b"\x1b_Ga=d,d=i,i=388,p=16\x1b\\");
    assert!(harness.relatives.lock().unwrap().is_empty());
}

/// A kitty graphics query and the DA1 after it are answered at once and in
/// wire order, inside a synchronized update as outside one.
#[test]
fn kitty_query_echoes_id_before_device_attributes_even_during_sync() {
    for synchronized in [false, true] {
        let mut harness = SyncGraphicsHarness::new();
        if synchronized {
            harness.feed(b"\x1b[?2026h");
        }
        harness.feed(b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[c");
        let replies: String = harness
            .replies
            .try_iter()
            .filter_map(|event| {
                if let TermEvent::PtyWrite(reply) = event {
                    Some(reply)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(
            replies,
            format!("\x1b_Gi=31;OK\x1b\\{}", crate::event::PRIMARY_DA_REPLY),
            "synchronized: {synchronized}"
        );
        assert!(harness.active_ids().is_empty());
        harness.feed(b"\x1b_Ga=p,i=31\x1b\\");
        assert!(
            harness.active_ids().is_empty(),
            "query pixels must not be stored"
        );
    }
}

#[test]
fn chunked_kitty_queries_reply_once_in_wire_order_for_every_read_split() {
    let wire = b"\x1b[?2026h\x1b_Ga=q,i=77,f=32,s=1,v=1,m=1;AQID\x1b\\\x1b_Gm=0;BA==\x1b\\\x1b_Ga=q,i=78,f=24,s=1,v=1;%%%%\x1b\\\x1b[c\x1b[?2026l";
    for split in 0..=wire.len() {
        let mut harness = SyncGraphicsHarness::new();
        harness.feed(&wire[..split]);
        harness.feed(&wire[split..]);
        let replies: String = harness
            .replies
            .try_iter()
            .filter_map(|event| {
                if let TermEvent::PtyWrite(reply) = event {
                    Some(reply)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(
            replies,
            format!(
                "\x1b_Gi=77;OK\x1b\\\x1b_Gi=78;EINVAL:Invalid image data\x1b\\{}",
                crate::event::PRIMARY_DA_REPLY
            ),
            "read split {split}"
        );
        assert!(harness.active_ids().is_empty());
    }
}

/// Two synchronized graphics frames arriving in one PTY read.
///
/// kettle-core's chunk handler re-enters `feed_with` on the same
/// `Extractor` to replay a deferred frame. `dispatch_escape_follower` must
/// deliver the flushed pass-through bytes before it sets `mode` to `Apc`.
/// Otherwise the inner call sees an open string, cancels it, and returns
/// with `mode == Pass`, so the outer loop resumes in the wrong mode and
/// paints the rest of the second frame onto the grid as text.
///
/// The other tests here end their buffer at the ESU or feed it separately,
/// so the flush happens with `mode == Pass` and never exercises this order.
#[test]
fn a_second_synchronized_frame_in_one_read_is_not_painted_onto_the_grid() {
    let mut harness = SyncGraphicsHarness::new();
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"\x1b[?2026h");
    bytes.extend_from_slice(&kitty_image(1, 1, 1, 1));
    bytes.extend_from_slice(b"\x1b[?2026l");
    bytes.extend_from_slice(&kitty_image(2, 1, 1, 1));
    harness.feed(&bytes);

    let term = harness.term.lock().unwrap();
    let text = crate::term::screen_text_of(&term, 0).text;
    drop(term);
    let placed = harness.images.lock().unwrap().len();

    // Assert on the whole grid, not on a substring. The payload wraps at
    // the harness's 8 columns, so `AQIDBA==` never appears contiguously and
    // a `contains` check passes while the screen is full of it.
    assert_eq!(
        text.trim(),
        "",
        "graphics command text was painted onto the grid: {text:?}"
    );
    assert_eq!(placed, 2, "the second frame was dropped instead of placed");
}

fn kitty_image(id: u32, placement: u32, columns: u32, rows: u32) -> Vec<u8> {
    format!("\x1b_Ga=T,i={id},p={placement},f=32,s=1,v=1,c={columns},r={rows};AQIDBA==\x1b\\")
        .into_bytes()
}

#[test]
fn first_kitty_image_starts_after_restored_scrollback() {
    let mut harness = SyncGraphicsHarness::new();
    super::seed_restored_content(
        &mut harness.term.lock().unwrap(),
        "A\r\nB\r\nC\r\nD\r\n",
        &Arc::new(AtomicBool::new(false)),
    );
    harness.feed(&kitty_image(1, 1, 1, 1));
    assert_eq!(harness.images.lock().unwrap()[0].abs_line, 4);
}

#[test]
fn rejected_kitty_image_does_not_reserve_rows() {
    let mut harness = SyncGraphicsHarness::new();
    let images = harness.images.clone();
    let _ = std::panic::catch_unwind(|| {
        let _guard = images.lock().unwrap();
        panic!("poison the image registry");
    });
    harness.feed(b"\x1b[4;1H");
    harness.feed(&kitty_image(1, 1, 1, 3));
    let term = harness.term.lock().unwrap();
    assert_eq!(term.grid().history_size(), 0);
    assert_eq!(term.grid().cursor.point.column, Column(0));
}

#[test]
fn kitty_reservation_respects_horizontal_margins() {
    for synchronized in [false, true] {
        let mut harness = SyncGraphicsHarness::new();
        if synchronized {
            harness.feed(b"\x1b[?2026h");
        }
        harness.feed(b"\x1b[?69h\x1b[3;6s\x1b[1;3HX\x1b[3;3H");
        harness.feed(&kitty_image(1, 1, 1, 1));
        harness.feed(b"\x1b[4;2H");
        harness.feed(&kitty_image(2, 1, 1, 3));
        if synchronized {
            harness.feed(b"\x1b[?2026l");
        }
        let term = harness.term.lock().unwrap();
        assert_eq!(term.grid()[Point::new(Line(0), Column(2))].c, 'X');
        assert_eq!(term.grid().cursor.point, Point::new(Line(3), Column(2)));
        let images = harness.images.lock().unwrap();
        assert_eq!((images[0].abs_line, images[1].abs_line), (2, 3));
    }
}

#[test]
fn kitty_pixel_offsets_preserve_exact_margin_fits() {
    for (margins, column) in [("\x1b[3;6s", 6), ("", 8)] {
        for (size, width, height, rows) in [
            (",c=1,r=3,Y=1", 1, 1, [1, 0]),
            (",c=2,r=3", 1, 1, [3, 3]),
            (",r=3", 8, 30, [1, 0]),
            (",r=3", 9, 30, [3, 3]),
            (",r=3,Y=1", 8, 29, [1, 0]),
            (",c=1,Y=1", 8, 19, [1, 0]),
            ("", 8, 30, [1, 0]),
            ("", 9, 30, [3, 3]),
            (",Y=1", 8, 29, [1, 0]),
            ("", 8, 12, [2, 1]),
        ] {
            let mut harness = SyncGraphicsHarness::new();
            harness.feed(format!("\x1b[?69h{margins}\x1b[4;{column}H").as_bytes());
            let pixels = "AAAA".repeat(width * height);
            harness.feed(
                format!("\x1b_Ga=T,i=1,p=1,f=24,s={width},v={height},X=2{size};{pixels}\x1b\\")
                    .as_bytes(),
            );
            for (i, expected) in rows.into_iter().enumerate() {
                if i > 0 {
                    harness.feed(b"\x1b[S");
                }
                let top = harness.term.lock().unwrap().grid().history_size() as u64;
                let images = harness.images.lock().unwrap();
                assert_eq!(images.len(), 1, "{size} {width}x{height}");
                assert_eq!(
                    images[0].abs_line,
                    top + expected,
                    "{size} {width}x{height}"
                );
                assert_eq!(images[0].source_crop, None);
            }
        }
    }
}

#[test]
fn one_axis_kitty_placements_advance_only_past_real_cell_edges() {
    let data = "AAAA".repeat(7 * 5);
    for (pixels, span) in [(840, 1), (841, 2)] {
        let wide = PtyGeometry::new(100, 24, pixels, 432);
        let tall = PtyGeometry::new(24, 100, 432, pixels);
        for (grid, size, right, scroll) in [
            (wide, "s=7,v=5,c=3", 3, span - 1),
            (tall, "s=5,v=7,r=3", span, 2),
        ] {
            let rows = grid.rows;
            let mut harness =
                SyncGraphicsHarness::sized(grid.columns, rows, TermConfig::default(), true);
            commit_local_geometry(&harness.term, &harness.geometry, grid, None);
            harness.feed(format!("\x1b[{rows};1H\x1b_Ga=T,f=24,{size};{data}\x1b\\").as_bytes());
            let term = harness.term.lock().unwrap();
            assert_eq!(term.grid().history_size(), scroll);
            assert_eq!(term.grid().cursor.point.column, Column(right));
        }
    }
}

const AUTO_ITERM_691X50: &str = "\x1b]1337;File=inline=1:iVBORw0KGgoAAAANSUhEUgAAArMAAAAyAQAAAABn727iAAAAG0lEQVR4nO3BMQEAAADCoPVP7WsIoAAAAAB4AxEwAAF4bzj0AAAAAElFTkSuQmCC\x07";

const SIXEL_691X50: &str = "\x1bPq\"1;1;691;50~\x1b\\";

#[test]
fn auto_iterm_fits_again_when_cells_shrink_and_recovers_its_pixel_size() {
    let mut pane = SyncGraphicsHarness::sized(96, 6, TermConfig::default(), true);
    let mut grid = PtyGeometry::new(96, 6, 960, 144);
    pane.geometry.lock().unwrap().geometry = grid;
    pane.feed(format!("\x1b[21G{AUTO_ITERM_691X50}").as_bytes());
    let mut images = pane.images.lock().unwrap();
    for (width, height, natural, cols, rows) in [
        (480, 144, false, 76, 2),
        (384, 144, false, 76, 1),
        (960, 1, false, 59, 256),
        (960, 144, true, 70, 3),
    ] {
        let next = PtyGeometry::new(96, 6, width, height);
        super::refit_images(
            &mut images,
            next,
            0,
            (0.0, grid.row_height()),
            (0.0, next.row_height()),
            grid,
        );
        grid = next;
        let p = &images[0];
        assert_eq!(
            (p.natural_size, p.cell_cols, p.cell_rows),
            (natural, cols, rows)
        );
    }
}

#[test]
fn a_fitted_iterm_box_on_the_last_row_scrolls_as_it_reserves_lines() {
    let mut pane = SyncGraphicsHarness::sized(64, 6, TermConfig::default(), true);
    pane.feed(format!("\x1b[6;1H{AUTO_ITERM_691X50}").as_bytes());
    assert_eq!(pane.term.lock().unwrap().grid().history_size(), 5);
    assert_eq!(pane.images.lock().unwrap()[0].abs_line, 5);
}

#[test]
fn resized_images_crossing_the_bottom_follow_full_screen_history() {
    for (raster, cols) in [
        (SIXEL_691X50, 96),
        (AUTO_ITERM_691X50, 96),
        (AUTO_ITERM_691X50, 64),
    ] {
        let mut pane = SyncGraphicsHarness::sized(cols, 6, TermConfig::default(), true);
        pane.geometry.lock().unwrap().geometry = PtyGeometry::new(cols, 6, 691, 144);
        pane.feed(format!("\x1b[3;1H{raster}").as_bytes());
        pane.resize(cols, 6, 0);
        pane.feed(b"\x1b[1;5r\x1b[S");
        assert_eq!(pane.images.lock().unwrap()[0].abs_line, 3);
        pane.feed(b"\x1b[r\x1b[2S");
        assert_eq!(pane.term.lock().unwrap().grid().history_size(), 3);
        assert_eq!(pane.images.lock().unwrap()[0].abs_line, 3);
    }
}

#[test]
fn a_natural_image_cropped_to_the_margin_still_scrolls_after_a_pixel_resize() {
    // Both 48px at full scale and 44px at half scale fit three rows.
    let results = [
        (SIXEL_691X50, 1, 691, 144, 96),
        (AUTO_ITERM_691X50, 1, 691, 144, 96),
        (AUTO_ITERM_691X50, 49, 1382, 132, 44),
    ]
    .map(|(raster, col, width, height, resized_height)| {
        let mut pane = SyncGraphicsHarness::sized(96, 6, TermConfig::default(), true);
        pane.geometry.lock().unwrap().geometry = PtyGeometry::new(96, 6, width, height);
        pane.feed(format!("\x1b[2;{col}H{raster}\x1b[2;4r\x1b[T").as_bytes());
        let resized = PtyGeometry::new(96, 6, 691, resized_height);
        commit_local_geometry(&pane.term, &pane.geometry, resized, None);
        recompute_image_placements(&mut pane.images.lock().unwrap(), resized);
        pane.feed(b"\x1b[2;5r\x1b[S");
        let images = pane.images.lock().unwrap();
        let placed = &images[0];
        (placed.natural_size, placed.cell_rows, placed.abs_line)
    });
    assert_eq!(results, [(true, 3, 1), (true, 3, 1), (false, 3, 1)]);
}

fn resize_rows(pane: &SyncGraphicsHarness, desired: PtyGeometry, cell_height: f32) {
    let current = pane.geometry.lock().unwrap().geometry;
    commit_local_geometry(
        &pane.term,
        &pane.geometry,
        desired,
        Some(TermConfig::default()),
    );
    let grid = (60.0, cell_height);
    super::resize_image_placements(
        &pane.term,
        &pane.images,
        &pane.inactive,
        grid,
        current,
        desired,
        grid,
    );
}

#[test]
fn adding_a_row_does_not_scale_a_natural_image_at_the_iterm_height_limit() {
    // At 17.5px per row the rounded PTY sizes put 4481px on opposite sides
    // of the 256-row limit.
    let mut pane = SyncGraphicsHarness::sized(20, 5, TermConfig::default(), true);
    pane.geometry.lock().unwrap().geometry = PtyGeometry::new(20, 5, 160, 88);
    pane.feed(b"\x1b]1337;File=inline=1:iVBORw0KGgoAAAANSUhEUgAAAAoAABGBAQAAAAAQl4FxAAAAJElEQVR42u3BgQAAAADDoPlTn+AGVQEAAAAAAAAAAAAAAABcAzSDAAEo8LcsAAAAAElFTkSuQmCC\x07");
    for width in [160, 180] {
        resize_rows(&pane, PtyGeometry::new(20, 6, width, 105), 17.5);
        let images = pane.images.lock().unwrap();
        assert!(images[0].natural_size);
        assert_eq!(images[0].cell_rows, 255);
    }
}

#[test]
fn a_width_refit_keeps_the_original_row_scale_of_a_margin_cut() {
    for widths in [&[691, 690][..], &[691, 480, 691]] {
        let mut pane = SyncGraphicsHarness::sized(96, 5, TermConfig::default(), true);
        pane.geometry.lock().unwrap().geometry = PtyGeometry::new(96, 5, 691, 88);
        pane.feed(format!("\x1b[2;1H{AUTO_ITERM_691X50}\x1b[2;4r\x1b[T").as_bytes());
        for &width in widths {
            resize_rows(&pane, PtyGeometry::new(96, 6, width, 105), 17.5);
            let p = &pane.images.lock().unwrap()[0];
            close(p.display_rows, 2.0 * f64::from(width) / 691.0);
        }
        pane.feed(b"\x1b[2;4r\x1b[S");
        let p = &pane.images.lock().unwrap()[0];
        assert_eq!((p.abs_line, p.cell_rows), (1, 2), "{widths:?}");
    }
}

#[test]
fn changing_the_row_count_preserves_a_scroll_margin_cut() {
    // Both grids round six rows up and seven down. At column 25 the
    // automatic image shrinks to 3/4 width before the first scroll.
    for (raster, col, cell, six_rows, seven_rows) in [
        (SIXEL_691X50, 1, 16.6, 100, 116),
        (AUTO_ITERM_691X50, 1, 16.6, 100, 116),
        (AUTO_ITERM_691X50, 25, 12.46, 75, 87),
    ] {
        for (cut, scroll, expected) in [
            ("\x1b[T", "2;4r\x1b[S", (1, 2)),
            ("\x1b[S", "2;3r\x1b[T", (2, 1)),
            ("", "2;4r\x1b[S", (1, 2)),
        ] {
            let mut pane = SyncGraphicsHarness::sized(96, 6, TermConfig::default(), true);
            pane.geometry.lock().unwrap().geometry = PtyGeometry::new(96, 6, 960, 144);
            pane.feed(format!("\x1b[2;{col}H{raster}").as_bytes());
            let grid = PtyGeometry::new(96, 6, 691, six_rows);
            commit_local_geometry(&pane.term, &pane.geometry, grid, None);
            recompute_image_placements(&mut pane.images.lock().unwrap(), grid);
            pane.feed(format!("\x1b[2;4r{cut}").as_bytes());
            resize_rows(&pane, PtyGeometry::new(96, 7, 691, seven_rows), cell);
            pane.feed(format!("\x1b[{scroll}").as_bytes());
            let images = pane.images.lock().unwrap();
            let placed = &images[0];
            assert_eq!(
                (placed.abs_line, placed.cell_rows),
                expected,
                "{col} {cut:?}"
            );
        }
    }
}

#[test]
fn cropped_kitty_image_still_scrolls_after_a_pixel_resize() {
    for (cut, scroll, offset) in [("2T", "S", 0), ("2S", "T", 3), ("S\x1b[S", "T", 8)] {
        let mut harness = SyncGraphicsHarness::new();
        harness.feed(
            format!(
                "\x1b[2;4r\x1b[2;1H\x1b_Ga=T,i=1,f=32,s=1,v=1,c=1,r=3,Y={offset},C=1;AQIDBA==\x1b\\"
            )
            .as_bytes(),
        );
        harness.feed(format!("\x1b[{cut}").as_bytes());
        for height in [40, 44, 40] {
            let resized = PtyGeometry::new(8, 4, 88, height);
            commit_local_geometry(&harness.term, &harness.geometry, resized, None);
            recompute_image_placements(&mut harness.images.lock().unwrap(), resized);
            if height == 40 {
                assert_eq!(
                    harness.images.lock().unwrap()[0].cell_rows,
                    1,
                    "{cut}, Y={offset}"
                );
            }
        }
        harness.feed(format!("\x1b[{scroll}").as_bytes());
        let images = harness.images.lock().unwrap();
        assert_eq!((images[0].abs_line, images[0].cell_rows), (2, 1), "{cut}");
    }
}

#[test]
fn alternate_screen_keeps_the_last_pixels_of_a_tall_sixel_between_reads() {
    let mut pane = SyncGraphicsHarness::sized(20, 5, TermConfig::default(), true);
    // Five 17.5px rows report 88px. The raster reserves 200 rows but paints into row 202.
    pane.geometry.lock().unwrap().geometry = PtyGeometry::new(20, 5, 160, 88);
    pane.feed(b"\x1b[?1049h\x1bPq\"1;1;1;3520~\x1b\\");
    let mut pruner = ImageHistoryPruner::default();
    for (scroll, origin, visible) in [("4S", 200, true), ("S", 201, true), ("S", 202, false)] {
        pane.feed(format!("\x1b[{scroll}").as_bytes());
        assert_eq!(pane.term.lock().unwrap().grid().history_origin(), origin);
        assert_eq!(pruner.prune_if_changed(&pane.term, &pane.images), visible);
        if origin == 201 {
            resize_rows(&pane, PtyGeometry::new(20, 10, 160, 175), 17.5);
            assert!(pruner.prune_if_changed(&pane.term, &pane.images));
        }
    }
}

#[test]
fn shrinking_cells_cannot_restore_pixels_from_cleared_history() {
    for (enter, leave) in [("", ""), ("\x1b[?47h", "\x1b[?47l")] {
        let mut pane = SyncGraphicsHarness::sized(20, 8, TermConfig::default(), true);
        pane.geometry.lock().unwrap().geometry = PtyGeometry::from_cell_size(20, 8, 10, 20);
        pane.feed(format!("{enter}\x1bPq\"1;1;1;60~\x1b\\\x1b[3S\x1b[3J").as_bytes());
        assert_eq!(pane.term.lock().unwrap().grid().history_origin(), 3);
        ImageHistoryPruner::default().prune_if_changed(&pane.term, &pane.images);
        pane.feed(leave.as_bytes());
        pane.resize(20, 8, 0);
        pane.feed(enter.as_bytes());
        assert!(pane.images.lock().unwrap().is_empty());
    }
}

#[test]
fn resizing_after_history_eviction_preserves_only_the_visible_tail() {
    let mut pane = SyncGraphicsHarness::sized(20, 8, TermConfig::default(), true);
    pane.geometry.lock().unwrap().geometry = PtyGeometry::from_cell_size(20, 8, 10, 20);
    pane.feed(b"\x1bPq\"1;1;1;61~\x1b\\\x1b[3S\x1b[3J");
    pane.resize(20, 8, 0);
    let images = pane.images.lock().unwrap();
    let tail = &images[0];
    assert_eq!(tail.abs_line, 3);
    close(tail.display_rows, 0.1);
    close(tail.natural_pixel_rows(0.0, 0.0).1.into(), 1.0);
}

#[test]
fn moving_the_grid_keeps_only_the_uncleared_pixels() {
    let grid = PtyGeometry::new(20, 5, 160, 88);
    for (height, scroll, cell, start, expected) in [
        (88, "4S\x1b[3J", 17.5, 84.0, 0.0),
        (88, "4S\x1b[3J", 17.5, 88.0, 1.0),
        (89, "3S\x1b[3J", 17.5, 84.0, 1.0),
        (106, "2S\x1b[3J\x1b[S", 17.5, 84.0, 1.0),
        (141, "2S\x1b[3J\x1b[S", 17.5, 84.0, 1.0),
        (87, "3J\x1b[3S", 17.0, 88.0, 1.0),
        (88, "4S", 17.5, 88.0, 1.0),
    ] {
        let mut pane = SyncGraphicsHarness::sized(20, 5, TermConfig::default(), true);
        pane.geometry.lock().unwrap().geometry =
            PtyGeometry::new(20, 5, 160, (cell * 5.0_f32).round() as u16);
        pane.feed(format!("\x1bPq\"1;1;1;{height}~\x1b\\\x1b[{scroll}\x1b[H").as_bytes());
        ImageHistoryPruner::default().prune_if_changed(&pane.term, &pane.images);
        let view = {
            let term = pane.term.lock().unwrap();
            term.grid().history_origin() + term.grid().history_size() as u64
        };
        let mut old_grid = (start, cell);
        for next in [88.0, 84.0, 88.0] {
            super::resize_image_placements(
                &pane.term,
                &pane.images,
                &pane.inactive,
                old_grid,
                grid,
                grid,
                (next, 17.5),
            );
            old_grid = (next, 17.5);
            let images = pane.images.lock().unwrap();
            let remaining = images.first().map_or(0.0, |p| {
                let offset = -((view - p.abs_line) as f32) * 17.5;
                let (y, span) = p.natural_pixel_rows(next, offset);
                y + span - next
            });
            assert_eq!(
                remaining, expected,
                "{height}px {scroll:?} from {start} to {next}"
            );
        }
    }
}

#[test]
fn a_shorter_viewport_keeps_the_last_pixel_below_retained_history() {
    let mut pane = SyncGraphicsHarness::sized(20, 10, TermConfig::default(), true);
    pane.geometry.lock().unwrap().geometry = PtyGeometry::new(20, 10, 160, 175);
    pane.feed(b"\x1bPq\"1;1;1;141~\x1b\\\x1b[7S\x1b[3J\x1b[S\x1b[H");
    resize_rows(&pane, PtyGeometry::new(20, 8, 160, 140), 17.5);
    let term = pane.term.lock().unwrap();
    let view = term.grid().history_origin() + term.grid().history_size() as u64;
    let images = pane.images.lock().unwrap();
    let p = &images[0];
    let (y, height) = p.natural_pixel_rows(60.0, -((view - p.abs_line) as f32) * 17.5);
    assert_eq!(y + height, 61.0);
}

#[test]
fn history_eviction_uses_the_snapped_origin_of_a_margin_crop() {
    let mut pane = SyncGraphicsHarness::sized(20, 14, TermConfig::default(), true);
    pane.feed(b"\x1b[2;13r\x1b[2;1H\x1bPq\"1;1;1;100~\x1b\\\x1b[3S\x1b[r");
    let grid = PtyGeometry::new(20, 14, 200, 245);
    commit_local_geometry(&pane.term, &pane.geometry, grid, None);
    recompute_image_placements(&mut pane.images.lock().unwrap(), grid);
    pane.feed(b"\x1b[2S\x1b[3J");
    // The 30% margin crop falls on a pixel rounding boundary at row -1.
    let (y, height) = pane.images.lock().unwrap()[0].natural_pixel_rows(60.0, -17.5);
    super::resize_image_placements(
        &pane.term,
        &pane.images,
        &pane.inactive,
        (60.0, 17.5),
        grid,
        PtyGeometry::from_cell_size(20, 14, 10, 10),
        (60.0, 10.0),
    );
    let images = pane.images.lock().unwrap();
    assert_eq!(images[0].abs_line, 2);
    assert_eq!(
        images[0].natural_pixel_rows(0.0, 0.0).1.round(),
        (y + height - 60.0).round()
    );
}

#[test]
fn a_resize_between_read_and_pruning_keeps_visible_pixels() {
    let mut pane = SyncGraphicsHarness::sized(20, 10, TermConfig::default(), true);
    pane.geometry.lock().unwrap().geometry = PtyGeometry::new(20, 10, 160, 175);
    pane.feed(b"\x1b[?1049h\x1bPq\"1;1;1;1752~\x1b\\\x1b[8S\x1b[H");
    let observed = ImageHistoryPruner::key(&pane.term.lock().unwrap());
    assert_eq!(observed, (true, 100, 10));

    // Both grids have 17.5px cells. Only the five-row PTY rounds up.
    let resized = PtyGeometry::new(20, 5, 160, 88);
    commit_local_geometry(
        &pane.term,
        &pane.geometry,
        resized,
        Some(TermConfig::default()),
    );
    recompute_image_placements(&mut pane.images.lock().unwrap(), resized);
    let gate = Mutex::new(());
    let mut pruner = ImageHistoryPruner::default();
    assert!(pruner.prune_after_read(Some(observed), (&pane.term, &gate), &pane.images));
    assert_eq!(pane.images.lock().unwrap().len(), 1);
    pane.feed(b"\x1b[S");
    assert!(!pruner.prune_after_read(None, (&pane.term, &gate), &pane.images));
}

#[test]
fn history_keeps_the_visible_tail_of_a_one_axis_kitty_image() {
    let mut harness = SyncGraphicsHarness::new();
    harness.feed(b"\x1b[?1049h\x1b[1;3r\x1b_Ga=T,i=1,f=32,s=1,v=1,c=1,Y=5,C=1;AQIDBA==\x1b\\");
    let mut pruner = ImageHistoryPruner::default();
    harness.feed(b"\x1b[S");
    assert!(pruner.prune_if_changed(&harness.term, &harness.images));
    assert_eq!(harness.images.lock().unwrap()[0].cell_rows, 1);
    harness.feed(b"\x1b[S");
    assert!(!pruner.prune_if_changed(&harness.term, &harness.images));
}

#[test]
fn kitty_row_deletion_survives_pruning_between_reads() {
    for split in [false, true] {
        let mut harness = SyncGraphicsHarness::new();
        harness.feed(b"\x1b[?1049h\x1b_Ga=T,i=1,f=32,s=1,v=1,c=1,X=5,C=1;AQIDBA==\x1b\\");
        assert_eq!(harness.active_ids(), [1]);
        harness.feed(b"\x1b[S");
        if split {
            ImageHistoryPruner::default().prune_if_changed(&harness.term, &harness.images);
        }
        harness.feed(b"\x1b_Ga=d,d=Y,y=1\x1b\\\x1b_Ga=p,i=1,C=1\x1b\\");
        assert!(harness.active_ids().is_empty(), "split={split}");
    }
}

#[test]
fn kitty_visible_delete_reaches_the_last_painted_row() {
    for id in ["i=1,", ""] {
        let mut harness = SyncGraphicsHarness::new();
        harness.feed(
            format!(
                "\x1b[?1049h\x1b[1;3r\x1b_Ga=T,{id}f=32,s=1,v=1,c=1,Y=5,C=1;AQIDBA==\x1b\\\x1b[S"
            )
            .as_bytes(),
        );
        assert_eq!(harness.images.lock().unwrap().len(), 1);
        harness.feed(b"\x1b_Ga=d,d=a\x1b\\");
        assert!(harness.images.lock().unwrap().is_empty(), "{id:?}");
    }
}

#[test]
fn anonymous_kitty_images_match_cell_deletion_but_not_id_ranges() {
    let mut harness = SyncGraphicsHarness::new();
    harness.feed(b"\x1bPq~\x1b\\\x1b[H\x1b_Ga=T,f=32,s=1,v=1,C=1;AQIDBA==\x1b\\");
    harness.feed(b"\x1b_Ga=d,d=R,x=0,y=1\x1b\\");
    assert_eq!(harness.images.lock().unwrap().len(), 2);
    harness.feed(b"\x1b_Ga=d,d=P,x=1,y=1\x1b\\");
    let images = harness.images.lock().unwrap();
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].img.height, 6);
}

#[test]
fn resized_natural_crop_uses_its_last_painted_row_for_deletion() {
    for (height, survives) in [(70, true), (71, false)] {
        let mut harness = SyncGraphicsHarness::new();
        let original = PtyGeometry::new(8, 4, 80, 120);
        commit_local_geometry(&harness.term, &harness.geometry, original, None);
        let pixels = "AAAA".repeat(10 * height);
        harness.feed(
            format!("\x1b[2;4r\x1b[2;1H\x1b_Ga=T,i=1,f=24,s=10,v={height},C=1;{pixels}\x1b\\")
                .as_bytes(),
        );
        harness.feed(b"\x1b[2S");
        let resized = PtyGeometry::new(8, 4, 80, 40);
        commit_local_geometry(&harness.term, &harness.geometry, resized, None);
        recompute_image_placements(&mut harness.images.lock().unwrap(), resized);
        assert_eq!(harness.active_ids(), [1]);
        harness.feed(b"\x1b_Ga=d,d=y,y=3\x1b\\");
        assert_eq!(!harness.active_ids().is_empty(), survives, "{height}px");
    }
}

#[test]
fn bottom_crop_excludes_the_next_row_from_kitty_deletion() {
    let mut harness = SyncGraphicsHarness::sized(8, 5, TermConfig::default(), true);
    harness.feed(b"\x1b[2;4r\x1b[2;1H\x1b_Ga=T,i=1,f=32,s=1,v=1,c=1,r=2,Y=3,C=1;AQIDBA==\x1b\\");
    harness.feed(b"\x1b[2T\x1b_Ga=d,d=y,y=5\x1b\\");
    assert_eq!(harness.active_ids(), [1]);
    harness.feed(b"\x1b_Ga=d,d=y,y=4\x1b\\");
    assert!(harness.active_ids().is_empty());
}

#[test]
fn kitty_reserves_rows_inside_scrolling_margins() {
    for margins in ["\x1b[2;4r", "\x1b[2;4r\x1b[?69h\x1b[1;6s"] {
        for synchronized in [false, true] {
            let mut harness = SyncGraphicsHarness::new();
            if synchronized {
                harness.feed(b"\x1b[?2026h");
            }
            harness.feed(format!("{margins}\x1b[4;1HX").as_bytes());
            harness.feed(&kitty_image(1, 1, 1, 3));
            if synchronized {
                harness.feed(b"\x1b[?2026l");
            }
            let term = harness.term.lock().unwrap();
            assert_eq!(term.grid()[Point::new(Line(1), Column(0))].c, 'X');
            assert_eq!(harness.images.lock().unwrap()[0].abs_line, 1);
        }
    }
}

#[test]
fn oversized_kitty_images_stop_at_the_top_margin() {
    for (region, start, target, history) in [
        ("1;3", 3, 0, 2),
        ("2;4", 4, 1, 0),
        ("2;3", 1, 0, 0),
        ("1;3", 4, 3, 0),
    ] {
        let mut harness = SyncGraphicsHarness::new();
        harness.feed(format!("\x1b[{region}r\x1b[2;1HT\x1b[{start};1HX").as_bytes());
        harness.feed(&kitty_image(1, 1, 1, 4));
        let term = harness.term.lock().unwrap();
        assert_eq!(term.grid().history_size(), history, "{region} {start}");
        assert_eq!(term.grid()[Point::new(Line(target), Column(0))].c, 'X');
        if start == 1 {
            assert_eq!(term.grid()[Point::new(Line(1), Column(0))].c, 'T');
        }
        let anchor = harness.images.lock().unwrap()[0].abs_line;
        assert_eq!(anchor, history as u64 + target as u64);
    }
}

#[test]
fn successive_kitty_images_scroll_with_their_rows() {
    for mode in [b"\x1b[?69l", b"\x1b[?69h"] {
        for synchronized in [false, true] {
            let mut harness = SyncGraphicsHarness::new();
            harness.feed(mode);
            if synchronized {
                harness.feed(b"\x1b[?2026h");
            }
            harness.feed(&kitty_image(1, 1, 1, 3));
            harness.feed(b"\r\n");
            harness.feed(&kitty_image(2, 1, 1, 3));
            harness.feed(b"X\r\n");
            if synchronized {
                harness.feed(b"\x1b[?2026l");
            }
            let term = harness.term.lock().unwrap();
            assert_eq!(term.grid().history_size(), 3);
            assert_eq!(term.grid()[Point::new(Line(2), Column(1))].c, 'X');
            let images = harness.images.lock().unwrap();
            assert_eq!((images[0].abs_line, images[1].abs_line), (0, 3));
        }
    }
}

/// A placement asking for billions of rows or columns moves the cursor to
/// the same cell inside a synchronized update as outside one: the grid's
/// last row and column, not a row its line arithmetic wrapped to.
#[test]
fn kitty_cursor_movement_is_bounded_in_both_placement_paths() {
    for (columns, rows) in [(1, u32::MAX), (1, 1 << 31), (u32::MAX, u32::MAX)] {
        let mut cursors = Vec::new();
        for synchronized in [false, true] {
            let mut harness = SyncGraphicsHarness::new();
            harness.feed(b"\x1b[2;1H");
            if synchronized {
                harness.feed(b"\x1b[?2026h");
            }
            harness.feed(&kitty_image(1, 1, columns, rows));
            if synchronized {
                harness.feed(b"\x1b[?2026l");
            }
            let term = harness.term.lock().unwrap();
            cursors.push(term.grid().cursor.point);
            assert_eq!(term.grid().history_size(), 1);
        }
        assert_eq!(cursors[0], cursors[1], "c={columns}, r={rows}");
        assert_eq!(cursors[1].line, Line(3), "c={columns}, r={rows}");
    }
}

#[test]
fn count_pressure_evicts_oldest_unplaced_root_before_displayed_images() {
    let mut harness = SyncGraphicsHarness::new();
    let cap = u32::try_from(kettle_vt::GraphicsLimits::default().placements).unwrap();
    for id in 1..=cap {
        harness.feed(format!("\x1b_Ga=t,i={id},f=32,s=1,v=1;AQID/w==\x1b\\").as_bytes());
    }
    harness.feed(b"\x1b_Ga=p,i=1,p=1,c=1,r=1,C=1\x1b\\");
    assert_eq!(harness.images.lock().unwrap().len(), 1);
    harness.feed(
        format!(
            "\x1b_Ga=T,i={},p=2,f=32,s=1,v=1,c=1,r=1,C=1;BQYH/w==\x1b\\",
            cap + 1
        )
        .as_bytes(),
    );
    {
        let placements = harness.images.lock().unwrap();
        assert_eq!(placements.len(), 2);
        assert_eq!(placements[0].id, Some(1));
        assert_eq!(placements[1].id, Some(cap + 1));
        assert_eq!(placements[1].img.rgba.as_slice(), &[5, 6, 7, 255]);
    }
    harness.feed(b"\x1b_Ga=p,i=2,p=3,c=1,r=1,C=1\x1b\\");
    assert_eq!(
        harness.images.lock().unwrap().len(),
        2,
        "oldest unplaced root was evicted"
    );
    harness.feed(b"\x1b_Ga=p,i=3,p=4,c=1,r=1,C=1\x1b\\");
    assert_eq!(
        harness.images.lock().unwrap().len(),
        3,
        "younger unplaced root remains addressable"
    );
}

#[test]
fn active_count_pressure_preserves_same_id_on_the_inactive_screen() {
    for synchronized in [false, true] {
        let mut harness = SyncGraphicsHarness::new();
        harness.feed(b"\x1b_Ga=t,i=1,f=32,s=1,v=1;CQgH/w==\x1b\\\x1b[?47h");
        let cap = u32::try_from(kettle_vt::GraphicsLimits::default().placements).unwrap();
        for id in 1..=cap {
            harness.feed(format!("\x1b_Ga=t,i={id},f=32,s=1,v=1;AQID/w==\x1b\\").as_bytes());
        }
        harness.feed(b"\x1b_Ga=p,i=1,p=1,c=1,r=1,C=1\x1b\\");
        if synchronized {
            harness.feed(b"\x1b[?2026h");
        }
        harness.feed(
            format!(
                "\x1b_Ga=T,i={},p=2,f=32,s=1,v=1,c=1,r=1,C=1;BQYH/w==\x1b\\",
                cap + 1
            )
            .as_bytes(),
        );
        if synchronized {
            harness.feed(b"\x1b[?2026l");
        }
        assert_eq!(harness.active_ids(), [1, cap + 1]);
        harness.feed(b"\x1b[?47l\x1b_Ga=p,i=1,p=3,c=1,r=1,C=1\x1b\\");
        let placements = harness.images.lock().unwrap();
        assert_eq!(
            placements.len(),
            1,
            "active slots cannot be reclaimed from the other screen"
        );
        assert_eq!(placements[0].id, Some(1));
        assert_eq!(placements[0].img.rgba.as_slice(), &[9, 8, 7, 255]);
    }
}

#[test]
fn count_eviction_keeps_a_retired_snapshot_alive_without_hiding_the_new_id() {
    for synchronized in [false, true] {
        let mut harness = SyncGraphicsHarness::new();
        let cap = u32::try_from(kettle_vt::GraphicsLimits::default().placements).unwrap();
        for id in 1..=cap {
            harness.feed(
                format!("\x1b_Ga=T,i={id},p=1,f=32,s=1,v=1,c=1,r=1,C=1;AQID/w==\x1b\\").as_bytes(),
            );
        }
        let snapshot = harness.images.lock().unwrap()[0].img.clone();
        let retired = Arc::downgrade(&snapshot.rgba);
        if synchronized {
            harness.feed(b"\x1b[?2026h");
        }
        harness.feed(
            format!(
                "\x1b_Ga=T,i={},p=2,f=32,s=1,v=1,c=1,r=1,C=1;BQYH/w==\x1b\\",
                cap + 1
            )
            .as_bytes(),
        );
        if synchronized {
            harness.feed(b"\x1b[?2026l");
        }
        assert_eq!(harness.active_ids(), (2..=cap + 1).collect::<Vec<_>>());
        assert_eq!(snapshot.rgba.as_slice(), &[1, 2, 3, 255]);
        assert!(retired.upgrade().is_some());
        drop(snapshot);
        assert!(retired.upgrade().is_none());
    }
}

#[test]
fn quota_eviction_releases_visible_virtual_relative_and_animation_owners() {
    for synchronized in [false, true] {
        let mut harness = SyncGraphicsHarness::new();
        let cap = u32::try_from(kettle_vt::GraphicsLimits::default().placements).unwrap();
        for id in 1..=cap {
            harness.feed(
                format!("\x1b_Ga=T,i={id},p=1,f=32,s=1,v=1,c=1,r=1,C=1;AQID/w==\x1b\\").as_bytes(),
            );
        }
        harness.feed(b"\x1b_Ga=p,i=1,p=2,U=1,c=1,r=1\x1b\\\x1b_Ga=p,i=1,p=3,P=1,Q=1,c=1,r=1\x1b\\\x1b_Ga=f,i=1,f=32,s=1,v=1,z=37;CQgH/w==\x1b\\");
        let root = Arc::downgrade(&harness.images.lock().unwrap()[0].img.rgba);
        let frame = Arc::downgrade(&harness.anims.lock().unwrap()[&1].imgs[1].rgba);
        assert_eq!(harness.images.lock().unwrap().len(), cap as usize);
        assert!(harness.virtuals.lock().unwrap().contains_key(&(1, 2)));
        assert!(harness.relatives.lock().unwrap().contains_key(&(1, 3)));
        if synchronized {
            harness.feed(b"\x1b[?2026h");
        }
        harness.feed(
            format!(
                "\x1b_Ga=T,i={},p=4,f=32,s=1,v=1,c=1,r=1,C=1;BQYH/w==\x1b\\",
                cap + 1
            )
            .as_bytes(),
        );
        if synchronized {
            harness.feed(b"\x1b[?2026l");
        }
        assert_eq!(harness.active_ids(), (2..=cap + 1).collect::<Vec<_>>());
        assert!(harness.virtuals.lock().unwrap().is_empty());
        assert!(harness.relatives.lock().unwrap().is_empty());
        assert!(!harness.anims.lock().unwrap().contains_key(&1));
        assert!(root.upgrade().is_none());
        assert!(frame.upgrade().is_none());
        assert_eq!(
            harness
                .images
                .lock()
                .unwrap()
                .last()
                .unwrap()
                .img
                .rgba
                .as_slice(),
            &[5, 6, 7, 255]
        );
    }
}

#[cfg(unix)]
#[test]
fn quota_eviction_retains_new_ids_through_a_real_pty() {
    use super::Terminal;
    use alacritty_terminal::vte::ansi::CursorShape;
    use std::time::Duration;

    for synchronized in [false, true] {
        let cap = u32::try_from(kettle_vt::GraphicsLimits::default().placements).unwrap();
        let mut wire = String::new();
        for id in 1..=cap {
            wire.push_str(&format!("\x1b_Ga=t,i={id},f=32,s=1,v=1;AQID/w==\x1b\\"));
        }
        // Fill before the synchronized frame: its existing journal has
        // 256 entries, so only the pressure/placement operations belong in it.
        if synchronized {
            wire.push_str("\x1b[?2026h");
        }
        wire.push_str("\x1b_Ga=p,i=1,p=1,c=1,r=1,C=1\x1b\\");
        wire.push_str(&format!(
            "\x1b_Ga=T,i={},p=2,f=32,s=1,v=1,c=1,r=1,C=1;BQYH/w==\x1b\\",
            cap + 1
        ));
        wire.push_str("\x1b_Ga=p,i=2,p=3,c=1,r=1,C=1\x1b\\\x1b_Ga=p,i=3,p=4,c=1,r=1,C=1\x1b\\");
        if synchronized {
            wire.push_str("\x1b[?2026l");
        }
        wire.push_str("\x1b[5;1HQUOTA_PLACEMENTS_READY");
        let escaped = wire.replace('\\', "\\\\").replace('\x1b', "\\033");
        let script = format!("printf '{escaped}'; read finish");
        let (tx, _rx) = crossbeam_channel::unbounded();
        let terminal = Terminal::new(
            &["/bin/sh".into(), "-c".into(), script],
            None,
            1000,
            80,
            24,
            8,
            16,
            false,
            CursorShape::Block,
            None,
            tx,
            Arc::new(|| {}),
        )
        .expect("native Kitty quota PTY");
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            if terminal.term.lock().is_ok_and(|term| {
                super::screen_text_of(&term, 0)
                    .text
                    .contains("QUOTA_PLACEMENTS_READY")
            }) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "quota result did not reach the terminal"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let actual: Vec<_> = terminal
            .images
            .lock()
            .unwrap()
            .iter()
            .map(|p| (p.id, p.placement_id, p.img.rgba.as_slice().to_vec()))
            .collect();
        assert_eq!(
            actual,
            [
                (Some(1), 1, vec![1, 2, 3, 255]),
                (Some(cap + 1), 2, vec![5, 6, 7, 255]),
                (Some(3), 4, vec![1, 2, 3, 255]),
            ],
            "synchronized={synchronized}"
        );
        terminal.write(b"continue\n");
    }
}

#[test]
fn chunked_retransmission_releases_all_active_placement_and_animation_owners_when_it_completes() {
    for synchronized in [false, true] {
        let mut harness = SyncGraphicsHarness::new();
        harness.feed(b"\x1b_Ga=T,i=24,p=1,f=32,s=1,v=1,c=2,r=2;AQID/w==\x1b\\");
        harness.feed(b"\x1b_Ga=p,i=24,p=2,U=1,c=2,r=2\x1b\\");
        harness.feed(b"\x1b_Ga=p,i=24,p=3,P=24,Q=1,H=1,V=1\x1b\\");
        harness.feed(b"\x1b_Ga=f,i=24,f=32,s=1,v=1,z=37;AQID/w==\x1b\\");
        let root = Arc::downgrade(&harness.images.lock().unwrap()[0].img.rgba);
        let frame = Arc::downgrade(&harness.anims.lock().unwrap()[&24].imgs[1].rgba);
        // The first chunk retires nothing: the replacement has not decoded.
        harness.feed(b"\x1b_Ga=t,i=24,f=32,s=1,v=1,m=1;BQYH\x1b\\");
        assert_eq!(harness.images.lock().unwrap().len(), 1);
        assert_eq!(harness.virtuals.lock().unwrap().len(), 1);
        assert_eq!(harness.relatives.lock().unwrap().len(), 1);
        assert!(harness.anims.lock().unwrap().contains_key(&24));
        assert!(root.upgrade().is_some());
        assert!(frame.upgrade().is_some());
        if synchronized {
            harness.feed(b"\x1b[?2026h");
        }
        harness.feed(b"\x1b_Gm=0;/w==\x1b\\");
        if synchronized {
            harness.feed(b"\x1b[?2026l");
        }
        assert!(harness.images.lock().unwrap().is_empty());
        assert!(harness.virtuals.lock().unwrap().is_empty());
        assert!(harness.relatives.lock().unwrap().is_empty());
        assert!(harness.anims.lock().unwrap().is_empty());
        assert!(root.upgrade().is_none());
        assert!(frame.upgrade().is_none());
        harness.feed(b"\x1b_Ga=p,i=24,p=4,c=1,r=1\x1b\\");
        assert_eq!(
            harness.images.lock().unwrap()[0].img.rgba.as_slice(),
            &[5, 6, 7, 255]
        );
        assert!(harness.virtuals.lock().unwrap().is_empty());
        assert!(harness.relatives.lock().unwrap().is_empty());
        assert!(harness.anims.lock().unwrap().is_empty());
    }
}

#[test]
fn relative_q_spatial_deletion_uses_the_selected_parent_placement() {
    for synchronized in [false, true] {
        let mut harness = SyncGraphicsHarness::new();
        harness.feed(b"\x1b_Ga=t,i=51,f=32,s=1,v=1;AQID/w==\x1b\\\x1b[1;1H\x1b_Ga=p,i=51,p=1,c=1,r=1,C=1\x1b\\\x1b[3;4H\x1b_Ga=p,i=51,p=2,c=1,r=1,C=1\x1b\\\x1b_Ga=t,i=52,f=32,s=1,v=1;CQgH/w==\x1b\\\x1b_Ga=p,i=52,p=5,P=51,Q=2,H=1,V=0,c=1,r=1\x1b\\");
        assert!(harness.relatives.lock().unwrap().contains_key(&(52, 5)));
        if synchronized {
            harness.feed(b"\x1b[?2026h");
        }
        harness.feed(b"\x1b_Ga=d,d=p,x=5,y=3\x1b\\");
        if synchronized {
            harness.feed(b"\x1b[?2026l");
        }
        assert!(
            harness.relatives.lock().unwrap().is_empty(),
            "synchronized={synchronized}"
        );
        assert_eq!(harness.images.lock().unwrap().len(), 2);
    }
}

#[test]
fn zero_image_number_retransmission_retires_pixels_and_animation() {
    for synchronized in [false, true] {
        let mut harness = SyncGraphicsHarness::new();
        harness.feed(b"\x1b_Ga=T,i=7,p=1,f=32,s=1,v=1,C=1;AQID/w==\x1b\\");
        harness.feed(b"\x1b_Ga=f,i=7,f=32,s=1,v=1;CQgH/w==\x1b\\");
        harness.feed(b"\x1b_Ga=a,i=7,s=3\x1b\\");
        let old = Arc::downgrade(&harness.images.lock().unwrap()[0].img.rgba);
        assert!(harness.anims.lock().unwrap().contains_key(&7));
        if synchronized {
            harness.feed(b"\x1b[?2026h");
        }
        harness.feed(b"\x1b_Ga=t,i=7,I=0,f=32,s=1,v=1;BQYH/w==\x1b\\");
        if synchronized {
            harness.feed(b"\x1b[?2026l");
        }
        assert!(harness.active_ids().is_empty());
        assert!(!harness.anims.lock().unwrap().contains_key(&7));
        assert!(old.upgrade().is_none());
        harness.feed(b"\x1b_Ga=p,i=7,p=2,C=1\x1b\\");
        assert_eq!(harness.active_ids(), [7]);
        assert_eq!(
            harness.images.lock().unwrap()[0].img.rgba.as_slice(),
            &[5, 6, 7, 255]
        );
    }
}

#[test]
fn retransmission_keeps_same_numeric_id_on_the_other_screen() {
    let mut harness = SyncGraphicsHarness::new();
    harness.feed(b"\x1b_Ga=T,i=25,p=1,f=32,s=1,v=1;AQID/w==\x1b\\");
    let primary = Arc::downgrade(&harness.images.lock().unwrap()[0].img.rgba);
    harness.feed(b"\x1b[?47h\x1b_Ga=T,i=25,p=1,f=32,s=1,v=1;CQgH/w==\x1b\\");
    let alternate = Arc::downgrade(&harness.images.lock().unwrap()[0].img.rgba);
    harness.feed(b"\x1b[?47l\x1b_Ga=t,i=25,f=32,s=1,v=1,m=1;BQYH\x1b\\");
    assert!(primary.upgrade().is_some());
    assert!(alternate.upgrade().is_some());
    harness.feed(b"\x1b[?47h");
    assert_eq!(
        harness.images.lock().unwrap()[0].img.rgba.as_slice(),
        &[9, 8, 7, 255]
    );
    harness.feed(b"\x1b[?47l\x1b_Gm=0;/w==\x1b\\");
    assert!(harness.images.lock().unwrap().is_empty());
    assert!(primary.upgrade().is_none());
    assert!(alternate.upgrade().is_some());
    harness.feed(b"\x1b_Ga=p,i=25,p=2\x1b\\");
    assert_eq!(
        harness.images.lock().unwrap()[0].img.rgba.as_slice(),
        &[5, 6, 7, 255]
    );
    assert!(alternate.upgrade().is_some());
}

#[test]
fn retransmission_invalidates_relative_children_without_deleting_independent_placements() {
    let mut harness = SyncGraphicsHarness::new();
    harness.feed(b"\x1b_Ga=T,i=31,p=1,f=32,s=1,v=1;AQID/w==\x1b\\");
    harness.feed(b"\x1b_Ga=t,i=32,f=32,s=1,v=1;CQgH/w==\x1b\\");
    harness.feed(b"\x1b_Ga=p,i=32,p=2,P=31,Q=1,H=1,V=1\x1b\\");
    harness.feed(b"\x1b_Ga=p,i=32,p=3\x1b\\");
    let parent = Arc::downgrade(&harness.images.lock().unwrap()[0].img.rgba);
    let child = Arc::downgrade(&harness.relatives.lock().unwrap()[&(32, 2)].img.rgba);
    harness.feed(b"\x1b_Ga=t,i=31,f=32,s=1,v=1,m=1;BQYH\x1b\\");
    assert_eq!(harness.images.lock().unwrap().len(), 2);
    assert!(parent.upgrade().is_some());
    harness.feed(b"\x1b_Gm=0;/w==\x1b\\");
    assert_eq!(harness.images.lock().unwrap().len(), 1);
    assert_eq!(harness.images.lock().unwrap()[0].id, Some(32));
    assert!(harness.relatives.lock().unwrap().is_empty());
    assert!(parent.upgrade().is_none());
    assert!(child.upgrade().is_some());
    harness.feed(b"\x1b_Ga=p,i=32,p=4\x1b\\");
    assert_eq!(
        harness.images.lock().unwrap()[0].img.rgba.as_slice(),
        &[9, 8, 7, 255]
    );
}

#[test]
fn frame_composition_offsets_refresh_all_placement_kinds() {
    for synchronized in [false, true] {
        let mut harness = SyncGraphicsHarness::new();
        harness.feed(b"\x1b_Ga=T,i=1,p=1,f=32,s=2,v=2,c=2,r=2;/wAA//8AAP//AAD//wAA/w==\x1b\\");
        harness.feed(b"\x1b_Ga=p,i=1,p=2,U=1,c=2,r=2\x1b\\");
        harness.feed(b"\x1b_Ga=p,i=1,p=3,P=1,Q=1,H=1,V=1\x1b\\");
        harness.feed(b"\x1b_Ga=f,i=1,f=32,s=2,v=2;AAD//wD/AP///wD/gACA/w==\x1b\\");
        if synchronized {
            harness.feed(b"\x1b[?2026h");
        }
        harness.feed(b"\x1b_Ga=c,i=1,r=2,c=1,w=1,h=1,X=1,Y=1,x=0,y=0,C=1\x1b\\");
        if synchronized {
            harness.feed(b"\x1b[?2026l");
        }
        let expected = [
            128, 0, 128, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255,
        ];
        assert_eq!(
            harness.images.lock().unwrap()[0].img.rgba.as_slice(),
            expected
        );
        assert_eq!(
            harness.virtuals.lock().unwrap()[&(1, 2)]
                .img
                .rgba
                .as_slice(),
            expected
        );
        assert_eq!(
            harness.relatives.lock().unwrap()[&(1, 3)]
                .img
                .rgba
                .as_slice(),
            expected
        );
    }
}

#[test]
fn root_frame_edit_refreshes_all_existing_placement_kinds() {
    assert_root_frame_edit_refreshes_all_existing_placement_kinds(false);
}

#[test]
fn synchronized_root_frame_edit_refreshes_all_existing_placement_kinds() {
    assert_root_frame_edit_refreshes_all_existing_placement_kinds(true);
}

fn assert_root_frame_edit_refreshes_all_existing_placement_kinds(synchronized: bool) {
    let mut harness = SyncGraphicsHarness::new();
    harness.feed(b"\x1b_Ga=T,i=1,p=1,f=32,s=1,v=1,c=2,r=2;AQID/w==\x1b\\");
    harness.feed(b"\x1b_Ga=p,i=1,p=2,U=1,c=2,r=2\x1b\\");
    harness.feed(b"\x1b_Ga=p,i=1,p=3,P=1,Q=1,H=1,V=1\x1b\\");
    let (old_pixels, old_geometry) = {
        let placements = harness.images.lock().unwrap();
        assert_eq!(placements.len(), 1);
        let p = &placements[0];
        (
            Arc::downgrade(&p.img.rgba),
            (p.abs_line, p.col, p.display_cols, p.display_rows),
        )
    };
    assert_eq!(harness.virtuals.lock().unwrap().len(), 1);
    assert_eq!(harness.relatives.lock().unwrap().len(), 1);
    if synchronized {
        harness.feed(b"\x1b[?2026h");
    }
    harness.feed(b"\x1b_Ga=f,i=1,r=1,X=1,f=32,s=1,v=1;BQYH/w==\x1b\\");
    if synchronized {
        harness.feed(b"\x1b[?2026l");
    }
    let placements = harness.images.lock().unwrap();
    let p = &placements[0];
    assert_eq!(p.img.rgba.as_slice(), &[5, 6, 7, 255]);
    assert_eq!(
        (p.abs_line, p.col, p.display_cols, p.display_rows),
        old_geometry
    );
    assert_eq!(
        harness.virtuals.lock().unwrap()[&(1, 2)]
            .img
            .rgba
            .as_slice(),
        &[5, 6, 7, 255]
    );
    assert_eq!(
        harness.relatives.lock().unwrap()[&(1, 3)]
            .img
            .rgba
            .as_slice(),
        &[5, 6, 7, 255]
    );
    assert!(harness.anims.lock().unwrap().is_empty());
    assert!(old_pixels.upgrade().is_none());
}

#[test]
fn root_frame_edit_preserves_other_screen_with_the_same_image_id() {
    for synchronized in [false, true] {
        let mut harness = SyncGraphicsHarness::new();
        harness.feed(b"\x1b_Ga=T,i=1,p=1,f=32,s=1,v=1;AQID/w==\x1b\\");
        let primary = harness.images.lock().unwrap()[0].img.rgba.clone();
        harness.feed(b"\x1b[?47h");
        harness.feed(b"\x1b_Ga=T,i=1,p=1,f=32,s=1,v=1;CAkK/w==\x1b\\");
        if synchronized {
            harness.feed(b"\x1b[?2026h");
        }
        harness.feed(b"\x1b_Ga=f,i=1,r=1,X=1,f=32,s=1,v=1;BQYH/w==\x1b\\");
        if synchronized {
            harness.feed(b"\x1b[?2026l");
        }
        assert_eq!(
            harness.images.lock().unwrap()[0].img.rgba.as_slice(),
            &[5, 6, 7, 255]
        );
        assert_eq!(
            harness.inactive.lock().unwrap().placements[0]
                .img
                .rgba
                .as_slice(),
            &[1, 2, 3, 255]
        );
        harness.feed(b"\x1b[?47l");
        assert!(Arc::ptr_eq(
            &harness.images.lock().unwrap()[0].img.rgba,
            &primary
        ));
        harness.feed(b"\x1b[?47h");
        assert_eq!(
            harness.images.lock().unwrap()[0].img.rgba.as_slice(),
            &[5, 6, 7, 255]
        );
    }
}

#[test]
fn root_frame_edit_preserves_appended_frame_selection_and_playback_clock() {
    for synchronized in [false, true] {
        for running in [false, true] {
            let mut harness = SyncGraphicsHarness::new();
            harness.feed(b"\x1b_Ga=T,i=1,p=1,f=32,s=1,v=1;AQID/w==\x1b\\");
            harness.feed(b"\x1b_Ga=f,i=1,f=32,s=1,v=1,z=40;CAkK/w==\x1b\\");
            let control = if running {
                b"\x1b_Ga=a,i=1,c=2,s=3,v=5\x1b\\"
            } else {
                b"\x1b_Ga=a,i=1,c=2,s=1,v=5\x1b\\"
            };
            harness.feed(control);
            let (started, state, selected_pixels) = {
                let animations = harness.anims.lock().unwrap();
                let animation = &animations[&1];
                (
                    animation.started,
                    animation.state,
                    animation.imgs[1].rgba.clone(),
                )
            };
            if synchronized {
                harness.feed(b"\x1b[?2026h");
            }
            harness.feed(b"\x1b_Ga=f,i=1,r=1,X=1,f=32,s=1,v=1;BQYH/w==\x1b\\");
            if synchronized {
                harness.feed(b"\x1b[?2026l");
            }
            let animations = harness.anims.lock().unwrap();
            let animation = &animations[&1];
            assert_eq!(animation.started, started);
            assert_eq!(animation.state.current, state.current);
            assert_eq!(animation.state.running, state.running);
            assert_eq!(animation.state.loops, state.loops);
            assert_eq!(animation.imgs[0].rgba.as_slice(), &[5, 6, 7, 255]);
            assert!(Arc::ptr_eq(&animation.imgs[1].rgba, &selected_pixels));
            assert_eq!(
                kettle_vt::kitty::current_frame(&animation.gaps, &animation.state, 0),
                1
            );
            assert_eq!(
                harness.images.lock().unwrap()[0].img.rgba.as_slice(),
                &[5, 6, 7, 255]
            );
        }
    }
}

#[test]
fn physical_placement_eviction_cascades_before_parent_key_reuse() {
    for synchronized in [false, true] {
        let mut harness = SyncGraphicsHarness::new();
        harness.feed(b"\x1b_Ga=T,i=1,p=1,f=32,s=1,v=1,C=1;AQID/w==\x1b\\");
        harness.feed(b"\x1b_Ga=p,i=1,p=1000,P=1,Q=1,C=1\x1b\\");
        assert!(harness.relatives.lock().unwrap().contains_key(&(1, 1000)));
        let cap = kettle_vt::GraphicsLimits::default().placements as u32;
        for placement in 2..=cap + 1 {
            if synchronized {
                harness.feed(b"\x1b[?2026h");
            }
            harness.feed(format!("\x1b_Ga=p,i=1,p={placement},C=1\x1b\\").as_bytes());
            if synchronized {
                harness.feed(b"\x1b[?2026l");
            }
        }
        assert_eq!(harness.images.lock().unwrap().len(), cap as usize);
        assert!(
            harness.relatives.lock().unwrap().is_empty(),
            "physical placement pressure must cascade to relative children"
        );
        harness.feed(b"\x1b_Ga=p,i=1,p=1,C=1\x1b\\");
        assert!(
            harness.relatives.lock().unwrap().is_empty(),
            "reusing the parent key must not resurrect evicted children"
        );
    }
}

#[test]
fn relative_depth_admission_preserves_new_and_replaced_placements() {
    for synchronized in [false, true] {
        let mut harness = SyncGraphicsHarness::new();
        harness.feed(b"\x1b_Ga=T,i=1,p=1,q=2,f=24,s=1,v=1,C=1;AAAA\x1b\\");
        for placement in 2..=9 {
            harness.feed(
                format!(
                    "\x1b_Ga=p,i=1,p={placement},P=1,Q={},q=2\x1b\\",
                    placement - 1
                )
                .as_bytes(),
            );
        }
        assert_eq!(harness.relatives.lock().unwrap().len(), 8);
        harness.feed(b"\x1b_Ga=p,i=1,p=20,P=1,Q=1,q=2\x1b\\");
        for placement in [10, 20, 1] {
            if synchronized {
                harness.feed(b"\x1b[?2026h");
            }
            harness.feed(format!("\x1b_Ga=p,i=1,p={placement},P=1,Q=9\x1b\\").as_bytes());
            if synchronized {
                harness.feed(b"\x1b[?2026l");
            }
            let replies = ordinary_reply_bytes(&harness);
            assert_eq!(replies.len(), 1);
            assert!(
                replies[0].contains(";EINVAL:"),
                "over-depth placement accepted: {replies:?}"
            );
        }
        let relatives = harness.relatives.lock().unwrap();
        assert!(!relatives.contains_key(&(1, 10)));
        assert_eq!(relatives[&(1, 20)].parent_placement, 1);
        assert_eq!(harness.images.lock().unwrap()[0].placement_id, 1);
    }
}

#[test]
fn anonymous_relative_depth_admission_uses_its_own_parent() {
    for synchronized in [false, true] {
        let mut harness = SyncGraphicsHarness::new();
        harness.feed(b"\x1b_Ga=T,i=1,p=1,q=2,f=24,s=1,v=1,C=1;AAAA\x1b\\");
        for placement in 2..=9 {
            harness.feed(
                format!(
                    "\x1b_Ga=p,i=1,p={placement},P=1,Q={},q=2\x1b\\",
                    placement - 1
                )
                .as_bytes(),
            );
        }
        for parent in [9, 8] {
            if synchronized {
                harness.feed(b"\x1b[?2026h");
            }
            harness.feed(format!("\x1b_Ga=p,i=1,p=0,P=1,Q={parent}\x1b\\").as_bytes());
            if synchronized {
                harness.feed(b"\x1b[?2026l");
            }
            let replies = ordinary_reply_bytes(&harness);
            assert_eq!(replies.len(), 1);
            if parent == 9 {
                assert!(
                    replies[0].contains(";EINVAL:"),
                    "anonymous ninth link accepted: {replies:?}"
                );
                assert!(!harness.relatives.lock().unwrap().contains_key(&(1, 0)));
            } else {
                assert!(
                    replies[0].contains(";OK"),
                    "anonymous eighth link rejected: {replies:?}"
                );
                assert_eq!(
                    harness.relatives.lock().unwrap()[&(1, 0)].parent_placement,
                    8
                );
            }
        }
    }
}

#[test]
fn relative_replacement_preserves_anonymous_descendant_depth() {
    let mut harness = SyncGraphicsHarness::new();
    harness.feed(b"\x1b_Ga=T,i=1,p=1,q=2,f=24,s=1,v=1,C=1;AAAA\x1b\\");
    for placement in 2..=8 {
        harness.feed(
            format!(
                "\x1b_Ga=p,i=1,p={placement},P=1,Q={},q=2\x1b\\",
                placement - 1
            )
            .as_bytes(),
        );
    }
    harness.feed(b"\x1b_Ga=p,i=1,p=0,P=1,Q=8,q=2\x1b\\");
    assert!(harness.relatives.lock().unwrap().contains_key(&(1, 0)));
    harness.feed(b"\x1b_Ga=p,i=1,p=20,P=1,Q=1,q=2\x1b\\");
    harness.feed(b"\x1b_Ga=p,i=1,p=2,P=1,Q=20\x1b\\");
    let replies = ordinary_reply_bytes(&harness);
    assert!(
        replies[0].contains(";EINVAL:"),
        "replacement made an anonymous descendant too deep: {replies:?}"
    );
    let relatives = harness.relatives.lock().unwrap();
    assert_eq!(relatives[&(1, 2)].parent_placement, 1);
    assert_eq!(relatives[&(1, 0)].parent_placement, 8);
}

#[test]
fn deleting_anonymous_physical_keeps_surviving_anonymous_relative_in_extractor() {
    let mut harness = SyncGraphicsHarness::new();
    harness.feed(b"\x1b[1;1H\x1b_Ga=T,i=1,p=1,q=2,f=24,s=1,v=1,c=1,r=1,C=1;AAAA\x1b\\");
    for placement in 2..=8 {
        let cmd = format!(
            "\x1b_Ga=p,i=1,p={placement},P=1,Q={},q=2\x1b\\",
            placement - 1
        );
        harness.feed(cmd.as_bytes());
    }
    harness.feed(b"\x1b[3;1H\x1b_Ga=p,i=1,p=0,q=2,c=1,r=1,C=1\x1b\\");
    harness.feed(b"\x1b_Ga=p,i=1,p=0,P=1,Q=8,q=2\x1b\\");
    harness.feed(b"\x1b_Ga=d,d=y,y=3,q=2\x1b\\");
    assert_eq!(harness.images.lock().unwrap().len(), 1);
    assert!(harness.relatives.lock().unwrap().contains_key(&(1, 0)));
    harness.feed(b"\x1b_Ga=p,i=1,p=20,P=1,Q=1,q=2\x1b\\\x1b_Ga=p,i=1,p=2,P=1,Q=20\x1b\\");
    let replies = ordinary_reply_bytes(&harness);
    assert!(
        replies.len() == 1 && replies[0].contains(";EINVAL:"),
        "{replies:?}"
    );
}

#[test]
fn relative_depth_replacement_preserves_descendant_visibility() {
    let mut harness = SyncGraphicsHarness::new();
    harness.feed(b"\x1b_Ga=T,i=1,p=1,q=2,f=24,s=1,v=1,C=1;AAAA\x1b\\");
    for placement in 2..=9 {
        harness.feed(
            format!(
                "\x1b_Ga=p,i=1,p={placement},P=1,Q={},q=2\x1b\\",
                placement - 1
            )
            .as_bytes(),
        );
    }
    harness.feed(b"\x1b_Ga=p,i=1,p=20,P=1,Q=1,q=2\x1b\\");
    harness.feed(b"\x1b_Ga=p,i=1,p=2,P=1,Q=20\x1b\\");
    let replies = ordinary_reply_bytes(&harness);
    assert!(
        replies[0].contains(";EINVAL:"),
        "replacement made a descendant too deep: {replies:?}"
    );
    assert_eq!(
        harness.relatives.lock().unwrap()[&(1, 2)].parent_placement,
        1
    );
}

#[test]
fn terminal_delete_cascades_through_the_full_relative_budget() {
    let mut harness = SyncGraphicsHarness::new();
    harness.feed(&kitty_image(1, 1, 1, 1));
    let cap = kettle_vt::GraphicsLimits::default().placements as u32;
    for placement in 2..=cap + 1 {
        let parent = if (placement - 2) % 8 == 0 {
            1
        } else {
            placement - 1
        };
        harness.feed(format!("\x1b_Ga=p,i=1,p={placement},P=1,Q={parent}\x1b\\").as_bytes());
    }
    assert_eq!(harness.relatives.lock().unwrap().len(), cap as usize);

    harness.feed(b"\x1b_Ga=d,d=i,i=1,p=1\x1b\\");

    assert!(harness.relatives.lock().unwrap().is_empty());
}

fn placement_at(id: u32, abs_line: u64, rows: usize) -> Placement {
    let mut placement = placement(id);
    placement.abs_line = abs_line;
    placement.cell_rows = rows;
    placement.display_rows = rows as f64;
    placement
}

fn close(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-6, "{actual} != {expected}");
}

#[test]
fn plain_scroll_and_resize_share_one_graphics_order() {
    let (tx, _rx) = crossbeam_channel::unbounded();
    let proxy = EventProxy::new(tx, Arc::new(|| {}));
    let term: SharedTerm = Arc::new(Mutex::new(Term::new(
        TermConfig::default(),
        &TermSize {
            columns: 8,
            screen_lines: 4,
        },
        proxy.clone(),
    )));
    let mut processor = Processor::new();
    {
        let mut term = term.lock().unwrap();
        processor.advance(&mut *term, b"\x1b[4;1H");
        assert!(term.take_graphics_events().events.is_empty());
    }

    let (images, virtuals, anims, relatives, inactive) = registries();
    images.lock().unwrap().push(placement_at(1, 0, 1));
    let geometry = Arc::new(Mutex::new(VersionedPtyGeometry {
        geometry: PtyGeometry::new(8, 4, 80, 40),
        generation: 0,
    }));
    let graphics_gate = Arc::new(Mutex::new(()));
    let order = Arc::new(Mutex::new(Vec::new()));
    let (text_committed_tx, text_committed_rx) = std::sync::mpsc::channel();
    let (resize_committed_tx, resize_committed_rx) = std::sync::mpsc::channel();
    let (reader_done_tx, reader_done_rx) = std::sync::mpsc::channel();

    let reader_term = term.clone();
    let reader_images = images.clone();
    let reader_virtuals = virtuals.clone();
    let reader_anims = anims.clone();
    let reader_relatives = relatives.clone();
    let reader_inactive = inactive.clone();
    let reader_gate = graphics_gate.clone();
    let reader_order = order.clone();
    let reader = std::thread::spawn(move || {
        let chunk = Chunk::Pass(b"\n".to_vec());
        let marks = super::CommandMarkFeed::default();
        let graphics_related = chunk_needs_graphics_gate(&chunk);
        let _graphics_guard = graphics_related.then(|| {
            reader_gate
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        });
        let Chunk::Pass(bytes) = chunk else {
            unreachable!("fixture creates a pass chunk")
        };
        let mut extractor = Extractor::new();
        let mut active_alternate = false;
        let hold = super::SyncHold::default();
        let mut context = ParseContext {
            hold: &hold,
            active_alternate: &mut active_alternate,
            marks: &marks,
            registries: GraphicsRegistries {
                inactive: &reader_inactive,
                images: &reader_images,
                virtuals: &reader_virtuals,
                anims: &reader_anims,
                relatives: &reader_relatives,
            },
            extractor: &mut extractor,
        };
        advance_terminal_bytes_with_commit_hook(
            &mut processor,
            &reader_term,
            &bytes,
            &mut context,
            |batch| {
                let saw_scroll = matches!(batch.events.as_slice(), [GraphicsEvent::Scroll { .. }]);
                reader_order.lock().unwrap().push("text-scroll");
                text_committed_tx
                    .send((graphics_related, saw_scroll))
                    .unwrap();
                if !graphics_related {
                    resize_committed_rx.recv().unwrap();
                }
            },
        );
        reader_order.lock().unwrap().push("graphics-scroll");
        reader_done_tx.send(()).unwrap();
    });

    let (graphics_related, saw_scroll) = text_committed_rx.recv().unwrap();
    assert!(
        saw_scroll,
        "plain LF must emit a real graphics scroll event"
    );
    {
        let _graphics_guard = graphics_gate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let resized = PtyGeometry::new(8, 4, 160, 40);
        commit_local_geometry(&term, &geometry, resized, None);
        recompute_image_placements(&mut images.lock().unwrap(), resized);
        order.lock().unwrap().push("graphics-resize");
    }
    if !graphics_related {
        resize_committed_tx.send(()).unwrap();
    }
    reader_done_rx.recv().unwrap();
    reader.join().unwrap();

    assert_eq!(
        *order.lock().unwrap(),
        ["text-scroll", "graphics-scroll", "graphics-resize"],
        "a plain-byte scroll committed outside the graphics gate, allowing \
             resize to split its text and graphics mutations"
    );
}

#[test]
fn authoritative_journal_preserves_mixed_control_order() {
    let (tx, _rx) = crossbeam_channel::unbounded();
    let proxy = EventProxy::new(tx, Arc::new(|| {}));
    let mut term = Term::new(
        TermConfig::default(),
        &TermSize {
            columns: 4,
            screen_lines: 4,
        },
        proxy,
    );
    let mut processor: Processor = Processor::new();
    processor.advance(
        &mut term,
        b"\x1b[2J\x1b[?47h\x1b[?47l\x1b[?1049h\x1b[?1049l\x1bc",
    );
    assert_eq!(
        term.take_graphics_events().events,
        vec![
            GraphicsEvent::EraseDisplay,
            GraphicsEvent::EnterAlternate {
                mode: 47,
                clear: false,
            },
            GraphicsEvent::LeaveAlternate {
                mode: 47,
                clear: false,
            },
            GraphicsEvent::EnterAlternate {
                mode: 1049,
                clear: true,
            },
            GraphicsEvent::LeaveAlternate {
                mode: 1049,
                clear: false,
            },
            GraphicsEvent::Reset,
        ]
    );
}

#[test]
fn synchronized_images_follow_enter_and_leave_wire_order() {
    let mut harness = SyncGraphicsHarness::new();
    let mut first = b"\x1b[?2026h".to_vec();
    first.extend(kitty_image(1, 1, 1, 1));
    first.extend_from_slice(b"\x1b[?1049h");
    first.extend(kitty_image(2, 1, 1, 1));
    first.extend_from_slice(b"\x1b[?2026l");
    harness.feed(&first);

    assert!(harness.active_alternate);
    assert_eq!(harness.active_ids(), vec![2]);
    assert_eq!(harness.inactive_ids(), vec![1]);

    let mut second = b"\x1b[?2026h".to_vec();
    second.extend(kitty_image(3, 1, 1, 1));
    second.extend_from_slice(b"\x1b[?1049l");
    second.extend(kitty_image(4, 1, 1, 1));
    second.extend_from_slice(b"\x1b[?2026l");
    harness.feed(&second);

    assert!(!harness.active_alternate);
    assert_eq!(harness.active_ids(), vec![1, 4]);
    assert_eq!(harness.inactive_ids(), vec![2, 3]);
}

/// The parser applies an update as it arrives, graphics included: an image
/// is placed at its position in the stream and moves the cursor for the text
/// after it while the update is still open. Only the pane's frame waits.
#[test]
fn synchronized_image_cursor_movement_precedes_later_text() {
    let mut harness = SyncGraphicsHarness::new();
    let mut update = b"\x1b[?2026h\x1b[2;2H".to_vec();
    update.extend(kitty_image(9, 1, 2, 2));
    update.extend_from_slice(b"X");
    harness.feed(&update);

    assert!(harness.hold.is_held(), "the update is still open");
    let placements = harness.images.lock().unwrap();
    assert_eq!(placements.len(), 1);
    assert_eq!(
        (
            placements[0].col,
            placements[0].cell_cols,
            placements[0].cell_rows
        ),
        (1, 2, 2)
    );
    drop(placements);
    let term = harness.term.lock().unwrap();
    assert_eq!(term.grid()[Point::new(Line(2), Column(3))].c, 'X');
    assert_eq!(term.grid().cursor.point, Point::new(Line(2), Column(4)));
}

/// EOF ends an open update at once and publishes the frame it held, with
/// the graphics the update placed.
#[test]
fn eof_inside_an_update_publishes_its_graphics() {
    let mut harness = SyncGraphicsHarness::new();
    let mut update = b"\x1b[?2026h\x1b[2;2H".to_vec();
    update.extend(kitty_image(10, 1, 2, 1));
    harness.feed(&update);
    assert!(harness.hold.is_held());

    let (tx, rx) = crossbeam_channel::bounded(PTY_PUMP_QUEUE_DEPTH);
    tx.send(None).unwrap();
    let generation = AtomicU64::new(0);
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_for_callback = wakes.clone();
    let waker: Waker = Arc::new(move || {
        wakes_for_callback.fetch_add(1, Ordering::Relaxed);
    });
    let output_wake = OutputWakeGate::new(waker);
    let mut sync_flush = SyncFlushContext {
        hold: &harness.hold,
        term: &harness.term,
        out_gen: &generation,
        output_wake: &output_wake,
    };

    assert!(receive_pty_chunk(&mut harness.processor, &rx, &mut sync_flush).is_none());
    assert_eq!(generation.load(Ordering::Acquire), 1);
    assert_eq!(wakes.load(Ordering::Relaxed), 1);
    assert!(!harness.hold.is_held());
    let placements = harness.images.lock().unwrap();
    assert_eq!(placements.len(), 1);
    assert_eq!((placements[0].id, placements[0].col), (Some(10), 1));
}

#[test]
fn mode_47_preserves_primary_and_alternate_graphics() {
    let (images, virtuals, anims, relatives, inactive) = registries();
    images.lock().unwrap().push(placement(1));
    virtuals.lock().unwrap().insert((1, 1), virtual_entry(1));
    relatives.lock().unwrap().insert((2, 1), relative_entry(2));
    let mut extractor = Extractor::new();
    let mut alternate = false;

    apply_graphics_event(
        GraphicsEvent::EnterAlternate {
            mode: 47,
            clear: false,
        },
        &mut alternate,
        GraphicsRegistries {
            inactive: &inactive,
            images: &images,
            virtuals: &virtuals,
            anims: &anims,
            relatives: &relatives,
        },
        &mut extractor,
    );
    assert!(alternate);
    assert!(images.lock().unwrap().is_empty());
    assert!(virtuals.lock().unwrap().is_empty());
    assert_eq!(inactive.lock().unwrap().placements.len(), 1);

    images.lock().unwrap().push(placement(9));
    virtuals.lock().unwrap().insert((9, 1), virtual_entry(9));
    apply_graphics_event(
        GraphicsEvent::LeaveAlternate {
            mode: 47,
            clear: false,
        },
        &mut alternate,
        GraphicsRegistries {
            inactive: &inactive,
            images: &images,
            virtuals: &virtuals,
            anims: &anims,
            relatives: &relatives,
        },
        &mut extractor,
    );
    assert!(!alternate);
    assert_eq!(images.lock().unwrap()[0].id, Some(1));
    assert!(virtuals.lock().unwrap().contains_key(&(1, 1)));
    assert!(!virtuals.lock().unwrap().contains_key(&(9, 1)));
    assert_eq!(inactive.lock().unwrap().placements[0].id, Some(9));

    apply_graphics_event(
        GraphicsEvent::EnterAlternate {
            mode: 47,
            clear: false,
        },
        &mut alternate,
        GraphicsRegistries {
            inactive: &inactive,
            images: &images,
            virtuals: &virtuals,
            anims: &anims,
            relatives: &relatives,
        },
        &mut extractor,
    );
    assert_eq!(images.lock().unwrap()[0].id, Some(9));
    assert!(virtuals.lock().unwrap().contains_key(&(9, 1)));
    assert_eq!(inactive.lock().unwrap().placements[0].id, Some(1));
}

#[test]
fn mode_1047_clears_on_exit_and_1049_clears_on_entry() {
    let (images, virtuals, anims, relatives, inactive) = registries();
    let mut extractor = Extractor::new();
    let mut alternate = false;

    // Seed a persistent alternate buffer through mode 47.
    apply_graphics_event(
        GraphicsEvent::EnterAlternate {
            mode: 47,
            clear: false,
        },
        &mut alternate,
        GraphicsRegistries {
            inactive: &inactive,
            images: &images,
            virtuals: &virtuals,
            anims: &anims,
            relatives: &relatives,
        },
        &mut extractor,
    );
    images.lock().unwrap().push(placement(7));
    apply_graphics_event(
        GraphicsEvent::LeaveAlternate {
            mode: 47,
            clear: false,
        },
        &mut alternate,
        GraphicsRegistries {
            inactive: &inactive,
            images: &images,
            virtuals: &virtuals,
            anims: &anims,
            relatives: &relatives,
        },
        &mut extractor,
    );

    // Mode 1047 preserves alternate contents on entry, then clears them
    // before returning to the primary buffer.
    apply_graphics_event(
        GraphicsEvent::EnterAlternate {
            mode: 1047,
            clear: false,
        },
        &mut alternate,
        GraphicsRegistries {
            inactive: &inactive,
            images: &images,
            virtuals: &virtuals,
            anims: &anims,
            relatives: &relatives,
        },
        &mut extractor,
    );
    assert_eq!(images.lock().unwrap()[0].id, Some(7));
    apply_graphics_event(
        GraphicsEvent::LeaveAlternate {
            mode: 1047,
            clear: true,
        },
        &mut alternate,
        GraphicsRegistries {
            inactive: &inactive,
            images: &images,
            virtuals: &virtuals,
            anims: &anims,
            relatives: &relatives,
        },
        &mut extractor,
    );
    assert!(inactive.lock().unwrap().placements.is_empty());

    // Re-seed the parked alternate buffer. Mode 1049 clears it before
    // entry, but preserves new contents when returning to primary.
    inactive.lock().unwrap().placements.push(placement(8));
    apply_graphics_event(
        GraphicsEvent::EnterAlternate {
            mode: 1049,
            clear: true,
        },
        &mut alternate,
        GraphicsRegistries {
            inactive: &inactive,
            images: &images,
            virtuals: &virtuals,
            anims: &anims,
            relatives: &relatives,
        },
        &mut extractor,
    );
    assert!(images.lock().unwrap().is_empty());
    images.lock().unwrap().push(placement(9));
    apply_graphics_event(
        GraphicsEvent::LeaveAlternate {
            mode: 1049,
            clear: false,
        },
        &mut alternate,
        GraphicsRegistries {
            inactive: &inactive,
            images: &images,
            virtuals: &virtuals,
            anims: &anims,
            relatives: &relatives,
        },
        &mut extractor,
    );
    assert_eq!(inactive.lock().unwrap().placements[0].id, Some(9));
}

#[test]
fn ed2_is_buffer_local_and_ris_clears_both_graphics_buffers() {
    let (images, virtuals, anims, relatives, inactive) = registries();
    images.lock().unwrap().push(placement(1));
    let mut extractor = Extractor::new();
    let mut alternate = false;
    apply_graphics_event(
        GraphicsEvent::EnterAlternate {
            mode: 47,
            clear: false,
        },
        &mut alternate,
        GraphicsRegistries {
            inactive: &inactive,
            images: &images,
            virtuals: &virtuals,
            anims: &anims,
            relatives: &relatives,
        },
        &mut extractor,
    );
    images.lock().unwrap().push(placement(9));
    apply_graphics_event(
        GraphicsEvent::EraseDisplay,
        &mut alternate,
        GraphicsRegistries {
            inactive: &inactive,
            images: &images,
            virtuals: &virtuals,
            anims: &anims,
            relatives: &relatives,
        },
        &mut extractor,
    );
    assert!(images.lock().unwrap().is_empty());
    assert_eq!(inactive.lock().unwrap().placements[0].id, Some(1));

    apply_graphics_event(
        GraphicsEvent::Reset,
        &mut alternate,
        GraphicsRegistries {
            inactive: &inactive,
            images: &images,
            virtuals: &virtuals,
            anims: &anims,
            relatives: &relatives,
        },
        &mut extractor,
    );
    assert!(!alternate);
    assert!(images.lock().unwrap().is_empty());
    assert!(inactive.lock().unwrap().placements.is_empty());
}

#[test]
fn partial_scroll_up_moves_wholly_contained_images_and_crops_at_top_margin() {
    let images: Images = Arc::new(Mutex::new(vec![
        placement_at(1, 103, 2),
        placement_at(2, 100, 1),
        placement_at(3, 101, 2),
        placement_at(4, 104, 1),
        placement_at(5, 102, 1),
    ]));

    assert!(scroll_regular_placements(
        &images,
        GraphicsScroll {
            direction: GraphicsScrollDirection::Up,
            top: 2,
            bottom: 6,
            lines: 2,
            old_screen_top: 100,
            new_screen_top: 100,
            screen_lines: 8,
            columns: None,
        },
    ));

    let images = images.lock().unwrap();
    let find = |id| {
        images
            .iter()
            .find(|placement| placement.id == Some(id))
            .unwrap()
    };
    let clipped = find(1);
    assert_eq!(clipped.abs_line, 102);
    close(clipped.display_rows, 1.0);
    let crop = clipped.source_crop.expect("top crop");
    assert_eq!(crop.normalized(), Some((0.5, 0.5)));
    assert_eq!(
        clipped.resize_geometry,
        Some(PlacementGeometry::Kitty(PlacementParams::default())),
        "partial scrolling must retain Kitty intent for a later DPI recompute"
    );
    assert_eq!(find(2).abs_line, 100, "image above the page stays fixed");
    assert_eq!(
        find(3).abs_line,
        101,
        "image crossing a margin must not scroll"
    );
    assert_eq!(find(4).abs_line, 102);
    assert!(
        images.iter().all(|placement| placement.id != Some(5)),
        "an image moved entirely above the margin is discarded"
    );
}

#[test]
fn a_long_partial_margin_stream_preserves_images_outside_the_rectangle() {
    for synchronized in [false, true] {
        let mut harness = SyncGraphicsHarness::new();
        harness.feed(b"\x1b[?69h\x1b[3;6s\x1b[4;3H");
        let mut outside = placement_at(1, 1, 1);
        outside.col = 0;
        let mut inside = placement_at(2, 1, 1);
        inside.col = 3;
        *harness.images.lock().unwrap() = vec![outside, inside];
        if synchronized {
            harness.feed(b"\x1b[?2026h");
        }
        harness.feed(&vec![b'\n'; 300]);
        if synchronized {
            harness.feed(b"\x1b[?2026l");
        }
        let images = harness.images.lock().unwrap();
        assert_eq!(
            images.iter().map(|image| image.id).collect::<Vec<_>>(),
            [Some(1)]
        );
        assert_eq!(images[0].abs_line, 1);
    }
}

#[test]
fn horizontal_containment_also_applies_to_images_partly_in_history() {
    let mut crossing = placement_at(1, 99, 2);
    crossing.col = 7;
    crossing.display_cols = 2.0;
    let mut inside = placement_at(2, 99, 2);
    inside.col = 2;
    inside.display_cols = 2.0;
    let images: Images = Arc::new(Mutex::new(vec![crossing, inside]));
    assert!(scroll_regular_placements(
        &images,
        GraphicsScroll {
            direction: GraphicsScrollDirection::Up,
            top: 0,
            bottom: 4,
            lines: 1,
            old_screen_top: 100,
            new_screen_top: 101,
            screen_lines: 4,
            columns: Some(0..8),
        }
    ));
    let images = images.lock().unwrap();
    assert_eq!(
        images[0].abs_line, 100,
        "crossing image retains its visual row"
    );
    assert_eq!(
        images[1].abs_line, 99,
        "contained image scrolls into history"
    );
}

#[test]
fn full_width_margin_mode_keeps_images_crossing_the_page_edge_stationary() {
    for (mode, crossing_row) in [(b"\x1b[?69h".as_slice(), 2), (b"\x1b[?69l".as_slice(), 1)] {
        let mut harness = SyncGraphicsHarness::new();
        harness.feed(mode);
        harness.feed(b"\x1b[2;4r");
        let mut crossing = placement_at(1, 2, 1);
        crossing.col = 7;
        crossing.display_cols = 2.0;
        let mut inside = placement_at(2, 2, 1);
        inside.col = 2;
        inside.display_cols = 2.0;
        *harness.images.lock().unwrap() = vec![crossing, inside];
        harness.feed(b"\x1b[S");
        let images = harness.images.lock().unwrap();
        assert_eq!(images[0].abs_line, crossing_row, "mode {mode:?}");
        assert_eq!(images[1].abs_line, 1);
    }
}

#[test]
fn horizontal_margins_scroll_only_images_wholly_inside_the_rectangle() {
    let mut inside = placement_at(1, 103, 1);
    inside.col = 3;
    inside.display_cols = 2.0;
    let mut crossing = placement_at(2, 103, 1);
    crossing.col = 2;
    crossing.display_cols = 2.0;
    crossing.x_offset_cells = -0.25;
    let mut outside = placement_at(3, 103, 1);
    outside.col = 7;
    outside.display_cols = 1.0;
    let mut overhang = placement_at(4, 103, 1);
    overhang.col = 2;
    overhang.x_offset_cells = 0.5;
    overhang.display_cols = f64::from(3.5_f32.next_up());
    let images: Images = Arc::new(Mutex::new(vec![inside, crossing, outside, overhang]));
    assert!(scroll_regular_placements(
        &images,
        GraphicsScroll {
            direction: GraphicsScrollDirection::Up,
            top: 1,
            bottom: 5,
            lines: 1,
            old_screen_top: 100,
            new_screen_top: 100,
            screen_lines: 8,
            columns: Some(2..6),
        }
    ));
    let images = images.lock().unwrap();
    assert_eq!(images[0].abs_line, 102);
    assert_eq!(
        images[1].abs_line, 103,
        "image crossing horizontal margin stays stationary"
    );
    assert_eq!(
        images[2].abs_line, 103,
        "image outside horizontal margin stays stationary"
    );
    assert_eq!(
        images[3].abs_line, 103,
        "fractional overhang crosses the right margin"
    );
}

#[test]
fn partial_scroll_down_crops_at_bottom_margin_and_composes_source_ranges() {
    let mut first = placement_at(1, 103, 2);
    first.source_crop = Some(crate::ImageSourceCrop {
        top: 0.5,
        height: 2.0,
        bottom: 0.0,
    });
    let images: Images = Arc::new(Mutex::new(vec![first, placement_at(2, 104, 1)]));

    assert!(scroll_regular_placements(
        &images,
        GraphicsScroll {
            direction: GraphicsScrollDirection::Down,
            top: 2,
            bottom: 6,
            lines: 2,
            old_screen_top: 100,
            new_screen_top: 100,
            screen_lines: 8,
            columns: None,
        },
    ));

    let images = images.lock().unwrap();
    assert_eq!(images.len(), 1);
    let clipped = &images[0];
    assert_eq!(clipped.abs_line, 105);
    close(clipped.display_rows, 1.0);
    let crop = clipped.source_crop.expect("bottom crop");
    assert_eq!(crop.normalized(), Some((0.2, 0.4)));
}

#[test]
fn separate_top_scrolls_match_coalesced_history_anchors() {
    let separate: Images = Arc::new(Mutex::new(vec![placement_at(1, 10, 2)]));
    let coalesced: Images = Arc::new(Mutex::new(vec![placement_at(1, 10, 2)]));
    for old_screen_top in [10, 11] {
        assert!(scroll_regular_placements(
            &separate,
            GraphicsScroll {
                direction: GraphicsScrollDirection::Up,
                top: 0,
                bottom: 4,
                lines: 1,
                old_screen_top,
                new_screen_top: old_screen_top + 1,
                screen_lines: 6,
                columns: None,
            }
        ));
    }
    assert!(scroll_regular_placements(
        &coalesced,
        GraphicsScroll {
            direction: GraphicsScrollDirection::Up,
            top: 0,
            bottom: 4,
            lines: 2,
            old_screen_top: 10,
            new_screen_top: 12,
            screen_lines: 6,
            columns: None,
        }
    ));
    let separate = separate.lock().unwrap();
    let coalesced = coalesced.lock().unwrap();
    assert_eq!(separate[0].abs_line, coalesced[0].abs_line);
    assert_eq!(separate[0].display_rows, coalesced[0].display_rows);
    assert_eq!(separate[0].source_rect, coalesced[0].source_rect);
}

#[test]
fn top_anchored_scroll_preserves_history_and_reanchors_fixed_rows() {
    let images: Images = Arc::new(Mutex::new(vec![
        placement_at(1, 10, 1),
        placement_at(2, 11, 1),
        placement_at(3, 15, 1),
    ]));

    assert!(scroll_regular_placements(
        &images,
        GraphicsScroll {
            direction: GraphicsScrollDirection::Up,
            top: 0,
            bottom: 4,
            lines: 1,
            old_screen_top: 10,
            new_screen_top: 11,
            screen_lines: 6,
            columns: None,
        },
    ));

    let images = images.lock().unwrap();
    let find = |id| {
        images
            .iter()
            .find(|placement| placement.id == Some(id))
            .unwrap()
    };
    assert_eq!(
        find(1).abs_line,
        10,
        "top-row image follows text into retained history"
    );
    assert_eq!(find(2).abs_line, 11, "scrolled image keeps its document id");
    assert_eq!(
        find(3).abs_line,
        16,
        "row below the partial region stays at the same viewport position"
    );
}

#[test]
fn coalesced_top_scroll_uses_full_screen_delta_for_graphics_anchors() {
    let (tx, _rx) = crossbeam_channel::unbounded();
    let proxy = EventProxy::new(tx, Arc::new(|| {}));
    let mut term = Term::new(
        TermConfig::default(),
        &TermSize {
            columns: 4,
            screen_lines: 4,
        },
        proxy,
    );
    let mut processor: Processor = Processor::new();
    processor.advance(&mut term, b"\x1b[1;2r\x1b[2H\n\n\n\n\n\n\n\n\n\n");
    let batch = term.take_graphics_events();
    assert_eq!(
        batch.events,
        vec![GraphicsEvent::Scroll {
            columns: None,
            direction: GraphicsScrollDirection::Up,
            top: 0,
            bottom: 2,
            lines: 2,
            old_screen_top: 0,
            new_screen_top: 10,
            screen_lines: 4,
        }]
    );

    let (images, virtuals, anims, relatives, inactive) = registries();
    images.lock().unwrap().extend([
        placement_at(1, 0, 1),
        placement_at(2, 1, 1),
        placement_at(3, 3, 1),
    ]);
    let mut extractor = Extractor::new();
    let mut alternate = false;
    apply_graphics_batch(
        batch,
        &mut alternate,
        GraphicsRegistries {
            inactive: &inactive,
            images: &images,
            virtuals: &virtuals,
            anims: &anims,
            relatives: &relatives,
        },
        &mut extractor,
    );

    let images = images.lock().unwrap();
    let find = |id| {
        images
            .iter()
            .find(|placement| placement.id == Some(id))
            .unwrap()
    };
    assert_eq!(
        find(1).abs_line,
        0,
        "first scrolled row retains its document id in history"
    );
    assert_eq!(
        find(2).abs_line,
        1,
        "second scrolled row retains its document id in history"
    );
    assert_eq!(
        find(3).abs_line,
        13,
        "fixed row below the region stays at the same viewport position"
    );
}

#[test]
fn journal_overflow_clears_both_buffers_and_resynchronizes_active_screen() {
    let (images, virtuals, anims, relatives, inactive) = registries();
    images.lock().unwrap().push(placement(1));
    inactive.lock().unwrap().placements.push(placement(2));
    let mut extractor = Extractor::new();
    let mut alternate = false;

    apply_graphics_batch(
        GraphicsEventBatch {
            events: Vec::new(),
            overflowed: true,
            alternate_screen: true,
        },
        &mut alternate,
        GraphicsRegistries {
            inactive: &inactive,
            images: &images,
            virtuals: &virtuals,
            anims: &anims,
            relatives: &relatives,
        },
        &mut extractor,
    );

    assert!(alternate);
    assert!(images.lock().unwrap().is_empty());
    assert!(inactive.lock().unwrap().placements.is_empty());
}

#[test]
fn column_reflow_clears_regular_anchors_but_preserves_virtual_data() {
    let (images, virtuals, _anims, relatives, inactive) = registries();
    images.lock().unwrap().push(placement(1));
    virtuals.lock().unwrap().insert((1, 1), virtual_entry(1));
    relatives.lock().unwrap().insert((2, 1), relative_entry(2));
    {
        let mut saved = inactive.lock().unwrap();
        saved.placements.push(placement(3));
        saved.virtuals.insert((3, 1), virtual_entry(3));
        saved.relatives.insert((4, 1), relative_entry(4));
    }

    clear_reflowed_regular_placements(&images, &relatives, &inactive);

    assert!(images.lock().unwrap().is_empty());
    assert!(relatives.lock().unwrap().is_empty());
    assert!(virtuals.lock().unwrap().contains_key(&(1, 1)));
    let saved = inactive.lock().unwrap();
    assert!(saved.placements.is_empty());
    assert!(saved.relatives.is_empty());
    assert!(saved.virtuals.contains_key(&(3, 1)));
}

#[test]
fn history_pruning_cache_distinguishes_equal_origins_in_each_buffer() {
    let (tx, _rx) = crossbeam_channel::unbounded();
    let proxy = EventProxy::new(tx, Arc::new(|| {}));
    let term: SharedTerm = Arc::new(Mutex::new(Term::new(
        TermConfig::default(),
        &TermSize {
            columns: 4,
            screen_lines: 2,
        },
        proxy,
    )));
    let mut processor: Processor = Processor::new();
    {
        let mut term = term.lock().unwrap();
        processor.advance(&mut *term, b"\x1b[?1049h0\r\n1\r\n2\r\n3");
    }
    let origin = term.lock().unwrap().grid().history_origin();
    assert!(origin > 0, "alternate grid discarded at least one row");

    let images: Images = Arc::new(Mutex::new(vec![placement(0)]));
    let mut pruner = ImageHistoryPruner {
        // A primary-buffer cache entry with the same numeric origin must
        // not suppress pruning after a screen transition.
        last_key: Some((false, origin, 2)),
    };
    pruner.prune_if_changed(&term, &images);

    assert!(images.lock().unwrap().is_empty());
    assert_eq!(pruner.last_key, Some((true, origin, 2)));
}

#[test]
fn image_history_pruner_keyed_path_reports_empty_registry_when_origin_changes() {
    let mut pane = SyncGraphicsHarness::new();
    pane.feed(b"\x1b[?1049h");
    let gate = Mutex::new(());
    let images: Images = Arc::new(Mutex::new(vec![placement(0), placement(5)]));
    let mut pruner = ImageHistoryPruner::default();
    for (scroll, expected) in [(0, 2), (2, 1), (4, 0)] {
        if scroll != 0 {
            pane.feed(format!("\x1b[{scroll}S").as_bytes());
        }
        let observed = ImageHistoryPruner::key(&pane.term.lock().unwrap());
        let remaining = pruner.prune_after_read(Some(observed), (&pane.term, &gate), &images);
        assert_eq!(remaining, expected != 0);
        assert_eq!(images.lock().unwrap().len(), expected);
    }
    // An unchanged key skips the scan, so the reader must assume images remain.
    assert!(pruner.prune_after_read(pruner.last_key, (&pane.term, &gate), &images));
}

#[test]
fn selected_frame_playback_rebases_the_core_clock() {
    for synchronized in [false, true] {
        let mut harness = SyncGraphicsHarness::new();
        harness.feed(b"\x1b_Ga=T,i=7,f=32,s=1,v=1;AQID/w==\x1b\\");
        harness.feed(b"\x1b_Ga=f,i=7,f=32,s=1,v=1,z=200;CAkK/w==\x1b\\");
        harness.feed(b"\x1b_Ga=f,i=7,f=32,s=1,v=1,z=300;BQYH/w==\x1b\\");
        harness.feed(b"\x1b_Ga=a,i=7,r=1,z=100,c=2,s=3\x1b\\");
        let old_start = std::time::Instant::now() - std::time::Duration::from_secs(10);
        harness.anims.lock().unwrap().get_mut(&7).unwrap().started = old_start;
        if synchronized {
            harness.feed(b"\x1b[?2026h");
        }
        harness.feed(b"\x1b_Ga=a,i=7,c=3\x1b\\");
        if synchronized {
            harness.feed(b"\x1b[?2026l");
        }
        let rebased = {
            let animations = harness.anims.lock().unwrap();
            let animation = &animations[&7];
            assert!(
                animation.started > old_start,
                "selection changes must reset playback time"
            );
            assert_eq!(
                kettle_vt::kitty::current_frame(&animation.gaps, &animation.state, 0),
                2
            );
            animation.started
        };
        harness.feed(b"\x1b_Ga=a,i=7,r=2,z=400\x1b\\");
        assert_eq!(
            harness.anims.lock().unwrap()[&7].started,
            rebased,
            "gap-only updates preserve the clock"
        );
    }
}

#[test]
fn repeated_frame_selection_rebases_playback_without_resetting_gap_updates() {
    for synchronized in [false, true] {
        let mut harness = SyncGraphicsHarness::new();
        harness.feed(b"\x1b_Ga=T,i=7,f=32,s=1,v=1;AQID/w==\x1b\\");
        harness.feed(b"\x1b_Ga=f,i=7,f=32,s=1,v=1,z=100;CAkK/w==\x1b\\");
        harness.feed(b"\x1b_Ga=f,i=7,f=32,s=1,v=1,z=100;BQYH/w==\x1b\\");
        harness.feed(b"\x1b_Ga=a,i=7,r=1,z=100,c=1,s=3\x1b\\");
        let old_start = std::time::Instant::now() - std::time::Duration::from_secs(30);
        {
            let mut animations = harness.anims.lock().unwrap();
            let animation = animations.get_mut(&7).unwrap();
            animation.started = old_start;
            let frame = kettle_vt::kitty::current_frame(&animation.gaps, &animation.state, 150);
            assert_eq!(animation.imgs[frame].rgba[0], 8);
            assert_eq!(animation.state.current, 1);
        }
        if synchronized {
            harness.feed(b"\x1b[?2026h");
        }
        harness.feed(b"\x1b_Ga=a,i=7,c=1\x1b\\");
        if synchronized {
            harness.feed(b"\x1b[?2026l");
        }
        let rebased = {
            let animations = harness.anims.lock().unwrap();
            let animation = &animations[&7];
            assert!(
                animation.started > old_start,
                "repeated selection resets playback"
            );
            let frame = kettle_vt::kitty::current_frame(&animation.gaps, &animation.state, 0);
            assert_eq!(animation.imgs[frame].rgba[0], 1);
            animation.started
        };
        harness.feed(b"\x1b_Ga=a,i=7,r=2,z=200\x1b\\");
        assert_eq!(harness.anims.lock().unwrap()[&7].started, rebased);
        harness.feed(b"\x1b_Ga=a,i=7,c=0\x1b\\");
        harness.feed(b"\x1b_Ga=a,i=7,c=4\x1b\\");
        assert_eq!(harness.anims.lock().unwrap()[&7].started, rebased);
    }
}

/// A finite animation that finished, stopped and ran again without `v` starts a
/// new clock and plays its configured passes again, then stops requesting frames
/// (#957).
#[test]
fn a_stopped_finite_animation_run_again_replays_its_passes() {
    let mut harness = SyncGraphicsHarness::new();
    harness.feed(b"\x1b_Ga=T,i=7,f=32,s=1,v=1;AQID/w==\x1b\\");
    harness.feed(b"\x1b_Ga=f,i=7,f=32,s=1,v=1,z=100;CAkK/w==\x1b\\");
    harness.feed(b"\x1b_Ga=a,i=7,r=1,z=100,c=1,s=3,v=3\x1b\\");
    let old_start = std::time::Instant::now() - std::time::Duration::from_secs(30);
    {
        let mut animations = harness.anims.lock().unwrap();
        let animation = animations.get_mut(&7).unwrap();
        animation.started = old_start;
        assert_eq!(
            kettle_vt::kitty::playback_state(&animation.gaps, &animation.state, 30_000),
            (1, false),
            "two passes have long finished"
        );
    }
    harness.feed(b"\x1b_Ga=a,i=7,s=1\x1b\\");
    harness.feed(b"\x1b_Ga=a,i=7,s=3\x1b\\");
    let animations = harness.anims.lock().unwrap();
    let animation = &animations[&7];
    assert!(
        animation.started > old_start,
        "running again restarts the clock"
    );
    assert_eq!(animation.state.loops, 2);
    let at = |elapsed| kettle_vt::kitty::playback_state(&animation.gaps, &animation.state, elapsed);
    assert_eq!(at(0), (0, true));
    assert_eq!(at(299), (0, true));
    assert_eq!(at(300), (1, false), "the second pass holds its last frame");
}
