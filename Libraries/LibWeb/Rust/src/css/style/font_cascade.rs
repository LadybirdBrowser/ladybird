/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The fonts that a request selects, from the `@font-face` table of a document and the installed fonts of the process
//! alone. It starts no load: a web face it selects waits in the cascade until a rendered code point or a font-relative
//! length wants it.

use super::bridge::{
    FONT_SYNTHESIS_NO_SMALL_CAPS, FONT_SYNTHESIS_NO_WEIGHT, FONT_SYNTHESIS_STYLE_OBLIQUE_ONLY,
    FONT_SYNTHESIS_STYLE_SHIFT, FontResolutionFeatureInput, FontResolutionRequest, FontSizeAdjustKind,
    GenericFontLanguage,
};
use super::font_face_snapshot::{FamilyFeatureValues, FontFace, FontFaceGroup, FontFaceSnapshot};
use super::font_resolution::FontRequest;
use super::tree::TreeScopeID;
use crate::css::css_enums::{
    font_size_adjust_metric, generic_font_family, keyword, keyword_from_ascii_case_insensitive,
    keyword_to_generic_font_family,
};
use crate::css::custom_properties::Utf16SliceExt;
use crate::css::font_feature_values::{FeatureIndices, ShapeFeatures, font_shape_features, font_variation_axes};
use crate::css::font_matching::{FontMatchingCandidate, font_matching_order};
use crate::css::style_value::StyleValueData;
use crate::platform::font_plugin::FontPlugin;
use ak::Utf16FlyString;
use libcompositing_rust::css_pixels::CssPixels;
use libgfx_rust::face::FfiFaceStyle;
use libgfx_rust::face_font::{BasePalette, FaceFontRequest, RequestedPalette};
use libgfx_rust::font::{
    FamilyKind, FfiFontMetricsOverrides, FfiShapeFeature, FfiVariationAxis, FontCascadeListBuilder, FontHandle,
    FrozenFontList, SystemFallbackStyle,
};
use libgfx_rust::font_database::{FamilyFace, FontDatabase};
use libgfx_rust::typeface::{FontSynthesisRequest, Typeface};
use std::sync::Arc;

const NO_METRICS_OVERRIDES: FfiFontMetricsOverrides = FfiFontMetricsOverrides {
    ascent: f32::NAN,
    descent: f32::NAN,
    line_gap: f32::NAN,
};

/// Maps a font-width Percentage to the nearest standard Gfx::FontWidth bucket.
fn font_width_bucket_from_percentage(percentage: f64) -> u16 {
    const BUCKETS: [(f64, u16); 9] = [
        (50.0, 1),
        (62.5, 2),
        (75.0, 3),
        (87.5, 4),
        (100.0, 5),
        (112.5, 6),
        (125.0, 7),
        (150.0, 8),
        (200.0, 9),
    ];
    let distance = |bucket: &(f64, u16)| (percentage - bucket.0).abs();
    // NB: Of two buckets as near, this takes the narrower one.
    BUCKETS[1..]
        .iter()
        .fold(&BUCKETS[0], |best, bucket| {
            if distance(bucket) < distance(best) {
                bucket
            } else {
                best
            }
        })
        .1
}

/// Sets an axis of a list that is sorted by tag.
pub(super) fn set_variation_axis(axes: &mut Vec<FfiVariationAxis>, tag: [u8; 4], value: f32) {
    match axes.binary_search_by_key(&tag, |axis| axis.tag) {
        Ok(index) => axes[index].value = value,
        Err(index) => axes.insert(index, FfiVariationAxis { tag, value }),
    }
}

/// Sets axes of a list that is sorted by tag, in their order, so the last value of an axis stays.
pub(super) fn set_variation_axes(
    axes: &mut Vec<FfiVariationAxis>,
    axes_to_set: impl IntoIterator<Item = FfiVariationAxis>,
) {
    // NB: One sort of all of them keeps a long list from taking time that grows with the square of its length.
    axes.extend(axes_to_set);
    axes.sort_by_key(|axis| axis.tag);
    axes.dedup_by(|later, earlier| {
        let same_axis = later.tag == earlier.tag;
        if same_axis {
            earlier.value = later.value;
        }
        same_axis
    });
}

fn variation_axis(axes: &[FfiVariationAxis], tag: &[u8; 4]) -> Option<f32> {
    let index = axes.binary_search_by_key(tag, |axis| axis.tag).ok()?;
    Some(axes[index].value)
}

/// A family of the `font-family` list of a request.
enum RequestedFamily {
    /// A `generic_font_family` value.
    Generic(u8),
    Named(Utf16FlyString),
}

/// The units of the name of a family, unless it is a generic one.
fn family_name(family: &StyleValueData) -> Option<&[u16]> {
    match family {
        StyleValueData::CustomIdent { custom_ident } => Some(custom_ident.units()),
        StyleValueData::String { string, .. } => Some(string.units()),
        _ => None,
    }
}

