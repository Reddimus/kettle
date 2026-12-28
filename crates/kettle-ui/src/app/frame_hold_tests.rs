use super::*;

/// A snapshot of `columns` x `rows`, told apart by `tag`.
fn tagged(columns: usize, rows: usize, tag: u64) -> PaneSnapshot {
    let mut snapshot = PaneSnapshot::default();
    (snapshot.columns, snapshot.screen_lines) = (columns, rows);
    snapshot.history_origin = tag;
    snapshot
}

fn held(frame: PaneFrame) -> (SnapshotKey, u64) {
    match frame {
        PaneFrame::Held(key, snapshot) => (key, snapshot.history_origin),
        PaneFrame::Capture(..) => panic!("expected the held frame"),
    }
}

/// The captured snapshot's tag.
fn captured(frame: PaneFrame) -> u64 {
    match frame {
        PaneFrame::Capture(snapshot) => snapshot.history_origin,
        PaneFrame::Held(..) => panic!("expected a capture"),
    }
}

#[test]
fn a_held_pane_keeps_its_last_frame_and_key() {
    let mut pool = SnapshotPool::new(
        vec![tagged(80, 24, 1), tagged(80, 24, 2)],
        vec![(10, 5, 80, 24), (20, 6, 80, 24)],
    );
    assert_eq!(
        held(pool.frame_for(20, true, (80, 24), &[10, 20])),
        ((20, 6, 80, 24), 2)
    );
    assert_eq!(
        captured(pool.frame_for(10, false, (80, 24), &[10, 20])),
        1,
        "a pane with no open update is recaptured into its own snapshot"
    );
}

#[test]
fn a_held_frame_that_no_longer_fits_the_grid_is_recaptured() {
    let mut pool = SnapshotPool::new(vec![tagged(80, 24, 1)], vec![(10, 5, 80, 24)]);
    assert_eq!(captured(pool.frame_for(10, true, (81, 24), &[10])), 1);
}

#[test]
fn a_pane_without_a_frame_never_takes_one_a_drawn_pane_owns() {
    let mut pool = SnapshotPool::new(
        vec![tagged(80, 24, 1), tagged(80, 24, 3)],
        vec![(10, 5, 80, 24), (30, 5, 80, 24)],
    );
    // Pane 40 was not drawn last frame; pane 30 is not drawn this one.
    assert_eq!(captured(pool.frame_for(40, true, (80, 24), &[10, 40])), 3);
    assert_eq!(held(pool.frame_for(10, true, (80, 24), &[10, 40])).1, 1);
    assert_eq!(
        captured(pool.frame_for(50, false, (80, 24), &[10, 40, 50])),
        0,
        "nothing left to reuse"
    );
}

/// The last frame's snapshots, as `redraw` keeps them between frames.
#[cfg(unix)]
#[derive(Default)]
struct Frames {
    snapshots: Vec<PaneSnapshot>,
    keys: Vec<SnapshotKey>,
    typed_echo: crate::typed_echo::TypedEcho,
}

#[cfg(unix)]
impl Frames {
    /// Draw `panes` as one frame: each one's first row and whether it was
    /// held.
    fn draw(&mut self, mux: &crate::mux::Mux, panes: &[u64]) -> Vec<(String, bool)> {
        self.draw_with(mux, panes, |_| Vec::new())
            .into_iter()
            .map(|(row, held, _)| (row, held))
            .collect()
    }

