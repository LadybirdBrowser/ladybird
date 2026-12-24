/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The HarfBuzz functions, types and values that text layout and fonts use, as HarfBuzz 10.2 declares them.
//!
//! The crate does not link HarfBuzz itself: every library and executable that links the crate links the HarfBuzz that
//! CMake found for LibGfx, so that there is one HarfBuzz in a process. LibGfx/TextLayout.cpp checks the layouts and
//! values here against the HarfBuzz headers.

use std::ffi::{c_char, c_int, c_uint, c_void};
use std::ptr::NonNull;

/// `hb_buffer_t`
#[repr(C)]
pub struct HbBuffer {
    _private: [u8; 0],
}

/// `hb_font_t`
#[repr(C)]
pub struct HbFont {
    _private: [u8; 0],
}

/// `hb_face_t`
#[repr(C)]
pub struct HbFace {
    _private: [u8; 0],
}

/// `hb_blob_t`
#[repr(C)]
pub struct HbBlob {
    _private: [u8; 0],
}

/// `hb_draw_funcs_t`
#[repr(C)]
pub struct HbDrawFuncs {
    _private: [u8; 0],
}

/// `hb_unicode_funcs_t`
#[repr(C)]
pub struct HbUnicodeFuncs {
    _private: [u8; 0],
}

/// `hb_glyph_info_t`
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct HbGlyphInfo {
    pub codepoint: u32,
    pub mask: u32,
    pub cluster: u32,
    pub var1: u32,
    pub var2: u32,
}

/// `hb_glyph_position_t`
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct HbGlyphPosition {
    pub x_advance: i32,
    pub y_advance: i32,
    pub x_offset: i32,
    pub y_offset: i32,
    pub var: u32,
}

/// `hb_feature_t`
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct HbFeature {
    pub tag: u32,
    pub value: u32,
    pub start: c_uint,
    pub end: c_uint,
}

/// `hb_glyph_extents_t`, in font units with y pointing up.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct HbGlyphExtents {
    pub x_bearing: i32,
    pub y_bearing: i32,
    pub width: i32,
    pub height: i32,
}

/// `hb_ot_math_glyph_variant_t`, with the advance in the units of the font scale.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct HbOtMathGlyphVariant {
    pub glyph: u32,
    pub advance: i32,
}

/// `hb_ot_math_glyph_part_t`, with the lengths in the units of the font scale.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct HbOtMathGlyphPart {
    pub glyph: u32,
    pub start_connector_length: i32,
    pub end_connector_length: i32,
    pub full_advance: i32,
    pub flags: u32,
}

/// `hb_ot_name_entry_t`
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct HbOtNameEntry {
    pub name_id: c_uint,
    pub var: u32,
    /// An `hb_language_t`.
    pub language: *const c_void,
}

/// `hb_ot_var_axis_info_t`
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct HbOtVarAxisInfo {
    pub axis_index: c_uint,
    pub tag: u32,
    pub name_id: c_uint,
    pub flags: u32,
    pub min_value: f32,
    pub default_value: f32,
    pub max_value: f32,
    pub reserved: c_uint,
}

/// `hb_aat_layout_feature_selector_info_t`
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct HbAatLayoutFeatureSelectorInfo {
    pub name_id: c_uint,
    pub enable: u32,
    pub disable: u32,
    pub reserved: c_uint,
}

/// `hb_draw_state_t`
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct HbDrawState {
    pub path_open: c_int,
    pub path_start_x: f32,
    pub path_start_y: f32,
    pub current_x: f32,
    pub current_y: f32,
    pub reserved: [u32; 7],
}

/// `hb_draw_move_to_func_t`
pub type HbDrawMoveToFunc = unsafe extern "C" fn(
    draw_funcs: *mut HbDrawFuncs,
    draw_data: *mut c_void,
    state: *mut HbDrawState,
    to_x: f32,
    to_y: f32,
    user_data: *mut c_void,
);

/// `hb_draw_line_to_func_t`
pub type HbDrawLineToFunc = unsafe extern "C" fn(
    draw_funcs: *mut HbDrawFuncs,
    draw_data: *mut c_void,
    state: *mut HbDrawState,
    to_x: f32,
    to_y: f32,
    user_data: *mut c_void,
);

