//! The workload runner behind the performance gate (`scripts/perf/gate.py`).
//!
//! A crate's `benches/gate.rs` installs [`CountingAlloc`] as its global
//! allocator and hands its workloads to [`main`]. Each workload is set up and
//! run once to warm its caches, then its measured iterations run inside one
//! call of a function named `kettle_perf_gate_measured`. Under
//! `valgrind --tool=callgrind --toggle-collect='*kettle_perf_gate_measured*'`
//! callgrind counts only those instructions, never setup or warm-up, and the
//! allocator counts only what that region allocates. Both numbers are exact
//! for one binary on one platform, which is what lets the gate hold a tight
//! tolerance on a shared CI runner, where wall-clock time cannot.
//!
//! The binary takes:
//!
//! - `--list`: one tab-separated line per workload: name, measured
//!   iterations, input bytes per iteration.
//! - `--run NAME [--samples N]`: one JSON line of the measured region's
//!   counts, and the fastest of `N` timed samples (default 1).
//! - anything else, as `cargo bench` passes it: every workload whose name
//!   contains the first free argument, timed natively, as a table. Without
//!   `--bench`, as `cargo test --benches` runs it, each workload runs once,
//!   as a smoke test.

use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// A [`System`] allocator that counts allocations, allocated bytes and the
/// peak of live bytes. Install it with `#[global_allocator]`.
pub struct CountingAlloc;

static ALLOCS: AtomicU64 = AtomicU64::new(0);
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

fn grew(by: usize) {
    let live = LIVE.fetch_add(by, Ordering::Relaxed) + by;
    PEAK.fetch_max(live, Ordering::Relaxed);
}

fn allocated(size: usize) {
    ALLOCS.fetch_add(1, Ordering::Relaxed);
    ALLOC_BYTES.fetch_add(size as u64, Ordering::Relaxed);
    grew(size);
}

// SAFETY: every method forwards its arguments unchanged to `System` and
// returns its result; the counters are plain atomics and never touch the
// memory being managed.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller upholds `GlobalAlloc::alloc`'s contract.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            allocated(layout.size());
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller upholds `GlobalAlloc::alloc_zeroed`'s contract.
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            allocated(layout.size());
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller upholds `GlobalAlloc::dealloc`'s contract.
        unsafe { System.dealloc(ptr, layout) };
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller upholds `GlobalAlloc::realloc`'s contract.
        let new = unsafe { System.realloc(ptr, layout, new_size) };
        if !new.is_null() {
            // A realloc counts as an allocation of its new size, as DHAT
            // counts it, since it may move the block.
            ALLOCS.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(new_size as u64, Ordering::Relaxed);
            if new_size >= layout.size() {
                grew(new_size - layout.size());
            } else {
                LIVE.fetch_sub(layout.size() - new_size, Ordering::Relaxed);
            }
        }
        new
    }
}

/// What a measured region allocated.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AllocCounts {
    /// Allocations, reallocations included.
    pub allocs: u64,
    /// Bytes requested by those allocations.
    pub bytes: u64,
    /// The most bytes live at once above what was live when the region
    /// began.
    pub peak_live: u64,
    /// Bytes still live when the region ended, less those live when it
    /// began; negative when the region freed what setup allocated.
    pub retained: i64,
}

struct Region {
    allocs: u64,
    bytes: u64,
    live: usize,
}

fn begin_region() -> Region {
    let live = LIVE.load(Ordering::Relaxed);
    PEAK.store(live, Ordering::Relaxed);
    Region {
        allocs: ALLOCS.load(Ordering::Relaxed),
        bytes: ALLOC_BYTES.load(Ordering::Relaxed),
        live,
    }
}

fn end_region(region: Region) -> AllocCounts {
    let live = LIVE.load(Ordering::Relaxed);
    AllocCounts {
        allocs: ALLOCS.load(Ordering::Relaxed) - region.allocs,
        bytes: ALLOC_BYTES.load(Ordering::Relaxed) - region.bytes,
        peak_live: PEAK.load(Ordering::Relaxed).saturating_sub(region.live) as u64,
        retained: live as i64 - region.live as i64,
    }
}

/// One gated workload.
pub struct Workload {
    /// `<crate>/<group>/<case>`, unique across the gate.
    pub name: &'static str,
    /// Iterations in the measured region. Counts are exact, so this only has
    /// to amortize one-off growth, such as a cache filling.
    pub iterations: u32,
    /// Input bytes one iteration consumes, for throughput; 0 when none.
    pub bytes: u64,
    /// Builds the workload's state and returns one iteration of it. It runs
    /// before the measured region, and the iteration runs once more as
    /// warm-up before it.
    pub setup: fn() -> Box<dyn FnMut()>,
}

