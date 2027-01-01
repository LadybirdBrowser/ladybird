/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Lazy readers over the computed style group payload types, mirroring the
//! C++ `CSS::Size` / `CSS::LengthPercentage` method surface: every query
//! resolves on demand from the stored computed representation, so readers
//! need no intermediate decoded value.

use crate::css::computed_value_types::{
    AlignmentValues, AnchorValues, AnimationValues, BackgroundValues, BorderLayoutFacts, BorderValues, BoxValues,
    ComputedAspectRatio, ComputedGap, ComputedLengthPercentageOrAuto, ComputedSize, ComputedSizeKind,
    ComputedStyleValueHandle, ContentValues, EffectsValues, FontValues, GridValues, InheritedListTableValues,
    InheritedSVGValues, InheritedTextValues, InheritedUIValues, MaskValues, MiscInteractionValues, MiscLayoutValues,
    SVGResetValues, SizingValues, SurroundValues, TextResetValues, TransformValues,
};
use crate::css::computed_values::StyleBitField;
use crate::css::css_enums::{direction, writing_mode};
use crate::css::css_pixels::CssPixels;
use crate::css::display::FfiDisplay;
use crate::css::style_value::StyleValueData;
use crate::css::style_value::{CalculatedPayload, ContentPayload, CounterDefinitionsPayload};
use crate::css::table_group_builder::group_index;
use std::ffi::c_void;

pub(crate) fn resolve_calc_to_px_without_rounding(calculated: *const c_void, percentage_basis: CssPixels) -> f64 {
    assert!(!calculated.is_null());
    // SAFETY: The style value stays alive for the pass.
    let value = unsafe { &*calculated.cast::<StyleValueData>() };
    crate::css::calc::resolve_calculated_length_without_context(value, percentage_basis.to_double()).unwrap_or_else(|| {
        assert!(
            matches!(value, StyleValueData::Calculated(calculated) if calculated.rust_calculation.node().contains_anchor_function()),
            "computed length-percentage calc failed to resolve"
        );
        // NB: The abspos engine resolves the anchor functions it can itself, so these are unresolvable.
        crate::layout::style_values::resolve_calc_with_unresolvable_anchor_functions(calculated, percentage_basis)
    })
}

pub(crate) fn resolve_calc_to_px(calculated: *const c_void, percentage_basis: CssPixels) -> CssPixels {
    CssPixels::truncated_value_for(resolve_calc_to_px_without_rounding(calculated, percentage_basis))
}

/// A borrowed computed `<length-percentage>`: a retained length, percentage
/// or calculated style value read in place, the Rust twin of the C++
/// `LengthPercentage::view` API.
#[derive(Clone, Copy)]
pub(crate) struct LengthPercentageRef<'a> {
    value: &'a StyleValueData,
}

impl<'a> LengthPercentageRef<'a> {
    pub(crate) fn over(value: &'a StyleValueData) -> Self {
        Self { value }
    }
}

