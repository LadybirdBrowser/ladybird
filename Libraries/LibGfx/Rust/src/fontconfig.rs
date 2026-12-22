/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The configuration of Fontconfig, and how it asks for fonts to be drawn.

use crate::font::Font;
use ak::Span;
use std::cell::UnsafeCell;
use std::ffi::{CStr, CString, c_char, c_double, c_int, c_uint, c_void};
use std::ops::Deref;
use std::ptr::{self, NonNull};
use std::sync::LazyLock;

/// `FcConfig`
#[repr(C)]
pub(crate) struct FcConfig(UnsafeCell<[u8; 0]>);

/// `FcPattern`
#[repr(C)]
pub(crate) struct FcPattern(UnsafeCell<[u8; 0]>);

/// `FcCharSet`
#[repr(C)]
pub(crate) struct FcCharSet(UnsafeCell<[u8; 0]>);

/// `FcObjectSet`
#[repr(C)]
struct FcObjectSet(UnsafeCell<[u8; 0]>);

/// `FcStrList`
#[repr(C)]
struct FcStrList(UnsafeCell<[u8; 0]>);

/// `FcFontSet`
#[repr(C)]
pub(crate) struct FcFontSet {
    font_count: c_int,
    capacity: c_int,
    fonts: *mut *mut FcPattern,
}

/// `FcValue`
#[repr(C)]
struct FcValue {
    /// An `FcType`, which can be negative.
    type_: c_int,
    value: FcValueUnion,
}

/// The union of `FcValue`, with the largest of its members.
#[repr(C)]
#[derive(Clone, Copy)]
union FcValueUnion {
    string: *const c_char,
    number: c_double,
}

/// `FcTypeString` of `FcType`
const TYPE_STRING: c_int = 3;

// NB: The enumerations below are C enums, whose values are never negative. They are passed and returned as c_uint.

/// `FcMatchPattern` of `FcMatchKind`
pub(crate) const MATCH_PATTERN: c_uint = 0;
/// `FcMatchFont`
const MATCH_FONT: c_uint = 1;
/// `FcResultMatch` of `FcResult`
const RESULT_MATCH: c_uint = 0;

pub(crate) const FC_FAMILY: &CStr = c"family";
pub(crate) const FC_SLANT: &CStr = c"slant";
pub(crate) const FC_WEIGHT: &CStr = c"weight";
pub(crate) const FC_WIDTH: &CStr = c"width";
pub(crate) const FC_SPACING: &CStr = c"spacing";
pub(crate) const FC_FILE: &CStr = c"file";
pub(crate) const FC_INDEX: &CStr = c"index";
pub(crate) const FC_COLOR: &CStr = c"color";
pub(crate) const FC_LANG: &CStr = c"lang";
pub(crate) const FC_SCALABLE: &CStr = c"scalable";
const FC_DESKTOP_NAME: &CStr = c"desktop";
const FC_CHARSET: &CStr = c"charset";
const FC_PIXEL_SIZE: &CStr = c"pixelsize";
const FC_ANTIALIAS: &CStr = c"antialias";
const FC_HINTING: &CStr = c"hinting";
const FC_HINT_STYLE: &CStr = c"hintstyle";
const FC_AUTOHINT: &CStr = c"autohint";
const FC_RGBA: &CStr = c"rgba";

const FC_SLANT_ROMAN: c_int = 0;
const FC_SLANT_ITALIC: c_int = 100;
const FC_SLANT_OBLIQUE: c_int = 110;

pub(crate) const FC_PROPORTIONAL: c_int = 0;
pub(crate) const FC_MONO: c_int = 100;

const FC_RGBA_UNKNOWN: c_int = 0;
const FC_RGBA_RGB: c_int = 1;
const FC_RGBA_BGR: c_int = 2;
const FC_RGBA_VRGB: c_int = 3;
const FC_RGBA_VBGR: c_int = 4;

