//! The terminal fuzz target, and the harness it shares with the graphics
//! lifecycle tests: a pane's PTY pipeline without the PTY. Bytes go through
//! the extractor, the VT engine and the graphics registries as a reader
//! thread sends them, and resizes commit their local geometry as
//! [`Terminal::try_resize_geometry`] does.
//!
//! [`term`] runs a script of PTY reads and pane calls (resize, scrollback,
//! scrolling, selection) and then checks what a pane must always hold: a
//! cursor and a grid inside their bounds, links, hints and search matches
//! inside the grid and within their caps, selected text within its cap, and
//! replies to the program in proportion to what it sent.

use super::*;
use alacritty_terminal::grid::cold::codec::Caps;
use alacritty_terminal::grid::{ColdConfig, Scroll, with_cold_config};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::{MIN_COLUMNS, MIN_SCREEN_LINES};

/// Ten pixels a cell, as the graphics tests' 8x4 pane at 80x40 has.
fn cell_pixels(cells: usize) -> u16 {
    u16::try_from(cells * 10).unwrap_or(u16::MAX)
}

pub(super) fn registries() -> (Images, Virtuals, Animations, Relatives, InactiveGraphics) {
    (
        Arc::new(Mutex::new(Vec::new())),
        Arc::new(Mutex::new(HashMap::new())),
        Arc::new(Mutex::new(HashMap::new())),
        Arc::new(Mutex::new(HashMap::new())),
        Arc::new(Mutex::new(BufferGraphicsState::default())),
    )
}

pub(super) struct SyncGraphicsHarness {
    pub(super) term: SharedTerm,
    pub(super) replies: crossbeam_channel::Receiver<TermEvent>,
    pub(super) proxy: EventProxy,
    pub(super) processor: Processor,
    pub(super) extractor: Extractor,
    pub(super) marks: CommandMarkFeed,
    pub(super) correlation: Arc<Mutex<command_correlation::CommandCorrelation>>,
    pub(super) active_alternate: bool,
    pub(super) images: Images,
    pub(super) virtuals: Virtuals,
    pub(super) anims: Animations,
    pub(super) relatives: Relatives,
    pub(super) inactive: InactiveGraphics,
    pub(super) geometry: Arc<Mutex<VersionedPtyGeometry>>,
    pub(super) hold: SyncHold,
    /// Whether a chunk other than graphics fails the feed: the graphics
    /// tests send only graphics; a fuzz script sends anything.
    graphics_only: bool,
}

impl SyncGraphicsHarness {
    #[cfg(test)]
    pub(super) fn new() -> Self {
        Self::sized(8, 4, TermConfig::default(), true)
    }

    pub(super) fn sized(
        columns: usize,
        rows: usize,
        config: TermConfig,
        graphics_only: bool,
    ) -> Self {
        let (tx, replies) = crossbeam_channel::unbounded();
        let proxy = EventProxy::new(tx, Arc::new(|| {}));
        // Through the clamps a pane's own sizes go through.
        let size = TermSize::new(columns, rows);
        let geometry = PtyGeometry::new(columns, rows, cell_pixels(columns), cell_pixels(rows));
        let term = Arc::new(Mutex::new(Term::new(config, &size, proxy.clone())));
        let (images, virtuals, anims, relatives, inactive) = registries();
        Self {
            term,
            replies,
            proxy,
            processor: Processor::new(),
            extractor: Extractor::new(),
            marks: CommandMarkFeed::default(),
            correlation: Arc::new(Mutex::new(
                command_correlation::CommandCorrelation::default(),
            )),
            active_alternate: false,
            images,
            virtuals,
            anims,
            relatives,
            inactive,
            geometry: Arc::new(Mutex::new(VersionedPtyGeometry {
                geometry,
                generation: 0,
            })),
            hold: SyncHold::default(),
            graphics_only,
        }
    }