impl LengthPercentageRef<'_> {
    pub(crate) fn is_calculated(self) -> bool {
        matches!(self.value, StyleValueData::Calculated { .. })
    }

    pub(crate) fn absolute_length_to_px(self) -> CssPixels {
        let StyleValueData::Length { value, unit } = self.value else {
            unreachable!("computed length-percentage read as a length holds another style value");
        };
        let ratio = crate::css::style_compute::LENGTH_UNIT_CANONICAL_PX_RATIOS[*unit as usize];
        assert!(ratio.is_finite(), "computed length is not absolute");
        CssPixels::truncated_value_for(f64::from((value * ratio) as f32))
    }

    /// Matches Percentage::as_fraction(); the multiplication order is
    /// observable for some f64 inputs.
    pub(crate) fn as_fraction(self) -> f64 {
        let StyleValueData::Percentage { value } = self.value else {
            unreachable!("computed length-percentage read as a percentage holds another style value");
        };
        value * 0.01
    }

    /// The retained calculated style value, for handing to calc resolution.
    pub(crate) fn calculated_pointer(self) -> *const c_void {
        assert!(self.is_calculated());
        std::ptr::from_ref(self.value).cast()
    }

    pub(crate) fn contains_percentage(self) -> bool {
        match self.value {
            StyleValueData::Length { .. } => false,
            StyleValueData::Percentage { .. } => true,
            StyleValueData::Calculated(calculated_payload) => {
                let CalculatedPayload { rust_calculation, .. } = &**calculated_payload;
                rust_calculation.node().contains_percentage()
            }
            // A calc-size() whose basis is any or a calculation acts like a calculation.
            value @ StyleValueData::Function { .. } => {
                crate::css::calc_size::calc_size_arguments(value).is_some_and(|(basis, calculation)| {
                    [basis, calculation].into_iter().any(|argument| {
                        !matches!(argument, StyleValueData::Keyword { .. })
                            && LengthPercentageRef::over(argument).contains_percentage()
                    })
                })
            }
            _ => unreachable!("computed length-percentage holds a non-length-percentage style value"),
        }
    }

    /// The percentage the value is, as a fraction, when it is a percentage or a calculation that simplified to one,
    /// as `calc(10% + 15%)` does.
    pub(crate) fn percentage_fraction(self) -> Option<f64> {
        match self.value {
            StyleValueData::Percentage { .. } => Some(self.as_fraction()),
            StyleValueData::Calculated(calculated_payload) => {
                let CalculatedPayload { rust_calculation, .. } = &**calculated_payload;
                match rust_calculation.node() {
                    crate::css::calc::CalcNode::Numeric(crate::css::calc::CalcNumericValue::Percentage(value)) => {
                        Some(value * 0.01)
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    pub(crate) fn contains_anchor_function(self) -> bool {
        matches!(self.value, StyleValueData::Calculated(calculated) if calculated.rust_calculation.node().contains_anchor_function())
    }

    pub(crate) fn references_default_anchor(self) -> bool {
        crate::css::calc::style_value_references_default_anchor(self.value)
    }

    /// The value in CSS pixels, without rounding it to the precision of CssPixels, for geometry that is scaled after
    /// it resolves, as SVG content in objectBoundingBox units is.
    pub(crate) fn to_px_without_rounding(self, reference: CssPixels) -> f64 {
        match self.value {
            StyleValueData::Length { value, unit } => {
                let ratio = crate::css::style_compute::LENGTH_UNIT_CANONICAL_PX_RATIOS[*unit as usize];
                assert!(ratio.is_finite(), "computed length is not absolute");
                *value * ratio
            }
            StyleValueData::Percentage { .. } => reference.to_double() * self.as_fraction(),
            StyleValueData::Calculated { .. } => {
                resolve_calc_to_px_without_rounding(self.calculated_pointer(), reference)
            }
            _ => self.to_px(reference).to_double(),
        }
    }

    pub(crate) fn to_px(self, reference: CssPixels) -> CssPixels {
        match self.value {
            StyleValueData::Length { .. } => self.absolute_length_to_px(),
            StyleValueData::Percentage { .. } => {
                CssPixels::truncated_value_for(reference.to_double() * self.as_fraction())
            }
            StyleValueData::Calculated { .. } => resolve_calc_to_px(self.calculated_pointer(), reference),
            // NB: A calc-size() that does not resolve is invalid at computed-value time, and resolves to zero.
            value @ StyleValueData::Function { .. } => CssPixels::nearest_value_for(
                crate::css::calc_size::resolve_calc_size(value, Some(reference.to_double()), &|_| 0.0).unwrap_or(0.0),
            ),
            _ => unreachable!("computed length-percentage holds a non-length-percentage style value"),
        }
    }
}

/// The plain length or percentage a computed size or length-percentage keeps inline beside its style value, as the
/// reads of the style value would resolve it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum InlineLengthPercentage {
    /// An absolute length, in CSS pixels.
    Length(CssPixels),
    /// A percentage, whose value as an f32 is exactly the f64 the style value holds.
    Percentage(f32),
}

impl InlineLengthPercentage {
    const NONE: u8 = 0;
    const LENGTH: u8 = 1;
    const PERCENTAGE: u8 = 2;

    /// What a computed value holding `value` keeps inline: nothing for a calculation, a relative length or a percentage
    /// an f32 does not hold.
    pub(crate) fn of(value: Option<&StyleValueData>) -> Option<Self> {
        match value? {
            StyleValueData::Length { value, unit } => {
                let ratio = crate::css::style_compute::LENGTH_UNIT_CANONICAL_PX_RATIOS[*unit as usize];
                ratio
                    .is_finite()
                    .then(|| Self::Length(CssPixels::truncated_value_for(f64::from((value * ratio) as f32))))
            }
            StyleValueData::Percentage { value } => {
                let narrowed = *value as f32;
                (f64::from(narrowed) == *value).then_some(Self::Percentage(narrowed))
            }
            _ => None,
        }
    }

    /// The form and value fields that hold `inline`.
    pub(crate) fn encode(inline: Option<Self>) -> (u8, u32) {
        match inline {
            None => (Self::NONE, 0),
            Some(Self::Length(pixels)) => (Self::LENGTH, pixels.raw_value() as u32),
            Some(Self::Percentage(value)) => (Self::PERCENTAGE, value.to_bits()),
        }
    }

    #[inline]
    fn decode(form: u8, value: u32) -> Option<Self> {
        match form {
            Self::LENGTH => Some(Self::Length(CssPixels::from_raw(value as i32))),
            Self::PERCENTAGE => Some(Self::Percentage(f32::from_bits(value))),
            _ => None,
        }
    }

    /// As [`LengthPercentageRef::to_px`] resolves the style value.
    #[inline]
    fn to_px(self, reference: CssPixels) -> CssPixels {
        match self {
            Self::Length(pixels) => pixels,
            Self::Percentage(value) => {
                CssPixels::truncated_value_for(reference.to_double() * (f64::from(value) * 0.01))
            }
        }
    }

    fn contains_percentage(self) -> bool {
        matches!(self, Self::Percentage(_))
    }
}

impl ComputedStyleValueHandle {
    /// The lifetime is the caller's to choose: the referenced style value is
    /// retained by whatever owns the handle, not by the handle borrow itself.
    pub(crate) fn length_percentage<'a>(&self) -> Option<LengthPercentageRef<'a>> {
        if self.pointer.is_null() {
            return None;
        }
        // SAFETY: A non-null handle points at the retained style value owned
        // by the node's style group payload, which outlives every reader.
        Some(LengthPercentageRef {
            value: unsafe { &*self.pointer.cast::<StyleValueData>() },
        })
    }

    /// The retained style value itself, for the properties whose computed value is not a
    /// length-percentage.
    pub(crate) fn style_value<'a>(&self) -> Option<&'a StyleValueData> {
        // SAFETY: As above.
        unsafe { self.pointer.cast::<StyleValueData>().as_ref() }
    }
}

impl ComputedSize {
    pub(crate) fn serialize(&self) -> String {
        use crate::css::serialize::{SerializationMode, TextSink, serialize_style_value};

        let mut sink = TextSink::new();
        // NB: A calc-size() keeps its whole function, whatever keyword its basis is.
        if let Some(calc_size) = self.calc_size() {
            serialize_style_value(&mut sink, calc_size, SerializationMode::Normal);
            return sink.into_string();
        }
        match self.kind {
            ComputedSizeKind::Auto => sink.push_ascii("auto"),
            ComputedSizeKind::Calculated | ComputedSizeKind::Length | ComputedSizeKind::Percentage => {
                // SAFETY: These computed size kinds retain a live style value.
                let value = unsafe { &*self.value.pointer.cast::<StyleValueData>() };
                serialize_style_value(&mut sink, value, SerializationMode::Normal);
            }
            ComputedSizeKind::MinContent => sink.push_ascii("min-content"),
            ComputedSizeKind::MaxContent => sink.push_ascii("max-content"),
            ComputedSizeKind::Stretch => {
                if self.value.pointer.is_null() {
                    sink.push_ascii("stretch");
                } else {
                    // SAFETY: A stretch size that retains a value retains its live -webkit-fill-available keyword.
                    let value = unsafe { &*self.value.pointer.cast::<StyleValueData>() };
                    serialize_style_value(&mut sink, value, SerializationMode::Normal);
                }
            }
            ComputedSizeKind::FitContent => {
                if self.value.pointer.is_null() {
                    sink.push_ascii("fit-content");
                } else {
                    sink.push_ascii("fit-content(");
                    // SAFETY: A non-keyword fit-content size retains its live argument value.
                    let value = unsafe { &*self.value.pointer.cast::<StyleValueData>() };
                    serialize_style_value(&mut sink, value, SerializationMode::Normal);
                    sink.push_ascii(")");
                }
            }
            ComputedSizeKind::None => sink.push_ascii("none"),
        }
        sink.into_string()
    }

    pub(crate) fn is_auto(&self) -> bool {
        self.kind == ComputedSizeKind::Auto
    }

    pub(crate) fn is_length(&self) -> bool {
        self.kind == ComputedSizeKind::Length
    }

    pub(crate) fn is_percentage(&self) -> bool {
        self.kind == ComputedSizeKind::Percentage
    }

    pub(crate) fn is_min_content(&self) -> bool {
        self.kind == ComputedSizeKind::MinContent
    }

    pub(crate) fn is_max_content(&self) -> bool {
        self.kind == ComputedSizeKind::MaxContent
    }

    pub(crate) fn is_fit_content(&self) -> bool {
        self.kind == ComputedSizeKind::FitContent
    }

    pub(crate) fn is_stretch(&self) -> bool {
        self.kind == ComputedSizeKind::Stretch
    }

    pub(crate) fn is_none(&self) -> bool {
        self.kind == ComputedSizeKind::None
    }

    /// The calc-size() function this size was given as, if any. It acts as its basis for all purposes other
    /// than resolving the size.
    /// https://drafts.csswg.org/css-values-5/#calc-size
    pub(crate) fn calc_size(&self) -> Option<&StyleValueData> {
        self.value
            .style_value()
            .filter(|value| crate::css::calc_size::calc_size_arguments(value).is_some())
    }

    pub(crate) fn is_length_percentage(&self) -> bool {
        matches!(
            self.kind,
            ComputedSizeKind::Calculated | ComputedSizeKind::Length | ComputedSizeKind::Percentage
        )
    }

    pub(crate) fn is_intrinsic_sizing_constraint(&self) -> bool {
        matches!(
            self.kind,
            ComputedSizeKind::MinContent | ComputedSizeKind::MaxContent | ComputedSizeKind::FitContent
        )
    }

    /// The length-percentage term of a Length, Percentage or Calculated size.
    pub(crate) fn length_percentage(&self) -> LengthPercentageRef<'_> {
        debug_assert!(self.is_length_percentage());
        self.value
            .length_percentage()
            .expect("computed length-percentage size lost its style value")
    }

    /// The percentage the size is, as a fraction, when it is a percentage or a calculation that simplified to one.
    pub(crate) fn percentage_fraction(&self) -> Option<f64> {
        match self.kind {
            ComputedSizeKind::Percentage | ComputedSizeKind::Calculated => {
                self.length_percentage().percentage_fraction()
            }
            _ => None,
        }
    }

    /// The fit-content argument; None for the keyword-only form.
    pub(crate) fn fit_content_available_space(&self) -> Option<LengthPercentageRef<'_>> {
        debug_assert!(self.is_fit_content());
        if self.calc_size().is_some() {
            return None;
        }
        self.value.length_percentage()
    }

    /// The plain length or percentage the size keeps inline, if any.
    #[inline]
    pub(crate) fn inline_length_percentage(&self) -> Option<InlineLengthPercentage> {
        InlineLengthPercentage::decode(self.inline_form, self.inline_value)
    }

    pub(crate) fn to_px(&self, reference: CssPixels) -> CssPixels {
        match self.kind {
            ComputedSizeKind::Auto
            | ComputedSizeKind::MinContent
            | ComputedSizeKind::MaxContent
            | ComputedSizeKind::Stretch
            | ComputedSizeKind::None => CssPixels::default(),
            ComputedSizeKind::Calculated | ComputedSizeKind::Length | ComputedSizeKind::Percentage => {
                match self.inline_length_percentage() {
                    Some(inline) => inline.to_px(reference),
                    None => self.length_percentage().to_px(reference),
                }
            }
            ComputedSizeKind::FitContent => self
                .fit_content_available_space()
                .map_or(CssPixels::default(), |available_space| available_space.to_px(reference)),
        }
    }

    /// Whether the size holds an anchor function of the default anchor.
    pub(crate) fn references_default_anchor(&self) -> bool {
        if let Some((basis, calculation)) = self
            .value
            .style_value()
            .and_then(crate::css::calc_size::calc_size_arguments)
        {
            return [basis, calculation]
                .into_iter()
                .any(crate::css::calc::style_value_references_default_anchor);
        }
        match self.kind {
            ComputedSizeKind::Calculated => self.length_percentage().references_default_anchor(),
            ComputedSizeKind::FitContent => self
                .fit_content_available_space()
                .is_some_and(LengthPercentageRef::references_default_anchor),
            _ => false,
        }
    }

    /// Whether the size is a calculation holding an anchor function. Only a calculation can hold one, so a plain length or
    /// percentage answers without reading its value.
    pub(crate) fn contains_anchor_function(&self) -> bool {
        self.kind == ComputedSizeKind::Calculated && self.length_percentage().contains_anchor_function()
    }

    pub(crate) fn contains_percentage(&self) -> bool {
        match self.kind {
            ComputedSizeKind::Auto
            | ComputedSizeKind::MinContent
            | ComputedSizeKind::MaxContent
            | ComputedSizeKind::None => false,
            // NB: A stretch size depends on the size of the containing block, and behaves as auto, zero or none
            //     wherever a percentage of it would not resolve.
            // https://drafts.csswg.org/css-sizing-3/#stretch-fit-sizing
            ComputedSizeKind::Stretch | ComputedSizeKind::Percentage => true,
            ComputedSizeKind::Length => false,
            ComputedSizeKind::Calculated => self.length_percentage().contains_percentage(),
            ComputedSizeKind::FitContent => self
                .fit_content_available_space()
                .is_some_and(|available_space| available_space.contains_percentage()),
        }
    }
}

impl ComputedLengthPercentageOrAuto {
    pub(crate) fn is_auto(&self) -> bool {
        self.is_auto
    }

    pub(crate) fn length_percentage(&self) -> Option<LengthPercentageRef<'_>> {
        if self.is_auto {
            return None;
        }
        Some(
            self.value
                .length_percentage()
                .expect("non-auto computed length-percentage lost its style value"),
        )
    }

    /// The plain length or percentage the value keeps inline, if any.
    #[inline]
    pub(crate) fn inline_length_percentage(&self) -> Option<InlineLengthPercentage> {
        InlineLengthPercentage::decode(self.inline_form, self.inline_value)
    }

    pub(crate) fn to_px(&self, reference: CssPixels) -> CssPixels {
        if let Some(inline) = self.inline_length_percentage() {
            return inline.to_px(reference);
        }
        self.length_percentage()
            .map_or(CssPixels::default(), |value| value.to_px(reference))
    }

    pub(crate) fn contains_percentage(&self) -> bool {
        if let Some(inline) = self.inline_length_percentage() {
            return inline.contains_percentage();
        }
        self.length_percentage()
            .is_some_and(|value| value.contains_percentage())
    }
}

