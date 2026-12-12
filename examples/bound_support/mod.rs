use std::{
    alloc::{GlobalAlloc, Layout, System},
    hint::black_box,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
    time::Instant,
};

struct Counts;
static ALLOCS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);
#[global_allocator]
static ALLOCATOR: Counts = Counts;

// SAFETY: Delegate every operation to System using the provided pointer and
// layout. Relaxed counters only observe requests in this single-threaded probe.
unsafe impl GlobalAlloc for Counts {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        BYTES.fetch_add(layout.size() as u64, Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        BYTES.fetch_add(layout.size() as u64, Relaxed);
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        BYTES.fetch_add(size as u64, Relaxed);
        unsafe { System.realloc(ptr, layout, size) }
    }
}

pub(super) fn measure<T>(op: impl FnOnce() -> T) -> (T, [u64; 3]) {
    let start_allocs = ALLOCS.load(Relaxed);
    let start_bytes = BYTES.load(Relaxed);
    let start = Instant::now();
    let value = black_box(op());
    let ns = start.elapsed().as_nanos() as u64;
    (
        value,
        [
            ns,
            ALLOCS.load(Relaxed) - start_allocs,
            BYTES.load(Relaxed) - start_bytes,
        ],
    )
}