    pub(super) fn feed(&mut self, bytes: &[u8]) {
        let Self {
            term,
            replies: _,
            proxy,
            processor,
            extractor,
            marks,
            correlation,
            active_alternate,
            images,
            virtuals,
            anims,
            relatives,
            inactive,
            geometry,
            hold,
            graphics_only,
        } = self;
        extractor.feed_with(bytes, |extractor, chunk| match chunk {
            Chunk::GraphicsReply(reply) => send_graphics_reply(proxy, reply),
            Chunk::Pass(bytes) => {
                let mut context = ParseContext {
                    hold,
                    active_alternate,
                    marks,
                    registries: GraphicsRegistries {
                        inactive,
                        images,
                        virtuals,
                        anims,
                        relatives,
                    },
                    extractor,
                };
                advance_terminal_bytes(processor, term, &bytes, &mut context);
            }
            Chunk::Prompt(PromptKind::CorrelatedOutputStart(token)) => {
                command_correlation::CommandMarker::record(
                    correlation,
                    command_correlation::CommandBoundary::Begin(token),
                    std::time::Instant::now(),
                    term,
                    proxy,
                );
            }
            Chunk::Prompt(PromptKind::CorrelatedCommandEnd(code, token)) => {
                command_correlation::CommandMarker::record(
                    correlation,
                    command_correlation::CommandBoundary::End(token, 1, code),
                    std::time::Instant::now(),
                    term,
                    proxy,
                );
            }
            Chunk::ImageQuota(request) => {
                apply_image_quota(
                    request,
                    GraphicsActionContext {
                        inactive,
                        images,
                        virtuals,
                        anims,
                        relatives,
                        geometry,
                        proxy,
                    },
                    extractor,
                );
            }
            Chunk::Image(mut placed) => {
                let key = placed.id.map(|id| (id, placed.placement_id));
                let completion = placed.completion.take();
                let result = place_image(
                    term, images, relatives, geometry, processor, placed, extractor,
                );
                let admission = result.as_ref().map(|_| ()).map_err(|error| *error);
                if admission.is_ok() {
                    reconcile_named_placement(
                        images,
                        virtuals,
                        relatives,
                        key,
                        PlacementForm::Physical,
                    );
                }
                if let Ok(Some(batch)) = result {
                    marks.apply_command_mark_events(&batch);
                    apply_graphics_batch(
                        batch,
                        active_alternate,
                        GraphicsRegistries {
                            inactive,
                            images,
                            virtuals,
                            anims,
                            relatives,
                        },
                        extractor,
                    );
                }
                finish_graphics_placement(extractor, proxy, completion, admission);
            }
            Chunk::DeleteImages(delete) => {
                apply_kitty_delete(
                    term,
                    delete,
                    GraphicsActionContext {
                        inactive,
                        images,
                        virtuals,
                        anims,
                        relatives,
                        geometry,
                        proxy,
                    },
                    extractor,
                );
            }
            Chunk::Animation {
                id,
                imgs,
                gaps,
                state,
            } => {
                apply_animation_snapshot(
                    id,
                    imgs,
                    gaps,
                    state,
                    GraphicsActionContext {
                        inactive,
                        images,
                        virtuals,
                        anims,
                        relatives,
                        geometry,
                        proxy,
                    },
                );
            }
            chunk => {
                let mut term = term.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                let graphics = apply_graphics_chunk_at(
                    &mut term,
                    chunk,
                    GraphicsActionContext {
                        inactive,
                        images,
                        virtuals,
                        anims,
                        relatives,
                        geometry,
                        proxy,
                    },
                    extractor,
                );
                assert!(
                    graphics || !*graphics_only,
                    "unexpected non-graphics extractor chunk"
                );
            }
        });
    }

    /// Commit a resize's local half, as [`Terminal::try_resize_geometry`]
    /// does before it resizes the PTY.
    pub(super) fn resize(&mut self, columns: usize, rows: usize, history: usize) {
        let current = self
            .geometry
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .geometry;
        let desired = PtyGeometry::new(columns, rows, cell_pixels(columns), cell_pixels(rows));
        if current == desired {
            return;
        }
        let grid_changed = (current.columns, current.rows) != (desired.columns, desired.rows);
        let options = grid_changed.then(|| TermConfig {
            scrolling_history: history,
            ..TermConfig::default()
        });
        commit_local_geometry_inner(
            &self.term,
            &self.geometry,
            None,
            None,
            None,
            desired,
            options,
            usize::MAX,
        );
        if grid_changed {
            let oldest = self
                .term
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .grid()
                .history_origin();
            crate::images::prune(&self.images, oldest);
        }
        if current.columns != desired.columns {
            clear_reflowed_regular_placements(&self.images, &self.relatives, &self.inactive);
        } else {
            let mut placements = self
                .images
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            recompute_kitty_placements(&mut placements, desired);
            drop(placements);
            let mut inactive = self
                .inactive
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            recompute_kitty_placements(&mut inactive.placements, desired);
        }
    }

