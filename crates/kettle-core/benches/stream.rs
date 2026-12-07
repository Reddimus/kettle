//! Terminal output throughput through the PTY reader's text path: the
//! extractor, the VT parser, and the grid it updates, including scrollback
//! (the hot ring and the compressed cold blocks behind it). kettle-vt's
//! `parse` bench runs the same corpora without the grid.
//!
//! The terminal persists across iterations, so after the first one the
//! scrollback is full and every new line evicts the oldest: the steady state
//! of a long-running flood.
//!
//! Run: `cargo bench -p kettle-core --bench stream`.

mod common;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use kettle_test_support::perf_corpus::{self, MIB};

fn bench_stream(c: &mut Criterion) {
    let log: Vec<u8> = (0..12_000)
        .flat_map(|n| perf_corpus::log_line(n).into_bytes())
        .collect();
    let cases = [
        ("plain_flood", perf_corpus::plain_flood(MIB)),
        ("sgr_heavy", perf_corpus::sgr_heavy(MIB)),
        ("non_ascii_flood", perf_corpus::non_ascii_flood(MIB)),
        ("log", log),
        (
            "full_redraw",
            perf_corpus::full_redraw(common::COLS, common::ROWS, 100),
        ),
    ];
    let mut g = c.benchmark_group("stream");
    g.sample_size(20);
    for (name, payload) in &cases {
        g.throughput(Throughput::Bytes(payload.len() as u64));
        g.bench_function(*name, |b| {
            let mut stream = common::Stream::new(common::COLS, common::ROWS);
            b.iter(|| stream.feed(payload));
        });
    }
    g.finish();
}

criterion_group!(benches, bench_stream);
criterion_main!(benches);
