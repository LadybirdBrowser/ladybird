/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Reads the data of font files.

use super::into_raw_file;
use crate::font_data::FontData;
use crate::typeface::FontDataBacking;
use ak::Span;
use std::ffi::c_void;
use std::ptr::NonNull;

unsafe extern "C" {
    /// Calls `visit` with the path of each file at or under the URI, and the `Core::Resource` that has it mapped.
    fn ladybird_gfx_visit_font_files(
        uri: Span<u8>,
        context: *mut c_void,
        visit: extern "C" fn(*mut c_void, Span<u8>, *mut c_void),
    );
    /// Takes the mapped file out of a `Core::Resource`. The path is what another process opens the file by.
    fn ladybird_gfx_font_data_of_resource(
        resource: *mut c_void,
        path: Span<u8>,
        bytes: &mut Span<'static, u8>,
    ) -> *const c_void;
    /// Maps a file by its descriptor or handle, which it takes over. Gives null if the file cannot be mapped.
    fn ladybird_gfx_font_data_of_file(file: isize, bytes: &mut Span<'static, u8>) -> *const c_void;
}

/// A file that `visit_font_files()` found.
pub(crate) struct FoundFontFile<'a> {
    pub(crate) path: &'a [u8],
    resource: NonNull<c_void>,
}

impl FoundFontFile<'_> {
    pub(crate) fn into_data(self, canonical_path: &[u8]) -> FontData {
        let mut bytes = Span::default();
        // SAFETY: The resource is live while the file is visited, and this is the only use of its mapped file. The
        //         backing keeps the file mapped.
        unsafe {
            let backing =
                ladybird_gfx_font_data_of_resource(self.resource.as_ptr(), Span::new(canonical_path), &mut bytes);
            FontData::adopt(backing, bytes)
        }
        .expect("a visited file is mapped")
    }
}

/// Visits the file that a `file://` or `resource://` URI names, or each file under the directory that it names.
pub(crate) fn visit_font_files<Visit: FnMut(FoundFontFile)>(uri: &[u8], mut visit: Visit) {
    extern "C" fn visit_one<Visit: FnMut(FoundFontFile)>(context: *mut c_void, path: Span<u8>, resource: *mut c_void) {
        // SAFETY: This is the callback below, which nothing else uses during the call.
        let visit = unsafe { &mut *context.cast::<Visit>() };
        visit(FoundFontFile {
            path: path.as_slice(),
            resource: NonNull::new(resource).expect("a visited file has a resource"),
        });
    }
    // SAFETY: The function gets the context that it goes with.
    unsafe { ladybird_gfx_visit_font_files(Span::new(uri), (&raw mut visit).cast(), visit_one::<Visit>) };
}

impl FontData {
    /// The font data in a backing whose reference C++ gave, or None if it gave null.
    ///
    /// # Safety
    /// The backing must keep the bytes alive and unchanged.
    unsafe fn adopt(backing: *const c_void, bytes: Span<'static, u8>) -> Option<Self> {
        let backing = FontDataBacking(NonNull::new(backing.cast_mut())?);
        Some(Self { backing, bytes })
    }

    /// The data of the file at a canonical path.
    pub(crate) fn of_installed_file(path: &[u8]) -> Option<Self> {
        let mut data = None;
        visit_font_files(&[b"file://", path].concat(), |file| data = Some(file.into_data(path)));
        data
    }

    /// The data of a file that another process opened.
    pub(crate) fn of_file(file: libipc_rust::wire::File) -> Option<Self> {
        let file = into_raw_file(std::fs::File::from(file.0).into());
        let mut bytes = Span::default();
        // SAFETY: C++ takes over the file, and the backing that it gives keeps the file mapped.
        unsafe {
            let backing = ladybird_gfx_font_data_of_file(file, &mut bytes);
            Self::adopt(backing, bytes)
        }
    }
}
