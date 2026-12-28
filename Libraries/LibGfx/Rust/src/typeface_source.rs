/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! How a typeface goes to another process.

use crate::face::FfiFaceStyle;
use crate::font_data::{FontData, FontDataBacking, FontDataInSharedMemory};
use crate::font_database::FontDatabase;
use crate::sfnt::MAX_FONT_DATA_SIZE;
use crate::typeface::{FfiSystemFontIdentifier, PlatformFontIdentity, Source, SystemUiFontKind, Typeface};
use libcore_rust::anonymous_buffer::AnonymousBuffer;
use libipc_rust::wire::{ByteString, Decode, Encode};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::sync::Arc;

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
            Source::FontData(font_data) => match font_data.backing() {
                FontDataBacking::SharedMemory(font_data) => Self::FontData {
                    font_data: font_data.memory.share(),
                    ttc_index,
                },
                FontDataBacking::InstalledFile { path, .. } => Self::FontFile {
                    path: ByteString(path.clone()),
                    ttc_index,
                },
                FontDataBacking::BrokeredFile(_) => unreachable!("a font of the font service has an identifier"),
            },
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
    let mut font_data = FontDataInSharedMemory::allocate(size).ok_or("There is no memory for font data")?;
    if !fill(font_data.bytes_mut()) {
        return Err("Font data cannot be read");
    }
    FontData::from(font_data).typeface(ttc_index, None)
}