    #[cfg(test)]
    pub(super) fn active_ids(&self) -> Vec<u32> {
        self.images
            .lock()
            .unwrap()
            .iter()
            .filter_map(|placement| placement.id)
            .collect()
    }

    #[cfg(test)]
    pub(super) fn inactive_ids(&self) -> Vec<u32> {
        self.inactive
            .lock()
            .unwrap()
            .placements
            .iter()
            .filter_map(|placement| placement.id)
            .collect()
    }
}

/// In a [`term`] script, this byte starts a pane call; `0xff 0x00` is a
/// literal `0xff`.
const CALL: u8 = 0xff;
/// The calls one script may make, so a script stays a few reads long.
const MAX_CALLS: usize = 16;
/// The largest selection text a check asks for.
const SELECTION_CAP: usize = 64 * 1024;
/// Search patterns a script picks from: literal, class, anchored, and one
/// that matches everywhere.
const PATTERNS: [&str; 6] = ["e", r"\w+", "^", "$", "(?i)HTTP", "."];

/// Pick a tiny hot ring (`1..=8` rows) and either tiny or product cold-store
/// caps from the script's size bytes so short fuzz inputs spill into cold
/// storage and exercise block sealing, carry, promotion and lazy reflow.
fn fuzz_cold_config(columns: u8, rows: u8) -> ColdConfig {
    const TEXT: [usize; 4] = [1, 16, 64, 256];
    const ATTR: [usize; 4] = [1, 24, 96, 256];
    const LAYOUT: [usize; 4] = [1, 24, 96, 256];
    const RECS: [usize; 4] = [1, 2, 4, 8];
    const SEG_CELLS: [usize; 4] = [1, 8, 32, 128];
    const SEG_TEXT: [usize; 4] = [1, 16, 64, 256];

    let hot = usize::from((columns ^ rows) & 0x07) + 1;
    let mix = columns.wrapping_mul(17).wrapping_add(rows.wrapping_mul(31));
    let caps = if mix & 0x03 == 0 {
        Caps::PRODUCT
    } else {
        let a = usize::from(mix >> 2);
        let b = usize::from(columns.rotate_left(3) ^ rows);
        Caps {
            block_text: TEXT[a & 3],
            block_attr: ATTR[(a >> 2) & 3],
            block_layout: LAYOUT[(a >> 4) & 3],
            block_records: RECS[b & 3],
            seg_cells: SEG_CELLS[(b >> 2) & 3],
            seg_text: SEG_TEXT[(b >> 4) & 3],
        }
    };
    ColdConfig {
        hot: Some(hot),
        caps,
    }
}

