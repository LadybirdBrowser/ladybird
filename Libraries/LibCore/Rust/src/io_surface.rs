/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![allow(unsafe_code)]

use crate::core_foundation::{CFDictionaryRef, CFRelease, CFRetain, CFStringRef, CfRetained};
use std::ffi::c_void;
use std::ptr::NonNull;

pub type IOSurfaceRef = *mut c_void;

#[link(name = "IOSurface", kind = "framework")]
unsafe extern "C" {
    static kIOSurfaceWidth: CFStringRef;
    static kIOSurfaceHeight: CFStringRef;
    static kIOSurfaceBytesPerElement: CFStringRef;
    static kIOSurfaceBytesPerRow: CFStringRef;
    static kIOSurfacePixelFormat: CFStringRef;

    fn IOSurfaceCreate(properties: CFDictionaryRef) -> IOSurfaceRef;
    fn IOSurfaceAlignProperty(property: CFStringRef, value: usize) -> usize;
    fn IOSurfaceLock(surface: IOSurfaceRef, options: u32, seed: *mut u32) -> i32;
    fn IOSurfaceUnlock(surface: IOSurfaceRef, options: u32, seed: *mut u32) -> i32;
    fn IOSurfaceGetBytesPerRow(surface: IOSurfaceRef) -> usize;
    fn IOSurfaceLookupFromMachPort(port: u32) -> IOSurfaceRef;
    fn IOSurfaceCreateMachPort(surface: IOSurfaceRef) -> u32;
    fn IOSurfaceGetID(surface: IOSurfaceRef) -> u32;
    fn IOSurfaceGetPixelFormat(surface: IOSurfaceRef) -> u32;
    fn IOSurfaceGetPlaneCount(surface: IOSurfaceRef) -> usize;
    fn IOSurfaceGetAllocSize(surface: IOSurfaceRef) -> usize;
    fn IOSurfaceGetWidthOfPlane(surface: IOSurfaceRef, plane: usize) -> usize;
    fn IOSurfaceGetHeightOfPlane(surface: IOSurfaceRef, plane: usize) -> usize;
    fn IOSurfaceGetBytesPerRowOfPlane(surface: IOSurfaceRef, plane: usize) -> usize;
    fn IOSurfaceGetBaseAddress(surface: IOSurfaceRef) -> *mut c_void;
    fn IOSurfaceGetBaseAddressOfPlane(surface: IOSurfaceRef, plane: usize) -> *mut c_void;
}

// An IOSurface of which this holds one reference.
pub struct IOSurfaceHandle {
    reference: NonNull<c_void>,
}

// SAFETY: An IOSurface may be retained, released and queried from any thread.
unsafe impl Send for IOSurfaceHandle {}
// SAFETY: An IOSurface may be queried from several threads at once.
unsafe impl Sync for IOSurfaceHandle {}

impl IOSurfaceHandle {
    // A surface with zeroed pixels, or None if the system cannot make one. The format is a four_character_code().
    pub fn create(width: i32, height: i32, bytes_per_element: i32, pixel_format: u32) -> Option<Self> {
        // NB: The code is a number of 32 bits, whose sign means nothing.
        let [width, height, bytes_per_element, pixel_format] =
            [width, height, bytes_per_element, pixel_format.cast_signed()].map(CfRetained::integer);
        // SAFETY: The keys live as long as the process, and the numbers as long as the dictionary needs them. The call
        // answers a new surface that the caller owns, or null.
        let reference = unsafe {
            let properties = CfRetained::dictionary(&[
                (kIOSurfaceWidth, width.as_ptr()),
                (kIOSurfaceHeight, height.as_ptr()),
                (kIOSurfaceBytesPerElement, bytes_per_element.as_ptr()),
                (kIOSurfacePixelFormat, pixel_format.as_ptr()),
            ]);
            IOSurfaceCreate(properties.as_ptr())
        };
        NonNull::new(reference).map(|reference| Self { reference })
    }

    // How many bytes the rows of a surface take up that hold as many.
    pub fn aligned_bytes_per_row(bytes_per_row: usize) -> usize {
        // SAFETY: The key lives as long as the process.
        unsafe { IOSurfaceAlignProperty(kIOSurfaceBytesPerRow, bytes_per_row) }
    }

