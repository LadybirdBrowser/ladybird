/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The functions of CoreText, CoreGraphics and CoreFoundation that match and open installed fonts, and safe ways to call
//! them.

use super::core_text_rules::Coordinate;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::ops::Deref;
use std::ptr::{self, NonNull};

pub(super) use functions::*;

/// A reference to an object of CoreFoundation, which the functions with Create or Copy in their name give. The functions
/// with Get in their name lend an object instead.
#[repr(transparent)]
pub(super) struct Owned<T: Object>(NonNull<T>);

impl<T: Object> Deref for Owned<T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: This has a reference to the object.
        unsafe { self.0.as_ref() }
    }
}

impl<T: Object> Drop for Owned<T> {
    fn drop(&mut self) {
        // SAFETY: This owns the reference that it releases.
        unsafe { CFRelease(self.0.cast()) };
    }
}

// SAFETY: References to an object are counted atomically, and any number of threads can use a font at once.
unsafe impl Send for Owned<CTFont> {}
// SAFETY: See the Send implementation above.
unsafe impl Sync for Owned<CTFont> {}

impl Owned<CFType> {
    /// # Safety
    /// The object must be a `T`.
    pub(super) unsafe fn downcast<T: Object>(self) -> Owned<T> {
        Owned(ManuallyDrop::new(self).0.cast())
    }
}

/// Any object of CoreFoundation.
///
/// # Safety
/// The type must be opaque, and stand for objects that `CFRelease` takes.
pub(super) unsafe trait Object: Sized {
    fn as_object(&self) -> &CFType {
        // SAFETY: Every object is a CFType, which is opaque.
        unsafe { &*ptr::from_ref(self).cast() }
    }
}

macro_rules! objects {
    ($($name:ident)*) => {
        $(
            #[repr(C)]
            pub(in crate::system_fonts) struct $name {
                _private: [u8; 0],
            }

            // SAFETY: The type is opaque and stands for the objects of this name.
            unsafe impl Object for $name {}
        )*
    };
}

// NB: cbindgen would copy these declarations into RustFFI.h.
/// cbindgen:ignore
#[allow(
    clippy::upper_case_acronyms,
    reason = "the types have the names that Apple gives them"
)]
mod functions {
    use super::{Object, Owned};
    use crate::harfbuzz::HbFace;
    use std::ffi::c_void;
    use std::ptr::NonNull;

    objects! {
        CFType CFAllocator CFArray CFData CFDictionary CFNumber CFSet CFString CFURL
        CTFont CTFontDescriptor CGFont CGPath
    }

    /// The callbacks of a collection, or a transform, of which this names none itself.
    #[repr(C)]
    pub(in crate::system_fonts) struct Opaque {
        _private: [u8; 0],
    }

    pub(super) type Boolean = u8;

    #[repr(C)]
    pub(super) struct CFRange {
        pub(super) location: isize,
        pub(super) length: isize,
    }

    #[repr(C)]
    pub(super) struct CFAllocatorContext {
        pub(super) version: isize,
        pub(super) info: *mut c_void,
        pub(super) retain: Option<extern "C" fn(info: *const c_void) -> *const c_void>,
        pub(super) release: Option<extern "C" fn(info: *const c_void)>,
        pub(super) copy_description: Option<extern "C" fn(info: *const c_void) -> *const CFString>,
        pub(super) allocate: Option<extern "C" fn(size: isize, hint: usize, info: *mut c_void) -> *mut c_void>,
        pub(super) reallocate:
            Option<extern "C" fn(pointer: *mut c_void, size: isize, hint: usize, info: *mut c_void) -> *mut c_void>,
        pub(super) deallocate: Option<extern "C" fn(pointer: *mut c_void, info: *mut c_void)>,
        pub(super) preferred_size: Option<extern "C" fn(size: isize, hint: usize, info: *mut c_void) -> isize>,
    }

    pub(super) const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    pub(super) const K_CF_NUMBER_SINT64_TYPE: isize = 4;
    pub(super) const K_CF_NUMBER_DOUBLE_TYPE: isize = 13;