/// The measured region. The name is what the gate's callgrind
/// `--toggle-collect` pattern matches, so it must stay unique and never be
/// inlined.
#[inline(never)]
fn kettle_perf_gate_measured(iteration: &mut dyn FnMut(), iterations: u32) {
    for _ in 0..black_box(iterations) {
        iteration();
    }
}

struct Measured {
    counts: AllocCounts,
    best: Duration,
}

fn measure(workload: &Workload, samples: u32) -> Measured {
    let mut iteration = (workload.setup)();
    iteration();
    let region = begin_region();
    let start = Instant::now();
    kettle_perf_gate_measured(&mut *iteration, workload.iterations);
    let mut best = start.elapsed();
    let counts = end_region(region);
    for _ in 1..samples {
        let start = Instant::now();
        kettle_perf_gate_measured(&mut *iteration, workload.iterations);
        best = best.min(start.elapsed());
    }
    Measured { counts, best }
}

fn json_line(workload: &Workload, measured: &Measured) -> String {
    let AllocCounts {
        allocs,
        bytes,
        peak_live,
        retained,
    } = measured.counts;
    format!(
        "{{\"name\":\"{}\",\"iterations\":{},\"bytes\":{},\"allocs\":{allocs},\
         \"alloc_bytes\":{bytes},\"peak_live_bytes\":{peak_live},\
         \"retained_bytes\":{retained},\"best_ns\":{}}}",
        workload.name,
        workload.iterations,
        workload.bytes,
        measured.best.as_nanos()
    )
}

fn table_row(workload: &Workload, measured: &Measured) -> String {
    let iterations = f64::from(workload.iterations);
    let per_iteration = measured.best.as_secs_f64() / iterations;
    let throughput = if workload.bytes > 0 && per_iteration > 0.0 {
        format!(
            "{:>9.1} MiB/s",
            workload.bytes as f64 / per_iteration / f64::from(1 << 20)
        )
    } else {
        String::new()
    };
    format!(
        "{:<48} {:>12.3} us/iter {throughput:>15}  {:>10.1} allocs/iter  {:>12.0} B/iter",
        workload.name,
        per_iteration * 1e6,
        measured.counts.allocs as f64 / iterations,
        measured.counts.bytes as f64 / iterations,
    )
}

/// Run the command line against `workloads`; see the module docs.
pub fn main(workloads: &[Workload]) -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| {
        args.iter()
            .position(|arg| arg == name)
            .and_then(|at| args.get(at + 1))
    };
    if args.iter().any(|arg| arg == "--list") {
        for workload in workloads {
            println!(
                "{}\t{}\t{}",
                workload.name, workload.iterations, workload.bytes
            );
        }
        return ExitCode::SUCCESS;
    }
    if let Some(name) = flag("--run") {
        let Some(workload) = workloads.iter().find(|workload| workload.name == name) else {
            eprintln!("no workload named {name}");
            return ExitCode::FAILURE;
        };
        let samples = match flag("--samples").map(|value| value.parse::<u32>()) {
            None => 1,
            Some(Ok(samples)) if samples > 0 => samples,
            Some(_) => {
                eprintln!("--samples takes a positive count");
                return ExitCode::FAILURE;
            }
        };
        println!("{}", json_line(workload, &measure(workload, samples)));
        return ExitCode::SUCCESS;
    }
    // `cargo bench` passes `--bench` and an optional name filter.
    let samples = if args.iter().any(|arg| arg == "--bench") {
        10
    } else {
        1
    };
    let filter = args
        .iter()
        .find(|arg| !arg.starts_with('-'))
        .map_or("", String::as_str);
    for workload in workloads.iter().filter(|w| w.name.contains(filter)) {
        println!("{}", table_row(workload, &measure(workload, samples)));
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_region_counts_only_its_own_allocations() {
        // The test binary's allocator is the system one, so this checks the
        // bookkeeping through the same functions the allocator calls.
        let region = begin_region();
        allocated(100);
        allocated(28);
        grew(4);
        LIVE.fetch_sub(132, Ordering::Relaxed);
        let counts = end_region(region);
        assert_eq!(counts.allocs, 2);
        assert_eq!(counts.bytes, 128);
        assert_eq!(counts.peak_live, 132);
        assert_eq!(counts.retained, 0);
    }

    #[test]
    fn the_json_line_names_every_counted_field() {
        let workload = Workload {
            name: "test/case",
            iterations: 3,
            bytes: 7,
            setup: || Box::new(|| {}),
        };
        let line = json_line(
            &workload,
            &Measured {
                counts: AllocCounts {
                    allocs: 1,
                    bytes: 2,
                    peak_live: 3,
                    retained: -4,
                },
                best: Duration::from_nanos(5),
            },
        );
        assert_eq!(
            line,
            "{\"name\":\"test/case\",\"iterations\":3,\"bytes\":7,\"allocs\":1,\
             \"alloc_bytes\":2,\"peak_live_bytes\":3,\"retained_bytes\":-4,\"best_ns\":5}"
        );
    }
}
