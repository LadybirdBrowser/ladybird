/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The types and functions of CoreFoundation, and the CoreVideo and CoreMedia types, that more than one crate calls
// through. Only what is called is declared.

use std::ffi::{CStr, c_char, c_void};
use std::ptr::NonNull;

pub type CFTypeRef = *const c_void;
pub type CFTypeID = usize;
pub type CFStringRef = *const c_void;
pub type CFArrayRef = *const c_void;
pub type CFMutableArrayRef = *mut c_void;
pub type CFDictionaryRef = *const c_void;
pub type CFMutableDictionaryRef = *mut c_void;
pub type CFDataRef = *const c_void;
pub type CFNumberRef = *const c_void;
pub type CFBooleanRef = *const c_void;
pub type CFIndex = isize;
pub type IOSurfaceRef = *mut c_void;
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

#[repr(C)]
pub struct CFArrayCallBacks {
    _private: [u8; 0],
}

#[repr(C)]
pub struct CFDictionaryCallBacks {
    _private: [u8; 0],
}

// kCFNumberSInt32Type of CFNumber.h.
pub const CF_NUMBER_SINT32_TYPE: CFIndex = 3;
// kCFNumberDoubleType of CFNumber.h.
pub const CF_NUMBER_DOUBLE_TYPE: CFIndex = 13;
// kCFStringEncodingUTF8 of CFString.h.
const CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    pub static kCFTypeArrayCallBacks: CFArrayCallBacks;
    pub static kCFTypeDictionaryKeyCallBacks: CFDictionaryCallBacks;
    pub static kCFTypeDictionaryValueCallBacks: CFDictionaryCallBacks;
    pub static kCFBooleanTrue: CFTypeRef;
    pub static kCFBooleanFalse: CFTypeRef;

    pub fn CFRetain(object: CFTypeRef) -> CFTypeRef;
    pub fn CFRelease(object: CFTypeRef);
    pub fn CFArrayCreate(
        allocator: *const c_void,
        values: *const CFTypeRef,
        count: CFIndex,
        callbacks: *const CFArrayCallBacks,
    ) -> CFArrayRef;
    pub fn CFArrayGetCount(array: CFArrayRef) -> CFIndex;
    pub fn CFArrayGetValueAtIndex(array: CFArrayRef, index: CFIndex) -> CFTypeRef;
    pub fn CFDictionaryCreate(
        allocator: *const c_void,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        count: CFIndex,
        key_callbacks: *const CFDictionaryCallBacks,
        value_callbacks: *const CFDictionaryCallBacks,
    ) -> CFDictionaryRef;
    pub fn CFDictionarySetValue(dictionary: CFMutableDictionaryRef, key: CFTypeRef, value: CFTypeRef);
    pub fn CFNumberCreate(allocator: *const c_void, number_type: CFIndex, value: *const c_void) -> CFNumberRef;
    pub fn CFDataCreate(allocator: *const c_void, bytes: *const u8, length: CFIndex) -> CFDataRef;
    pub fn CFArrayCreateMutable(
        allocator: *const c_void,
        capacity: CFIndex,
        callbacks: *const CFArrayCallBacks,
    ) -> CFMutableArrayRef;
    pub fn CFArrayAppendValue(array: CFMutableArrayRef, value: CFTypeRef);
    pub fn CFDictionaryCreateMutable(
        allocator: *const c_void,
        capacity: CFIndex,
        key_callbacks: *const CFDictionaryCallBacks,
        value_callbacks: *const CFDictionaryCallBacks,
    ) -> CFMutableDictionaryRef;
    pub fn CFGetTypeID(object: CFTypeRef) -> CFTypeID;
    pub fn CFStringGetTypeID() -> CFTypeID;
    pub fn CFBooleanGetTypeID() -> CFTypeID;
    pub fn CFBooleanGetValue(boolean: CFBooleanRef) -> u8;
    fn CFStringCreateWithCString(allocator: *const c_void, string: *const c_char, encoding: u32) -> CFStringRef;
}

// A CoreFoundation object of which this holds one reference, which toll-free bridges to its Objective-C counterpart.
#[derive(Debug, PartialEq, Eq)]
pub struct CfRetained(NonNull<c_void>);