impl RequestedFamily {
    fn new(family: &StyleValueData) -> Self {
        if let StyleValueData::Keyword { keyword } = family {
            return Self::Generic(keyword_to_generic_font_family(*keyword).expect("a family keyword is a generic one"));
        }
        Self::Named(Utf16FlyString::from_utf16(
            family_name(family).expect("a family is a keyword or a name"),
        ))
    }
}

/// Whether the `font-family` list of a request names any of some families.
pub(super) fn names_any_family(request: &FontRequest, families: &[Utf16FlyString]) -> bool {
    request
        .families()
        .iter()
        .filter_map(|family| family_name(family.data()))
        .any(|name| {
            families
                .iter()
                .any(|family| family.to_utf16().eq_ignore_ascii_case_utf16(name))
        })
}

/// The fonts that a generic family names in a language that has fonts of its own, the preferred one first.
#[cfg(target_os = "macos")]
fn generic_fonts_of_language(family: u8, language: GenericFontLanguage) -> &'static [&'static str] {
    use GenericFontLanguage::*;
    match (language, family) {
        (SimplifiedChinese, generic_font_family::SERIF) => &["Songti SC"],
        (SimplifiedChinese, generic_font_family::SANS_SERIF) => &["PingFang SC"],
        (TraditionalChinese, generic_font_family::SERIF) => &["Songti TC"],
        (TraditionalChinese, generic_font_family::SANS_SERIF) => &["PingFang TC"],
        (Japanese, generic_font_family::SERIF) => &["Hiragino Mincho ProN"],
        (Japanese, generic_font_family::SANS_SERIF) => &["Hiragino Sans"],
        (Korean, generic_font_family::SERIF) => &["AppleMyungjo"],
        (Korean, generic_font_family::SANS_SERIF) => &["Apple SD Gothic Neo"],
        _ => &[],
    }
}

/// The fonts that a generic family names in a language that has fonts of its own, the preferred one first.
// NB: Windows installs most of these only for users of the language, so each list ends with the one it always has.
#[cfg(windows)]
fn generic_fonts_of_language(family: u8, language: GenericFontLanguage) -> &'static [&'static str] {
    use GenericFontLanguage::*;
    match (language, family) {
        (SimplifiedChinese, generic_font_family::SERIF) => &["Noto Serif SC", "SimSun", "Microsoft YaHei"],
        (SimplifiedChinese, generic_font_family::SANS_SERIF) => &["Noto Sans SC", "Microsoft YaHei"],
        (SimplifiedChinese, generic_font_family::MONOSPACE) => &["NSimSun", "Microsoft YaHei"],
        (TraditionalChinese, generic_font_family::SERIF) => &["Noto Serif TC", "PMingLiU", "Microsoft JhengHei"],
        (TraditionalChinese, generic_font_family::SANS_SERIF) => &["Noto Sans TC", "Microsoft JhengHei"],
        (TraditionalChinese, generic_font_family::MONOSPACE) => &["MingLiU", "Microsoft JhengHei"],
        (Japanese, generic_font_family::SERIF) => &["Noto Serif JP", "Yu Mincho", "MS PMincho", "Yu Gothic"],
        (Japanese, generic_font_family::SANS_SERIF) => &["Noto Sans JP", "Meiryo", "Yu Gothic"],
        (Japanese, generic_font_family::MONOSPACE) => &["BIZ UDGothic", "MS Gothic"],
        (Korean, generic_font_family::SERIF) => &["Noto Serif KR", "Batang", "Malgun Gothic"],
        (Korean, generic_font_family::SANS_SERIF) => &["Noto Sans KR", "Malgun Gothic"],
        (Korean, generic_font_family::MONOSPACE) => &["GulimChe", "Malgun Gothic"],
        _ => &[],
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn generic_fonts_of_language(_family: u8, _language: GenericFontLanguage) -> &'static [&'static str] {
    &[]
}

#[cfg(target_os = "macos")]
mod macos {
    use super::*;
    use libgfx_rust::typeface::SystemUiFontKind;

    pub(super) fn system_ui_font_kind(family: &[u16]) -> Option<SystemUiFontKind> {
        let is = |name: &str| ak::Utf16View::Utf16(family).code_units().eq(name.encode_utf16());
        if [
            "-apple-system",
            "-apple-system-font",
            "-webkit-system-font",
            "system-ui",
            "ui-sans-serif",
        ]
        .into_iter()
        .any(is)
        {
            return Some(SystemUiFontKind::System);
        }
        [
            ("ui-serif", SystemUiFontKind::Serif),
            ("ui-monospace", SystemUiFontKind::Monospace),
            ("ui-rounded", SystemUiFontKind::Rounded),
        ]
        .into_iter()
        .find_map(|(name, kind)| is(name).then_some(kind))
    }

    pub(super) fn system_ui_typeface(kind: SystemUiFontKind, style: FfiFaceStyle) -> Option<Arc<Typeface>> {
        FontDatabase::of_process().provider.system_ui_typeface(kind, style)
    }
}

/// Whether a generic family of a request, in its language, names a family whose `@font-feature-values` the request
/// reads.
pub(super) fn generic_font_uses_feature_values_for_family(request: &FontRequest, family: &Utf16FlyString) -> bool {
    let language = request.ffi().generic_font_language;
    if language == GenericFontLanguage::Default || FontPlugin::the().is_layout_test_mode() {
        return false;
    }
    if request
        .feature_value(FontResolutionFeatureInput::FontVariantAlternates)
        .is_none()
        && request.feature_value(FontResolutionFeatureInput::FontPalette).is_none()
    {
        return false;
    }
    request.families().iter().any(|requested| {
        let StyleValueData::Keyword { keyword } = requested.data() else {
            return false;
        };
        keyword_to_generic_font_family(*keyword).is_some_and(|generic| {
            generic_fonts_of_language(generic, language)
                .iter()
                .any(|name| family.to_utf16().eq_ignore_ascii_case(name))
        })
    })
}

/// The size that lookups select fonts at, which font-size-adjust can change for each family, with the variations that a
/// request asks for at that size.
struct SelectedSize {
    points: f32,
    automatic_optical_size: bool,
    /// The axes that the font-variation-settings property sets, which no @font-face descriptor changes, sorted.
    axes_set_by_property: Vec<[u8; 4]>,
    /// Sorted by tag.
    variations: Vec<FfiVariationAxis>,
}

impl SelectedSize {
    fn property_sets(&self, tag: &[u8; 4]) -> bool {
        self.axes_set_by_property.binary_search(tag).is_ok()
    }
}

/// The OpenType features a request asks for, with the palette that it draws color fonts with.
struct RequestedShapeFeatures {
    shape: ShapeFeatures,
    palette: RequestedPalette,
}

/// Whether a family name can name the document's own @font-face faces, or only the platform's fonts.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FontFamilySource {
    AuthorAndSystem,
    SystemOnly,
}

