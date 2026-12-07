//! VT parser throughput over a whole stream: the PTY reader's extractor pass
//! (`feed_with_slices`), then `vte`'s state machine over every byte it
//! forwards, into a performer that only counts callbacks. kettle-core's
//! `stream` bench adds the terminal grid behind the parser; the difference
//! between the two is the cost of applying the stream to the grid.
//!
//! Run: `cargo bench -p kettle-vt --bench parse`.

mod common;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use kettle_test_support::perf_corpus::{self, MIB};
use kettle_vt::Extractor;

fn bench_parse(c: &mut Criterion) {
    let cases = [
        ("plain_flood", perf_corpus::plain_flood(MIB)),
        ("sgr_heavy", perf_corpus::sgr_heavy(MIB)),
        ("non_ascii_flood", perf_corpus::non_ascii_flood(MIB)),
        ("full_redraw", perf_corpus::full_redraw(187, 51, 100)),
    ];
    let mut g = c.benchmark_group("extract_and_parse");
    for (name, payload) in &cases {
        g.throughput(Throughput::Bytes(payload.len() as u64));
        g.bench_function(*name, |b| {
            let mut extractor = Extractor::new();
            let mut parser = vte::Parser::new();
            let mut tally = common::Tally::default();
            b.iter(|| common::extract_and_parse(&mut extractor, &mut parser, &mut tally, payload));
        });
    }
    g.finish();
}

criterion_group!(benches, bench_parse);
criterion_main!(benches);