/// Run `data` as a script against a pane: its first two bytes pick the
/// starting size (and cold-store configuration), and the rest is PTY bytes,
/// with `0xff` and a call byte (and that call's two argument bytes) between
/// them.
pub fn term(data: &[u8]) {
    let [columns, rows, data @ ..] = data else {
        return;
    };
    with_cold_config(Some(fuzz_cold_config(*columns, *rows)), || {
        let mut harness = SyncGraphicsHarness::sized(
            usize::from(*columns) % 160 + 1,
            usize::from(*rows) % 48 + 1,
            TermConfig {
                scrolling_history: 200,
                ..TermConfig::default()
            },
            false,
        );
        let mut history = 200;
        let mut sent = 0usize;
        let mut read = Vec::new();
        let mut calls = 0;
        let mut bytes = data.iter().copied();
        while let Some(byte) = bytes.next() {
            if byte != CALL {
                read.push(byte);
                continue;
            }
            let Some(call) = bytes.next() else { break };
            if call == 0 {
                read.push(CALL);
                continue;
            }
            sent += read.len();
            harness.feed(&std::mem::take(&mut read));
            if calls == MAX_CALLS {
                continue;
            }
            calls += 1;
            let (a, b) = (bytes.next().unwrap_or(0), bytes.next().unwrap_or(0));
            match call % 6 {
                1 => harness.resize(usize::from(a) % 400 + 1, usize::from(b) % 120 + 1, history),
                2 => {
                    history = usize::from(a) * 16;
                    let options = TermConfig {
                        scrolling_history: history,
                        ..TermConfig::default()
                    };
                    lock(&harness.term).set_options(options);
                }
                3 => lock(&harness.term).scroll_display(Scroll::Delta(i32::from(a as i8))),
                4 => select(&harness.term, a, b),
                5 => search_within_bounds(&harness.term, PATTERNS[usize::from(a) % PATTERNS.len()]),
                _ => check(&harness.term),
            }
        }
        sent += read.len();
        harness.feed(&read);
        check(&harness.term);
        assert!(
            harness.processor.osc_raw_capacity() <= alacritty_terminal::vte::MAX_OSC_RAW_BYTES,
            "osc_raw capacity {} exceeded cap",
            harness.processor.osc_raw_capacity()
        );
        let replied: usize = harness
            .replies
            .try_iter()
            .filter_map(|event| match event {
                TermEvent::PtyWrite(reply) => Some(reply.len()),
                _ => None,
            })
            .sum();
        // A query of a few bytes may draw a reply of a few dozen; nothing should
        // answer more than that, however the queries are arranged.
        assert!(
            replied <= sent * 64 + 4096,
            "{replied} reply bytes for {sent} sent"
        );
    });
}

fn lock(term: &SharedTerm) -> std::sync::MutexGuard<'_, Term<EventProxy>> {
    term.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Select from one cell to another, of the kind `a` picks, and take its
/// text within [`SELECTION_CAP`].
fn select(term: &SharedTerm, a: u8, b: u8) {
    let mut term = lock(term);
    let (columns, rows) = (term.columns(), term.screen_lines());
    let history = term.grid().history_size();
    let kind = match a % 4 {
        0 => SelectionType::Simple,
        1 => SelectionType::Block,
        2 => SelectionType::Semantic,
        _ => SelectionType::Lines,
    };
    // From somewhere in history or on screen to somewhere on screen.
    let start = Point::new(
        Line(i32::from(a) % (rows + history) as i32 - history as i32),
        Column(usize::from(b) % columns),
    );
    let end = Point::new(
        Line(i32::from(b) % rows as i32),
        Column(usize::from(a) % columns),
    );
    let mut selection = Selection::new(kind, start, Side::Left);
    selection.update(end, Side::Right);
    term.selection = Some(selection);
    if let Ok(Some(text)) = selection_text_bounded(&term, SELECTION_CAP) {
        assert!(text.len() <= SELECTION_CAP, "{} selected bytes", text.len());
    }
}

fn search_within_bounds(term: &SharedTerm, pattern: &str) {
    let term = lock(term);
    let (columns, rows) = (term.columns(), term.screen_lines() as i32);
    let history = term.grid().history_size() as i32;
    let matches = crate::search::search(&term, pattern);
    assert!(matches.len() <= crate::search::MAX_SEARCH_MATCHES);
    for found in matches {
        assert!(
            (-history..rows).contains(&found.start.line)
                && (-history..rows).contains(&found.end.line)
                && found.start <= found.end
                && found.start.column < columns
                && found.end.column < columns,
            "{pattern:?} matched {found:?} in a {columns}x{rows} grid with {history} history"
        );
    }
}

