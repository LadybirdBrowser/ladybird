/*
 * Copyright (c) 2026, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#[cfg(feature = "allocator")]
extern crate ladybird_allocator;

#[path = "../../../RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../RustPanic.rs"]
mod rust_panic;

mod ffi;
pub mod origin;
pub mod pattern;
mod textcodec;
pub mod url;

pub use ffi::origin::FfiOrigin;
pub use ffi::url::FfiUrlHost;
pub use ffi::url::RustUrl;
pub use url::BasicParseOptions;
pub use url::State;
pub use url::Url;
pub use url::basic_parse;
pub use url::basic_parse_with_state_override;
pub use url::create_with_data;

// LibURL's C++ is not linked into Rust unit tests.
#[cfg(test)]
#[unsafe(no_mangle)]
extern "C" fn url_rust_file_scheme_urls_have_tuple_origins() -> bool {
    false
}

#[cfg(test)]
#[unsafe(no_mangle)]
extern "C" fn url_rust_registrable_domain(
    _domain: *const u8,
    _domain_length: usize,
    _ctx: *mut std::ffi::c_void,
    _on_success: unsafe extern "C" fn(*mut std::ffi::c_void, *const u8, usize),
) {
}

#[cfg(test)]
#[unsafe(no_mangle)]
extern "C" fn url_rust_blob_url_entry_ref(_entry: *const std::ffi::c_void) {}

#[cfg(test)]
#[unsafe(no_mangle)]
extern "C" fn url_rust_blob_url_entry_unref(_entry: *const std::ffi::c_void) {}

// NB: A unit test passes the origin of the environment as the entry.
#[cfg(test)]
#[unsafe(no_mangle)]
extern "C" fn url_rust_blob_url_entry_environment_origin(
    entry: *const std::ffi::c_void,
    ctx: *mut std::ffi::c_void,
    on_origin: unsafe extern "C" fn(*mut std::ffi::c_void, *const FfiOrigin),
) {
    // SAFETY: The unit test passes a live origin, and on_origin takes the ctx it came with.
    FfiOrigin::with_origin(unsafe { &*entry.cast::<origin::Origin>() }, |origin| unsafe {
        on_origin(ctx, origin)
    });
}

// LibUnicode's C++ IDNA implementation is not linked into Rust unit tests.
#[cfg(test)]
#[unsafe(no_mangle)]
extern "C" fn unicode_rust_idna_to_ascii(
    _domain: *const u16,
    _domain_length: usize,
    _options: *const std::ffi::c_void,
    _context: *mut std::ffi::c_void,
    _on_success: unsafe extern "C" fn(*mut std::ffi::c_void, *const u8, usize),
) {
}