const FC_HINT_NONE: c_int = 0;
const FC_HINT_SLIGHT: c_int = 1;
const FC_HINT_MEDIUM: c_int = 2;
const FC_HINT_FULL: c_int = 3;

// The functions of Fontconfig, as fontconfig.h declares them. An FcBool is an int and an FcChar32 an unsigned int. The
// strings, which are of FcChar8, an unsigned char, are declared as strings of C.
// NB: cbindgen would copy these declarations into RustFFI.h, next to the ones in fontconfig.h that some of its includers
//     see.
/// cbindgen:ignore
mod ffi {
    use super::*;

    unsafe extern "C" {
        pub fn FcInit() -> c_int;

        pub fn FcConfigGetCurrent() -> *mut FcConfig;
        pub fn FcConfigReference(config: *mut FcConfig) -> *mut FcConfig;
        pub fn FcConfigGetFontDirs(config: *mut FcConfig) -> *mut FcStrList;
        pub fn FcConfigSubstitute(config: *mut FcConfig, pattern: *mut FcPattern, kind: c_uint) -> c_int;
        pub fn FcConfigSubstituteWithPat(
            config: *mut FcConfig,
            pattern: *mut FcPattern,
            pattern_of_query: *mut FcPattern,
            kind: c_uint,
        ) -> c_int;
        pub fn FcDefaultSubstitute(pattern: *mut FcPattern);

        pub fn FcStrListNext(list: *mut FcStrList) -> *mut c_char;
        pub fn FcStrListDone(list: *mut FcStrList);

        pub fn FcPatternCreate() -> *mut FcPattern;
        pub fn FcPatternDuplicate(pattern: *const FcPattern) -> *mut FcPattern;
        pub fn FcPatternReference(pattern: *mut FcPattern);
        pub fn FcPatternDestroy(pattern: *mut FcPattern);
        pub fn FcPatternDel(pattern: *mut FcPattern, object: *const c_char) -> c_int;
        pub fn FcPatternRemove(pattern: *mut FcPattern, object: *const c_char, id: c_int) -> c_int;
        pub fn FcPatternAddInteger(pattern: *mut FcPattern, object: *const c_char, value: c_int) -> c_int;
        pub fn FcPatternAddDouble(pattern: *mut FcPattern, object: *const c_char, value: c_double) -> c_int;
        pub fn FcPatternAddString(pattern: *mut FcPattern, object: *const c_char, value: *const c_char) -> c_int;
        pub fn FcPatternAddBool(pattern: *mut FcPattern, object: *const c_char, value: c_int) -> c_int;
        pub fn FcPatternGetInteger(
            pattern: *const FcPattern,
            object: *const c_char,
            id: c_int,
            value: *mut c_int,
        ) -> c_uint;
        pub fn FcPatternGetBool(
            pattern: *const FcPattern,
            object: *const c_char,
            id: c_int,
            value: *mut c_int,
        ) -> c_uint;
        pub fn FcPatternGetString(
            pattern: *const FcPattern,
            object: *const c_char,
            id: c_int,
            value: *mut *mut c_char,
        ) -> c_uint;
        pub fn FcPatternGetCharSet(
            pattern: *const FcPattern,
            object: *const c_char,
            id: c_int,
            value: *mut *mut FcCharSet,
        ) -> c_uint;

        pub fn FcCharSetHasChar(char_set: *const FcCharSet, code_point: c_uint) -> c_int;

        pub fn FcObjectSetCreate() -> *mut FcObjectSet;
        pub fn FcObjectSetAdd(objects: *mut FcObjectSet, object: *const c_char) -> c_int;
        pub fn FcObjectSetDestroy(objects: *mut FcObjectSet);
        pub fn FcPatternFilter(pattern: *mut FcPattern, objects: *const FcObjectSet) -> *mut FcPattern;
        pub fn FcPatternGetWithBinding(
            pattern: *const FcPattern,
            object: *const c_char,
            id: c_int,
            value: *mut FcValue,
            binding: *mut c_uint,
        ) -> c_uint;

        pub fn FcFontSetCreate() -> *mut FcFontSet;
        pub fn FcFontSetAdd(set: *mut FcFontSet, font: *mut FcPattern) -> c_int;
        pub fn FcFontSetDestroy(set: *mut FcFontSet);
        pub fn FcFontSetSort(
            config: *mut FcConfig,
            sets: *mut *mut FcFontSet,
            set_count: c_int,
            pattern: *mut FcPattern,
            trim: c_int,
            char_set: *mut *mut FcCharSet,
            result: *mut c_uint,
        ) -> *mut FcFontSet;

        pub fn FcFontMatch(config: *mut FcConfig, pattern: *mut FcPattern, result: *mut c_uint) -> *mut FcPattern;
        pub fn FcFontSort(
            config: *mut FcConfig,
            pattern: *mut FcPattern,
            trim: c_int,
            char_set: *mut *mut FcCharSet,
            result: *mut c_uint,
        ) -> *mut FcFontSet;
        pub fn FcFontRenderPrepare(
            config: *mut FcConfig,
            pattern: *mut FcPattern,
            font: *mut FcPattern,
        ) -> *mut FcPattern;
        pub fn FcFileScan(
            set: *mut FcFontSet,
            directories: *mut c_void,
            cache: *mut c_void,
            blanks: *mut c_void,
            file: *const c_char,
            force: c_int,
        ) -> c_int;

        pub fn FcStrCmpIgnoreCase(a: *const c_char, b: *const c_char) -> c_int;
        pub safe fn FcWeightFromOpenType(weight: c_int) -> c_int;
    }
}
use ffi::*;

