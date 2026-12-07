//! Extractor front-stage throughput benches. The extractor sits between the
//! 64KiB PTY reads and the alacritty VT parser, so its per-byte cost
//! multiplies into every throughput number kettle posts. The corpora come
//! from `kettle_test_support::perf_corpus`, which mirrors the cross-terminal
//! harness payloads from the archived
//! [`v3.3.0` generator](https://github.com/Reddimus/kettle/blob/v3.3.0/scripts/perf/gen-payloads.ps1):
//!
//! - `plain_flood`: pure ASCII text + newlines — the bulk-copy fast path.
//! - `sgr_heavy`: short colored runs (`ESC [3Xm word`) — many tiny
//!   pass-through escapes, the worst case for scan restarts.
//! - `osc_spam`: title + cwd + prompt-mark OSC sequences between text —
//!   exercises the sequence accumulator and finish path.
//! - `non_ascii_flood`: emoji + CJK prose — no escapes at all, but every byte
//!   of it is one the C1 control values live among: `0x90`/`0x9d`/`0x9f` are
//!   ordinary UTF-8 continuation bytes, and 🐝 (`F0 9F 90 9D`) carries three
//!   of them inside one character. An ASCII-only corpus cannot see a scan
//!   that treats those values as interesting and pays per non-ASCII
//!   character to decide they are not — which is how a pass-through scan
//!   turns quadratic on exactly the text most of the world types.
//!
//! Run: `cargo bench -p kettle-vt --bench extract`. Compare medians across
//! commits locally. CI gates the same workloads by instruction and
//! allocation count instead (`benches/gate.rs`), since wall-clock time on a
//! shared runner is too noisy to gate.

mod common;

use criterion::{BatchSize, Criterion, Throughput, criterion_group, criterion_main};
use kettle_test_support::perf_corpus::{self, MIB};

fn bench_extract(c: &mut Criterion) {
    let cases = [
        ("plain_flood", perf_corpus::plain_flood(MIB)),
        ("sgr_heavy", perf_corpus::sgr_heavy(MIB)),
        ("osc_spam", perf_corpus::osc_spam(MIB)),
        ("non_ascii_flood", perf_corpus::non_ascii_flood(MIB)),
    ];
    let mut g = c.benchmark_group("extractor_feed");
    for (name, payload) in &cases {
        g.throughput(Throughput::Bytes(payload.len() as u64));
        g.bench_function(*name, |b| b.iter(|| common::extract(payload)));
    }
    g.finish();
}

fn bench_relative_delete(c: &mut Criterion) {
    c.bench_function("kitty_delete/max_depth_relative_chain", |b| {
        b.iter_batched(
            common::maximum_depth_relative_chain,
            |mut state| state.feed(common::DELETE_ROOT),
            BatchSize::SmallInput,
        )
    });
}

criterion_group!(benches, bench_extract, bench_relative_delete);
criterion_main!(benches);