impl ComputedGap {
    pub(crate) fn is_normal(&self) -> bool {
        self.is_normal
    }

    pub(crate) fn length_percentage(&self) -> Option<LengthPercentageRef<'_>> {
        if self.is_normal {
            return None;
        }
        Some(
            self.value
                .length_percentage()
                .expect("non-normal computed gap lost its style value"),
        )
    }

    pub(crate) fn to_px(&self, reference: CssPixels) -> CssPixels {
        self.length_percentage()
            .map_or(CssPixels::default(), |value| value.to_px(reference))
    }
}

struct SyncComputedSize(ComputedSize);

// SAFETY: The shared value's handle is null, so there is no pointee to race
// on.
unsafe impl Sync for SyncComputedSize {}

static AUTO_COMPUTED_SIZE: SyncComputedSize = SyncComputedSize(ComputedSize {
    kind: ComputedSizeKind::Auto,
    inline_form: InlineLengthPercentage::NONE,
    inline_value: 0,
    value: ComputedStyleValueHandle {
        pointer: std::ptr::null(),
    },
});

/// A shared computed `auto` size for readers that substitute auto for a
/// stored size.
pub(crate) fn auto_computed_size() -> &'static ComputedSize {
    &AUTO_COMPUTED_SIZE.0
}

static NONE_COMPUTED_SIZE: SyncComputedSize = SyncComputedSize(ComputedSize {
    kind: ComputedSizeKind::None,
    inline_form: InlineLengthPercentage::NONE,
    inline_value: 0,
    value: ComputedStyleValueHandle {
        pointer: std::ptr::null(),
    },
});

/// A shared computed `none` size for readers that substitute none for a
/// stored size.
pub(crate) fn none_computed_size() -> &'static ComputedSize {
    &NONE_COMPUTED_SIZE.0
}

fn counter_definitions(handle: &ComputedStyleValueHandle) -> &[crate::css::style_value::RetainedCounterDefinition] {
    match handle.data() {
        Some(StyleValueData::CounterDefinitions(counter_definitions_payload)) => {
            let CounterDefinitionsPayload { counter_definitions } = &**counter_definitions_payload;
            counter_definitions.as_slice()
        }
        _ => &[],
    }
}

// https://drafts.csswg.org/css-contain-2/#containment-types
pub(crate) fn containment_applies_to_principal_box(display: FfiDisplay) -> bool {
    if display.is_contents() {
        return false;
    }
    if display.is_internal_table() && !display.is_table_cell() {
        return false;
    }
    if display.is_inline_outside() && display.is_flow_inside() {
        return false;
    }
    true
}