/// A face of the family being matched.
enum MatchingFont<'a> {
    Author(&'a FontFaceGroup),
    Installed(FamilyFace),
}

struct Resolver<'a> {
    snapshot: &'a FontFaceSnapshot,
    request: &'a FontRequest,
    scalars: FontResolutionRequest,
    font_size: f32,
    weight: i32,
    width: u16,
    synthesis: FontSynthesisRequest,
}

/// https://drafts.csswg.org/css-fonts-4/#feature-variation-precedence
fn shape_features_for_face(face: &FontFace, requested: &ShapeFeatures) -> Vec<FfiShapeFeature> {
    // 7. If the font is defined via an @font-face rule, the font features implied by the font-feature-settings
    //    descriptor in the @font-face rule are applied.
    // NB: Only the features enabled by default come before this step, so the features of later steps keep their values.
    let mut features = requested.features.clone();
    let mut indices = FeatureIndices::default();
    for setting in &face.feature_settings {
        match indices.find_or_append(&features, setting.tag) {
            None => features.push(*setting),
            Some(index) => {
                if requested.set_by_default.get(index) == Some(&true) {
                    features[index].value = setting.value;
                }
            }
        }
    }
    features
}

/// https://drafts.csswg.org/css-fonts-4/#feature-variation-precedence
fn variations_with_face_descriptors(face: &FontFace, size: &SelectedSize, variations: &mut Vec<FfiVariationAxis>) {
    // 2. Font variations as enabled by the font-weight, font-width, and font-style properties are applied.
    //    If the selected font is defined in an @font-face rule, then the values applied at this step should be clamped
    //    to the value of the font-weight, font-width, and font-style descriptors in that @font-face rule.
    if let Some((min, max)) = face.width_descriptor
        && !size.property_sets(b"wdth")
    {
        let width = variation_axis(variations, b"wdth").unwrap_or(100.0);
        set_variation_axis(variations, *b"wdth", width.clamp(min, max));
    }

    // 6. If the font is defined via an @font-face rule, the font variations implied by the font-variation-settings
    //    descriptor in the @font-face rule are applied.
    // AD-HOC: The spec applies the optical size of font-optical-sizing in a later step, but an "opsz" value of the
    //         descriptor takes precedence over it, as in other browsers. Only the axes of the font-variation-settings
    //         property, which come in a later step, keep their values.
    let axes_of_descriptor = face.variation_settings.iter();
    set_variation_axes(
        variations,
        axes_of_descriptor
            .filter(|axis| !size.property_sets(&axis.tag))
            .copied(),
    );
}

