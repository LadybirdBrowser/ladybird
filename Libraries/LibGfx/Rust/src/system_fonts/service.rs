/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Finds, matches and opens the installed fonts for the other processes.

use super::catalog::{FaceId, FontCatalogBuilder, FontCatalogFace};
use super::font_data::open_file;
use super::font_files::{for_each_font_file_in_uri, installed_font_paths};
use super::ipc_types::{BrokeredFont, BrokeredFontFile, BrokeredFontSource};
use super::matcher::{self, PlatformFontName, SystemFontMatch};
use super::{folded_unit, folded_units};
use crate::face::FfiFaceStyle;
use crate::font_database::FallbackQuery;
use crate::harfbuzz::OT_NAME_ID_FONT_FAMILY;
use ak::{Span, Utf16FlyString, Utf16String};
use libcore_rust::anonymous_buffer::{AnonymousBuffer, duplicate_anonymous_buffer};
use libipc_rust::wire;
use std::collections::{HashMap, HashSet};
use std::io;
use std::sync::{Mutex, MutexGuard};
use std::thread::JoinHandle;

unsafe extern "C" {
    /// The case folding of text, as the word of an `AK::Utf16String` that the caller takes over.
    safe fn ladybird_gfx_casefold(text: Span<u16>) -> usize;
}

/// `HB_OT_NAME_ID_FULL_NAME`
pub const OT_NAME_ID_FULL_NAME: u32 = 4;
/// `HB_OT_NAME_ID_POSTSCRIPT_NAME`
pub const OT_NAME_ID_POSTSCRIPT_NAME: u32 = 6;

/// The installed fonts are listed once, so there is one generation.
pub(super) const GENERATION: u64 = 1;

pub(super) fn casefold(text: &[u16]) -> Utf16String {
    // SAFETY: C++ gives up its reference to the string.
    unsafe { Utf16String::from_raw_owned(ladybird_gfx_casefold(Span::new(text))) }
}

#[derive(PartialEq, Eq, Hash)]
pub(super) enum MatchQuery {
    Family(Utf16FlyString, FfiFaceStyle),
    CodePoint(FallbackQuery),
}

/// The faces that the service names, and what they are of.
pub(super) struct ServedFonts {
    catalog: io::Result<AnonymousBuffer>,
    /// By the case folding of the full name and of the PostScript name.
    face_ids_by_local_name: HashMap<Utf16String, FaceId>,
    fonts: HashMap<FaceId, SystemFontMatch>,
    pub(super) face_ids: HashMap<SystemFontMatch, FaceId>,
    /// The faces that matches gave.
    matches: HashMap<MatchQuery, FaceId>,
    /// A face that a match gives and that the catalog does not have gets the next of these.
    next_dynamic_face_id: FaceId,
}

impl ServedFonts {
    fn new() -> Self {
        Self {
            catalog: Err(io::ErrorKind::NotFound.into()),
            face_ids_by_local_name: HashMap::new(),
            fonts: HashMap::new(),
            face_ids: HashMap::new(),
            matches: HashMap::new(),
            next_dynamic_face_id: FaceId(1 << 63),
        }
    }

    fn list(additional_directories: Vec<Vec<u8>>) -> Self {
        let mut fonts = Self::new();
        let catalog = fonts.build_catalog(additional_directories).unwrap_or_else(|| {
            ak::dbgln!("Unable to describe the installed fonts. Using an empty catalog.");
            fonts = Self::new();
            FontCatalogBuilder::new(GENERATION)
                .serialize()
                .expect("an empty catalog is not too large")
        });
        fonts.catalog = AnonymousBuffer::create_immutable(&catalog);
        fonts
    }

