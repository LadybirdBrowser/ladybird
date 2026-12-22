/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The installed fonts: the service of the UI process that finds, matches and opens them, and the providers through which
//! `FontDatabase` answers from them.
//!
//! NB: Where the platform has a font matcher, only LibGfx's copy of the crate has this module, as it calls Fontconfig,
//!     CoreText or DirectWrite. C++ reaches the functions here through that library alone, so the state here exists once
//!     in a process.

mod catalog;
mod client;
#[cfg(any(feature = "core-text", feature = "direct-write", test))]
mod code_point_text;
#[cfg(all(feature = "core-text", not(test)))]
mod core_text;
#[cfg(all(feature = "core-text", not(test)))]
mod core_text_font;
#[cfg(any(feature = "core-text", test))]
mod core_text_rules;
#[cfg(any(feature = "direct-write", test))]
mod direct_write_rules;
mod font_data;
mod font_files;
mod host;
pub(crate) mod ipc_types;
mod matcher;
#[cfg(all(feature = "core-text", not(test)))]
mod matcher_core_text;
#[cfg(all(feature = "direct-write", not(test)))]
mod matcher_direct_write;
#[cfg(all(feature = "fontconfig", not(test)))]
mod matcher_fontconfig;
mod path_font_provider;
mod service;
mod shared_font_provider;
#[cfg(test)]
pub(crate) mod test_support;

use crate::face::FfiFaceStyle;
use crate::font_database::{FontDatabase, SystemFontProvider};
use crate::typeface::{SystemUiFontKind, Typeface};
use ak::{Span, Utf16FlyString};
use client::FontServiceClient;
use hashbrown::HashMap;
use libcore_rust::anonymous_buffer::SharedMemoryHandle;
use libipc_rust::transport_handle_ffi::{FfiTransportHandle, transport_from_ffi};
use matcher::PlatformFontName;
use path_font_provider::PathFontProvider;
use shared_font_provider::SharedFontProvider;
use std::ffi::c_void;
use std::ptr;
use std::sync::{Arc, Mutex};

unsafe extern "C" {
    // The process-wide state this crate is not allowed to hold; see `LibGfx/RustProcessState.cpp`.
    fn ladybird_gfx_process_install_font_database(database: *const c_void);
}

/// The UTF-8 that Fontconfig takes a name as.
#[cfg(any(feature = "fontconfig", test))]
fn to_utf8(name: &Utf16FlyString) -> String {
    String::from_utf16_lossy(&name.to_utf16())
}

/// The code units of a family name, for comparisons in which ASCII letters match in either case.
fn folded_units(name: &Utf16FlyString) -> impl Iterator<Item = u16> {
    let units = name.as_units();
    (0..units.len()).map(move |index| folded_unit(units.code_unit_at(index)))
}

fn folded_unit(unit: u16) -> u16 {
    match unit {
        0x41..=0x5A => unit + 0x20,
        _ => unit,
    }
}

/// What C++ passes in place of a file that it does not have.
const NO_RAW_FILE: isize = if cfg!(windows) { 0 } else { -1 };

/// The file descriptor, or the handle on Windows, that C++ takes over.
fn into_raw_file(file: SharedMemoryHandle) -> isize {
    #[cfg(unix)]
    return std::os::fd::IntoRawFd::into_raw_fd(file) as isize;
    #[cfg(windows)]
    return std::os::windows::io::IntoRawHandle::into_raw_handle(file) as isize;
}

/// # Safety
/// The caller must give up the file descriptor, or the handle on Windows, unless it is `NO_RAW_FILE`.
unsafe fn from_raw_file(file: isize) -> Option<SharedMemoryHandle> {
    if file == NO_RAW_FILE {
        return None;
    }
    // SAFETY: Guaranteed by the caller.
    #[cfg(unix)]
    return Some(unsafe { std::os::fd::FromRawFd::from_raw_fd(file as std::os::fd::RawFd) });
    // SAFETY: Guaranteed by the caller.
    #[cfg(windows)]
    return Some(unsafe {
        std::os::windows::io::FromRawHandle::from_raw_handle(file as std::os::windows::io::RawHandle)
    });
}

fn install(provider: impl SystemFontProvider + 'static) {
    let database = Box::leak(Box::new(FontDatabase {
        provider: Box::new(provider),
        fallback_typefaces: Mutex::new(HashMap::default()),
    }));
    // SAFETY: The database lives as long as the process.
    unsafe { ladybird_gfx_process_install_font_database((&raw const *database).cast()) };
}

/// Has this process load the fonts at a `file://` or `resource://` URI itself, or the installed fonts if there is none.
/// The process must not have installed fonts yet.
#[unsafe(no_mangle)]
pub extern "C" fn font_database_rust_install_fonts_of_this_process(uri: Option<&Span<u8>>) {
    install(uri.map_or_else(PathFontProvider::from_installed_fonts, |uri| {
        PathFontProvider::from_uri(uri.as_slice())
    }));
}

/// Has this process use the fonts of the font service at the other end of a transport. The process must not have
/// installed fonts yet. Returns false if the transport does not work.
///
/// # Safety
/// The caller must give up the transport handle and the file descriptor of the catalog, or its handle on Windows.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn font_database_rust_install_font_service(
    transport: FfiTransportHandle,
    catalog: isize,
    catalog_size: u64,
    generation: u64,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (transport, catalog) = unsafe { (transport_from_ffi(transport), from_raw_file(catalog)) };
    let Ok(transport) = transport else {
        return false;
    };
    let client = FontServiceClient::new(transport);
    install(SharedFontProvider::new(catalog, catalog_size, generation, client));
    true
}

fn into_raw_or_null(typeface: Option<Arc<Typeface>>) -> *const Typeface {
    typeface.map_or(ptr::null(), Arc::into_raw)
}

/// The system UI font of a design, by a `SystemUiFontKind`, whose reference the caller gets, or null. The process may not
/// have installed fonts yet.
#[unsafe(no_mangle)]
pub extern "C" fn system_fonts_rust_system_ui_typeface(kind: u8, style: &FfiFaceStyle) -> *const Typeface {
    into_raw_or_null(SystemUiFontKind::from_repr(kind).and_then(|kind| matcher::system_ui_typeface(kind, *style)))
}

/// The installed font that has a PostScript name, whose reference the caller gets, or null. The process may not have
/// installed fonts yet.
#[unsafe(no_mangle)]
pub extern "C" fn system_fonts_rust_open_platform_font(postscript_name: Span<u8>) -> *const Typeface {
    let name = str::from_utf8(postscript_name.as_slice()).ok();
    into_raw_or_null(name.and_then(|name| matcher::open_platform_font(&PlatformFontName(name.to_string()), None)))
}
