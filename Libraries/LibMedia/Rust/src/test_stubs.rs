/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::limits::video_frame_exceeds_limits;
use crate::subsampling::Subsampling;
use crate::video_frame_metadata::FramePlaneLayout;
use std::sync::atomic::{AtomicU64, Ordering};

// One counter stands in for each of the C++ side's process-wide counters: their values only need to be unique.
static NEXT: AtomicU64 = AtomicU64::new(1);

#[unsafe(no_mangle)]
extern "C" fn ladybird_media_process_next_video_frame_id() -> u64 {
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_media_process_next_video_sink_handle() -> u64 {
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn checked_plane_size(width: usize, height: usize, component_size: usize) -> Option<usize> {
    width.checked_mul(height)?.checked_mul(component_size)
}

fn frame_plane_layout(
    width: i32,
    height: i32,
    bit_depth: u8,
    subsampling_x: bool,
    subsampling_y: bool,
    has_alpha: bool,
) -> Option<FramePlaneLayout> {
    const PLANE_ALIGNMENT: usize = 64;
    let align_up = |value: usize| value.checked_next_multiple_of(PLANE_ALIGNMENT);

    if width <= 0 || height <= 0 {
        return None;
    }
    if bit_depth == 0 || bit_depth > 12 {
        return None;
    }
    let component_size = if bit_depth <= 8 { 1 } else { 2 };
    let (width, height) = (width as usize, height as usize);
    let y_size = checked_plane_size(width, height, component_size)?;
    let chroma_width = Subsampling::subsampled_size_of_dimension(subsampling_x, width as u32) as usize;
    let chroma_height = Subsampling::subsampled_size_of_dimension(subsampling_y, height as u32) as usize;
    let chroma_size = checked_plane_size(chroma_width, chroma_height, component_size)?;
    if video_frame_exceeds_limits(width as u64, height as u64) {
        return None;
    }

    let u_offset = align_up(y_size)?;
    let v_offset = align_up(u_offset.checked_add(chroma_size)?)?;
    let mut total_byte_count = v_offset.checked_add(chroma_size)?;
    let mut alpha_offset = 0;
    let mut alpha_size = 0;
    if has_alpha {
        alpha_offset = align_up(total_byte_count)?;
        alpha_size = y_size;
        total_byte_count = alpha_offset.checked_add(alpha_size)?;
    }

    Some(FramePlaneLayout {
        y_size,
        u_offset,
        u_size: chroma_size,
        v_offset,
        v_size: chroma_size,
        alpha_offset,
        alpha_size,
        total_byte_count,
    })
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_media_frame_plane_layout(
    width: i32,
    height: i32,
    bit_depth: u8,
    subsampling_x: bool,
    subsampling_y: bool,
    has_alpha: bool,
    layout: *mut FramePlaneLayout,
) -> bool {
    let Some(computed_layout) = frame_plane_layout(width, height, bit_depth, subsampling_x, subsampling_y, has_alpha)
    else {
        return false;
    };
    // SAFETY: The caller passes a layout to write to.
    unsafe { layout.write(computed_layout) };
    true
}