/// An object of Fontconfig that is destroyed by whoever made it.
pub(crate) trait Object {
    /// # Safety
    /// The caller must give up the object.
    unsafe fn destroy(object: *mut Self);
}

impl Object for FcPattern {
    unsafe fn destroy(object: *mut Self) {
        // SAFETY: Guaranteed by the caller.
        unsafe { FcPatternDestroy(object) };
    }
}

impl Object for FcFontSet {
    unsafe fn destroy(object: *mut Self) {
        // SAFETY: Guaranteed by the caller.
        unsafe { FcFontSetDestroy(object) };
    }
}

/// Destroys a fontconfig object at the end of its scope.
pub(crate) struct Owned<T: Object>(NonNull<T>);

impl<T: Object> Owned<T> {
    /// # Safety
    /// The object must be live, with a reference that the caller gives up, or null.
    unsafe fn adopt(object: *mut T) -> Option<Self> {
        NonNull::new(object).map(Self)
    }

    /// Keeps the object for the life of the process.
    pub(crate) fn leak(self) -> &'static T {
        // SAFETY: Nothing destroys the object any more.
        unsafe { std::mem::ManuallyDrop::new(self).0.as_ref() }
    }
}

impl<T: Object> Deref for Owned<T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: This owns the object, so it is live.
        unsafe { self.0.as_ref() }
    }
}

impl<T: Object> Drop for Owned<T> {
    fn drop(&mut self) {
        // SAFETY: This owns the object.
        unsafe { T::destroy(self.0.as_ptr()) };
    }
}

// SAFETY, for the methods of the objects below: a reference to an object keeps it live, and Fontconfig copies the values
//         that it is given. The strings and character sets of a pattern live until the pattern changes or goes away.

impl FcPattern {
    pub(crate) fn create() -> Owned<Self> {
        // SAFETY: The caller gets the reference to the new pattern.
        unsafe { Owned::adopt(FcPatternCreate()) }.expect("fontconfig makes a pattern")
    }

    fn duplicate(&self) -> Owned<Self> {
        // SAFETY: See above. The caller gets the reference to the new pattern.
        unsafe { Owned::adopt(FcPatternDuplicate(self)) }.expect("fontconfig makes a pattern")
    }

