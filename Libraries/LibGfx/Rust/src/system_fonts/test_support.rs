/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Stand-ins for the C++ that the tests of this module reach, and for the font matcher of the platform.

use super::font_data::FontData;
use super::font_files::canonical_path;
use super::path_font_provider::PathFontProvider;
use super::{NO_RAW_FILE, from_raw_file};
use crate::font_database::FontDatabase;
use crate::typeface::Typeface;
use ak::{Span, Utf16String, Utf16StringDataHeader};
use std::collections::HashMap;
use std::ffi::c_void;
use std::io::Read;
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

/// The canonical path of the directory with the fonts of the tests.
pub(super) fn font_directory() -> Vec<u8> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../Tests/LibGfx/test-inputs/fonts");
    canonical_path(path.as_bytes()).expect("the tests have fonts")
}

/// The canonical path of a font of the tests.
pub(super) fn font_path(name: &str) -> Vec<u8> {
    [
        &font_directory()[..],
        std::path::MAIN_SEPARATOR_STR.as_bytes(),
        name.as_bytes(),
    ]
    .concat()
}

/// The face of a font file of the tests.
pub(crate) fn typeface_of_file(name: &str) -> Arc<Typeface> {
    let data = FontData::of_installed_file(&font_path(name)).expect("the tests have this font");
    data.typeface(0, None).expect("the font loads")
}

/// The pending faces of a test, by number. Each test runs on a thread of its own.
pub(crate) mod pending_faces {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::ffi::c_void;

    #[derive(Default)]
    struct Faces {
        /// The period that each face is in, and how many times the face was resolved.
        faces: HashMap<u64, (u8, u32)>,
        wanted: Vec<u64>,
    }

    thread_local! {
        static FACES: RefCell<Faces> = RefCell::default();
    }

    pub(crate) fn register(face_id: u64, state: u8) {
        FACES.with_borrow_mut(|faces| faces.faces.entry(face_id).or_default().0 = state);
    }

    pub(crate) fn resolves_of(face_id: u64) -> u32 {
        FACES.with_borrow(|faces| faces.faces[&face_id].1)
    }

    #[unsafe(no_mangle)]
    extern "C" fn ladybird_gfx_pending_face_resolve(face_id: u64) -> u8 {
        FACES.with_borrow_mut(|faces| {
            let (state, resolves) = faces.faces.get_mut(&face_id).expect("the face is registered");
            *resolves += 1;
            *state
        })
    }

    #[unsafe(no_mangle)]
    extern "C" fn ladybird_gfx_process_note_wanted_pending_face(face_id: u64) {
        FACES.with_borrow_mut(|faces| faces.wanted.push(face_id));
    }

    #[unsafe(no_mangle)]
    extern "C" fn ladybird_gfx_process_requeue_wanted_pending_face(_face_id: u64) {
        unreachable!("no face of the tests goes away");
    }

