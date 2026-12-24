/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The `@font-face` table of a document and what its `@font-feature-values` and `@font-palette-values` rules declare,
//! as font resolution reads them.

use super::HashMap;
use super::font_cascade::set_variation_axes;
use super::font_face_descriptors::{FontFaceKey, FontFaceValues};
use super::tree::TreeScopeID;
use crate::css::css_string::CssString;
use crate::css::custom_properties::Utf16SliceExt;
use crate::css::ffi_support::ascii_lowercase;
use crate::css::font_feature_values::{
    FontFeatureValuesData, FontFeatureValuesRuleKind, LINEAR_FEATURES, font_feature_settings, font_variation_axes,
};
use crate::css::font_palette_values::DeclaredFontPaletteValues;
use crate::css::style_value::StyleValueData;
use libgfx_rust::face_font::{RenderingTypeface, RequestedPalette};
use libgfx_rust::font::{FfiFontMetricsOverrides, FfiShapeFeature, FfiVariationAxis, PendingFontState, UnicodeRange};
use libgfx_rust::typeface::Typeface;
use std::sync::Arc;

/// A face that a font computer publishes.
pub struct PublishedFontFace<'a> {
    /// The number the document knows the face by, for a resolution that wants it loaded.
    pub id: u64,
    pub values: &'a FontFaceValues,
    /// The loaded typeface, or none while the face is pending.
    pub typeface: Option<Arc<Typeface>>,
    pub rendering_typeface: &'a RenderingTypeface,
    pub rendering_state: PendingFontState,
    pub has_urls: bool,
    /// Its font-display period failed or its load errored, so it contributes nothing.
    pub is_unusable: bool,
}

/// The faces that a font computer publishes, by the family name in ASCII lowercase.
#[derive(Default)]
pub struct FontFaceTable(HashMap<Box<[u16]>, Vec<FontFaceGroup>>);

impl FontFaceTable {
    /// Adds a group for the faces that a key files, after those of the other keys of its family.
    pub fn add_group(&mut self, key: &FontFaceKey) -> &mut FontFaceGroup {
        self.0.entry(key.family.clone()).or_default().push_mut(FontFaceGroup {
            weight_min: key.weight.0,
            weight_max: key.weight.1,
            slope: key.slope,
            width: key.width,
            faces: Vec::new(),
        })
    }
}

pub(super) struct FontFace {
    /// The number the document knows the face by, for a resolution that wants it loaded.
    pub id: u64,
    /// The loaded typeface, or none while the face is pending.
    pub typeface: Option<Arc<Typeface>>,
    /// What a cascade with the face pending renders with once the face has loaded.
    pub rendering_typeface: RenderingTypeface,
    /// Where a pending face is on its font-display timeline, which a frozen cascade records.
    pub rendering_state: PendingFontState,
    pub unicode_ranges: Vec<UnicodeRange>,
    pub size_adjust: f64,
    pub metrics_overrides: FfiFontMetricsOverrides,
    pub feature_settings: Vec<FfiShapeFeature>,
    /// Sorted by tag.
    pub variation_settings: Vec<FfiVariationAxis>,
    pub has_urls: bool,
    /// Its font-display period failed or its load errored, so it contributes nothing.
    pub is_unusable: bool,
    /// Its font-weight descriptor is auto, so the weights it renders with are those of its font file.
    pub weight_descriptor_is_auto: bool,
    /// The widths of its font-width descriptor, unless that's auto.
    pub width_descriptor: Option<(f32, f32)>,
}

