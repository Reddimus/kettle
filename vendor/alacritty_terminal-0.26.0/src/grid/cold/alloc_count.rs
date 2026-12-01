//! The test binary's global allocator: it counts, per thread, the
//! allocations a closure makes ([`allocations`], so a test can check that a
//! walk over a line allocates nothing per row) and the heap bytes the thread
//! holds ([`live`], so a test can compare what two grids keep).

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

pub struct Counting;

thread_local! {
    static COUNT: Cell<Option<u64>> = const { Cell::new(None) };
    static LIVE: Cell<isize> = const { Cell::new(0) };
}

fn count(bytes: isize) {
    let _ = COUNT.try_with(|c| {
        if let Some(n) = c.get()
            && bytes >= 0
        {
            c.set(Some(n + 1));
        }
    });
    let _ = LIVE.try_with(|live| live.set(live.get() + bytes));
}

// SAFETY: every call goes straight to `System`; counting touches only
// thread-local `Cell`s that need no allocation.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size() as isize);
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count(layout.size() as isize);
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count((new_size as isize - layout.size() as isize).max(0));
        if new_size < layout.size() {
            let _ =
                LIVE.try_with(|live| live.set(live.get() - (layout.size() - new_size) as isize));
        }
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let _ = LIVE.try_with(|live| live.set(live.get() - layout.size() as isize));
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// `f`'s result and the allocations it made on this thread.
pub fn allocations<R>(f: impl FnOnce() -> R) -> (R, u64) {
    COUNT.with(|c| c.set(Some(0)));
    let r = f();
    let n = COUNT.with(|c| c.replace(None)).unwrap_or(0);
    (r, n)
}

/// Heap bytes this thread holds (allocated less freed), as requested.
pub fn live() -> isize {
    LIVE.with(Cell::get)
}
