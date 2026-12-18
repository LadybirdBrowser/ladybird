/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the backend reaches of ScreenCaptureKit, CoreMedia and CoreVideo. It loads them as it is created rather than
//! having the process link them, so that a server with synthetic sources never loads them and the frameworks they
//! bring along, such as AppKit.

use ladybird_objc::{Class, Encode, LoadedImage, ObjcBool, RawId, sel, send};
use std::ffi::{CStr, c_char, c_void};

const SCREEN_CAPTURE_KIT_PATH: &CStr = c"/System/Library/Frameworks/ScreenCaptureKit.framework/ScreenCaptureKit";
const CORE_MEDIA_PATH: &CStr = c"/System/Library/Frameworks/CoreMedia.framework/CoreMedia";
const CORE_VIDEO_PATH: &CStr = c"/System/Library/Frameworks/CoreVideo.framework/CoreVideo";
const CORE_GRAPHICS_PATH: &CStr = c"/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics";

// `kCMTimeFlags_Valid` of <CoreMedia/CMTime.h>.
const CM_TIME_FLAGS_VALID: u32 = 1;

/// `CMTime` of <CoreMedia/CMTime.h>.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CMTime {
    pub value: i64,
    pub timescale: i32,
    pub flags: u32,
    pub epoch: i64,
}

// SAFETY: The struct is laid out as CMTime, which the compiler encodes so.
unsafe impl Encode for CMTime {
    const ENCODING: &'static str = "{?=qiIq}";
}

impl CMTime {
    /// The interval between frames at the rate, as a thousand over the rate in thousandths of a frame a second, which
    /// is exact for the rates of video, such as 29.97.
    pub fn frame_interval_at(frame_rate: f64) -> Self {
        let thousandths_of_a_frame_per_second = (frame_rate * 1000.0).round().clamp(1.0, f64::from(i32::MAX));
        Self {
            value: 1000,
            timescale: thousandths_of_a_frame_per_second as i32,
            flags: CM_TIME_FLAGS_VALID,
            epoch: 0,
        }
    }
}

/// `CGRect` of <CoreGraphics/CGGeometry.h>.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CGRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

// SAFETY: The struct is laid out as CGRect, whose points and sizes are pairs of doubles.
unsafe impl Encode for CGRect {
    const ENCODING: &'static str = "{CGRect={CGPoint=dd}{CGSize=dd}}";
}

type SampleBufferImageBuffer = unsafe extern "C" fn(sample: *const c_void) -> *mut c_void;
type SampleBufferAttachments = unsafe extern "C" fn(sample: *const c_void, create_if_necessary: u8) -> *const c_void;
type PixelBufferSurface = unsafe extern "C" fn(pixel_buffer: *mut c_void) -> *mut c_void;
type PixelBufferPixelFormat = unsafe extern "C" fn(pixel_buffer: *mut c_void) -> u32;
type PixelBufferDimension = unsafe extern "C" fn(pixel_buffer: *mut c_void) -> usize;
type RectFromDictionary = unsafe extern "C" fn(dictionary: *const c_void, rect: *mut CGRect) -> bool;

/// An object that a framework exports as a constant, such as the key of a dictionary, which lives for as long as the
/// process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConstantObject(*mut c_void);

// SAFETY: The object is an immutable string that is never released.
unsafe impl Send for ConstantObject {}
// SAFETY: As above.
unsafe impl Sync for ConstantObject {}

impl ConstantObject {
    pub fn as_ptr(self) -> *mut c_void {
        self.0
    }
}

/// What a frame's attachments say about it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FrameAttachments {
    pub status: Option<isize>,
    /// When the window server showed what the frame holds, in the units of `mach_absolute_time()`.
    pub display_time: Option<u64>,
    /// The rectangle of the surface that the source takes, in points.
    pub content_rect: Option<CGRect>,
    /// How much the source was scaled to fit the surface.
    pub content_scale: Option<f64>,
    /// The pixels of a point of the display that shows the source.
    pub scale_factor: Option<f64>,
}

/// The frameworks, which stay loaded for as long as the process, and what the backend reaches of them by name.
pub struct Frameworks {
    image_buffer_of_sample: SampleBufferImageBuffer,
    attachments_of_sample: SampleBufferAttachments,
    surface_of_pixel_buffer: PixelBufferSurface,
    pixel_format_of_pixel_buffer: PixelBufferPixelFormat,
    width_of_pixel_buffer: PixelBufferDimension,
    height_of_pixel_buffer: PixelBufferDimension,
    rect_from_dictionary: RectFromDictionary,

    status_key: ConstantObject,
    display_time_key: ConstantObject,
    content_rect_key: ConstantObject,
    content_scale_key: ConstantObject,
    scale_factor_key: ConstantObject,
    pub stream_error_domain: ConstantObject,
    /// The matrix of ITU-R BT.601, as CGDisplayStream names it.
    pub bt601_matrix: ConstantObject,
    pub srgb_color_space: ConstantObject,