impl FontFace {
    fn new(face: &PublishedFontFace<'_>) -> Self {
        let values = face.values;
        let unicode_ranges = match values.unicode_range.optional_data() {
            Some(StyleValueData::ValueList { values, .. }) => values.as_slice(),
            _ => &[],
        };
        let mut feature_settings: Vec<FfiShapeFeature> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (tag, value) in font_feature_settings(values.feature_settings.optional_data()).rev() {
            // https://drafts.csswg.org/css-fonts-4/#font-feature-settings-prop
            // If the same feature tag appears more than once, the value associated with the last appearance supersedes
            // any previous value for that axis.
            if feature_settings.len() < LINEAR_FEATURES {
                if feature_settings.iter().any(|feature| feature.tag == tag) {
                    continue;
                }
            } else {
                if seen.is_empty() {
                    seen.extend(feature_settings.iter().map(|feature| feature.tag));
                }
                if !seen.insert(tag) {
                    continue;
                }
            }
            feature_settings.push(FfiShapeFeature {
                tag,
                value,
                ..Default::default()
            });
        }
        feature_settings.reverse();
        let mut variation_settings = Vec::new();
        set_variation_axes(
            &mut variation_settings,
            font_variation_axes(values.variation_settings.optional_data()),
        );
        Self {
            id: face.id,
            typeface: face.typeface.clone(),
            rendering_typeface: face.rendering_typeface.clone(),
            rendering_state: face.rendering_state,
            unicode_ranges: unicode_ranges
                .iter()
                .filter_map(|range| match *range.data() {
                    StyleValueData::UnicodeRange {
                        min_code_point,
                        max_code_point,
                    } => Some(UnicodeRange {
                        first: min_code_point,
                        last: max_code_point,
                    }),
                    _ => None,
                })
                .collect(),
            size_adjust: values.size_adjust,
            metrics_overrides: values.metrics_overrides,
            feature_settings,
            variation_settings,
            has_urls: face.has_urls,
            is_unusable: face.is_unusable,
            weight_descriptor_is_auto: values.weight_descriptor_is_auto,
            width_descriptor: values.width_descriptor,
        }
    }

    pub(super) fn has_non_default_unicode_range(&self) -> bool {
        self.unicode_ranges
            != [UnicodeRange {
                first: 0,
                last: 0x10FFFF,
            }]
    }
}

/// The faces of a family that have one weight range, slope and width: a composite face.
pub struct FontFaceGroup {
    pub(super) weight_min: i32,
    pub(super) weight_max: i32,
    pub(super) slope: i32,
    pub(super) width: i32,
    /// In reverse order of definition.
    pub(super) faces: Vec<FontFace>,
}

impl FontFaceGroup {
    /// Adds a face, which was defined before those that the group has.
    pub fn add(&mut self, face: &PublishedFontFace<'_>) {
        self.faces.push(FontFace::new(face));
    }
}

/// What the rules of a tree scope declare for some families, in the order of the rules.
pub(super) enum FontFeatureValuesDeclaration {
    FeatureValues(Arc<FontFeatureValuesData>),
    Palette(DeclaredFontPaletteValues),
}

impl FontFeatureValuesDeclaration {
    pub(super) fn families(&self) -> &[CssString] {
        match self {
            Self::FeatureValues(values) => &values.families,
            Self::Palette(palette) => &palette.families,
        }
    }
}

#[derive(Default)]
pub(super) struct FontFeatureValuesScope {
    /// The tree scopes around this one, from the one its host is in outwards, whether they declare any or not.
    pub enclosing: Box<[TreeScopeID]>,
    pub declarations: Vec<FontFeatureValuesDeclaration>,
}

pub(super) type FontFeatureValuesByScope = HashMap<TreeScopeID, FontFeatureValuesScope>;

/// The document's `@font-face` table at one font environment generation: what font matching reads of each face, and
/// nothing that could reach the face itself. Immutable once built, so resolving a font from it cannot start a load or
/// observe a face changing underneath it.
#[derive(Default)]
pub(super) struct FontFaceSnapshot {
    generation: u64,
    /// By the family name in ASCII lowercase, the groups of each in the order the live table iterates them, which is the
    /// order font matching meets them in.
    families: HashMap<Box<[u16]>, Vec<FontFaceGroup>>,
    /// What the document's tree scope declares, and each shadow tree scope that declares any itself.
    feature_values: Arc<FontFeatureValuesByScope>,
}

/// What the rules that an element sees declare for a family.
#[derive(Clone, Copy)]
pub(super) struct FamilyFeatureValues<'a> {
    snapshot: &'a FontFaceSnapshot,
    scope: TreeScopeID,
    family: &'a [u16],
}