    fn as_ptr(&self) -> *mut Self {
        ptr::from_ref(self).cast_mut()
    }

    pub(crate) fn remove_all(&self, object: &CStr) {
        // SAFETY: See above.
        unsafe { FcPatternDel(self.as_ptr(), object.as_ptr()) };
    }

    pub(crate) fn remove(&self, object: &CStr, id: c_int) {
        // SAFETY: See above.
        unsafe { FcPatternRemove(self.as_ptr(), object.as_ptr(), id) };
    }

    pub(crate) fn add_string(&self, object: &CStr, value: &CStr) {
        // SAFETY: See above.
        unsafe { FcPatternAddString(self.as_ptr(), object.as_ptr(), value.as_ptr()) };
    }

    pub(crate) fn add_integer(&self, object: &CStr, value: c_int) {
        // SAFETY: See above.
        unsafe { FcPatternAddInteger(self.as_ptr(), object.as_ptr(), value) };
    }

    fn add_double(&self, object: &CStr, value: f64) {
        // SAFETY: See above.
        unsafe { FcPatternAddDouble(self.as_ptr(), object.as_ptr(), value) };
    }

    pub(crate) fn add_boolean(&self, object: &CStr, value: bool) {
        // SAFETY: See above.
        unsafe { FcPatternAddBool(self.as_ptr(), object.as_ptr(), value.into()) };
    }

    /// A pattern with only these of its objects.
    pub(crate) fn filtered(&self, objects: &[&CStr]) -> Owned<Self> {
        // SAFETY: See above. The new pattern does not refer to the set of objects.
        unsafe {
            let object_set = NonNull::new(FcObjectSetCreate())
                .expect("fontconfig makes a set of objects")
                .as_ptr();
            for object in objects {
                FcObjectSetAdd(object_set, object.as_ptr());
            }
            let pattern = Owned::adopt(FcPatternFilter(self.as_ptr(), object_set));
            FcObjectSetDestroy(object_set);
            pattern.expect("fontconfig makes a pattern")
        }
    }

    pub(crate) fn integer(&self, object: &CStr) -> Option<c_int> {
        let mut value = 0;
        // SAFETY: See above.
        let result = unsafe { FcPatternGetInteger(self, object.as_ptr(), 0, &raw mut value) };
        (result == RESULT_MATCH).then_some(value)
    }

    pub(crate) fn boolean(&self, object: &CStr) -> Option<bool> {
        let mut value = 0;
        // SAFETY: See above.
        let result = unsafe { FcPatternGetBool(self, object.as_ptr(), 0, &raw mut value) };
        (result == RESULT_MATCH).then_some(value != 0)
    }

    /// The string values of an object of the pattern, in order.
    pub(crate) fn strings(&self, object: &CStr) -> impl Iterator<Item = &CStr> {
        (0..).map_while(move |id| {
            let mut value = ptr::null_mut();
            // SAFETY: See above.
            unsafe {
                (FcPatternGetString(self, object.as_ptr(), id, &raw mut value) == RESULT_MATCH)
                    .then(|| CStr::from_ptr(value))
            }
        })
    }

    /// The string values of an object of the pattern with their `FcValueBinding`s, in order.
    pub(crate) fn strings_with_bindings(&self, object: &CStr) -> impl Iterator<Item = (c_uint, &CStr)> {
        (0..)
            .map_while(move |id| {
                let mut value = FcValue {
                    type_: 0,
                    value: FcValueUnion { number: 0.0 },
                };
                let mut binding = 0;
                // SAFETY: See above.
                let result =
                    unsafe { FcPatternGetWithBinding(self, object.as_ptr(), id, &raw mut value, &raw mut binding) };
                (result == RESULT_MATCH).then_some((binding, value))
            })
            .filter(|(_, value)| value.type_ == TYPE_STRING)
            // SAFETY: See above. The type of the value says that it is a string.
            .map(|(binding, value)| (binding, unsafe { CStr::from_ptr(value.value.string) }))
    }