    pub(in crate::system_fonts) const K_CT_FONT_UI_FONT_USER: u32 = 0;
    pub(in crate::system_fonts) const K_CT_FONT_UI_FONT_SYSTEM: u32 = 2;
    pub(in crate::system_fonts) const K_CT_FONT_TRAIT_COLOR_GLYPHS: u32 = 1 << 13;

    // The values of CGPathElementType of CGPath.h.
    pub(in crate::system_fonts) const CG_PATH_ELEMENT_MOVE_TO_POINT: i32 = 0;
    pub(in crate::system_fonts) const CG_PATH_ELEMENT_ADD_LINE_TO_POINT: i32 = 1;
    pub(in crate::system_fonts) const CG_PATH_ELEMENT_ADD_QUAD_CURVE_TO_POINT: i32 = 2;
    pub(in crate::system_fonts) const CG_PATH_ELEMENT_ADD_CURVE_TO_POINT: i32 = 3;
    pub(in crate::system_fonts) const CG_PATH_ELEMENT_CLOSE_SUBPATH: i32 = 4;

    #[repr(C)]
    pub(in crate::system_fonts) struct CGPoint {
        pub(in crate::system_fonts) x: f64,
        pub(in crate::system_fonts) y: f64,
    }

    #[repr(C)]
    pub(in crate::system_fonts) struct CGPathElement {
        pub(in crate::system_fonts) element_type: i32,
        pub(in crate::system_fonts) points: *mut CGPoint,
    }

