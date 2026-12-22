/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Answers from the catalog and the matches of the font service, which opens each font that this process uses.

use super::catalog::{FaceId, FontCatalog, FontCatalogFace};
use super::font_data::FontData;
use super::font_files::load_face;
use super::ipc_types::{BrokeredFont, BrokeredFontFile, BrokeredFontSource};
use super::matcher::{PlatformFontName, open_platform_font};
use super::path_font_provider::PathFontProvider;
use super::to_utf8;
use crate::face::FfiFaceStyle;
use crate::font_database::{FallbackQuery, FamilyFace, SystemFontProvider};
use crate::typeface::{FfiSystemFontIdentifier, Typeface};
use ak::Utf16FlyString;
use libcore_rust::anonymous_buffer::{AnonymousBuffer, SharedMemoryHandle, SharedMemoryMapping};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

/// What a provider asks the font service. The provider asks one question at a time.
pub(super) trait FontServer: Send + Sync {
    fn open_font(&self, generation: u64, face_id: FaceId) -> BrokeredFont;
    fn match_local_font(&self, name: &Utf16FlyString) -> BrokeredFont;
    fn match_font(&self, family: &Utf16FlyString, style: FfiFaceStyle) -> BrokeredFont;
    fn match_font_for_code_point(&self, query: &FallbackQuery) -> BrokeredFont;
    fn resolve_family(&self, family: &Utf16FlyString, weight: u16, slope: u8) -> Option<Utf16FlyString>;
}

/// The catalog of the font service, in the memory that all processes share.
struct CatalogMapping(SharedMemoryMapping);

// SAFETY: Nothing writes to the catalog once it is shared.
unsafe impl Sync for CatalogMapping {}

impl AsRef<[u8]> for CatalogMapping {
    fn as_ref(&self) -> &[u8] {
        // SAFETY: The mapping has this many bytes, which nothing changes; see above.
        unsafe { ak::slice_from_raw_parts(self.0.as_ptr(), self.0.len()) }
    }
}

/// A resolved family, by the family name, the weight and the slope that it was asked for with.
type ResolvedFamilies = HashMap<(Utf16FlyString, u16, u8), Option<Utf16FlyString>>;

pub(super) struct SharedFontProvider<Server: FontServer> {
    catalog: FontCatalog,
    server: Server,
    /// A font cascade can be resolved off the document thread, and every resolution fills the caches on its way past. The
    /// lock is held across a round trip to the font service, so that one face is opened once however many threads want
    /// it.
    state: Mutex<State>,
}

struct State {
    resource_fonts: PathFontProvider,
    /// The faces that were opened, each with None if it did not load.
    typefaces: HashMap<FaceId, Option<Arc<Typeface>>>,
    resolved_families: ResolvedFamilies,
}

fn read_catalog(file: Option<SharedMemoryHandle>, size: u64, generation: u64) -> Result<FontCatalog, String> {
    if size == 0 {
        return Err("The size is zero".to_string());
    }
    let file = file.ok_or("There is no file")?;
    let buffer = AnonymousBuffer {
        shared_memory: Some((size, file)),
    };
    let mapping = buffer.map_read_only().map_err(|error| error.to_string())?;
    FontCatalog::parse(Box::new(CatalogMapping(mapping)), generation).ok_or("The data is not valid".to_string())
}

