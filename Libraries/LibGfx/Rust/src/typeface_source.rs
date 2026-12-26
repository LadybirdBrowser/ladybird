/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! How a typeface goes to another process.

use crate::face::FfiFaceStyle;
use crate::font_database::FontDatabase;
use crate::sfnt::MAX_FONT_DATA_SIZE;
use crate::typeface::{
    FfiSystemFontIdentifier, FfiTypefaceRequest, FontDataBacking, PlatformFontIdentity, Source, SystemUiFontKind,
    Typeface,
};
use ak::Span;
use libcore_rust::anonymous_buffer::{AnonymousBuffer, RawSharedMemoryHandle};
use libipc_rust::wire::{ByteString, Decode, Encode};
use std::ffi::c_void;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::mem::{ManuallyDrop, MaybeUninit};
use std::ptr::{self, NonNull};
use std::sync::Arc;

unsafe extern "C" {
    /// Makes shared memory of `size` zeros, and writes where it is to `data`. Gives null if there is no memory.
    fn ladybird_gfx_allocate_font_data(size: usize, data: &mut *mut u8) -> *const c_void;
    /// Lends the path that another process can open the font data by, and answers true, or else the shared memory that
    /// holds it.
    fn ladybird_gfx_font_data_backing_lend(
        backing: *const c_void,
        path: &mut Span<u8>,
        memory: *mut RawSharedMemoryHandle,
        size: &mut u64,
    ) -> bool;
}

/// What another process makes the same typeface from.
#[derive(Debug, Encode, Decode)]
pub enum TypefaceSource {
    FontData {
        font_data: AnonymousBuffer,
        ttc_index: u32,
    },
    FontFile {
        path: ByteString,
        ttc_index: u32,
    },
    /// A font of the font service, which both processes have.
    SystemFont {
        generation: u64,
        face_id: u64,
    },
    /// Answers with the style that it is asked for.
    SystemUiFont {
        kind: SystemUiFontKind,
        weight: u16,
        width: u16,
        slope: u8,
    },
    /// A font of the platform, by its PostScript name.
    PlatformFont(String),
}

impl TypefaceSource {
    pub fn of(typeface: &Typeface) -> Self {
        let facts = typeface.facts();
        if facts.has_system_font_identifier {
            let FfiSystemFontIdentifier { generation, face_id } = facts.system_font_identifier;
            return Self::SystemFont { generation, face_id };
        }
        let ttc_index = facts.ttc_index;
        match typeface.source() {
            Source::FontData(backing) => {
                let mut path = Span::default();
                let mut memory = MaybeUninit::uninit();
                let mut size = 0;
                // SAFETY: The typeface keeps the backing, which lends what it has for as long, and C++ writes the
                // memory where it has no path.
                unsafe {
                    if ladybird_gfx_font_data_backing_lend(
                        backing.0.as_ptr(),
                        &mut path,
                        memory.as_mut_ptr(),
                        &mut size,
                    ) {
                        let path = ByteString(path.as_slice().to_vec());
                        return Self::FontFile { path, ttc_index };
                    }
                    Self::FontData {
                        font_data: AnonymousBuffer::share_lent(memory.assume_init(), size),
                        ttc_index,
                    }
                }
            }
            Source::Platform(font) => match font.identity() {
                PlatformFontIdentity::PostScriptName(name) => Self::PlatformFont(name.clone()),
                PlatformFontIdentity::SystemUi(kind) => {
                    let FfiFaceStyle { weight, width, slope } = facts.style;
                    Self::SystemUiFont {
                        kind: *kind,
                        weight,
                        width,
                        slope,
                    }
                }
            },
        }
    }

    pub fn load(self) -> Result<Arc<Typeface>, &'static str> {
        let provider = || FontDatabase::installed().map(|database| &database.provider);
        match self {
            // The sender can still write to the memory that it sent, and to the file that it names.
            Self::FontData { font_data, ttc_index } => {
                let font_data = font_data
                    .map_read_only()
                    .map_err(|_| "Font data is smaller than it claims")?;
                load_copy(font_data.len(), ttc_index, |copy| font_data.copy_to(0, copy).is_ok())
            }
            Self::FontFile { path, ttc_index } => {
                let mut file = open(&path).map_err(|_| "A font file cannot be opened")?;
                // NB: Not the metadata of the file, which the sandbox of the Compositor does not let the standard
                // library ask for.
                let size = file
                    .seek(SeekFrom::End(0))
                    .and_then(|size| file.rewind().map(|()| size));
                let size = size.map_err(|_| "A font file has no size")?;
                load_copy(size as usize, ttc_index, |copy| file.read_exact(copy).is_ok())
            }
            Self::SystemFont { generation, face_id } => provider()
                .and_then(|provider| provider.typeface_by_id(FfiSystemFontIdentifier { generation, face_id }))
                .ok_or("A system font is not available"),
            Self::SystemUiFont {
                kind,
                weight,
                width,
                slope,
            } => provider()
                .and_then(|provider| provider.system_ui_typeface(kind, FfiFaceStyle { weight, width, slope }))
                .ok_or("A system UI font is not available"),
            Self::PlatformFont(name) => provider()
                .and_then(|provider| provider.open_platform_font(&name))
                .ok_or("A platform font is not available"),
        }
    }
}

fn open(path: &ByteString) -> std::io::Result<File> {
    #[cfg(unix)]
    return File::open(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(&path.0));
    #[cfg(windows)]
    return File::open(str::from_utf8(&path.0).map_err(|_| std::io::ErrorKind::InvalidInput)?);
}

fn load_copy(size: usize, ttc_index: u32, fill: impl FnOnce(&mut [u8]) -> bool) -> Result<Arc<Typeface>, &'static str> {
    if size > MAX_FONT_DATA_SIZE {
        return Err("Font data is too large");
    }
    let mut data = ptr::null_mut();
    // SAFETY: This gets the reference to the backing, if C++ gives one.
    let backing = unsafe { ladybird_gfx_allocate_font_data(size, &mut data) };
    let backing = NonNull::new(backing.cast_mut())
        .map(FontDataBacking)
        .ok_or("There is no memory for font data")?;
    // SAFETY: The backing keeps as many bytes alive, which nothing else reaches yet.
    let font_data = unsafe { ak::slice_from_raw_parts_mut(data, size) };
    if !fill(font_data) {
        return Err("Font data cannot be read");
    }
    let backing = ManuallyDrop::new(backing);
    // SAFETY: The typeface takes over the reference to the backing, and nothing changes the font data any more.
    unsafe {
        Typeface::load(&FfiTypefaceRequest {
            backing: backing.0.as_ptr(),
            font_data: Span::new(font_data),
            ttc_index,
            system_font_identifier: None,
        })
    }
}

/// The typeface that another process makes of what this one sends of it, whose reference the caller gets.
#[unsafe(no_mangle)]
pub extern "C" fn typeface_rust_round_trip_through_ipc_for_testing(typeface: &Typeface) -> *const Typeface {
    let mut encoder = libipc_rust::Encoder::new();
    encoder
        .encode(&TypefaceSource::of(typeface))
        .expect("a typeface encodes");
    let (bytes, attachments) = encoder.finish();
    let source = libipc_rust::Decoder::new(&bytes, attachments).decode::<TypefaceSource>();
    let typeface = source.expect("what was encoded decodes").load();
    typeface.map_or(ptr::null(), Arc::into_raw)
}