    // Answers whether the surface is locked, which unlock_after_writing() must end.
    #[must_use]
    pub fn lock_for_writing(&self) -> bool {
        // SAFETY: The surface is live for as long as this holds its reference, and the lock takes no seed.
        unsafe { IOSurfaceLock(self.reference.as_ptr(), 0, std::ptr::null_mut()) == 0 }
    }

    pub fn unlock_after_writing(&self) {
        // SAFETY: As above.
        let result = unsafe { IOSurfaceUnlock(self.reference.as_ptr(), 0, std::ptr::null_mut()) };
        assert_eq!(result, 0, "a locked surface can be unlocked");
    }

    pub fn bytes_per_row(&self) -> usize {
        // SAFETY: The surface is live for as long as this holds its reference.
        unsafe { IOSurfaceGetBytesPerRow(self.reference.as_ptr()) }
    }

    // The surface that the Mach send right of the name refers to, if it refers to one. The right stays with the caller.
    pub fn look_up(send_right: u32) -> Option<Self> {
        // SAFETY: The lookup only reads the port, and returns null when the port does not refer to a surface.
        let reference = unsafe { IOSurfaceLookupFromMachPort(send_right) };
        NonNull::new(reference).map(|reference| Self { reference })
    }

    // Adopts a surface owned by someone else, such as one a decoder hands back, by retaining it.
    // The pointer must be a live IOSurfaceRef.
    #[allow(clippy::missing_safety_doc)]
    pub unsafe fn from_ref(io_surface_ref: *mut c_void) -> Self {
        let reference = NonNull::new(io_surface_ref).expect("an IOSurface to adopt");
        // SAFETY: The caller passes a live IOSurface.
        unsafe { CFRetain(reference.as_ptr()) };
        Self { reference }
    }

    // The name of a new Mach send right to the surface, which the caller owns.
    pub fn create_send_right(&self) -> u32 {
        // SAFETY: The surface is live for as long as this holds its reference.
        unsafe { IOSurfaceCreateMachPort(self.reference.as_ptr()) }
    }

    pub fn id(&self) -> u32 {
        // SAFETY: The surface is live for as long as this holds its reference.
        unsafe { IOSurfaceGetID(self.reference.as_ptr()) }
    }

    // The four character code the surface was allocated with, such as '420v' for biplanar 8-bit YCbCr.
    pub fn pixel_format(&self) -> u32 {
        // SAFETY: The surface is live for as long as this holds its reference.
        unsafe { IOSurfaceGetPixelFormat(self.reference.as_ptr()) }
    }

    pub fn plane_count(&self) -> usize {
        // SAFETY: The surface is live for as long as this holds its reference.
        unsafe { IOSurfaceGetPlaneCount(self.reference.as_ptr()) }
    }

    pub fn alloc_size(&self) -> usize {
        // SAFETY: The surface is live for as long as this holds its reference.
        unsafe { IOSurfaceGetAllocSize(self.reference.as_ptr()) }
    }

    pub fn plane_width(&self, plane: usize) -> usize {
        // SAFETY: The surface is live for as long as this holds its reference.
        unsafe { IOSurfaceGetWidthOfPlane(self.reference.as_ptr(), plane) }
    }

    pub fn plane_height(&self, plane: usize) -> usize {
        // SAFETY: The surface is live for as long as this holds its reference.
        unsafe { IOSurfaceGetHeightOfPlane(self.reference.as_ptr(), plane) }
    }

    pub fn bytes_per_row_of_plane(&self, plane: usize) -> usize {
        // SAFETY: The surface is live for as long as this holds its reference.
        unsafe { IOSurfaceGetBytesPerRowOfPlane(self.reference.as_ptr(), plane) }
    }

    pub fn data(&self) -> *mut c_void {
        // SAFETY: The surface is live for as long as this holds its reference.
        unsafe { IOSurfaceGetBaseAddress(self.reference.as_ptr()) }
    }

    pub fn data_of_plane(&self, plane: usize) -> *mut c_void {
        // SAFETY: The surface is live for as long as this holds its reference.
        unsafe { IOSurfaceGetBaseAddressOfPlane(self.reference.as_ptr(), plane) }
    }

    pub fn core_foundation_pointer(&self) -> *mut c_void {
        self.reference.as_ptr()
    }
}

impl Drop for IOSurfaceHandle {
    fn drop(&mut self) {
        // SAFETY: This gives up the one reference that it holds.
        unsafe { CFRelease(self.reference.as_ptr()) };
    }
}

// The code of a pixel format, such as b"420v".
pub const fn four_character_code(code: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*code)
}