impl CfRetained {
    // Takes over a reference the caller owns, as one that a `Create` or `Copy` function answers.
    // A non-null object must be live, with a reference that the caller hands over.
    #[allow(clippy::missing_safety_doc)]
    pub unsafe fn adopt(object: CFTypeRef) -> Option<CfRetained> {
        NonNull::new(object.cast_mut()).map(CfRetained)
    }

    // Takes a reference of its own to the object.
    // A non-null object must be live.
    #[allow(clippy::missing_safety_doc)]
    pub unsafe fn retain(object: CFTypeRef) -> Option<CfRetained> {
        let object = NonNull::new(object.cast_mut())?;
        // SAFETY: The caller passes a live object.
        unsafe { CFRetain(object.as_ptr()) };
        Some(CfRetained(object))
    }

    pub fn as_ptr(&self) -> CFTypeRef {
        self.0.as_ptr()
    }

    pub fn as_mut_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    pub fn string(value: &CStr) -> CfRetained {
        // SAFETY: The string is a C string in UTF-8, and the answer is a new string the caller owns.
        unsafe {
            CfRetained::adopt(CFStringCreateWithCString(
                std::ptr::null(),
                value.as_ptr(),
                CF_STRING_ENCODING_UTF8,
            ))
        }
        .expect("a new string")
    }

    pub fn number(value: f64) -> CfRetained {
        // SAFETY: The value is a double, and the answer is a new number the caller owns.
        unsafe {
            CfRetained::adopt(CFNumberCreate(
                std::ptr::null(),
                CF_NUMBER_DOUBLE_TYPE,
                (&raw const value).cast(),
            ))
        }
        .expect("a new number")
    }

    pub fn data(bytes: &[u8]) -> CfRetained {
        // SAFETY: The bytes are copied, and the answer is new data the caller owns.
        unsafe {
            CfRetained::adopt(CFDataCreate(
                std::ptr::null(),
                bytes.as_ptr(),
                CFIndex::try_from(bytes.len()).expect("data fits in a CFIndex"),
            ))
        }
        .expect("new data")
    }

    // An array of the objects, each of which it retains.
    // Every object must be live.
    #[allow(clippy::missing_safety_doc)]
    pub unsafe fn array(objects: &[CFTypeRef]) -> CfRetained {
        // SAFETY: The caller passes live objects, the callbacks retain them, and the answer is a new array the caller
        // owns.
        unsafe {
            CfRetained::adopt(CFArrayCreate(
                std::ptr::null(),
                objects.as_ptr(),
                CFIndex::try_from(objects.len()).expect("an array fits in a CFIndex"),
                &raw const kCFTypeArrayCallBacks,
            ))
        }
        .expect("a new array")
    }

    // A dictionary of the keys and values, each of which it retains.
    // Every key and value must be live.
    #[allow(clippy::missing_safety_doc)]
    pub unsafe fn dictionary(entries: &[(CFTypeRef, CFTypeRef)]) -> CfRetained {
        let keys: Vec<CFTypeRef> = entries.iter().map(|(key, _)| *key).collect();
        let values: Vec<CFTypeRef> = entries.iter().map(|(_, value)| *value).collect();
        // SAFETY: The caller passes live keys and values, and this adopts the new dictionary that the call creates.
        unsafe {
            CfRetained::adopt(CFDictionaryCreate(
                std::ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                CFIndex::try_from(entries.len()).expect("a dictionary fits in a CFIndex"),
                &raw const kCFTypeDictionaryKeyCallBacks,
                &raw const kCFTypeDictionaryValueCallBacks,
            ))
        }
        .expect("a new dictionary")
    }
}

impl Clone for CfRetained {
    fn clone(&self) -> Self {
        // SAFETY: This holds a reference to a live object.
        unsafe { CfRetained::retain(self.as_ptr()) }.expect("an object")
    }
}

impl Drop for CfRetained {
    fn drop(&mut self) {
        // SAFETY: This gives up the reference it holds.
        unsafe { CFRelease(self.as_ptr()) };
    }
}