/// https://drafts.csswg.org/css-fonts-4/#apply-font-matching-variations
/// If the selected font is defined in an @font-face rule, then the values applied at this step should be clamped to the
/// value of the font-weight, font-width, and font-style descriptors in that @font-face rule.
// NB: A face whose font-weight descriptor is auto takes the weights of its font file, which the font clamps to on its
//     own, rather than the range its matching key carries.
// FIXME: Clamp the value that font-style applies as well.
fn clamp_variations_to_weight_descriptor(
    face: &FontFace,
    group: &FontFaceGroup,
    size: &SelectedSize,
    variations: &mut Vec<FfiVariationAxis>,
) {
    if face.weight_descriptor_is_auto || size.property_sets(b"wght") {
        return;
    }
    if let Some(weight) = variation_axis(variations, b"wght") {
        let weight = weight.clamp(group.weight_min as f32, group.weight_max as f32);
        set_variation_axis(variations, *b"wght", weight);
    }
}

/// The metric of a font that font-size-adjust normalizes, divided by the font's size, or zero for a font without a size.
pub(super) fn font_size_adjust_aspect_value(font: &FontHandle, metric: u8) -> f64 {
    let facts = font.facts();
    let font_size = facts.pixel_size;
    if font_size.is_nan() || font_size <= 0.0 {
        return 0.0;
    }
    // https://drafts.csswg.org/css-fonts-5/#font-size-adjust-prop
    let metric = match metric {
        // Normalize the aspect value of the fonts, using the x-height divided by the font size.
        font_size_adjust_metric::EX_HEIGHT => facts.metrics.x_height,
        // Normalize the cap-height of the fonts, using the cap-height by the font size.
        font_size_adjust_metric::CAP_HEIGHT => facts.metrics.cap_height,
        // Normalize the horizontal narrow pitch of the fonts, using the advance width of “0” (ZERO, U+0030) divided by
        // the font size.
        font_size_adjust_metric::CH_WIDTH => facts.metrics.advance_of_ascii_zero,
        // Normalize the horizontal wide pitch of the font, using the advance width of “水” (CJK water ideograph,
        // U+6C34) divided by the font size.
        // NB: Where the font has no such glyph, this assumes 1em, as the ic unit does:
        //     https://drafts.csswg.org/css-values-4/#ic
        font_size_adjust_metric::IC_WIDTH => font.horizontal_advance_of_code_point(0x6C34).unwrap_or(font_size),
        // Normalize the vertical wide pitch of the font, using the advance height of “水” (CJK water ideograph,
        // U+6C34) divided by the font size.
        font_size_adjust_metric::IC_HEIGHT => font.vertical_advance_of_code_point(0x6C34).unwrap_or(font_size),
        _ => unreachable!("font-size-adjust has no other metrics"),
    };
    (metric / font_size).into()
}

impl<'a> Resolver<'a> {
    fn new(snapshot: &'a FontFaceSnapshot, request: &'a FontRequest) -> Self {
        let scalars = request.ffi();
        let slope = scalars.font_slope;
        // FIXME: We round to int here as that is what is expected by our font infrastructure below
        let weight = scalars.font_weight.round_ties_even() as i32;
        // https://drafts.csswg.org/css-fonts-4/#font-synthesis-style
        // "oblique-only: Synthesis of an oblique face is allowed when the requested style is oblique, but not when it is
        // italic."
        let synthesis_style = (scalars.font_synthesis >> FONT_SYNTHESIS_STYLE_SHIFT) & 3;
        Self {
            snapshot,
            request,
            scalars,
            font_size: CssPixels::from_raw(scalars.font_size_raw).to_float(),
            weight,
            width: font_width_bucket_from_percentage(scalars.font_width),
            synthesis: FontSynthesisRequest {
                weight,
                slope: slope as u8,
                // NB: An italic request is synthesized with the default oblique angle.
                oblique_angle: if slope == 2 {
                    scalars.font_oblique_angle as f32
                } else {
                    14.0
                },
                allows_weight: scalars.font_synthesis & FONT_SYNTHESIS_NO_WEIGHT == 0,
                allows_style: synthesis_style == 0
                    || (synthesis_style == FONT_SYNTHESIS_STYLE_OBLIQUE_ONLY && slope == 2),
                allows_small_caps: scalars.font_synthesis & FONT_SYNTHESIS_NO_SMALL_CAPS == 0,
            },
        }
    }