/// The computed `aspect-ratio` <ratio> term as a CSSPixels fraction. A zero
/// denominator means no usable ratio (none specified, degenerate, or collapsed
/// to zero by the fixed-point conversion).
fn decode_css_preferred_aspect_ratio(ratio: &ComputedAspectRatio) -> (CssPixels, CssPixels) {
    let no_usable_ratio = (CssPixels::default(), CssPixels::default());
    if !ratio.has_preferred_ratio {
        return no_usable_ratio;
    }
    let numerator = ratio.preferred_ratio_numerator;
    let denominator = ratio.preferred_ratio_denominator;
    let is_degenerate = !numerator.is_finite() || numerator == 0.0 || !denominator.is_finite() || denominator == 0.0;
    if is_degenerate {
        return no_usable_ratio;
    }
    let (numerator, denominator) = CssPixels::fraction_nearest_values_for(numerator, denominator);
    if numerator.raw_value() == 0 {
        return no_usable_ratio;
    }
    (numerator, denominator)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct QuoteTransfer {
    outer_quotes_closed: u32,
    quotes_left_open: u32,
}

impl QuoteTransfer {
    pub(crate) const IDENTITY: Self = Self {
        outer_quotes_closed: 0,
        quotes_left_open: 0,
    };

    fn then_quote(self, opens: bool) -> Self {
        match (opens, self.quotes_left_open) {
            (true, quotes_left_open) => Self {
                quotes_left_open: quotes_left_open + 1,
                ..self
            },
            (false, 0) => Self {
                outer_quotes_closed: self.outer_quotes_closed + 1,
                ..self
            },
            (false, quotes_left_open) => Self {
                quotes_left_open: quotes_left_open - 1,
                ..self
            },
        }
    }

    pub(crate) fn then(self, next: Self) -> Self {
        if self.quotes_left_open >= next.outer_quotes_closed {
            Self {
                outer_quotes_closed: self.outer_quotes_closed,
                quotes_left_open: self.quotes_left_open - next.outer_quotes_closed + next.quotes_left_open,
            }
        } else {
            Self {
                outer_quotes_closed: self.outer_quotes_closed + next.outer_quotes_closed - self.quotes_left_open,
                quotes_left_open: next.quotes_left_open,
            }
        }
    }

    pub(crate) fn is_identity(self) -> bool {
        self == Self::IDENTITY
    }

    pub(crate) fn apply(self, depth: u32) -> u32 {
        depth.saturating_sub(self.outer_quotes_closed) + self.quotes_left_open
    }
}

/// The groups of a computed style, at the front of what holds them: a style record, an anonymous
/// box's style or an animation overlay. Readers reach a group only through
/// [`ComputedValuesView`], whose `native_group` alone knows how one is found.
#[repr(transparent)]
pub(crate) struct StyleRecordGroups(pub(in crate::css) crate::css::computed_values::StyleGroups);

impl StyleRecordGroups {
    /// Holds on to the groups, which then outlive the style record.
    pub(crate) fn share(&self) -> crate::css::computed_values::StyleGroups {
        self.0.clone()
    }

    #[inline]
    pub(crate) fn of(groups: &crate::css::computed_values::StyleGroups) -> &Self {
        // SAFETY: The type is a transparent wrapper of the groups.
        unsafe { &*std::ptr::from_ref(groups).cast::<Self>() }
    }
}

/// A borrowed view over one node's computed style groups: one thin pointer to the style. Every read
/// hands out payload references or lazy views; the groups must stay alive and unchanged while the
/// view or anything borrowed from it is in use.
#[derive(Clone, Copy)]
pub(crate) struct ComputedValuesView<'a>(&'a StyleRecordGroups);

const _: () = assert!(size_of::<ComputedValuesView<'static>>() == 8);

macro_rules! scalar_accessors {
    ($($group:ident: { $($name:ident: $ty:ty => $($field:ident).+,)+ })+) => {
        impl ComputedValuesView<'_> {
            $($(
                #[inline]
                pub(crate) fn $name(self) -> $ty {
                    self.$group().$($field).+
                }
            )+)+
        }
    };
}

scalar_accessors! {
    box_values: {
        display: FfiDisplay => display,
        display_before_box_type_transformation: FfiDisplay => display_before_box_type_transformation,
        field_sizing: u8 => field_sizing,
        baseline_source: u8 => baseline_source,
        text_box_trim: u8 => text_box_trim,
        text_overflow: u8 => text_overflow,
        grid_auto_flow_row: bool => grid_auto_flow_row,
        grid_auto_flow_dense: bool => grid_auto_flow_dense,
        continue_: u8 => continue_,
        max_lines: i32 => max_lines,
        has_size_containment: bool => size_containment,
        has_inline_size_containment: bool => inline_size_containment,
        contain_intrinsic_width_has_length: bool => contain_intrinsic_width.has_length,
        contain_intrinsic_width_px: f64 => contain_intrinsic_width.length_px,
        contain_intrinsic_height_has_length: bool => contain_intrinsic_height.has_length,
        contain_intrinsic_height_px: f64 => contain_intrinsic_height.length_px,
        contain_intrinsic_width_has_auto: bool => contain_intrinsic_width.has_auto,
        contain_intrinsic_height_has_auto: bool => contain_intrinsic_height.has_auto,
        is_size_container: bool => is_size_container,
        is_inline_size_container: bool => is_inline_size_container,
        aspect_ratio_uses_natural_when_available: bool => aspect_ratio.use_natural_aspect_ratio_if_available,
        has_column_count: bool => column_count_has_value,
        column_count: i32 => column_count,
    }
    misc_layout: {
        appearance: u8 => appearance,
        native_appearance_disabled: bool => native_appearance_disabled,
        user_agent_margin_sides: u8 => user_agent_margin_sides,
        column_fill: u8 => column_fill,
        column_span: u8 => column_span,
        column_rule_style: u8 => column_rule_style,
        column_rule_width: CssPixels => column_rule_width,
        break_before: u8 => break_before,
        break_after: u8 => break_after,
        break_inside: u8 => break_inside,
    }
    border_facts: {
        border_top_width: CssPixels => border_top.width,
        border_right_width: CssPixels => border_right.width,
        border_bottom_width: CssPixels => border_bottom.width,
        border_left_width: CssPixels => border_left.width,
        border_top_style: u8 => border_top.line_style,
        border_right_style: u8 => border_right.line_style,
        border_bottom_style: u8 => border_bottom.line_style,
        border_left_style: u8 => border_left.line_style,
    }
    inherited_text: {
        orphans: u64 => orphans,
        widows: u64 => widows,
        text_box_edge_over: u8 => text_box_edge.over,
        text_box_edge_under: u8 => text_box_edge.under,
        text_justify: u8 => text_justify,
        line_break: u8 => line_break,
        letter_spacing: CssPixels => letter_spacing,
        word_spacing: CssPixels => word_spacing,
        text_indent_each_line: bool => text_indent.each_line,
        text_indent_hanging: bool => text_indent.hanging,
        tab_size_is_number: bool => tab_size_is_number,
        tab_size: CssPixels => tab_size_length,
        tab_size_number: f64 => tab_size_number,
    }
    font: {
        font_variant_emoji: u8 => font_variant_emoji,
        font_size: CssPixels => font_size,
        math_style: u8 => math_style,
        math_shift: u8 => math_shift,
    }
    alignment: {
        webkit_box_orient: u8 => webkit_box_orient,
        webkit_box_align: u8 => webkit_box_align,
        webkit_box_pack: u8 => webkit_box_pack,
        flex_direction: u8 => flex_direction,
        flex_wrap: u8 => flex_wrap,
        flex_grow: f64 => flex_grow,
        flex_shrink: f64 => flex_shrink,
        order: i32 => order,
        webkit_box_ordinal_group: i32 => webkit_box_ordinal_group,
        webkit_box_flex: f64 => webkit_box_flex,
        align_items: u8 => align_items,
        align_self: u8 => align_self,
        align_items_is_last_baseline: bool => align_items_is_last_baseline,
        align_self_is_last_baseline: bool => align_self_is_last_baseline,
        align_content_is_last_baseline: bool => align_content_is_last_baseline,
        justify_items_is_last_baseline: bool => justify_items_is_last_baseline,
        justify_self_is_last_baseline: bool => justify_self_is_last_baseline,
        align_content: u8 => align_content,
        justify_content: u8 => justify_content,
        justify_items: u8 => justify_items,
        justify_self: u8 => justify_self,
        align_items_overflow: u8 => align_items_overflow,
        justify_items_overflow: u8 => justify_items_overflow,
        align_self_overflow: u8 => align_self_overflow,
        justify_self_overflow: u8 => justify_self_overflow,
        align_content_overflow: u8 => align_content_overflow,
        justify_content_overflow: u8 => justify_content_overflow,
        flex_basis_is_content: bool => flex_basis.is_content,
    }
}

macro_rules! reference_accessors {
    ($($group:ident: { $($name:ident: $ty:ty => $($field:ident).+,)+ })+) => {
        impl<'a> ComputedValuesView<'a> {
            $($(
                #[inline]
                pub(crate) fn $name(self) -> &'a $ty {
                    &self.$group().$($field).+
                }
            )+)+
        }
    };
}