impl FontFaceSnapshot {
    pub(super) fn new(generation: u64, faces: FontFaceTable, feature_values: Arc<FontFeatureValuesByScope>) -> Self {
        Self {
            generation,
            families: faces.0,
            feature_values,
        }
    }

    pub(super) fn generation(&self) -> u64 {
        self.generation
    }

    pub(super) fn groups_of_family(&self, family: &[u16]) -> &[FontFaceGroup] {
        if self.families.is_empty() {
            return &[];
        }
        self.families.get(&lowercase(family)).map_or(&[], Vec::as_slice)
    }

    /// The `@font-feature-values` an element of a tree scope that declares some, or of the document's, sees for a family,
    /// which font-variant-alternates names its features through. They change the generation as faces do.
    pub(super) fn feature_values<'a>(&'a self, scope: TreeScopeID, family: &'a [u16]) -> FamilyFeatureValues<'a> {
        FamilyFeatureValues {
            snapshot: self,
            scope,
            family,
        }
    }

    /// The shadow tree scopes that declare `@font-feature-values` of their own.
    pub(super) fn feature_values_shadow_scopes(&self) -> Box<[TreeScopeID]> {
        self.feature_values
            .keys()
            .copied()
            .filter(|&scope| scope != TreeScopeID::DOCUMENT)
            .collect()
    }
}

impl<'a> FamilyFeatureValues<'a> {
    /// The declarations for the family that the scope sees, the one that takes precedence first.
    fn declarations(self) -> impl Iterator<Item = &'a FontFeatureValuesDeclaration> {
        // https://drafts.csswg.org/css-scoping/#shadow-names
        // Feature value names are global tree-scoped names: a shadow tree sees the names of the tree its host is in,
        // and its own declarations take precedence over them.
        let scopes = &self.snapshot.feature_values;
        // https://drafts.csswg.org/css-fonts/#font-feature-values-syntax
        // For each <family-name> in the @font-feature-values prelude, each font feature value declaration defines a
        // mapping between a (family name, feature block name, declaration name) tuple and the list of one or more
        // integers from the declaration's value. If the same tuple appears more than once in a document (such as if a
        // single block), the last-defined one is used.
        // FIXME: We only account for Author stylesheets here, we should also account for UserAgent and User
        let own = scopes.get(&self.scope);
        own.into_iter()
            .chain(
                own.into_iter()
                    .flat_map(|scope| scope.enclosing.iter().filter_map(|scope| scopes.get(scope))),
            )
            .flat_map(|scope| scope.declarations.iter().rev())
            .filter(move |declaration| {
                declaration
                    .families()
                    .iter()
                    .any(|family| family.units().eq_ignore_ascii_case_utf16(self.family))
            })
    }

    pub(super) fn feature(self, kind: FontFeatureValuesRuleKind, name: &[u16]) -> Option<&'a [u32]> {
        // NB: We don't include historical-forms since it can't be referenced - it seems like it's inclusion in the syntax
        //     for @font-feature-values was a mistake and isn't supported by Chrome or Firefox. See
        //     https://github.com/w3c/csswg-drafts/issues/9926#issuecomment-2017241274
        self.declarations().find_map(|declaration| match declaration {
            FontFeatureValuesDeclaration::FeatureValues(values) => values.get(kind, name),
            FontFeatureValuesDeclaration::Palette(_) => None,
        })
    }

    /// https://drafts.csswg.org/css-fonts-4/#font-palette-values
    /// NB: A later rule of the same name replaces an earlier one, and a rule without a font-family descriptor applies to
    ///     no font.
    pub(super) fn palette(self, name: &[u16]) -> Option<&'a RequestedPalette> {
        self.declarations().find_map(|declaration| match declaration {
            FontFeatureValuesDeclaration::Palette(palette) if palette.name.units() == name => Some(&palette.palette),
            _ => None,
        })
    }
}

pub(super) fn lowercase(family: &[u16]) -> Box<[u16]> {
    family.iter().copied().map(ascii_lowercase).collect()
}
