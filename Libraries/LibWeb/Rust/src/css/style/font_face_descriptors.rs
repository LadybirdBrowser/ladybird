/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The descriptors of a font face, and what font matching and the FontFace attributes read of them.

use crate::css::absolutize::{Absolutized, absolutize_with_element_facts};
use crate::css::calc::resolve_calculated_percentage_without_context;
use crate::css::css_enums::{font_style_keyword, keyword};
use crate::css::css_pixels::CssPixels;
use crate::css::descriptor_block::DescriptorBlockData;
use crate::css::parser::descriptor_parser::parse_descriptor_text;
use crate::css::serialize::{SerializationMode, TextSink, serialize_style_value};
use crate::css::style_compute::{
    ComputedNumber, FfiFontMetrics, FfiLengthResolutionContext, compute_font_style, compute_font_weight,
    compute_font_width,
};
use crate::css::style_value::{RetainedStyleValueData, StyleValueData};
use crate::platform::font_plugin::FontPlugin;
use ak::{Utf16FlyString, Utf16String};
use libgfx_rust::font::FfiFontMetricsOverrides;

/// AtRuleID::FontFace.
pub const FONT_FACE_AT_RULE: u8 = 0;

/// The descriptors that the attributes of a FontFace reflect.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FontFaceDescriptor {
    Family,
    Style,
    Weight,
    Stretch,
    UnicodeRange,
    FeatureSettings,
    VariationSettings,
    Display,
    AscentOverride,
    DescentOverride,
    LineGapOverride,
    SizeAdjust,
}

impl FontFaceDescriptor {
    pub const ALL: [Self; 12] = [
        Self::Family,
        Self::Style,
        Self::Weight,
        Self::Stretch,
        Self::UnicodeRange,
        Self::FeatureSettings,
        Self::VariationSettings,
        Self::Display,
        Self::AscentOverride,
        Self::DescentOverride,
        Self::LineGapOverride,
        Self::SizeAdjust,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Family => "font-family",
            Self::Style => "font-style",
            Self::Weight => "font-weight",
            Self::Stretch => "font-width",
            Self::UnicodeRange => "unicode-range",
            Self::FeatureSettings => "font-feature-settings",
            Self::VariationSettings => "font-variation-settings",
            Self::Display => "font-display",
            Self::AscentOverride => "ascent-override",
            Self::DescentOverride => "descent-override",
            Self::LineGapOverride => "line-gap-override",
            Self::SizeAdjust => "size-adjust",
        }
    }

    /// The initial value of the descriptor, which every @font-face rule that defines a font face gives font-family in
    /// place of.
    fn initial_value(self) -> &'static str {
        match self {
            Self::Family => unreachable!("a font face has a family"),
            Self::Style | Self::Weight | Self::Stretch | Self::Display => "auto",
            Self::UnicodeRange => "U+0-10FFFF",
            Self::FeatureSettings
            | Self::VariationSettings
            | Self::AscentOverride
            | Self::DescentOverride
            | Self::LineGapOverride => "normal",
            Self::SizeAdjust => "100%",
        }
    }

    /// Whether the descriptor is part of the key that the font computer files a face under.
    pub fn affects_font_matching(self) -> bool {
        matches!(self, Self::Family | Self::Style | Self::Weight | Self::Stretch)
    }
}

/// https://drafts.csswg.org/css-fonts-4/#font-display-desc
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FontDisplay {
    Auto,
    Block,
    Swap,
    Fallback,
    Optional,
}

/// The key that the font computer files a face under, and that matching selects it by.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct FontFaceKey {
    /// In ASCII lowercase.
    pub(super) family: Box<[u16]>,
    pub(super) weight: (i32, i32),
    pub(super) slope: i32,
    pub(super) width: i32,
}

/// What a font face makes of its descriptors.
pub struct FontFaceValues {
    family: Utf16FlyString,
    /// The serialization of the descriptor that each attribute reflects.
    texts: [Utf16String; FontFaceDescriptor::ALL.len()],
    /// The computed values, each empty for one that is not set.
    pub(super) unicode_range: RetainedStyleValueData,
    pub(super) feature_settings: RetainedStyleValueData,
    pub(super) variation_settings: RetainedStyleValueData,
    pub(super) size_adjust: f64,
    pub(super) metrics_overrides: FfiFontMetricsOverrides,
    /// The widths of the font-width descriptor, unless that is auto.
    pub(super) width_descriptor: Option<(f32, f32)>,
    weight: (i32, i32),
    slope: i32,
    width: i32,
    /// Whether the font-weight descriptor is auto, which takes the weight range of the font file in place of the
    /// range the matching key carries.
    pub(super) weight_descriptor_is_auto: bool,
    display: FontDisplay,
}

