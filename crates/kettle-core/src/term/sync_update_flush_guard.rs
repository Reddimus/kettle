use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use alacritty_terminal::Term;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::Config as TermConfig;
use alacritty_terminal::vte::ansi::Processor;

use super::{
    GraphicsEvent, ImageHistoryPruner, LOCAL_OUTPUT_QUEUE_DEPTH, PTY_PUMP_QUEUE_DEPTH, ParserInput,
    SharedTerm, SyncFlushContext, SyncGraphicsDispatch, SyncHold, publish_output_if_ready,
    receive_parser_input, receive_pty_chunk,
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

fn image_pruning_fixture() -> (crate::Images, ImageHistoryPruner) {
    (
        Arc::new(Mutex::new(Vec::new())),
        ImageHistoryPruner::default(),
    )
}

fn ignore_sync_graphics(_: SyncGraphicsDispatch<'_>) {}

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

#[test]
fn omitted_sync_terminator_flushes_and_wakes_at_deadline() {
    let term = shared_term();
    let mut processor: Processor = Processor::new();
    {
        let mut term = term.lock().unwrap();
        processor.advance(&mut *term, b"\x1b[?2026h\x1b[2;3Hstale bottom text");
    }
    let deadline = processor
        .sync_timeout()
        .sync_timeout()
        .expect("DEC 2026 opened a synchronized update");

    let (tx, rx) = crossbeam_channel::bounded(PTY_PUMP_QUEUE_DEPTH);
    let delay = deadline
        .saturating_duration_since(std::time::Instant::now())
        .saturating_add(std::time::Duration::from_millis(20));
    let sender = std::thread::spawn(move || {
        std::thread::sleep(delay);
        tx.send(None).unwrap();
    });
    let generation = AtomicU64::new(0);
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_for_callback = wakes.clone();
    let waker: Waker = Arc::new(move || {
        wakes_for_callback.fetch_add(1, Ordering::Relaxed);
    });
    let output_wake = OutputWakeGate::new(waker);
    let (images, mut image_pruner) = image_pruning_fixture();
    let graphics_gate = Mutex::new(());
    let mut on_graphics = ignore_sync_graphics;
    let hold = SyncHold::default();
    let mut sync_flush = SyncFlushContext {
        hold: &hold,
        term: &term,
        images: &images,
        graphics_gate: &graphics_gate,
        image_pruner: &mut image_pruner,
        on_graphics: &mut on_graphics,
        out_gen: &generation,
        output_wake: &output_wake,
    };

    assert!(receive_pty_chunk(&mut processor, &rx, &mut sync_flush).is_none());
    sender.join().unwrap();
    assert!(processor.sync_timeout().sync_timeout().is_none());
    assert_eq!(generation.load(Ordering::Acquire), 1);
    assert_eq!(wakes.load(Ordering::Relaxed), 1);
    assert_eq!(
        term.lock().unwrap().grid()[Point::new(Line(1), Column(2))].c,
        's'
    );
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
    let (images, mut image_pruner) = image_pruning_fixture();
    let graphics_gate = Mutex::new(());
    let mut on_graphics = ignore_sync_graphics;
    let hold = SyncHold::default();
    let mut sync_flush = SyncFlushContext {
        hold: &hold,
        term: &term,
        images: &images,
        graphics_gate: &graphics_gate,
        image_pruner: &mut image_pruner,
        on_graphics: &mut on_graphics,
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

#[test]
fn expired_sync_answers_its_held_queries_in_order() {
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
    assert!(replies().is_empty(), "held until the update ends");
    std::thread::sleep(
        deadline
            .saturating_duration_since(std::time::Instant::now())
            .saturating_add(std::time::Duration::from_millis(20)),
    );

    let (tx, rx) = crossbeam_channel::bounded(PTY_PUMP_QUEUE_DEPTH);
    tx.send(Some((1, b"\x1b[?2026$p".to_vec(), 9))).unwrap();
    let generation = AtomicU64::new(0);
    let output_wake = OutputWakeGate::new(Arc::new(|| {}));
    let (images, mut image_pruner) = image_pruning_fixture();
    let graphics_gate = Mutex::new(());
    let mut on_graphics = ignore_sync_graphics;
    let hold = SyncHold::default();
    let mut sync_flush = SyncFlushContext {
        hold: &hold,
        term: &term,
        images: &images,
        graphics_gate: &graphics_gate,
        image_pruner: &mut image_pruner,
        on_graphics: &mut on_graphics,
        out_gen: &generation,
        output_wake: &output_wake,
    };

    let (_, chunk, len) = receive_pty_chunk(&mut processor, &rx, &mut sync_flush)
        .expect("queued chunk is preserved after the flush");
    assert_eq!(
        replies(),
        ["\x1b[?2026;1$y", "\x1b[1;3R"],
        "answered as asked: inside the update, after AB"
    );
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
    let (images, mut image_pruner) = image_pruning_fixture();
    let graphics_gate = Mutex::new(());
    let mut on_graphics = ignore_sync_graphics;
    let hold = SyncHold::default();
    let mut sync_flush = SyncFlushContext {
        hold: &hold,
        term: &term,
        images: &images,
        graphics_gate: &graphics_gate,
        image_pruner: &mut image_pruner,
        on_graphics: &mut on_graphics,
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
    let (images, mut image_pruner) = image_pruning_fixture();
    let graphics_gate = Mutex::new(());
    let mut on_graphics = ignore_sync_graphics;
    let hold = SyncHold::default();
    let mut sync_flush = SyncFlushContext {
        hold: &hold,
        term: &term,
        images: &images,
        graphics_gate: &graphics_gate,
        image_pruner: &mut image_pruner,
        on_graphics: &mut on_graphics,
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
fn sync_eof_applies_buffered_graphics_before_publishing_the_flush() {
    let term = shared_term();
    let mut processor: Processor = Processor::new();
    {
        let mut term = term.lock().unwrap();
        processor.advance(&mut *term, b"\x1b[?2026h\x1b[2J");
        assert!(
            term.take_graphics_events().events.is_empty(),
            "ED2 remains buffered until the synchronized update is flushed"
        );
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
    let (images, mut image_pruner) = image_pruning_fixture();
    let graphics_gate = Mutex::new(());
    let mut observed = Vec::new();
    let mut on_graphics = |dispatch: SyncGraphicsDispatch<'_>| {
        let SyncGraphicsDispatch::Batch(batch) = dispatch else {
            panic!("this fixture does not schedule synchronized graphics markers");
        };
        assert_eq!(
            generation.load(Ordering::Acquire),
            0,
            "graphics must apply before the output generation is published"
        );
        assert_eq!(
            wakes.load(Ordering::Relaxed),
            0,
            "graphics must apply before the render wake is published"
        );
        assert!(!batch.overflowed);
        observed.extend(batch.events);
    };
    let hold = SyncHold::default();
    let mut sync_flush = SyncFlushContext {
        hold: &hold,
        term: &term,
        images: &images,
        graphics_gate: &graphics_gate,
        image_pruner: &mut image_pruner,
        on_graphics: &mut on_graphics,
        out_gen: &generation,
        output_wake: &output_wake,
    };

    assert!(receive_pty_chunk(&mut processor, &rx, &mut sync_flush).is_none());
    assert_eq!(observed, vec![GraphicsEvent::EraseDisplay]);
    assert_eq!(generation.load(Ordering::Acquire), 1);
    assert_eq!(wakes.load(Ordering::Relaxed), 1);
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
    let (images, mut image_pruner) = image_pruning_fixture();
    let graphics_gate = Mutex::new(());
    let mut on_graphics = ignore_sync_graphics;
    let hold = SyncHold::default();
    let mut sync_flush = SyncFlushContext {
        hold: &hold,
        term: &term,
        images: &images,
        graphics_gate: &graphics_gate,
        image_pruner: &mut image_pruner,
        on_graphics: &mut on_graphics,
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
    let (images, mut image_pruner) = image_pruning_fixture();
    let graphics_gate = Mutex::new(());
    let mut on_graphics = ignore_sync_graphics;
    let mut sync_flush = SyncFlushContext {
        hold: &hold,
        term: &term,
        images: &images,
        graphics_gate: &graphics_gate,
        image_pruner: &mut image_pruner,
        on_graphics: &mut on_graphics,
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
    // released; a parse that ends outside an update rearms the hold.
    parse(&mut processor, b"\x1b[?2026l\x1b[?2026hD");
    assert!(!hold.is_held());
    parse(&mut processor, b"\x1b[?2026l");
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
