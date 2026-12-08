//! kettle-render's workloads for the performance gate
//! (`scripts/perf/gate.py`, described in `docs/testing/performance-gate.md`).
//! `cargo bench -p kettle-render --features test-defaults --bench gate`
//! times them natively and prints their allocation counts.
//!
//! The CPU rasterizer splits a large draw into bands, one thread each, up to
//! the host's available parallelism. The gate runs every workload on one
//! CPU, so there is one band and the counts do not depend on the runner.

mod common;

use std::hint::black_box;
use std::process::ExitCode;

use kettle_render::PaneSnapshot;
use kettle_test_support::perf_gate::{CountingAlloc, Workload, main as run};

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

fn snapshot() -> Box<dyn FnMut()> {
    let frames = common::Frames::new();
    let term = common::redrawn_term(frames.cols, frames.rows);
    let mut snap = PaneSnapshot::default();
    Box::new(move || {
        snap.capture(black_box(&term));
        black_box(&snap);
    })
}

fn full_redraw() -> Box<dyn FnMut()> {
    let mut frames = common::Frames::new();
    let snaps = frames.redraw_snapshots(2);
    let mut n = 0usize;
    Box::new(move || {
        n += 1;
        frames.draw(&snaps[n % 2]);
    })
}

fn scroll() -> Box<dyn FnMut()> {
    let mut frames = common::Frames::new();
    let snaps = frames.scroll_snapshots(16);
    let mut step = common::PingPong::new(snaps.len());
    Box::new(move || {
        frames.draw(&snaps[step.next()]);
    })
}

fn unchanged() -> Box<dyn FnMut()> {
    let mut frames = common::Frames::new();
    let snaps = frames.redraw_snapshots(1);
    Box::new(move || {
        frames.draw(&snaps[0]);
    })
}

fn main() -> ExitCode {
    run(&[
        Workload {
            name: "render/snapshot/full_screen",
            iterations: 20,
            bytes: 0,
            setup: snapshot,
        },
        Workload {
            name: "render/frame/full_redraw",
            iterations: 4,
            bytes: 0,
            setup: full_redraw,
        },
        Workload {
            name: "render/frame/scroll",
            iterations: 4,
            bytes: 0,
            setup: scroll,
        },
        Workload {
            name: "render/frame/unchanged",
            iterations: 4,
            bytes: 0,
            setup: unchanged,
        },
    ])
}
