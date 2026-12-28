/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Finds the font files that are installed and loads their faces.

use super::catalog::FontFileFormat;
use super::font_data::visit_font_files;
use crate::font_data::FontData;
use crate::typeface::{FfiSystemFontIdentifier, Typeface};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A path is bytes in no particular encoding, except on Windows, where C++ has paths as UTF-8.
pub(super) fn path_from_bytes(bytes: &[u8]) -> Option<&Path> {
    #[cfg(unix)]
    return Some(Path::new(
        <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(bytes),
    ));
    #[cfg(not(unix))]
    return std::str::from_utf8(bytes).ok().map(Path::new);
}

pub(super) fn bytes_from_path(path: PathBuf) -> Vec<u8> {
    path.into_os_string().into_encoded_bytes()
}

pub(super) fn canonical_path(path: &[u8]) -> std::io::Result<Vec<u8>> {
    let path = path_from_bytes(path).ok_or(std::io::ErrorKind::InvalidInput)?;
    // NOTE: This does not resolve symlinks on Windows.
    let path = if cfg!(windows) {
        std::path::absolute(path)
    } else {
        path.canonicalize()
    };
    path.map(bytes_from_path)
}

/// Opens a font file to read it.
pub(super) fn open_file(path: &[u8]) -> Option<std::fs::File> {
    std::fs::File::open(path_from_bytes(path)?).ok()
}

// https://learn.microsoft.com/en-us/typography/opentype/spec/otff#ttc-header
fn number_of_fonts_in_ttc(bytes: &[u8]) -> u32 {
    // TTC Header:
    //   0-3: ttcTag ('ttcf')
    //   4-7: majorVersion, minorVersion
    //   8-11: numFonts (big-endian u32)
    let Some((header, offsets)) = bytes.split_first_chunk::<12>() else {
        return 1;
    };
    if !header.starts_with(b"ttcf") {
        return 1;
    }
    let num_fonts = u32::from_be_bytes([header[8], header[9], header[10], header[11]]);

    // The TTC header is followed by an array of 4-byte offsets, one per font. Reject counts that exceed what the file
    // could physically contain.
    if num_fonts as usize > offsets.len() / 4 {
        return 1;
    }

    num_fonts
}

/// A face of an installed font file.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct SystemFontFile {
    pub(super) path: Vec<u8>,
    pub(super) ttc_index: u32,
    pub(super) format: FontFileFormat,
}

/// The face of font data in a format, or why it does not load.
pub(super) fn load_face(
    data: &FontData,
    ttc_index: u32,
    format: FontFileFormat,
    system_font_identifier: Option<FfiSystemFontIdentifier>,
) -> Result<Arc<Typeface>, &'static str> {
    match format {
        FontFileFormat::OpenType => data.typeface(ttc_index, system_font_identifier),
        FontFileFormat::Woff => FontData::unpack(data.bytes())?.typeface(ttc_index, system_font_identifier),
    }
}

/// Calls the callback with each font file at or under a URI that is not among the loaded paths, and with the faces of the
/// file that load.
///
/// The loaded paths avoid mmap'ing the same .ttf/.otf/.ttc multiple times when overlapping font directories are walked
/// (fontconfig commonly returns nested entries like /usr/share/fonts and /usr/share/fonts/truetype).
pub(super) fn for_each_font_file_in_uri(
    uri: &[u8],
    loaded_paths: &mut HashSet<Vec<u8>>,
    mut callback: impl FnMut(&FontData, Vec<(SystemFontFile, Arc<Typeface>)>),
) {
    visit_font_files(uri, |file| {
        let has_extension = |extension: &[u8]| {
            let path = file.path;
            path.len() >= extension.len() && path[path.len() - extension.len()..].eq_ignore_ascii_case(extension)
        };
        let format = if has_extension(b".ttf") || has_extension(b".ttc") || has_extension(b".otf") {
            FontFileFormat::OpenType
        } else if has_extension(b".woff") {
            FontFileFormat::Woff
        } else {
            return;
        };

        let path = match canonical_path(file.path) {
            Ok(path) => path,
            Err(error) => {
                let path = String::from_utf8_lossy(file.path);
                ak::dbgln!("Unable to canonicalize the path of the font file '{path}': {error}");
                return;
            }
        };
        if !loaded_paths.insert(path.clone()) {
            return;
        }

        let data = file.into_data(&path);
        // NB: The faces of a WOFF file keep the font that it packages, not the file.
        let (data, font_count) = match format {
            FontFileFormat::OpenType => {
                let font_count = number_of_fonts_in_ttc(data.bytes());
                (data, font_count)
            }
            FontFileFormat::Woff => match FontData::unpack(data.bytes()) {
                Ok(data) => (data, 1),
                Err(_) => return,
            },
        };
        let faces = (0..font_count)
            .filter_map(|ttc_index| {
                let typeface = data.typeface(ttc_index, None).ok()?;
                let file = SystemFontFile {
                    path: path.clone(),
                    ttc_index,
                    format,
                };
                Some((file, typeface))
            })
            .collect();
        callback(&data, faces);
    });
}

