/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The `@font-face` table of a document and what its `@font-feature-values` and `@font-palette-values` rules declare,
//! as font resolution reads them.

use super::HashMap;
use super::font_cascade::set_variation_axes;
use super::tree::TreeScopeID;
use crate::css::css_string::CssString;
use crate::css::custom_properties::Utf16SliceExt;
use crate::css::ffi_support::{OwnedBox, ascii_lowercase};
use crate::css::font_feature_values::{
    FontFeatureValuesData, FontFeatureValuesRuleKind, font_feature_settings, font_variation_axes,
};
use crate::css::font_palette_values::DeclaredFontPaletteValues;
use crate::css::style_value::StyleValueData;
use libgfx_rust::face_font::{RenderingTypeface, RequestedPalette};
use libgfx_rust::font::{FfiFontMetricsOverrides, FfiShapeFeature, FfiVariationAxis, PendingFontState, UnicodeRange};
use libgfx_rust::typeface::Typeface;
use std::ffi::c_void;
use std::sync::Arc;

/// The typeface that a `Web::CSS::FontFaceState` renders with, for the cascades that the face is pending in.
pub struct FontFaceRenderingTypeface(RenderingTypeface);

/// A face of the live table: what the font computer knows of a `Web::CSS::FontFaceState`.
#[repr(C)]
pub struct FfiFontFace<'a> {
    /// The key the font computer files the face under. The faces of a key follow each other.
    pub family: &'a ak::Utf16FlyString,
    pub weight_min: i32,
    pub weight_max: i32,
    pub slope: i32,
    pub width: i32,

    pub id: u64,
    /// The loaded `Gfx::Typeface`, or null while the face is pending.
    pub typeface: *const c_void,
    pub rendering_typeface: &'a FontFaceRenderingTypeface,
    /// A `Gfx::PendingFontState`.
    pub rendering_state: u8,
    /// The computed values of the descriptors, each null for one that is not set.
    pub unicode_range: *const StyleValueData,
    pub feature_settings: *const StyleValueData,
    pub variation_settings: *const StyleValueData,
    pub size_adjust: f64,
    /// The ascent-override, descent-override and line-gap-override descriptors, each NaN for normal.
    pub ascent_override: f32,
    pub descent_override: f32,
    pub line_gap_override: f32,
    pub has_urls: bool,
    pub is_unusable: bool,
    pub weight_descriptor_is_auto: bool,
    /// Whether the font-width descriptor has a range, which these are, rather than auto.
    pub has_width_descriptor: bool,
    pub width_descriptor_min: f32,
    pub width_descriptor_max: f32,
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
    fn new(face: &FfiFontFace) -> Self {
        // SAFETY: The host passes null or live style values.
        let value = |value: *const StyleValueData| unsafe { value.as_ref() };
        let unicode_ranges = match value(face.unicode_range) {
            Some(StyleValueData::ValueList { values, .. }) => values.as_slice(),
            _ => &[],
        };
        let mut feature_settings: Vec<FfiShapeFeature> = Vec::new();
        for (tag, value) in font_feature_settings(value(face.feature_settings)) {
            // https://drafts.csswg.org/css-fonts-4/#font-feature-settings-prop
            // If the same feature tag appears more than once, the value associated with the last appearance supersedes
            // any previous value for that axis.
            feature_settings.retain(|feature| feature.tag != tag);
            feature_settings.push(FfiShapeFeature {
                tag,
                value,
                ..Default::default()
            });
        }
        let mut variation_settings = Vec::new();
        set_variation_axes(
            &mut variation_settings,
            font_variation_axes(value(face.variation_settings)),
        );
        Self {
            id: face.id,
            // SAFETY: The host passes null or a live typeface.
            typeface: unsafe { Typeface::retain(face.typeface) },
            rendering_typeface: face.rendering_typeface.0.clone(),
            rendering_state: PendingFontState::from_raw(face.rendering_state).expect("the host passes a known state"),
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
            size_adjust: face.size_adjust,
            metrics_overrides: FfiFontMetricsOverrides {
                ascent: face.ascent_override,
                descent: face.descent_override,
                line_gap: face.line_gap_override,
            },
            feature_settings,
            variation_settings,
            has_urls: face.has_urls,
            is_unusable: face.is_unusable,
            weight_descriptor_is_auto: face.weight_descriptor_is_auto,
            width_descriptor: face
                .has_width_descriptor
                .then_some((face.width_descriptor_min, face.width_descriptor_max)),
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
pub(super) struct FontFaceGroup {
    pub weight_min: i32,
    pub weight_max: i32,
    pub slope: i32,
    pub width: i32,
    /// In reverse order of definition.
    pub faces: Vec<FontFace>,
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
    pub(super) fn new(generation: u64, faces: &[FfiFontFace], feature_values: Arc<FontFeatureValuesByScope>) -> Self {
        let mut families: HashMap<Box<[u16]>, Vec<FontFaceGroup>> = HashMap::default();
        for face in faces {
            let groups = families.entry(lowercase(&face.family.to_utf16())).or_default();
            let key = (face.weight_min, face.weight_max, face.slope, face.width);
            if groups.last().map(FontFaceGroup::key) != Some(key) {
                let (weight_min, weight_max, slope, width) = key;
                groups.push(FontFaceGroup {
                    weight_min,
                    weight_max,
                    slope,
                    width,
                    faces: Vec::new(),
                });
            }
            groups
                .last_mut()
                .expect("the group of the face is in the list")
                .faces
                .push(FontFace::new(face));
        }
        Self {
            generation,
            families,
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

impl FontFaceGroup {
    fn key(&self) -> (i32, i32, i32, i32) {
        (self.weight_min, self.weight_max, self.slope, self.width)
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

fn lowercase(family: &[u16]) -> Box<[u16]> {
    family.iter().copied().map(ascii_lowercase).collect()
}

#[unsafe(no_mangle)]
pub extern "C" fn font_face_rendering_typeface_create() -> *mut FontFaceRenderingTypeface {
    Box::into_raw(Box::new(FontFaceRenderingTypeface(RenderingTypeface::default())))
}

/// # Safety
/// `typeface` must be null or a live `Gfx::Typeface`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn font_face_rendering_typeface_set(
    rendering_typeface: &FontFaceRenderingTypeface,
    typeface: *const c_void,
) {
    // SAFETY: Guaranteed by the caller.
    rendering_typeface.0.set(unsafe { Typeface::retain(typeface) });
}

#[unsafe(no_mangle)]
pub extern "C" fn font_face_rendering_typeface_destroy(rendering_typeface: OwnedBox<FontFaceRenderingTypeface>) {
    drop(rendering_typeface);
}