/// What a pane must always hold.
fn check(term: &SharedTerm) {
    let term = lock(term);
    let (columns, rows) = (term.columns(), term.screen_lines());
    assert!(columns >= MIN_COLUMNS && rows >= MIN_SCREEN_LINES);
    let cursor = term.grid().cursor.point;
    assert!(
        (0..rows as i32).contains(&cursor.line.0) && cursor.column.0 < columns,
        "cursor {cursor:?} in a {columns}x{rows} grid"
    );
    if let Some(store) = term.grid().cold_store() {
        store.check_invariants();
    }
    if let Some(store) = term.primary_grid().cold_store() {
        store.check_invariants();
    }
    for link in crate::links::links(&term) {
        assert!(
            link.row < rows && link.start_col <= link.end_col && link.end_col < columns,
            "{link:?} in a {columns}x{rows} grid"
        );
    }
    let offset = term.grid().display_offset() as i32;
    let lines: Vec<i32> = (0..rows as i32).map(|row| row - offset).collect();
    let hints = crate::hints::detect_rows(term.grid(), &lines, columns);
    for hint in &hints {
        assert!(
            hint.row < rows && hint.start <= hint.end && hint.end < columns,
            "{hint:?} in a {columns}x{rows} grid"
        );
    }
    assert!(hints.is_sorted_by_key(|hint| (hint.row, hint.start)));
    if let Some(title) = term.title() {
        assert!(
            title.len() <= alacritty_terminal::term::MAX_TITLE_BYTES,
            "title length {} exceeded cap",
            title.len()
        );
    }
    assert!(
        term.title_stack_len() <= alacritty_terminal::term::TITLE_STACK_MAX_DEPTH,
        "title stack depth {} exceeded cap",
        term.title_stack_len()
    );
    assert!(
        term.title_stack_unique_bytes()
            <= (alacritty_terminal::term::TITLE_STACK_MAX_DEPTH + 1)
                * alacritty_terminal::term::MAX_TITLE_BYTES,
        "title stack unique bytes {} exceeded cap",
        term.title_stack_unique_bytes()
    );
}

#[cfg(test)]
mod tests {
    use kettle_test_support::mutate::{cases, save_seeds};

    use super::*;

    /// PTY output a pane commonly reads, and what stresses its bounds.
    fn streams() -> Vec<Vec<u8>> {
        vec![
            b"$ ls\r\nCargo.toml  src  https://example.com/a/b?c=d\r\n$ ".to_vec(),
            "wide \u{4e16}\u{754c} and e\u{301}\u{302} combining, \u{1f469}\u{200d}\u{1f4bb}\r\n".into(),
            b"\x1b[?1049h\x1b[2J\x1b[H\x1b[5;10Hmid\x1b[?1049l\x1b[?47h\x1b[?47l\x1b[?1047h\x1b[?1047l".to_vec(),
            b"\x1b[3;2r\x1b[?6h\x1b[10Bdown\x1b[0;0r\x1b[65535;1r\x1b[?6l\x1b[r".to_vec(),
            b"\x1b[1;2;3;4;5;6;7;8;9;10;11;12;13;14;15;16;17;18;19;20;21;22;23;24;25;26;27;28;29;30;31;32m".to_vec(),
            b"\x1b[65535C\x1b[65535B\x1b[65535@\x1b[65535P\x1b[65535X\x1b[65535L\x1b[65535M\x1bH\x1b[3g\x1b[65535I".to_vec(),
            b"\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\ \x1b]0;title\x07\x1b[c\x1b[>c\x1b[6n\x1b[?6n".to_vec(),
            b"\x1b_Ga=T,f=32,s=1,v=1;AAAA/w==\x1b\\\x1b[?2026h\x1b_Ga=T,f=32,s=1,v=1;AAAA/w==\x1b\\\x1b[?2026l".to_vec(),
            b"\x1bPq#0;2;100;0;0#0~~~~\x1b\\\x1b[2Ssrc/main.rs:12:4 error\r\n\x1b[2T".to_vec(),
            "\u{2029}\u{202e}rtl\u{202c} line\x1b[?7lno wrap at the edge of the line here\x1b[?7h".into(),
            // Enough wrapped, wide, and linked lines to spill past a 1..=8 row
            // hot ring into cold blocks before resize, scroll, selection, and search.
            "01\r\n02\r\n03\r\n04\r\n05\r\n06\r\n07\r\n08\r\n09\r\n10\r\n11 \u{754c}\u{754c} https://example.com/cold\r\n12 long wrapped line with spaces   \r\n"
                .into(),
        ]
    }