    fn select_fonts_at(&self, font_size_used_value: f32) -> SelectedSize {
        // NB: This is FontOpticalSizing::Auto.
        let mut automatic_optical_size = self.scalars.font_optical_sizing == 0;
        let mut variations = Vec::new();
        set_variation_axis(&mut variations, *b"wght", self.scalars.font_weight as f32);
        set_variation_axis(&mut variations, *b"wdth", self.scalars.font_width as f32);

        // NB: The spec recommends that we use the 'used value' of font-size for 'opsz' when font-optical-sizing is 'auto'.
        // FIXME: User agents must not select a value for the "opsz" axis which is not supported by the font used for
        //        rendering the text. This can be accomplished by clamping a chosen value to the range supported by the
        //        font. https://drafts.csswg.org/css-fonts/#font-optical-sizing-def
        if automatic_optical_size {
            set_variation_axis(&mut variations, *b"opsz", font_size_used_value);
        }

        let axes_of_property: Vec<_> = font_variation_axes(
            self.request
                .feature_value(FontResolutionFeatureInput::FontVariationSettings),
        )
        .collect();
        let mut axes_set_by_property: Vec<_> = axes_of_property.iter().map(|axis| axis.tag).collect();
        axes_set_by_property.sort_unstable();
        set_variation_axes(&mut variations, axes_of_property);
        automatic_optical_size &= axes_set_by_property.binary_search(b"opsz").is_err();

        // FIXME: Implement the full font-matching algorithm: https://www.w3.org/TR/css-fonts-4/#font-matching-algorithm
        SelectedSize {
            points: font_size_used_value * 0.75,
            automatic_optical_size,
            axes_set_by_property,
            variations,
        }
    }

    /// The OpenType features a request asks of the fonts of a family, with the family's @font-feature-values, if any.
    fn shape_features(&self, family_feature_values: Option<FamilyFeatureValues>) -> RequestedShapeFeatures {
        let shape = font_shape_features(
            |input| self.request.feature_value(input),
            |kind, name| family_feature_values?.feature(kind, name),
        );
        let palette = match self.request.feature_value(FontResolutionFeatureInput::FontPalette) {
            Some(StyleValueData::Keyword {
                keyword: keyword::LIGHT,
            }) => RequestedPalette {
                base: BasePalette::Light,
                ..Default::default()
            },
            Some(StyleValueData::Keyword { keyword: keyword::DARK }) => RequestedPalette {
                base: BasePalette::Dark,
                ..Default::default()
            },
            // <palette-identifier>: This value identifies a CSS-defined palette to use. If no applicable
            // @font-palette-values rule is present, this value behaves as normal.
            Some(StyleValueData::CustomIdent { custom_ident }) => family_feature_values
                .and_then(|values| values.palette(custom_ident.units()))
                .cloned()
                .unwrap_or_default(),
            _ => RequestedPalette::default(),
        };
        RequestedShapeFeatures { shape, palette }
    }

    /// What a font of an installed typeface is made with.
    fn installed_font_request(&self, size: &SelectedSize, features: &RequestedShapeFeatures) -> FaceFontRequest {
        FaceFontRequest {
            point_size: size.points,
            variations: size.variations.clone(),
            features: features.shape.features.clone(),
            synthesis: self.synthesis,
            synthesizes_bold: None,
            claims_slant: false,
            metrics_overrides: NO_METRICS_OVERRIDES,
            palette: features.palette.clone(),
        }
    }

    fn installed_font(
        &self,
        typeface: &Arc<Typeface>,
        size: &SelectedSize,
        features: &RequestedShapeFeatures,
    ) -> FontCascadeListBuilder {
        let mut font_list = FontCascadeListBuilder::default();
        font_list.add(self.installed_font_request(size, features).font(typeface), &[]);
        font_list
    }

    /// Adds what one face of the snapshot renders with, and answers whether it renders with anything. A face still
    /// waiting on its load becomes a pending entry: a cascade is frozen and laid out on whichever thread resolves it, so
    /// the entry reads the snapshot and the typeface the face publishes, and only selecting it for a rendered code point,
    /// on the document thread, reaches the face, by its number through the document's registry.
    fn add_font_for_face(
        &self,
        font_list: &mut FontCascadeListBuilder,
        face: &FontFace,
        group: &FontFaceGroup,
        size: &SelectedSize,
        features: &RequestedShapeFeatures,
    ) -> bool {
        if face.is_unusable || (face.typeface.is_none() && !face.has_urls) {
            return false;
        }
        let mut point_size = size.points;
        let mut variations = size.variations.clone();
        clamp_variations_to_weight_descriptor(face, group, size, &mut variations);
        variations_with_face_descriptors(face, size, &mut variations);
        // https://drafts.csswg.org/css-fonts-5/#size-adjust-desc
        // The font-size-adjust property cancels the descriptor's scale by normalizing the font's metrics to font-size.
        // NB: The lookup that measures the first available font for from-font ignores size-adjust as well.
        if self.scalars.font_size_adjust == FontSizeAdjustKind::None && face.size_adjust != 1.0 {
            let max = CssPixels::from_raw(i32::MAX).to_double() * 0.75;
            point_size = (f64::from(size.points) * face.size_adjust).clamp(0.0, max) as f32;
            if size.automatic_optical_size && variation_axis(&face.variation_settings, b"opsz").is_none() {
                set_variation_axis(&mut variations, *b"opsz", point_size / 0.75);
            }
        }
        let request = FaceFontRequest {
            point_size,
            variations,
            features: shape_features_for_face(face, &features.shape),
            synthesis: self.synthesis,
            // https://drafts.csswg.org/css-fonts-4/#font-synthesis-weight
            // How a face of the snapshot is synthesized for the request: never bolder where its font-weight descriptor
            // claims bold weights, nor slanted where its font-style descriptor claims a slant, whatever its file holds.
            // And always bolder for a bold request where its font-weight descriptor claims only weights lighter than
            // bold, since the family as declared then has no bold face, even where its file has a weight axis that goes
            // further.
            synthesizes_bold: (!face.weight_descriptor_is_auto)
                .then_some(group.weight_max < 600 && self.synthesis.allows_weight && self.synthesis.weight >= 600),
            claims_slant: group.slope != 0,
            metrics_overrides: face.metrics_overrides,
            palette: features.palette.clone(),
        };
        match &face.typeface {
            Some(typeface) => font_list.add(request.font(typeface), &face.unicode_ranges),
            None if face.unicode_ranges.is_empty() => return false,
            None => font_list.add_pending_face(
                &face.unicode_ranges,
                face.id,
                face.rendering_state,
                Some((request, face.rendering_typeface.clone())),
            ),
        }
        true
    }

