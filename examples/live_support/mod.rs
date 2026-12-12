use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicIsize, Ordering::Relaxed},
};

struct Live;
#[global_allocator]
static ALLOCATOR: Live = Live;
static RETAINED: AtomicIsize = AtomicIsize::new(0);

// SAFETY: Delegate allocation and deallocation unchanged, adjusting the
// requested-byte balance only on success. No allocation inside accounting.
unsafe impl GlobalAlloc for Live {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            RETAINED.fetch_add(layout.size() as isize, Relaxed);
        }
        ptr
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            RETAINED.fetch_add(layout.size() as isize, Relaxed);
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
            RETAINED.fetch_add(size as isize - layout.size() as isize, Relaxed);
        }
        next
    }
}

pub(super) fn live() -> isize {
    RETAINED.load(Relaxed)
}