/// `hb_draw_quadratic_to_func_t`
pub type HbDrawQuadraticToFunc = unsafe extern "C" fn(
    draw_funcs: *mut HbDrawFuncs,
    draw_data: *mut c_void,
    state: *mut HbDrawState,
    control_x: f32,
    control_y: f32,
    to_x: f32,
    to_y: f32,
    user_data: *mut c_void,
);

/// `hb_draw_cubic_to_func_t`
pub type HbDrawCubicToFunc = unsafe extern "C" fn(
    draw_funcs: *mut HbDrawFuncs,
    draw_data: *mut c_void,
    state: *mut HbDrawState,
    control1_x: f32,
    control1_y: f32,
    control2_x: f32,
    control2_y: f32,
    to_x: f32,
    to_y: f32,
    user_data: *mut c_void,
);

/// `hb_draw_close_path_func_t`
pub type HbDrawClosePathFunc = unsafe extern "C" fn(
    draw_funcs: *mut HbDrawFuncs,
    draw_data: *mut c_void,
    state: *mut HbDrawState,
    user_data: *mut c_void,
);

/// `hb_destroy_func_t`
pub type HbDestroyFunc = unsafe extern "C" fn(user_data: *mut c_void);

// NB: The enumerations below are C enums, which are as wide as an int. They are passed and returned as u32.

/// `HB_DIRECTION_LTR` of `hb_direction_t`
pub const DIRECTION_LTR: u32 = 4;
/// `HB_DIRECTION_RTL` of `hb_direction_t`
pub const DIRECTION_RTL: u32 = 5;
/// `HB_DIRECTION_BTT` of `hb_direction_t`
pub const DIRECTION_BTT: u32 = 7;

/// `HB_SCRIPT_COMMON` of `hb_script_t`, the tag `Zyyy`
pub const SCRIPT_COMMON: u32 = 0x5A797979;
/// `HB_SCRIPT_INHERITED`, the tag `Zinh`
pub const SCRIPT_INHERITED: u32 = 0x5A696E68;
/// `HB_SCRIPT_LATIN`, the tag `Latn`
pub const SCRIPT_LATIN: u32 = 0x4C61746E;
/// `HB_SCRIPT_ARABIC`, the tag `Arab`
pub const SCRIPT_ARABIC: u32 = 0x41726162;
/// `HB_SCRIPT_HANIFI_ROHINGYA`, the tag `Rohg`
pub const SCRIPT_HANIFI_ROHINGYA: u32 = 0x526F6867;
/// `HB_SCRIPT_MANDAIC`, the tag `Mand`
pub const SCRIPT_MANDAIC: u32 = 0x4D616E64;
/// `HB_SCRIPT_MONGOLIAN`, the tag `Mong`
pub const SCRIPT_MONGOLIAN: u32 = 0x4D6F6E67;
/// `HB_SCRIPT_NKO`, the tag `Nkoo`
pub const SCRIPT_NKO: u32 = 0x4E6B6F6F;
/// `HB_SCRIPT_PHAGS_PA`, the tag `Phag`
pub const SCRIPT_PHAGS_PA: u32 = 0x50686167;
/// `HB_SCRIPT_SYRIAC`, the tag `Syrc`
pub const SCRIPT_SYRIAC: u32 = 0x53797263;

/// `HB_GLYPH_FLAG_UNSAFE_TO_BREAK` of `hb_glyph_flags_t`
pub const COLOR_PALETTE_USABLE_WITH_LIGHT_BACKGROUND: u32 = 1;
pub const COLOR_PALETTE_USABLE_WITH_DARK_BACKGROUND: u32 = 2;
pub const GLYPH_FLAG_UNSAFE_TO_BREAK: u32 = 0x1;
/// `HB_GLYPH_FLAG_DEFINED`, every flag the version defines
pub const GLYPH_FLAG_DEFINED: u32 = 0x7;

/// `HB_FEATURE_GLOBAL_END`
pub const FEATURE_GLOBAL_END: c_uint = 0xFFFFFFFF;
/// `HB_BUFFER_CONTENT_TYPE_UNICODE`
pub const BUFFER_CONTENT_TYPE_UNICODE: u32 = 1;