    fn font_with_point_size(
        &self,
        matching_font: &MatchingFont,
        size: &SelectedSize,
        features: &RequestedShapeFeatures,
    ) -> Option<FontCascadeListBuilder> {
        let group = match matching_font {
            MatchingFont::Installed(FamilyFace::Loaded(typeface)) => {
                return Some(self.installed_font(typeface, size, features));
            }
            MatchingFont::Installed(FamilyFace::Listed(identifier)) => {
                let typeface = FontDatabase::of_process().provider.typeface_by_id(*identifier)?;
                return Some(self.installed_font(&typeface, size, features));
            }
            MatchingFont::Author(group) => group,
        };
        let mut font_list = FontCascadeListBuilder::default();
        for face in &group.faces {
            if self.add_font_for_face(&mut font_list, face, group, size, features) {
                continue;
            }
            // Unloaded subset face: surface it as a pending entry so the fetch only
            // fires once font_for_code_point() sees a codepoint in its unicode-range.
            if face.has_urls && face.has_non_default_unicode_range() {
                font_list.add_pending_face(&face.unicode_ranges, face.id, face.rendering_state, None);
            }
        }
        (!font_list.is_empty()).then_some(font_list)
    }

    /// Partial implementation of the font-matching algorithm: https://www.w3.org/TR/css-fonts-4/#font-matching-algorithm
    // FIXME: This should be replaced by the full CSS font selection algorithm.
    fn font_matching_algorithm(
        &self,
        family: &Utf16FlyString,
        size: &SelectedSize,
        features: &RequestedShapeFeatures,
        source: FontFamilySource,
    ) -> Option<FontCascadeListBuilder> {
        // If a font family match occurs, the user agent assembles the set of font faces in that family and then
        // narrows the set to a single face using other font properties in the order given below.
        let mut candidates: Vec<(FontMatchingCandidate, MatchingFont)> = Vec::new();
        if source == FontFamilySource::AuthorAndSystem {
            candidates.extend(self.snapshot.groups_of_family(&family.to_utf16()).iter().map(|group| {
                let candidate = FontMatchingCandidate {
                    weight_min: group.weight_min,
                    weight_max: group.weight_max,
                    slope: group.slope,
                    width: font_width_bucket_from_percentage(group.width.into()).into(),
                };
                (candidate, MatchingFont::Author(group))
            }));
        }
        let provider = &FontDatabase::of_process().provider;
        let add_installed_family = |name: &Utf16FlyString, candidates: &mut Vec<_>| {
            candidates.extend(provider.faces_of_family(name).into_iter().map(|(style, face)| {
                // FIXME: Support system fonts that have a range of weights, etc.
                let candidate = FontMatchingCandidate {
                    weight_min: style.weight.into(),
                    weight_max: style.weight.into(),
                    slope: style.slope.into(),
                    width: style.width.into(),
                };
                (candidate, MatchingFont::Installed(face))
            }));
        };
        if candidates.is_empty() {
            add_installed_family(family, &mut candidates);
        }

        // https://drafts.csswg.org/css-fonts-4/#font-matching-algorithm
        // 3. For other family names, the user agent attempts to find the family name among fonts defined via @font-face
        //    rules and then among available installed fonts (this may include font aliases), ...
        // NB: A quoted generic family name, such as "monospace", names a family, so the platform's default font for that
        //     generic family isn't an alias of it.
        if candidates.is_empty() {
            let name = family.to_utf16();
            let names_generic_family = keyword_from_ascii_case_insensitive(&name)
                .is_some_and(|keyword| keyword_to_generic_font_family(keyword).is_some());
            if !names_generic_family
                && let Some(alias) = provider.resolve_family(family, 400, 0)
                && !alias.to_utf16().eq_ignore_ascii_case_utf16(&name)
            {
                add_installed_family(&alias, &mut candidates);
            }
        }

        let (weighed, fonts): (Vec<FontMatchingCandidate>, Vec<MatchingFont>) = candidates.into_iter().unzip();
        font_matching_order(&weighed, self.weight, self.width.into(), self.scalars.font_slope)
            .into_iter()
            .find_map(|index| self.font_with_point_size(&fonts[index], size, features))
    }

