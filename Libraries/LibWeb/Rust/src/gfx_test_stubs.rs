/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Stand-ins for the LibGfx font, shaping and path entry points, which a unit test links through a document's render
//! state, without the C++ runtime, but never reaches.

use std::ffi::c_void;

#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_emoji_presentation_for_code_point(
    _code_point: u32,
    _next_code_point: u32,
    _has_next_code_point: bool,
    _code_point_after_next: u32,
    _has_code_point_after_next: bool,
) -> u8 {
    unreachable!("no unit test reads a font");
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_process_next_font_id() -> u64 {
    unreachable!("no unit test makes a font");
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_process_keep_recent_font(_font: *const c_void) -> *const c_void {
    unreachable!("no unit test makes a font");
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_process_typeface_destroyed(_typeface_id: u64) {
    unreachable!("no unit test makes a typeface");
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_typeface_source_release(_source: *const c_void) {
    unreachable!("no unit test makes a typeface");
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_rasterizer_data_destroy(_data: *mut c_void) {
    unreachable!("no unit test makes a font");
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_system_fallback_font(
    _code_point: u32,
    _base_font: *const c_void,
    _weight: u16,
    _width: u16,
    _slope: u8,
    _prefer_color_emoji: bool,
    _point_size: f32,
    _features: *const c_void,
    _feature_count: usize,
    _allows_small_caps_synthesis: bool,
) -> *const c_void {
    unreachable!("no unit test reads a font");
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_process_note_wanted_pending_face(_face_id: u64) {
    unreachable!("no unit test reads a font");
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_pending_face_resolve(_face_id: u64) -> u8 {
    unreachable!("no unit test reads a font");
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_pending_face_font(_font: *mut c_void) -> *const c_void {
    unreachable!("no unit test reads a font");
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_pending_face_font_release(_font: *mut c_void) {
    unreachable!("no unit test reads a font");
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_code_point_has_cursive_script_extension(_code_point: u32) -> bool {
    unreachable!("no unit test shapes text");
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_code_point_is_default_ignorable(_code_point: u32) -> bool {
    unreachable!("no unit test shapes text");
}

/// The shape of `UnicodeTextMappingOutput`, which the stand-in below never reads.
#[repr(C)]
struct UnicodeTextMappingOutput {
    _context: *mut c_void,
    _allocate_text: *const c_void,
    _append_edit: *const c_void,
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_apply_case_mapping(
    _text: *const u16,
    _length: usize,
    _mapping: u8,
    _locale: *const u16,
    _locale_length: usize,
    _output: UnicodeTextMappingOutput,
) {
    unreachable!("no unit test shapes text");
}

#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_font_core_text_glyph_paths(
    _font: *const c_void,
    _glyph_ids: *const u16,
    _glyph_count: usize,
    _out_paths: *mut *const c_void,
) -> bool {
    unreachable!("no unit test reads a font");
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_process_next_path_identity() -> u64 {
    unreachable!("no unit test reads the identity of a path");
}

#[unsafe(no_mangle)]
extern "C" fn web_render_clock_hand_pointer_move(
    _context: u64,
    _has_position: bool,
    _x: f32,
    _y: f32,
    _buttons: u32,
    _scrolled_since_frame: bool,
    _input_event_id: u64,
) {
    unreachable!("no unit test hands a render clock a pointer move");
}