    #[test]
    fn mutated_pane_scripts_keep_the_pane_in_bounds() {
        let mut seeds = Vec::new();
        for stream in streams() {
            for (columns, rows) in [(79, 23), (1, 0), (3, 2)] {
                let mut seed = vec![columns, rows];
                seed.extend_from_slice(&stream);
                seeds.push(seed);
            }
            // The stream, then a resize, scrollback, a scroll, a selection
            // and a search, then the stream again.
            let mut calls = vec![39, 11];
            calls.extend_from_slice(&stream);
            calls.extend_from_slice(&[CALL, 1, 9, 5, CALL, 2, 1, 0, CALL, 3, 200, 0]);
            calls.extend_from_slice(&[CALL, 4, 1, 3, CALL, 5, 1, 0]);
            calls.extend_from_slice(&stream);
            seeds.push(calls);
        }
        let seeds: Vec<&[u8]> = seeds.iter().map(Vec::as_slice).collect();
        save_seeds("term", &seeds);
        for case in cases(&seeds, 300, 0x5eed_0201) {
            term(&case);
        }
    }

    /// The `term` target's first CI run: a scroll region below the top row,
    /// scrolled while the view was scrolled back, moved the display offset
    /// past the history, and link detection then read a row that was not
    /// there (`positive < self.len` in the grid's storage).
    #[test]
    fn a_partial_scroll_region_keeps_a_scrolled_back_view_in_history() {
        let crash: [&[u8]; 8] = [
            b"\x8d\x87\x1b\xff\xff1337;File=\xff)[3;2r\x1b[?6h\x1b[10Bdown\x1b",
            b"[0;0\x94\x94\x94\x94\x94\x94\x94\x94\x94[r\xff\x01\x09\x05\xff",
            b"\x02\x01\x00\xff\x03\xc8\x00\xff\x04\x01\x03\xff\x05\x01\x00\x1b",
            b"[3;\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00",
            b"\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00",
            b"\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00",
            b"\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x004r\x1b[\xff\xff",
            b"\x10\x00\x00\x11\x00Bdgo.toml  src3\x001\x01;5r\x1b[?6l\x1b[r",
        ];
        term(&crash.concat());
    }

    /// The first hour-long `term` campaign: a block selection whose start
    /// lands one column past a two-column row read past the row while its
    /// text was copied.
    #[test]
    fn a_block_selection_past_a_narrow_row_copies_safely() {
        let crash: [&[u8]; 8] = [
            b"O\xa8\xa8\xa8\xa8\xa8\xa8\xa8\xa8\xa8\xa8\xa8\xa8\xa8\xa8\xa8",
            b"\xa8\xa8\xa8\xa8\xa8\xa8\xa8\xa8\xa8\xa8\xa8\xa8\xa8\xa8z\xa8",
            b"\xa8\xa8\xa8\xa8\xa8\xa8B\x13]8\x00\x00\x00\x00;;https:/m/am/a/b",
            b"?c=d\x0d\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xfb\xff\xff\xff",
            b"\xff\xff\xff\xff\xff\xff\xff\x01\x00\xdf\x9end e\xcc\x81\xcc\x82",
            b" combining, \x0a$\xf0\x9f\x91\xa9\xe2w\x8d\xf0 \x9f\x92\x09E\x01",
            b"\xfd\xfe\xf7\xff\x03\xc8\x00\xff\x04=\x01xe0le.com\x1b\\link\x1b",
            b"]8;;\x1b\\ \x1b]0l\x1bti;et\x07[c\x1b[>c\x1b[6n\x1b[?6n",
        ];
        term(&crash.concat());
    }

    /// The checks are live: a cursor outside its grid fails them.
    #[test]
    fn a_cursor_outside_its_grid_fails_the_check() {
        let harness = SyncGraphicsHarness::sized(4, 2, TermConfig::default(), false);
        check(&harness.term);
        lock(&harness.term).grid_mut().cursor.point.column = Column(4);
        let term = harness.term.clone();
        assert!(std::panic::catch_unwind(move || check(&term)).is_err());
    }