/// `HB_OT_MATH_CONSTANT_SCRIPT_PERCENT_SCALE_DOWN` of `hb_ot_math_constant_t`
pub const OT_MATH_CONSTANT_SCRIPT_PERCENT_SCALE_DOWN: u32 = 0;
/// `HB_OT_MATH_CONSTANT_SCRIPT_SCRIPT_PERCENT_SCALE_DOWN`
pub const OT_MATH_CONSTANT_SCRIPT_SCRIPT_PERCENT_SCALE_DOWN: u32 = 1;
/// `HB_OT_MATH_CONSTANT_RADICAL_DEGREE_BOTTOM_RAISE_PERCENT`, the last constant
pub const OT_MATH_CONSTANT_RADICAL_DEGREE_BOTTOM_RAISE_PERCENT: u32 = 55;

/// `HB_OT_MATH_GLYPH_PART_FLAG_EXTENDER` of `hb_ot_math_glyph_part_flags_t`
pub const OT_MATH_GLYPH_PART_FLAG_EXTENDER: u32 = 0x1;

/// `HB_OT_LAYOUT_BASELINE_TAG_ROMAN` of `hb_ot_layout_baseline_tag_t`, the tag `romn`
pub const OT_LAYOUT_BASELINE_TAG_ROMAN: u32 = 0x726F6D6E;

/// `HB_AAT_LAYOUT_FEATURE_TYPE_LETTER_CASE` of `hb_aat_layout_feature_type_t`
pub const AAT_LAYOUT_FEATURE_TYPE_LETTER_CASE: u32 = 3;
/// `HB_AAT_LAYOUT_FEATURE_TYPE_LOWER_CASE`
pub const AAT_LAYOUT_FEATURE_TYPE_LOWER_CASE: u32 = 37;
/// `HB_AAT_LAYOUT_FEATURE_TYPE_UPPER_CASE`
pub const AAT_LAYOUT_FEATURE_TYPE_UPPER_CASE: u32 = 38;
/// `HB_AAT_LAYOUT_FEATURE_SELECTOR_SMALL_CAPS` of `hb_aat_layout_feature_selector_t`
pub const AAT_LAYOUT_FEATURE_SELECTOR_SMALL_CAPS: u32 = 3;
/// `HB_AAT_LAYOUT_FEATURE_SELECTOR_LOWER_CASE_SMALL_CAPS`
pub const AAT_LAYOUT_FEATURE_SELECTOR_LOWER_CASE_SMALL_CAPS: u32 = 1;
/// `HB_AAT_LAYOUT_FEATURE_SELECTOR_UPPER_CASE_SMALL_CAPS`
pub const AAT_LAYOUT_FEATURE_SELECTOR_UPPER_CASE_SMALL_CAPS: u32 = 1;

/// `HB_MEMORY_MODE_READONLY` of `hb_memory_mode_t`
pub const MEMORY_MODE_READONLY: u32 = 1;

/// `HB_OT_NAME_ID_FONT_FAMILY` of `hb_ot_name_id_predefined_t`
pub const OT_NAME_ID_FONT_FAMILY: u32 = 1;
/// `HB_OT_NAME_ID_TYPOGRAPHIC_FAMILY`
pub const OT_NAME_ID_TYPOGRAPHIC_FAMILY: u32 = 16;
/// `HB_OT_NAME_ID_WWS_FAMILY`
pub const OT_NAME_ID_WWS_FAMILY: u32 = 21;

/// `HB_OT_TAG_VAR_AXIS_ITALIC`, the tag `ital`
pub const OT_TAG_VAR_AXIS_ITALIC: u32 = 0x6974616C;
/// `HB_OT_TAG_VAR_AXIS_SLANT`, the tag `slnt`
pub const OT_TAG_VAR_AXIS_SLANT: u32 = 0x736C6E74;
/// `HB_OT_TAG_VAR_AXIS_WEIGHT`, the tag `wght`
pub const OT_TAG_VAR_AXIS_WEIGHT: u32 = 0x77676874;
/// `HB_OT_TAG_VAR_AXIS_WIDTH`, the tag `wdth`
pub const OT_TAG_VAR_AXIS_WIDTH: u32 = 0x77647468;