/// The directories and files that have the installed fonts.
pub(super) fn installed_font_paths() -> Vec<Vec<u8>> {
    // NB: The tests bring their own fonts, and there is no way to list the fonts of the other platforms, such as iOS.
    #[cfg(any(
        test,
        not(any(feature = "fontconfig", feature = "core-text", target_os = "android", windows))
    ))]
    return Vec::new();

    #[cfg(all(feature = "fontconfig", not(test)))]
    return crate::fontconfig::font_directories();

    #[cfg(all(feature = "core-text", not(test)))]
    return super::matcher_core_text::installed_font_paths();

    // FIXME: We should be using the ASystemFontIterator NDK API here.
    // There is no guarantee that this will continue to exist on future versions of Android.
    #[cfg(all(target_os = "android", not(test)))]
    return vec![b"/system/fonts".to_vec()];

    #[cfg(all(windows, not(test)))]
    return [("WINDIR", r"Fonts"), ("LOCALAPPDATA", r"Microsoft\Windows\Fonts")]
        .into_iter()
        .filter_map(|(variable, path)| Some(bytes_from_path(PathBuf::from(std::env::var_os(variable)?).join(path))))
        .collect();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system_fonts::test_support::font_directory;

    fn uri_of(path: &[u8]) -> Vec<u8> {
        [b"file://", path].concat()
    }

    #[cfg(unix)]
    #[test]
    fn a_file_is_loaded_once_by_its_canonical_path() {
        let directory = std::env::temp_dir().join(format!("ladybird-font-files-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let link = directory.join("fonts");
        std::os::unix::fs::symlink(path_from_bytes(&font_directory()).unwrap(), &link).unwrap();

        let mut loaded_paths = HashSet::new();
        let mut face_count = 0;
        for_each_font_file_in_uri(&uri_of(&font_directory()), &mut loaded_paths, |_, faces| {
            face_count += faces.len();
        });
        assert!(face_count > 0);
        for_each_font_file_in_uri(&uri_of(&bytes_from_path(link)), &mut loaded_paths, |_, _| {
            panic!("each file is loaded already");
        });
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn the_faces_of_a_collection_share_its_mapping() {
        let mut collections = Vec::new();
        for_each_font_file_in_uri(&uri_of(&font_directory()), &mut HashSet::new(), |_, faces| {
            if faces
                .iter()
                .any(|(_, face)| face.facts().family.as_units().eq_ignore_ascii_case("collection test"))
            {
                collections.push(faces);
            }
        });
        let [faces] = &collections[..] else {
            panic!("the tests have one such collection");
        };
        let styles: Vec<_> = faces
            .iter()
            .map(|(file, face)| (file.ttc_index, face.facts().style.weight, face.facts().style.slope))
            .collect();
        assert_eq!(styles, [(0, 400, 0), (1, 700, 0), (2, 400, 1)]);
        let data = |index: usize| faces[index].1.facts().font_data.as_slice().as_ptr();
        assert_eq!(data(0), data(1));
        assert_eq!(data(0), data(2));
    }
}