    /// Repeating a character 65,535 times on a 4-column grid under 1-byte cold
    /// block caps seals a block every row and head-trims at the line cap on
    /// every scroll; both open-block resume and multi-block prefix eviction
    /// must stay O(1) per row rather than walking all sealed prefix blocks.
    #[test]
    fn repeating_an_open_line_under_tiny_caps_stays_bounded() {
        let input: [&[u8]; 9] = [
            b"\x03\x02\x1b[65535C\x1b[../65535B\x1b[65535",
            b"\x1b@[65535P\x1b[65535\xad\xe4AAAAAAA",
            b"mbinin\xd4, \x9f\x91\xa9\xe2\x80\x8d\xf0\x9f\x92wide ",
            b"\xe4\xb8\x96\xe7\x95\x8c and r\x1b[65535\xe5\x00b\x00",
            b"/.e\xcc\x81\xcc\x82\xcc\xbb combi\x13\x18ning, ",
            b";\xf0\x9f\x91\xa9\xe2\x80\xf0\x92\x9f\x8d\xbb\r\n",
            b"\xff\x01\x09\x05\xff\x02\x01\x00\xff535I\x03\xc8\x00",
            b"\xff\x04\x01\x03\xff\x05\x01\x00wide\xf0\x9f\x92\xb6",
            b"\r\n\xff\x01\x03\x02\x09",
        ];
        term(&input.concat());
    }

    #[test]
    fn fuzz_cold_config_covers_tiny_hot_ring_and_both_cap_modes() {
        let mut saw_product = false;
        let mut saw_tiny = false;
        let mut hots = [false; 9];
        for c in 0u8..=31 {
            for r in 0u8..=31 {
                let cfg = fuzz_cold_config(c, r);
                let hot = cfg.hot.expect("fixed tiny hot ring");
                assert!((1..=8).contains(&hot), "hot ring {hot} out of 1..=8");
                hots[hot] = true;
                if cfg.caps == Caps::PRODUCT {
                    saw_product = true;
                } else {
                    assert!(cfg.caps.block_text <= 256);
                    saw_tiny = true;
                }
            }
        }
        assert!(saw_product && saw_tiny);
        assert!(hots[1..=8].iter().all(|&seen| seen));
    }