    pub(crate) fn char_set(&self) -> Option<&FcCharSet> {
        let mut char_set = ptr::null_mut();
        // SAFETY: See above.
        unsafe {
            (FcPatternGetCharSet(self, FC_CHARSET.as_ptr(), 0, &raw mut char_set) == RESULT_MATCH)
                .then(|| &*char_set.cast_const())
        }
    }
}

impl FcCharSet {
    pub(crate) fn contains(&self, code_point: u32) -> bool {
        // SAFETY: See above.
        unsafe { FcCharSetHasChar(self, code_point) != 0 }
    }
}

impl FcFontSet {
    pub(crate) fn create() -> Owned<Self> {
        // SAFETY: The caller gets the new set.
        unsafe { Owned::adopt(FcFontSetCreate()) }.expect("fontconfig makes a set of fonts")
    }

    pub(crate) fn fonts(&self) -> &[&FcPattern] {
        // SAFETY: See above. The set has `font_count` patterns, none of which is null.
        unsafe { ak::slice_from_raw_parts(self.fonts.cast(), self.font_count as usize) }
    }
}

impl Owned<FcFontSet> {
    pub(crate) fn add(&mut self, font: &FcPattern) {
        // SAFETY: See above. The set takes over the reference to the font.
        unsafe {
            FcPatternReference(font.as_ptr());
            FcFontSetAdd(self.0.as_ptr(), font.as_ptr());
        }
    }

    /// Adds the fonts of a file.
    pub(crate) fn scan_file(&mut self, path: &CStr) {
        let null = ptr::null_mut();
        // SAFETY: See above. Fontconfig scans a file without the directories, the cache and the blanks.
        unsafe { FcFileScan(self.0.as_ptr(), null, null, null, path.as_ptr(), 1) };
    }
}

pub(crate) fn is_same_string_ignoring_case(a: &CStr, b: &CStr) -> bool {
    // SAFETY: Fontconfig reads the strings.
    unsafe { FcStrCmpIgnoreCase(a.as_ptr(), b.as_ptr()) == 0 }
}

/// The FC_WEIGHT value for a CSS weight.
pub(crate) fn fontconfig_weight(weight: u16) -> c_int {
    FcWeightFromOpenType(weight.into())
}

/// The FC_SLANT value for a slope of 0 for upright, 1 for italic or 2 for oblique.
pub(crate) fn fontconfig_slant(slope: u8) -> c_int {
    match slope {
        1 => FC_SLANT_ITALIC,
        2 => FC_SLANT_OBLIQUE,
        _ => FC_SLANT_ROMAN,
    }
}

/// A reference to the configuration of the process, which never changes once loaded.
#[derive(Clone, Copy)]
pub(crate) struct Configuration(NonNull<FcConfig>);

// SAFETY: Any number of threads may apply the rules of a loaded configuration at once. Whoever matches fonts with it holds
//         the lock of the matcher.
unsafe impl Send for Configuration {}
// SAFETY: See the Send implementation above.
unsafe impl Sync for Configuration {}

static CONFIGURATION: LazyLock<Configuration> = LazyLock::new(|| {
    // SAFETY: The configuration is live once Fontconfig is initialized, and keeps the reference that this takes.
    unsafe {
        assert!(FcInit() != 0, "fontconfig has a configuration");
        Configuration(NonNull::new(FcConfigReference(FcConfigGetCurrent())).expect("fontconfig has a configuration"))
    }
});

// SAFETY, for the methods: the configuration lives as long as the process, and see the one for the objects above.
impl Configuration {
    pub(crate) fn of_process() -> Self {
        *CONFIGURATION
    }

