use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use alacritty_terminal::Term;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::Config as TermConfig;
use alacritty_terminal::vte::ansi::Processor;

use super::{
    LOCAL_OUTPUT_QUEUE_DEPTH, PTY_PUMP_QUEUE_DEPTH, ParserInput, SharedTerm, SyncFlushContext,
    SyncHold, publish_output_if_ready, receive_parser_input, receive_pty_chunk,
};
use crate::event::OutputWakeGate;
use crate::{EventProxy, Waker};

struct Size;

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        4
    }

    fn screen_lines(&self) -> usize {
        4
    }

    fn columns(&self) -> usize {
        40
    }
}

fn shared_term() -> SharedTerm {
    shared_term_with_events().0
}

fn shared_term_with_events() -> (SharedTerm, crossbeam_channel::Receiver<crate::TermEvent>) {
    let (tx, rx) = crossbeam_channel::unbounded();
    let proxy = EventProxy::new(tx, Arc::new(|| {}));
    let term = Arc::new(std::sync::Mutex::new(Term::new(
        TermConfig::default(),
        &Size,
        proxy,
    )));
    (term, rx)
}

#[test]
fn pending_sync_suppresses_generation_and_wake_until_close() {
    let term = shared_term();
    let mut processor: Processor = Processor::new();
    let generation = AtomicU64::new(0);
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_for_callback = wakes.clone();
    let output_wake = OutputWakeGate::new(Arc::new(move || {
        wakes_for_callback.fetch_add(1, Ordering::Relaxed);
    }));

    let hold = SyncHold::default();
    let parse = |processor: &mut Processor, bytes: &[u8]| {
        processor.advance(&mut *term.lock().unwrap(), bytes);
        hold.commit(processor.sync_timeout().sync_timeout().is_some());
    };
    parse(&mut processor, b"\x1b[?2026hbuffered");
    assert!(!publish_output_if_ready(&hold, &generation, &output_wake));
    assert_eq!(generation.load(Ordering::Acquire), 0);
    assert_eq!(wakes.load(Ordering::Relaxed), 0);

    parse(&mut processor, b"\x1b[?2026l");
    assert!(publish_output_if_ready(&hold, &generation, &output_wake));
    assert_eq!(generation.load(Ordering::Acquire), 1);
    assert_eq!(wakes.load(Ordering::Relaxed), 1);
}

/// With no ESU and nothing more to read, the reader's wait times out at the
/// deadline and ends the update: the wake comes before any later chunk.
#[test]
fn omitted_sync_terminator_flushes_and_wakes_at_deadline() {
    let term = shared_term();
    let mut processor: Processor = Processor::new();
    let hold = SyncHold::default();
    {
        let mut term = term.lock().unwrap();
        processor.advance(&mut *term, b"\x1b[?2026h\x1b[2;3Hstale bottom text");
        hold.commit(true);
    }
    let deadline = processor
        .sync_timeout()
        .sync_timeout()
        .expect("DEC 2026 opened a synchronized update");

    let generation = Arc::new(AtomicU64::new(0));
    let (tx, rx) = crossbeam_channel::bounded(PTY_PUMP_QUEUE_DEPTH);
    let delay = deadline
        .saturating_duration_since(std::time::Instant::now())
        .saturating_add(std::time::Duration::from_millis(50));
    let published_first = generation.clone();
    let sender = std::thread::spawn(move || {
        std::thread::sleep(delay);
        // The timeout, not this chunk, ended the update.
        let before = published_first.load(Ordering::Acquire);
        tx.send(Some((1, b"x".to_vec(), 1))).unwrap();
        before
    });
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_for_callback = wakes.clone();
    let waker: Waker = Arc::new(move || {
        wakes_for_callback.fetch_add(1, Ordering::Relaxed);
    });
    let output_wake = OutputWakeGate::new(waker);
    let mut sync_flush = SyncFlushContext {
        hold: &hold,
        term: &term,
        out_gen: &generation,
        output_wake: &output_wake,
    };

    assert!(receive_pty_chunk(&mut processor, &rx, &mut sync_flush).is_some());
    assert_eq!(
        sender.join().unwrap(),
        1,
        "published before the chunk arrived"
    );
    assert!(processor.sync_timeout().sync_timeout().is_none());
    assert!(!hold.is_held());
    assert_eq!(generation.load(Ordering::Acquire), 1);
    assert_eq!(wakes.load(Ordering::Relaxed), 1);
}

