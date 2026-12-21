/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// libyuv trusts what it is told of its buffers, so callers check each plane with holds_rows() before passing it.

use std::ffi::c_int;

// kFilterBox of <libyuv/scale.h>, which makes a scaled sample the mean of the samples that it covers.
pub(crate) const FILTER_BOX: c_int = 3;

// NB: The executable that links this crate links libyuv, but the crate's unit tests link no such library and ask for it
//     here, by the name that its library has on each platform.
#[cfg_attr(all(test, not(windows)), link(name = "yuv"))]
#[cfg_attr(all(test, windows), link(name = "libyuv"))]
unsafe extern "C" {
    pub(crate) fn InitCpuFlags() -> c_int;
    pub(crate) fn I420Copy(
        source_y: *const u8,
        source_y_stride: c_int,
        source_u: *const u8,
        source_u_stride: c_int,
        source_v: *const u8,
        source_v_stride: c_int,
        y: *mut u8,
        y_stride: c_int,
        u: *mut u8,
        u_stride: c_int,
        v: *mut u8,
        v_stride: c_int,
        width: c_int,
        height: c_int,
    ) -> c_int;
    pub(crate) fn NV12ToI420(
        source_y: *const u8,
        source_y_stride: c_int,
        source_uv: *const u8,
        source_uv_stride: c_int,
        y: *mut u8,
        y_stride: c_int,
        u: *mut u8,
        u_stride: c_int,
        v: *mut u8,
        v_stride: c_int,
        width: c_int,
        height: c_int,
    ) -> c_int;
    // libyuv names a pixel by its bytes from the last to the first, so ARGB is blue first.
    pub(crate) fn ARGBToI420(
        source: *const u8,
        source_stride: c_int,
        y: *mut u8,
        y_stride: c_int,
        u: *mut u8,
        u_stride: c_int,
        v: *mut u8,
        v_stride: c_int,
        width: c_int,
        height: c_int,
    ) -> c_int;
    pub(crate) fn YUY2ToI420(
        source: *const u8,
        source_stride: c_int,
        y: *mut u8,
        y_stride: c_int,
        u: *mut u8,
        u_stride: c_int,
        v: *mut u8,
        v_stride: c_int,
        width: c_int,
        height: c_int,
    ) -> c_int;
    pub(crate) fn I420Scale(
        source_y: *const u8,
        source_y_stride: c_int,
        source_u: *const u8,
        source_u_stride: c_int,
        source_v: *const u8,
        source_v_stride: c_int,
        source_width: c_int,
        source_height: c_int,
        y: *mut u8,
        y_stride: c_int,
        u: *mut u8,
        u_stride: c_int,
        v: *mut u8,
        v_stride: c_int,
        width: c_int,
        height: c_int,
        filtering: c_int,
    ) -> c_int;
}

// Whether the bytes hold as many rows, each as long as said and bytes_per_row after the one before.
pub(crate) fn holds_rows(bytes: &[u8], bytes_per_row: usize, row_bytes: usize, rows: usize) -> bool {
    let Some(rows_before_the_last) = rows.checked_sub(1) else {
        return true;
    };
    bytes_per_row >= row_bytes
        && bytes_per_row
            .checked_mul(rows_before_the_last)
            .and_then(|last_row_start| last_row_start.checked_add(row_bytes))
            .is_some_and(|needed| needed <= bytes.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_are_held_when_the_last_one_ends_within_the_bytes() {
        let bytes = [0u8; 10];
        assert!(holds_rows(&bytes, 4, 2, 3));
        assert!(holds_rows(&bytes, 4, 2, 0));
        assert!(holds_rows(&[], 4, 2, 0));
        // The last row would end at 11.
        assert!(!holds_rows(&bytes, 4, 3, 3));
        // Rows shorter than they say.
        assert!(!holds_rows(&bytes, 2, 3, 1));
        assert!(!holds_rows(&bytes, usize::MAX, 1, 3));
    }
}
