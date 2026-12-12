//! One runtime-gated, precompiled checked unsigned-add kernel.
use std::arch::x86_64::*;

/// Return the earliest overflow row, or the complete slice length. All stores
/// are private; no wrapped value is ever published by the caller.
///
/// # Safety
/// AVX2 must be available. All slices must have equal, bounded lengths and the
/// output must be exclusive. Unaligned slice starts are supported explicitly.
#[target_feature(enable = "avx2")]
pub(super) unsafe fn add(x: &[u64], y: &[u64], output: &mut [u64]) -> usize {
    debug_assert_eq!(x.len(), y.len());
    debug_assert_eq!(x.len(), output.len());
    let mut row = 0;
    let sign = _mm256_set1_epi64x(i64::MIN);
    while row + 4 <= x.len() {
        // SAFETY: Four lanes are in bounds, and loadu/storeu permit unaligned
        // addresses. The exclusive staging borrow forbids overlap with inputs.
        let (a, b) = unsafe {
            (
                _mm256_loadu_si256(x.as_ptr().add(row).cast()),
                _mm256_loadu_si256(y.as_ptr().add(row).cast()),
            )
        };
        let sum = _mm256_add_epi64(a, b);
        // AVX2 has signed 64-bit comparison. Flipping the sign bit maps
        // unsigned ordering onto signed ordering: overflow iff a > sum.
        let overflow = _mm256_cmpgt_epi64(_mm256_xor_si256(a, sign), _mm256_xor_si256(sum, sign));
        let mask = _mm256_movemask_pd(_mm256_castsi256_pd(overflow)) as u32;
        unsafe { _mm256_storeu_si256(output.as_mut_ptr().add(row).cast(), sum) };
        if mask != 0 {
            return row + mask.trailing_zeros() as usize;
        }
        row += 4;
    }
    while row < x.len() {
        let Some(value) = x[row].checked_add(y[row]) else {
            return row;
        };
        output[row] = value;
        row += 1;
    }
    row
}