reference_accessors! {
    sizing: {
        width: ComputedSize => width,
        height: ComputedSize => height,
        min_width: ComputedSize => min_width,
        min_height: ComputedSize => min_height,
        max_width: ComputedSize => max_width,
        max_height: ComputedSize => max_height,
    }
    box_values: {
        column_width: ComputedSize => column_width,
    }
    surround: {
        margin_top: ComputedLengthPercentageOrAuto => margin.top,
        margin_right: ComputedLengthPercentageOrAuto => margin.right,
        margin_bottom: ComputedLengthPercentageOrAuto => margin.bottom,
        margin_left: ComputedLengthPercentageOrAuto => margin.left,
        padding_top: ComputedLengthPercentageOrAuto => padding.top,
        padding_right: ComputedLengthPercentageOrAuto => padding.right,
        padding_bottom: ComputedLengthPercentageOrAuto => padding.bottom,
        padding_left: ComputedLengthPercentageOrAuto => padding.left,
    }
    alignment: {
        row_gap: ComputedGap => row_gap,
        column_gap: ComputedGap => column_gap,
    }
}

impl<'a> ComputedValuesView<'a> {
    pub(crate) fn text_emphasis_style(self) -> &'a StyleValueData {
        self.inherited_text()
            .text_emphasis_style
            .data()
            .expect("computed text-emphasis-style has a style value")
    }

    pub(crate) fn text_emphasis_position(self) -> &'a StyleValueData {
        self.inherited_text()
            .text_emphasis_position
            .data()
            .expect("computed text-emphasis-position has a style value")
    }

    pub(crate) fn block_ellipsis(self) -> &'a StyleValueData {
        self.inherited_text()
            .block_ellipsis
            .data()
            .expect("computed block-ellipsis has a style value")
    }

    #[inline]
    pub(crate) fn of(groups: &'a crate::css::computed_values::StyleGroups) -> Self {
        Self(StyleRecordGroups::of(groups))
    }

    #[inline]
    pub(crate) fn of_record_groups(groups: &'a StyleRecordGroups) -> Self {
        Self(groups)
    }

    /// The groups the view reads.
    #[inline]
    pub(crate) fn record_groups(self) -> &'a StyleRecordGroups {
        self.0
    }

    /// Whether a box with this style loads and observes images.
    pub(crate) fn holds_image_values(self) -> bool {
        self.0.0.holds_image_values()
    }

    /// Whether both records hold the same computed groups and bits, even when the custom properties
    /// stored alongside those groups differ.
    pub(crate) fn shares_all_groups_with(self, other: Self) -> bool {
        self.0.0.current_color() == other.0.0.current_color() && self.0.0.holds_the_same_groups_as(&other.0.0)
    }

    #[inline]
    fn native_group<T>(self, group_index: usize) -> &'a T {
        let payload = self.0.0[group_index].as_ptr();
        // SAFETY: The payload is the Rust-defined group struct itself; C++
        // derives its mirror from the cbindgen twin of the same type, and the
        // node's ComputedValues keep it alive while readers exist.
        unsafe { &*payload.cast::<T>() }
    }

    /// The element's color, which `currentcolor` in its groups resolves to.
    #[inline]
    pub(crate) fn current_color(self) -> u32 {
        self.inherited_text().color
    }

    pub(crate) fn border_top_color(self) -> u32 {
        self.border().border_top.color.resolve(self.current_color())
    }

    pub(crate) fn border_right_color(self) -> u32 {
        self.border().border_right.color.resolve(self.current_color())
    }

    pub(crate) fn border_bottom_color(self) -> u32 {
        self.border().border_bottom.color.resolve(self.current_color())
    }

    pub(crate) fn border_left_color(self) -> u32 {
        self.border().border_left.color.resolve(self.current_color())
    }

    pub(crate) fn text_decoration_color(self) -> u32 {
        self.text_reset().text_decoration_color.resolve(self.current_color())
    }

    pub(crate) fn outline_color(self) -> u32 {
        self.misc_layout().outline_color.resolve(self.current_color())
    }

    pub(crate) fn column_rule_color(self) -> u32 {
        self.misc_layout().column_rule_color.resolve(self.current_color())
    }

    pub(crate) fn background_color(self) -> u32 {
        self.background().background_color.resolve(self.current_color())
    }

    #[inline]
    fn content(self) -> &'a ContentValues {
        self.native_group(group_index::CONTENT)
    }

    /// Whether `counter-reset` names a counter counting down from its own last item, which the
    /// layout tree build cannot renumber without visiting every item again.
    pub(crate) fn counter_reset_has_reversed_counter(self) -> bool {
        match self.content().counter_reset.data() {
            Some(StyleValueData::CounterDefinitions(counter_definitions_payload)) => {
                let CounterDefinitionsPayload { counter_definitions } = &**counter_definitions_payload;
                counter_definitions
                    .as_slice()
                    .iter()
                    .any(crate::css::style_value::RetainedCounterDefinition::is_reversed)
            }
            _ => false,
        }
    }

    /// The computed `content` value.
    pub(crate) fn content_value(self) -> Option<&'a StyleValueData> {
        self.content().content.data()
    }

    /// The computed `quotes` value.
    pub(crate) fn quotes_value(self) -> Option<&'a StyleValueData> {
        self.inherited_list().quotes.data()
    }

    /// The `counter-reset` list, empty for `none`.
    pub(crate) fn counter_reset(self) -> &'a [crate::css::style_value::RetainedCounterDefinition] {
        counter_definitions(&self.content().counter_reset)
    }

    /// The `counter-increment` list, empty for `none`.
    pub(crate) fn counter_increment(self) -> &'a [crate::css::style_value::RetainedCounterDefinition] {
        counter_definitions(&self.content().counter_increment)
    }

    /// The `counter-set` list, empty for `none`.
    pub(crate) fn counter_set(self) -> &'a [crate::css::style_value::RetainedCounterDefinition] {
        counter_definitions(&self.content().counter_set)
    }

    /// Whether none of `counter-reset`, `counter-increment` and `counter-set` names a counter, so
    /// that regenerating the content cannot renumber anything around it.
    pub(crate) fn counter_properties_are_none(self) -> bool {
        let content = self.content();
        let is_none =
            |handle: &ComputedStyleValueHandle| matches!(handle.data(), None | Some(StyleValueData::Keyword { .. }));
        is_none(&content.counter_increment) && is_none(&content.counter_reset) && is_none(&content.counter_set)
    }

    pub(crate) fn defines_list_item_counter(self) -> bool {
        self.content().defines_list_item_counter()
    }

    pub(crate) fn shows_list_item_counter(self) -> bool {
        self.content().shows_list_item_counter()
    }

    /// Whether `content` is a bare keyword, which is what `normal` and `none` both spell.
    pub(crate) fn content_is_keyword(self) -> bool {
        matches!(
            self.content().content.data(),
            None | Some(StyleValueData::Keyword { .. })
        )
    }

    /// Whether `content` is a list of nothing but strings: content a box can be regenerated with
    /// in place, because no counter, quote or `attr()` in it depends on where the box ends up.
    pub(crate) fn content_is_strings_only(self) -> bool {
        let Some(StyleValueData::Content(content_payload)) = self.content().content.data() else {
            return false;
        };
        let ContentPayload { content, .. } = &**content_payload;
        let Some(StyleValueData::ValueList { values, .. }) = content.optional_data() else {
            return false;
        };
        values
            .as_slice()
            .iter()
            .all(|item| matches!(item.optional_data(), Some(StyleValueData::String { .. })))
    }

    /// Whether the style can move the generated-content state a later sibling reads: any counter
    /// it touches, or a quote its content opens or closes.
    pub(crate) fn affects_generated_content_state(self) -> bool {
        !self.counter_properties_are_none() || self.content_opens_or_closes_quotes()
    }

    /// Whether `content` opens or closes a quote, which moves the quote depth that every quote after it reads.
    pub(crate) fn content_opens_or_closes_quotes(self) -> bool {
        self.content_quote_keywords().next().is_some()
    }

    pub(crate) fn content_quote_transfer(self) -> QuoteTransfer {
        use crate::css::style_compute::keyword;
        self.content_quote_keywords()
            .fold(QuoteTransfer::IDENTITY, |transfer, quote_keyword| {
                transfer.then_quote(matches!(quote_keyword, keyword::OPEN_QUOTE | keyword::NO_OPEN_QUOTE))
            })
    }

    fn content_quote_keywords(self) -> impl Iterator<Item = u16> + 'a {
        use crate::css::style_compute::keyword;
        let values = match self.content().content.data() {
            Some(StyleValueData::Content(content_payload)) => {
                let ContentPayload { content, .. } = &**content_payload;
                match content.optional_data() {
                    Some(StyleValueData::ValueList { values, .. }) => values.as_slice(),
                    _ => &[],
                }
            }
            _ => &[],
        };
        values.iter().filter_map(|item| match item.optional_data() {
            Some(StyleValueData::Keyword { keyword })
                if matches!(
                    *keyword,
                    keyword::OPEN_QUOTE | keyword::CLOSE_QUOTE | keyword::NO_OPEN_QUOTE | keyword::NO_CLOSE_QUOTE
                ) =>
            {
                Some(*keyword)
            }
            _ => None,
        })
    }

    /// Whether `content` is a single image, which is what makes the element a replaced element
    /// whose box renders that image instead of its children.
    pub(crate) fn content_is_single_image(self) -> bool {
        let Some(StyleValueData::Content(content_payload)) = self.content().content.data() else {
            return false;
        };
        let ContentPayload { content, .. } = &**content_payload;
        let Some(StyleValueData::ValueList { values, .. }) = content.optional_data() else {
            return false;
        };
        let values = values.as_slice();
        values.len() == 1 && values[0].optional_data().is_some_and(StyleValueData::is_image)
    }

    #[inline]
    pub(crate) fn sizing(self) -> &'a SizingValues {
        self.native_group(group_index::SIZING)
    }

    #[inline]
    pub(crate) fn surround(self) -> &'a SurroundValues {
        self.native_group(group_index::SURROUND)
    }

    #[inline]
    pub(crate) fn alignment(self) -> &'a AlignmentValues {
        self.native_group(group_index::ALIGNMENT)
    }

    #[inline]
    pub(crate) fn svg_reset(self) -> &'a SVGResetValues {
        self.native_group(group_index::SVG_RESET)
    }

    /// https://drafts.csswg.org/css-viewport/#effective-zoom
    #[inline]
    pub(crate) fn effective_zoom(self) -> f32 {
        self.0.0.inherited_values().effective_zoom()
    }

    #[inline]
    pub(crate) fn writing_mode(self) -> u8 {
        self.bit(StyleBitField::WritingMode)
    }

    #[inline]
    pub(crate) fn direction(self) -> u8 {
        self.bit(StyleBitField::Direction)
    }

    #[inline]
    pub(crate) fn visibility(self) -> u8 {
        self.bit(StyleBitField::Visibility)
    }

    #[inline]
    fn inherited_list_table(self) -> &'a InheritedListTableValues {
        self.native_group(group_index::INHERITED_LIST_TABLE)
    }

    #[inline]
    pub(crate) fn box_values(self) -> &'a BoxValues {
        self.native_group(group_index::BOX)
    }

    #[inline]
    pub(crate) fn grid_values(self) -> &'a GridValues {
        self.native_group(group_index::GRID)
    }

    #[inline]
    pub(crate) fn anchor(self) -> &'a AnchorValues {
        self.native_group(group_index::ANCHOR)
    }

    #[inline]
    fn border_facts(self) -> &'a BorderLayoutFacts {
        self.native_group(group_index::BORDER)
    }

    #[inline]
    pub(crate) fn content_visibility(self) -> u8 {
        self.misc_layout().content_visibility
    }

    #[inline]
    pub(crate) fn image_rendering(self) -> u8 {
        self.inherited_ui().image_rendering
    }

    #[inline]
    pub(crate) fn empty_cells(self) -> u8 {
        self.bit(StyleBitField::EmptyCells)
    }

    #[inline]
    pub(crate) fn text_orientation(self) -> u8 {
        self.bit(StyleBitField::TextOrientation)
    }

    #[inline]
    pub(crate) fn pointer_events(self) -> u8 {
        self.bit(StyleBitField::PointerEvents)
    }

    #[inline]
    pub(crate) fn border_collapse(self) -> u8 {
        self.bit(StyleBitField::BorderCollapse)
    }

    #[inline]
    pub(crate) fn caption_side(self) -> u8 {
        self.bit(StyleBitField::CaptionSide)
    }

    #[inline]
    pub(crate) fn text_align(self) -> u8 {
        self.bit(StyleBitField::TextAlign)
    }

    #[inline]
    pub(crate) fn white_space_collapse(self) -> u8 {
        self.bit(StyleBitField::WhiteSpaceCollapse)
    }

    #[inline]
    pub(crate) fn text_wrap_mode(self) -> u8 {
        self.bit(StyleBitField::TextWrapMode)
    }

    #[inline]
    pub(crate) fn word_break(self) -> u8 {
        self.bit(StyleBitField::WordBreak)
    }

    #[inline]
    pub(crate) fn text_align_last(self) -> u8 {
        self.bit(StyleBitField::TextAlignLast)
    }

    #[inline]
    pub(crate) fn hyphens(self) -> u8 {
        self.bit(StyleBitField::Hyphens)
    }

    #[inline]
    pub(crate) fn text_combine_upright(self) -> u8 {
        self.bit(StyleBitField::TextCombineUpright)
    }

    /// Whether text in this style is set as horizontal-in-vertical compositions.
    // https://drafts.csswg.org/css-writing-modes-4/#text-combine-upright
    // "This property only has an effect in vertical writing modes."
    // NB: As in other engines, the sideways writing modes set no compositions, as they set text sideways.
    pub(crate) fn combines_text_upright(self) -> bool {
        self.text_combine_upright() == crate::css::css_enums::text_combine_upright::ALL
            && matches!(
                self.writing_mode(),
                crate::css::css_enums::writing_mode::VERTICAL_RL | crate::css::css_enums::writing_mode::VERTICAL_LR
            )
    }

    #[inline]
    fn bit(self, field: StyleBitField) -> u8 {
        self.0.0.style_bits().get(field)
    }

    #[inline]
    pub(crate) fn position(self) -> u8 {
        self.bit(StyleBitField::Position)
    }

    #[inline]
    pub(crate) fn float_(self) -> u8 {
        self.bit(StyleBitField::Float)
    }

    #[inline]
    pub(crate) fn clear(self) -> u8 {
        self.bit(StyleBitField::Clear)
    }

    #[inline]
    pub(crate) fn box_sizing(self) -> u8 {
        self.bit(StyleBitField::BoxSizing)
    }

    #[inline]
    pub(crate) fn overflow_x(self) -> u8 {
        self.bit(StyleBitField::OverflowX)
    }

    #[inline]
    pub(crate) fn overflow_y(self) -> u8 {
        self.bit(StyleBitField::OverflowY)
    }

    #[inline]
    pub(crate) fn table_layout(self) -> u8 {
        self.bit(StyleBitField::TableLayout)
    }

    #[inline]
    pub(crate) fn unicode_bidi(self) -> u8 {
        self.bit(StyleBitField::UnicodeBidi)
    }

    #[inline]
    pub(crate) fn border(self) -> &'a BorderValues {
        self.native_group(group_index::BORDER)
    }

    #[inline]
    pub(crate) fn inherited_list(self) -> &'a InheritedListTableValues {
        self.native_group(group_index::INHERITED_LIST_TABLE)
    }

    /// Whether `content` computes to the keyword `none`. The property takes exactly two keywords,
    /// so a keyword that is not `none` is `normal`.
    pub(crate) fn content_keyword_is_none(self) -> bool {
        matches!(
            self.content().content.data(),
            Some(StyleValueData::Keyword { keyword }) if *keyword == crate::css::css_enums::keyword::NONE
        )
    }

    /// Whether `content` computes to `normal`.
    pub(crate) fn content_keyword_is_normal(self) -> bool {
        matches!(
            self.content().content.data(),
            Some(StyleValueData::Keyword { keyword }) if *keyword == crate::css::css_enums::keyword::NORMAL
        )
    }

    /// Whether `line-height` computes to `normal`, which sizes an inline box by the metrics of every font its
    /// glyphs are set in rather than by its first available font alone.
    pub(crate) fn line_height_is_normal(self) -> bool {
        matches!(
            self.font().line_height.data(),
            Some(StyleValueData::Keyword { keyword }) if *keyword == crate::css::css_enums::keyword::NORMAL
        )
    }

    /// Whether `list-style-type` computes to `none`, the marker that renders nothing.
    pub(crate) fn list_style_type_is_none(self) -> bool {
        matches!(
            self.inherited_list().list_style_type.data(),
            Some(StyleValueData::Keyword { keyword }) if *keyword == crate::css::css_enums::keyword::NONE
        )
    }

    /// Whether `list-style-position` computes to `inside`, which puts the marker box inside the
    /// principal block box rather than outside it.
    pub(crate) fn list_style_position_is_inside(self) -> bool {
        self.bit(StyleBitField::ListStylePosition) == crate::css::css_enums::list_style_position::INSIDE
    }

    /// Whether the style names an image its box paints only once the host loads it: one in its background, mask, border
    /// image or list marker, but a gradient or a color, which paint from the style alone.
    pub(crate) fn names_loaded_images(self) -> bool {
        fn names_loaded_image(value: Option<&StyleValueData>) -> bool {
            match value {
                None | Some(StyleValueData::Keyword { .. }) => false,
                Some(StyleValueData::ValueList { values, .. }) => values
                    .as_slice()
                    .iter()
                    .any(|value| names_loaded_image(value.optional_data())),
                Some(value) => !value.is_generated_image(),
            }
        }
        [
            &self.background().background_image,
            &self.mask().mask_image,
            &self.border().border_image_source,
            &self.mask().mask_border_source,
            &self.inherited_list().list_style_image,
        ]
        .into_iter()
        .any(|image| names_loaded_image(image.data()))
    }

    /// Whether `list-style-image` names an image, which a list marker then shows instead of its
    /// marker string.
    pub(crate) fn list_style_image_is_set(self) -> bool {
        self.inherited_list()
            .list_style_image
            .data()
            .is_some_and(StyleValueData::is_image)
    }

    #[inline]
    pub(crate) fn inherited_ui(self) -> &'a InheritedUIValues {
        self.native_group(group_index::INHERITED_UI)
    }

    #[inline]
    pub(crate) fn inherited_svg(self) -> &'a InheritedSVGValues {
        self.native_group(group_index::INHERITED_SVG)
    }

    #[inline]
    pub(crate) fn inherited_text(self) -> &'a InheritedTextValues {
        self.native_group(group_index::INHERITED_TEXT)
    }

    #[inline]
    pub(crate) fn font(self) -> &'a FontValues {
        self.native_group(group_index::FONT)
    }

    #[inline]
    pub(crate) fn effects(self) -> &'a EffectsValues {
        self.native_group(group_index::EFFECTS)
    }

    #[inline]
    pub(crate) fn mask(self) -> &'a MaskValues {
        self.native_group(group_index::MASK)
    }

    #[inline]
    pub(crate) fn text_reset(self) -> &'a TextResetValues {
        self.native_group(group_index::TEXT_RESET)
    }

    #[inline]
    pub(crate) fn transform(self) -> &'a TransformValues {
        self.native_group(group_index::TRANSFORM)
    }

    #[inline]
    pub(crate) fn background(self) -> &'a BackgroundValues {
        self.native_group(group_index::BACKGROUND)
    }

    #[inline]
    pub(crate) fn misc_layout(self) -> &'a MiscLayoutValues {
        self.native_group(group_index::MISC_LAYOUT)
    }

    #[inline]
    pub(crate) fn misc_interaction(self) -> &'a MiscInteractionValues {
        self.native_group(group_index::MISC_INTERACTION)
    }

    #[inline]
    pub(crate) fn animation(self) -> &'a AnimationValues {
        self.native_group(group_index::ANIMATION)
    }

    pub(crate) fn is_floating(self) -> bool {
        self.float_() != crate::css::css_enums::float::NONE
    }

    pub(crate) fn effective_flex_direction(self) -> u8 {
        if self.display_before_box_type_transformation().is_webkit_box_inside() {
            if self.webkit_box_orient() == crate::css::css_enums::webkit_box_orient::VERTICAL {
                return crate::css::css_enums::flex_direction::COLUMN;
            }
            return crate::css::css_enums::flex_direction::ROW;
        }
        self.flex_direction()
    }

    /// Whether the box is a scroll snap area.
    pub(crate) fn has_scroll_snap_alignment(self) -> bool {
        let misc = self.misc_interaction();
        misc.scroll_snap_align_block != crate::css::css_enums::scroll_snap_align::NONE
            || misc.scroll_snap_align_inline != crate::css::css_enums::scroll_snap_align::NONE
    }

    pub(crate) fn has_upright_vertical_text(self) -> bool {
        matches!(
            self.writing_mode(),
            writing_mode::VERTICAL_RL | writing_mode::VERTICAL_LR
        ) && self.text_orientation() == crate::css::css_enums::text_orientation::UPRIGHT
    }

    pub(crate) fn used_direction(self) -> u8 {
        if self.has_upright_vertical_text() {
            direction::LTR
        } else {
            self.direction()
        }
    }

    pub(crate) fn inline_axis_is_reverse(self) -> bool {
        match self.writing_mode() {
            writing_mode::HORIZONTAL_TB
            | writing_mode::VERTICAL_RL
            | writing_mode::VERTICAL_LR
            | writing_mode::SIDEWAYS_RL => self.used_direction() == direction::RTL,
            writing_mode::SIDEWAYS_LR => self.direction() == direction::LTR,
            _ => unreachable!("invalid writing mode"),
        }
    }

    pub(crate) fn block_axis_is_reverse(self) -> bool {
        matches!(
            self.writing_mode(),
            writing_mode::VERTICAL_RL | writing_mode::SIDEWAYS_RL
        )
    }

    pub(crate) fn is_absolutely_positioned(self) -> bool {
        matches!(
            self.position(),
            crate::css::css_enums::positioning::ABSOLUTE | crate::css::css_enums::positioning::FIXED
        )
    }

    /// Whether this box's own style forces it to establish an independent formatting context even where it would
    /// otherwise share one with its parent, as a subgrid does.
    ///
    /// https://drafts.csswg.org/css-grid-2/#subgrid-listing
    /// If there is no parent grid, or if the grid container is otherwise forced to establish an independent formatting
    /// context (for example, due to layout containment [CSS-CONTAIN-2] or absolute positioning [CSS-POSITION-3]), the
    /// used value is the initial value, none, and the grid container is not a subgrid.
    pub(crate) fn is_forced_to_establish_independent_formatting_context(self) -> bool {
        if self.is_absolutely_positioned() {
            return true;
        }
        let box_values = self.box_values();
        // https://drafts.csswg.org/css-contain-2/#containment-types
        // 1. The layout containment box establishes an independent formatting context.
        // 4. The paint containment box establishes an independent formatting context.
        let content_visibility_forces_containment =
            self.misc_layout().content_visibility == crate::css::css_enums::content_visibility::AUTO;
        if (box_values.layout_containment || box_values.paint_containment || content_visibility_forces_containment)
            && containment_applies_to_principal_box(box_values.display)
        {
            return true;
        }
        // https://drafts.csswg.org/css-conditional-5/#valdef-container-type-size
        // Applies style containment and size containment to the principal box, and establishes an independent
        // formatting context.
        box_values.is_size_container || box_values.is_inline_size_container
    }

    // https://developer.mozilla.org/en-US/docs/Web/Guide/CSS/Block_formatting_context
    // The computed-style-only half of the block-formatting-context predicate;
    // node_creates_block_formatting_context adds the terms that need the node
    // kind, stamped DOM identity, the live IsFlexItem flag, or whether the
    // parent is a flex or grid container. The float term is deliberately absent for the same reason: only
    // non-flex-items establish one by floating.
    pub(crate) fn own_style_establishes_block_formatting_context(self) -> bool {
        let box_values = self.box_values();
        let display = box_values.display;

        if self.is_absolutely_positioned() {
            return true;
        }

        if display.is_inline_block() {
            return true;
        }

        if display.is_table_cell() || display.is_table_caption() {
            return true;
        }

        let overflow_establishes_context = |overflow: u8| {
            overflow != crate::css::css_enums::overflow::VISIBLE && overflow != crate::css::css_enums::overflow::CLIP
        };
        if overflow_establishes_context(self.overflow_x()) || overflow_establishes_context(self.overflow_y()) {
            return true;
        }

        if display.is_flow_root_inside() {
            return true;
        }

        // https://drafts.csswg.org/css-overflow-4/#continue
        // If the box is a block container, then it must establish an independent formatting context.
        if matches!(
            box_values.continue_,
            crate::css::css_enums::continue_value::COLLAPSE | crate::css::css_enums::continue_value::DISCARD
        ) && display.is_block_outside()
            && display.is_flow_inside()
        {
            return true;
        }

        if self.is_forced_to_establish_independent_formatting_context() {
            return true;
        }

        if self.establishes_multi_column_container() {
            return true;
        }

        // https://drafts.csswg.org/css-align-3/#distribution-block
        // All values other than normal force the block container to establish an independent formatting context.
        if self.align_content() != crate::css::css_enums::align_content::NORMAL
            && display.is_flow_inside()
            && !display.is_inline_outside()
        {
            return true;
        }

        false
    }

    // https://drafts.csswg.org/css-multicol-2/#the-multi-column-model
    // An element whose 'column-width', 'column-count', or 'column-height' property is not 'auto' establishes a
    // multi-column container (or multicol container for short), and therefore acts as a container for
    // multi-column layout.
    pub(crate) fn establishes_multi_column_container(self) -> bool {
        let box_values = self.box_values();
        if box_values.column_width.kind == ComputedSizeKind::Auto && !box_values.column_count_has_value {
            return false;
        }
        let display = box_values.display;
        (display.is_flow_inside() && !display.is_inline_outside())
            || display.is_flow_root_inside()
            || display.is_table_cell()
            || display.is_table_caption()
    }

    pub(crate) fn x(self) -> LengthPercentageRef<'a> {
        self.svg_reset()
            .x
            .length_percentage()
            .expect("computed x lost its style value")
    }

    pub(crate) fn y(self) -> LengthPercentageRef<'a> {
        self.svg_reset()
            .y
            .length_percentage()
            .expect("computed y lost its style value")
    }

    pub(crate) fn overflow_wrap(self) -> u8 {
        self.inherited_text().overflow_wrap
    }

    pub(crate) fn ruby_align(self) -> u8 {
        self.inherited_list_table().ruby_align
    }

    pub(crate) fn ruby_position(self) -> u8 {
        self.inherited_list_table().ruby_position
    }

    pub(crate) fn text_wrap_style(self) -> u8 {
        self.inherited_text().text_wrap_style
    }

    /// The text-autospace flags, see [`crate::css::computed_value_types::text_autospace`].
    pub(crate) fn text_autospace(self) -> u8 {
        self.inherited_text().text_autospace
    }

    pub(crate) fn text_indent(self) -> LengthPercentageRef<'a> {
        self.inherited_text()
            .text_indent
            .length_percentage
            .length_percentage()
            .expect("computed text-indent lost its style value")
    }

    pub(crate) fn vertical_align_value(self) -> LengthPercentageRef<'a> {
        self.box_values()
            .vertical_align
            .value
            .length_percentage()
            .expect("computed vertical-align lost its style value")
    }

    pub(crate) fn has_position_anchor(self) -> bool {
        !self.surround().position_anchor.pointer.is_null()
    }

    /// The raw fly-string representation of the computed position-anchor
    /// name, borrowed from the anchor payload for the duration of the pass.
    pub(crate) fn position_anchor_name(self) -> usize {
        self.anchor().position_anchor_name.raw()
    }

    pub(crate) fn first_available_font(self) -> libgfx_rust::font::FontHandle {
        self.font()
            .first_available_font()
            .expect("layout read a font group that never received a frozen font list")
            .clone()
    }

    /// The first available font when `font_fill` was the last font fill. Painting asks for this one: a load can fill
    /// a font in while a frame laid out without it is painted.
    pub(crate) fn first_available_font_as_of(self, font_fill: u64) -> libgfx_rust::font::FontHandle {
        self.font()
            .frozen_font_list
            .list()
            .expect("painting read a font group that never received a frozen font list")
            .first_available_font_as_of(font_fill)
            .clone()
    }

    pub(crate) fn line_height(self) -> CssPixels {
        self.font().line_height_used()
    }

    // NB: Layout counts a font's ascent and descent in whole pixels, as it does for 'line-height: normal', so text
    //     with a whole-pixel line height has its baseline on a pixel.
    pub(crate) fn font_ascent(self) -> f32 {
        self.font().first_available_font_metrics().ascent.round_ties_even()
    }

    pub(crate) fn font_descent(self) -> f32 {
        self.font().first_available_font_metrics().descent.round_ties_even()
    }

    pub(crate) fn font_x_height(self) -> f32 {
        self.font().first_available_font_metrics().x_height
    }

    pub(crate) fn font_zero_advance(self) -> f32 {
        self.font().first_available_font_metrics().zero_advance
    }

    /// The frozen cascade a render pass reads.
    pub(crate) fn frozen_font_list(self) -> &'a libgfx_rust::font::FrozenFontList {
        self.font()
            .frozen_font_list
            .list()
            .expect("layout read a font group that never received a frozen font list")
    }

    pub(crate) fn box_sizing_for_aspect_ratio(self) -> u8 {
        let values = self.box_values();
        if values.aspect_ratio.use_natural_aspect_ratio_if_available {
            crate::css::css_enums::box_sizing::CONTENT_BOX
        } else {
            self.box_sizing()
        }
    }

    pub(crate) fn css_preferred_aspect_ratio(self) -> (CssPixels, CssPixels) {
        decode_css_preferred_aspect_ratio(&self.box_values().aspect_ratio)
    }

    pub(crate) fn border_spacing_horizontal(self) -> CssPixels {
        CssPixels::from_raw(self.inherited_list_table().border_spacing_horizontal)
    }

    pub(crate) fn border_spacing_vertical(self) -> CssPixels {
        CssPixels::from_raw(self.inherited_list_table().border_spacing_vertical)
    }

    pub(crate) fn flex_basis(self) -> &'a ComputedSize {
        let flex_basis = &self.alignment().flex_basis;
        // NB: A calc-size() based on content keeps its function for resolving the size.
        if flex_basis.is_content && flex_basis.size.calc_size().is_none() {
            auto_computed_size()
        } else {
            &flex_basis.size
        }
    }
}
