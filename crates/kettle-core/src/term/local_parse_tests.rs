//! A large local echo is parsed a piece at a time: the reader takes the
//! graphics gate and `term` for one piece, then lets them go, so the window
//! can redraw and admit input in the middle of a pasted echo. The pieces are
//! one stream to the echo's parser, so the grid ends exactly as parsing the
//! message whole left it.

use super::fuzzing::SyncGraphicsHarness;
use super::*;
use alacritty_terminal::index::Line;

/// Eleven double-width characters (33 bytes of UTF-8) and CRLF: 35 bytes,
/// which do not divide a piece, so pieces end inside characters.
fn paste_line() -> String {
    format!("{}\r\n", "\u{754c}".repeat(11))
}

const PASTE_START: &[u8] = b"\x1b[200~";

/// What a bracketed paste of `lines` lines echoes.
fn echoed_paste(lines: usize) -> Vec<u8> {
    let mut bytes = PASTE_START.to_vec();
    bytes.extend(paste_line().repeat(lines).into_bytes());
    bytes.extend_from_slice(b"tail\x1b[201~");
    bytes
}

fn harness() -> SyncGraphicsHarness {
    let config = TermConfig {
        scrolling_history: 1_000,
        ..TermConfig::default()
    };
    SyncGraphicsHarness::sized(80, 24, config, false)
}

/// Run `parse` with the pane's parser, terminal and graphics context, as the
/// reader holds them for local output.
fn with_context<R>(
    pane: &mut SyncGraphicsHarness,
    parse: impl FnOnce(&mut Processor, &SharedTerm, &mut SyncGraphicsContext<'_>) -> R,
) -> R {
    let SyncGraphicsHarness {
        term,
        proxy,
        processor,
        extractor,
        deferred,
        active_alternate,
        images,
        virtuals,
        anims,
        relatives,
        inactive,
        geometry,
        hold,
        ..
    } = pane;
    let mut context = SyncGraphicsContext {
        hold,
        active_alternate,
        deferred,
        registries: GraphicsRegistries {
            inactive,
            images,
            virtuals,
            anims,
            relatives,
        },
        actions: GraphicsActionContext {
            inactive,
            images,
            virtuals,
            anims,
            relatives,
            geometry,
            proxy,
        },
        extractor,
    };
    parse(processor, term, &mut context)
}

/// Line feeds the grid has taken, evicted history included.
fn line_feeds(term: &Term<EventProxy>) -> usize {
    let grid = term.grid();
    usize::try_from(grid.history_origin()).unwrap()
        + grid.history_size()
        + usize::try_from(grid.cursor.point.line.0).unwrap()
}

fn assert_same_grid(whole: &Term<EventProxy>, pieces: &Term<EventProxy>) {
    // Indexing every row reads cold rows past the arena's bound.
    alacritty_terminal::grid::unbounded_cold_reads(true);
    let (a, b) = (whole.grid(), pieces.grid());
    assert_eq!(a.history_origin(), b.history_origin());
    assert_eq!(a.history_size(), b.history_size());
    assert_eq!(a.cursor.point, b.cursor.point);
    assert_eq!(a.cursor.template, b.cursor.template);
    assert_eq!(whole.mode(), pieces.mode());
    for line in a.topmost_line().0..=a.bottommost_line().0 {
        assert!(a[Line(line)] == b[Line(line)], "row {line} differs");
    }
}

#[test]
fn a_large_local_echo_takes_term_one_piece_at_a_time_and_parses_as_one_message() {
    let line = paste_line().len();
    let echo = echoed_paste(64 * LOCAL_PARSE_PIECE_BYTES / line);
    let pieces = echo.len().div_ceil(LOCAL_PARSE_PIECE_BYTES);
    assert!(pieces > 64);

    // The path before pieces: one parse of the whole message.
    let mut whole = harness();
    with_context(&mut whole, |processor, term, context| {
        advance_terminal_bytes(processor, term, &echo, context)
    });

    let mut piecewise = harness();
    let gate = Mutex::new(());
    let mut holds = 0;
    let mut parsed = Vec::new();
    with_context(&mut piecewise, |processor, term, context| {
        advance_local_bytes(
            processor,
            (term, &gate),
            &echo,
            context,
            |_| holds += 1,
            |_| {
                // Another thread can take both locks here, as a redraw, a
                // resize or a key would.
                let _gate = gate.try_lock().expect("gate free between pieces");
                let term = term.try_lock().expect("term free between pieces");
                parsed.push(PASTE_START.len() + line_feeds(&term) * line);
                true
            },
        )
    });
    assert_eq!(holds, pieces);
    assert_eq!(parsed.len(), pieces - 1);
    // Each hold parsed one piece: what the grid shows grew by a piece from
    // one hold to the next, give or take the line the piece ended in.
    let mut before = 0;
    for after in parsed {
        let grew = after - before;
        assert!(
            grew.abs_diff(LOCAL_PARSE_PIECE_BYTES) <= line,
            "one hold parsed about {grew} bytes"
        );
        before = after;
    }
    assert_same_grid(&whole.term.lock().unwrap(), &piecewise.term.lock().unwrap());
}

#[test]
fn a_local_parse_stops_between_pieces_when_asked() {
    let line = paste_line().len();
    let echo = echoed_paste(3 * LOCAL_PARSE_PIECE_BYTES / line);
    let mut pane = harness();
    let gate = Mutex::new(());
    let mut holds = 0;
    with_context(&mut pane, |processor, term, context| {
        advance_local_bytes(
            processor,
            (term, &gate),
            &echo,
            context,
            |_| holds += 1,
            |_| false,
        )
    });
    assert_eq!(holds, 1);
    assert!(line_feeds(&pane.term.lock().unwrap()) * line <= LOCAL_PARSE_PIECE_BYTES);
}

#[test]
fn empty_local_output_is_still_one_parse() {
    let mut pane = harness();
    let gate = Mutex::new(());
    let mut holds = 0;
    with_context(&mut pane, |processor, term, context| {
        advance_local_bytes(
            processor,
            (term, &gate),
            &[],
            context,
            |_| holds += 1,
            |_| unreachable!("one piece"),
        )
    });
    assert_eq!(holds, 1);
}

/// The reader parses local output and echoes through [`advance_local_bytes`],
/// and an echo from the input's own allocation rather than a copy of it.
#[test]
fn the_reader_parses_local_output_in_pieces() {
    let source = super::production_source();
    let reader_start = source
        .find(".name(\"kettle-pty-reader\"")
        .expect("PTY reader thread present");
    let reader_tail = &source[reader_start..];
    let reader = &reader_tail[..reader_tail
        .find("\n        Ok(Terminal {")
        .expect("PTY reader thread end")];
    let local = &reader[reader.find("if !from_child {").expect("local branch")..];
    let local = &local[..local.find("if local_stopped").expect("local branch end")];
    assert!(local.contains("advance_local_bytes("));
    assert!(!local.contains("advance_terminal_bytes("));
    let echo = &reader[reader
        .find("ParserInput::Echo(bytes, ack) =>")
        .expect("echo arm")..];
    let echo = &echo[..echo.find('}').expect("echo arm end")];
    assert!(!echo.contains("to_vec"), "an echo is not copied: {echo}");
}