    #[unsafe(no_mangle)]
    extern "C" fn ladybird_gfx_process_take_wanted_pending_faces(
        context: *mut c_void,
        visit: extern "C" fn(*mut c_void, u64, bool),
    ) {
        for face_id in FACES.with_borrow_mut(|faces| std::mem::take(&mut faces.wanted)) {
            visit(context, face_id, false);
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_process_font_database() -> *const c_void {
    static DATABASE: LazyLock<FontDatabase> = LazyLock::new(|| FontDatabase {
        provider: Box::new(PathFontProvider::from_uri(
            &[b"file://", &font_directory()[..]].concat(),
        )),
        fallback_typefaces: Mutex::default(),
    });
    (&raw const *DATABASE).cast()
}

/// The installed fonts of a platform that has what the tests ask for.
pub(super) mod matcher {
    use super::font_path;
    use crate::face::FfiFaceStyle;
    use crate::system_fonts::font_data::FontData;
    use crate::system_fonts::matcher::{PlatformFontName, SystemFontMatch, loadable_file};
    use crate::typeface::{FfiSystemFontIdentifier, Typeface};
    use ak::Utf16FlyString;
    use std::sync::Arc;

    pub(in crate::system_fonts) fn match_family_style(
        family: &Utf16FlyString,
        _style: FfiFaceStyle,
    ) -> Option<SystemFontMatch> {
        if !family.as_units().eq_ignore_ascii_case("platform alias") {
            return None;
        }
        loadable_file(&font_path("text.ttf"), 0).map(SystemFontMatch::File)
    }

    pub(in crate::system_fonts) fn match_code_point(
        code_point: u32,
        _base_family: &Utf16FlyString,
        _style: FfiFaceStyle,
        _prefer_color_emoji: bool,
    ) -> Option<SystemFontMatch> {
        match code_point {
            0x41 => loadable_file(&font_path("text.ttf"), 0).map(SystemFontMatch::File),
            0x4E2D => loadable_file(&font_path("styles.ttc"), 1).map(SystemFontMatch::File),
            0x416 => Some(SystemFontMatch::PlatformFont(PlatformFontName("Lato-Bold".to_string()))),
            _ => None,
        }
    }

    pub(in crate::system_fonts) fn resolve_family(
        family: &Utf16FlyString,
        _weight: u16,
        _slope: u8,
    ) -> Option<Utf16FlyString> {
        family
            .as_units()
            .eq_ignore_ascii_case("sans-serif")
            .then(|| Utf16FlyString::from_utf8("Lato"))
    }

    pub(in crate::system_fonts) fn open_platform_font(
        name: &PlatformFontName,
        system_font_identifier: Option<FfiSystemFontIdentifier>,
    ) -> Option<Arc<Typeface>> {
        if name.0 != "Lato-Bold" {
            return None;
        }
        let data = FontData::of_installed_file(&font_path("text.ttf"))?;
        data.typeface(0, system_font_identifier).ok()
    }
}

// NB: The source of a typeface is an `Arc<Vec<u8>>` here.
fn into_source(data: Vec<u8>, bytes: &mut Span<'static, u8>) -> *const c_void {
    let data = Arc::new(data);
    // SAFETY: The source keeps the bytes alive for as long as they are used.
    *bytes = Span::new(unsafe { ak::slice_from_raw_parts(data.as_ptr(), data.len()) });
    Arc::into_raw(data).cast()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_gfx_font_data_backing_reference(source: *const c_void) {
    unsafe { Arc::increment_strong_count(source.cast::<Vec<u8>>()) };
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_gfx_font_data_backing_release(source: *const c_void) {
    unsafe { Arc::decrement_strong_count(source.cast::<Vec<u8>>()) };
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_visit_font_files(
    uri: Span<u8>,
    context: *mut c_void,
    visit: extern "C" fn(*mut c_void, Span<u8>, *mut c_void),
) {
    fn visit_path(path: &Path, visit: &dyn Fn(&Path)) {
        if !path.is_dir() {
            visit(path);
            return;
        }
        let mut entries: Vec<_> = std::fs::read_dir(path)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        entries.sort();
        for entry in entries {
            visit_path(&entry, visit);
        }
    }

    let Some(path) = uri.as_slice().strip_prefix(b"file://") else {
        return;
    };
    let path = super::font_files::path_from_bytes(path).unwrap();
    if !path.exists() {
        return;
    }
    visit_path(path, &|path| {
        let mut data = std::fs::read(path).unwrap();
        visit(
            context,
            Span::new(path.as_os_str().as_encoded_bytes()),
            (&raw mut data).cast(),
        );
    });
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_gfx_font_data_of_resource(
    resource: *mut c_void,
    _path: Span<u8>,
    bytes: &mut Span<'static, u8>,
) -> *const c_void {
    into_source(std::mem::take(unsafe { &mut *resource.cast::<Vec<u8>>() }), bytes)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_gfx_font_data_of_file(file: isize, bytes: &mut Span<'static, u8>) -> *const c_void {
    assert_ne!(file, NO_RAW_FILE);
    let mut file = std::fs::File::from(unsafe { from_raw_file(file) }.unwrap());
    let mut data = Vec::new();
    match file.read_to_end(&mut data) {
        Ok(_) => into_source(data, bytes),
        Err(_) => ptr::null(),
    }
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_allocate_font_data(size: usize, data: &mut *mut u8) -> *const c_void {
    let mut zeros = vec![0; size];
    *data = zeros.as_mut_ptr();
    Arc::into_raw(Arc::new(zeros)).cast()
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_casefold(text: Span<u16>) -> usize {
    Utf16String::from_utf16(text.as_slice()).to_ascii_lowercase().into_raw()
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_rasterizer_data_destroy(_data: *mut c_void) {
    unreachable!("no unit test rasterizes a glyph");
}

fn next_id() -> u64 {
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_process_next_typeface_id() -> u64 {
    next_id()
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_process_next_font_id() -> u64 {
    next_id()
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_process_typeface_destroyed(_typeface_id: u64) {}

/// NB: No font is kept, so the caller releases this one again.
#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_process_keep_recent_font(font: *const c_void) -> *const c_void {
    font
}

// NB: A string is never freed here, and the table has one for each text, so that two fly strings are the same word if
//     they are the same text.
#[unsafe(no_mangle)]
extern "C" fn ladybird_utf16_fly_string_unref(_raw: usize) {}

#[unsafe(no_mangle)]
extern "C" fn ladybird_utf16_string_unref(_raw: usize) {}

#[unsafe(no_mangle)]
extern "C" fn ladybird_utf16_string_create_uninitialized(length: usize, has_latin1_storage: bool) -> usize {
    let unit_size = if has_latin1_storage { 1 } else { size_of::<u16>() };
    let bytes = size_of::<Utf16StringDataHeader>() + length * unit_size;
    let storage = Box::leak(vec![0_u64; bytes.div_ceil(size_of::<u64>())].into_boxed_slice());
    let header = storage.as_mut_ptr().cast::<Utf16StringDataHeader>();
    unsafe {
        header.write(Utf16StringDataHeader {
            reference_count: AtomicU32::new(1),
            length_in_code_units: length.try_into().unwrap(),
            length_in_code_points: AtomicU32::new(u32::MAX),
            hash: AtomicU32::new(0),
            flags: AtomicU32::new(if has_latin1_storage { 0 } else { ak::HAS_UTF16_STORAGE }),
        });
    }
    header.addr()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_utf16_fly_string_from_utf8(data: *const u8, length: usize) -> usize {
    let text = str::from_utf8(unsafe { ak::slice_from_raw_parts(data, length) }).unwrap();
    let units: Vec<_> = text.encode_utf16().collect();
    unsafe { ladybird_utf16_fly_string_from_utf16(units.as_ptr(), units.len()) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_utf16_fly_string_from_utf16(data: *const u16, length: usize) -> usize {
    static FLY_STRINGS: LazyLock<Mutex<HashMap<Vec<u16>, usize>>> = LazyLock::new(Mutex::default);
    let units = unsafe { ak::slice_from_raw_parts(data, length) };
    let new_string = || Utf16String::from_utf16(units).into_raw();
    *FLY_STRINGS
        .lock()
        .unwrap()
        .entry(units.to_vec())
        .or_insert_with(new_string)
}