/// `HB_OT_METRICS_TAG_HORIZONTAL_ASCENDER` of `hb_ot_metrics_tag_t`, the tag `hasc`
pub const OT_METRICS_TAG_HORIZONTAL_ASCENDER: u32 = 0x68617363;
/// `HB_OT_METRICS_TAG_HORIZONTAL_DESCENDER`, the tag `hdsc`
pub const OT_METRICS_TAG_HORIZONTAL_DESCENDER: u32 = 0x68647363;
/// `HB_OT_METRICS_TAG_HORIZONTAL_LINE_GAP`, the tag `hlgp`
pub const OT_METRICS_TAG_HORIZONTAL_LINE_GAP: u32 = 0x686C6770;
/// `HB_OT_METRICS_TAG_CAP_HEIGHT`, the tag `cpht`
pub const OT_METRICS_TAG_CAP_HEIGHT: u32 = 0x63706874;
/// `HB_OT_METRICS_TAG_X_HEIGHT`, the tag `xhgt`
pub const OT_METRICS_TAG_X_HEIGHT: u32 = 0x78686774;
/// `HB_OT_METRICS_TAG_UNDERLINE_SIZE`, the tag `unds`
pub const OT_METRICS_TAG_UNDERLINE_SIZE: u32 = 0x756E6473;

/// `HB_TAG()`: the four characters of a tag, the first in the highest byte.
#[must_use]
pub const fn tag(characters: [u8; 4]) -> u32 {
    u32::from_be_bytes(characters)
}

/// `hb_glyph_info_get_glyph_flags()`, as hb-buffer.h defines it in a macro.
#[inline]
#[must_use]
pub fn glyph_info_glyph_flags(info: &HbGlyphInfo) -> u32 {
    info.mask & GLYPH_FLAG_DEFINED
}

/// Draw functions that no longer change.
pub struct ImmutableDrawFuncs(*mut HbDrawFuncs);

// SAFETY: The draw functions are made immutable before anything else sees them, and HarfBuzz lets any number of threads
//         draw with an immutable hb_draw_funcs_t at once: drawing reads the callbacks and changes nothing in it.
unsafe impl Send for ImmutableDrawFuncs {}
// SAFETY: See the Send implementation above.
unsafe impl Sync for ImmutableDrawFuncs {}

impl ImmutableDrawFuncs {
    /// # Safety
    ///
    /// `draw_funcs` must be live draw functions that only the caller uses, with a reference that it hands over.
    pub unsafe fn new(draw_funcs: *mut HbDrawFuncs) -> Self {
        // SAFETY: Guaranteed by the caller.
        unsafe { hb_draw_funcs_make_immutable(draw_funcs) };
        Self(draw_funcs)
    }

    pub fn as_ptr(&self) -> *mut HbDrawFuncs {
        self.0
    }
}

/// `hb_variation_t`
#[repr(C)]
#[derive(Clone, Copy)]
pub struct HbVariation {
    pub tag: u32,
    pub value: f32,
}

/// A reference to a HarfBuzz font.
pub struct HarfBuzzFont(NonNull<HbFont>);

impl Drop for HarfBuzzFont {
    fn drop(&mut self) {
        // SAFETY: This owns the reference that it releases.
        unsafe { hb_font_destroy(self.0.as_ptr()) };
    }
}

// SAFETY, for the methods: this owns a reference to the font, so the font is live. HarfBuzz writes only to locals.
impl HarfBuzzFont {
    /// Takes over the reference that the caller has to the font.
    ///
    /// # Safety
    ///
    /// `font` must be a live font with a reference that the caller gives up.
    pub unsafe fn adopt(font: *mut HbFont) -> Self {
        Self(NonNull::new(font).expect("HarfBuzz gives an empty font rather than null"))
    }

    pub fn as_ptr(&self) -> *mut HbFont {
        self.0.as_ptr()
    }

    pub fn nominal_glyph(&self, code_point: u32) -> Option<u32> {
        let mut glyph = 0;
        // SAFETY: See above.
        (unsafe { hb_font_get_nominal_glyph(self.as_ptr(), code_point, &raw mut glyph) } != 0).then_some(glyph)
    }

    pub fn horizontal_advance(&self, glyph: u32) -> i32 {
        // SAFETY: See above.
        unsafe { hb_font_get_glyph_h_advance(self.as_ptr(), glyph) }
    }

    pub fn vertical_advance(&self, glyph: u32) -> i32 {
        // SAFETY: See above.
        unsafe { hb_font_get_glyph_v_advance(self.as_ptr(), glyph) }
    }