impl<Server: FontServer> SharedFontProvider<Server> {
    /// Uses an empty catalog in place of one that is not valid, so that the font service still answers for the platform.
    pub(super) fn new(catalog: Option<SharedMemoryHandle>, size: u64, generation: u64, server: Server) -> Self {
        let catalog = read_catalog(catalog, size, generation).unwrap_or_else(|error| {
            ak::dbgln!("Unable to read the font catalog: {error}. Using an empty catalog.");
            FontCatalog::empty(generation)
        });
        Self {
            catalog,
            server,
            state: Mutex::new(State {
                resource_fonts: PathFontProvider::from_uri(b"resource://fonts"),
                typefaces: HashMap::new(),
                resolved_families: HashMap::new(),
            }),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("loading a font does not panic")
    }

    fn identifier_of(&self, face_id: FaceId) -> FfiSystemFontIdentifier {
        FfiSystemFontIdentifier {
            generation: self.catalog.generation(),
            face_id: face_id.0,
        }
    }

    fn open_font(&self, face_id: FaceId) -> BrokeredFont {
        self.server.open_font(self.catalog.generation(), face_id)
    }

    fn load_catalog_face(&self, state: &mut State, face: &FontCatalogFace) -> Option<Arc<Typeface>> {
        state
            .typefaces
            .entry(face.face_id)
            .or_insert_with(|| match self.open_font(face.face_id).source {
                BrokeredFontSource::File(font) => self.load_font_file(
                    face.face_id,
                    BrokeredFontFile {
                        ttc_index: face.ttc_index,
                        format: face.format,
                        ..font
                    },
                ),
                _ => None,
            })
            .clone()
    }

    fn load_brokered_font(&self, state: &mut State, font: BrokeredFont) -> Option<Arc<Typeface>> {
        if font.face_id == FaceId(0) {
            return None;
        }
        state
            .typefaces
            .entry(font.face_id)
            .or_insert_with(|| {
                let source = match font.source {
                    // A match names a face the provider does not hold yet, which it opens.
                    BrokeredFontSource::None => {
                        let opened = self.open_font(font.face_id);
                        if opened.face_id != font.face_id {
                            return None;
                        }
                        opened.source
                    }
                    source => source,
                };
                match source {
                    BrokeredFontSource::None => None,
                    BrokeredFontSource::File(file) => self.load_font_file(font.face_id, file),
                    BrokeredFontSource::PlatformFont(name) => {
                        open_platform_font(&PlatformFontName(name), Some(self.identifier_of(font.face_id)))
                    }
                }
            })
            .clone()
    }

    fn load_font_file(&self, face_id: FaceId, font: BrokeredFontFile) -> Option<Arc<Typeface>> {
        let BrokeredFontFile {
            ttc_index,
            format,
            file,
        } = font;
        let data = FontData::of_file(file)?;
        load_face(&data, ttc_index, format, Some(self.identifier_of(face_id))).ok()
    }
}

impl<Server: FontServer> SystemFontProvider for SharedFontProvider<Server> {
    fn typeface(&self, family: &Utf16FlyString, style: FfiFaceStyle) -> Option<Arc<Typeface>> {
        let mut state = self.state();
        if let Some(typeface) = state.resource_fonts.typeface(family, style) {
            return Some(typeface);
        }
        if let Some(face) = self.catalog.match_style(to_utf8(family).as_bytes(), style) {
            return self.load_catalog_face(&mut state, &face);
        }
        self.load_brokered_font(&mut state, self.server.match_font(family, style))
    }

    // NB: The callback runs with the lock held.
    fn for_each_face(&self, family: &Utf16FlyString, callback: &mut dyn FnMut(FfiFaceStyle, FamilyFace)) {
        let state = self.state();
        state.resource_fonts.for_each_face(family, callback);
        for face in self.catalog.faces_of_family(to_utf8(family).as_bytes()) {
            if !matches!(state.typefaces.get(&face.face_id), Some(None)) {
                callback(face.style, FamilyFace::Listed(self.identifier_of(face.face_id)));
            }
        }
    }

    fn has_family(&self, family: &Utf16FlyString) -> bool {
        self.state().resource_fonts.has_family(family)
            || self
                .catalog
                .faces_of_family(to_utf8(family).as_bytes())
                .next()
                .is_some()
    }

    fn typeface_by_id(&self, identifier: FfiSystemFontIdentifier) -> Option<Arc<Typeface>> {
        let face_id = FaceId(identifier.face_id);
        let mut state = self.state();
        if identifier.generation != self.catalog.generation() || face_id == FaceId(0) {
            return None;
        }
        if let Some(face) = self.catalog.face_by_id(face_id) {
            return self.load_catalog_face(&mut state, &face);
        }
        let font = BrokeredFont {
            face_id,
            source: BrokeredFontSource::None,
        };
        self.load_brokered_font(&mut state, font)
    }

