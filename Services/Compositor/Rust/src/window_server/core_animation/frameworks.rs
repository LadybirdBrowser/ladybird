/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The C functions and constants of the frameworks below CoreAnimation that the window server is driven through:
//! CoreFoundation, CoreGraphics, IOSurface, CoreVideo and CoreMedia. Only what is called is declared.

use std::ffi::c_void;

pub use libmedia_rust::core_foundation::{
    CFArrayGetCount, CFArrayGetValueAtIndex, CFArrayRef, CFDictionaryRef, CFDictionarySetValue, CFStringRef, CFTypeRef,
    CMSampleBufferRef, CMSampleTimingInfo, CMTime, CMVideoFormatDescriptionRef, CVPixelBufferRef, CfRetained,
    IOSurfaceRef, OSStatus, kCFBooleanTrue,
};

pub type CGFloat = f64;
pub type CGPathRef = *const c_void;
pub type CGMutablePathRef = *mut c_void;
pub type CGColorRef = *const c_void;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct CGPoint {
    pub x: CGFloat,
    pub y: CGFloat,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct CGSize {
    pub width: CGFloat,
    pub height: CGFloat,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct CGRect {
    pub origin: CGPoint,
    pub size: CGSize,
}

impl CGRect {
    pub fn new(x: CGFloat, y: CGFloat, width: CGFloat, height: CGFloat) -> Self {
        Self {
            origin: CGPoint { x, y },
            size: CGSize { width, height },
        }
    }
}

/// Maps a point to `(a x + c y + tx, b x + d y + ty)`.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct CGAffineTransform {
    pub a: CGFloat,
    pub b: CGFloat,
    pub c: CGFloat,
    pub d: CGFloat,
    pub tx: CGFloat,
    pub ty: CGFloat,
}

impl CGAffineTransform {
    pub const fn new(a: CGFloat, b: CGFloat, c: CGFloat, d: CGFloat, tx: CGFloat, ty: CGFloat) -> Self {
        Self { a, b, c, d, tx, ty }
    }

    pub const fn scale(x: CGFloat, y: CGFloat) -> Self {
        Self::new(x, 0.0, 0.0, y, 0.0, 0.0)
    }

    pub const fn translation(x: CGFloat, y: CGFloat) -> Self {
        Self::new(1.0, 0.0, 0.0, 1.0, x, y)
    }

    /// This transform, and then `then`, as `CGAffineTransformConcat(self, then)` does.
    pub fn then(self, then: Self) -> Self {
        Self {
            a: self.a * then.a + self.b * then.c,
            b: self.a * then.b + self.b * then.d,
            c: self.c * then.a + self.d * then.c,
            d: self.c * then.b + self.d * then.d,
            tx: self.tx * then.a + self.ty * then.c + then.tx,
            ty: self.tx * then.b + self.ty * then.d + then.ty,
        }
    }
}

// kCVAttachmentMode_ShouldPropagate of CVBuffer.h.
pub const CV_ATTACHMENT_MODE_SHOULD_PROPAGATE: u32 = 1;
pub const CV_RETURN_SUCCESS: i32 = 0;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    pub static kCGColorSpaceSRGB: CFStringRef;
    pub static kCGColorSpaceDisplayP3: CFStringRef;
    pub static kCGColorSpaceDisplayP3_PQ: CFStringRef;
    pub static kCGColorSpaceDisplayP3_HLG: CFStringRef;
    pub static kCGColorSpaceITUR_2100_PQ: CFStringRef;
    pub static kCGColorSpaceITUR_2100_HLG: CFStringRef;
    pub static kCGColorSpaceITUR_2020_sRGBGamma: CFStringRef;

    pub fn CGPathCreateMutable() -> CGMutablePathRef;
    pub fn CGPathMoveToPoint(path: CGMutablePathRef, transform: *const CGAffineTransform, x: CGFloat, y: CGFloat);
    pub fn CGPathAddLineToPoint(path: CGMutablePathRef, transform: *const CGAffineTransform, x: CGFloat, y: CGFloat);
    pub fn CGPathAddQuadCurveToPoint(
        path: CGMutablePathRef,
        transform: *const CGAffineTransform,
        control_x: CGFloat,
        control_y: CGFloat,
        x: CGFloat,
        y: CGFloat,
    );
    #[allow(clippy::too_many_arguments)]
    pub fn CGPathAddCurveToPoint(
        path: CGMutablePathRef,
        transform: *const CGAffineTransform,
        first_control_x: CGFloat,
        first_control_y: CGFloat,
        second_control_x: CGFloat,
        second_control_y: CGFloat,
        x: CGFloat,
        y: CGFloat,
    );
    pub fn CGPathCloseSubpath(path: CGMutablePathRef);
    pub fn CGColorCreateSRGB(red: CGFloat, green: CGFloat, blue: CGFloat, alpha: CGFloat) -> CGColorRef;
}

