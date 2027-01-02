/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The data of a font, which typefaces, rasterizers and the font libraries of the platform share.

use crate::glyph_nesting;
use crate::sfnt;
use crate::typeface::{FfiSystemFontIdentifier, Typeface};
use crate::woff;
use libcore_rust::anonymous_buffer::{AnonymousBuffer, SharedMemoryMapping, WritableSharedMemoryMapping};
use std::ffi::c_void;
use std::sync::Arc;

/// What keeps font data in memory. Nothing in this process changes the data.
#[allow(dead_code, reason = "only the copy of the crate that has `system_fonts` maps files")]
pub(crate) enum FontDataBacking {
    SharedMemory(FontDataInSharedMemory),
    /// A file that another process can open by its path.
    InstalledFile {
        mapping: SharedMemoryMapping,
        path: Vec<u8>,
    },
    /// A file that the font service opened. Other processes know its typefaces by their system font identifiers.
    BrokeredFile(SharedMemoryMapping),
}

// SAFETY: The mapping is only read once it is in a backing, and it belongs to the process rather than to a thread.
unsafe impl Sync for FontDataBacking {}

/// Font data that is still to be written, and that can go to another process.
pub(crate) struct FontDataInSharedMemory {
    pub(crate) memory: AnonymousBuffer,
    mapping: WritableSharedMemoryMapping,
}

impl FontDataInSharedMemory {
    /// As many zeros.
    pub(crate) fn allocate(size: usize) -> Option<Self> {
        let memory = AnonymousBuffer::create(size).ok()?;
        let mapping = memory.map_read_write().ok()?;
        Some(Self { memory, mapping })
    }

    pub(crate) fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: The memory is mapped for writing, and nothing else has it before it is in a backing.
        unsafe { ak::slice_from_raw_parts_mut(self.mapping.as_mut_ptr(), self.mapping.len()) }
    }
}

/// An SFNT font, or a collection of them. The typefaces that are made of it share it.
#[derive(Clone)]
pub struct FontData(Arc<FontDataBacking>);

impl From<FontDataBacking> for FontData {
    fn from(backing: FontDataBacking) -> Self {
        Self(Arc::new(backing))
    }
}

impl From<FontDataInSharedMemory> for FontData {
    fn from(memory: FontDataInSharedMemory) -> Self {
        FontDataBacking::SharedMemory(memory).into()
    }
}

impl FontData {
    /// The SFNT font that a WOFF or a WOFF2 file packages, or a copy of any other font file.
    pub fn unpack(file: &[u8]) -> Result<Self, &'static str> {
        let mut unpacked = None;
        let memory = &mut unpacked;
        woff::unpack(file, move |size| {
            Some(memory.insert(FontDataInSharedMemory::allocate(size)?).bytes_mut())
        })?;
        unpacked.map(Self::from).ok_or("Failed to allocate the font data")
    }

    pub fn bytes(&self) -> &[u8] {
        let mapping = match &*self.0 {
            FontDataBacking::SharedMemory(memory) => &*memory.mapping,
            FontDataBacking::InstalledFile { mapping, .. } | FontDataBacking::BrokeredFile(mapping) => mapping,
        };
        // SAFETY: The backing keeps the mapping, which nothing in this process writes to any more. The processes that get
        //         the shared memory only copy it, and installed font files are replaced rather than rewritten.
        unsafe { ak::slice_from_raw_parts(mapping.as_ptr(), mapping.len()) }
    }

    pub(crate) fn backing(&self) -> &FontDataBacking {
        &self.0
    }

    /// The `FontDataBacking`, which `font_data_rust_ref()` and `font_data_rust_unref()` count references to.
    pub(crate) fn as_raw(&self) -> *const c_void {
        Arc::as_ptr(&self.0).cast()
    }

    /// The face with an index, or why it does not load. The upper 16 bits of the index select a named instance of a
    /// variable face, from 1.
    pub fn typeface(
        &self,
        ttc_index: u32,
        system_font_identifier: Option<FfiSystemFontIdentifier>,
    ) -> Result<Arc<Typeface>, &'static str> {
        Typeface::of_font_data(self.clone(), ttc_index, system_font_identifier)
    }

    /// The face with an index of font data that comes from a page, or why it does not load. The face has no embedded
    /// bitmaps. Installed fonts are not checked for their nesting, which takes reading every glyph of a file that is
    /// mapped.
    pub fn typeface_for_page(&self, ttc_index: u32) -> Result<Arc<Typeface>, &'static str> {
        let face_index = ttc_index & 0xFFFF;
        let mut font_data = self.clone();
        if sfnt::has_embedded_bitmaps(self.bytes(), face_index) {
            let data = self.bytes();
            let mut copy = FontDataInSharedMemory::allocate(data.len()).ok_or("Failed to allocate the font data")?;
            copy.bytes_mut()[..data.len()].copy_from_slice(data);
            sfnt::drop_embedded_bitmaps(copy.bytes_mut(), face_index)?;
            font_data = copy.into();
        }
        let typeface = font_data.typeface(ttc_index, None)?;
        glyph_nesting::check_glyph_nesting(font_data.bytes(), face_index)?;
        Ok(typeface)
    }
}

/// # Safety
/// `font_data` must be what `FontData::as_raw()` gave, with a live reference to it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn font_data_rust_ref(font_data: *const c_void) {
    // SAFETY: Guaranteed by the caller.
    unsafe { Arc::increment_strong_count(font_data.cast::<FontDataBacking>()) };
}

/// # Safety
/// The caller must give up a reference to the font data.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn font_data_rust_unref(font_data: *const c_void) {
    // SAFETY: Guaranteed by the caller.
    unsafe { Arc::decrement_strong_count(font_data.cast::<FontDataBacking>()) };
}