    fn typeface_by_local_name(&self, name: &Utf16FlyString) -> Option<Arc<Typeface>> {
        let mut state = self.state();
        self.load_brokered_font(&mut state, self.server.match_local_font(name))
    }

    fn typeface_for_code_point(&self, query: &FallbackQuery) -> Option<Arc<Typeface>> {
        let mut state = self.state();
        self.load_brokered_font(&mut state, self.server.match_font_for_code_point(query))
    }

    fn resolve_family(&self, family: &Utf16FlyString, weight: u16, slope: u8) -> Option<Utf16FlyString> {
        self.state()
            .resolved_families
            .entry((family.clone(), weight, slope))
            .or_insert_with(|| self.server.resolve_family(family, weight, slope))
            .clone()
    }
}

#[cfg(all(test, feature = "link-harfbuzz"))]
mod tests {
    use super::*;
    use crate::font_database::FontDatabase;
    use crate::system_fonts::catalog::{FontCatalogBuilder, FontFileFormat};
    use crate::system_fonts::font_files::open_file;
    use crate::system_fonts::test_support::font_path;
    use libipc_rust::wire;

    const GENERATION: u64 = 9;
    const CATALOG_FACE: FaceId = FaceId(17);
    const REGULAR: FfiFaceStyle = FfiFaceStyle {
        weight: 400,
        width: 5,
        slope: 0,
    };

    /// Answers each kind of question with one function, and keeps the questions.
    struct TestServer {
        open: fn(FaceId) -> BrokeredFont,
        find: fn(&str) -> BrokeredFont,
        questions: Arc<Mutex<Vec<String>>>,
    }

    impl TestServer {
        fn find(&self, question: String) -> BrokeredFont {
            let font = (self.find)(&question);
            self.questions.lock().unwrap().push(question);
            font
        }
    }

    impl FontServer for TestServer {
        fn open_font(&self, generation: u64, face_id: FaceId) -> BrokeredFont {
            assert_eq!(generation, GENERATION);
            self.questions.lock().unwrap().push(format!("open {}", face_id.0));
            (self.open)(face_id)
        }

        fn match_local_font(&self, name: &Utf16FlyString) -> BrokeredFont {
            self.find(format!("local {}", to_utf8(name)))
        }

        fn match_font(&self, family: &Utf16FlyString, style: FfiFaceStyle) -> BrokeredFont {
            let FfiFaceStyle { weight, width, slope } = style;
            self.find(format!("family {} {weight} {width} {slope}", to_utf8(family)))
        }

        fn match_font_for_code_point(&self, query: &FallbackQuery) -> BrokeredFont {
            self.find(format!("code point {}", query.code_point))
        }

        fn resolve_family(&self, family: &Utf16FlyString, _weight: u16, _slope: u8) -> Option<Utf16FlyString> {
            self.questions
                .lock()
                .unwrap()
                .push(format!("resolve {}", to_utf8(family)));
            None
        }
    }

    fn name(name: &str) -> Utf16FlyString {
        Utf16FlyString::from_utf8(name)
    }

    fn no_font(_: &str) -> BrokeredFont {
        BrokeredFont::default()
    }

    fn test_font(face_id: FaceId) -> BrokeredFont {
        let file = open_file(&font_path("text.ttf")).unwrap();
        BrokeredFont {
            face_id,
            source: BrokeredFontSource::File(BrokeredFontFile {
                ttc_index: 0,
                format: FontFileFormat::OpenType,
                file: wire::File(file.into()),
            }),
        }
    }

    fn platform_font(face_id: FaceId, postscript_name: &str) -> BrokeredFont {
        BrokeredFont {
            face_id,
            source: BrokeredFontSource::PlatformFont(postscript_name.to_string()),
        }
    }

    struct Fixture {
        provider: SharedFontProvider<TestServer>,
        questions: Arc<Mutex<Vec<String>>>,
    }

