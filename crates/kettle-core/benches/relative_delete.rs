//! Core-registry benchmark for Kitty relative-placement deletion.
//!
//! This is separate from kettle-vt's decoder-state benchmark. The fixture has
//! the same `RelEntry` map shape used by the terminal reader and synchronized
//! graphics replay paths. Setup is outside the timed section.

mod common;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};

fn bench_core_relative_delete(c: &mut Criterion) {
    c.bench_function("kitty_delete/core_registry_max_depth_relative_chain", |b| {
        b.iter_batched(
            common::maximum_depth_core_registry,
            |mut relatives| common::cascade_from_root(&mut relatives),
            BatchSize::SmallInput,
        )
    });
}

criterion_group!(benches, bench_core_relative_delete);
criterion_main!(benches);