    #[test]
    fn oversized_osc_sequences_and_title_stack_stay_bounded() {
        use alacritty_terminal::term::{
            MAX_OSC52_BASE64_BYTES, MAX_TITLE_BYTES, Osc52, TITLE_STACK_MAX_DEPTH,
        };
        use alacritty_terminal::vte::OSC_RAW_RETAIN_CAPACITY;
        use alacritty_terminal::vte::ansi::Handler as _;

        let mut harness = SyncGraphicsHarness::sized(
            80,
            24,
            TermConfig {
                osc52: Osc52::OnlyCopy,
                ..TermConfig::default()
            },
            false,
        );

        // 1a. Sub-2-MiB oversized OSC 2 title + 4096 title pushes: title is
        // truncated cleanly to MAX_TITLE_BYTES and all stack entries share one
        // Arc allocation instead of amplifying memory 4096x.
        let mut osc2_medium = Vec::with_capacity(512 * 1024 + 16);
        osc2_medium.extend_from_slice(b"\x1b]2;");
        osc2_medium.resize(osc2_medium.len() + 512 * 1024, b'T');
        osc2_medium.push(0x07);
        harness.feed(&osc2_medium);
        assert!(harness.processor.osc_raw_capacity() <= OSC_RAW_RETAIN_CAPACITY);

        let push_chunk = b"\x1b[22t".repeat(TITLE_STACK_MAX_DEPTH);
        harness.feed(&push_chunk);
        {
            let term = lock(&harness.term);
            assert_eq!(term.title().map(str::len), Some(MAX_TITLE_BYTES));
            assert_eq!(term.title_stack_len(), TITLE_STACK_MAX_DEPTH);
            assert_eq!(term.title_stack_unique_bytes(), MAX_TITLE_BYTES);
        }

        // 1b. Multi-MiB OSC 2 (> 2 MiB) + 4096 pushes: dropped cleanly at the
        // raw OSC cap without panicking or retaining the large buffer.
        let mut osc2_huge = Vec::with_capacity(3 * 1024 * 1024 + 16);
        osc2_huge.extend_from_slice(b"\x1b]2;");
        osc2_huge.resize(osc2_huge.len() + 3 * 1024 * 1024, b'H');
        osc2_huge.push(0x07);
        harness.feed(&osc2_huge);
        harness.feed(&push_chunk);
        assert!(harness.processor.osc_raw_capacity() <= OSC_RAW_RETAIN_CAPACITY);
        {
            let term = lock(&harness.term);
            assert_eq!(term.title().map(str::len), Some(MAX_TITLE_BYTES));
            assert_eq!(term.title_stack_len(), TITLE_STACK_MAX_DEPTH);
            assert_eq!(term.title_stack_unique_bytes(), MAX_TITLE_BYTES);
        }

        // 2. Unhandled multi-MiB OSC and sub-cap unhandled OSC shrink osc_raw.
        let mut unhandled_medium = Vec::with_capacity(512 * 1024 + 16);
        unhandled_medium.extend_from_slice(b"\x1b]999;");
        unhandled_medium.resize(unhandled_medium.len() + 512 * 1024, b'U');
        unhandled_medium.push(0x07);
        harness.feed(&unhandled_medium);
        assert!(harness.processor.osc_raw_capacity() <= OSC_RAW_RETAIN_CAPACITY);

        let mut unhandled_huge = Vec::with_capacity(3 * 1024 * 1024 + 16);
        unhandled_huge.extend_from_slice(b"\x1b]999;");
        unhandled_huge.resize(unhandled_huge.len() + 3 * 1024 * 1024, b'U');
        unhandled_huge.push(0x07);
        harness.feed(&unhandled_huge);
        assert!(harness.processor.osc_raw_capacity() <= OSC_RAW_RETAIN_CAPACITY);

        // 3. Oversized OSC 8 URI: sub-cap (64 KiB) marks cells refused with
        // zero budget charge; multi-MiB drops cleanly and shrinks osc_raw.
        let mut osc8_medium = Vec::with_capacity(64 * 1024 + 64);
        osc8_medium.extend_from_slice(b"\x1b]8;id=long;https://example.test/");
        osc8_medium.resize(osc8_medium.len() + 64 * 1024, b'a');
        osc8_medium.extend_from_slice(b"\x1b\\link\x1b]8;;\x1b\\");
        harness.feed(&osc8_medium);
        assert!(harness.processor.osc_raw_capacity() <= OSC_RAW_RETAIN_CAPACITY);
        {
            let term = lock(&harness.term);
            let link = term.grid()[Line(0)][Column(0)]
                .hyperlink()
                .expect("oversized OSC 8 keeps refused marker");
            assert!(link.is_refused());
            assert_eq!(link.uri(), "");
            assert_eq!(term.hyperlink_budget().used(), 0);
        }

        let mut osc8_huge = Vec::with_capacity(3 * 1024 * 1024 + 64);
        osc8_huge.extend_from_slice(b"\x1b]8;;https://example.test/");
        osc8_huge.resize(osc8_huge.len() + 3 * 1024 * 1024, b'a');
        osc8_huge.extend_from_slice(b"\x1b\\");
        harness.feed(&osc8_huge);
        assert!(harness.processor.osc_raw_capacity() <= OSC_RAW_RETAIN_CAPACITY);
        assert_eq!(lock(&harness.term).hyperlink_budget().used(), 0);

        // 4. Oversized OSC 52 payload: multi-MiB through parser and direct
        // handler call over MAX_OSC52_BASE64_BYTES emit no ClipboardStore event.
        while harness.replies.try_recv().is_ok() {}
        let mut osc52_huge = Vec::with_capacity(3 * 1024 * 1024 + 32);
        osc52_huge.extend_from_slice(b"\x1b]52;c;");
        osc52_huge.resize(osc52_huge.len() + 3 * 1024 * 1024, b'A');
        osc52_huge.push(0x07);
        harness.feed(&osc52_huge);
        assert!(harness.processor.osc_raw_capacity() <= OSC_RAW_RETAIN_CAPACITY);
        let direct_oversized = vec![b'A'; MAX_OSC52_BASE64_BYTES + 4];
        lock(&harness.term).clipboard_store(b'c', &direct_oversized);
        assert!(
            harness
                .replies
                .try_iter()
                .all(|event| !matches!(event, TermEvent::ClipboardStore(_, _))),
            "oversized OSC 52 must not emit ClipboardStore"
        );

        check(&harness.term);
    }
}