    impl Fixture {
        fn with_catalog(catalog: &[u8], open: fn(FaceId) -> BrokeredFont, find: fn(&str) -> BrokeredFont) -> Self {
            let (size, file) = AnonymousBuffer::create_immutable(catalog)
                .unwrap()
                .shared_memory
                .unwrap();
            Self::with_file(Some(file), size, open, find)
        }

        fn with_file(
            file: Option<SharedMemoryHandle>,
            size: u64,
            open: fn(FaceId) -> BrokeredFont,
            find: fn(&str) -> BrokeredFont,
        ) -> Self {
            let questions = Arc::new(Mutex::new(Vec::new()));
            let server = TestServer {
                open,
                find,
                questions: questions.clone(),
            };
            Self {
                provider: SharedFontProvider::new(file, size, GENERATION, server),
                questions,
            }
        }

        /// The catalog has one face, of the family "Brokered Test".
        fn new(open: fn(FaceId) -> BrokeredFont, find: fn(&str) -> BrokeredFont) -> Self {
            let mut builder = FontCatalogBuilder::new(GENERATION);
            assert!(builder.add_face(
                b"Brokered Test",
                FontCatalogFace {
                    face_id: CATALOG_FACE,
                    ttc_index: 0,
                    style: REGULAR,
                    format: FontFileFormat::OpenType,
                },
            ));
            Self::with_catalog(&builder.serialize().unwrap(), open, find)
        }

        fn take_questions(&self) -> Vec<String> {
            std::mem::take(&mut self.questions.lock().unwrap())
        }
    }

    fn identifier_of(typeface: &Typeface) -> (u64, u64) {
        let identifier = typeface.facts().system_font_identifier;
        (identifier.generation, identifier.face_id)
    }

    #[test]
    fn local_font_lookup_preserves_face_names_and_missing_results() {
        let fixture = Fixture::new(test_font, |question| match question {
            "local Lato Bold" | "local Lato-Bold" => test_font(CATALOG_FACE),
            _ => BrokeredFont::default(),
        });
        let face = |local_name| fixture.provider.typeface_by_local_name(&name(local_name));
        let full_name_face = face("Lato Bold").unwrap();
        assert!(Arc::ptr_eq(&full_name_face, &face("Lato-Bold").unwrap()));
        assert!(face("Lato").is_none());
        assert!(face("Missing").is_none());
    }

    #[test]
    fn opens_catalog_faces_lazily_and_caches_them() {
        let fixture = Fixture::new(test_font, no_font);
        assert!(fixture.take_questions().is_empty());

        let typeface = fixture.provider.typeface(&name("Brokered Test"), REGULAR).unwrap();
        assert_eq!(fixture.take_questions(), ["open 17"]);
        assert_eq!(identifier_of(&typeface), (GENERATION, 17));

        let again = fixture.provider.typeface(&name("Brokered Test"), REGULAR).unwrap();
        assert!(Arc::ptr_eq(&typeface, &again));
        assert!(fixture.take_questions().is_empty());
    }

    #[test]
    fn negatively_caches_failed_catalog_face_opens() {
        let without_source = |face_id| BrokeredFont {
            face_id,
            source: BrokeredFontSource::None,
        };
        let fixture = Fixture::new(without_source, no_font);
        for _ in 0..2 {
            assert!(fixture.provider.typeface(&name("Brokered Test"), REGULAR).is_none());
        }
        assert_eq!(fixture.take_questions(), ["open 17"]);

        // A face that does not load is not among the faces of its family.
        fixture
            .provider
            .for_each_face(&name("Brokered Test"), &mut |_, _| panic!("the face failed"));
    }

    #[test]
    fn describes_catalog_faces_without_opening_them() {
        let fixture = Fixture::new(test_font, no_font);
        assert!(fixture.provider.has_family(&name("Brokered Test")));
        assert!(fixture.provider.has_family(&name("brokered test")));
        assert!(!fixture.provider.has_family(&name("Missing")));

        let mut faces = Vec::new();
        fixture
            .provider
            .for_each_face(&name("Brokered Test"), &mut |style, face| match face {
                FamilyFace::Listed(identifier) => faces.push((style, identifier)),
                FamilyFace::Loaded(_) => panic!("the face is not loaded"),
            });
        assert!(fixture.take_questions().is_empty());
        let [(style, identifier)] = faces[..] else {
            panic!("the family has one face");
        };
        assert_eq!(style, REGULAR);
        assert_eq!((identifier.generation, identifier.face_id), (GENERATION, 17));

        assert!(fixture.provider.typeface_by_id(identifier).is_some());
        assert_eq!(fixture.take_questions(), ["open 17"]);
    }

