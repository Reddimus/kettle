//! kettle-vt's workloads for the performance gate (`scripts/perf/gate.py`,
//! described in `docs/testing/performance-gate.md`). `cargo bench -p kettle-vt --bench gate`
//! times them natively and prints their allocation counts.

mod common;

use std::hint::black_box;
use std::process::ExitCode;

use kettle_test_support::perf_corpus::{self, MIB};
use kettle_test_support::perf_gate::{CountingAlloc, Workload, main as run};
use kettle_vt::Extractor;

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

fn extract(payload: Vec<u8>) -> Box<dyn FnMut()> {
    Box::new(move || {
        black_box(common::extract(black_box(&payload)));
    })
}

fn parse(payload: Vec<u8>) -> Box<dyn FnMut()> {
    let mut extractor = Extractor::new();
    let mut parser = vte::Parser::new();
    let mut tally = common::Tally::default();
    Box::new(move || {
        common::extract_and_parse(&mut extractor, &mut parser, &mut tally, black_box(&payload));
        black_box(&tally);
    })
}

fn relative_delete() -> Box<dyn FnMut()> {
    // Each iteration deletes from a chain built beforehand, and the spent
    // states are dropped after the measured region, so only the delete is
    // counted. The warm-up and the gated region (1 + 10 iterations) never
    // refill; a later timing sample refills once, which only its own time
    // sees.
    const STATES: usize = 1 + 10;
    let build = || -> Vec<_> {
        (0..STATES)
            .map(|_| common::maximum_depth_relative_chain())
            .collect()
    };
    let mut fresh = build();
    let mut spent = Vec::with_capacity(STATES);
    Box::new(move || {
        if fresh.is_empty() {
            spent.clear();
            fresh = build();
        }
        let mut state = fresh.pop().expect("refilled above");
        black_box(state.feed(common::DELETE_ROOT));
        spent.push(state);
    })
}

const ONE_MIB: u64 = MIB as u64;

/// The redraw corpus: 100 repaints of the 187 x 51 benchmark pane.
fn redraw() -> Vec<u8> {
    perf_corpus::full_redraw(187, 51, 100)
}

fn main() -> ExitCode {
    let redraw_bytes = redraw().len() as u64;
    run(&[
        Workload {
            name: "vt/extract/plain_flood",
            iterations: 16,
            bytes: ONE_MIB,
            setup: || extract(perf_corpus::plain_flood(MIB)),
        },
        Workload {
            name: "vt/extract/sgr_heavy",
            iterations: 4,
            bytes: ONE_MIB,
            setup: || extract(perf_corpus::sgr_heavy(MIB)),
        },
        Workload {
            name: "vt/extract/osc_spam",
            iterations: 1,
            bytes: ONE_MIB,
            setup: || extract(perf_corpus::osc_spam(MIB)),
        },
        Workload {
            name: "vt/extract/non_ascii_flood",
            iterations: 16,
            bytes: ONE_MIB,
            setup: || extract(perf_corpus::non_ascii_flood(MIB)),
        },
        Workload {
            name: "vt/parse/plain_flood",
            iterations: 2,
            bytes: ONE_MIB,
            setup: || parse(perf_corpus::plain_flood(MIB)),
        },
        Workload {
            name: "vt/parse/sgr_heavy",
            iterations: 2,
            bytes: ONE_MIB,
            setup: || parse(perf_corpus::sgr_heavy(MIB)),
        },
        Workload {
            name: "vt/parse/non_ascii_flood",
            iterations: 2,
            bytes: ONE_MIB,
            setup: || parse(perf_corpus::non_ascii_flood(MIB)),
        },
        Workload {
            name: "vt/parse/full_redraw",
            iterations: 2,
            bytes: redraw_bytes,
            setup: || parse(redraw()),
        },
        Workload {
            name: "vt/kitty_delete/max_depth_relative_chain",
            iterations: 10,
            bytes: 0,
            setup: relative_delete,
        },
    ])
}
