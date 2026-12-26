/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Answers from the font files that this process loads itself.

use super::font_files::{for_each_font_file_in_uri, installed_font_paths};
use super::matcher::PlatformFontName;
use super::{folded_units, matcher};
use crate::face::FfiFaceStyle;
use crate::font_database::{FallbackQuery, FamilyFace, SystemFontProvider};
use crate::typeface::{FfiSystemFontIdentifier, SystemUiFontKind, Typeface};
use ak::Utf16FlyString;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// A family name, whose ASCII letters match in either case.
struct FamilyName(Utf16FlyString);

impl PartialEq for FamilyName {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0 || folded_units(&self.0).eq(folded_units(&other.0))
    }
}

impl Eq for FamilyName {}

impl Hash for FamilyName {
    fn hash<H: Hasher>(&self, state: &mut H) {
        folded_units(&self.0).for_each(|unit| state.write_u16(unit));
    }
}

/// Nothing changes the typefaces once the provider answers.
#[derive(Default)]
pub(super) struct PathFontProvider {
    typefaces_by_family: HashMap<FamilyName, Vec<Arc<Typeface>>>,
    loaded_paths: HashSet<Vec<u8>>,
}

impl PathFontProvider {
    /// The fonts at a `file://` or `resource://` URI.
    pub(super) fn from_uri(uri: &[u8]) -> Self {
        let mut provider = Self::default();
        provider.load_all_fonts_from_uri(uri);
        provider
    }

    /// Anything we can find in the system's font directories.
    pub(super) fn from_installed_fonts() -> Self {
        let mut provider = Self::default();
        for path in installed_font_paths() {
            provider.load_all_fonts_from_uri(&[b"file://", &path[..]].concat());
        }
        provider
    }

    fn load_all_fonts_from_uri(&mut self, uri: &[u8]) {
        for_each_font_file_in_uri(uri, &mut self.loaded_paths, |_, faces| {
            for (_, typeface) in faces {
                let family = self
                    .typefaces_by_family
                    .entry(FamilyName(typeface.facts().family.clone()))
                    .or_default();
                // A face of text goes ahead of the faces of symbol fonts in its family, so that it's the one found for
                // its weight, width and slope.
                let first_symbol_font = family.iter().position(|typeface| typeface.facts().is_symbol_font);
                let index = first_symbol_font
                    .filter(|_| !typeface.facts().is_symbol_font)
                    .unwrap_or(family.len());
                family.insert(index, typeface);
            }
        });
    }

    pub(super) fn typefaces_of_family(&self, family: &Utf16FlyString) -> &[Arc<Typeface>] {
        self.typefaces_by_family
            .get(&FamilyName(family.clone()))
            .map_or(&[], Vec::as_slice)
    }
}

impl SystemFontProvider for PathFontProvider {
    fn typeface(&self, family: &Utf16FlyString, style: FfiFaceStyle) -> Option<Arc<Typeface>> {
        self.typefaces_of_family(family)
            .iter()
            .find(|typeface| typeface.facts().style == style)
            .cloned()
    }

    fn faces_of_family(&self, family: &Utf16FlyString) -> Vec<(FfiFaceStyle, FamilyFace)> {
        self.typefaces_of_family(family)
            .iter()
            .map(|typeface| (typeface.facts().style, FamilyFace::Loaded(typeface.clone())))
            .collect()
    }

    fn has_family(&self, family: &Utf16FlyString) -> bool {
        !self.typefaces_of_family(family).is_empty()
    }

    fn typeface_by_id(&self, _identifier: FfiSystemFontIdentifier) -> Option<Arc<Typeface>> {
        None
    }

    fn typeface_by_local_name(&self, _name: &Utf16FlyString) -> Option<Arc<Typeface>> {
        None
    }

    fn typeface_for_code_point(&self, query: &FallbackQuery) -> Option<Arc<Typeface>> {
        matcher::load(matcher::match_code_point(
            query.code_point,
            &query.base_family,
            query.style,
            query.prefer_color_emoji,
        )?)
    }

    fn resolve_family(&self, family: &Utf16FlyString, weight: u16, slope: u8) -> Option<Utf16FlyString> {
        matcher::resolve_family(family, weight, slope)
    }

    fn system_ui_typeface(&self, kind: SystemUiFontKind, style: FfiFaceStyle) -> Option<Arc<Typeface>> {
        matcher::system_ui_typeface(kind, style)
    }

    fn open_platform_font(&self, postscript_name: &str) -> Option<Arc<Typeface>> {
        matcher::open_platform_font(&PlatformFontName(postscript_name.to_string()), None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system_fonts::test_support::font_directory;

    #[test]
    fn finds_a_symbol_face_last() {
        // The first face of the collection has a symbol cmap subtable, and the second doesn't. Both are of one family,
        // at the same weight, width and slope.
        let provider = PathFontProvider::from_uri(&[b"file://", &font_directory()[..]].concat());
        let family = Utf16FlyString::from_utf8("Symbol Face Test");
        let style = FfiFaceStyle {
            weight: 400,
            width: 5,
            slope: 0,
        };
        assert_eq!(provider.typeface(&family, style).unwrap().facts().ttc_index, 1);

        let faces = provider.faces_of_family(&family);
        let indices = faces.iter().map(|(_, face)| match face {
            FamilyFace::Loaded(typeface) => typeface.facts().ttc_index,
            FamilyFace::Listed(_) => panic!("the provider loads every face"),
        });
        assert_eq!(indices.collect::<Vec<_>>(), [1, 0]);

        assert!(provider.has_family(&Utf16FlyString::from_utf8("symbol face TEST")));
        assert!(!provider.has_family(&Utf16FlyString::from_utf8("Symbol Face")));
    }
}