    #[test]
    fn a_catalog_that_is_not_valid_leaves_the_matches_of_the_platform() {
        let find = |_: &str| test_font(FaceId(91));
        for fixture in [
            Fixture::with_catalog(b"not a font catalog", test_font, find),
            Fixture::with_file(None, 1, test_font, find),
            Fixture::with_file(None, 0, test_font, find),
        ] {
            let typeface = fixture.provider.typeface(&name("Platform Alias"), REGULAR).unwrap();
            assert_eq!(identifier_of(&typeface), (GENERATION, 91));
            assert_eq!(fixture.take_questions(), ["family Platform Alias 400 5 0"]);
        }
    }

    #[test]
    fn the_database_remembers_code_point_fallback_matches_and_misses() {
        let fixture = Fixture::new(test_font, |question| match question {
            "code point 65" => test_font(FaceId(94)),
            _ => BrokeredFont::default(),
        });
        let base_font = fixture
            .provider
            .typeface(&name("Brokered Test"), REGULAR)
            .unwrap()
            .font(&crate::font::FfiFontRequest::at_size(12.0));
        fixture.take_questions();

        let questions = fixture.questions.clone();
        let database = FontDatabase {
            provider: Box::new(fixture.provider),
            fallback_typefaces: Mutex::default(),
        };
        let bold = FfiFaceStyle { weight: 700, ..REGULAR };
        for _ in 0..2 {
            for (code_point, style, prefer_color_emoji) in [
                (0x41, REGULAR, false),
                (0x42, REGULAR, false),
                (0x41, bold, false),
                (0x41, REGULAR, true),
            ] {
                let typeface = database.fallback_typeface(code_point, &base_font, style, prefer_color_emoji);
                assert_eq!(typeface.is_some(), code_point == 0x41);
            }
        }
        assert_eq!(
            *questions.lock().unwrap(),
            ["code point 65", "code point 66", "code point 65", "code point 65"]
        );
    }

    fn query_for(code_point: u32) -> FallbackQuery {
        FallbackQuery {
            code_point,
            base_family: Utf16FlyString::default(),
            style: REGULAR,
            prefer_color_emoji: false,
        }
    }

    #[test]
    fn opens_platform_fonts_by_name_in_process() {
        let fixture = Fixture::new(test_font, |_| platform_font(FaceId(96), "Lato-Bold"));
        let typeface = fixture.provider.typeface_for_code_point(&query_for(0x41)).unwrap();
        assert_eq!(identifier_of(&typeface), (GENERATION, 96));

        // The by-id lookup that a compositor makes for this face must find the local match without another question.
        let identifier = typeface.facts().system_font_identifier;
        assert!(Arc::ptr_eq(
            &typeface,
            &fixture.provider.typeface_by_id(identifier).unwrap()
        ));
        assert_eq!(fixture.take_questions(), ["code point 65"]);
    }

    #[test]
    fn negatively_caches_platform_fonts_that_do_not_open() {
        let fixture = Fixture::new(test_font, |_| platform_font(FaceId(97), "Ladybird-NoSuchFont"));
        for _ in 0..2 {
            assert!(fixture.provider.typeface_for_code_point(&query_for(0x41)).is_none());
        }
        assert_eq!(fixture.take_questions(), ["code point 65", "code point 65"]);
    }

    #[test]
    fn remembers_that_a_family_does_not_resolve() {
        let fixture = Fixture::new(test_font, no_font);
        for _ in 0..2 {
            assert!(fixture.provider.resolve_family(&name("cursive"), 400, 0).is_none());
        }
        assert_eq!(fixture.take_questions(), ["resolve cursive"]);
    }
}