#[test]
fn expired_sync_flushes_before_a_queued_chunk() {
    let term = shared_term();
    let mut processor: Processor = Processor::new();
    {
        let mut term = term.lock().unwrap();
        processor.advance(&mut *term, b"\x1b[?2026h\x1b[2;3Hexpired text");
    }
    let deadline = processor
        .sync_timeout()
        .sync_timeout()
        .expect("DEC 2026 opened a synchronized update");
    std::thread::sleep(
        deadline
            .saturating_duration_since(std::time::Instant::now())
            .saturating_add(std::time::Duration::from_millis(20)),
    );

    let (tx, rx) = crossbeam_channel::bounded(PTY_PUMP_QUEUE_DEPTH);
    tx.send(Some((7, b"next chunk".to_vec(), 10))).unwrap();
    let generation = AtomicU64::new(0);
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_for_callback = wakes.clone();
    let waker: Waker = Arc::new(move || {
        wakes_for_callback.fetch_add(1, Ordering::Relaxed);
    });
    let output_wake = OutputWakeGate::new(waker);
    let hold = SyncHold::default();
    let mut sync_flush = SyncFlushContext {
        hold: &hold,
        term: &term,
        out_gen: &generation,
        output_wake: &output_wake,
    };

    let chunk = receive_pty_chunk(&mut processor, &rx, &mut sync_flush)
        .expect("queued chunk is preserved after the flush");
    assert_eq!(chunk, (7, b"next chunk".to_vec(), 10));
    assert!(processor.sync_timeout().sync_timeout().is_none());
    assert_eq!(generation.load(Ordering::Acquire), 1);
    assert_eq!(wakes.load(Ordering::Relaxed), 1);
    assert_eq!(
        term.lock().unwrap().grid()[Point::new(Line(1), Column(2))].c,
        'e'
    );
}

/// Queries inside an update are answered as they are parsed; the timeout
/// then ends the update, so a query after it sees the mode reset.
#[test]
fn queries_answer_inside_the_update_and_the_timeout_resets_the_mode() {
    let (term, events) = shared_term_with_events();
    let mut processor: Processor = Processor::new();
    {
        let mut term = term.lock().unwrap();
        processor.advance(&mut *term, b"\x1b[?2026hAB\x1b[?2026$p\x1b[6n");
    }
    let deadline = processor
        .sync_timeout()
        .sync_timeout()
        .expect("DEC 2026 opened a synchronized update");
    let replies = || -> Vec<String> {
        events
            .try_iter()
            .filter_map(|event| match event {
                crate::TermEvent::PtyWrite(reply) => Some(reply),
                _ => None,
            })
            .collect()
    };
    assert_eq!(
        replies(),
        ["\x1b[?2026;1$y", "\x1b[1;3R"],
        "answered at once: inside the update, after AB"
    );
    std::thread::sleep(
        deadline
            .saturating_duration_since(std::time::Instant::now())
            .saturating_add(std::time::Duration::from_millis(20)),
    );

    let (tx, rx) = crossbeam_channel::bounded(PTY_PUMP_QUEUE_DEPTH);
    tx.send(Some((1, b"\x1b[?2026$p".to_vec(), 9))).unwrap();
    let generation = AtomicU64::new(0);
    let output_wake = OutputWakeGate::new(Arc::new(|| {}));
    let hold = SyncHold::default();
    let mut sync_flush = SyncFlushContext {
        hold: &hold,
        term: &term,
        out_gen: &generation,
        output_wake: &output_wake,
    };

    let (_, chunk, len) = receive_pty_chunk(&mut processor, &rx, &mut sync_flush)
        .expect("queued chunk is preserved after the flush");
    assert!(replies().is_empty(), "nothing was held back");
    assert_eq!(generation.load(Ordering::Acquire), 1);
    processor.advance(&mut *term.lock().unwrap(), &chunk[..len]);
    assert_eq!(
        replies(),
        ["\x1b[?2026;2$y"],
        "the timeout ended the update"
    );
}

