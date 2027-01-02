/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The unit tests link through it what the libraries that link the crate link it with.
#[cfg(test)]
use ladybird_test_links as _;

#[cfg(feature = "allocator")]
extern crate ladybird_allocator;

#[path = "../../../RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../RustPanic.rs"]
mod rust_panic;

pub mod authentication_store;
pub mod authentication_store_ffi;
pub mod authenticator;
#[cfg(target_os = "linux")]
pub mod background_processes;
pub mod cbor;
pub mod ceremony;
pub mod client_data;
pub mod devtools_site_store;
pub mod display_capture;
pub mod downloads;
pub mod ffi_bytes;
pub mod flow;
#[cfg(target_os = "linux")]
pub mod frame_threads;
pub mod hybrid;
pub mod json_file;
pub mod passkey_vault;
pub mod passkeys;
pub mod permissions;
pub mod permissions_ffi;
pub mod qr_code;
pub mod reports;
pub mod security_key;
pub mod settings;
#[cfg(windows)]
pub mod system_certificates_windows;
pub mod system_description;
pub mod system_description_ffi;
#[cfg(unix)]
pub mod terminal;
pub mod update_attestation;
pub mod update_check;
pub mod update_check_ffi;
pub mod web_extensions;