    /// The style that a request asks of an installed font.
    fn installed_font_style(&self) -> FfiFaceStyle {
        FfiFaceStyle {
            weight: self.weight as u16,
            width: self.width,
            slope: self.scalars.font_slope as u8,
        }
    }

    fn features_of_family(&self, family: &Utf16FlyString) -> RequestedShapeFeatures {
        let scope = TreeScopeID(self.scalars.font_feature_values_scope);
        self.shape_features(Some(self.snapshot.feature_values(scope, &family.to_utf16())))
    }

    fn find_font(
        &self,
        family: &Utf16FlyString,
        source: FontFamilySource,
        size: &SelectedSize,
    ) -> Option<FontCascadeListBuilder> {
        let features = self.features_of_family(family);

        // OPTIMIZATION: Look for an exact match in loaded fonts first.
        // FIXME: Respect the other font-* descriptors
        if source == FontFamilySource::AuthorAndSystem
            && let Some(group) = self.snapshot.groups_of_family(&family.to_utf16()).iter().find(|group| {
                group.weight_min == self.weight
                    && group.weight_max == self.weight
                    && group.slope == self.scalars.font_slope
                    && group.width == self.scalars.font_width as i32
            })
        {
            let mut font_list = FontCascadeListBuilder::default();
            for face in &group.faces {
                self.add_font_for_face(&mut font_list, face, group, size, &features);
            }
            if !font_list.is_empty() {
                return Some(font_list);
            }
        }

        #[cfg(target_os = "macos")]
        // Layout tests render system-ui with the test font, as every other platform does, so their dumps match.
        if let Some(kind) = macos::system_ui_font_kind(&family.to_utf16())
            && !FontPlugin::the().is_layout_test_mode()
            && let Some(typeface) = macos::system_ui_typeface(kind, self.installed_font_style())
        {
            return Some(self.installed_font(&typeface, size, &features));
        }

        self.font_matching_algorithm(family, size, &features, source)
    }

    fn find_generic_font(&self, family: u8, size: &SelectedSize) -> Option<FontCascadeListBuilder> {
        if !FontPlugin::the().is_layout_test_mode() {
            for name in generic_fonts_of_language(family, self.scalars.generic_font_language) {
                let name = Utf16FlyString::from_utf8(name);
                if let Some(font_list) = self.find_font(&name, FontFamilySource::SystemOnly, size) {
                    return Some(font_list);
                }
            }
        }
        #[cfg(target_os = "macos")]
        if !FontPlugin::the().is_layout_test_mode() {
            let name = Utf16FlyString::from_utf8(generic_font_family::NAMES[usize::from(family)]);
            if let Some(kind) = macos::system_ui_font_kind(&name.to_utf16())
                && let Some(typeface) = macos::system_ui_typeface(kind, self.installed_font_style())
            {
                return Some(self.installed_font(&typeface, size, &self.features_of_family(&name)));
            }
        }

        // A generic family names one of the platform's fonts, which a page's @font-face rule of the same family name
        // doesn't replace.
        self.find_font(
            &FontPlugin::the().generic_font_name(family),
            FontFamilySource::SystemOnly,
            size,
        )
    }

    /// https://drafts.csswg.org/css-fonts-5/#font-size-adjust-prop
    /// Each font's used size is normalized to match the chosen font metric to this specified proportion of the computed
    /// 'font-size'. In other words, for each glyph, the adjusted font size to use u is calculated as:
    ///     u = ( m / m′ ) s
    /// where:
    ///     s = computed 'font-size' value
    ///     m = metric as specified by the 'font-size-adjust' property
    ///     m′ = metric as specified in the actual font
    ///     u = adjusted font-size to use
    // NB: This measures m′ in the first font each family resolves to, and sizes all of that family's fonts by it.
    fn adjusted_font_size_for(&self, font: &FontHandle) -> Option<f32> {
        if self.scalars.font_size_adjust != FontSizeAdjustKind::Number {
            return None;
        }
        let aspect_value = font_size_adjust_aspect_value(font, self.scalars.font_size_adjust_metric);
        // ISSUE(6384): If the required font metric cannot be derived from a font, then that font's size is not adjusted.
        if aspect_value.is_nan() || aspect_value <= 0.0 {
            return None;
        }
        let adjusted_font_size = CssPixels::nearest_value_for(
            self.scalars.font_size_adjust_value / aspect_value * f64::from(self.font_size),
        )
        .to_float();
        (adjusted_font_size != self.font_size).then_some(adjusted_font_size)
    }