#[test]
fn sync_eof_flushes_without_waiting_for_the_deadline() {
    let term = shared_term();
    let mut processor: Processor = Processor::new();
    {
        let mut term = term.lock().unwrap();
        processor.advance(&mut *term, b"\x1b[?2026h\x1b[2;3Hfinal text");
    }

    let (tx, rx) = crossbeam_channel::bounded(PTY_PUMP_QUEUE_DEPTH);
    tx.send(None).unwrap();
    let generation = AtomicU64::new(0);
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_for_callback = wakes.clone();
    let waker: Waker = Arc::new(move || {
        wakes_for_callback.fetch_add(1, Ordering::Relaxed);
    });
    let output_wake = OutputWakeGate::new(waker);
    let hold = SyncHold::default();
    let mut sync_flush = SyncFlushContext {
        hold: &hold,
        term: &term,
        out_gen: &generation,
        output_wake: &output_wake,
    };

    assert!(receive_pty_chunk(&mut processor, &rx, &mut sync_flush).is_none());
    assert!(processor.sync_timeout().sync_timeout().is_none());
    assert_eq!(generation.load(Ordering::Acquire), 1);
    assert_eq!(wakes.load(Ordering::Relaxed), 1);
    assert_eq!(
        term.lock().unwrap().grid()[Point::new(Line(1), Column(2))].c,
        'f'
    );
}

#[test]
fn local_output_waits_for_earlier_reads_and_a_closed_channel_is_skipped() {
    let term = shared_term();
    let mut processor: Processor = Processor::new();
    let generation = AtomicU64::new(0);
    let output_wake = OutputWakeGate::new(Arc::new(|| {}));
    let hold = SyncHold::default();
    let mut sync_flush = SyncFlushContext {
        hold: &hold,
        term: &term,
        out_gen: &generation,
        output_wake: &output_wake,
    };
    let (raw_tx, raw_rx) = crossbeam_channel::bounded(PTY_PUMP_QUEUE_DEPTH);
    let (local_tx, mut local_rx) = crossbeam_channel::bounded(LOCAL_OUTPUT_QUEUE_DEPTH);
    let mut pending = None;
    let mut receive = |pending: &mut Option<_>, local_rx: &mut _, handled| {
        receive_parser_input(
            &mut processor,
            &raw_rx,
            local_rx,
            pending,
            handled,
            &mut sync_flush,
        )
    };

    // Read 3 finished before the request, so it comes first even though
    // the request is also ready. `select!` picks at random, so repeat.
    for _ in 0..16 {
        raw_tx.send(Some((3, b"queued".to_vec(), 6))).unwrap();
        local_tx
            .send((3, super::LocalPayload::Output(b"\x1bc".to_vec())))
            .unwrap();
        let first = receive(&mut pending, &mut local_rx, 2);
        assert!(matches!(first, Some(ParserInput::Pty(3, _, 6))));
        let second = receive(&mut pending, &mut local_rx, 3);
        assert!(matches!(second, Some(ParserInput::Local(bytes)) if bytes == b"\x1bc"));
    }

    // A request whose reads are all handled goes straight through.
    local_tx
        .send((3, super::LocalPayload::Output(b"\x1b[3J".to_vec())))
        .unwrap();
    assert!(matches!(
        receive(&mut pending, &mut local_rx, 3),
        Some(ParserInput::Local(bytes)) if bytes == b"\x1b[3J"
    ));

    // Dropping the `Terminal` closes the local channel. The child's output
    // must keep arriving, and EOF must still end the reader.
    drop(local_tx);
    raw_tx.send(Some((4, b"tail".to_vec(), 4))).unwrap();
    assert!(matches!(
        receive(&mut pending, &mut local_rx, 3),
        Some(ParserInput::Pty(4, _, 4))
    ));
    raw_tx.send(None).unwrap();
    assert!(receive(&mut pending, &mut local_rx, 4).is_none());
}

