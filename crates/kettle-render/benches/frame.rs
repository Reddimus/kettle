//! Frame cost on the CPU renderer, Linux's default backend, for one pane
//! filling a 1600x1000 window:
//!
//! - `snapshot/full_screen`: copying a full screen out of the terminal under
//!   its lock (`PaneSnapshot::capture`), the only part of a frame the PTY
//!   reader waits for.
//! - `frame/full_redraw`: every row changed since the last frame, so every
//!   row is shaped again before the frame is rasterized.
//! - `frame/scroll`: output scrolled one line, so all rows but one reuse a
//!   shaped line from the last frame.
//! - `frame/unchanged`: nothing changed; building the frame from cached
//!   rows, then rasterizing all of it. An offscreen frame has no damage
//!   tracking, so this is the raster floor.
//!
//! Run: `cargo bench -p kettle-render --features test-defaults --bench frame`
//! (the bench builds its overlay from `Overlay::default()`).

mod common;

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use kettle_render::PaneSnapshot;

fn bench_snapshot(c: &mut Criterion) {
    let frames = common::Frames::new();
    let term = common::redrawn_term(frames.cols, frames.rows);
    let mut snap = PaneSnapshot::default();
    c.bench_function("snapshot/full_screen", |b| {
        b.iter(|| {
            snap.capture(black_box(&term));
            black_box(&snap);
        })
    });
}

fn bench_frames(c: &mut Criterion) {
    let mut g = c.benchmark_group("frame");
    g.sample_size(30);
    let mut frames = common::Frames::new();
    let redraw = frames.redraw_snapshots(2);
    let mut n = 0usize;
    g.bench_function("full_redraw", |b| {
        b.iter(|| {
            n += 1;
            frames.draw(&redraw[n % 2])
        })
    });
    let scroll = frames.scroll_snapshots(64);
    let mut step = common::PingPong::new(scroll.len());
    g.bench_function("scroll", |b| b.iter(|| frames.draw(&scroll[step.next()])));
    g.bench_function("unchanged", |b| b.iter(|| frames.draw(&redraw[0])));
    g.finish();
}

criterion_group!(benches, bench_snapshot, bench_frames);
criterion_main!(benches);