#[link(name = "IOSurface", kind = "framework")]
unsafe extern "C" {
    pub fn IOSurfaceGetWidth(surface: IOSurfaceRef) -> usize;
    pub fn IOSurfaceGetHeight(surface: IOSurfaceRef) -> usize;
    pub fn IOSurfaceIsInUse(surface: IOSurfaceRef) -> u8;
    pub fn IOSurfaceSetPurgeable(surface: IOSurfaceRef, new_state: u32, old_state: *mut u32) -> i32;
    pub fn IOSurfaceSetValue(surface: IOSurfaceRef, key: CFStringRef, value: CFTypeRef);
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    pub static kCVImageBufferColorPrimariesKey: CFStringRef;
    pub static kCVImageBufferTransferFunctionKey: CFStringRef;
    pub static kCVImageBufferYCbCrMatrixKey: CFStringRef;
    pub static kCVImageBufferAmbientViewingEnvironmentKey: CFStringRef;
    pub static kCVImageBufferMasteringDisplayColorVolumeKey: CFStringRef;
    pub static kCVImageBufferContentLightLevelInfoKey: CFStringRef;
    pub static kCVImageBufferCleanApertureKey: CFStringRef;
    pub static kCVImageBufferCleanApertureWidthKey: CFStringRef;
    pub static kCVImageBufferCleanApertureHeightKey: CFStringRef;
    pub static kCVImageBufferCleanApertureHorizontalOffsetKey: CFStringRef;
    pub static kCVImageBufferCleanApertureVerticalOffsetKey: CFStringRef;
    pub static kCVImageBufferYCbCrMatrix_ITU_R_709_2: CFStringRef;
    pub static kCVImageBufferColorPrimaries_ITU_R_709_2: CFStringRef;
    pub static kCVImageBufferTransferFunction_sRGB: CFStringRef;
    pub static kCVImageBufferTransferFunction_SMPTE_ST_2084_PQ: CFStringRef;
    pub static kCVImageBufferTransferFunction_ITU_R_2100_HLG: CFStringRef;

    pub fn CVYCbCrMatrixGetStringForIntegerCodePoint(code_point: i32) -> CFStringRef;
    pub fn CVColorPrimariesGetStringForIntegerCodePoint(code_point: i32) -> CFStringRef;
    pub fn CVTransferFunctionGetStringForIntegerCodePoint(code_point: i32) -> CFStringRef;
    pub fn CVPixelBufferCreateWithIOSurface(
        allocator: *const c_void,
        surface: IOSurfaceRef,
        attributes: CFDictionaryRef,
        pixel_buffer: *mut CVPixelBufferRef,
    ) -> i32;
    pub fn CVBufferSetAttachment(buffer: CVPixelBufferRef, key: CFStringRef, value: CFTypeRef, mode: u32);
}

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    pub static kCMTimeInvalid: CMTime;
    pub static kCMTimeZero: CMTime;
    pub static kCMSampleAttachmentKey_DisplayImmediately: CFStringRef;

    pub fn CMVideoFormatDescriptionCreateForImageBuffer(
        allocator: *const c_void,
        image_buffer: CVPixelBufferRef,
        format_description: *mut CMVideoFormatDescriptionRef,
    ) -> OSStatus;
    pub fn CMSampleBufferCreateReadyWithImageBuffer(
        allocator: *const c_void,
        image_buffer: CVPixelBufferRef,
        format_description: CMVideoFormatDescriptionRef,
        timing: *const CMSampleTimingInfo,
        sample_buffer: *mut CMSampleBufferRef,
    ) -> OSStatus;
    pub fn CMSampleBufferGetSampleAttachmentsArray(
        sample_buffer: CMSampleBufferRef,
        create_if_necessary: u8,
    ) -> CFArrayRef;
}