#[test]
fn split_sync_terminator_arriving_before_deadline_does_not_force_flush() {
    let term = shared_term();
    let mut processor: Processor = Processor::new();
    {
        let mut term = term.lock().unwrap();
        processor.advance(&mut *term, b"\x1b[?2026h\x1b[2;3Hupdated");
    }
    let (tx, rx) = crossbeam_channel::bounded(PTY_PUMP_QUEUE_DEPTH);
    tx.send(Some((8, b"\x1b[?2026l".to_vec(), 8))).unwrap();
    let generation = AtomicU64::new(0);
    let waker: Waker = Arc::new(|| panic!("no timeout wake expected"));
    let output_wake = OutputWakeGate::new(waker);
    let hold = SyncHold::default();
    let mut sync_flush = SyncFlushContext {
        hold: &hold,
        term: &term,
        out_gen: &generation,
        output_wake: &output_wake,
    };

    let (read_generation, close, close_len) =
        receive_pty_chunk(&mut processor, &rx, &mut sync_flush).expect("close sequence received");
    assert_eq!(read_generation, 8);
    processor.advance(&mut *term.lock().unwrap(), &close[..close_len]);

    assert!(processor.sync_timeout().sync_timeout().is_none());
    assert_eq!(generation.load(Ordering::Acquire), 0);
}

#[test]
fn pty_pump_queue_has_a_hard_capacity() {
    let (tx, _rx) = crossbeam_channel::bounded(PTY_PUMP_QUEUE_DEPTH);
    for _ in 0..PTY_PUMP_QUEUE_DEPTH {
        tx.try_send(Some(vec![0; 1])).unwrap();
    }
    assert!(matches!(
        tx.try_send(Some(vec![0; 1])),
        Err(crossbeam_channel::TrySendError::Full(_))
    ));
}

/// A repeated BSU keeps moving the parser's deadline, but the frame hold it
/// began still runs out on time: the pane publishes its live grid while the
/// update stays open.
#[test]
fn a_frame_hold_runs_out_while_a_repeated_bsu_keeps_the_update_open() {
    let term = shared_term();
    let mut processor: Processor = Processor::new();
    let hold = SyncHold::default();
    let parse = |processor: &mut Processor, bytes: &[u8]| {
        processor.advance(&mut *term.lock().unwrap(), bytes);
        hold.commit(processor.sync_timeout().sync_timeout().is_some());
    };
    parse(&mut processor, b"\x1b[?2026hA");
    let hold_deadline = hold.deadline().expect("the update holds the frame");
    std::thread::sleep(super::sync_hold::SYNC_UPDATE_TIMEOUT * 2 / 3);
    parse(&mut processor, b"\x1b[?2026hB");
    assert!(hold.is_held());
    assert_eq!(
        hold.deadline(),
        Some(hold_deadline),
        "a BSU keeps the start"
    );
    let update_deadline = processor.sync_timeout().sync_timeout().unwrap();
    assert!(update_deadline > hold_deadline);

    // Between the two deadlines, with room on both sides.
    let send_at = hold_deadline + (update_deadline - hold_deadline) / 2;
    let (tx, rx) = crossbeam_channel::bounded(PTY_PUMP_QUEUE_DEPTH);
    let delay = send_at.saturating_duration_since(std::time::Instant::now());
    let sender = std::thread::spawn(move || {
        std::thread::sleep(delay);
        tx.send(Some((1, b"C".to_vec(), 1))).unwrap();
    });
    let generation = AtomicU64::new(0);
    let output_wake = OutputWakeGate::new(Arc::new(|| {}));
    let mut sync_flush = SyncFlushContext {
        hold: &hold,
        term: &term,
        out_gen: &generation,
        output_wake: &output_wake,
    };

    let chunk = receive_pty_chunk(&mut processor, &rx, &mut sync_flush);
    sender.join().unwrap();
    assert_eq!(chunk, Some((1, b"C".to_vec(), 1)));
    assert!(std::time::Instant::now() >= hold_deadline);
    assert!(!hold.is_held());
    // A slow machine may also pass the update's own deadline.
    if std::time::Instant::now() < update_deadline {
        assert_eq!(
            generation.load(Ordering::Acquire),
            1,
            "the run-out published"
        );
        assert!(
            processor.sync_timeout().sync_timeout().is_some(),
            "only the hold ended"
        );
    }
    // Parses inside the same update stay released.
    parse(&mut processor, b"C");
    if processor.sync_timeout().sync_timeout().is_some() {
        assert!(!hold.is_held());
    }
    // An update that ends and another that opens in one parse is still
    // released; a read that ends outside an update, once published, ends
    // the hold, and the next update holds again.
    parse(&mut processor, b"\x1b[?2026l\x1b[?2026hD");
    assert!(!hold.is_held());
    parse(&mut processor, b"\x1b[?2026l");
    assert!(publish_output_if_ready(&hold, &generation, &output_wake));
    parse(&mut processor, b"\x1b[?2026hE");
    assert!(hold.is_held(), "the next update holds again");
}

