/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The Rust tests exercise ASCII patterns without linking the C++ Unicode library, or AK in sanitizer builds.
#[unsafe(no_mangle)]
extern "C" fn unicode_resolve_property(
    _: *const u8,
    _: usize,
    _: *const u8,
    _: usize,
    _: *mut u8,
    _: *mut u32,
) -> bool {
    unreachable!()
}

#[unsafe(no_mangle)]
extern "C" fn unicode_resolved_property_matches(_: u32, _: u8, _: u32) -> bool {
    unreachable!()
}

#[unsafe(no_mangle)]
extern "C" fn unicode_code_point_has_identifier_start_property(_: u32) -> bool {
    unreachable!()
}

#[unsafe(no_mangle)]
extern "C" fn unicode_code_point_has_identifier_continue_property(_: u32) -> bool {
    unreachable!()
}

#[unsafe(no_mangle)]
extern "C" fn unicode_is_string_property(_: *const u8, _: usize) -> bool {
    unreachable!()
}

#[unsafe(no_mangle)]
extern "C" fn unicode_is_valid_ecma262_property(_: *const u8, _: usize, _: *const u8, _: usize) -> bool {
    unreachable!()
}

#[unsafe(no_mangle)]
extern "C" fn unicode_get_string_property_data(_: *const u8, _: usize, _: *mut u32, _: u32) -> u32 {
    unreachable!()
}

#[unsafe(no_mangle)]
extern "C" fn unicode_simple_case_fold(_: u32, _: bool) -> u32 {
    unreachable!()
}

#[unsafe(no_mangle)]
extern "C" fn unicode_code_point_matches_range_ignoring_case(_: u32, _: u32, _: u32, _: bool) -> bool {
    unreachable!()
}

#[unsafe(no_mangle)]
extern "C" fn unicode_get_case_closure(_: u32, _: *mut u32, _: u32) -> u32 {
    unreachable!()
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_add_idle_thread_memory_release(_: extern "C" fn()) {}