    pub fn glyph_extents(&self, glyph: u32) -> Option<HbGlyphExtents> {
        let mut extents = HbGlyphExtents::default();
        // SAFETY: See above.
        (unsafe { hb_font_get_glyph_extents(self.as_ptr(), glyph, &raw mut extents) } != 0).then_some(extents)
    }

    pub fn scale(&self) -> (i32, i32) {
        let (mut x_scale, mut y_scale) = (0, 0);
        // SAFETY: See above.
        unsafe { hb_font_get_scale(self.as_ptr(), &raw mut x_scale, &raw mut y_scale) };
        (x_scale, y_scale)
    }

    pub fn metric(&self, metrics_tag: u32) -> Option<i32> {
        let mut position = 0;
        // SAFETY: See above.
        (unsafe { hb_ot_metrics_get_position(self.as_ptr(), metrics_tag, &raw mut position) } != 0).then_some(position)
    }

    pub fn metric_with_fallback(&self, metrics_tag: u32) -> i32 {
        let mut position = 0;
        // SAFETY: See above.
        unsafe { hb_ot_metrics_get_position_with_fallback(self.as_ptr(), metrics_tag, &raw mut position) };
        position
    }

    /// How far the variations of the font move a metric, in font units.
    pub fn metric_variation(&self, metrics_tag: u32) -> f32 {
        // SAFETY: See above.
        unsafe { hb_ot_metrics_get_variation(self.as_ptr(), metrics_tag) }
    }

    pub fn horizontal_baseline(&self, baseline_tag: u32) -> Option<i32> {
        let mut position = 0;
        // SAFETY: See above.
        let found = unsafe {
            hb_ot_layout_get_baseline(
                self.as_ptr(),
                baseline_tag,
                DIRECTION_LTR,
                tag(*b"DFLT"),
                tag(*b"dflt"),
                &raw mut position,
            )
        };
        (found != 0).then_some(position)
    }
}

pub use ffi::*;

// NB: cbindgen would copy these declarations into RustFFI.h, next to the ones in hb.h that some of its includers see.
/// cbindgen:ignore
mod ffi {
    use super::*;