/// A resize ends the open update: the pane drops its hold at once, and the
/// reader ends the parser's update before it parses anything after it.
#[test]
fn a_resize_ends_the_open_update_before_the_next_parse() {
    let mut harness =
        super::fuzzing::SyncGraphicsHarness::sized(8, 2, TermConfig::default(), false);
    harness.feed(b"\x1b[?2026hAB");
    assert!(harness.hold.is_held());
    assert!(harness.processor.sync_timeout().sync_timeout().is_some());

    harness.hold.end_for_resize();
    assert!(!harness.hold.is_held(), "released at once");
    harness.feed(b"\x1b[?2026$p");
    assert!(harness.processor.sync_timeout().sync_timeout().is_none());
    assert!(!harness.hold.is_held());
    let replies: Vec<String> = harness
        .replies
        .try_iter()
        .filter_map(|event| match event {
            crate::TermEvent::PtyWrite(reply) => Some(reply),
            _ => None,
        })
        .collect();
    assert_eq!(replies, ["\x1b[?2026;2$y"], "the update had ended");
    let term = harness.term.lock().unwrap();
    assert_eq!(term.grid()[Point::new(Line(0), Column(1))].c, 'B');
}

/// The extractor splits a read around the controls it handles, so a read
/// that ends one update, reports progress and opens the next parses outside
/// and then inside an update. Until a read ends outside every update and is
/// published, the hold keeps its start, so a stream of such reads still runs
/// out on time instead of freezing the pane.
#[test]
fn reads_split_between_back_to_back_updates_still_run_out() {
    let mut harness =
        super::fuzzing::SyncGraphicsHarness::sized(8, 2, TermConfig::default(), false);
    let generation = AtomicU64::new(0);
    let output_wake = OutputWakeGate::new(Arc::new(|| {}));
    harness.feed(b"\x1b[?2026hA");
    let deadline = harness.hold.deadline().expect("the update holds the pane");
    for frame in 0..3 {
        harness.feed(b"\x1b[?2026l\x1b]9;4;1;40\x1b\\\x1b[?2026hB");
        // What the reader does at the end of each read.
        assert!(!publish_output_if_ready(
            &harness.hold,
            &generation,
            &output_wake
        ));
        assert!(harness.hold.is_held(), "frame {frame}");
        assert_eq!(harness.hold.deadline(), Some(deadline), "frame {frame}");
    }

    let (tx, rx) = crossbeam_channel::bounded(PTY_PUMP_QUEUE_DEPTH);
    let delay = deadline
        .saturating_duration_since(std::time::Instant::now())
        .saturating_add(std::time::Duration::from_millis(20));
    let sender = std::thread::spawn(move || {
        std::thread::sleep(delay);
        tx.send(Some((1, b"C".to_vec(), 1))).unwrap();
    });
    let mut sync_flush = SyncFlushContext {
        hold: &harness.hold,
        term: &harness.term,
        out_gen: &generation,
        output_wake: &output_wake,
    };
    assert!(receive_pty_chunk(&mut harness.processor, &rx, &mut sync_flush).is_some());
    sender.join().unwrap();
    assert!(generation.load(Ordering::Acquire) >= 1, "the hold ran out");
    assert!(!harness.hold.is_held());
}