impl Default for FontFaceValues {
    fn default() -> Self {
        Self {
            family: Utf16FlyString::from_utf16(&[]),
            texts: std::array::from_fn(|_| Utf16String::default()),
            unicode_range: RetainedStyleValueData::none(),
            feature_settings: RetainedStyleValueData::none(),
            variation_settings: RetainedStyleValueData::none(),
            size_adjust: 1.0,
            metrics_overrides: FfiFontMetricsOverrides {
                ascent: f32::NAN,
                descent: f32::NAN,
                line_gap: f32::NAN,
            },
            width_descriptor: None,
            weight: (400, 400),
            slope: 0,
            width: 100,
            weight_descriptor_is_auto: true,
            display: FontDisplay::Auto,
        }
    }
}

impl FontFaceValues {
    pub fn family(&self) -> &Utf16FlyString {
        &self.family
    }

    pub fn display(&self) -> FontDisplay {
        self.display
    }

    pub fn text(&self, descriptor: FontFaceDescriptor) -> &Utf16String {
        &self.texts[descriptor as usize]
    }

    pub fn matching_key(&self) -> FontFaceKey {
        FontFaceKey {
            family: super::font_face_snapshot::lowercase(&self.family.to_utf16()),
            weight: self.weight,
            slope: self.slope,
            width: self.width,
        }
    }

    pub fn unicode_ranges_include_any_of(&self, text: &Utf16String) -> bool {
        let Some(StyleValueData::ValueList { values: ranges, .. }) = self.unicode_range.optional_data() else {
            return false;
        };
        char::decode_utf16(text.to_utf16().iter().copied())
            .map(|code_point| code_point.map_or_else(|error| u32::from(error.unpaired_surrogate()), u32::from))
            .any(|code_point| {
                ranges.as_slice().iter().any(|range| {
                    matches!(
                        *range.data(),
                        StyleValueData::UnicodeRange { min_code_point, max_code_point }
                            if (min_code_point..=max_code_point).contains(&code_point)
                    )
                })
            })
    }

    /// Takes in the descriptors of the @font-face rule the face is connected to, and the initial values of those that
    /// it does not have.
    pub fn apply_rule_descriptors(&mut self, descriptors: &DescriptorBlockData, length: &FfiLengthResolutionContext) {
        for descriptor in FontFaceDescriptor::ALL {
            if let Some(specified) = descriptors.value(FONT_FACE_AT_RULE, descriptor.name()) {
                self.apply(descriptor, &RetainedStyleValueData::from_arc(specified.clone()), length);
                continue;
            }
            let name: Vec<u16> = descriptor.name().encode_utf16().collect();
            let initial_value: Vec<u16> = descriptor.initial_value().encode_utf16().collect();
            let initial_value =
                parse_descriptor_text(FONT_FACE_AT_RULE, &name, &initial_value).expect("the initial value parses");
            self.apply(descriptor, &RetainedStyleValueData::from_arc(initial_value), length);

            // AD-HOC: Font matching uses the descriptor's initial value, but FontFace exposes its dictionary default.
            // https://github.com/w3c/csswg-drafts/issues/11561
            if matches!(
                descriptor,
                FontFaceDescriptor::Style | FontFaceDescriptor::Weight | FontFaceDescriptor::Stretch
            ) {
                self.texts[descriptor as usize] = Utf16String::from_ascii(b"normal");
            }
        }
    }