    fn with_font_size_adjust(
        &self,
        size: &SelectedSize,
        find: impl Fn(&SelectedSize) -> Option<FontCascadeListBuilder>,
    ) -> Option<FontCascadeListBuilder> {
        let font_list = find(size)?;
        let adjusted_font_size = font_list
            .first_font()
            .and_then(|font| self.adjusted_font_size_for(font));
        match adjusted_font_size {
            Some(font_size) => find(&self.select_fonts_at(font_size)).or(Some(font_list)),
            None => Some(font_list),
        }
    }

    fn resolve(&self) -> Arc<FrozenFontList> {
        let size = self.select_fonts_at(self.font_size);
        let mut font_list = FontCascadeListBuilder::default();

        for family in self.request.families() {
            let family = RequestedFamily::new(family.data());
            let (fonts, kind) = match &family {
                RequestedFamily::Generic(family) => (
                    self.with_font_size_adjust(&size, |size| self.find_generic_font(*family, size)),
                    FamilyKind::Generic,
                ),
                RequestedFamily::Named(name) => (
                    self.with_font_size_adjust(&size, |size| {
                        self.find_font(name, FontFamilySource::AuthorAndSystem, size)
                    }),
                    FamilyKind::Named,
                ),
            };
            if let Some(fonts) = fonts {
                font_list.extend(fonts, kind);
            }
        }

        // NB: @font-feature-values can't apply to the default font since it's not loaded from CSS
        let features = self.shape_features(None);
        let default_typeface = FontPlugin::the().default_typeface();
        let default_font_at = |size: &SelectedSize| {
            FaceFontRequest {
                synthesizes_bold: Some(false),
                claims_slant: true,
                palette: RequestedPalette::default(),
                ..self.installed_font_request(size, &features)
            }
            .font(&default_typeface)
        };
        let mut default_font = default_font_at(&size);
        if let Some(adjusted_font_size) = self.adjusted_font_size_for(&default_font) {
            default_font = default_font_at(&self.select_fonts_at(adjusted_font_size));
        }
        if font_list.is_empty() {
            // NB: When no family in the list matches, use the same generic family as the initial value of font-family.
            if let Some(fonts) =
                self.with_font_size_adjust(&size, |size| self.find_generic_font(generic_font_family::SERIF, size))
            {
                font_list.extend(fonts, FamilyKind::Generic);
            }
        }
        if font_list.is_empty() {
            // This is needed to make sure we check default font before reaching to emojis.
            font_list.add(default_font.clone(), &[]);
        }

        // The default font is already included in the font list, but we explicitly set it
        // as the last-resort font. This ensures that if none of the specified fonts contain
        // the requested code point, there is still a font available to provide a fallback glyph.
        font_list.set_last_resort_font(default_font);

        if FontPlugin::the().is_layout_test_mode() {
            if let Some(fonts) = self.with_font_size_adjust(&size, |size| {
                self.find_font(
                    &Utf16FlyString::from_utf8("Noto Emoji"),
                    FontFamilySource::AuthorAndSystem,
                    size,
                )
            }) {
                font_list.extend_fallback(fonts);
            }
        } else {
            // NB: The system fallback is asked for the style the cascade requests, not that of whichever font comes first,
            //     so a face finishing its load leaves it as it was.
            // FIXME: Normalize the size of each system fallback font by font-size-adjust as well, rather than giving it
            //        the requested size.
            font_list.set_system_fallback(SystemFallbackStyle {
                point_size: size.points,
                style: FfiFaceStyle {
                    weight: self.weight.clamp(1, 1000) as u16,
                    ..self.installed_font_style()
                },
                features: features.shape.features.into(),
                variations: size.variations.into(),
                synthesis: self.synthesis,
            });
        }

        font_list.build()
    }
}

pub(super) fn resolve_font_cascade(snapshot: &FontFaceSnapshot, request: &FontRequest) -> Arc<FrozenFontList> {
    Resolver::new(snapshot, request).resolve()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_value_of_a_variation_axis_wins() {
        let axis = |tag: &[u8; 4], value| FfiVariationAxis { tag: *tag, value };
        let mut axes = Vec::new();
        set_variation_axis(&mut axes, *b"wght", 400.0);
        set_variation_axis(&mut axes, *b"opsz", 12.0);
        set_variation_axes(
            &mut axes,
            [
                axis(b"wght", 500.0),
                axis(b"slnt", -5.0),
                axis(b"GRAD", 1.0),
                axis(b"wght", 600.0),
                axis(b"slnt", 0.0),
            ],
        );
        let axes: Vec<_> = axes.iter().map(|axis| (axis.tag, axis.value)).collect();
        assert_eq!(
            axes,
            [(*b"GRAD", 1.0), (*b"opsz", 12.0), (*b"slnt", 0.0), (*b"wght", 600.0)]
        );
    }
}