    /// Applies the rules of the configuration for patterns to the query.
    pub(crate) fn substitute(self, query: &FcPattern) {
        // SAFETY: See above.
        unsafe { FcConfigSubstitute(self.0.as_ptr(), query.as_ptr(), MATCH_PATTERN) };
    }

    pub(crate) fn match_font(self, query: &FcPattern) -> Option<Owned<FcPattern>> {
        let mut result = RESULT_MATCH;
        // SAFETY: See above. The caller gets the reference to the font.
        unsafe { Owned::adopt(FcFontMatch(self.0.as_ptr(), query.as_ptr(), &raw mut result)) }
    }

    /// All fonts of the configuration from the best to the worst match.
    pub(crate) fn sort_fonts(self, query: &FcPattern) -> Option<Owned<FcFontSet>> {
        let mut result = RESULT_MATCH;
        // SAFETY: See above. The caller gets the new set.
        unsafe {
            Owned::adopt(FcFontSort(
                self.0.as_ptr(),
                query.as_ptr(),
                0,
                ptr::null_mut(),
                &raw mut result,
            ))
        }
    }

    /// The fonts of the set from the best to the worst match.
    pub(crate) fn sort_fonts_of(self, set: &FcFontSet, query: &FcPattern) -> Option<Owned<FcFontSet>> {
        let mut result = RESULT_MATCH;
        let mut sets = [ptr::from_ref(set).cast_mut()];
        // SAFETY: See above. The caller gets the new set.
        unsafe {
            Owned::adopt(FcFontSetSort(
                self.0.as_ptr(),
                sets.as_mut_ptr(),
                1,
                query.as_ptr(),
                0,
                ptr::null_mut(),
                &raw mut result,
            ))
        }
    }

    /// The font as a match for the query gives it, with the rules of the configuration for fonts applied.
    pub(crate) fn prepare_font(self, query: &FcPattern, font: &FcPattern) -> Option<Owned<FcPattern>> {
        // SAFETY: See above. The caller gets the reference to the new pattern.
        unsafe { Owned::adopt(FcFontRenderPrepare(self.0.as_ptr(), query.as_ptr(), font.as_ptr())) }
    }

    fn resolve_rendering_pattern(self, query: &FcPattern, font_family: Option<&CStr>) -> Owned<FcPattern> {
        self.substitute(query);
        // The display-wide lookup has no font size or style for a rule to match.
        if font_family.is_some() {
            substitute_defaults(query);
        } else {
            let defaults = FcPattern::create();
            substitute_defaults(&defaults);
            if query.strings(FC_DESKTOP_NAME).next().is_none()
                && let Some(desktop) = defaults.strings(FC_DESKTOP_NAME).next()
            {
                query.add_string(FC_DESKTOP_NAME, desktop);
            }
        }

        // Substitute a duplicate of the query in place of a matched font, so that font-target rules apply without
        // matching against the font set.
        let pattern = query.duplicate();

        // Pattern substitution can add default families even when querying the display's pixel order. Only a
        // selected font should match a font-target family rule.
        pattern.remove_all(FC_FAMILY);
        if let Some(font_family) = font_family {
            pattern.add_string(FC_FAMILY, font_family);
        }

        // SAFETY: See above.
        unsafe { FcConfigSubstituteWithPat(self.0.as_ptr(), pattern.as_ptr(), query.as_ptr(), MATCH_FONT) };
        pattern
    }
}

/// Gives the properties that the query does not have the defaults of Fontconfig.
pub(crate) fn substitute_defaults(query: &FcPattern) {
    // SAFETY: The reference keeps the pattern live.
    unsafe { FcDefaultSubstitute(query.as_ptr()) };
}

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FontHintingStyle {
    None,
    Slight,
    Normal,
    Full,
}

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FontSubpixelOrder {
    None,
    Rgb,
    Bgr,
    VerticalRgb,
    VerticalBgr,
}