    pub fn apply(
        &mut self,
        descriptor: FontFaceDescriptor,
        value: &RetainedStyleValueData,
        length: &FfiLengthResolutionContext,
    ) {
        let absolutized = || match absolutize_with_element_facts(value.data(), length, None, &[], None) {
            Some(Absolutized::Changed(value)) => value,
            Some(Absolutized::Unchanged) | None => value.clone_retained(),
        };
        // The value whose serialization the attribute returns, where that is not the specified one.
        let mut computed_value = None;
        match descriptor {
            FontFaceDescriptor::Family => self.family = string_from_style_value(value.data()),
            FontFaceDescriptor::Style => {
                self.slope = compute_slope(computed_value.insert(absolutized()).data());
            }
            FontFaceDescriptor::Weight => {
                self.weight = compute_weight_range(computed_value.insert(absolutized()).data());
                self.weight_descriptor_is_auto = is_keyword(value.data(), keyword::AUTO);
            }
            FontFaceDescriptor::Stretch => {
                let computed_value = computed_value.insert(absolutized()).data();
                self.width = compute_width(computed_value);
                self.width_descriptor = compute_width_descriptor(computed_value);
            }
            FontFaceDescriptor::UnicodeRange => self.unicode_range = value.clone_retained(),
            FontFaceDescriptor::SizeAdjust => {
                self.size_adjust = percentage_as_fraction(computed_value.insert(absolutized()).data())
                    .expect("size-adjust is a percentage");
            }
            FontFaceDescriptor::AscentOverride
            | FontFaceDescriptor::DescentOverride
            | FontFaceDescriptor::LineGapOverride => {
                let metrics_override = match descriptor {
                    FontFaceDescriptor::AscentOverride => &mut self.metrics_overrides.ascent,
                    FontFaceDescriptor::DescentOverride => &mut self.metrics_overrides.descent,
                    _ => &mut self.metrics_overrides.line_gap,
                };
                // AD-HOC: A calc() that resolves to infinity would clamp to the largest value, but a metric that large
                //         has no use, so an infinite or NaN override counts as normal.
                *metrics_override = percentage_as_fraction(computed_value.insert(absolutized()).data())
                    .map(|fraction| fraction as f32)
                    .filter(|fraction| fraction.is_finite())
                    .unwrap_or(f32::NAN);
            }
            FontFaceDescriptor::FeatureSettings => self.feature_settings = absolutized(),
            FontFaceDescriptor::VariationSettings => self.variation_settings = absolutized(),
            FontFaceDescriptor::Display => {
                self.display = match value.data() {
                    StyleValueData::Keyword { keyword } => match *keyword {
                        keyword::BLOCK => FontDisplay::Block,
                        keyword::SWAP => FontDisplay::Swap,
                        keyword::FALLBACK => FontDisplay::Fallback,
                        keyword::OPTIONAL => FontDisplay::Optional,
                        _ => FontDisplay::Auto,
                    },
                    _ => FontDisplay::Auto,
                };
            }
        }
        self.texts[descriptor as usize] = if descriptor == FontFaceDescriptor::Family {
            Utf16String::from(&self.family)
        } else {
            let mut text = TextSink::new();
            serialize_style_value(
                &mut text,
                computed_value.as_ref().unwrap_or(value).data(),
                SerializationMode::Normal,
            );
            text.into_utf16_string()
        };
    }
}

/// `context` for a value of no element, which has no query container.
/// https://drafts.csswg.org/css-conditional-5/#container-lengths
pub(super) fn with_viewport_as_container(context: FfiLengthResolutionContext) -> FfiLengthResolutionContext {
    // If no eligible query container is available, then use the small viewport size for that axis.
    FfiLengthResolutionContext {
        has_container_width_basis: true,
        has_container_height_basis: true,
        container_width_basis: context.viewport_width,
        container_height_basis: context.viewport_height,
        container_width_basis_depends_on_viewport_metrics: true,
        container_height_basis_depends_on_viewport_metrics: true,
        ..context
    }
}

/// The font metrics that the lengths of a font face resolve against outside any document.
pub fn initial_length_resolution_context() -> FfiLengthResolutionContext {
    let font = FontPlugin::the().initial_font();
    let metrics = &font.facts().metrics;
    // NB: The metrics are CSSPixels in C++, so they are quantized as CSSPixels are.
    let quantized = |metric| CssPixels::nearest_value_for_f32(metric).to_double();
    let whole = |metric: f32| f64::from(metric.round_ties_even() as i32);
    let font_metrics = FfiFontMetrics {
        font_size: f64::from(font.facts().pixel_size),
        x_height: quantized(metrics.x_height),
        cap_height: quantized(metrics.cap_height),
        zero_advance: quantized(metrics.advance_of_ascii_zero),
        line_height: whole(metrics.ascent) + whole(metrics.descent) + whole(metrics.line_gap),
    };
    with_viewport_as_container(FfiLengthResolutionContext {
        font_metrics,
        root_font_metrics: font_metrics,
        ..Default::default()
    })
}

