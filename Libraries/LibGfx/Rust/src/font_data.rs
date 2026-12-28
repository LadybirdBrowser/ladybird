/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The data of a font, in the `Gfx::Typeface::FontDataBacking` that the rasterizers and the typeface codec of C++ read it
//! through.

use crate::typeface::{FfiSystemFontIdentifier, FfiTypefaceRequest, FontDataBacking, Typeface};
use crate::woff;
use ak::Span;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::ptr::{self, NonNull};
use std::sync::Arc;

unsafe extern "C" {
    /// Makes shared memory of `size` zeros, and writes where it is to `data`. Gives null if there is no memory.
    fn ladybird_gfx_allocate_font_data(size: usize, data: &mut *mut u8) -> *const c_void;
}

/// An SFNT font, or a collection of them. The typefaces that are made of it share it.
#[derive(Clone)]
pub struct FontData {
    pub(crate) backing: FontDataBacking,
    /// The backing keeps the bytes alive.
    pub(crate) bytes: Span<'static, u8>,
}

impl FontData {
    /// The SFNT font that a WOFF or a WOFF2 file packages, or a copy of any other font file.
    pub fn unpack(file: &[u8]) -> Result<Self, &'static str> {
        let mut unpacked = None;
        woff::unpack(file, |size| {
            let mut data = ptr::null_mut();
            // SAFETY: This gets the reference to the backing, if C++ gives one.
            let backing = NonNull::new(unsafe { ladybird_gfx_allocate_font_data(size, &mut data) }.cast_mut())?;
            unpacked = Some((FontDataBacking(backing), data.cast_const(), size));
            // SAFETY: The backing keeps the zeros alive, and nothing reads them until the font is unpacked.
            Some(unsafe { ak::slice_from_raw_parts_mut(data, size) })
        })?;
        let (backing, data, size) = unpacked.ok_or("Failed to allocate the font data")?;
        // SAFETY: The backing keeps the font alive, and nothing changes it any more.
        let bytes = Span::new(unsafe { ak::slice_from_raw_parts(data, size) });
        Ok(Self { backing, bytes })
    }

    pub fn bytes(&self) -> &[u8] {
        self.bytes.as_slice()
    }

    /// The face with an index, or why it does not load. The upper 16 bits of the index select a named instance of a
    /// variable face, from 1.
    pub fn typeface(
        &self,
        ttc_index: u32,
        system_font_identifier: Option<FfiSystemFontIdentifier>,
    ) -> Result<Arc<Typeface>, &'static str> {
        let backing = ManuallyDrop::new(self.backing.clone());
        // SAFETY: The typeface takes over the reference to the backing, which keeps the font data alive.
        unsafe {
            Typeface::load(&FfiTypefaceRequest {
                backing: backing.0.as_ptr(),
                font_data: self.bytes,
                ttc_index,
                system_font_identifier: system_font_identifier.as_ref(),
            })
        }
    }
}