    // NB: A function that takes only borrowed objects and numbers is safe. A result of None is a null pointer. An
    //     allocator of None is `kCFAllocatorDefault`, which is null.
    unsafe extern "C" {
        // CoreFoundation
        pub(super) fn CFRelease(object: NonNull<c_void>);
        pub(super) fn CFAllocatorCreate(
            allocator: Option<&CFAllocator>,
            context: *mut CFAllocatorContext,
        ) -> Option<Owned<CFAllocator>>;
        pub(super) fn CFStringCreateWithCharacters(
            allocator: Option<&CFAllocator>,
            characters: *const u16,
            length: isize,
        ) -> Option<Owned<CFString>>;
        pub(super) fn CFStringCreateWithBytes(
            allocator: Option<&CFAllocator>,
            bytes: *const u8,
            length: isize,
            encoding: u32,
            is_external_representation: Boolean,
        ) -> Option<Owned<CFString>>;
        pub(super) safe fn CFStringGetLength(string: &CFString) -> isize;
        pub(super) fn CFStringGetCharacters(string: &CFString, range: CFRange, buffer: *mut u16);
        pub(super) fn CFNumberCreate(
            allocator: Option<&CFAllocator>,
            number_type: isize,
            value: *const c_void,
        ) -> Option<Owned<CFNumber>>;
        pub(super) fn CFNumberGetValue(number: *const CFNumber, number_type: isize, value: *mut c_void) -> Boolean;
        pub(super) safe static kCFTypeDictionaryKeyCallBacks: Opaque;
        pub(super) safe static kCFTypeDictionaryValueCallBacks: Opaque;
        pub(super) fn CFDictionaryCreate(
            allocator: Option<&CFAllocator>,
            keys: *const &CFType,
            values: *const &CFType,
            count: isize,
            key_callbacks: &Opaque,
            value_callbacks: &Opaque,
        ) -> Option<Owned<CFDictionary>>;
        pub(super) safe fn CFDictionaryGetCount(dictionary: &CFDictionary) -> isize;
        pub(super) fn CFDictionaryGetKeysAndValues(
            dictionary: &CFDictionary,
            keys: *mut *const c_void,
            values: *mut *const c_void,
        );
        pub(super) safe static kCFTypeSetCallBacks: Opaque;
        pub(super) fn CFSetCreate(
            allocator: Option<&CFAllocator>,
            values: *const &CFType,
            count: isize,
            callbacks: &Opaque,
        ) -> Option<Owned<CFSet>>;
        pub(super) safe fn CFArrayGetCount(array: &CFArray) -> isize;
        pub(super) fn CFArrayGetValueAtIndex(array: &CFArray, index: isize) -> *const c_void;
        pub(super) fn CFDataCreateWithBytesNoCopy(
            allocator: Option<&CFAllocator>,
            bytes: *const u8,
            length: isize,
            bytes_deallocator: Option<&CFAllocator>,
        ) -> Option<Owned<CFData>>;
        pub(super) fn CFURLGetFileSystemRepresentation(
            url: &CFURL,
            resolve_against_base: Boolean,
            buffer: *mut u8,
            buffer_length: isize,
        ) -> Boolean;

        // CoreGraphics
        pub(super) fn CGPathApply(
            path: &CGPath,
            info: *mut c_void,
            function: unsafe extern "C" fn(info: *mut c_void, element: *const CGPathElement),
        );

        // CoreText
        pub(in crate::system_fonts) safe static kCTFontNameAttribute: &'static CFString;
        pub(in crate::system_fonts) safe static kCTFontFamilyNameAttribute: &'static CFString;
        pub(in crate::system_fonts) safe static kCTFontURLAttribute: &'static CFString;
        pub(in crate::system_fonts) safe static kCTFontTraitsAttribute: &'static CFString;
        pub(in crate::system_fonts) safe static kCTFontVariationAttribute: &'static CFString;
        pub(in crate::system_fonts) safe static kCTFontWeightTrait: &'static CFString;
        pub(in crate::system_fonts) safe static kCTFontWidthTrait: &'static CFString;
        pub(in crate::system_fonts) safe static kCTFontSlantTrait: &'static CFString;
        pub(in crate::system_fonts) safe fn CTFontDescriptorCreateWithAttributes(
            attributes: &CFDictionary,
        ) -> Option<Owned<CTFontDescriptor>>;
        pub(in crate::system_fonts) safe fn CTFontDescriptorCreateMatchingFontDescriptor(
            descriptor: &CTFontDescriptor,
            mandatory_attributes: Option<&CFSet>,
        ) -> Option<Owned<CTFontDescriptor>>;
        pub(in crate::system_fonts) safe fn CTFontDescriptorCopyAttribute(
            descriptor: &CTFontDescriptor,
            attribute: &CFString,
        ) -> Option<Owned<CFType>>;
        pub(in crate::system_fonts) safe fn CTFontCreateWithFontDescriptor(
            descriptor: &CTFontDescriptor,
            size: f64,
            matrix: Option<&Opaque>,
        ) -> Option<Owned<CTFont>>;
        pub(in crate::system_fonts) safe fn CTFontCreateWithName(
            name: &CFString,
            size: f64,
            matrix: Option<&Opaque>,
        ) -> Option<Owned<CTFont>>;
        pub(in crate::system_fonts) safe fn CTFontCreateUIFontForLanguage(
            ui_type: u32,
            size: f64,
            language: Option<&CFString>,
        ) -> Option<Owned<CTFont>>;
        pub(in crate::system_fonts) safe fn CTFontCreateCopyWithAttributes(
            font: &CTFont,
            size: f64,
            matrix: Option<&Opaque>,
            attributes: Option<&CTFontDescriptor>,
        ) -> Option<Owned<CTFont>>;
        pub(super) fn CTFontCreateForStringWithLanguage(
            current_font: &CTFont,
            string: &CFString,
            range: CFRange,
            language: Option<&CFString>,
        ) -> Option<Owned<CTFont>>;
        pub(in crate::system_fonts) safe fn CTFontCopyPostScriptName(font: &CTFont) -> Option<Owned<CFString>>;
        pub(in crate::system_fonts) safe fn CTFontCopyFamilyName(font: &CTFont) -> Option<Owned<CFString>>;
        pub(in crate::system_fonts) safe fn CTFontCopyAttribute(
            font: &CTFont,
            attribute: &CFString,
        ) -> Option<Owned<CFType>>;
        pub(super) safe fn CTFontCopyVariation(font: &CTFont) -> Option<Owned<CFDictionary>>;
        pub(super) fn CTFontCopyGraphicsFont(
            font: &CTFont,
            attributes: *mut *const CTFontDescriptor,
        ) -> Option<Owned<CGFont>>;
        pub(in crate::system_fonts) safe fn CTFontGetSymbolicTraits(font: &CTFont) -> u32;
        pub(super) fn CTFontGetGlyphsForCharacters(
            font: &CTFont,
            characters: *const u16,
            glyphs: *mut u16,
            count: isize,
        ) -> bool;
        pub(in crate::system_fonts) safe fn CTFontCreatePathForGlyph(
            font: &CTFont,
            glyph: u16,
            matrix: Option<&Opaque>,
        ) -> Option<Owned<CGPath>>;
        pub(in crate::system_fonts) safe fn CTFontManagerCopyAvailableFontURLs() -> Option<Owned<CFArray>>;
        pub(in crate::system_fonts) safe fn CTFontManagerCreateFontDescriptorFromData(
            data: &CFData,
        ) -> Option<Owned<CTFontDescriptor>>;
        pub(in crate::system_fonts) safe fn CTFontManagerCreateFontDescriptorsFromData(
            data: &CFData,
        ) -> Option<Owned<CFArray>>;

        // hb-coretext.h. The face keeps a reference to the font.
        pub(in crate::system_fonts) safe fn hb_coretext_face_create(font: &CGFont) -> *mut HbFace;
    }
}

