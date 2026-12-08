/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::video_surface::IOSurfaceHandle;
use std::ffi::c_void;

#[repr(C)]
struct CFDictionaryKeyCallBacks {
    _private: [u8; 0],
}

#[repr(C)]
struct CFDictionaryValueCallBacks {
    _private: [u8; 0],
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeDictionaryKeyCallBacks: CFDictionaryKeyCallBacks;
    static kCFTypeDictionaryValueCallBacks: CFDictionaryValueCallBacks;

    fn CFDictionaryCreate(
        allocator: *const c_void,
        keys: *const *const c_void,
        values: *const *const c_void,
        count: isize,
        key_callbacks: *const CFDictionaryKeyCallBacks,
        value_callbacks: *const CFDictionaryValueCallBacks,
    ) -> *const c_void;
    fn CFRelease(object: *const c_void);
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    static kCVPixelBufferIOSurfacePropertiesKey: *const c_void;

    fn CVPixelBufferCreate(
        allocator: *const c_void,
        width: usize,
        height: usize,
        pixel_format: u32,
        attributes: *const c_void,
        pixel_buffer: *mut *mut c_void,
    ) -> i32;
    fn CVPixelBufferGetIOSurface(pixel_buffer: *mut c_void) -> *mut c_void;
}

// A surface in the format a decoder would hand back, such as b"420v", or none where the system cannot make one.
pub fn create_test_io_surface(width: usize, height: usize, pixel_format: &[u8; 4]) -> Option<IOSurfaceHandle> {
    // SAFETY: Calls get live objects or null where allowed, and each object made here is released once it is used.
    unsafe {
        let io_surface_properties = CFDictionaryCreate(
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        );
        let keys = [kCVPixelBufferIOSurfacePropertiesKey];
        let values = [io_surface_properties];
        let attributes = CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            1,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        );
        CFRelease(io_surface_properties);

        let mut pixel_buffer = std::ptr::null_mut();
        let status = CVPixelBufferCreate(
            std::ptr::null(),
            width,
            height,
            u32::from_be_bytes(*pixel_format),
            attributes,
            &raw mut pixel_buffer,
        );
        CFRelease(attributes);
        if status != 0 || pixel_buffer.is_null() {
            return None;
        }

        let io_surface = CVPixelBufferGetIOSurface(pixel_buffer);
        let handle = (!io_surface.is_null()).then(|| IOSurfaceHandle::from_ref(io_surface));
        CFRelease(pixel_buffer);
        handle
    }
}
