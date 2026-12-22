/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The data of a font file, in the `Gfx::Typeface::FontDataBacking` that the rasterizers and the typeface codec of C++
//! read it through.

use super::into_raw_file;
use crate::typeface::{FfiSystemFontIdentifier, FfiTypefaceRequest, Source, Typeface};
use crate::woff;
use ak::Span;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::ptr::{self, NonNull};
use std::sync::Arc;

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
    /// Makes shared memory of `size` zeros, and writes where it is to `data`. Gives null if there is no memory.
    fn ladybird_gfx_allocate_font_data(size: usize, data: &mut *mut u8) -> *const c_void;
    /// Writes to `accepted`, for each index, whether CoreText loads that face of a `Gfx::Typeface::FontDataBacking`.
    #[cfg(all(target_os = "macos", not(test)))]
    fn ladybird_gfx_core_text_accepts_faces(source: *const c_void, ttc_indices: Span<u32>, accepted: *mut bool);
}

#[derive(Clone)]
pub(crate) struct FontData {
    source: Source,
    /// The source keeps the bytes alive.
    bytes: Span<'static, u8>,
}

/// The source whose reference C++ gave, or None if it gave null.
fn adopt_source(source: *const c_void) -> Option<Source> {
    NonNull::new(source.cast_mut()).map(Source)
}

/// A file that `visit_font_files()` found.
pub(crate) struct FoundFontFile<'a> {
    pub(crate) path: &'a [u8],
    resource: NonNull<c_void>,
}

impl FoundFontFile<'_> {
    pub(crate) fn into_data(self, canonical_path: &[u8]) -> FontData {
        let mut bytes = Span::default();
        // SAFETY: The resource is live while the file is visited, and this is the only use of its mapped file.
        let source = unsafe {
            ladybird_gfx_font_data_of_resource(self.resource.as_ptr(), Span::new(canonical_path), &mut bytes)
        };
        FontData {
            source: adopt_source(source).expect("a visited file is mapped"),
            bytes,
        }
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
        // SAFETY: C++ takes over the file.
        let source = adopt_source(unsafe { ladybird_gfx_font_data_of_file(file, &mut bytes) })?;
        Some(Self { source, bytes })
    }

    /// The SFNT font that a WOFF file packages.
    pub(crate) fn unpacked(&self) -> Result<Self, &'static str> {
        let mut unpacked = None;
        woff::unpack(self.bytes.as_slice(), |size| {
            let mut data = ptr::null_mut();
            // SAFETY: The caller gets the reference to the source.
            let source = adopt_source(unsafe { ladybird_gfx_allocate_font_data(size, &mut data) })?;
            unpacked = Some((source, data.cast_const(), size));
            // SAFETY: The source keeps the zeros alive, and nothing reads them until the font is unpacked.
            Some(unsafe { ak::slice_from_raw_parts_mut(data, size) })
        })?;
        let (source, data, size) = unpacked.ok_or("Failed to allocate the font data")?;
        // SAFETY: The source keeps the font alive, and nothing changes it any more.
        let bytes = Span::new(unsafe { ak::slice_from_raw_parts(data, size) });
        Ok(Self { source, bytes })
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        self.bytes.as_slice()
    }

    /// The face with an index, or why it does not load.
    pub(crate) fn typeface(
        &self,
        ttc_index: u32,
        system_font_identifier: Option<FfiSystemFontIdentifier>,
    ) -> Result<Arc<Typeface>, &'static str> {
        let source = ManuallyDrop::new(self.source.clone());
        // SAFETY: The typeface takes over the reference to the source, which keeps the font data alive.
        unsafe {
            Typeface::load(&FfiTypefaceRequest {
                source: source.0.as_ptr(),
                font_data: self.bytes,
                ttc_index,
                harfbuzz_face: ptr::null_mut(),
                fixed_style: None,
                system_font_identifier: system_font_identifier.as_ref(),
            })
        }
    }

    /// Which of the faces with these indices CoreText loads, as the compositor draws them with it.
    #[cfg(all(target_os = "macos", not(test)))]
    pub(crate) fn faces_that_core_text_loads(&self, ttc_indices: &[u32]) -> Vec<bool> {
        let mut accepted = vec![false; ttc_indices.len()];
        // SAFETY: There is an answer for each index.
        unsafe {
            ladybird_gfx_core_text_accepts_faces(self.source.0.as_ptr(), Span::new(ttc_indices), accepted.as_mut_ptr());
        }
        accepted
    }
}
