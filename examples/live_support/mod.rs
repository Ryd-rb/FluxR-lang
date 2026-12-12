mod meter;

#[global_allocator]
static ALLOCATOR: meter::Live<false> = meter::Live;

pub(super) fn live() -> isize {
    meter::live()
}
