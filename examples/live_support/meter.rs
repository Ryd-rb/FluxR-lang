use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicIsize, Ordering::Relaxed},
};

pub(super) struct Live<const RECORD_PEAK: bool>;
static PEAK: AtomicIsize = AtomicIsize::new(0);

fn account<const RECORD_PEAK: bool>(bytes: isize) {
    let previous = RETAINED.fetch_add(bytes, Relaxed);
    if RECORD_PEAK {
        PEAK.fetch_max(previous + bytes, Relaxed);
    }
}

#[allow(dead_code)]
pub(super) fn begin_window() -> isize {
    let baseline = live();
    PEAK.store(baseline, Relaxed);
    baseline
}

#[allow(dead_code)]
pub(super) fn peak() -> isize {
    PEAK.load(Relaxed)
}

static RETAINED: AtomicIsize = AtomicIsize::new(0);

// SAFETY: Delegate allocation and deallocation unchanged, adjusting the
// requested-byte balance only on success. No allocation inside accounting.
unsafe impl<const RECORD_PEAK: bool> GlobalAlloc for Live<RECORD_PEAK> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            account::<RECORD_PEAK>(layout.size() as isize);
        }
        ptr
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            account::<RECORD_PEAK>(layout.size() as isize);
        }
        ptr
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        RETAINED.fetch_sub(layout.size() as isize, Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let next = unsafe { System.realloc(ptr, layout, size) };
        if !next.is_null() {
            account::<RECORD_PEAK>(size as isize - layout.size() as isize);
        }
        next
    }
}

pub(super) fn live() -> isize {
    RETAINED.load(Relaxed)
}