pub(super) fn string_from_style_value(value: &StyleValueData) -> Utf16FlyString {
    match value {
        StyleValueData::String { string, .. } => Utf16FlyString::from_utf16(string.units()),
        StyleValueData::CustomIdent { custom_ident } => Utf16FlyString::from_utf16(custom_ident.units()),
        _ => unreachable!("the value is a string or an identifier"),
    }
}

fn is_keyword(value: &StyleValueData, expected: u16) -> bool {
    matches!(value, StyleValueData::Keyword { keyword } if *keyword == expected)
}

fn percentage_as_fraction(value: &StyleValueData) -> Option<f64> {
    let percentage = match value {
        StyleValueData::Percentage { value } => *value,
        StyleValueData::Calculated { .. } => {
            resolve_calculated_percentage_without_context(value).expect("a calculated descriptor resolves")
        }
        _ => return None,
    };
    Some(percentage / 100.0)
}

/// The one or two values of a list, in ascending order.
fn range_of<T: Copy + PartialOrd>(
    values: &[RetainedStyleValueData],
    compute: impl Fn(&StyleValueData) -> T,
) -> Option<(T, T)> {
    match values {
        [one] => {
            let one = compute(one.data());
            Some((one, one))
        }
        [first, second] => {
            let (first, second) = (compute(first.data()), compute(second.data()));
            Some(if second < first {
                (second, first)
            } else {
                (first, second)
            })
        }
        _ => None,
    }
}

fn compute_weight_range(value: &StyleValueData) -> (i32, i32) {
    let weight = |value: &StyleValueData| match (compute_font_weight(value, 400.0), value) {
        (Some(ComputedNumber::Computed(weight)), _) => weight as i32,
        (_, StyleValueData::Number { value: weight }) => *weight as i32,
        _ => unreachable!("a font-weight computes to a number"),
    };
    match value {
        StyleValueData::ValueList { values, .. } => range_of(values.as_slice(), weight).unwrap_or((400, 400)),
        _ => (400, 400),
    }
}

fn compute_slope(value: &StyleValueData) -> i32 {
    let font_style = match (compute_font_style(value), value) {
        (Some(font_style), _) => font_style,
        (None, StyleValueData::FontStyle { font_style, .. }) => *font_style,
        _ => return 0,
    };
    // FIXME: Implement `left`, `right`, and `oblique <angle>`
    match font_style {
        font_style_keyword::ITALIC => 1,
        font_style_keyword::OBLIQUE => 2,
        _ => 0,
    }
}

fn width_percentage(value: &StyleValueData) -> f64 {
    match (compute_font_width(value), value) {
        (Some(ComputedNumber::Computed(width)), _) => width,
        (_, StyleValueData::Percentage { value: width }) => *width,
        _ => unreachable!("a font-width computes to a percentage"),
    }
}

fn compute_one_width(value: &StyleValueData) -> i32 {
    if is_keyword(value, keyword::AUTO) || is_keyword(value, keyword::NORMAL) {
        return 100;
    }

    // NB: Truncate as a matching key, after keeping the percentage within the range of int.
    width_percentage(value) as i32
}

fn compute_width(value: &StyleValueData) -> i32 {
    let StyleValueData::ValueList { values, .. } = value else {
        return compute_one_width(value);
    };
    // FIXME: Match against the whole range. Until then, use the width of a normal face clamped into it.
    match (values.as_slice(), range_of(values.as_slice(), compute_one_width)) {
        ([_], Some((width, _))) => width,
        (_, Some((min, max))) => 100.clamp(min, max),
        _ => 100,
    }
}

fn compute_width_descriptor(value: &StyleValueData) -> Option<(f32, f32)> {
    if is_keyword(value, keyword::AUTO) {
        return None;
    }
    let width_of = |value: &StyleValueData| width_percentage(value) as f32;
    match value {
        StyleValueData::ValueList { values, .. } => range_of(values.as_slice(), width_of),
        _ => {
            let width = width_of(value);
            Some((width, width))
        }
    }
}