    number_class: Class,
    dictionary_class: Class,
    string_class: Class,
}

fn load(path: &CStr) -> Result<LoadedImage, String> {
    LoadedImage::load(path).ok_or_else(|| format!("Could not load {}", path.to_string_lossy()))
}

fn symbol(image: &LoadedImage, name: &CStr) -> Result<*mut c_void, String> {
    let address = image.address_of_symbol(name);
    if address.is_null() {
        return Err(format!("{} is missing", name.to_string_lossy()));
    }
    Ok(address)
}

/// The function of the framework with the name.
///
/// # Safety
///
/// `F` must be the type of a pointer to a function that is declared as the framework's header declares that function.
unsafe fn function<F: Copy>(image: &LoadedImage, name: &CStr) -> Result<F, String> {
    const { assert!(size_of::<F>() == size_of::<*mut c_void>()) };
    let address = symbol(image, name)?;
    // SAFETY: The caller says that F is the type of a pointer to the function, which is as large as an address.
    Ok(unsafe { std::mem::transmute_copy::<*mut c_void, F>(&address) })
}

fn constant_object(image: &LoadedImage, name: &CStr) -> Result<ConstantObject, String> {
    let address = symbol(image, name)?;
    // SAFETY: The symbol is an object pointer that the framework exports as a constant, which it set as it loaded.
    let object = unsafe { address.cast::<*mut c_void>().read() };
    if object.is_null() {
        return Err(format!("{} is nil", name.to_string_lossy()));
    }
    Ok(ConstantObject(object))
}

fn class(name: &CStr) -> Result<Class, String> {
    Class::named(name).ok_or_else(|| format!("The class {} is missing", name.to_string_lossy()))
}

impl Frameworks {
    pub fn load() -> Result<Self, String> {
        let screen_capture_kit = load(SCREEN_CAPTURE_KIT_PATH)?;
        let core_media = load(CORE_MEDIA_PATH)?;
        let core_video = load(CORE_VIDEO_PATH)?;
        let core_graphics = load(CORE_GRAPHICS_PATH)?;

        // SAFETY: Each function is declared as its framework's header declares it.
        unsafe {
            Ok(Self {
                image_buffer_of_sample: function(&core_media, c"CMSampleBufferGetImageBuffer")?,
                attachments_of_sample: function(&core_media, c"CMSampleBufferGetSampleAttachmentsArray")?,
                surface_of_pixel_buffer: function(&core_video, c"CVPixelBufferGetIOSurface")?,
                pixel_format_of_pixel_buffer: function(&core_video, c"CVPixelBufferGetPixelFormatType")?,
                width_of_pixel_buffer: function(&core_video, c"CVPixelBufferGetWidth")?,
                height_of_pixel_buffer: function(&core_video, c"CVPixelBufferGetHeight")?,
                rect_from_dictionary: function(&core_graphics, c"CGRectMakeWithDictionaryRepresentation")?,
                status_key: constant_object(&screen_capture_kit, c"SCStreamFrameInfoStatus")?,
                display_time_key: constant_object(&screen_capture_kit, c"SCStreamFrameInfoDisplayTime")?,
                content_rect_key: constant_object(&screen_capture_kit, c"SCStreamFrameInfoContentRect")?,
                content_scale_key: constant_object(&screen_capture_kit, c"SCStreamFrameInfoContentScale")?,
                scale_factor_key: constant_object(&screen_capture_kit, c"SCStreamFrameInfoScaleFactor")?,
                stream_error_domain: constant_object(&screen_capture_kit, c"SCStreamErrorDomain")?,
                bt601_matrix: constant_object(&core_graphics, c"kCGDisplayStreamYCbCrMatrix_ITU_R_601_4")?,
                srgb_color_space: constant_object(&core_graphics, c"kCGColorSpaceSRGB")?,
                number_class: class(c"NSNumber")?,
                dictionary_class: class(c"NSDictionary")?,
                string_class: class(c"NSString")?,
            })
        }
    }

    /// The pixel buffer of a sample buffer, if it has one.
    ///
    /// # Safety
    ///
    /// The sample buffer must be live. The pixel buffer lives as long as the sample buffer.
    pub unsafe fn pixel_buffer_of(&self, sample: *const c_void) -> *mut c_void {
        // SAFETY: The caller passes a live sample buffer.
        unsafe { (self.image_buffer_of_sample)(sample) }
    }

    /// The surface, four-character code of the pixel format, width and height of a pixel buffer.
    ///
    /// # Safety
    ///
    /// The pixel buffer must be live. The surface, which may be null, lives as long as the pixel buffer.
    pub unsafe fn describe_pixel_buffer(&self, pixel_buffer: *mut c_void) -> (*mut c_void, u32, usize, usize) {
        // SAFETY: The caller passes a live pixel buffer.
        unsafe {
            (
                (self.surface_of_pixel_buffer)(pixel_buffer),
                (self.pixel_format_of_pixel_buffer)(pixel_buffer),
                (self.width_of_pixel_buffer)(pixel_buffer),
                (self.height_of_pixel_buffer)(pixel_buffer),
            )
        }
    }