pub(super) fn string(code_units: &[u16]) -> Option<Owned<CFString>> {
    // SAFETY: The string copies as many code units as there are.
    unsafe { CFStringCreateWithCharacters(None, code_units.as_ptr(), code_units.len() as isize) }
}

pub(super) fn string_from_utf8(text: &str) -> Option<Owned<CFString>> {
    // SAFETY: The string copies as many bytes as there are.
    unsafe { CFStringCreateWithBytes(None, text.as_ptr(), text.len() as isize, K_CF_STRING_ENCODING_UTF8, 0) }
}

pub(super) fn code_units_of(string: &CFString) -> Vec<u16> {
    let length = CFStringGetLength(string);
    let mut code_units = vec![0; length as usize];
    // SAFETY: There is room for each code unit of the range, which is the whole string.
    unsafe { CFStringGetCharacters(string, CFRange { location: 0, length }, code_units.as_mut_ptr()) };
    code_units
}

pub(super) fn integer(value: i64) -> Option<Owned<CFNumber>> {
    // SAFETY: The value has the type that it is said to have.
    unsafe { CFNumberCreate(None, K_CF_NUMBER_SINT64_TYPE, (&raw const value).cast()) }
}

pub(super) fn double(value: f64) -> Option<Owned<CFNumber>> {
    // SAFETY: The value has the type that it is said to have.
    unsafe { CFNumberCreate(None, K_CF_NUMBER_DOUBLE_TYPE, (&raw const value).cast()) }
}

pub(super) fn dictionary(entries: &[(&CFType, &CFType)]) -> Option<Owned<CFDictionary>> {
    let (keys, values): (Vec<_>, Vec<_>) = entries.iter().copied().unzip();
    // SAFETY: There are as many keys and values as entries, and the dictionary retains them.
    unsafe {
        CFDictionaryCreate(
            None,
            keys.as_ptr(),
            values.as_ptr(),
            entries.len() as isize,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        )
    }
}

pub(super) fn set_of_one(value: &CFType) -> Option<Owned<CFSet>> {
    // SAFETY: There is one value, which the set retains.
    unsafe { CFSetCreate(None, &raw const value, 1, &kCFTypeSetCallBacks) }
}

