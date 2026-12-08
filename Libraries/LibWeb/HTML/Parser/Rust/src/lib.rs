/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

pub mod code_units;
pub mod entities;
pub mod fragment;
mod known_names;
pub mod meta_charset_scanner;
pub mod parser;
pub mod preload_scanner;
mod scan;
pub mod syntax_highlighting;
pub mod token;
pub mod token_dump;
pub mod tokenizer;

use ak::Utf16View;
use tokenizer::HtmlTokenizer;
use tokenizer::State;

/// Opaque handle for the Rust tokenizer, passed across the FFI boundary.
pub struct RustFfiTokenizerHandle {
    pub(crate) tokenizer: HtmlTokenizer,
}

/// Create a new Rust HTML tokenizer directly from a UTF-16 code unit buffer.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_tokenizer_create_from_utf16(input: ak::Span<'_, u16>) -> *mut RustFfiTokenizerHandle {
    make_handle(HtmlTokenizer::new(input.as_slice().to_vec()))
}

/// Create a new Rust HTML tokenizer directly from a Latin-1 byte buffer.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_tokenizer_create_from_latin1(input: ak::Span<'_, u8>) -> *mut RustFfiTokenizerHandle {
    make_handle(HtmlTokenizer::new(input.as_slice().to_vec()))
}

fn make_handle(tokenizer: HtmlTokenizer) -> *mut RustFfiTokenizerHandle {
    Box::into_raw(Box::new(RustFfiTokenizerHandle { tokenizer }))
}

/// Switch the tokenizer to the PLAINTEXT state.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_tokenizer_switch_to_plaintext_state(handle: Option<&mut RustFfiTokenizerHandle>) {
    let Some(handle) = handle else {
        return;
    };
    handle.tokenizer.switch_to(State::PLAINTEXT);
}

/// Insert UTF-16 input at the current insertion point.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_tokenizer_insert_utf16_input(
    handle: Option<&mut RustFfiTokenizerHandle>,
    input: ak::Span<'_, u16>,
) {
    let Some(handle) = handle else {
        return;
    };
    handle
        .tokenizer
        .insert_input_at_insertion_point(Utf16View::Utf16(input.as_slice()));
}

/// Insert Latin-1 input at the current insertion point.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_tokenizer_insert_latin1_input(
    handle: Option<&mut RustFfiTokenizerHandle>,
    input: ak::Span<'_, u8>,
) {
    let Some(handle) = handle else {
        return;
    };
    handle
        .tokenizer
        .insert_input_at_insertion_point(Utf16View::Latin1(input.as_slice()));
}

/// Append UTF-16 input to the tokenizer input stream.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_tokenizer_append_utf16_input(
    handle: Option<&mut RustFfiTokenizerHandle>,
    input: ak::Span<'_, u16>,
) {
    let Some(handle) = handle else {
        return;
    };
    handle.tokenizer.append_input(Utf16View::Utf16(input.as_slice()));
}

/// Append Latin-1 input to the tokenizer input stream.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_tokenizer_append_latin1_input(
    handle: Option<&mut RustFfiTokenizerHandle>,
    input: ak::Span<'_, u8>,
) {
    let Some(handle) = handle else {
        return;
    };
    handle.tokenizer.append_input(Utf16View::Latin1(input.as_slice()));
}

/// Compact already-tokenized input after the parser has consumed a chunk.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_tokenizer_parser_did_run(handle: Option<&mut RustFfiTokenizerHandle>) {
    let Some(handle) = handle else {
        return;
    };
    handle.tokenizer.parser_did_run();
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_tokenizer_store_insertion_point(handle: Option<&mut RustFfiTokenizerHandle>) {
    let Some(handle) = handle else {
        return;
    };
    handle.tokenizer.store_insertion_point();
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_tokenizer_restore_insertion_point(handle: Option<&mut RustFfiTokenizerHandle>) {
    let Some(handle) = handle else {
        return;
    };
    handle.tokenizer.restore_insertion_point();
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_tokenizer_update_insertion_point(handle: Option<&mut RustFfiTokenizerHandle>) {
    let Some(handle) = handle else {
        return;
    };
    handle.tokenizer.update_insertion_point();
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_tokenizer_undefine_insertion_point(handle: Option<&mut RustFfiTokenizerHandle>) {
    let Some(handle) = handle else {
        return;
    };
    handle.tokenizer.undefine_insertion_point();
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_tokenizer_discard_insertion_points(handle: Option<&mut RustFfiTokenizerHandle>) {
    let Some(handle) = handle else {
        return;
    };
    handle.tokenizer.discard_insertion_points();
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_tokenizer_is_insertion_point_defined(handle: Option<&mut RustFfiTokenizerHandle>) -> bool {
    let Some(handle) = handle else {
        return false;
    };
    handle.tokenizer.is_insertion_point_defined()
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_tokenizer_set_input_stream_closed(
    handle: Option<&mut RustFfiTokenizerHandle>,
    closed: bool,
) {
    let Some(handle) = handle else {
        return;
    };
    handle.tokenizer.set_input_stream_closed(closed);
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_tokenizer_is_input_stream_closed(handle: Option<&RustFfiTokenizerHandle>) -> bool {
    let Some(handle) = handle else {
        return true;
    };
    handle.tokenizer.is_input_stream_closed()
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_tokenizer_insert_eof(handle: Option<&mut RustFfiTokenizerHandle>) {
    let Some(handle) = handle else {
        return;
    };
    handle.tokenizer.insert_eof();
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_tokenizer_abort(handle: Option<&mut RustFfiTokenizerHandle>) {
    let Some(handle) = handle else {
        return;
    };
    handle.tokenizer.abort();
}

/// Destroy a Rust HTML tokenizer.
///
/// # Safety
/// `handle` must be a valid pointer from `rust_html_tokenizer_create`,
/// and must not be used after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_tokenizer_destroy(handle: *mut RustFfiTokenizerHandle) {
    if !handle.is_null() {
        drop(unsafe { Box::from_raw(handle) });
    }
}