    unsafe extern "C" {
        pub fn hb_buffer_create() -> *mut HbBuffer;
        pub fn hb_buffer_destroy(buffer: *mut HbBuffer);
        pub fn hb_buffer_add(buffer: *mut HbBuffer, codepoint: u32, cluster: c_uint);
        pub fn hb_buffer_set_content_type(buffer: *mut HbBuffer, content_type: u32);
        pub fn hb_buffer_add_codepoints(
            buffer: *mut HbBuffer,
            text: *const u32,
            text_length: c_int,
            item_offset: c_uint,
            item_length: c_int,
        );
        pub fn hb_buffer_add_utf16(
            buffer: *mut HbBuffer,
            text: *const u16,
            text_length: c_int,
            item_offset: c_uint,
            item_length: c_int,
        );
        pub fn hb_buffer_set_script(buffer: *mut HbBuffer, script: u32);
        pub fn hb_buffer_set_direction(buffer: *mut HbBuffer, direction: u32);
        pub fn hb_buffer_set_language(buffer: *mut HbBuffer, language: *const c_void);
        pub fn hb_language_from_string(text: *const u8, length: c_int) -> *const c_void;
        pub fn hb_ot_tag_to_language(tag: u32) -> *const c_void;
        pub fn hb_buffer_get_direction(buffer: *const HbBuffer) -> u32;
        pub fn hb_buffer_guess_segment_properties(buffer: *mut HbBuffer);
        pub fn hb_buffer_get_glyph_infos(buffer: *mut HbBuffer, length: *mut c_uint) -> *mut HbGlyphInfo;
        pub fn hb_buffer_get_glyph_positions(buffer: *mut HbBuffer, length: *mut c_uint) -> *mut HbGlyphPosition;

        pub fn hb_shape(font: *mut HbFont, buffer: *mut HbBuffer, features: *const HbFeature, num_features: c_uint);

        pub fn hb_blob_create(
            data: *const c_char,
            length: c_uint,
            mode: u32,
            user_data: *mut c_void,
            destroy: Option<HbDestroyFunc>,
        ) -> *mut HbBlob;
        pub fn hb_blob_destroy(blob: *mut HbBlob);
        pub fn hb_blob_get_data(blob: *mut HbBlob, length: *mut c_uint) -> *const c_char;

        pub fn hb_face_count(blob: *mut HbBlob) -> c_uint;
        pub fn hb_face_create(blob: *mut HbBlob, index: c_uint) -> *mut HbFace;
        pub fn hb_face_destroy(face: *mut HbFace);
        #[cfg(feature = "core-text")]
        pub fn hb_face_set_index(face: *mut HbFace, index: c_uint);
        pub fn hb_face_make_immutable(face: *mut HbFace);
        pub fn hb_face_get_index(face: *const HbFace) -> c_uint;
        pub fn hb_face_get_upem(face: *const HbFace) -> c_uint;
        pub fn hb_face_get_glyph_count(face: *const HbFace) -> c_uint;
        pub fn hb_face_reference_blob(face: *mut HbFace) -> *mut HbBlob;
        pub fn hb_face_reference_table(face: *const HbFace, tag: u32) -> *mut HbBlob;

        pub fn hb_face_get_table_tags(
            face: *const HbFace,
            start_offset: c_uint,
            table_count: *mut c_uint,
            table_tags: *mut u32,
        ) -> c_uint;

        #[cfg(feature = "core-text")]
        pub fn hb_ot_color_has_png(face: *mut HbFace) -> c_int;
        pub fn hb_ot_color_palette_get_count(face: *mut HbFace) -> c_uint;
        pub fn hb_ot_color_palette_get_flags(face: *mut HbFace, palette_index: c_uint) -> u32;

        pub fn hb_font_create(face: *mut HbFace) -> *mut HbFont;
        pub fn hb_font_destroy(font: *mut HbFont);
        pub fn hb_font_set_var_coords_normalized(font: *mut HbFont, coords: *const c_int, coords_length: c_uint);
        pub fn hb_font_make_immutable(font: *mut HbFont);
        pub fn hb_font_set_scale(font: *mut HbFont, x_scale: c_int, y_scale: c_int);
        pub fn hb_font_set_ptem(font: *mut HbFont, ptem: f32);
        pub fn hb_font_set_variations(font: *mut HbFont, variations: *const HbVariation, variations_length: c_uint);
        pub fn hb_font_set_synthetic_slant(font: *mut HbFont, slant: f32);
        pub fn hb_font_get_face(font: *mut HbFont) -> *mut HbFace;
        pub fn hb_font_get_scale(font: *mut HbFont, x_scale: *mut c_int, y_scale: *mut c_int);
        pub fn hb_font_get_variation_glyph(font: *mut HbFont, code_point: u32, selector: u32, glyph: *mut u32)
        -> c_int;
        pub fn hb_font_get_nominal_glyph(font: *mut HbFont, code_point: u32, glyph: *mut u32) -> c_int;
        pub fn hb_font_get_glyph_h_advance(font: *mut HbFont, glyph: u32) -> i32;
        pub fn hb_font_get_glyph_v_advance(font: *mut HbFont, glyph: u32) -> i32;
        pub fn hb_font_get_glyph_extents(font: *mut HbFont, glyph: u32, extents: *mut HbGlyphExtents) -> c_int;
        pub fn hb_font_draw_glyph(font: *mut HbFont, glyph: u32, draw_funcs: *mut HbDrawFuncs, draw_data: *mut c_void);

        pub fn hb_draw_funcs_create() -> *mut HbDrawFuncs;
        pub fn hb_draw_funcs_set_move_to_func(
            draw_funcs: *mut HbDrawFuncs,
            func: HbDrawMoveToFunc,
            user_data: *mut c_void,
            destroy: Option<HbDestroyFunc>,
        );
        pub fn hb_draw_funcs_set_line_to_func(
            draw_funcs: *mut HbDrawFuncs,
            func: HbDrawLineToFunc,
            user_data: *mut c_void,
            destroy: Option<HbDestroyFunc>,
        );
        pub fn hb_draw_funcs_set_quadratic_to_func(
            draw_funcs: *mut HbDrawFuncs,
            func: HbDrawQuadraticToFunc,
            user_data: *mut c_void,
            destroy: Option<HbDestroyFunc>,
        );
        pub fn hb_draw_funcs_set_cubic_to_func(
            draw_funcs: *mut HbDrawFuncs,
            func: HbDrawCubicToFunc,
            user_data: *mut c_void,
            destroy: Option<HbDestroyFunc>,
        );
        pub fn hb_draw_funcs_set_close_path_func(
            draw_funcs: *mut HbDrawFuncs,
            func: HbDrawClosePathFunc,
            user_data: *mut c_void,
            destroy: Option<HbDestroyFunc>,
        );
        pub fn hb_draw_funcs_make_immutable(draw_funcs: *mut HbDrawFuncs);

        pub fn hb_ot_math_has_data(face: *mut HbFace) -> c_int;
        pub fn hb_ot_math_get_constant(font: *mut HbFont, constant: u32) -> i32;
        pub fn hb_ot_math_get_min_connector_overlap(font: *mut HbFont, direction: u32) -> i32;
        pub fn hb_ot_math_get_glyph_variants(
            font: *mut HbFont,
            glyph: u32,
            direction: u32,
            start_offset: c_uint,
            variants_count: *mut c_uint,
            variants: *mut HbOtMathGlyphVariant,
        ) -> c_uint;
        pub fn hb_ot_math_get_glyph_assembly(
            font: *mut HbFont,
            glyph: u32,
            direction: u32,
            start_offset: c_uint,
            parts_count: *mut c_uint,
            parts: *mut HbOtMathGlyphPart,
            italics_correction: *mut i32,
        ) -> c_uint;
        pub fn hb_ot_metrics_get_position(font: *mut HbFont, metrics_tag: u32, position: *mut i32) -> c_int;
        pub fn hb_ot_metrics_get_position_with_fallback(font: *mut HbFont, metrics_tag: u32, position: *mut i32);

        pub fn hb_ot_metrics_get_variation(font: *mut HbFont, metrics_tag: u32) -> f32;

        pub fn hb_ot_layout_get_baseline(
            font: *mut HbFont,
            baseline_tag: u32,
            direction: u32,
            script_tag: u32,
            language_tag: u32,
            coord: *mut i32,
        ) -> c_int;
        pub fn hb_ot_layout_has_substitution(face: *mut HbFace) -> c_int;
        pub fn hb_ot_layout_table_get_feature_tags(
            face: *mut HbFace,
            table_tag: u32,
            start_offset: c_uint,
            feature_count: *mut c_uint,
            feature_tags: *mut u32,
        ) -> c_uint;
        pub fn hb_aat_layout_get_feature_types(
            face: *mut HbFace,
            start_offset: c_uint,
            feature_count: *mut c_uint,
            features: *mut u32,
        ) -> c_uint;
        pub fn hb_aat_layout_feature_type_get_selector_infos(
            face: *mut HbFace,
            feature_type: u32,
            start_offset: c_uint,
            selector_count: *mut c_uint,
            selectors: *mut HbAatLayoutFeatureSelectorInfo,
            default_index: *mut c_uint,
        ) -> c_uint;

        pub fn hb_ot_name_list_names(face: *mut HbFace, num_entries: *mut c_uint) -> *const HbOtNameEntry;
        pub fn hb_ot_name_get_utf16(
            face: *mut HbFace,
            name_id: c_uint,
            language: *const c_void,
            text_size: *mut c_uint,
            text: *mut u16,
        ) -> c_uint;

        pub fn hb_ot_var_get_axis_count(face: *mut HbFace) -> c_uint;
        pub fn hb_ot_var_get_axis_infos(
            face: *mut HbFace,
            start_offset: c_uint,
            axes_count: *mut c_uint,
            axes_array: *mut HbOtVarAxisInfo,
        ) -> c_uint;
        pub fn hb_ot_var_get_named_instance_count(face: *mut HbFace) -> c_uint;
        pub fn hb_ot_var_named_instance_get_design_coords(
            face: *mut HbFace,
            instance_index: c_uint,
            coords_length: *mut c_uint,
            coords: *mut f32,
        ) -> c_uint;

        pub fn hb_unicode_funcs_get_default() -> *mut HbUnicodeFuncs;
        pub fn hb_unicode_script(unicode_funcs: *mut HbUnicodeFuncs, code_point: u32) -> u32;
    }
}