/// # Safety
/// The array must have only objects of type `T`.
pub(super) unsafe fn items_of<'a, T: Object + 'a>(array: &'a CFArray) -> impl Iterator<Item = &'a T> {
    // SAFETY: The index is in the array, which keeps the object alive.
    (0..CFArrayGetCount(array)).map(move |index| unsafe { &*CFArrayGetValueAtIndex(array, index).cast() })
}

/// The path of a file URL as CoreFoundation gives it to the file system.
pub(super) fn path_of(url: &CFURL) -> Option<Vec<u8>> {
    // MAXPATHLEN of sys/param.h
    let mut path = vec![0; 1024];
    // SAFETY: The function writes no more than the buffer has room for.
    if unsafe { CFURLGetFileSystemRepresentation(url, 1, path.as_mut_ptr(), path.len() as isize) } == 0 {
        return None;
    }
    let length = path.iter().position(|&byte| byte == 0)?;
    path.truncate(length);
    Some(path)
}

/// Data that calls `reference` with `owner` for as long as CoreFoundation uses the bytes, and `release` after that.
///
/// # Safety
/// The bytes must live for as long as a reference to the owner does.
pub(super) unsafe fn data_kept_by(
    bytes: &[u8],
    owner: NonNull<c_void>,
    reference: extern "C" fn(*const c_void) -> *const c_void,
    release: extern "C" fn(*const c_void),
) -> Option<Owned<CFData>> {
    extern "C" fn deallocate(_pointer: *mut c_void, _info: *mut c_void) {}

    let mut context = CFAllocatorContext {
        version: 0,
        info: owner.as_ptr(),
        retain: Some(reference),
        release: Some(release),
        copy_description: None,
        allocate: None,
        reallocate: None,
        deallocate: Some(deallocate),
        preferred_size: None,
    };
    // SAFETY: The data keeps the allocator, which keeps the owner of the bytes. CoreFoundation copies the context.
    unsafe {
        let allocator = CFAllocatorCreate(None, &raw mut context)?;
        CFDataCreateWithBytesNoCopy(None, bytes.as_ptr(), bytes.len() as isize, Some(&allocator))
    }
}

/// The coordinates that the variation of a font sets, or None for a font without a variation. CoreText leaves the axes at
/// their default values out of the variation.
pub(super) fn variation_of(font: &CTFont) -> Option<Vec<Coordinate>> {
    let variation = CTFontCopyVariation(font)?;
    let count = CFDictionaryGetCount(&variation) as usize;
    let mut tags = vec![ptr::null(); count];
    let mut values = vec![ptr::null(); count];
    // SAFETY: There is room for each entry, and a variation has only numbers.
    unsafe {
        CFDictionaryGetKeysAndValues(&variation, tags.as_mut_ptr(), values.as_mut_ptr());
        let coordinates = tags
            .iter()
            .zip(&values)
            .map(|(tag, value)| {
                let mut coordinate = Coordinate { tag: 0, value: 0.0 };
                CFNumberGetValue(tag.cast(), K_CF_NUMBER_SINT64_TYPE, (&raw mut coordinate.tag).cast());
                CFNumberGetValue(
                    value.cast(),
                    K_CF_NUMBER_DOUBLE_TYPE,
                    (&raw mut coordinate.value).cast(),
                );
                coordinate
            })
            .collect();
        Some(coordinates)
    }
}

/// The font that CoreText draws a string with in place of `base_font`, where that font does not have it.
pub(super) fn font_for_string(
    base_font: &CTFont,
    code_units: &[u16],
    language: Option<&CFString>,
) -> Option<Owned<CTFont>> {
    let string = string(code_units)?;
    let range = CFRange {
        location: 0,
        length: CFStringGetLength(&string),
    };
    // SAFETY: The range is the whole string.
    unsafe { CTFontCreateForStringWithLanguage(base_font, &string, range, language) }
}

/// Whether a font has a glyph for one code point, given as its code units.
pub(super) fn has_glyph(font: &CTFont, code_units: &[u16]) -> bool {
    let mut glyphs = vec![0; code_units.len()];
    // SAFETY: There is room for a glyph of each code unit.
    unsafe { CTFontGetGlyphsForCharacters(font, code_units.as_ptr(), glyphs.as_mut_ptr(), glyphs.len() as isize) }
}

pub(super) fn graphics_font_of(font: &CTFont) -> Option<Owned<CGFont>> {
    // SAFETY: The attributes are not asked for.
    unsafe { CTFontCopyGraphicsFont(font, ptr::null_mut()) }
}

/// Calls `visit` with each element of a path.
pub(super) fn for_each_element<Visit: FnMut(&CGPathElement)>(path: &CGPath, mut visit: Visit) {
    unsafe extern "C" fn visit_one<Visit: FnMut(&CGPathElement)>(info: *mut c_void, element: *const CGPathElement) {
        // SAFETY: This is the callback below, which nothing else uses during the call, and a live element.
        unsafe { (*info.cast::<Visit>())(&*element) };
    }
    // SAFETY: The function gets the callback that it goes with.
    unsafe { CGPathApply(path, (&raw mut visit).cast(), visit_one::<Visit>) };
}
