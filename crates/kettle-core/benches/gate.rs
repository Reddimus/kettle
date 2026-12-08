//! kettle-core's workloads for the performance gate (`scripts/perf/gate.py`,
//! described in `docs/testing/performance-gate.md`). `cargo bench -p kettle-core --bench gate`
//! times them natively and prints their allocation counts.

mod common;

use std::hint::black_box;
use std::process::ExitCode;

use kettle_core::diagram_sources;
use kettle_test_support::perf_corpus::{self, MIB};
use kettle_test_support::perf_gate::{CountingAlloc, Workload, main as run};

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

/// A stream that persists across iterations, so the measured ones run with
/// the scrollback already full.
fn stream(payload: Vec<u8>) -> Box<dyn FnMut()> {
    let mut stream = common::Stream::new(common::COLS, common::ROWS);
    Box::new(move || {
        stream.feed(black_box(&payload));
        black_box(&stream.term);
    })
}

fn log() -> Vec<u8> {
    (0..12_000)
        .flat_map(|n| perf_corpus::log_line(n).into_bytes())
        .collect()
}

fn redraw() -> Vec<u8> {
    perf_corpus::full_redraw(common::COLS, common::ROWS, 100)
}

/// 64 KiB, the smallest size the Criterion bench times: enough to show a
/// scan that stops being linear, and under valgrind far cheaper than the
/// mebibyte, whose large reallocations dominate a callgrind run.
const DIAGRAM_BYTES: usize = 64 * 1024;

fn diagram(unit: &'static str) -> Box<dyn FnMut()> {
    let text = common::diagram_text(unit, DIAGRAM_BYTES);
    Box::new(move || {
        let _ = black_box(diagram_sources(black_box(&text), Some(80)));
    })
}

fn relative_delete() -> Box<dyn FnMut()> {
    // As in kettle-vt's gate: registries built beforehand, dropped after.
    const REGISTRIES: usize = 1 + 10;
    let build = || -> Vec<_> {
        (0..REGISTRIES)
            .map(|_| common::maximum_depth_core_registry())
            .collect()
    };
    let mut fresh = build();
    let mut spent = Vec::with_capacity(REGISTRIES);
    Box::new(move || {
        if fresh.is_empty() {
            spent.clear();
            fresh = build();
        }
        let mut relatives = fresh.pop().expect("refilled above");
        black_box(common::cascade_from_root(&mut relatives));
        spent.push(relatives);
    })
}

const ONE_MIB: u64 = MIB as u64;

fn main() -> ExitCode {
    let log_bytes = log().len() as u64;
    let redraw_bytes = redraw().len() as u64;
    let [(front_matter, _), (directives, _)] = common::DIAGRAM_UNITS;
    let diagram_bytes = |unit: &str| common::diagram_text(unit, DIAGRAM_BYTES).len() as u64;
    run(&[
        Workload {
            name: "core/stream/plain_flood",
            iterations: 2,
            bytes: ONE_MIB,
            setup: || stream(perf_corpus::plain_flood(MIB)),
        },
        Workload {
            name: "core/stream/sgr_heavy",
            iterations: 2,
            bytes: ONE_MIB,
            setup: || stream(perf_corpus::sgr_heavy(MIB)),
        },
        Workload {
            name: "core/stream/non_ascii_flood",
            iterations: 2,
            bytes: ONE_MIB,
            setup: || stream(perf_corpus::non_ascii_flood(MIB)),
        },
        Workload {
            name: "core/stream/log",
            iterations: 2,
            bytes: log_bytes,
            setup: || stream(log()),
        },
        Workload {
            name: "core/stream/full_redraw",
            iterations: 2,
            bytes: redraw_bytes,
            setup: || stream(redraw()),
        },
        Workload {
            name: "core/diagram_copy/front_matter_64k",
            iterations: 4,
            bytes: diagram_bytes(front_matter),
            setup: || diagram(common::DIAGRAM_UNITS[0].1),
        },
        Workload {
            name: "core/diagram_copy/directives_64k",
            iterations: 4,
            bytes: diagram_bytes(directives),
            setup: || diagram(common::DIAGRAM_UNITS[1].1),
        },
        Workload {
            name: "core/kitty_delete/core_registry_max_depth_relative_chain",
            iterations: 10,
            bytes: 0,
            setup: relative_delete,
        },
    ])
}