#[repr(C)]
pub struct FontRenderingOptions {
    pub hinting_style: FontHintingStyle,
    pub force_autohinting: bool,
    pub allows_lcd_text: bool,
}

fn subpixel_order_of(pattern: &FcPattern) -> FontSubpixelOrder {
    if !pattern.boolean(FC_ANTIALIAS).unwrap_or(true) {
        return FontSubpixelOrder::None;
    }
    match pattern.integer(FC_RGBA).unwrap_or(FC_RGBA_UNKNOWN) {
        FC_RGBA_RGB => FontSubpixelOrder::Rgb,
        FC_RGBA_BGR => FontSubpixelOrder::Bgr,
        FC_RGBA_VRGB => FontSubpixelOrder::VerticalRgb,
        FC_RGBA_VBGR => FontSubpixelOrder::VerticalBgr,
        _ => FontSubpixelOrder::None,
    }
}

/// The string up to its first null character, as C reads it.
pub(crate) fn c_string(bytes: &[u8]) -> CString {
    let length = bytes.iter().position(|&byte| byte == 0).unwrap_or(bytes.len());
    CString::new(&bytes[..length]).expect("the string ends before its first null character")
}

/// Loads the configuration, unless it is loaded already.
#[unsafe(no_mangle)]
pub extern "C" fn fontconfig_rust_load() {
    Configuration::of_process();
}

/// Writes how the configuration asks for a font to be drawn, at its size times a scale.
#[unsafe(no_mangle)]
pub extern "C" fn fontconfig_rust_rendering_options(font: &Font, scale: f32, options: &mut FontRenderingOptions) {
    let facts = font.facts();
    let font_family = c_string(String::from_utf16_lossy(&font.typeface().facts().family.to_utf16()).as_bytes());

    let query = FcPattern::create();
    query.add_string(FC_FAMILY, &font_family);
    query.add_double(FC_PIXEL_SIZE, (facts.pixel_size * scale).into());
    query.add_integer(FC_WEIGHT, fontconfig_weight(facts.style.weight));
    query.add_integer(FC_SLANT, fontconfig_slant(facts.style.slope));

    let pattern = Configuration::of_process().resolve_rendering_pattern(&query, Some(&font_family));

    let hinting_enabled = pattern.boolean(FC_HINTING).unwrap_or(true);
    let hint_style = pattern.integer(FC_HINT_STYLE).unwrap_or(FC_HINT_FULL);
    options.hinting_style = match hint_style {
        _ if !hinting_enabled => FontHintingStyle::None,
        FC_HINT_NONE => FontHintingStyle::None,
        FC_HINT_SLIGHT => FontHintingStyle::Slight,
        FC_HINT_MEDIUM => FontHintingStyle::Normal,
        _ => FontHintingStyle::Full,
    };
    options.force_autohinting = pattern.boolean(FC_AUTOHINT).unwrap_or(false);
    options.allows_lcd_text = subpixel_order_of(&pattern) != FontSubpixelOrder::None;
}

/// The order of the subpixels of the display.
#[unsafe(no_mangle)]
pub extern "C" fn fontconfig_rust_subpixel_order() -> FontSubpixelOrder {
    subpixel_order_of(&Configuration::of_process().resolve_rendering_pattern(&FcPattern::create(), None))
}

/// Calls `visit` with the path of each directory that has fonts.
#[unsafe(no_mangle)]
pub extern "C" fn fontconfig_rust_for_each_font_directory(
    context: *mut c_void,
    visit: extern "C" fn(*mut c_void, Span<u8>),
) {
    // SAFETY: The configuration is live, and the list keeps its strings until it is done.
    unsafe {
        let directories = FcConfigGetFontDirs(Configuration::of_process().0.as_ptr());
        while let Some(directory) = NonNull::new(FcStrListNext(directories)) {
            visit(context, Span::new(CStr::from_ptr(directory.as_ptr()).to_bytes()));
        }
        FcStrListDone(directories);
    }
}
