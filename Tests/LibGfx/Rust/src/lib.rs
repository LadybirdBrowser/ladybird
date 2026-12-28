/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the tests of the installed fonts share. Each file in tests/ is a program of its own, as a process installs its
//! fonts once. They have the font matcher of the platform and the C++ of LibGfx, which the unit tests of libgfx_rust
//! stand in for.

#![cfg(any(feature = "core-text", feature = "fontconfig"))]

#[cfg(feature = "fontconfig")]
pub mod fontconfig;

use ak::{Span, Utf16FlyString};
// The programs link through it what the libraries that link the crate link it with.
use ladybird_test_links as _;
use libgfx_rust::face::FfiFaceStyle;
use libgfx_rust::font::{FfiFontRequest, FontHandle};
use libgfx_rust::font_data::FontData;
use libgfx_rust::font_database::FontDatabase;
use libgfx_rust::system_fonts::{
    FontServiceHost, font_database_rust_install_font_service, font_database_rust_install_fonts_of_this_process,
    font_service_rust_clone_catalog, font_service_rust_connect, font_service_rust_create,
};
use libgfx_rust::typeface::Typeface;
use libipc_rust::transport_handle_ffi::FfiTransportHandle;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

pub fn font_directory() -> PathBuf {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../test-inputs/fonts");
    directory.canonicalize().expect("the tests have fonts")
}

pub fn font_path(file_name: &str) -> PathBuf {
    font_directory().join(file_name)
}

pub fn typeface_of_file(path: &Path) -> Arc<Typeface> {
    let data = FontData::unpack(&std::fs::read(path).expect("the tests have this font")).expect("the font unpacks");
    data.typeface(0, None).expect("the font loads")
}

pub fn font_of(typeface: &Arc<Typeface>, point_size: f32) -> FontHandle {
    typeface.font_for(&FfiFontRequest::at_size(point_size))
}

pub fn text_font() -> FontHandle {
    font_of(&typeface_of_file(&font_path("text.ttf")), 12.0)
}

pub fn style(weight: u16, slope: u8) -> FfiFaceStyle {
    FfiFaceStyle {
        weight,
        width: 5,
        slope,
    }
}

pub fn font_of_family(family: &str, point_size: f32, weight: u16) -> Option<FontHandle> {
    FontDatabase::of_process().font(&Utf16FlyString::from_utf8(family), style(weight, 0), point_size)
}

/// The typeface that text in the base font falls back to, or none if no installed font has the code point.
pub fn fallback_typeface(
    code_point: u32,
    base_font: &FontHandle,
    style: FfiFaceStyle,
    prefer_color_emoji: bool,
) -> Option<Arc<Typeface>> {
    FontDatabase::of_process().fallback_typeface(code_point, base_font.font(), style, prefer_color_emoji)
}

/// The family that the platform matches for a family name.
pub fn resolve_family(family: &str) -> Option<String> {
    let provider = &FontDatabase::of_process().provider;
    let family = provider.resolve_family(&Utf16FlyString::from_utf8(family), 400, 0)?;
    Some(String::from_utf16(&family.to_utf16()).expect("the name of a family is valid"))
}

/// The font that comes with Ladybird.
pub fn bundled_font_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../Base/res/fonts/SerenitySans-Regular.ttf")
}

pub fn install_fonts_of_this_process() {
    font_database_rust_install_fonts_of_this_process(None);
}

pub fn install_font_file(path: &Path) {
    let uri = [b"file://", path.as_os_str().as_encoded_bytes()].concat();
    font_database_rust_install_fonts_of_this_process(Some(&Span::new(&uri)));
}

/// Has this process get its installed fonts from a font service that it runs itself.
pub fn install_font_service(additional_directories: &[&Path]) {
    unsafe extern "C" fn receive(receiver: *mut c_void, handle: FfiTransportHandle) {
        // SAFETY: The receiver is the handle below.
        unsafe { *receiver.cast() = Some(handle) };
    }
    let directories: Vec<_> = additional_directories
        .iter()
        .map(|directory| Span::new(directory.as_os_str().as_encoded_bytes()))
        .collect();
    static SERVICE: OnceLock<&FontServiceHost> = OnceLock::new();
    // SAFETY: The service is new, and lives as long as the process.
    let service = SERVICE.get_or_init(|| unsafe { &*font_service_rust_create(Span::new(&directories)) });
    let mut handle = None::<FfiTransportHandle>;
    let (mut catalog, mut catalog_size, mut generation) = (0, 0, 0);
    // SAFETY: The font database takes over the transport handle and the catalog.
    unsafe {
        assert!(font_service_rust_connect(service, (&raw mut handle).cast(), receive));
        assert!(font_service_rust_clone_catalog(
            service,
            &mut catalog,
            &mut catalog_size,
            &mut generation
        ));
        assert!(font_database_rust_install_font_service(
            handle.expect("the service gives a handle"),
            catalog,
            catalog_size,
            generation
        ));
    }
}
