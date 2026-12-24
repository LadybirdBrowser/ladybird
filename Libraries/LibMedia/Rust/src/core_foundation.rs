/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The bindings of CoreFoundation, and the CoreVideo and CoreMedia types that more than one crate calls through.

use std::ffi::c_void;

pub use libcore_rust::core_foundation::*;
pub use libcore_rust::io_surface::IOSurfaceRef;

pub type CVPixelBufferRef = *mut c_void;
pub type CMVideoFormatDescriptionRef = *const c_void;
pub type CMSampleBufferRef = *const c_void;
pub type OSStatus = i32;

// A time of CoreMedia.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct CMTime {
    pub value: i64,
    pub timescale: i32,
    pub flags: u32,
    pub epoch: i64,
}

#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct CMSampleTimingInfo {
    pub duration: CMTime,
    pub presentation_time_stamp: CMTime,
    pub decode_time_stamp: CMTime,
}