    fn build_catalog(&mut self, additional_directories: Vec<Vec<u8>>) -> Option<Vec<u8>> {
        struct CollectedFace {
            family: Utf16FlyString,
            face: FontCatalogFace,
            is_symbol_font: bool,
        }
        let mut collected_faces = Vec::new();
        let mut loaded_paths = HashSet::new();
        let paths = installed_font_paths().into_iter().chain(additional_directories);
        for path in paths {
            let uri = [b"file://", &path[..]].concat();
            for_each_font_file_in_uri(&uri, &mut loaded_paths, |_data, mut faces| {
                // A face without a family name cannot be matched.
                faces.retain(|(_, typeface)| !typeface.facts().family.is_empty());
                // The compositor draws the faces of installed fonts with CoreText, which does not load every face that
                // HarfBuzz reads, such as one with hvgl outlines.
                #[cfg(all(feature = "core-text", not(test)))]
                {
                    let ttc_indices: Vec<_> = faces.iter().map(|(file, _)| file.ttc_index).collect();
                    let mut accepted =
                        super::core_text_font::faces_that_core_text_loads(_data, &ttc_indices).into_iter();
                    faces.retain(|_| accepted.next() == Some(true));
                }
                for (file, typeface) in faces {
                    let face_id = FaceId(collected_faces.len() as u64 + 1);
                    // https://drafts.csswg.org/css-fonts-4/#local-font-fallback
                    // NB: local() identifies a face by its full name or PostScript name, never by its family.
                    for name_id in [OT_NAME_ID_FULL_NAME, OT_NAME_ID_POSTSCRIPT_NAME] {
                        if let Some(name) = typeface.face().name(name_id) {
                            self.face_ids_by_local_name.entry(casefold(&name)).or_insert(face_id);
                        }
                    }
                    let facts = typeface.facts();
                    collected_faces.push(CollectedFace {
                        family: facts.family.clone(),
                        face: FontCatalogFace {
                            face_id,
                            ttc_index: file.ttc_index,
                            style: facts.style,
                            format: file.format,
                        },
                        is_symbol_font: facts.is_symbol_font,
                    });
                    self.face_ids.insert(SystemFontMatch::File(file.clone()), face_id);
                    self.fonts.insert(face_id, SystemFontMatch::File(file.clone()));

                    // Windows also knows a face by the family name that GDI groups at most four styles under, such as
                    // "Segoe UI Semibold" for a face of "Segoe UI", or "Arial Black" for one of "Arial".
                    if cfg!(windows)
                        && let Some(name) = typeface.face().name(OT_NAME_ID_FONT_FAMILY)
                        && !name.is_empty()
                        && !folded_units(&facts.family).eq(name.iter().copied().map(folded_unit))
                    {
                        let alias_id = FaceId(collected_faces.len() as u64 + 1);
                        collected_faces.push(CollectedFace {
                            family: Utf16FlyString::from_utf16(&name),
                            face: FontCatalogFace {
                                face_id: alias_id,
                                ttc_index: file.ttc_index,
                                style: facts.style,
                                format: file.format,
                            },
                            is_symbol_font: facts.is_symbol_font,
                        });
                        self.fonts.insert(alias_id, SystemFontMatch::File(file));
                    }
                }
            });
        }

        // The catalog matches the faces of a family in the order they're added. So, the faces of symbol fonts go last,
        // and a face of ornaments in a family of text is never matched in place of the text face of the same style.
        collected_faces.sort_by_key(|face| face.is_symbol_font);
        let mut builder = FontCatalogBuilder::new(GENERATION);
        for face in collected_faces {
            if !builder.add_face(face.family, face.face) {
                return None;
            }
        }
        builder.serialize()
    }

    /// The face that a query matches, which the client opens only where it does not hold it yet: most matches are of
    /// faces it matched before, for another code point or style.
    pub(super) fn face_for(
        &mut self,
        query: MatchQuery,
        find_match: impl FnOnce(&MatchQuery) -> Option<SystemFontMatch>,
    ) -> BrokeredFont {
        let face_id = match self.matches.get(&query) {
            Some(&face_id) => face_id,
            None => {
                let Some(font) = find_match(&query) else {
                    return BrokeredFont::default();
                };
                // Every code point that a fallback font covers matches it with a query of its own, but the face is one
                // face for all of them. A face of the catalog keeps its catalog ID.
                let face_id = *self.face_ids.entry(font.clone()).or_insert_with(|| {
                    let face_id = self.next_dynamic_face_id;
                    self.next_dynamic_face_id.0 += 1;
                    self.fonts.insert(face_id, font);
                    face_id
                });
                self.matches.insert(query, face_id);
                face_id
            }
        };
        BrokeredFont {
            face_id,
            source: BrokeredFontSource::None,
        }
    }
}

/// The fonts, and the thread that lists them until a question waits for it.
struct State {
    listing: Option<JoinHandle<ServedFonts>>,
    fonts: ServedFonts,
}

pub(super) struct FontService {
    /// Held while a question is answered, so one is answered at a time.
    state: Mutex<State>,
}