    /// What the first attachments of a sample buffer say, which ScreenCaptureKit gives each frame. None where it has
    /// none.
    ///
    /// # Safety
    ///
    /// The sample buffer must be live, and the caller must have an autorelease pool in place.
    pub unsafe fn attachments_of(&self, sample: *const c_void) -> Option<FrameAttachments> {
        // SAFETY: The caller passes a live sample buffer, whose attachments, an array of dictionaries, are answered
        // without being made.
        let attachments = unsafe { (self.attachments_of_sample)(sample, 0) };
        if attachments.is_null() {
            return None;
        }
        // SAFETY: A CFArray is an NSArray, which answers its count and its objects.
        let dictionary: RawId = unsafe {
            if send::<_, usize>(attachments.cast_mut(), sel!("count"), ()) == 0 {
                return None;
            }
            send(attachments.cast_mut(), sel!("objectAtIndex:"), (0usize,))
        };
        if !self.is_kind_of(dictionary, self.dictionary_class) {
            return None;
        }

        let number = |key: ConstantObject| {
            // SAFETY: The dictionary is an NSDictionary, which answers the object of a key, or nil.
            let value: RawId = unsafe { send(dictionary.as_ptr(), sel!("objectForKey:"), (key.as_ptr(),)) };
            self.is_kind_of(value, self.number_class).then_some(value)
        };
        // SAFETY: Each value is an NSNumber, which answers its value as any type of number.
        unsafe {
            Some(FrameAttachments {
                status: number(self.status_key).map(|value| send(value.as_ptr(), sel!("integerValue"), ())),
                display_time: number(self.display_time_key)
                    .map(|value| send(value.as_ptr(), sel!("unsignedLongLongValue"), ())),
                content_rect: self.rect_for_key(dictionary, self.content_rect_key),
                content_scale: number(self.content_scale_key)
                    .map(|value| send(value.as_ptr(), sel!("doubleValue"), ())),
                scale_factor: number(self.scale_factor_key).map(|value| send(value.as_ptr(), sel!("doubleValue"), ())),
            })
        }
    }

    fn rect_for_key(&self, dictionary: RawId, key: ConstantObject) -> Option<CGRect> {
        // SAFETY: The dictionary is an NSDictionary, which answers the object of a key, or nil.
        let value: RawId = unsafe { send(dictionary.as_ptr(), sel!("objectForKey:"), (key.as_ptr(),)) };
        if !self.is_kind_of(value, self.dictionary_class) {
            return None;
        }
        let mut rect = CGRect::default();
        // SAFETY: The value is a dictionary, which CoreGraphics reads a rectangle from if it holds one.
        unsafe { (self.rect_from_dictionary)(value.as_ptr(), &raw mut rect) }.then_some(rect)
    }

    fn is_kind_of(&self, object: RawId, class: Class) -> bool {
        // SAFETY: Every object answers `isKindOfClass:`.
        !object.is_nil()
            && unsafe { send::<_, ObjcBool>(object.as_ptr(), sel!("isKindOfClass:"), (class.as_ptr(),)) } != 0
    }

    /// The text of a string, or None where the object is nil or not a string.
    pub fn text_of(&self, string: RawId) -> Option<String> {
        if !self.is_kind_of(string, self.string_class) {
            return None;
        }
        // SAFETY: The object is an NSString, which answers its text as a C string in UTF-8 that lives at least as long
        // as the autorelease pool of the caller.
        let text: *const c_char = unsafe { send(string.as_ptr(), sel!("UTF8String"), ()) };
        // SAFETY: As above.
        (!text.is_null()).then(|| unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned())
    }

    /// Whether an NSError, which may be nil, is one of ScreenCaptureKit's, its code, and a description of it for the
    /// log.
    pub fn describe_error(&self, error: *mut c_void) -> (bool, isize, String) {
        if error.is_null() {
            return (false, 0, "no error".to_string());
        }
        // SAFETY: The error is an NSError, which answers its domain, its code and a description, and the domain is a
        // string, which answers whether it equals another.
        unsafe {
            let domain: RawId = send(error, sel!("domain"), ());
            let is_screen_capture_kit_error = !domain.is_nil()
                && send::<_, ObjcBool>(domain.as_ptr(), sel!("isEqual:"), (self.stream_error_domain.as_ptr(),)) != 0;
            let code: isize = send(error, sel!("code"), ());
            let description: RawId = send(error, sel!("description"), ());
            (
                is_screen_capture_kit_error,
                code,
                self.text_of(description).unwrap_or_default(),
            )
        }
    }
}