    /// [`Self::draw`] with `images` standing for each pane's image
    /// registries; also returns the image ids each frame draws.
    fn draw_with(
        &mut self,
        mux: &crate::mux::Mux,
        panes: &[u64],
        images: impl Fn(u64) -> Vec<kettle_core::Placement>,
    ) -> Vec<(String, bool, Vec<Option<u32>>)> {
        let mut pool = SnapshotPool::new(
            std::mem::take(&mut self.snapshots),
            std::mem::take(&mut self.keys),
        );
        panes
            .iter()
            .map(|&id| {
                let generation = mux.panes[&id].term.output_generation();
                let (snapshot, key, held, images) = pane_frame(
                    &mut pool,
                    (id, &mux.panes[&id]),
                    generation,
                    panes,
                    &mut self.typed_echo,
                    || images(id),
                )
                .expect("unpoisoned");
                let row: String = snapshot
                    .cells
                    .iter()
                    .filter(|cell| cell.line == 0)
                    .map(|cell| cell.c)
                    .collect();
                let ids = images.iter().map(|image| image.id).collect();
                self.snapshots.push(snapshot);
                self.keys.push(key);
                (row.trim_end().to_string(), held, ids)
            })
            .collect()
    }
}

#[cfg(unix)]
fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !done() {
        assert!(std::time::Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

#[cfg(unix)]
fn is_held(mux: &crate::mux::Mux, pane: u64) -> bool {
    let term = &mux.panes[&pane].term;
    term.frame_held(&term.term.lock().unwrap())
}

#[cfg(unix)]
fn shows(mux: &crate::mux::Mux, pane: u64, text: &str) -> bool {
    mux.panes[&pane]
        .term
        .screen_text(0)
        .is_some_and(|screen| screen.text.lines().next() == Some(text))
}

/// A pane inside an open synchronized update keeps drawing the frame it drew
/// before the update, across a cursor blink and another pane's output, and
/// draws the new content once ESU or the timeout ends the update.
#[cfg(unix)]
#[test]
fn a_held_pane_keeps_its_frame_until_the_update_ends() {
    let (mux, pane, other) = crate::app::tests::title_test_split_mux();
    let panes = [pane, other];
    let feed = |id: u64, bytes: &[u8]| assert!(mux.panes[&id].term.apply_local_output(bytes));
    let mut frames = Frames::default();

    feed(pane, b"\x1b[2J\x1b[HOLD");
    wait_until("OLD", || shows(&mux, pane, "OLD"));
    assert_eq!(frames.draw(&mux, &panes)[0], ("OLD".into(), false));

    // A held frame is drawn unless its hold ran out first, which a slow
    // machine can take long enough to see.
    let check_held = |frame: &(String, bool), opened: std::time::Instant| {
        if frame.1 {
            assert_eq!(frame.0, "OLD", "the held frame is the last one drawn");
        } else {
            assert!(
                opened.elapsed() >= kettle_core::SYNC_UPDATE_TIMEOUT,
                "a pane inside an open update must be held: {frame:?}"
            );
        }
    };
    let opened = std::time::Instant::now();
    feed(pane, b"\x1b[?2026h\x1b[HNEW");
    wait_until("the update holds the pane", || is_held(&mux, pane));
    assert!(shows(&mux, pane, "NEW"), "the parser keeps going");
    // Nothing new: a cursor blink, or an overlay fading.
    check_held(&frames.draw(&mux, &panes)[0], opened);
    // Another pane's output redraws the window.
    feed(other, b"OTHER");
    wait_until("OTHER", || shows(&mux, other, "OTHER"));
    let frame = frames.draw(&mux, &panes);
    check_held(&frame[0], opened);
    assert_eq!(frame[1], ("OTHER".into(), false));

    feed(pane, b"\x1b[?2026l");
    wait_until("ESU ends the hold", || !is_held(&mux, pane));
    assert_eq!(frames.draw(&mux, &panes)[0], ("NEW".into(), false));

    // With no ESU the update ends at its timeout.
    let opened = std::time::Instant::now();
    feed(pane, b"\x1b[?2026h\x1b[HTIMED");
    wait_until("the update holds the pane", || is_held(&mux, pane));
    let frame = frames.draw(&mux, &panes);
    if frame[0].1 {
        assert_eq!(frame[0].0, "NEW");
    } else {
        assert!(opened.elapsed() >= kettle_core::SYNC_UPDATE_TIMEOUT);
    }
    wait_until("the timeout ends the hold", || !is_held(&mux, pane));
    assert!(opened.elapsed() >= kettle_core::SYNC_UPDATE_TIMEOUT);
    assert_eq!(frames.draw(&mux, &panes)[0], ("TIMED".into(), false));
}

/// An image placement told apart by `id`.
#[cfg(unix)]
fn image(id: u32) -> kettle_core::Placement {
    kettle_core::Placement {
        abs_line: 0,
        col: 0,
        cell_cols: 1,
        cell_rows: 1,
        x_offset_cells: 0.0,
        y_offset_cells: 0.0,
        display_cols: 1.0,
        display_rows: 1.0,
        img: kettle_core::ImageData::new(1, 1, vec![0, 0, 0, 255]).expect("one pixel"),
        source_rect: None,
        source_crop: None,
        id: Some(id),
        placement_id: 0,
        natural_size: false,
        raster_grid_top: None,
        resize_geometry: None,
        z: 0,
    }
}

/// A held frame draws the images of its own moment while the update changes
/// the registries, but keeps none of them alive: an image the update deletes
/// is freed at once, and the held frame then draws without it.
#[cfg(unix)]
#[test]
fn a_held_frame_keeps_its_images_without_keeping_them_alive() {
    let (mux, ids) = crate::app::tests::title_test_tab_mux(1);
    let pane = ids[0];
    let feed = |bytes: &[u8]| assert!(mux.panes[&pane].term.apply_local_output(bytes));
    let registry = std::cell::RefCell::new(vec![image(1)]);
    let mut frames = Frames::default();
    let mut draw = || {
        frames
            .draw_with(&mux, &[pane], |_| registry.borrow().clone())
            .remove(0)
    };

    feed(b"OLD");
    wait_until("OLD", || shows(&mux, pane, "OLD"));
    assert_eq!(draw(), ("OLD".into(), false, vec![Some(1)]));

    let opened = std::time::Instant::now();
    feed(b"\x1b[?2026h\rNEW");
    wait_until("the update holds the pane", || is_held(&mux, pane));
    registry.borrow_mut().push(image(2));
    let frame = draw();
    if frame.1 {
        assert_eq!(frame, ("OLD".into(), true, vec![Some(1)]));
    } else {
        assert!(opened.elapsed() >= kettle_core::SYNC_UPDATE_TIMEOUT);
    }
    let deleted = std::sync::Arc::downgrade(&registry.borrow()[0].img.rgba);
    registry.borrow_mut().remove(0);
    assert!(deleted.upgrade().is_none(), "no frame keeps an image alive");
    let frame = draw();
    if frame.1 {
        assert_eq!(frame, ("OLD".into(), true, vec![]));
    }

    feed(b"\x1b[?2026l");
    wait_until("ESU ends the hold", || !is_held(&mux, pane));
    assert_eq!(draw(), ("NEW".into(), false, vec![Some(2)]));
}

/// A frame reads its images before the reader parses any more output, so
/// they match the cells it captured even when an update begins meanwhile.
#[cfg(unix)]
#[test]
fn a_frame_reads_its_images_before_the_next_parse() {
    let (mux, ids) = crate::app::tests::title_test_tab_mux(1);
    let pane = ids[0];
    let feed = |bytes: &[u8]| assert!(mux.panes[&pane].term.apply_local_output(bytes));
    let mut frames = Frames::default();
    feed(b"OLD");
    wait_until("OLD", || shows(&mux, pane, "OLD"));
    frames.draw(&mux, &[pane]);
    feed(b"\rNEW");
    wait_until("NEW", || shows(&mux, pane, "NEW"));

    // The registries change with the grid; the update opens and draws while
    // the frame reads them, unless the frame keeps the reader waiting.
    let registries = || {
        feed(b"\x1b[?2026h\rTORN");
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(50);
        while !shows(&mux, pane, "TORN") && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        vec![image(if shows(&mux, pane, "TORN") { 3 } else { 2 })]
    };
    assert_eq!(
        frames.draw_with(&mux, &[pane], |_| registries()).remove(0),
        ("NEW".into(), false, vec![Some(2)])
    );
    feed(b"\x1b[?2026l");
}