impl FontService {
    /// Serves the installed fonts and the ones in the additional directories.
    pub(super) fn new(additional_directories: Vec<Vec<u8>>) -> Self {
        let listing = std::thread::Builder::new()
            .name("Font catalog".to_string())
            .spawn(|| ServedFonts::list(additional_directories))
            .expect("the system has room for a thread");
        Self {
            state: Mutex::new(State {
                listing: Some(listing),
                fonts: ServedFonts::new(),
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("matching a font does not panic")
    }

    /// Waits until the fonts are listed.
    pub(super) fn with_fonts<R>(&self, callback: impl FnOnce(&mut ServedFonts) -> R) -> R {
        let mut state = self.lock();
        if let Some(listing) = state.listing.take() {
            state.fonts = listing.join().expect("listing the fonts does not panic");
        }
        callback(&mut state.fonts)
    }

    /// The catalog, in memory that no process can change.
    pub(super) fn clone_catalog(&self) -> io::Result<AnonymousBuffer> {
        self.with_fonts(|fonts| match &fonts.catalog {
            Ok(catalog) => duplicate_anonymous_buffer(catalog),
            Err(error) => Err(error.kind().into()),
        })
    }

    pub(super) fn open_font(&self, generation: u64, face_id: FaceId) -> BrokeredFont {
        self.with_fonts(|fonts| {
            let source = match fonts.fonts.get(&face_id) {
                Some(SystemFontMatch::File(file)) if generation == GENERATION => open_file(&file.path).map(|opened| {
                    BrokeredFontSource::File(BrokeredFontFile {
                        ttc_index: file.ttc_index,
                        format: file.format,
                        file: wire::File(opened.into()),
                    })
                }),
                Some(SystemFontMatch::PlatformFont(PlatformFontName(name))) if generation == GENERATION => {
                    Some(BrokeredFontSource::PlatformFont(name.clone()))
                }
                _ => None,
            };
            source.map_or_else(BrokeredFont::default, |source| BrokeredFont { face_id, source })
        })
    }

    pub(super) fn match_local_font(&self, name: &Utf16FlyString) -> BrokeredFont {
        let name = casefold(&name.to_utf16());
        // https://drafts.csswg.org/css-fonts-4/#local-font-fallback
        // Platform substitutions for a given font name must not be used.
        self.with_fonts(|fonts| BrokeredFont {
            face_id: fonts.face_ids_by_local_name.get(&name).copied().unwrap_or_default(),
            source: BrokeredFontSource::None,
        })
    }

    pub(super) fn match_font(&self, family: Utf16FlyString, style: FfiFaceStyle) -> BrokeredFont {
        self.matching_face(MatchQuery::Family(family, style))
    }

    pub(super) fn match_font_for_code_point(&self, query: FallbackQuery) -> BrokeredFont {
        self.matching_face(MatchQuery::CodePoint(query))
    }

    fn matching_face(&self, query: MatchQuery) -> BrokeredFont {
        self.with_fonts(|fonts| {
            fonts.face_for(query, |query| match query {
                MatchQuery::Family(family, style) => matcher::match_family_style(family, *style),
                MatchQuery::CodePoint(query) => matcher::match_code_point(
                    query.code_point,
                    &query.base_family,
                    query.style,
                    query.prefer_color_emoji,
                ),
            })
        })
    }

    pub(super) fn resolve_family(&self, family: &Utf16FlyString, weight: u16, slope: u8) -> Option<Utf16FlyString> {
        self.with_fonts(|_| matcher::resolve_family(family, weight, slope))
    }
}

impl Drop for FontService {
    fn drop(&mut self) {
        // NB: The thread that lists the fonts must not outlive the service.
        if let Some(listing) = self.lock().listing.take() {
            let _ = listing.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::font_data::FontData;
    use crate::system_fonts::catalog::{FontCatalog, FontFileFormat};
    use crate::system_fonts::font_files::{SystemFontFile, path_from_bytes};
    use crate::system_fonts::test_support::{font_directory, font_path};

    fn test_file(name: &str, ttc_index: u32) -> SystemFontMatch {
        SystemFontMatch::File(SystemFontFile {
            path: font_path(name),
            ttc_index,
            format: FontFileFormat::OpenType,
        })
    }

    const REGULAR: FfiFaceStyle = FfiFaceStyle {
        weight: 400,
        width: 5,
        slope: 0,
    };

    /// The ID of the face that a query with this family name, which was not asked for before, matches.
    fn face_id_of_match(service: &FontService, family: &str, font: SystemFontMatch) -> FaceId {
        let query = MatchQuery::Family(Utf16FlyString::from_utf8(family), REGULAR);
        let match_ = service.with_fonts(|fonts| fonts.face_for(query, |_| Some(font)));
        assert!(matches!(match_.source, BrokeredFontSource::None));
        match_.face_id
    }

    #[test]
    fn matches_of_one_face_share_its_id() {
        let service = FontService::new(Vec::new());
        let first = face_id_of_match(&service, "first match", test_file("text.ttf", 0));
        let repeated = face_id_of_match(&service, "second match", test_file("text.ttf", 0));
        let other_file = face_id_of_match(&service, "other file", test_file("mono-emoji.ttf", 0));
        let other_face = face_id_of_match(&service, "other face", test_file("styles.ttc", 1));
        let first_face = face_id_of_match(&service, "first face", test_file("styles.ttc", 0));
        assert_ne!(first, FaceId(0));
        assert_eq!(first, repeated);
        assert_ne!(first, other_file);
        assert_ne!(other_face, first_face);

        // A platform font is one face by its PostScript name.
        let platform_font = || SystemFontMatch::PlatformFont(PlatformFontName("Ladybird-Test".to_string()));
        let platform_face = face_id_of_match(&service, "platform font", platform_font());
        assert_ne!(platform_face, FaceId(0));
        assert_ne!(platform_face, first);
        assert_eq!(
            platform_face,
            face_id_of_match(&service, "repeated platform font", platform_font())
        );

        // A match names the face, which the renderer opens where it does not hold it yet.
        let opened = service.open_font(GENERATION, platform_face);
        assert!(matches!(opened.source, BrokeredFontSource::PlatformFont(name) if name == "Ladybird-Test"));

        // The renderer gets the file itself, not a copy of its data.
        let BrokeredFontSource::File(opened) = service.open_font(GENERATION, first).source else {
            panic!("the face is of a file");
        };
        let data = FontData::of_brokered_file(opened.file).unwrap();
        assert!(data.bytes() == std::fs::read(path_from_bytes(&font_path("text.ttf")).unwrap()).unwrap());

        for (generation, face_id) in [
            (GENERATION + 1, first),
            (GENERATION, FaceId(0)),
            (GENERATION, FaceId(5)),
        ] {
            assert_eq!(service.open_font(generation, face_id).face_id, FaceId(0));
        }
    }

    #[test]
    fn matches_of_a_catalog_face_use_its_catalog_id() {
        let service = FontService::new(vec![font_directory()]);
        let catalog_id = service.with_fonts(|fonts| fonts.face_ids[&test_file("text.ttf", 0)]);
        assert_eq!(
            face_id_of_match(&service, "catalog face", test_file("text.ttf", 0)),
            catalog_id
        );
    }

    #[test]
    fn finds_a_catalog_face_by_its_full_name_or_postscript_name_in_any_case() {
        let service = FontService::new(vec![font_directory()]);
        let catalog_id = service.with_fonts(|fonts| fonts.face_ids[&test_file("text.ttf", 0)]);
        for (name, face_id) in [
            ("Lato Bold", catalog_id),
            ("LATO-bold", catalog_id),
            ("Lato", FaceId(0)),
        ] {
            assert_eq!(
                service.match_local_font(&Utf16FlyString::from_utf8(name)).face_id,
                face_id
            );
        }
    }

    #[test]
    fn catalog_matches_a_symbol_face_last() {
        // The first face of the collection has a symbol cmap subtable, and the second doesn't. Both are of one family,
        // at the same weight, width and slope.
        let service = FontService::new(vec![font_directory()]);
        let bytes = service.clone_catalog().unwrap().map_read_only().unwrap().to_vec();
        let catalog = FontCatalog::parse(Box::new(bytes), GENERATION).unwrap();
        let family = Utf16FlyString::from_utf8("Symbol Face Test");
        assert_eq!(catalog.match_style(&family, REGULAR).unwrap().ttc_index, 1);
        let indices: Vec<_> = catalog.faces_of_family(&family).map(|face| face.ttc_index).collect();
        assert_eq!(indices, [1, 0]);
    }

    #[cfg(unix)]
    #[test]
    fn opens_a_font_with_a_filename_that_is_not_utf8() {
        use crate::system_fonts::font_files::canonical_path;

        let directory = std::env::temp_dir().join(format!("ladybird-font-service-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let directory = canonical_path(directory.as_os_str().as_encoded_bytes()).unwrap();
        let path = [&directory[..], b"/caf\xe9.ttf"].concat();
        let original = std::fs::read(path_from_bytes(&font_path("text.ttf")).unwrap()).unwrap();
        // NB: Some file systems have no such names.
        if std::fs::write(path_from_bytes(&path).unwrap(), &original).is_ok() {
            let service = FontService::new(vec![directory.clone()]);
            let face_id = service
                .match_local_font(&Utf16FlyString::from_utf8("Lato-Bold"))
                .face_id;
            let BrokeredFontSource::File(opened) = service.open_font(GENERATION, face_id).source else {
                panic!("the face is of a file");
            };
            let typeface = FontData::of_brokered_file(opened.file)
                .unwrap()
                .typeface(opened.ttc_index, None)
                .unwrap();
            assert_eq!(typeface.facts().family, Utf16FlyString::from_utf8("Lato"));

            let match_ = matcher::loadable_file(&path, 0).map(SystemFontMatch::File).unwrap();
            assert_eq!(face_id_of_match(&service, "by its file", match_), face_id);
        }
        std::fs::remove_dir_all(path_from_bytes(&directory).unwrap()).unwrap();
    }
}
