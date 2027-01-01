/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Stand-ins for what an embedding runtime and the C++ libraries provide to the
//! frontend, so the cargo test binary can parse and compile without C++.

use num_bigint::BigInt;

pub fn validate_regex(_pattern: &[u16], _flags: &[u16]) -> Result<(), crate::host::RegexError> {
    Ok(())
}

pub fn number_to_utf16(value: f64) -> Vec<u16> {
    let text = if value.is_infinite() {
        if value > 0.0 { "Infinity" } else { "-Infinity" }.to_string()
    } else {
        value.to_string()
    };
    text.encode_utf16().collect()
}

pub fn string_to_number(_string: &[u16]) -> f64 {
    unimplemented!("no cargo test folds constants")
}

pub fn string_to_bigint(_string: &[u16]) -> Option<BigInt> {
    unimplemented!("no cargo test folds constants")
}

pub fn exponentiate(_base: f64, _exponent: f64) -> f64 {
    unimplemented!("no cargo test folds constants")
}

pub fn bigint_exponentiate(_base: &BigInt, _exponent: &BigInt) -> Option<BigInt> {
    unimplemented!("no cargo test folds constants")
}

pub fn bigint_left_shift(_x: &BigInt, _y: &BigInt) -> Option<BigInt> {
    unimplemented!("no cargo test folds constants")
}

pub fn bigint_signed_right_shift(_x: &BigInt, _y: &BigInt) -> Option<BigInt> {
    unimplemented!("no cargo test folds constants")
}

#[unsafe(no_mangle)]
extern "C" fn unicode_code_point_has_space_separator_general_category(code_point: u32) -> bool {
    matches!(code_point, 0x1680 | 0x2000..=0x200a | 0x202f | 0x205f | 0x3000)
}

#[unsafe(no_mangle)]
extern "C" fn unicode_code_point_has_identifier_start_property(code_point: u32) -> bool {
    char::from_u32(code_point).is_some_and(char::is_alphabetic)
}

#[unsafe(no_mangle)]
extern "C" fn unicode_code_point_has_identifier_continue_property(code_point: u32) -> bool {
    char::from_u32(code_point).is_some_and(char::is_alphanumeric)
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_add_idle_thread_memory_release(_release: extern "C" fn()) {}

#[unsafe(no_mangle)]
extern "C" fn ladybird_release_idle_thread_memory() {}

#[unsafe(no_mangle)]
extern "C" fn ladybird_release_unused_allocator_memory() {}
