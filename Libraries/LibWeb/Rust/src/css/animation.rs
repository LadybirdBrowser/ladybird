/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CSS animation value interpolation.

// Animation values use the same thread-confined shared graph as the rest of the style core.
#![allow(clippy::arc_with_non_send_sync)]

use crate::css::style_value::{
    BackgroundSizePayload, BorderImageSlicePayload, BorderRadiusPayload, BorderRadiusRectPayload, CalculatedPayload,
    ColorFunctionPayload, FunctionPayload, GridTrackSizeListPayload, OpenTypeTaggedPayload, PositionPayload,
    RadialSizePayload, RandomValueSharingPayload, RatioPayload, RayPayload, RectPayload, ScrollbarColorPayload,
    ShadowPayload, StyleValueBox, TransformationPayload, UnresolvedPayload,
};
use crate::css::style_value_arc::StyleValueArc;
use ak::math;
use libgfx_rust::matrix::DoubleMatrix4x4;
use libgfx_rust::trigonometry;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use crate::animations::keyframes::KeyframeValue;
use crate::css::color_interpolation::{carry_forward_missing_components, substitute_missing_components};
use crate::css::custom_properties::CustomPropertyValueToFinalize;
use crate::css::easing::{Easing, FfiEasingDescriptor, FfiLinearEasingPoint};
use crate::css::property_metadata::{property_animation_type, property_numeric_ranges};
use crate::css::style::effect_descriptions::PublishedEffect;
pub(crate) use crate::css::style_compute::FontMetricReads;
use crate::css::style_value::{
    BasicShapeData, ColorBase, CssString, CssStringList, FILTER_KIND_BLUR, FILTER_KIND_COLOR, FILTER_KIND_DROP_SHADOW,
    FILTER_KIND_HUE_ROTATE, GridTrackEntryKind, OwnedBasicShapeData, RetainedGridTrackEntry,
    RetainedGridTrackEntryList, RetainedNumericRangeList, RetainedShapePoint, RetainedShapePointList,
    RetainedStyleValueData, RetainedStyleValueDataList, StyleValueData,
};
use crate::css::value_codes::*;

pub(crate) const ANIMATION_TYPE_DISCRETE: u8 = 0;
pub(crate) const ANIMATION_TYPE_BY_COMPUTED_VALUE: u8 = 1;
const ANIMATION_TYPE_REPEATABLE_LIST: u8 = 2;
const ANIMATION_TYPE_CUSTOM: u8 = 3;
pub(crate) const ANIMATION_TYPE_NONE: u8 = 4;
const TRANSFORM_FUNCTION_MATRIX: u8 = 0;
const TRANSFORM_FUNCTION_MATRIX_3D: u8 = 1;
const TRANSFORM_FUNCTION_PERSPECTIVE: u8 = 2;
const TRANSFORM_FUNCTION_TRANSLATE: u8 = 3;
const TRANSFORM_FUNCTION_TRANSLATE_3D: u8 = 4;
const TRANSFORM_FUNCTION_TRANSLATE_X: u8 = 5;
const TRANSFORM_FUNCTION_TRANSLATE_Y: u8 = 6;
const TRANSFORM_FUNCTION_TRANSLATE_Z: u8 = 7;
const TRANSFORM_FUNCTION_SCALE: u8 = 8;
const TRANSFORM_FUNCTION_SCALE_3D: u8 = 9;
const TRANSFORM_FUNCTION_SCALE_X: u8 = 10;
const TRANSFORM_FUNCTION_SCALE_Y: u8 = 11;
const TRANSFORM_FUNCTION_SCALE_Z: u8 = 12;
const TRANSFORM_FUNCTION_ROTATE: u8 = 13;
const TRANSFORM_FUNCTION_ROTATE_3D: u8 = 14;
const TRANSFORM_FUNCTION_ROTATE_X: u8 = 15;
const TRANSFORM_FUNCTION_ROTATE_Y: u8 = 16;
const TRANSFORM_FUNCTION_ROTATE_Z: u8 = 17;
const TRANSFORM_FUNCTION_SKEW: u8 = 18;
const TRANSFORM_FUNCTION_SKEW_X: u8 = 19;
const TRANSFORM_FUNCTION_SKEW_Y: u8 = 20;
const OPEN_TYPE_MODE_FONT_VARIATION_SETTINGS: u8 = 1;
const FONT_STYLE_NORMAL: u8 = 0;
const FONT_STYLE_OBLIQUE: u8 = 4;
const GRID_REPEAT_FIXED: u8 = 2;
const BASIC_SHAPE_INSET: u8 = 0;
const BASIC_SHAPE_CIRCLE: u8 = 3;
const BASIC_SHAPE_ELLIPSE: u8 = 4;
const BASIC_SHAPE_POLYGON: u8 = 5;
const BASIC_SHAPE_PATH: u8 = 6;
const BASIC_SHAPE_SHAPE: u8 = 7;

#[derive(Clone, Copy)]
struct NumericRangeOverride {
    value_type: u8,
    min: f64,
    max: f64,
}

const BORDER_RADIUS_RECT_RANGES: &[NumericRangeOverride] = &[
    NumericRangeOverride {
        value_type: VALUE_TYPE_LENGTH,
        min: 0.0,
        max: f32::MAX as f64,
    },
    NumericRangeOverride {
        value_type: VALUE_TYPE_PERCENTAGE,
        min: 0.0,
        max: f32::MAX as f64,
    },
];

const RADIAL_SIZE_RANGES: &[NumericRangeOverride] = &[
    NumericRangeOverride {
        value_type: VALUE_TYPE_LENGTH,
        min: 0.0,
        max: f32::MAX as f64,
    },
    NumericRangeOverride {
        value_type: VALUE_TYPE_PERCENTAGE,
        min: 0.0,
        max: f32::MAX as f64,
    },
];

const NONNEGATIVE_LENGTH_RANGE: &[NumericRangeOverride] = &[NumericRangeOverride {
    value_type: VALUE_TYPE_LENGTH,
    min: 0.0,
    max: f32::MAX as f64,
}];

// https://svgwg.org/svg2-draft/painting.html#StrokeDashing
// If any value in the list is negative, the <dasharray> value is invalid.
// NB: So the values that interpolating dash lists produces are clamped to be non-negative.
const STROKE_DASHARRAY_RANGES: &[NumericRangeOverride] = &[
    NumericRangeOverride {
        value_type: VALUE_TYPE_LENGTH,
        min: 0.0,
        max: f32::MAX as f64,
    },
    NumericRangeOverride {
        value_type: VALUE_TYPE_PERCENTAGE,
        min: 0.0,
        max: f32::MAX as f64,
    },
    NumericRangeOverride {
        value_type: VALUE_TYPE_NUMBER,
        min: 0.0,
        max: f32::MAX as f64,
    },
];

pub(crate) struct AnimationValueResult {
    pub(crate) value: Option<RetainedStyleValueData>,
    pub(crate) handled: bool,
}

impl AnimationValueResult {
    /// The value of a handled result.
    pub(crate) fn into_value(self) -> Option<RetainedStyleValueData> {
        self.value.filter(|_| self.handled)
    }
}

/// Construct a CSS value from resolved animation easing parameters.
///
/// # Safety
/// The descriptor and its control-point slice must remain valid during the call.
#[cfg(test)]
pub(crate) unsafe fn style_value_from_easing(descriptor: &FfiEasingDescriptor) -> *const StyleValueData {
    use crate::css::easing::FfiEasingKind;
    use crate::css::style_value::{RetainedLinearEasingStop, RetainedLinearEasingStopList};
    let retain = |value| RetainedStyleValueData::from_arc(StyleValueArc::new(value));
    let mut stops = Vec::new();
    let mut x1 = empty_retained_style_value();
    let mut y1 = empty_retained_style_value();
    let mut x2 = empty_retained_style_value();
    let mut y2 = empty_retained_style_value();
    let mut number_of_intervals = empty_retained_style_value();
    match descriptor.kind {
        FfiEasingKind::Linear => {
            assert!(descriptor.linear_point_count > 0);
            let points = unsafe { ak::slice_from_raw_parts(descriptor.linear_points, descriptor.linear_point_count) };
            stops = points
                .iter()
                .map(|point| {
                    RetainedLinearEasingStop::from_retained_values(
                        retain(StyleValueData::Number { value: point.output }),
                        retain(StyleValueData::Percentage {
                            value: point.input * 100.0,
                        }),
                    )
                })
                .collect();
        }
        FfiEasingKind::CubicBezier => {
            x1 = retain(StyleValueData::Number { value: descriptor.x1 });
            y1 = retain(StyleValueData::Number { value: descriptor.y1 });
            x2 = retain(StyleValueData::Number { value: descriptor.x2 });
            y2 = retain(StyleValueData::Number { value: descriptor.y2 });
        }
        FfiEasingKind::Steps => {
            number_of_intervals = retain(StyleValueData::Integer {
                value: descriptor.interval_count,
            });
        }
    }
    StyleValueArc::into_raw(StyleValueArc::new(StyleValueData::Easing(StyleValueBox::new(
        crate::css::style_value::EasingPayload {
            kind: descriptor.kind as u8,
            linear_stops: RetainedLinearEasingStopList::from_vec(stops),
            x1,
            y1,
            x2,
            y2,
            number_of_intervals,
            step_position: descriptor.step_position,
            is_keyword: false,
        },
    ))))
}

/// Describes the easing a computed timing function value names, appending a linear easing's
/// control points through `append_point`. Returns false for a value that names none.
///
/// # Safety
/// `append_point` must accept `points` for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_easing_from_style_value(
    value: &StyleValueData,
    descriptor: &mut FfiEasingDescriptor,
    points: *mut std::ffi::c_void,
    append_point: unsafe extern "C" fn(*mut std::ffi::c_void, FfiLinearEasingPoint),
) -> bool {
    let Some(easing) = crate::css::style::effect_descriptions::easing_from_computed_timing_function(value) else {
        return false;
    };
    descriptor.kind = easing.kind();
    match easing {
        Easing::Linear(linear_points) => {
            for point in linear_points {
                unsafe { append_point(points, point) };
            }
        }
        Easing::CubicBezier { x1, y1, x2, y2 } => {
            (descriptor.x1, descriptor.y1, descriptor.x2, descriptor.y2) = (x1, y1, x2, y2);
        }
        Easing::Steps {
            interval_count,
            position,
        } => {
            (descriptor.interval_count, descriptor.step_position) = (interval_count, position);
        }
    }
    true
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct FfiAnimationContext<'a> {
    pub allow_discrete: bool,
    /// Whether the element's interpolate-size lets sizing keywords interpolate with lengths.
    /// https://drafts.csswg.org/css-values-5/#interpolate-size
    pub allow_keyword_size_interpolation: bool,
    pub current_color: Option<&'a RetainedStyleValueData>,
    pub length_resolution_context: Option<crate::css::style_compute::FfiLengthResolutionContext>,
    pub has_transform_reference_box: bool,
    pub transform_reference_box_width: f64,
    pub transform_reference_box_height: f64,
}

/// Whether the computed interpolate-size of a style lets sizing keywords interpolate with lengths.
/// https://drafts.csswg.org/css-values-5/#valdef-interpolate-size-allow-keywords
pub(crate) fn allows_keyword_size_interpolation(
    longhands: crate::css::style::ViewLonghands<'_>,
    overlay: Option<&crate::css::animated_overlay::AnimatedOverlay>,
) -> bool {
    matches!(
        longhands
            .effective_value(overlay, crate::css::property_metadata::property_id::INTERPOLATE_SIZE)
            .optional_data(),
        Some(StyleValueData::Keyword {
            keyword: crate::css::css_enums::keyword::ALLOW_KEYWORDS
        })
    )
}

impl FfiAnimationContext<'_> {
    /// Has transforms interpolate against a reference box of the size `reference_box`, where there is one.
    pub(crate) fn set_transform_reference_box(&mut self, reference_box: Option<crate::css::css_pixels::CssPixelSize>) {
        if let Some(reference_box) = reference_box {
            self.has_transform_reference_box = true;
            self.transform_reference_box_width = reference_box.width.to_double();
            self.transform_reference_box_height = reference_box.height.to_double();
        }
    }
}

/// One of the property-specific keyframes an animated value interpolates between.
struct AnimationKeyframeValue {
    /// The keyframe, by its index among the keyframe plans.
    keyframe: usize,
    /// The keyframe's computed value, or none where the keyframe leaves the property out.
    value: RetainedStyleValueData,
    is_implicit: bool,
}

struct AnimationValueInput<'a> {
    smil_additive: bool,
    /// How many times the value of the last keyframe accumulates onto the endpoints of the interval.
    accumulated_iterations: f64,
    property_id: u16,
    custom_name_id: u32,
    result_of_transition: bool,
    underlying: Option<&'a StyleValueData>,
    initial: Option<&'a StyleValueData>,
    current_key: f64,
    keyframes: &'a [AnimationKeyframeValue],
    /// The keyframes the values' indices name.
    keyframe_plans: &'a [AnimationKeyframePlan],
}

/// One effect a sample composes, in composite order: its description, which a preparation is keyed by, and where the
/// effect is.
#[derive(Clone)]
pub(crate) struct SampledAnimationEffect {
    pub(crate) accumulated_iterations: f64,
    pub(crate) description: std::sync::Arc<crate::css::style::effect_descriptions::EffectDescription>,
    pub(crate) current_key: f64,
}

impl SampledAnimationEffect {
    /// A CSS transition carries two computed endpoints and runs linearly between them at the
    /// already eased key. For absolute colors, opacity and matching 2D transform functions,
    /// interpolation needs no other inputs.
    pub(crate) fn simple_transition_value(&self) -> Option<(u16, RetainedStyleValueData)> {
        use crate::animations::keyframes::{KeyframeOrigin, offset_of_key};
        use crate::css::property_metadata::property_id as prop;

        let effect = &self.description;
        let set = effect.keyframe_set.as_ref()?;
        // Script can replace a transition's keyframes or change how it composites.
        if !effect.is_transition()
            || set.origin() != KeyframeOrigin::Transition
            || effect.composite != FfiCompositeOperation::Replace
            || self.accumulated_iterations != 0.0
        {
            return None;
        }
        let [first, last] = set.keyframes() else {
            return None;
        };
        let ([start], [end]) = (set.declarations_of(first), set.declarations_of(last)) else {
            return None;
        };
        let property = start.property_id;
        let from = start.value.declared()?.data();
        let to = end.value.declared()?.data();
        match (property, from, to) {
            (
                prop::COLOR | prop::BACKGROUND_COLOR,
                StyleValueData::ColorFunction(_),
                StyleValueData::ColorFunction(_),
            )
            | (prop::OPACITY, StyleValueData::Number { .. }, StyleValueData::Number { .. }) => {}
            (prop::TRANSFORM, from, to) if can_interpolate_matching_transforms(from, to) => {}
            _ => return None,
        }
        // OPTIMIZATION: A transition starts at its start value, unless interpolating changes a color even there.
        if self.current_key == 0.0
            && (!matches!(property, prop::COLOR | prop::BACKGROUND_COLOR) || color_interpolation_starts_at(from, to))
        {
            return Some((property, start.value.declared()?.clone_retained()));
        }
        let value = interpolate_value(None, property, from, to, offset_of_key(self.current_key)).into_value()?;
        Some((property, value))
    }
}

/// The declarations an element's effects resolved to, and the computed value of each, which a
/// preparation is made from.
pub(crate) struct AnimationPreparationInputs {
    pub(crate) resolved: Box<ResolvedAnimationDeclarations>,
    /// One computed value per resolved property.
    pub(crate) computed_keyframe_values: Vec<RetainedStyleValueData>,
}

pub(crate) struct ComputedAnimationBatch<'a> {
    pub(crate) context: FfiAnimationContext<'a>,
    /// The device pixel ratio that animated border widths are snapped to.
    pub(crate) device_pixels_per_css_pixel: f64,
    pub(crate) sampled_effects: &'a [SampledAnimationEffect],
    /// The identities of the custom-property environments of the element and of the one it
    /// inherits from, which a preparation that substituted keyframe values against the element was
    /// made under.
    pub(crate) custom_property_environments: [u64; 2],
    pub(crate) cache_preparation: bool,
    /// Whether the preparation substituted keyframe values against the element, so that it holds
    /// only under the custom-property environments its key names.
    pub(crate) preparation_reads_custom_property_environments: bool,
    /// What a preparation is made from where the overlay holds none for the sampled effects.
    pub(crate) preparation_inputs: Option<AnimationPreparationInputs>,
    pub(crate) underlying_longhands: crate::css::style::ViewLonghands<'a>,
    pub(crate) overlay: &'a mut crate::css::animated_overlay::AnimatedOverlay,
    /// What an animation of each custom property composes over, and what a keyframe saying
    /// `initial` takes, indexed by the number the property animates under, less one.
    pub(crate) custom_underlying_values: &'a [RetainedStyleValueData],
    pub(crate) custom_initial_values: &'a [RetainedStyleValueData],
}

struct EffectKeyframes<'a> {
    first_keyframe_index: usize,
    keyframe_count: usize,
    smil_base_value: Option<&'a RetainedStyleValueData>,
    result_of_transition: bool,
}

/// One animated property's effect value, and whether it applies at all.
struct AnimatedProperty {
    value: Option<RetainedStyleValueData>,
    #[cfg(test)]
    start_index: usize,
    #[cfg(test)]
    end_index: usize,
    apply: bool,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiAnimationStyleSheetResourceContext {
    pub base_url: *const u8,
    pub base_url_length: usize,
    pub has_value: bool,
    pub origin_clean: bool,
}

impl FfiAnimationStyleSheetResourceContext {
    const fn empty() -> Self {
        Self {
            base_url: std::ptr::null(),
            base_url_length: 0,
            has_value: false,
            origin_clean: false,
        }
    }
}

struct AnimationDeclaration {
    keyframe_index: usize,
    property_id: u16,
    custom_name_id: u32,
    custom_is_inherited: bool,
    value: RetainedStyleValueData,
    style_sheet_resource_context: FfiAnimationStyleSheetResourceContext,
    use_initial: bool,
    is_transition: bool,
}

struct AnimationPropertyConflictCandidate {
    keyframe_index: usize,
    physical_property_id: u16,
    custom_name_id: u32,
    custom_is_inherited: bool,
    source_property_id: u16,
    source_longhand_id: u16,
    value: RetainedStyleValueData,
    style_sheet_resource_context: FfiAnimationStyleSheetResourceContext,
    use_initial: bool,
    is_transition: bool,
    suppressed_by_important: bool,
}

fn property_is_important(property_id: u16, bitmap: &[u8]) -> bool {
    let Some(index) = property_id
        .checked_sub(crate::css::property_metadata::FIRST_LONGHAND_PROPERTY_ID)
        .map(usize::from)
    else {
        return false;
    };
    bitmap.get(index / 8).is_some_and(|byte| byte & (1 << (index % 8)) != 0)
}

fn animation_property_is_suppressed(is_transition: bool, property_id: u16, important_bitmap: &[u8]) -> bool {
    !is_transition && property_is_important(property_id, important_bitmap)
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FfiAnimationSpecifiedValueSource {
    Value,
    Inherited,
    Initial,
    Underlying,
}

fn animation_specified_value_source(value: &StyleValueData, is_inherited: bool) -> FfiAnimationSpecifiedValueSource {
    let StyleValueData::Keyword { keyword } = value else {
        return FfiAnimationSpecifiedValueSource::Value;
    };

    // https://www.w3.org/TR/css-cascade-4/#inherit
    // If the cascaded value of a property is the inherit keyword, the property's specified and
    // computed values are the inherited value.
    if *keyword == crate::css::style_compute::keyword::INHERIT {
        return FfiAnimationSpecifiedValueSource::Inherited;
    }

    // https://www.w3.org/TR/css-cascade-4/#inherit-initial
    // If the cascaded value of a property is the unset keyword, then if it is an inherited
    // property, this is treated as inherit, and if it is not, this is treated as initial.
    // NB: A `revert` that rolls back to a declaration has taken its value already.
    // FIXME: A custom property rolls back to what a user style sheet declares.
    if matches!(
        *keyword,
        crate::css::style_compute::keyword::UNSET | crate::css::style_compute::keyword::REVERT
    ) {
        return if is_inherited {
            FfiAnimationSpecifiedValueSource::Inherited
        } else {
            FfiAnimationSpecifiedValueSource::Initial
        };
    }

    // https://www.w3.org/TR/css-cascade-4/#initial
    // If the cascaded value of a property is the initial keyword, the property's specified value
    // is its initial value.
    if *keyword == crate::css::style_compute::keyword::INITIAL {
        return FfiAnimationSpecifiedValueSource::Initial;
    }
    if matches!(
        *keyword,
        crate::css::style_compute::keyword::REVERT_LAYER | crate::css::style_compute::keyword::REVERT_RULE
    ) {
        return FfiAnimationSpecifiedValueSource::Underlying;
    }
    FfiAnimationSpecifiedValueSource::Value
}

fn resolve_animation_property_conflicts(
    candidates: &[AnimationPropertyConflictCandidate],
    selected: &mut [bool],
    value_sources: &mut [FfiAnimationSpecifiedValueSource],
) {
    assert_eq!(candidates.len(), selected.len());
    assert_eq!(candidates.len(), value_sources.len());
    selected.fill(false);
    for (candidate, source) in candidates.iter().zip(value_sources.iter_mut()) {
        let is_inherited = if candidate.custom_name_id != 0 {
            candidate.custom_is_inherited
        } else {
            crate::css::property_metadata::property_is_inherited(candidate.physical_property_id)
        };
        *source = animation_specified_value_source(candidate.value.data(), is_inherited);
    }
    let mut winners = std::collections::HashMap::<(usize, u16, u32), usize>::new();
    for (candidate_index, candidate) in candidates.iter().enumerate() {
        let key = (
            candidate.keyframe_index,
            candidate.physical_property_id,
            candidate.custom_name_id,
        );
        let Some(&winner_index) = winners.get(&key) else {
            winners.insert(key, candidate_index);
            selected[candidate_index] = true;
            continue;
        };
        let winner = &candidates[winner_index];
        if candidate.use_initial {
            continue;
        }
        if !winner.use_initial
            && !crate::css::property_metadata::animation_property_is_preferred(
                candidate.source_property_id,
                winner.source_property_id,
            )
        {
            continue;
        }
        selected[winner_index] = false;
        selected[candidate_index] = true;
        winners.insert(key, candidate_index);
    }
}

pub(crate) struct ResolvedAnimationProperty {
    pub(crate) keyframe_index: usize,
    pub(crate) physical_property_id: u16,
    pub(crate) custom_name_id: u32,
    pub(crate) source_longhand_id: u16,
    pub(crate) value: RetainedStyleValueData,
    pub(crate) value_source: FfiAnimationSpecifiedValueSource,
    pub(crate) style_sheet_resource_context: FfiAnimationStyleSheetResourceContext,
    pub(crate) is_transition: bool,
    is_implicit: bool,
}

/// The `SUBSTITUTION_MARK_*` bits of the arbitrary-substitution functions a written value holds.
fn substitution_marks_of(written: &StyleValueData) -> u8 {
    use crate::css::style_compute::{
        SUBSTITUTION_MARK_ATTR, SUBSTITUTION_MARK_CUSTOM_FUNCTION, SUBSTITUTION_MARK_IF, SUBSTITUTION_MARK_INHERIT,
        SUBSTITUTION_MARK_VAR,
    };
    let StyleValueData::Unresolved(unresolved_payload) = written else {
        return 0;
    };
    let unresolved_payload: &UnresolvedPayload = unresolved_payload;
    let presence_var = &unresolved_payload.presence().var;
    let presence_ident = &unresolved_payload.presence().ident;
    let presence_random_item = &unresolved_payload.presence().random_item;
    let presence_attr = &unresolved_payload.presence().attr;
    let presence_if = &unresolved_payload.presence().if_;
    let presence_inherit = &unresolved_payload.presence().inherit;
    let presence_dashed_function = &unresolved_payload.presence().dashed_function;
    [
        (
            *presence_var || *presence_ident || *presence_random_item,
            SUBSTITUTION_MARK_VAR,
        ),
        (*presence_attr, SUBSTITUTION_MARK_ATTR),
        (*presence_if, SUBSTITUTION_MARK_IF),
        (*presence_inherit, SUBSTITUTION_MARK_INHERIT),
        (*presence_dashed_function, SUBSTITUTION_MARK_CUSTOM_FUNCTION),
    ]
    .into_iter()
    .filter(|&(present, _)| present)
    .fold(0, |marks, (_, mark)| marks | mark)
}

/// A random function's sharing value whose base value the element or document draws.
pub(crate) struct AnimationUnfixedRandomSharing {
    /// The sharing value, which keys its base value.
    pub(crate) source: *const StyleValueData,
    pub(crate) name: Vec<u16>,
    pub(crate) element_shared: bool,
}

fn resolve_animation_declarations(
    declarations: &[AnimationDeclaration],
    effects: &[EffectKeyframes<'_>],
    keyframes: Vec<AnimationKeyframePlan>,
    writing_mode: u8,
    direction: u8,
    important_property_bitmap: &[u8],
    declared_below_author_styles: &dyn Fn(u16) -> Option<(u16, RetainedStyleValueData)>,
) -> ResolvedAnimationDeclarations {
    let mut candidates = Vec::new();
    let mut reverts_author_styles = false;
    for declaration in declarations {
        assert!(
            declaration.value.optional_data().is_some(),
            "animation declaration value must not be null"
        );
        if declaration.custom_name_id != 0 {
            candidates.push(AnimationPropertyConflictCandidate {
                keyframe_index: declaration.keyframe_index,
                physical_property_id: declaration.property_id,
                custom_name_id: declaration.custom_name_id,
                custom_is_inherited: declaration.custom_is_inherited,
                source_property_id: declaration.property_id,
                source_longhand_id: declaration.property_id,
                value: declaration.value.clone(),
                style_sheet_resource_context: declaration.style_sheet_resource_context,
                use_initial: declaration.use_initial,
                is_transition: declaration.is_transition,
                // NB: Custom properties already passed the importance check when selecting intervals.
                suppressed_by_important: false,
            });
            continue;
        }
        crate::css::style_compute::expand_shorthands_with(
            declaration.property_id,
            &declaration.value,
            false,
            &mut |longhand_id, data, _| {
                let physical_property_id =
                    crate::css::style_compute::map_logical_alias_to_physical(longhand_id, writing_mode, direction);
                // https://drafts.csswg.org/css-cascade-5/#default
                // Rolls back the cascaded value to the user level, so that the specified value is calculated as if no
                // author-origin rules were specified for this property on this element. For the purpose of revert, this
                // origin includes the Animation origin.
                let reverts = matches!(
                    data.data(),
                    StyleValueData::Keyword {
                        keyword: crate::css::style_compute::keyword::REVERT
                    }
                );
                reverts_author_styles |= reverts;
                let reverted = reverts
                    .then(|| declared_below_author_styles(physical_property_id))
                    .flatten();
                let (source_longhand_id, value) = reverted.unwrap_or_else(|| (longhand_id, data.clone_retained()));
                candidates.push(AnimationPropertyConflictCandidate {
                    keyframe_index: declaration.keyframe_index,
                    physical_property_id,
                    custom_name_id: 0,
                    custom_is_inherited: false,
                    source_property_id: declaration.property_id,
                    source_longhand_id,
                    value,
                    style_sheet_resource_context: if reverts {
                        FfiAnimationStyleSheetResourceContext::empty()
                    } else {
                        declaration.style_sheet_resource_context
                    },
                    use_initial: declaration.use_initial,
                    is_transition: declaration.is_transition,
                    // OPTIMIZATION: Values resulting from animations other than CSS transitions
                    // are overridden by important properties, so there is no need to compute or
                    // evaluate them.
                    suppressed_by_important: animation_property_is_suppressed(
                        declaration.is_transition,
                        physical_property_id,
                        important_property_bitmap,
                    ),
                });
            },
        );
    }

    let mut selected = vec![false; candidates.len()];
    let mut value_sources = vec![FfiAnimationSpecifiedValueSource::Value; candidates.len()];
    resolve_animation_property_conflicts(&candidates, &mut selected, &mut value_sources);
    let mut properties = Vec::new();
    for ((candidate, selected), value_source) in candidates.into_iter().zip(selected).zip(value_sources) {
        if selected && !candidate.suppressed_by_important {
            properties.push(ResolvedAnimationProperty {
                keyframe_index: candidate.keyframe_index,
                physical_property_id: candidate.physical_property_id,
                custom_name_id: candidate.custom_name_id,
                source_longhand_id: candidate.source_longhand_id,
                value: candidate.value,
                value_source,
                style_sheet_resource_context: candidate.style_sheet_resource_context,
                is_transition: candidate.is_transition,
                is_implicit: candidate.use_initial,
            });
        }
    }
    let mut value_plans = Vec::new();
    for (effect_index, effect) in effects.iter().enumerate() {
        let keyframe_end = effect
            .first_keyframe_index
            .checked_add(effect.keyframe_count)
            .expect("animation keyframe range must not overflow");
        assert!(keyframe_end <= keyframes.len());
        let mut properties_by_id = std::collections::BTreeMap::<(u16, u32), Vec<usize>>::new();
        for (index, property) in properties.iter().enumerate() {
            if (effect.first_keyframe_index..keyframe_end).contains(&property.keyframe_index) {
                properties_by_id
                    .entry((property.physical_property_id, property.custom_name_id))
                    .or_default()
                    .push(index);
            }
        }
        for ((property_id, custom_name_id), mut property_indices) in properties_by_id {
            if property_indices.len() < 2
                || (custom_name_id == 0
                    && !(crate::css::property_metadata::FIRST_LONGHAND_PROPERTY_ID
                        ..=crate::css::property_metadata::LAST_LONGHAND_PROPERTY_ID)
                        .contains(&property_id))
            {
                continue;
            }
            property_indices.sort_by_key(|index| properties[*index].keyframe_index);
            // NB: Compute the SVG base length like a keyframe value, in its own group so it cannot
            //     override a keyframe. It supplies the underlying value below the first SMIL effect.
            let smil_base_index = effect.smil_base_value.map(|value| {
                let index = properties.len();
                properties.push(ResolvedAnimationProperty {
                    keyframe_index: keyframes.len() + effect_index,
                    physical_property_id: property_id,
                    source_longhand_id: property_id,
                    custom_name_id: 0,
                    value: value.clone(),
                    value_source: FfiAnimationSpecifiedValueSource::Value,
                    style_sheet_resource_context: FfiAnimationStyleSheetResourceContext::empty(),
                    is_transition: false,
                    is_implicit: false,
                });
                index
            });
            value_plans.push(AnimationValuePlan {
                smil_base_index,
                property_id,
                custom_name_id,
                result_of_transition: effect.result_of_transition,
                effect_index,
                property_indices,
            });
        }
    }

    let mut uses_tree_counting_function = false;
    let mut container_relative_length_unit_mask = 0;
    let mut font_metric_reads = FontMetricReads::default();
    let mut needs_document_base_url = false;
    let mut random_sharing_sources = Vec::new();
    for property in &properties {
        if property.value_source != FfiAnimationSpecifiedValueSource::Value {
            continue;
        }
        if property.custom_name_id != 0 {
            continue;
        }
        let value = property.value.data();
        if matches!(
            value,
            StyleValueData::Unresolved { .. } | StyleValueData::PendingSubstitution { .. }
        ) {
            continue;
        }
        let dependencies = crate::css::style_compute::external_value_dependencies(value);
        uses_tree_counting_function |= dependencies.uses_tree_counting_function;
        container_relative_length_unit_mask |= dependencies.container_relative_length_unit_mask;
        // NB: A font-size reads the parent's font, and an `lh` in a line-height the parent's line height, which a
        //     `normal` one takes from the parent's font. Any other length reads the element's own font.
        if dependencies.font_metric_relative_length {
            match property.physical_property_id {
                crate::css::property_metadata::property_id::FONT_SIZE => font_metric_reads.parent = true,
                crate::css::property_metadata::property_id::LINE_HEIGHT => {
                    let (line_height_reads, glyph_metric_reads) =
                        crate::css::style_compute::font_metric_length_reads(value);
                    font_metric_reads.parent |= line_height_reads;
                    font_metric_reads.own |= glyph_metric_reads;
                }
                _ => font_metric_reads.own = true,
            }
        }
        font_metric_reads.root |= dependencies.root_font_reads == crate::css::style_compute::RootFontReads::Metrics;
        needs_document_base_url |= dependencies.needs_document_base_url;
        if dependencies.has_unfixed_random_sharing {
            crate::css::style_compute::collect_unfixed_random_sharings_in_value(value, &mut random_sharing_sources);
        }
    }
    let unfixed_random_sharings = random_sharing_sources
        .into_iter()
        .map(|source| {
            let sharing = unsafe { &*source };
            let StyleValueData::RandomValueSharing(random_value_sharing_payload) = sharing else {
                unreachable!();
            };
            let RandomValueSharingPayload { has_name, name, .. } = &**random_value_sharing_payload;
            AnimationUnfixedRandomSharing {
                source,
                name: if *has_name { name.units().to_vec() } else { Vec::new() },
                element_shared: crate::css::style_compute::random_caching_key(sharing).1,
            }
        })
        .collect();
    ResolvedAnimationDeclarations {
        properties,
        keyframes,
        value_plans,
        uses_tree_counting_function,
        container_relative_length_unit_mask,
        font_metric_reads,
        needs_document_base_url,
        unfixed_random_sharings,
        reverts_author_styles,
        ..ResolvedAnimationDeclarations::default()
    }
}

/// The declarations of the effects an element samples, resolved into what the animation core
/// interpolates.
#[derive(Default)]
pub(crate) struct ResolvedAnimationDeclarations {
    pub(crate) properties: Vec<ResolvedAnimationProperty>,
    /// The base URLs the properties' resource contexts point into.
    _base_urls: Vec<std::sync::Arc<[u8]>>,
    keyframes: Vec<AnimationKeyframePlan>,
    value_plans: Vec<AnimationValuePlan>,
    pub(crate) uses_tree_counting_function: bool,
    pub(crate) container_relative_length_unit_mask: u8,
    pub(crate) font_metric_reads: FontMetricReads,
    pub(crate) needs_document_base_url: bool,
    pub(crate) unfixed_random_sharings: Vec<AnimationUnfixedRandomSharing>,
    /// Whether a value is what the rules below the author ones declare, which the element's own style may not show.
    pub(crate) reverts_author_styles: bool,
}

struct AnimationValuePlan {
    smil_base_index: Option<usize>,
    property_id: u16,
    custom_name_id: u32,
    result_of_transition: bool,
    effect_index: usize,
    property_indices: Vec<usize>,
}

struct AnimationKeyframePlan {
    key: i64,
    easing: Easing,
    composite: FfiCompositeOperation,
}

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FfiCompositeOperation {
    Replace,
    Add,
    Accumulate,
}

/// https://drafts.csswg.org/web-animations-2/#iteration-composite-operation
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IterationCompositeOperation {
    Replace,
    Accumulate,
}

fn accepted_range(property_id: u16, value_type: u8, range_overrides: &[NumericRangeOverride]) -> Option<(f64, f64)> {
    if let Some(range) = range_overrides.iter().find(|range| range.value_type == value_type) {
        return Some((range.min, range.max));
    }
    if property_id == crate::css::property_metadata::property_id::CUSTOM {
        return None;
    }
    property_numeric_ranges(property_id)
        .iter()
        .find(|range| range.value_type == value_type)
        .map(|range| (range.min, range.max))
}

fn clamp_to_range(value: f64, range: Option<(f64, f64)>) -> f64 {
    let Some((min, max)) = range else {
        return value;
    };
    if value < min {
        min
    } else if value > max {
        max
    } else {
        value
    }
}

fn interpolate_f64(from: f64, to: f64, delta: f64, range: Option<(f64, f64)>) -> f64 {
    // NB: The difference of two infinite values isn't a number.
    let value = if from == to { from } else { from + (to - from) * delta };
    clamp_to_range(value, range)
}

fn interpolate_i32(from: i32, to: i32, delta: f64, range: Option<(f64, f64)>) -> i32 {
    // https://drafts.csswg.org/css-values-4/#combine-integers
    // Interpolation of <integer> is defined as Vresult = round((1 - p) × VA + p × VB);
    // that is, interpolation happens in the real number space as for <number>s, and the result is converted to an <integer> by rounding to the nearest integer.
    let value = interpolate_f64(f64::from(from), f64::from(to), delta, None);
    // https://drafts.csswg.org/css-values-4/#integers
    // Unless otherwise specified, in the CSS specifications rounding to the nearest integer requires rounding in the
    // direction of +∞ when the fractional portion is exactly 0.5. (For example, 1.5 rounds to 2, while -1.5 rounds to
    // -1.)
    clamp_to_range((value + 0.5).floor(), range) as i32
}

// https://drafts.csswg.org/css-borders-4/#normalized-superellipse-half-corner
fn normalized_super_ellipse_half_corner(s: f64) -> f64 {
    //  To compute the normalized superellipse half corner given a superellipse parameter s, return the first matching statement, switching on s:

    // -∞ Return 0.
    if s == f64::NEG_INFINITY {
        return 0.0;
    }

    // ∞ Return 1.
    if s == f64::INFINITY {
        return 1.0;
    }

    // Otherwise
    // 1. Let k be 0.5^abs(s).
    let k = math::pow(0.5_f64, s.abs());

    // 2. Let convexHalfCorner be 0.5^k.
    let convex_half_corner = math::pow(0.5_f64, k);

    // 3. If s is less than 0, return 1 - convexHalfCorner.
    if s < 0.0 {
        return 1.0 - convex_half_corner;
    }

    // 4. Return convexHalfCorner.
    convex_half_corner
}

fn interpolation_value_to_super_ellipse_parameter(interpolation_value: f64) -> f64 {
    // To convert a <number [0,1]> interpolationValue back to a superellipse parameter, switch on interpolationValue:

    // 0 Return -∞.
    if interpolation_value == 0.0 {
        return f64::NEG_INFINITY;
    }

    // 0.5 Return 0.
    if interpolation_value == 0.5 {
        return 0.0;
    }

    // 1 Return ∞.
    if interpolation_value == 1.0 {
        return f64::INFINITY;
    }

    // Otherwise
    // 1. Let convexHalfCorner be interpolationValue.
    let mut convex_half_corner = interpolation_value;

    // 2. If interpolationValue is less than 0.5, set convexHalfCorner to 1 - interpolationValue.
    if interpolation_value < 0.5 {
        convex_half_corner = 1.0 - interpolation_value;
    }

    // 3. Let k be ln(0.5) / ln(convexHalfCorner).
    let k = math::log(0.5_f64) / math::log(convex_half_corner);

    // 4. Let s be log2(k).
    let mut s = math::log2(k);

    // AD-HOC: The logs above can introduce slight inaccuracies, this can interfere with the behaviour of
    //         serializing superellipse style values as their equivalent keywords as that relies on exact
    //         equality. To mitigate this we simply round to a whole number if we are sufficiently near
    if (s.round() - s).abs() < f64::from(f32::EPSILON) {
        s = s.round();
    }

    // 5. If interpolationValue is less than 0.5, return -s.
    if interpolation_value < 0.5 {
        return -s;
    }

    // 6. Return s.
    s
}

fn angle_to_degrees(value: f64, unit: u8) -> Option<f64> {
    let ratio = match unit {
        0 => 1.0,
        1 => 0.9,
        2 => 57.295_779_513_082_32,
        3 => 360.0,
        _ => return None,
    };
    Some(value * ratio)
}

fn owned(value: StyleValueData) -> AnimationValueResult {
    handled_retained_value(RetainedStyleValueData::from_arc(StyleValueArc::new(value)))
}

fn not_handled() -> AnimationValueResult {
    AnimationValueResult {
        value: None,
        handled: false,
    }
}

fn handled_without_value() -> AnimationValueResult {
    AnimationValueResult {
        value: None,
        handled: true,
    }
}

fn handled_retained_value(value: RetainedStyleValueData) -> AnimationValueResult {
    AnimationValueResult {
        value: Some(value),
        handled: true,
    }
}

/// A handled result holding another reference to `value`.
///
/// # Safety
/// `value` must live in a shared style value allocation.
unsafe fn handled_borrowed_value(value: &StyleValueData) -> AnimationValueResult {
    // SAFETY: The caller guarantees a shared allocation, which the new reference keeps alive.
    handled_retained_value(unsafe {
        RetainedStyleValueData::from_retained_pointer(crate::css::style_value::retain_style_value(value))
    })
}

/// A handled result holding a copy of `value`, which may live outside of a shared style value allocation.
fn handled_copied_value(value: &StyleValueData) -> AnimationValueResult {
    handled_retained_value(RetainedStyleValueData::from_owned(value.clone()))
}

fn discrete_value(
    context: Option<&FfiAnimationContext>,
    from: &StyleValueData,
    to: &StyleValueData,
    delta: f64,
) -> AnimationValueResult {
    if !context.is_some_and(|context| context.allow_discrete) {
        return handled_without_value();
    }
    let value = if delta < 0.5 { from } else { to };
    unsafe { handled_borrowed_value(value) }
}

fn interpolate_visibility(
    context: Option<&FfiAnimationContext>,
    from: &StyleValueData,
    to: &StyleValueData,
    delta: f64,
) -> AnimationValueResult {
    let (StyleValueData::Keyword { keyword: from_keyword }, StyleValueData::Keyword { keyword: to_keyword }) =
        (from, to)
    else {
        return not_handled();
    };

    if from_keyword == to_keyword {
        return handled_copied_value(from);
    }

    // https://drafts.csswg.org/web-animations-1/#animating-visibility
    // For the visibility property, visible is interpolated as a discrete step where values of p between 0 and 1 map to visible and other values of p map to the closer endpoint.
    // If neither value is visible, then discrete animation is used.
    let visible = crate::css::style_compute::keyword::VISIBLE;
    if *from_keyword == visible || *to_keyword == visible {
        let value = if delta <= 0.0 {
            from
        } else if delta >= 1.0 {
            to
        } else if *from_keyword == visible {
            from
        } else {
            to
        };
        return handled_copied_value(value);
    }

    discrete_value(context, from, to, delta)
}

fn interpolate_content_visibility(
    context: Option<&FfiAnimationContext>,
    from: &StyleValueData,
    to: &StyleValueData,
    delta: f64,
) -> AnimationValueResult {
    let (StyleValueData::Keyword { keyword: from_keyword }, StyleValueData::Keyword { keyword: to_keyword }) =
        (from, to)
    else {
        return not_handled();
    };

    if from_keyword == to_keyword {
        return handled_copied_value(from);
    }

    // https://drafts.csswg.org/css-contain/#content-visibility-animation
    // In general, the content-visibility property’s animation type is discrete.
    // However, similar to interpolation of visibility, during interpolation between hidden and any other content-visibility value,
    // p values between 0 and 1 map to the non-hidden value.
    let hidden = crate::css::style_compute::keyword::HIDDEN;
    if *from_keyword == hidden || *to_keyword == hidden {
        if !context.is_some_and(|context| context.allow_discrete) {
            return handled_without_value();
        }
        let value = if delta <= 0.0 {
            from
        } else if delta >= 1.0 || *from_keyword == hidden {
            to
        } else {
            from
        };
        return handled_copied_value(value);
    }

    discrete_value(context, from, to, delta)
}

fn interpolate_display(
    context: Option<&FfiAnimationContext>,
    from: &StyleValueData,
    to: &StyleValueData,
    delta: f64,
) -> AnimationValueResult {
    let (StyleValueData::Display { raw: from_raw }, StyleValueData::Display { raw: to_raw }) = (from, to) else {
        return not_handled();
    };

    if from_raw == to_raw {
        return handled_copied_value(from);
    }

    // https://drafts.csswg.org/css-display-4/#display-animation
    // In general, the display property’s animation type is discrete. However, similar to interpolation of
    // visibility (see Web Animations §  Animation of visibility), during interpolation between none and any
    // other display value, p values between 0 and 1 map to the non-none value. Additionally, the element is
    // inert as long as its display value would compute to none when ignoring the Transitions and Animations
    // cascade origins.
    // FIXME: Implement the inertness portion of this.
    let from_is_none = crate::css::style_compute::display_is_none(*from_raw);
    let to_is_none = crate::css::style_compute::display_is_none(*to_raw);
    if from_is_none || to_is_none {
        if !context.is_some_and(|context| context.allow_discrete) {
            return handled_without_value();
        }
        let value = if delta <= 0.0 {
            from
        } else if delta >= 1.0 || from_is_none {
            to
        } else {
            from
        };
        return handled_copied_value(value);
    }

    discrete_value(context, from, to, delta)
}

fn decode_scale_components(value: &StyleValueData) -> Option<Vec<f64>> {
    if matches!(value, StyleValueData::Keyword { keyword } if *keyword == crate::css::style_compute::none_keyword()) {
        return Some(vec![1.0, 1.0]);
    }
    let StyleValueData::Transformation(transformation_payload) = value else {
        return None;
    };
    let TransformationPayload { values, .. } = &**transformation_payload;
    if !matches!(values.as_slice().len(), 2 | 3) {
        return None;
    }
    values
        .as_slice()
        .iter()
        .map(|value| match value.data() {
            StyleValueData::Number { value } => Some(*value),
            StyleValueData::Percentage { value } => Some(*value / 100.0),
            calculated @ StyleValueData::Calculated { .. } => {
                crate::css::calc::resolve_calculated_number_without_context(calculated).or_else(|| {
                    crate::css::calc::resolve_calculated_percentage_without_context(calculated)
                        .map(|value| value / 100.0)
                })
            }
            _ => None,
        })
        .collect::<Option<Vec<_>>>()
}

fn interpolate_scale(from: &StyleValueData, to: &StyleValueData, delta: f64) -> AnimationValueResult {
    let none = crate::css::style_compute::none_keyword();
    if matches!(from, StyleValueData::Keyword { keyword } if *keyword == none)
        && matches!(to, StyleValueData::Keyword { keyword } if *keyword == none)
    {
        return handled_copied_value(from);
    }

    // https://drafts.csswg.org/css-transforms-2/#propdef-scale
    // Animation type: by computed value, but see below for none
    // The scale property accepts 1-3 values, each specifying a scale along one axis, in order X, Y, then Z.
    // If the Y value is not given, then it defaults to being the same as the X value.
    // If the Z value is not given, then it defaults to 1.
    // A <percentage> is equivalent to a <number>, for example scale: 100% is equivalent to scale: 1. Numbers are used
    // during serialization of specified and computed values.
    // When translate, rotate or scale are animating or transitioning, and the from value or to value (but not both) is
    // none, the value none is replaced by the equivalent identity value (0px for translate, 0deg for rotate, 1 for scale).
    let (Some(mut from), Some(mut to)) = (decode_scale_components(from), decode_scale_components(to)) else {
        return not_handled();
    };
    let is_3d = from.len() == 3 || to.len() == 3;
    if is_3d {
        from.resize(3, 1.0);
        to.resize(3, 1.0);
    }
    let values = from
        .into_iter()
        .zip(to)
        .map(|(from, to)| retained_number(interpolate_f64(from, to, delta, None)))
        .collect();
    owned(StyleValueData::Transformation(StyleValueBox::new(
        TransformationPayload {
            property: crate::css::property_metadata::property_id::SCALE,
            transform_function: if is_3d {
                TRANSFORM_FUNCTION_SCALE_3D
            } else {
                TRANSFORM_FUNCTION_SCALE
            },
            values: RetainedStyleValueDataList::from_retained_values(values),
            matrix_values: crate::css::style_value::RetainedStyleValueDataList::from_retained_values(Vec::new()),
        },
    )))
}

/// https://drafts.csswg.org/css-values-5/#sizing-property
fn is_sizing_property(property_id: u16) -> bool {
    use crate::css::property_metadata::property_id;
    matches!(
        property_id,
        property_id::WIDTH
            | property_id::HEIGHT
            | property_id::MIN_WIDTH
            | property_id::MIN_HEIGHT
            | property_id::MAX_WIDTH
            | property_id::MAX_HEIGHT
            | property_id::INLINE_SIZE
            | property_id::BLOCK_SIZE
            | property_id::MIN_INLINE_SIZE
            | property_id::MIN_BLOCK_SIZE
            | property_id::MAX_INLINE_SIZE
            | property_id::MAX_BLOCK_SIZE
            | property_id::FLEX_BASIS
    )
}

/// NB: Combines two sizes where one is a sizing keyword or a calc-size(), as calc-size() values, or returns None
///     where they cannot combine that way.
/// https://drafts.csswg.org/css-sizing-4/#interpolate-calc-size
fn combine_calc_size(
    context: Option<&FfiAnimationContext>,
    from: &StyleValueData,
    to: &StyleValueData,
    combine: impl FnOnce(
        Arc<crate::css::calc::CalcNode>,
        Arc<crate::css::calc::CalcNode>,
    ) -> Option<(Arc<crate::css::calc::CalcNode>, crate::css::calc::FfiNumericType)>,
) -> Option<StyleValueData> {
    use crate::css::css_enums::keyword;

    #[derive(PartialEq)]
    enum Kind {
        Keyword,
        CalcSize,
        LengthPercentage,
    }
    let kind = |value: &StyleValueData| match value {
        StyleValueData::Keyword {
            keyword:
                keyword::AUTO
                | keyword::MIN_CONTENT
                | keyword::MAX_CONTENT
                | keyword::FIT_CONTENT
                | keyword::STRETCH
                | keyword::CONTENT,
        } => Some(Kind::Keyword),
        value if crate::css::calc_size::calc_size_arguments(value).is_some() => Some(Kind::CalcSize),
        StyleValueData::Length { .. } | StyleValueData::Percentage { .. } | StyleValueData::Calculated { .. } => {
            Some(Kind::LengthPercentage)
        }
        _ => None,
    };
    let (from_kind, to_kind) = (kind(from)?, kind(to)?);
    // NB: Two keywords never interpolate: the same keyword stays itself, and different keywords are not compatible.
    if from_kind == to_kind && from_kind != Kind::CalcSize {
        return None;
    }
    // https://drafts.csswg.org/css-sizing-4/#valdef-interpolate-size-allow-keywords
    // Sizing values can also be combined if one of them is an <size-keyword> and the other is a <length-percentage>.
    let keyword_and_length =
        [&from_kind, &to_kind].contains(&&Kind::Keyword) && [&from_kind, &to_kind].contains(&&Kind::LengthPercentage);
    if keyword_and_length && !context.is_some_and(|context| context.allow_keyword_size_interpolation) {
        return None;
    }

    // Treat the non-calc-size() value as calc-size(any, value) if the value is a <calc-sum> or as
    // calc-size(value, size) otherwise.
    let any = StyleValueData::Keyword { keyword: keyword::ANY };
    let prepared = |value: &StyleValueData, kind: &Kind| -> Option<(StyleValueData, Arc<crate::css::calc::CalcNode>)> {
        match kind {
            Kind::Keyword => Some((value.clone(), Arc::new(crate::css::calc::CalcNode::SizeKeyword))),
            Kind::LengthPercentage => Some((any.clone(), length_percentage_calculation_node(value)?)),
            Kind::CalcSize => prepared_calc_size(value),
        }
    };
    let (from_basis, from_calculation) = prepared(from, &from_kind)?;
    let (to_basis, to_calculation) = prepared(to, &to_kind)?;
    let basis = if from_basis == to_basis || to_basis == any {
        from_basis
    } else if from_basis == any {
        to_basis
    } else {
        return None;
    };
    let (calculation, resolved_type) = combine(from_calculation, to_calculation)?;
    let calculation = crate::css::calc::length_percentage_calculated_style_value(calculation, resolved_type);
    Some(crate::css::calc_size::calc_size_function(basis, calculation))
}

/// A calc-size() prepared for interpolation, as its basis and its calculation, with any basis other than a sizing
/// keyword or any substituted into the calculation.
/// https://drafts.csswg.org/css-values-5/#calc-size-prepared-for-interpolation
fn prepared_calc_size(value: &StyleValueData) -> Option<(StyleValueData, Arc<crate::css::calc::CalcNode>)> {
    let (basis, calculation) = crate::css::calc_size::calc_size_arguments(value)?;
    let calculation = length_percentage_calculation_node(calculation)?;
    match basis {
        StyleValueData::Keyword { .. } => Some((basis.clone(), calculation)),
        // A nested calc-size() stands for its own calculation, against its own basis.
        StyleValueData::Function { .. } => {
            let (inner_basis, inner_calculation) = prepared_calc_size(basis)?;
            Some((
                inner_basis,
                crate::css::calc::replace_size_keyword(&calculation, &inner_calculation)?,
            ))
        }
        // A <calc-sum> basis with no percentage present is substituted into the calculation, leaving a basis of
        // any. Any other <calc-sum> basis is replaced with 100%, after being de-percentified and substituted.
        basis => {
            let basis_calculation = length_percentage_calculation_node(basis)?;
            if !basis_calculation.contains_percentage() {
                return Some((
                    StyleValueData::Keyword {
                        keyword: crate::css::css_enums::keyword::ANY,
                    },
                    crate::css::calc::replace_size_keyword(&calculation, &basis_calculation)?,
                ));
            }
            let de_percentified = crate::css::calc::de_percentify_calc_size_calculation(&basis_calculation)?;
            Some((
                StyleValueData::Percentage { value: 100.0 },
                crate::css::calc::replace_size_keyword(&calculation, &de_percentified)?,
            ))
        }
    }
}

fn length_percentage_calculation_node(value: &StyleValueData) -> Option<Arc<crate::css::calc::CalcNode>> {
    match value {
        StyleValueData::Length { value, unit } => Some(Arc::new(crate::css::calc::CalcNode::Numeric(
            crate::css::calc::CalcNumericValue::Length {
                value: *value,
                unit: *unit,
            },
        ))),
        StyleValueData::Percentage { value } => Some(Arc::new(crate::css::calc::CalcNode::Numeric(
            crate::css::calc::CalcNumericValue::Percentage(*value),
        ))),
        StyleValueData::Calculated(calculated_payload) => {
            let CalculatedPayload { rust_calculation, .. } = &**calculated_payload;
            Some(rust_calculation.node_arc())
        }
        _ => None,
    }
}

fn numeric_calculation_node(value: &StyleValueData) -> Option<Arc<crate::css::calc::CalcNode>> {
    let numeric = match value {
        StyleValueData::Number { value } => crate::css::calc::CalcNumericValue::Number {
            value: *value,
            number_type: 0,
        },
        StyleValueData::Integer { value } => crate::css::calc::CalcNumericValue::Number {
            value: *value as f64,
            number_type: 2,
        },
        StyleValueData::Angle { value, unit } => crate::css::calc::CalcNumericValue::Angle {
            value: *value,
            unit: *unit,
        },
        StyleValueData::Flex { value, unit } => crate::css::calc::CalcNumericValue::Flex {
            value: *value,
            unit: *unit,
        },
        StyleValueData::Frequency { value, unit } => crate::css::calc::CalcNumericValue::Frequency {
            value: *value,
            unit: *unit,
        },
        StyleValueData::Length { value, unit } => crate::css::calc::CalcNumericValue::Length {
            value: *value,
            unit: *unit,
        },
        StyleValueData::Percentage { value } => crate::css::calc::CalcNumericValue::Percentage(*value),
        StyleValueData::Resolution { value, unit } => crate::css::calc::CalcNumericValue::Resolution {
            value: *value,
            unit: *unit,
        },
        StyleValueData::Time { value, unit } => crate::css::calc::CalcNumericValue::Time {
            value: *value,
            unit: *unit,
        },
        StyleValueData::Calculated(calculated_payload) => {
            let CalculatedPayload { rust_calculation, .. } = &**calculated_payload;
            return Some(rust_calculation.node_arc());
        }
        _ => return None,
    };
    Some(Arc::new(crate::css::calc::CalcNode::Numeric(numeric)))
}

struct AnimationCalculationContext<'a> {
    resolve_as_is_number: bool,
    resolve_as_base: u8,
    has_percentages_resolve_as: bool,
    percentages_resolve_as: u8,
    resolve_numbers_as_integers: bool,
    accepted_ranges: &'a RetainedNumericRangeList,
}

fn animation_calculation_context(value: &StyleValueData) -> Option<AnimationCalculationContext<'_>> {
    let StyleValueData::Calculated(calculated_payload) = value else {
        return None;
    };
    let CalculatedPayload {
        resolve_as_is_number,
        resolve_as_base,
        has_percentages_resolve_as,
        percentages_resolve_as,
        resolve_numbers_as_integers,
        accepted_ranges,
        ..
    } = &**calculated_payload;
    Some(AnimationCalculationContext {
        resolve_as_is_number: *resolve_as_is_number,
        resolve_as_base: *resolve_as_base,
        has_percentages_resolve_as: *has_percentages_resolve_as,
        percentages_resolve_as: *percentages_resolve_as,
        resolve_numbers_as_integers: *resolve_numbers_as_integers,
        accepted_ranges,
    })
}

fn retained_calculation(
    calculation: Arc<crate::css::calc::CalcNode>,
    resolved_type: crate::css::calc::FfiNumericType,
    context: &AnimationCalculationContext<'_>,
) -> RetainedStyleValueData {
    RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Calculated(StyleValueBox::new(
        CalculatedPayload {
            rust_calculation: crate::css::calc::CalcNodeHandle::from_arc(calculation),
            resolve_as_is_number: context.resolve_as_is_number,
            resolve_as_base: context.resolve_as_base,
            resolved_type,
            has_percentages_resolve_as: context.has_percentages_resolve_as,
            percentages_resolve_as: context.percentages_resolve_as,
            resolve_numbers_as_integers: context.resolve_numbers_as_integers,
            accepted_ranges: context.accepted_ranges.clone(),
        },
    ))))
}

fn retained_length_percentage_calculation(
    calculation: Arc<crate::css::calc::CalcNode>,
    resolved_type: crate::css::calc::FfiNumericType,
    range_overrides: &[NumericRangeOverride],
) -> RetainedStyleValueData {
    let range = |value_type: u8| {
        range_overrides
            .iter()
            .find(|range| range.value_type == value_type)
            .map(|range| (range.min, range.max))
    };
    let value = match &*calculation {
        crate::css::calc::CalcNode::Numeric(crate::css::calc::CalcNumericValue::Length { value, unit }) => {
            StyleValueData::Length {
                value: clamp_to_range(*value, range(VALUE_TYPE_LENGTH)),
                unit: *unit,
            }
        }
        crate::css::calc::CalcNode::Numeric(crate::css::calc::CalcNumericValue::Percentage(value)) => {
            StyleValueData::Percentage {
                value: clamp_to_range(*value, range(VALUE_TYPE_PERCENTAGE)),
            }
        }
        _ => {
            let mut value = crate::css::calc::length_percentage_calculated_style_value(calculation, resolved_type);
            if let StyleValueData::Calculated(calculated_payload) = &mut value {
                let CalculatedPayload { accepted_ranges, .. } = &mut **calculated_payload;
                *accepted_ranges = crate::css::style_value::RetainedNumericRangeList::from_numeric_ranges(
                    [VALUE_TYPE_LENGTH, VALUE_TYPE_PERCENTAGE]
                        .into_iter()
                        .filter_map(|value_type| range(value_type).map(|(min, max)| (value_type, min, max))),
                );
            }
            value
        }
    };
    RetainedStyleValueData::from_arc(StyleValueArc::new(value))
}

fn interpolate_translate_component(
    property_id: u16,
    from: &StyleValueData,
    to: &StyleValueData,
    delta: f64,
) -> Option<RetainedStyleValueData> {
    let direct = interpolate_scalar_value(property_id, from, to, delta, &[]);
    if let Some(value) = direct.into_value() {
        return Some(value);
    }

    // https://drafts.csswg.org/css-values-4/#combine-mixed
    // The computed value of a percentage-dimension mix is defined as
    // a computed percentage if the dimension component is zero
    let dimension_component_is_zero = match (from, to) {
        (StyleValueData::Length { value, .. }, StyleValueData::Percentage { .. }) => *value * (1.0 - delta) == 0.0,
        (StyleValueData::Percentage { .. }, StyleValueData::Length { value, .. }) => *value * delta == 0.0,
        _ => false,
    };
    if dimension_component_is_zero {
        let percentage = match (from, to) {
            (StyleValueData::Length { .. }, StyleValueData::Percentage { value }) => *value * delta,
            (StyleValueData::Percentage { value }, StyleValueData::Length { .. }) => *value * (1.0 - delta),
            _ => unreachable!(),
        };
        let value =
            RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Percentage { value: percentage }));
        return Some(value);
    }

    let from = length_percentage_calculation_node(from)?;
    let to = length_percentage_calculation_node(to)?;
    let (calculation, resolved_type) = crate::css::calc::interpolate_length_percentage_calculations(from, to, delta)?;
    Some(retained_length_percentage_calculation(calculation, resolved_type, &[]))
}

fn decode_translate_components(value: &StyleValueData) -> Option<Vec<RetainedStyleValueData>> {
    if matches!(value, StyleValueData::Keyword { keyword } if *keyword == crate::css::style_compute::none_keyword()) {
        return Some(vec![retained_zero_px(), retained_zero_px()]);
    }
    let StyleValueData::Transformation(transformation_payload) = value else {
        return None;
    };
    let TransformationPayload { values, .. } = &**transformation_payload;
    if !matches!(values.as_slice().len(), 2 | 3) {
        return None;
    }
    Some(
        values
            .as_slice()
            .iter()
            .map(|value| value.clone_retained())
            .collect::<Vec<_>>(),
    )
}

fn interpolate_translate(from: &StyleValueData, to: &StyleValueData, delta: f64) -> AnimationValueResult {
    let none = crate::css::style_compute::none_keyword();
    if matches!(from, StyleValueData::Keyword { keyword } if *keyword == none)
        && matches!(to, StyleValueData::Keyword { keyword } if *keyword == none)
    {
        return handled_copied_value(from);
    }

    // https://drafts.csswg.org/css-transforms-2/#propdef-translate
    // Animation type: by computed value, but see below for none
    // The translate property accepts 1-3 values, each specifying a translation against one axis, in the order X, Y,
    // then Z. When the second or third values are missing, they default to 0px.
    // If the third value is omitted or zero, this specifies a 2d translation, equivalent to the translate() function.
    // Otherwise, this specifies a 3d translation, equivalent to the translate3d() function.
    // When translate, rotate or scale are animating or transitioning, and the from value or to value (but not both) is
    // none, the value none is replaced by the equivalent identity value (0px for translate, 0deg for rotate, 1 for scale).
    let (Some(mut from), Some(mut to)) = (decode_translate_components(from), decode_translate_components(to)) else {
        return not_handled();
    };
    let is_3d = from.len() == 3 || to.len() == 3;
    let zero = || {
        RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Length {
            value: 0.0,
            unit: crate::css::calc::canonical_pixel_unit(),
        }))
    };
    if is_3d {
        from.resize_with(3, zero);
        to.resize_with(3, zero);
    }
    let values = from
        .iter()
        .zip(to.iter())
        .map(|(from, to)| {
            interpolate_translate_component(
                crate::css::property_metadata::property_id::TRANSLATE,
                from.data(),
                to.data(),
                delta,
            )
        })
        .collect::<Option<Vec<_>>>();
    let Some(values) = values else {
        return not_handled();
    };
    owned(StyleValueData::Transformation(StyleValueBox::new(
        TransformationPayload {
            property: crate::css::property_metadata::property_id::TRANSLATE,
            transform_function: if is_3d {
                TRANSFORM_FUNCTION_TRANSLATE_3D
            } else {
                TRANSFORM_FUNCTION_TRANSLATE
            },
            values: RetainedStyleValueDataList::from_retained_values(values),
            matrix_values: crate::css::style_value::RetainedStyleValueDataList::from_retained_values(Vec::new()),
        },
    )))
}

fn has_transform_matrix_values(value: &StyleValueData) -> bool {
    match value {
        StyleValueData::Transformation(transformation_payload) => {
            let TransformationPayload { matrix_values, .. } = &**transformation_payload;
            !matrix_values.as_slice().is_empty()
        }
        StyleValueData::ValueList { values, .. } => values
            .as_slice()
            .iter()
            .any(|value| has_transform_matrix_values(value.data())),
        _ => false,
    }
}

// Retain a literal's matrix precision when arithmetic leaves its canonical angle unchanged.
// Match angle ordinal because primitive conversion can move rotate()'s angle to rotate3d()'s fourth slot.
fn preserve_transform_matrix_values(mut result: StyleValueData, sources: &[&StyleValueData]) -> StyleValueData {
    if has_transform_matrix_values(&result) || !sources.iter().any(|source| has_transform_matrix_values(source)) {
        return result;
    }
    match &mut result {
        StyleValueData::Transformation(transformation_payload) => {
            let TransformationPayload {
                values, matrix_values, ..
            } = &mut **transformation_payload;
            let mut mapped = Vec::new();
            for (ordinal, (index, value)) in values
                .as_slice()
                .iter()
                .enumerate()
                .filter(|(_, value)| matches!(value.data(), StyleValueData::Angle { .. }))
                .enumerate()
            {
                let mut candidate: Option<&RetainedStyleValueData> = None;
                let mut phase: Option<f32> = None;
                let mut compatible = true;
                for source in sources {
                    let StyleValueData::Transformation(transformation_payload) = source else {
                        continue;
                    };
                    let TransformationPayload {
                        values: source_values,
                        matrix_values: source_matrix,
                        ..
                    } = &**transformation_payload;
                    let Some((source_index, source_value)) = source_values
                        .as_slice()
                        .iter()
                        .enumerate()
                        .filter(|(_, value)| matches!(value.data(), StyleValueData::Angle { .. }))
                        .nth(ordinal)
                    else {
                        continue;
                    };
                    if source_value.data() != value.data() {
                        continue;
                    }
                    let effective = source_matrix.as_slice().get(source_index).unwrap_or(source_value);
                    let effective_phase =
                        crate::css::table_group_builder::transform_angle_radians(effective.data()) as f32;
                    if phase.is_some_and(|phase| phase.to_bits() != effective_phase.to_bits()) {
                        compatible = false;
                        break;
                    }
                    phase = Some(effective_phase);
                    if effective.data() != source_value.data() {
                        candidate = Some(effective);
                    }
                }
                if compatible && let Some(candidate) = candidate {
                    if mapped.is_empty() {
                        mapped = values.as_slice().to_vec();
                    }
                    mapped[index] = candidate.clone_retained();
                }
            }
            *matrix_values = RetainedStyleValueDataList::from_retained_values(mapped);
        }
        StyleValueData::ValueList { values, .. } => {
            let mapped = values
                .as_slice()
                .iter()
                .enumerate()
                .map(|(index, value)| {
                    let sources: Vec<_> = sources
                        .iter()
                        .filter_map(|source| {
                            let StyleValueData::ValueList { values, .. } = source else {
                                return None;
                            };
                            values.as_slice().get(index).map(RetainedStyleValueData::data)
                        })
                        .collect();
                    RetainedStyleValueData::from_arc(StyleValueArc::new(preserve_transform_matrix_values(
                        value.data().clone(),
                        &sources,
                    )))
                })
                .collect();
            *values = RetainedStyleValueDataList::from_retained_values(mapped);
        }
        _ => {}
    }
    result
}

fn effective_rotation_radians(value: &StyleValueData) -> Option<f64> {
    let StyleValueData::Transformation(transformation_payload) = value else {
        return None;
    };
    let TransformationPayload {
        values, matrix_values, ..
    } = &**transformation_payload;
    let (index, angle) = values
        .as_slice()
        .iter()
        .enumerate()
        .find(|(_, value)| matches!(value.data(), StyleValueData::Angle { .. }))?;
    Some(crate::css::table_group_builder::transform_angle_radians(
        matrix_values.as_slice().get(index).unwrap_or(angle).data(),
    ))
}

fn interpolate_individual_rotate(
    context: Option<&FfiAnimationContext>,
    from: &StyleValueData,
    to: &StyleValueData,
    delta: f64,
) -> AnimationValueResult {
    let mut result = interpolate_individual_rotate_impl(context, from, to, delta);
    if has_transform_matrix_values(from) || has_transform_matrix_values(to) {
        let endpoints = [from, to];
        let sources = if delta == 0.0 {
            &endpoints[..1]
        } else if delta == 1.0 {
            &endpoints[1..]
        } else {
            &endpoints[..]
        };
        result.value = result.value.map(|value| {
            RetainedStyleValueData::from_arc(StyleValueArc::new(preserve_transform_matrix_values(
                value.data().clone(),
                sources,
            )))
        });
    }
    result
}

fn interpolate_individual_rotate_impl(
    context: Option<&FfiAnimationContext>,
    from: &StyleValueData,
    to: &StyleValueData,
    delta: f64,
) -> AnimationValueResult {
    let none = crate::css::style_compute::none_keyword();
    if matches!(from, StyleValueData::Keyword { keyword } if *keyword == none)
        && matches!(to, StyleValueData::Keyword { keyword } if *keyword == none)
    {
        return handled_copied_value(from);
    }

    // https://drafts.csswg.org/css-transforms-2/#propdef-rotate
    // Animation type: as SLERP, but see below for none
    // The rotate property accepts an angle to rotate an element, and optionally an axis to rotate it around.
    // When translate, rotate or scale are animating or transitioning, and the from value or to value (but not both) is
    // none, the value none is replaced by the equivalent identity value (0px for translate, 0deg for rotate, 1 for scale).
    let is_none = |value: &StyleValueData| matches!(value, StyleValueData::Keyword { keyword } if *keyword == none);
    let is_2d = |value: &StyleValueData| {
        is_none(value)
            || matches!(value, StyleValueData::Transformation(transformation)
                if matches!(transformation.transform_function, TRANSFORM_FUNCTION_ROTATE | TRANSFORM_FUNCTION_ROTATE_Z)
                    && transformation.values.as_slice().len() == 1)
    };
    if is_2d(from) && is_2d(to) {
        let angle = |value: &StyleValueData| {
            if is_none(value) {
                return Some(0.0);
            }
            let StyleValueData::Transformation(transformation_payload) = value else {
                return None;
            };
            let TransformationPayload { values, .. } = &**transformation_payload;
            let [angle] = values.as_slice() else {
                return None;
            };
            resolve_animation_angle(context, angle.data())
        };
        let (Some(from), Some(to)) = (angle(from), angle(to)) else {
            return not_handled();
        };
        let angle = RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Angle {
            value: interpolate_f64(from, to, delta, None),
            unit: 0,
        }));
        return owned(StyleValueData::Transformation(StyleValueBox::new(
            TransformationPayload {
                property: crate::css::property_metadata::property_id::ROTATE,
                transform_function: TRANSFORM_FUNCTION_ROTATE,
                values: RetainedStyleValueDataList::from_retained_values(vec![angle]),
                matrix_values: crate::css::style_value::RetainedStyleValueDataList::from_retained_values(Vec::new()),
            },
        )));
    }

    let axis_rotation = |x: f64, y: f64, z: f64, angle: &RetainedStyleValueData| {
        Some(RetainedStyleValueDataList::from_retained_values(vec![
            retained_number(x),
            retained_number(y),
            retained_number(z),
            angle.clone_retained(),
        ]))
    };
    let normalize = |value: &StyleValueData| {
        if is_none(value) {
            let angle =
                RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Angle { value: 0.0, unit: 0 }));
            return Some(RetainedStyleValueDataList::from_retained_values(vec![
                retained_number(0.0),
                retained_number(0.0),
                retained_number(1.0),
                angle,
            ]));
        }
        let StyleValueData::Transformation(transformation_payload) = value else {
            return None;
        };
        let TransformationPayload {
            transform_function,
            values,
            ..
        } = &**transformation_payload;
        match (*transform_function, values.as_slice()) {
            (TRANSFORM_FUNCTION_ROTATE | TRANSFORM_FUNCTION_ROTATE_Z, [angle]) => axis_rotation(0.0, 0.0, 1.0, angle),
            (TRANSFORM_FUNCTION_ROTATE_X, [angle]) => axis_rotation(1.0, 0.0, 0.0, angle),
            (TRANSFORM_FUNCTION_ROTATE_Y, [angle]) => axis_rotation(0.0, 1.0, 0.0, angle),
            (TRANSFORM_FUNCTION_ROTATE_3D, [..]) if values.as_slice().len() == 4 => {
                Some(RetainedStyleValueDataList::from_retained_values(
                    values
                        .as_slice()
                        .iter()
                        .map(RetainedStyleValueData::clone_retained)
                        .collect(),
                ))
            }
            _ => None,
        }
    };
    let phases = effective_rotation_radians(from).zip(effective_rotation_radians(to));
    let (Some(from), Some(to)) = (normalize(from), normalize(to)) else {
        return not_handled();
    };
    interpolate_rotate_3d_with_phases(
        context,
        crate::css::property_metadata::property_id::ROTATE,
        TRANSFORM_FUNCTION_ROTATE_3D,
        from.as_slice(),
        to.as_slice(),
        delta,
        phases,
    )
    .map_or_else(not_handled, owned)
}

fn interpolate_font_variation_settings(
    context: Option<&FfiAnimationContext>,
    property_id: u16,
    from: &StyleValueData,
    to: &StyleValueData,
    delta: f64,
) -> AnimationValueResult {
    // https://drafts.csswg.org/css-fonts/#font-variation-settings-def
    // Two declarations of font-feature-settings can be animated between if they are "like". "Like" declarations
    // are ones where the same set of properties appear (in any order). Because successive duplicate properties
    // are applied instead of prior duplicate properties, two declarations can be "like" even if they have
    // differing number of properties. If two declarations are "like" then animation occurs pairwise between
    // corresponding values in the declarations. Otherwise, animation is not possible.
    if !matches!(from, StyleValueData::ValueList { .. }) || !matches!(to, StyleValueData::ValueList { .. }) {
        return discrete_value(context, from, to, delta);
    }

    // NB: The values in these lists have already been deduplicated and sorted at this point, so we can
    //     interpolate them pairwise.
    let result = interpolate_scalar_value(property_id, from, to, delta, &[]);
    if !result.handled || result.value.is_none() {
        return discrete_value(context, from, to, delta);
    }
    result
}

fn radius_components_equal(first: &StyleValueData, second: &StyleValueData) -> bool {
    match (first, second) {
        (
            StyleValueData::Length {
                value: first_value,
                unit: first_unit,
            },
            StyleValueData::Length {
                value: second_value,
                unit: second_unit,
            },
        ) => first_value == second_value && first_unit == second_unit,
        (StyleValueData::Percentage { value: first }, StyleValueData::Percentage { value: second }) => first == second,
        _ => false,
    }
}

struct ExpandedGridTrack<'a> {
    track: &'a RetainedGridTrackEntry,
    line_names: Option<&'a CssStringList>,
}

fn empty_retained_style_value() -> RetainedStyleValueData {
    RetainedStyleValueData::none()
}

fn empty_grid_line_names() -> CssStringList {
    CssStringList::from_strings(Vec::new())
}

fn grid_line_names_entry(names: &CssStringList) -> RetainedGridTrackEntry {
    RetainedGridTrackEntry {
        kind: GridTrackEntryKind::LineNames,
        names: names.clone(),
        size_value: empty_retained_style_value(),
        min_value: empty_retained_style_value(),
        max_value: empty_retained_style_value(),
        repeat_type: 0,
        repeat_count: empty_retained_style_value(),
        repeat_is_subgrid: false,
        repeat_preserve_line_name_sets: false,
        repeat_entries: RetainedGridTrackEntryList::from_retained_entries(Vec::new()),
    }
}

fn expand_grid_tracks_and_lines(entries: &[RetainedGridTrackEntry]) -> Option<Vec<ExpandedGridTrack<'_>>> {
    let mut result = Vec::new();
    let mut current_track = None;
    let mut current_line_names = None;

    for entry in entries {
        if entry.kind == GridTrackEntryKind::LineNames {
            if current_line_names.is_some() {
                return None;
            }
            current_line_names = Some(&entry.names);
        } else {
            if let Some(track) = current_track.take() {
                result.push(ExpandedGridTrack {
                    track,
                    line_names: current_line_names.take(),
                });
            }
            current_track = Some(entry);
        }

        if current_track.is_some() && current_line_names.is_some() {
            result.push(ExpandedGridTrack {
                track: current_track.take().expect("checked above"),
                line_names: current_line_names.take(),
            });
        }
    }
    if let Some(track) = current_track {
        result.push(ExpandedGridTrack {
            track,
            line_names: current_line_names,
        });
    }
    Some(result)
}

fn append_grid_track_with_line_names(
    result: &mut Vec<RetainedGridTrackEntry>,
    track: RetainedGridTrackEntry,
    line_names: Option<&CssStringList>,
) {
    result.push(track);
    if let Some(line_names) = line_names {
        result.push(grid_line_names_entry(line_names));
    }
}

fn interpolate_grid_component(
    property_id: u16,
    from: &RetainedStyleValueData,
    to: &RetainedStyleValueData,
    delta: f64,
) -> RetainedStyleValueData {
    if let Some(value) = interpolate_translate_component(property_id, from.data(), to.data(), delta) {
        return value;
    }
    if delta < 0.5 {
        from.clone_retained()
    } else {
        to.clone_retained()
    }
}

fn interpolate_grid_track_entries(
    property_id: u16,
    from_is_subgrid: bool,
    from_entries: &[RetainedGridTrackEntry],
    to_is_subgrid: bool,
    to_entries: &[RetainedGridTrackEntry],
    delta: f64,
) -> Option<Vec<RetainedGridTrackEntry>> {
    // https://drafts.csswg.org/css-grid-2/#track-sizing
    // Animation type: if the list lengths match, by computed value type per item in the computed track list;
    // discrete otherwise.
    //
    // https://drafts.csswg.org/css-grid-2/#computed-track-list-subgrid
    // The computed track list of a subgrid axis is the subgrid keyword followed by a list of line names.
    if from_is_subgrid || to_is_subgrid {
        return None;
    }

    let expanded_from = expand_grid_tracks_and_lines(from_entries)?;
    let expanded_to = expand_grid_tracks_and_lines(to_entries)?;
    if expanded_from.len() != expanded_to.len() {
        return None;
    }

    let mut result = Vec::new();
    for (from, to) in expanded_from.iter().zip(&expanded_to) {
        let line_names = if delta < 0.5 { from.line_names } else { to.line_names };
        let track = match (from.track.kind, to.track.kind) {
            (GridTrackEntryKind::Repeat, GridTrackEntryKind::Repeat) => {
                // https://drafts.csswg.org/css-grid/#repeat-interpolation
                if from.track.repeat_type != GRID_REPEAT_FIXED || to.track.repeat_type != GRID_REPEAT_FIXED {
                    return None;
                }
                let (StyleValueData::Integer { value: from_count }, StyleValueData::Integer { value: to_count }) =
                    (from.track.repeat_count.data(), to.track.repeat_count.data())
                else {
                    return None;
                };
                if from_count != to_count {
                    return None;
                }
                let nested = interpolate_grid_track_entries(
                    property_id,
                    from.track.repeat_is_subgrid,
                    from.track.repeat_entries(),
                    to.track.repeat_is_subgrid,
                    to.track.repeat_entries(),
                    delta,
                )?;
                RetainedGridTrackEntry {
                    kind: GridTrackEntryKind::Repeat,
                    names: empty_grid_line_names(),
                    size_value: empty_retained_style_value(),
                    min_value: empty_retained_style_value(),
                    max_value: empty_retained_style_value(),
                    repeat_type: from.track.repeat_type,
                    repeat_count: from.track.repeat_count.clone_retained(),
                    repeat_is_subgrid: false,
                    repeat_preserve_line_name_sets: false,
                    repeat_entries: RetainedGridTrackEntryList::from_retained_entries(nested),
                }
            }
            (GridTrackEntryKind::Repeat, _) | (_, GridTrackEntryKind::Repeat) => return None,
            (GridTrackEntryKind::MinMax, GridTrackEntryKind::MinMax) => RetainedGridTrackEntry {
                kind: GridTrackEntryKind::MinMax,
                names: empty_grid_line_names(),
                size_value: empty_retained_style_value(),
                min_value: interpolate_grid_component(property_id, &from.track.min_value, &to.track.min_value, delta),
                max_value: interpolate_grid_component(property_id, &from.track.max_value, &to.track.max_value, delta),
                repeat_type: 0,
                repeat_count: empty_retained_style_value(),
                repeat_is_subgrid: false,
                repeat_preserve_line_name_sets: false,
                repeat_entries: RetainedGridTrackEntryList::from_retained_entries(Vec::new()),
            },
            (GridTrackEntryKind::Size, GridTrackEntryKind::Size) => RetainedGridTrackEntry {
                kind: GridTrackEntryKind::Size,
                names: empty_grid_line_names(),
                size_value: interpolate_grid_component(
                    property_id,
                    &from.track.size_value,
                    &to.track.size_value,
                    delta,
                ),
                min_value: empty_retained_style_value(),
                max_value: empty_retained_style_value(),
                repeat_type: 0,
                repeat_count: empty_retained_style_value(),
                repeat_is_subgrid: false,
                repeat_preserve_line_name_sets: false,
                repeat_entries: RetainedGridTrackEntryList::from_retained_entries(Vec::new()),
            },
            _ => {
                if delta < 0.5 {
                    from.track.clone()
                } else {
                    to.track.clone()
                }
            }
        };
        append_grid_track_with_line_names(&mut result, track, line_names);
    }
    Some(result)
}

fn composite_grid_component(
    underlying: &RetainedStyleValueData,
    animated: &RetainedStyleValueData,
    operation: FfiCompositeOperation,
) -> RetainedStyleValueData {
    let result = composite_scalar_value(underlying.data(), animated.data(), operation);
    if let Some(value) = result.into_value() {
        return value;
    }

    if let (Some(underlying), Some(animated)) = (
        length_percentage_calculation_node(underlying.data()),
        length_percentage_calculation_node(animated.data()),
    ) && let Some((calculation, resolved_type)) =
        crate::css::calc::add_length_percentage_calculations(underlying, animated)
    {
        // https://drafts.csswg.org/css-values-4/#combine-mixed
        // Addition of <percentage> is defined the same as interpolation except by adding each component rather than interpolating it.
        return retained_length_percentage_calculation(calculation, resolved_type, &[]);
    }

    animated.clone_retained()
}

fn composite_grid_track_entries(
    underlying_is_subgrid: bool,
    underlying_entries: &[RetainedGridTrackEntry],
    animated_is_subgrid: bool,
    animated_entries: &[RetainedGridTrackEntry],
    operation: FfiCompositeOperation,
) -> Option<Vec<RetainedGridTrackEntry>> {
    // https://drafts.csswg.org/css-grid-2/#track-sizing
    // Animation type: if the list lengths match, by computed value type per item in the computed track list;
    // discrete otherwise.
    //
    // https://drafts.csswg.org/css-grid-2/#computed-track-list-subgrid
    // The computed track list of a subgrid axis is the subgrid keyword followed by a list of line names.
    if underlying_is_subgrid || animated_is_subgrid {
        return None;
    }

    let expanded_underlying = expand_grid_tracks_and_lines(underlying_entries)?;
    let expanded_animated = expand_grid_tracks_and_lines(animated_entries)?;
    if expanded_underlying.len() != expanded_animated.len() {
        return None;
    }

    let mut result = Vec::new();
    for (underlying, animated) in expanded_underlying.iter().zip(&expanded_animated) {
        let track = match (underlying.track.kind, animated.track.kind) {
            (GridTrackEntryKind::Repeat, GridTrackEntryKind::Repeat) => {
                if underlying.track.repeat_type != GRID_REPEAT_FIXED || animated.track.repeat_type != GRID_REPEAT_FIXED
                {
                    return None;
                }
                let (
                    StyleValueData::Integer {
                        value: underlying_count,
                    },
                    StyleValueData::Integer { value: animated_count },
                ) = (underlying.track.repeat_count.data(), animated.track.repeat_count.data())
                else {
                    return None;
                };
                if underlying_count != animated_count {
                    return None;
                }
                let nested = composite_grid_track_entries(
                    underlying.track.repeat_is_subgrid,
                    underlying.track.repeat_entries(),
                    animated.track.repeat_is_subgrid,
                    animated.track.repeat_entries(),
                    operation,
                )?;
                RetainedGridTrackEntry {
                    kind: GridTrackEntryKind::Repeat,
                    names: empty_grid_line_names(),
                    size_value: empty_retained_style_value(),
                    min_value: empty_retained_style_value(),
                    max_value: empty_retained_style_value(),
                    repeat_type: underlying.track.repeat_type,
                    repeat_count: underlying.track.repeat_count.clone_retained(),
                    repeat_is_subgrid: false,
                    repeat_preserve_line_name_sets: false,
                    repeat_entries: RetainedGridTrackEntryList::from_retained_entries(nested),
                }
            }
            (GridTrackEntryKind::Repeat, _) | (_, GridTrackEntryKind::Repeat) => return None,
            (GridTrackEntryKind::MinMax, GridTrackEntryKind::MinMax) => RetainedGridTrackEntry {
                kind: GridTrackEntryKind::MinMax,
                names: empty_grid_line_names(),
                size_value: empty_retained_style_value(),
                min_value: composite_grid_component(&underlying.track.min_value, &animated.track.min_value, operation),
                max_value: composite_grid_component(&underlying.track.max_value, &animated.track.max_value, operation),
                repeat_type: 0,
                repeat_count: empty_retained_style_value(),
                repeat_is_subgrid: false,
                repeat_preserve_line_name_sets: false,
                repeat_entries: RetainedGridTrackEntryList::from_retained_entries(Vec::new()),
            },
            (GridTrackEntryKind::Size, GridTrackEntryKind::Size) => RetainedGridTrackEntry {
                kind: GridTrackEntryKind::Size,
                names: empty_grid_line_names(),
                size_value: composite_grid_component(
                    &underlying.track.size_value,
                    &animated.track.size_value,
                    operation,
                ),
                min_value: empty_retained_style_value(),
                max_value: empty_retained_style_value(),
                repeat_type: 0,
                repeat_count: empty_retained_style_value(),
                repeat_is_subgrid: false,
                repeat_preserve_line_name_sets: false,
                repeat_entries: RetainedGridTrackEntryList::from_retained_entries(Vec::new()),
            },
            _ => animated.track.clone(),
        };
        append_grid_track_with_line_names(&mut result, track, animated.line_names);
    }
    Some(result)
}

fn retained_percentage(value: f64) -> RetainedStyleValueData {
    RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Percentage { value }))
}

fn retained_computed_center_position() -> RetainedStyleValueData {
    let edge = || {
        RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Edge {
            has_edge: false,
            edge: 0,
            offset: retained_percentage(50.0),
        }))
    };
    RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Position(StyleValueBox::new(
        PositionPayload {
            edge_x: edge(),
            edge_y: edge(),
        },
    ))))
}

#[derive(Clone, Copy)]
struct NativeColor {
    color_type: u8,
    components: [f32; 4],
    missing: [bool; 4],
}

fn resolve_color_component(value: &StyleValueData, reference_value: f32) -> Option<(f32, bool)> {
    match value {
        StyleValueData::Number { value } => Some((*value as f32, false)),
        StyleValueData::Percentage { value } => Some((*value as f32 / 100.0 * reference_value, false)),
        StyleValueData::Keyword { keyword } if *keyword == crate::css::style_compute::none_keyword() => {
            Some((0.0, true))
        }
        _ => None,
    }
}

fn native_color_components(value: &StyleValueData) -> Option<NativeColor> {
    let StyleValueData::ColorFunction(color_function_payload) = value else {
        return None;
    };
    let ColorFunctionPayload {
        color_base,
        channel_0,
        channel_1,
        channel_2,
        alpha,
        origin_color,
        ..
    } = &**color_function_payload;
    if !color_base.has_color_type || origin_color.optional_data().is_some() {
        return None;
    }

    let resolve_hue = |value: &StyleValueData| match value {
        StyleValueData::Number { value } => Some((*value as f32, false)),
        StyleValueData::Angle { value, unit } => angle_to_degrees(*value, *unit).map(|value| (value as f32, false)),
        StyleValueData::Keyword { keyword } if *keyword == crate::css::style_compute::none_keyword() => {
            Some((0.0, true))
        }
        _ => None,
    };
    let resolve = |value: &RetainedStyleValueData, reference: f32| resolve_color_component(value.data(), reference);
    let resolve_fraction = |value: &RetainedStyleValueData| {
        let (value, missing) = resolve(value, 100.0)?;
        Some((value / 100.0, missing))
    };
    let ((first, first_missing), (second, second_missing), (third, third_missing)) = match color_base.color_type {
        COLOR_TYPE_RGB => (
            resolve(channel_0, 255.0)?,
            resolve(channel_1, 255.0)?,
            resolve(channel_2, 255.0)?,
        ),
        COLOR_TYPE_HSL | COLOR_TYPE_HWB => (
            resolve_hue(channel_0.data())?,
            resolve_fraction(channel_1)?,
            resolve_fraction(channel_2)?,
        ),
        COLOR_TYPE_LAB => (
            resolve(channel_0, 100.0)?,
            resolve(channel_1, 125.0)?,
            resolve(channel_2, 125.0)?,
        ),
        COLOR_TYPE_OKLAB => (
            resolve(channel_0, 1.0)?,
            resolve(channel_1, 0.4)?,
            resolve(channel_2, 0.4)?,
        ),
        COLOR_TYPE_LCH => (
            resolve(channel_0, 100.0)?,
            resolve(channel_1, 150.0)?,
            resolve_hue(channel_2.data())?,
        ),
        COLOR_TYPE_OKLCH => (
            resolve(channel_0, 1.0)?,
            resolve(channel_1, 0.4)?,
            resolve_hue(channel_2.data())?,
        ),
        _ => (
            resolve(channel_0, 1.0)?,
            resolve(channel_1, 1.0)?,
            resolve(channel_2, 1.0)?,
        ),
    };
    let (alpha, alpha_missing) = match alpha.optional_data() {
        Some(value) => resolve_color_component(value, 1.0)?,
        None => (1.0, false),
    };
    let mut components = [first, second, third, alpha.clamp(0.0, 1.0)];
    if color_base.color_type == COLOR_TYPE_RGB {
        components[0] = components[0].clamp(0.0, 255.0) / 255.0;
        components[1] = components[1].clamp(0.0, 255.0) / 255.0;
        components[2] = components[2].clamp(0.0, 255.0) / 255.0;
    }
    Some(NativeColor {
        color_type: color_base.color_type,
        components,
        missing: [first_missing, second_missing, third_missing, alpha_missing],
    })
}

fn legacy_srgb_components(value: &StyleValueData) -> Option<([f32; 4], [bool; 4])> {
    let color = native_color_components(value)?;
    let components = crate::css::color_conversion::legacy_color_to_srgb(color.color_type, color.components)?;
    let missing = carry_forward_missing_components(color.missing, color.color_type, COLOR_TYPE_SRGB);
    Some((components, missing))
}

/// Whether both values are colors in a legacy sRGB syntax, which interpolate in sRGB whatever their components are.
pub(crate) fn are_legacy_srgb_colors(from: &StyleValueData, to: &StyleValueData) -> bool {
    legacy_srgb_components(from).is_some() && legacy_srgb_components(to).is_some()
}

/// Whether the colors interpolate to `from` itself at the start. A color in a modern syntax moves to the color space of
/// the interpolation, a missing component is that of the other color, and a transparent color loses its components.
fn color_interpolation_starts_at(from: &StyleValueData, to: &StyleValueData) -> bool {
    // NB: The conversion to sRGB forgets that a hue is missing, so ask the color as it is.
    native_color_components(from).is_some_and(|from| from.components[3] > 0.0 && !from.missing.contains(&true))
        && are_legacy_srgb_colors(from, to)
}

// How two colors are combined channel-wise: linear interpolation at a given progress, or addition
// of both inputs for effect composition.
#[derive(Clone, Copy)]
enum ColorCombination {
    Interpolate(f32),
    Add,
}

impl ColorCombination {
    fn combine(self, from: f32, to: f32) -> f32 {
        match self {
            ColorCombination::Interpolate(delta) => from + (to - from) * delta,
            ColorCombination::Add => from + to,
        }
    }
}

fn combine_modern_color(
    from: &StyleValueData,
    to: &StyleValueData,
    combination: ColorCombination,
) -> Option<StyleValueData> {
    // https://drafts.csswg.org/css-color-4/#interpolation
    // 1. checking the two colors for analogous components and analogous sets which will be carried forward
    let from = native_color_components(from)?;
    let to = native_color_components(to)?;

    // 2. prepare both colors for conversion. this changes any powerless components to missing values
    // NB: Every color handled here has native components, so step 2 does not mark additional components missing.

    // 3. converting them both to a given color space which will be referred to as the interpolation color space
    //    below.
    let mut from_components = crate::css::color_conversion::to_oklab(from.color_type, from.components)?;
    let mut to_components = crate::css::color_conversion::to_oklab(to.color_type, to.components)?;
    let from_missing = carry_forward_missing_components(from.missing, from.color_type, COLOR_TYPE_OKLAB);
    let to_missing = carry_forward_missing_components(to.missing, to.color_type, COLOR_TYPE_OKLAB);

    // 4. (if required) re-inserting carried forward values in the converted colors
    substitute_missing_components(&mut from_components, &mut to_components, from_missing, to_missing);
    let combined_alpha = combination
        .combine(from_components[3], to_components[3])
        .clamp(0.0, 1.0);

    // https://drafts.csswg.org/css-color-4/#interpolation
    let result = if combined_alpha == 0.0 {
        // OPTIMIZATION: Fully transparent results can skip the premultiply/interpolate/unpremultiply cycle.
        [0.0, 0.0, 0.0, 0.0]
    } else {
        // 6. changing the color components to premultiplied form
        // https://drafts.csswg.org/css-color-4/#interpolation-alpha
        // For rectangular orthogonal color coordinate systems, all component values are multiplied by the alpha value.
        let from_premultiplied = [
            from_components[0] * from_components[3],
            from_components[1] * from_components[3],
            from_components[2] * from_components[3],
        ];
        let to_premultiplied = [
            to_components[0] * to_components[3],
            to_components[1] * to_components[3],
            to_components[2] * to_components[3],
        ];

        // 7. linearly interpolating each component of the computed value of the color separately
        let premultiplied = [
            combination.combine(from_premultiplied[0], to_premultiplied[0]),
            combination.combine(from_premultiplied[1], to_premultiplied[1]),
            combination.combine(from_premultiplied[2], to_premultiplied[2]),
        ];

        // 8. undoing premultiplication
        [
            premultiplied[0] / combined_alpha,
            premultiplied[1] / combined_alpha,
            premultiplied[2] / combined_alpha,
            combined_alpha,
        ]
    };

    // https://drafts.csswg.org/css-color-4/#interpolation-space
    // If the host syntax does not define what color space interpolation should take place in, it defaults to Oklab.
    let result_missing = [
        from_missing[0] && to_missing[0],
        from_missing[1] && to_missing[1],
        from_missing[2] && to_missing[2],
        from_missing[3] && to_missing[3],
    ];
    let number_or_none = |value: f32, is_missing: bool| {
        if is_missing {
            retained_none_keyword()
        } else {
            retained_number(value as f64)
        }
    };
    Some(StyleValueData::ColorFunction(StyleValueBox::new(
        ColorFunctionPayload {
            color_base: ColorBase {
                has_color_type: true,
                color_type: COLOR_TYPE_OKLAB,
                color_syntax: COLOR_SYNTAX_MODERN,
            },
            channel_0: number_or_none(result[0], result_missing[0]),
            channel_1: number_or_none(result[1], result_missing[1]),
            channel_2: number_or_none(result[2], result_missing[2]),
            alpha: number_or_none(result[3], result_missing[3]),
            has_name: false,
            name: empty_retained_fly_string(),
            origin_color: empty_retained_style_value(),
        },
    )))
}

fn combine_legacy_rgb(
    from: &StyleValueData,
    to: &StyleValueData,
    combination: ColorCombination,
) -> Option<StyleValueData> {
    // https://drafts.csswg.org/css-color-4/#interpolation-space
    // If the host syntax does not define what color space interpolation should take place in, it defaults to Oklab.
    // However, user agents must handle interpolation between legacy sRGB color formats (hex colors, named colors,
    // rgb(), hsl() or hwb() and the equivalent alpha-including forms) in gamma-encoded sRGB space.
    let (mut from, from_missing) = legacy_srgb_components(from)?;
    let (mut to, to_missing) = legacy_srgb_components(to)?;
    substitute_missing_components(&mut from, &mut to, from_missing, to_missing);
    let combined_alpha = combination.combine(from[3], to[3]).clamp(0.0, 1.0);

    // https://drafts.csswg.org/css-color-4/#interpolation
    let result = if combined_alpha == 0.0 {
        // OPTIMIZATION: Fully transparent results can skip the premultiply/interpolate/unpremultiply cycle.
        [0.0, 0.0, 0.0, 0.0]
    } else {
        // 6. changing the color components to premultiplied form
        // https://drafts.csswg.org/css-color-4/#interpolation-alpha
        // For rectangular orthogonal color coordinate systems, all component values are multiplied by the alpha value.
        let from_premultiplied = [from[0] * from[3], from[1] * from[3], from[2] * from[3]];
        let to_premultiplied = [to[0] * to[3], to[1] * to[3], to[2] * to[3]];

        // 7. linearly interpolating each component of the computed value of the color separately
        let premultiplied = [
            combination.combine(from_premultiplied[0], to_premultiplied[0]),
            combination.combine(from_premultiplied[1], to_premultiplied[1]),
            combination.combine(from_premultiplied[2], to_premultiplied[2]),
        ];

        // 8. undoing premultiplication
        [
            premultiplied[0] / combined_alpha,
            premultiplied[1] / combined_alpha,
            premultiplied[2] / combined_alpha,
            combined_alpha,
        ]
    };

    // https://drafts.csswg.org/css-color-4/#interpolation-space
    // NB: Legacy sRGB content interpolates in sRGB and produces a legacy rgb() result.
    let to_byte = |value: f32| (value * 255.0).round().clamp(0.0, 255.0) as u8;
    let alpha = to_byte(result[3]);
    Some(StyleValueData::ColorFunction(StyleValueBox::new(
        ColorFunctionPayload {
            color_base: ColorBase {
                has_color_type: true,
                color_type: COLOR_TYPE_RGB,
                color_syntax: COLOR_SYNTAX_LEGACY,
            },
            channel_0: retained_number(to_byte(result[0]) as f64),
            channel_1: retained_number(to_byte(result[1]) as f64),
            channel_2: retained_number(to_byte(result[2]) as f64),
            alpha: retained_number(alpha as f64 / 255.0),
            has_name: false,
            name: empty_retained_fly_string(),
            origin_color: empty_retained_style_value(),
        },
    )))
}

fn empty_shape_points() -> RetainedShapePointList {
    RetainedShapePointList::from_vec(Vec::new())
}

fn empty_retained_fly_string() -> CssString {
    CssString::none()
}

fn interpolate_basic_shape_component(
    property_id: u16,
    from: &RetainedStyleValueData,
    to: &RetainedStyleValueData,
    delta: f64,
) -> RetainedStyleValueData {
    interpolate_translate_component(property_id, from.data(), to.data(), delta).unwrap_or_else(|| {
        if delta < 0.5 {
            from.clone_retained()
        } else {
            to.clone_retained()
        }
    })
}

struct RadialSizeComponents<'a> {
    component_count: u8,
    is_extent_0: bool,
    value_0: &'a RetainedStyleValueData,
    is_extent_1: bool,
    value_1: &'a RetainedStyleValueData,
}

fn interpolate_radial_size(
    property_id: u16,
    from: RadialSizeComponents<'_>,
    to: RadialSizeComponents<'_>,
    delta: f64,
) -> Option<StyleValueData> {
    // https://drafts.csswg.org/css-images-4/#interpolating-gradients
    // https://drafts.csswg.org/css-shapes-1/#basic-shape-interpolation
    // FIXME: Radial extents should disallow interpolation for basic-shape values but should be converted into their
    //        equivalent length-percentage values for radial gradients
    if from.is_extent_0
        || (from.component_count == 2 && from.is_extent_1)
        || to.is_extent_0
        || (to.component_count == 2 && to.is_extent_1)
    {
        return None;
    }

    let interpolate = |from: &RetainedStyleValueData, to: &RetainedStyleValueData| {
        let direct = interpolate_scalar_value(property_id, from.data(), to.data(), delta, RADIAL_SIZE_RANGES);
        if let Some(value) = direct.into_value() {
            return Some(value);
        }
        interpolate_translate_component(property_id, from.data(), to.data(), delta)
    };
    if from.component_count == 1 && to.component_count == 1 {
        return Some(StyleValueData::RadialSize(StyleValueBox::new(RadialSizePayload {
            component_count: 1,
            is_extent_0: false,
            extent_0: 0,
            value_0: interpolate(from.value_0, to.value_0)?,
            is_extent_1: false,
            extent_1: 0,
            value_1: empty_retained_style_value(),
        })));
    }

    let from_vertical = if from.component_count == 2 {
        from.value_1
    } else {
        from.value_0
    };
    let to_vertical = if to.component_count == 2 {
        to.value_1
    } else {
        to.value_0
    };
    Some(StyleValueData::RadialSize(StyleValueBox::new(RadialSizePayload {
        component_count: 2,
        is_extent_0: false,
        extent_0: 0,
        value_0: interpolate(from.value_0, to.value_0)?,
        is_extent_1: false,
        extent_1: 0,
        value_1: interpolate(from_vertical, to_vertical)?,
    })))
}

fn interpolate_basic_shape(
    property_id: u16,
    from: &StyleValueData,
    to: &StyleValueData,
    delta: f64,
) -> Option<StyleValueData> {
    let (
        Some(BasicShapeData {
            kind: from_kind,
            v0: from_v0,
            v1: from_v1,
            v2: from_v2,
            v3: from_v3,
            v4: from_v4,
            fill_rule: from_fill_rule,
            points: from_points,
            path: from_path,
            commands: from_commands,
        }),
        Some(BasicShapeData {
            kind: to_kind,
            v0: to_v0,
            v1: to_v1,
            v2: to_v2,
            v3: to_v3,
            v4: to_v4,
            fill_rule: to_fill_rule,
            points: to_points,
            path: to_path,
            commands: to_commands,
        }),
    ) = (from.basic_shape(), to.basic_shape())
    else {
        return None;
    };

    // https://drafts.csswg.org/css-shapes-1/#interpolating-shape
    // shape() and path() functions can be interpolated with each other if their associated list of path data commands
    // is the same length and has the same commands, in order, with the first command of the path() function
    // interpolating with the initial <coordinate-pair> in the shape() function.
    // If the starting and ending values are both path() functions, the interpolated value is a path() function;
    // otherwise it's a shape() function.
    if matches!(
        (*from_kind, *to_kind),
        (BASIC_SHAPE_PATH, BASIC_SHAPE_SHAPE) | (BASIC_SHAPE_SHAPE, BASIC_SHAPE_PATH)
    ) {
        let from_converted = if *from_kind == BASIC_SHAPE_PATH {
            Some(from_path.parsed()?.to_shape_commands()?)
        } else {
            None
        };
        let to_converted = if *to_kind == BASIC_SHAPE_PATH {
            Some(to_path.parsed()?.to_shape_commands()?)
        } else {
            None
        };
        let from_parts = from_converted.as_ref().map_or(
            (*from_fill_rule, from_commands.as_slice(), from_points.as_slice()),
            |(commands, points)| (*from_fill_rule, commands.as_slice(), points.as_slice()),
        );
        let to_parts = to_converted.as_ref().map_or(
            (*to_fill_rule, to_commands.as_slice(), to_points.as_slice()),
            |(commands, points)| (*to_fill_rule, commands.as_slice(), points.as_slice()),
        );
        return interpolate_shape_commands(property_id, from_parts, to_parts, delta);
    }

    // https://drafts.csswg.org/css-shapes-1/#basic-shape-interpolation
    if from_kind != to_kind {
        return None;
    }

    let empty = empty_retained_style_value;
    match *from_kind {
        BASIC_SHAPE_INSET => {
            // If both shapes are of type inset(), interpolate between each value in the shape functions.
            Some(StyleValueData::BasicShape {
                shape: OwnedBasicShapeData::new(BasicShapeData {
                    kind: *from_kind,
                    v0: interpolate_basic_shape_component(property_id, from_v0, to_v0, delta),
                    v1: interpolate_basic_shape_component(property_id, from_v1, to_v1, delta),
                    v2: interpolate_basic_shape_component(property_id, from_v2, to_v2, delta),
                    v3: interpolate_basic_shape_component(property_id, from_v3, to_v3, delta),
                    // NB: The border radii of the inset cannot become negative.
                    v4: interpolate_scalar_value(property_id, from_v4.data(), to_v4.data(), delta, &[])
                        .into_value()
                        .unwrap_or_else(|| interpolate_basic_shape_component(property_id, from_v4, to_v4, delta)),
                    fill_rule: 0,
                    points: empty_shape_points(),
                    path: crate::css::css_path::CssPath::none(),
                    commands: crate::css::style_value::ShapeCommands::default(),
                }),
            })
        }
        BASIC_SHAPE_CIRCLE | BASIC_SHAPE_ELLIPSE => {
            // If both shapes are the same type, that type is ellipse() or circle(), and the radiuses are specified
            // as <length-percentage> (rather than keywords), interpolate between each value in the shape functions.
            let radius =
                interpolate_scalar_value(property_id, from_v0.data(), to_v0.data(), delta, &[]).into_value()?;
            let position = match (from_v1.optional_data(), to_v1.optional_data()) {
                (None, None) => empty(),
                _ => {
                    let from_default;
                    let to_default;
                    let from = if from_v1.optional_data().is_some() {
                        from_v1
                    } else {
                        from_default = retained_computed_center_position();
                        &from_default
                    };
                    let to = if to_v1.optional_data().is_some() {
                        to_v1
                    } else {
                        to_default = retained_computed_center_position();
                        &to_default
                    };
                    interpolate_scalar_value(property_id, from.data(), to.data(), delta, &[]).into_value()?
                }
            };
            Some(StyleValueData::BasicShape {
                shape: OwnedBasicShapeData::new(BasicShapeData {
                    kind: *from_kind,
                    v0: radius,
                    v1: position,
                    v2: empty(),
                    v3: empty(),
                    v4: empty(),
                    fill_rule: 0,
                    points: empty_shape_points(),
                    path: crate::css::css_path::CssPath::none(),
                    commands: crate::css::style_value::ShapeCommands::default(),
                }),
            })
        }
        BASIC_SHAPE_POLYGON => {
            // If both shapes are of type polygon(), both polygons have the same number of vertices, and use the
            // same <'fill-rule'>, interpolate between each value in the shape functions.
            if from_fill_rule != to_fill_rule || from_points.as_slice().len() != to_points.as_slice().len() {
                return None;
            }
            let points = from_points
                .as_slice()
                .iter()
                .zip(to_points.as_slice())
                .map(|(from, to)| {
                    let [from_x, from_y] = from.values();
                    let [to_x, to_y] = to.values();
                    RetainedShapePoint::from_retained_values(
                        interpolate_basic_shape_component(property_id, from_x, to_x, delta),
                        interpolate_basic_shape_component(property_id, from_y, to_y, delta),
                    )
                })
                .collect();
            let radius = if from_v0.optional_data().is_none() && to_v0.optional_data().is_none() {
                empty()
            } else {
                clamp_negative_length_to_zero(interpolate_basic_shape_component(
                    property_id,
                    &polygon_radius(from_v0),
                    &polygon_radius(to_v0),
                    delta,
                ))
            };
            Some(StyleValueData::BasicShape {
                shape: OwnedBasicShapeData::new(BasicShapeData {
                    kind: *from_kind,
                    v0: radius,
                    v1: empty(),
                    v2: empty(),
                    v3: empty(),
                    v4: empty(),
                    fill_rule: *from_fill_rule,
                    points: RetainedShapePointList::from_vec(points),
                    path: crate::css::css_path::CssPath::none(),
                    commands: crate::css::style_value::ShapeCommands::default(),
                }),
            })
        }
        BASIC_SHAPE_PATH => {
            // https://drafts.csswg.org/css-shapes-1/#interpolating-shape
            // If the starting and ending values are both path() functions, the interpolated value is a path() function;
            if from_fill_rule != to_fill_rule {
                return None;
            }
            // NB: Like other engines, paths interpolate as absolute commands, so that paths with relative and absolute
            //     commands interpolate with each other.
            let (from_path, to_path) = (from_path.parsed()?, to_path.parsed()?);
            let (from_absolute, to_absolute) = (from_path.to_absolute(), to_path.to_absolute());
            let path = from_absolute
                .as_ref()
                .unwrap_or(from_path)
                .interpolate(to_absolute.as_ref().unwrap_or(to_path), delta as f32)?;
            Some(StyleValueData::BasicShape {
                shape: OwnedBasicShapeData::new(BasicShapeData {
                    kind: *from_kind,
                    v0: empty(),
                    v1: empty(),
                    v2: empty(),
                    v3: empty(),
                    v4: empty(),
                    fill_rule: *from_fill_rule,
                    points: empty_shape_points(),
                    path: crate::css::css_path::CssPath::new(path),
                    commands: crate::css::style_value::ShapeCommands::default(),
                }),
            })
        }
        BASIC_SHAPE_SHAPE => interpolate_shape_commands(
            property_id,
            (*from_fill_rule, from_commands.as_slice(), from_points.as_slice()),
            (*to_fill_rule, to_commands.as_slice(), to_points.as_slice()),
            delta,
        ),
        _ => None,
    }
}

/// https://drafts.csswg.org/css-shapes-1/#interpolating-shape
/// Interpolates the commands of two shape() functions, or of a shape() and a path() function, into a shape().
fn interpolate_shape_commands(
    property_id: u16,
    (from_fill_rule, from_commands, from_points): (u8, &[crate::css::style_value::ShapeCommand], &[RetainedShapePoint]),
    (to_fill_rule, to_commands, to_points): (u8, &[crate::css::style_value::ShapeCommand], &[RetainedShapePoint]),
    delta: f64,
) -> Option<StyleValueData> {
    let empty = empty_retained_style_value;
    // https://drafts.csswg.org/css-shapes-1/#interpolating-shape
    // For this purpose, commands are "the same" if they use the same command keyword, and use the same
    // <by-to> keyword. For curve and smooth, they also must have the same number of control points.
    if from_fill_rule != to_fill_rule
        || from_commands.len() != to_commands.len()
        || from_points.len() != to_points.len()
    {
        return None;
    }
    // If an arc command has different <arc-sweep> between its starting and ending list, then the
    // interpolated result uses cw for any progress value between 0 and 1. If it has different <arc-size>
    // keywords, then the interpolated result uses large for any progress value between 0 and 1.
    let flag = |from: bool, to: bool| {
        if from == to || delta <= 0.0 {
            from
        } else if delta >= 1.0 {
            to
        } else {
            true
        }
    };
    let mut commands = Vec::with_capacity(from_commands.len());
    for (from, to) in from_commands.iter().zip(to_commands) {
        if from.kind != to.kind
            || from.relative != to.relative
            || from.control_point_count != to.control_point_count
            || from.control_points != to.control_points
        {
            return None;
        }
        let mut command = *from;
        command.arc_has_one_radius = from.arc_has_one_radius && to.arc_has_one_radius;
        command.arc_clockwise = flag(from.arc_clockwise, to.arc_clockwise);
        command.arc_large = flag(from.arc_large, to.arc_large);
        command.arc_has_rotation = from.arc_has_rotation || to.arc_has_rotation;
        commands.push(command);
    }
    let mut points = Vec::with_capacity(from_points.len());
    for (from, to) in from_points.iter().zip(to_points) {
        let [from_x, from_y] = from.values();
        let [to_x, to_y] = to.values();
        let interpolate = |from: &RetainedStyleValueData, to: &RetainedStyleValueData| match (
            from.optional_data(),
            to.optional_data(),
        ) {
            (None, None) => Some(empty()),
            (Some(from), Some(to)) => interpolate_scalar_value(property_id, from, to, delta, &[]).into_value(),
            _ => None,
        };
        points.push(RetainedShapePoint::from_retained_values(
            interpolate(from_x, to_x)?,
            interpolate(from_y, to_y)?,
        ));
    }
    Some(StyleValueData::BasicShape {
        shape: OwnedBasicShapeData::new(BasicShapeData {
            kind: BASIC_SHAPE_SHAPE,
            v0: empty(),
            v1: empty(),
            v2: empty(),
            v3: empty(),
            v4: empty(),
            fill_rule: from_fill_rule,
            points: RetainedShapePointList::from_vec(points),
            path: crate::css::css_path::CssPath::none(),
            commands: crate::css::style_value::ShapeCommands::from_vec(commands),
        }),
    })
}

fn composite_retained_value(
    underlying: &RetainedStyleValueData,
    animated: &RetainedStyleValueData,
    operation: FfiCompositeOperation,
) -> Option<RetainedStyleValueData> {
    composite_scalar_value(underlying.data(), animated.data(), operation).into_value()
}

fn composite_radial_size(
    underlying: RadialSizeComponents<'_>,
    animated: RadialSizeComponents<'_>,
    operation: FfiCompositeOperation,
) -> Option<StyleValueData> {
    // https://drafts.csswg.org/css-images-4/#interpolating-gradients
    // https://drafts.csswg.org/css-shapes-1/#basic-shape-interpolation
    // FIXME: Radial extents should disallow composition for basic-shape values but should be converted into their
    //        equivalent length-percentage values for radial gradients
    if underlying.is_extent_0
        || (underlying.component_count == 2 && underlying.is_extent_1)
        || animated.is_extent_0
        || (animated.component_count == 2 && animated.is_extent_1)
    {
        return None;
    }

    let composite = |underlying: &RetainedStyleValueData, animated: &RetainedStyleValueData| {
        composite_retained_value(underlying, animated, operation)
    };
    if underlying.component_count == 1 && animated.component_count == 1 {
        return Some(StyleValueData::RadialSize(StyleValueBox::new(RadialSizePayload {
            component_count: 1,
            is_extent_0: false,
            extent_0: 0,
            value_0: composite(underlying.value_0, animated.value_0)?,
            is_extent_1: false,
            extent_1: 0,
            value_1: empty_retained_style_value(),
        })));
    }

    let underlying_vertical = if underlying.component_count == 2 {
        underlying.value_1
    } else {
        underlying.value_0
    };
    let animated_vertical = if animated.component_count == 2 {
        animated.value_1
    } else {
        animated.value_0
    };
    Some(StyleValueData::RadialSize(StyleValueBox::new(RadialSizePayload {
        component_count: 2,
        is_extent_0: false,
        extent_0: 0,
        value_0: composite(underlying.value_0, animated.value_0)?,
        is_extent_1: false,
        extent_1: 0,
        value_1: composite(underlying_vertical, animated_vertical)?,
    })))
}

fn composite_basic_shape(
    underlying: &StyleValueData,
    animated: &StyleValueData,
    operation: FfiCompositeOperation,
) -> Option<StyleValueData> {
    let (
        Some(BasicShapeData {
            kind: underlying_kind,
            v0: underlying_v0,
            v1: underlying_v1,
            v2: underlying_v2,
            v3: underlying_v3,
            v4: underlying_v4,
            fill_rule: underlying_fill_rule,
            points: underlying_points,
            ..
        }),
        Some(BasicShapeData {
            kind: animated_kind,
            v0: animated_v0,
            v1: animated_v1,
            v2: animated_v2,
            v3: animated_v3,
            v4: animated_v4,
            fill_rule: animated_fill_rule,
            points: animated_points,
            ..
        }),
    ) = (underlying.basic_shape(), animated.basic_shape())
    else {
        return None;
    };
    if underlying_kind != animated_kind {
        return None;
    }

    let empty = empty_retained_style_value;
    match *underlying_kind {
        BASIC_SHAPE_INSET => Some(StyleValueData::BasicShape {
            shape: OwnedBasicShapeData::new(BasicShapeData {
                kind: *underlying_kind,
                v0: composite_retained_value(underlying_v0, animated_v0, operation)?,
                v1: composite_retained_value(underlying_v1, animated_v1, operation)?,
                v2: composite_retained_value(underlying_v2, animated_v2, operation)?,
                v3: composite_retained_value(underlying_v3, animated_v3, operation)?,
                v4: composite_retained_value(underlying_v4, animated_v4, operation)?,
                fill_rule: 0,
                points: empty_shape_points(),
                path: crate::css::css_path::CssPath::none(),
                commands: crate::css::style_value::ShapeCommands::default(),
            }),
        }),
        BASIC_SHAPE_CIRCLE | BASIC_SHAPE_ELLIPSE => {
            let position = match (underlying_v1.optional_data(), animated_v1.optional_data()) {
                (None, None) => empty(),
                _ => {
                    let underlying_default;
                    let animated_default;
                    let underlying = if underlying_v1.optional_data().is_some() {
                        underlying_v1
                    } else {
                        underlying_default = retained_computed_center_position();
                        &underlying_default
                    };
                    let animated = if animated_v1.optional_data().is_some() {
                        animated_v1
                    } else {
                        animated_default = retained_computed_center_position();
                        &animated_default
                    };
                    composite_retained_value(underlying, animated, operation)?
                }
            };
            Some(StyleValueData::BasicShape {
                shape: OwnedBasicShapeData::new(BasicShapeData {
                    kind: *underlying_kind,
                    v0: composite_retained_value(underlying_v0, animated_v0, operation)?,
                    v1: position,
                    v2: empty(),
                    v3: empty(),
                    v4: empty(),
                    fill_rule: 0,
                    points: empty_shape_points(),
                    path: crate::css::css_path::CssPath::none(),
                    commands: crate::css::style_value::ShapeCommands::default(),
                }),
            })
        }
        BASIC_SHAPE_POLYGON => {
            if underlying_fill_rule != animated_fill_rule
                || underlying_points.as_slice().len() != animated_points.as_slice().len()
            {
                return None;
            }
            let points = underlying_points
                .as_slice()
                .iter()
                .zip(animated_points.as_slice())
                .map(|(underlying, animated)| {
                    let [underlying_x, underlying_y] = underlying.values();
                    let [animated_x, animated_y] = animated.values();
                    Some(RetainedShapePoint::from_retained_values(
                        composite_retained_value(underlying_x, animated_x, operation)?,
                        composite_retained_value(underlying_y, animated_y, operation)?,
                    ))
                })
                .collect::<Option<Vec<_>>>()?;
            let radius = if underlying_v0.optional_data().is_none() && animated_v0.optional_data().is_none() {
                empty()
            } else {
                clamp_negative_length_to_zero(composite_retained_value(
                    &polygon_radius(underlying_v0),
                    &polygon_radius(animated_v0),
                    operation,
                )?)
            };
            Some(StyleValueData::BasicShape {
                shape: OwnedBasicShapeData::new(BasicShapeData {
                    kind: *underlying_kind,
                    v0: radius,
                    v1: empty(),
                    v2: empty(),
                    v3: empty(),
                    v4: empty(),
                    fill_rule: *underlying_fill_rule,
                    points: RetainedShapePointList::from_vec(points),
                    path: crate::css::css_path::CssPath::none(),
                    commands: crate::css::style_value::ShapeCommands::default(),
                }),
            })
        }
        _ => None,
    }
}

/// An offset-path value split into its path and its <coord-box>, which defaults to border-box.
fn split_offset_path(value: &StyleValueData) -> Option<(Option<&StyleValueData>, u16)> {
    use crate::css::css_enums::keyword;
    match value {
        StyleValueData::Keyword { keyword: keyword::NONE } => None,
        StyleValueData::Keyword { keyword } => Some((None, *keyword)),
        StyleValueData::ValueList { values, .. } => match values.as_slice() {
            [path, box_value] => match box_value.data() {
                StyleValueData::Keyword { keyword } => Some((Some(path.data()), *keyword)),
                _ => None,
            },
            _ => None,
        },
        path => Some((Some(path), keyword::BORDER_BOX)),
    }
}

fn join_offset_path(path: StyleValueData, coord_box: u16) -> StyleValueData {
    if coord_box == crate::css::css_enums::keyword::BORDER_BOX {
        return path;
    }
    StyleValueData::ValueList {
        values: RetainedStyleValueDataList::from_retained_values(vec![
            RetainedStyleValueData::from_arc(StyleValueArc::new(path)),
            RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Keyword { keyword: coord_box })),
        ]),
        separator: 0,
        collapsible: false,
    }
}

/// https://drafts.csswg.org/motion-1/#offset-path-property
/// Animation type: by computed value
fn interpolate_offset_path(
    property_id: u16,
    from: &StyleValueData,
    to: &StyleValueData,
    delta: f64,
) -> Option<StyleValueData> {
    let (Some((Some(from_path), from_box)), Some((Some(to_path), to_box))) =
        (split_offset_path(from), split_offset_path(to))
    else {
        return None;
    };
    // NB: Paths against different reference boxes do not interpolate, like basic shapes with different reference boxes.
    if from_box != to_box {
        return None;
    }
    let path = match (from_path, to_path) {
        (StyleValueData::Ray { .. }, StyleValueData::Ray { .. }) => {
            interpolate_ray(property_id, from_path, to_path, delta)?
        }
        (StyleValueData::BasicShape { .. }, StyleValueData::BasicShape { .. }) => {
            interpolate_basic_shape(property_id, from_path, to_path, delta)?
        }
        _ => return None,
    };
    Some(join_offset_path(path, from_box))
}

/// https://drafts.csswg.org/motion-1/#ray-function
/// NB: Rays interpolate their angles and positions when they have the same size and containment.
fn interpolate_ray(property_id: u16, from: &StyleValueData, to: &StyleValueData, delta: f64) -> Option<StyleValueData> {
    let (StyleValueData::Ray(ray_payload_1), StyleValueData::Ray(ray_payload_2)) = (from, to) else {
        return None;
    };
    let RayPayload {
        size: from_size,
        contain: from_contain,
        angle: from_angle,
        position: from_position,
    } = &**ray_payload_1;
    let RayPayload {
        size: to_size,
        contain: to_contain,
        angle: to_angle,
        position: to_position,
    } = &**ray_payload_2;
    if from_size != to_size || from_contain != to_contain {
        return None;
    }
    let angle = interpolate_scalar_value(property_id, from_angle.data(), to_angle.data(), delta, &[]).into_value()?;
    let position = match (from_position.optional_data(), to_position.optional_data()) {
        (None, None) => empty_retained_style_value(),
        (Some(from_position), Some(to_position)) => {
            interpolate_scalar_value(property_id, from_position, to_position, delta, &[]).into_value()?
        }
        _ => return None,
    };
    Some(StyleValueData::Ray(StyleValueBox::new(RayPayload {
        size: *from_size,
        contain: *from_contain,
        angle,
        position,
    })))
}

fn composite_offset_path(
    underlying: &StyleValueData,
    animated: &StyleValueData,
    operation: FfiCompositeOperation,
) -> Option<StyleValueData> {
    let (Some((Some(underlying_path), underlying_box)), Some((Some(animated_path), animated_box))) =
        (split_offset_path(underlying), split_offset_path(animated))
    else {
        return None;
    };
    if underlying_box != animated_box {
        return None;
    }
    let path = match (underlying_path, animated_path) {
        (StyleValueData::Ray(ray_payload_1), StyleValueData::Ray(ray_payload_2)) => {
            let RayPayload {
                size: underlying_size,
                contain: underlying_contain,
                angle: underlying_angle,
                position: underlying_position,
            } = &**ray_payload_1;
            let RayPayload {
                size,
                contain,
                angle,
                position,
            } = &**ray_payload_2;
            if underlying_size != size || underlying_contain != contain {
                return None;
            }
            let position = match (underlying_position.optional_data(), position.optional_data()) {
                (None, None) => empty_retained_style_value(),
                (Some(_), Some(_)) => composite_retained_value(underlying_position, position, operation)?,
                _ => return None,
            };
            StyleValueData::Ray(StyleValueBox::new(RayPayload {
                size: *size,
                contain: *contain,
                angle: composite_retained_value(underlying_angle, angle, operation)?,
                position,
            }))
        }
        (StyleValueData::BasicShape { .. }, StyleValueData::BasicShape { .. }) => {
            composite_basic_shape(underlying_path, animated_path, operation)?
        }
        _ => return None,
    };
    Some(join_offset_path(path, animated_box))
}

/// An offset-rotate value as whether it has auto, and its angle in degrees.
fn split_offset_rotate(value: &StyleValueData) -> Option<(bool, f64)> {
    use crate::css::css_enums::keyword;
    match value {
        StyleValueData::Keyword { keyword: keyword::AUTO } => Some((true, 0.0)),
        StyleValueData::Angle { value, unit } => Some((false, angle_to_degrees(*value, *unit)?)),
        StyleValueData::ValueList { values, .. } => match values.as_slice() {
            [first, angle] if matches!(first.data(), StyleValueData::Keyword { keyword: keyword::AUTO }) => {
                let StyleValueData::Angle { value, unit } = angle.data() else {
                    return None;
                };
                Some((true, angle_to_degrees(*value, *unit)?))
            }
            _ => None,
        },
        _ => None,
    }
}

fn join_offset_rotate(auto: bool, degrees: f64) -> StyleValueData {
    let angle = StyleValueData::Angle {
        value: degrees,
        unit: 0,
    };
    if !auto {
        return angle;
    }
    StyleValueData::ValueList {
        values: RetainedStyleValueDataList::from_retained_values(vec![
            RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Keyword {
                keyword: crate::css::css_enums::keyword::AUTO,
            })),
            RetainedStyleValueData::from_arc(StyleValueArc::new(angle)),
        ]),
        separator: 0,
        collapsible: false,
    }
}

/// https://drafts.csswg.org/motion-1/#offset-rotate-property
/// Animation type: by computed value
/// NB: Values interpolate their angles when both or neither have auto.
fn interpolate_offset_rotate(from: &StyleValueData, to: &StyleValueData, delta: f64) -> Option<StyleValueData> {
    let ((from_auto, from_degrees), (to_auto, to_degrees)) = (split_offset_rotate(from)?, split_offset_rotate(to)?);
    if from_auto != to_auto {
        return None;
    }
    Some(join_offset_rotate(
        from_auto,
        interpolate_f64(from_degrees, to_degrees, delta, None),
    ))
}

fn composite_offset_rotate(underlying: &StyleValueData, animated: &StyleValueData) -> Option<StyleValueData> {
    let ((underlying_auto, underlying_degrees), (animated_auto, animated_degrees)) =
        (split_offset_rotate(underlying)?, split_offset_rotate(animated)?);
    if underlying_auto != animated_auto {
        return None;
    }
    Some(join_offset_rotate(animated_auto, underlying_degrees + animated_degrees))
}

fn is_individual_transform_property(property: u16) -> bool {
    matches!(
        property,
        crate::css::property_metadata::property_id::ROTATE
            | crate::css::property_metadata::property_id::SCALE
            | crate::css::property_metadata::property_id::TRANSLATE
    )
}

// Decode a computed rotate property value into an unnormalized axis and an angle in degrees.
fn decode_rotation(value: &StyleValueData) -> Option<([f64; 3], f64)> {
    if matches!(value, StyleValueData::Keyword { keyword } if *keyword == crate::css::style_compute::none_keyword()) {
        return Some(([0.0, 0.0, 1.0], 0.0));
    }
    let StyleValueData::Transformation(transformation_payload) = value else {
        return None;
    };
    let TransformationPayload {
        transform_function,
        values,
        ..
    } = &**transformation_payload;
    match (*transform_function, values.as_slice()) {
        (TRANSFORM_FUNCTION_ROTATE | TRANSFORM_FUNCTION_ROTATE_Z, [angle]) => {
            Some(([0.0, 0.0, 1.0], resolve_animation_angle(None, angle.data())?))
        }
        (TRANSFORM_FUNCTION_ROTATE_X, [angle]) => Some(([1.0, 0.0, 0.0], resolve_animation_angle(None, angle.data())?)),
        (TRANSFORM_FUNCTION_ROTATE_Y, [angle]) => Some(([0.0, 1.0, 0.0], resolve_animation_angle(None, angle.data())?)),
        (TRANSFORM_FUNCTION_ROTATE_3D, [x, y, z, angle]) => Some((
            [
                resolve_animation_number(None, x.data())?,
                resolve_animation_number(None, y.data())?,
                resolve_animation_number(None, z.data())?,
            ],
            resolve_animation_angle(None, angle.data())?,
        )),
        _ => None,
    }
}

// Find a shared rotation axis for two rotations, treating a rotation with a zero axis or a zero
// angle as contributing no rotation. Returns the shared normalized axis with both angles, or None
// when the axes genuinely differ.
fn common_rotation_axis(
    underlying_axis: [f64; 3],
    underlying_angle: f64,
    animated_axis: [f64; 3],
    animated_angle: f64,
) -> Option<([f64; 3], f64, f64)> {
    let epsilon = 1e-4;
    let length_squared = |axis: [f64; 3]| axis.iter().map(|component| component * component).sum::<f64>();
    let normalize = |axis: [f64; 3]| {
        let length = length_squared(axis).sqrt();
        [axis[0] / length, axis[1] / length, axis[2] / length]
    };
    let underlying_axis_is_zero = length_squared(underlying_axis) < epsilon * epsilon;
    let animated_axis_is_zero = length_squared(animated_axis) < epsilon * epsilon;
    let (underlying_is_zero, animated_is_zero) = if underlying_axis_is_zero || animated_axis_is_zero {
        (underlying_axis_is_zero, animated_axis_is_zero)
    } else {
        (underlying_angle.abs() < epsilon, animated_angle.abs() < epsilon)
    };
    if underlying_is_zero && animated_is_zero {
        return Some(([0.0, 0.0, 1.0], 0.0, 0.0));
    }
    if underlying_is_zero {
        return Some((normalize(animated_axis), 0.0, animated_angle));
    }
    if animated_is_zero {
        return Some((normalize(underlying_axis), underlying_angle, 0.0));
    }
    let dot = underlying_axis[0] * animated_axis[0]
        + underlying_axis[1] * animated_axis[1]
        + underlying_axis[2] * animated_axis[2];
    if dot < 0.0 {
        return None;
    }
    let error = (1.0 - (dot * dot) / (length_squared(underlying_axis) * length_squared(animated_axis))).abs();
    if error > epsilon {
        return None;
    }
    Some((normalize(underlying_axis), underlying_angle, animated_angle))
}

fn individual_rotation_value(axis: [f64; 3], angle_degrees: f64) -> StyleValueData {
    let angle = RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Angle {
        value: angle_degrees,
        unit: 0,
    }));
    if axis == [0.0, 0.0, 1.0] {
        return StyleValueData::Transformation(StyleValueBox::new(TransformationPayload {
            property: crate::css::property_metadata::property_id::ROTATE,
            transform_function: TRANSFORM_FUNCTION_ROTATE,
            values: RetainedStyleValueDataList::from_retained_values(vec![angle]),
            matrix_values: crate::css::style_value::RetainedStyleValueDataList::from_retained_values(Vec::new()),
        }));
    }
    StyleValueData::Transformation(StyleValueBox::new(TransformationPayload {
        property: crate::css::property_metadata::property_id::ROTATE,
        transform_function: TRANSFORM_FUNCTION_ROTATE_3D,
        values: RetainedStyleValueDataList::from_retained_values(vec![
            retained_number(axis[0]),
            retained_number(axis[1]),
            retained_number(axis[2]),
            angle,
        ]),
        matrix_values: crate::css::style_value::RetainedStyleValueDataList::from_retained_values(Vec::new()),
    }))
}

fn composite_rotate(underlying: &StyleValueData, animated: &StyleValueData) -> Option<StyleValueData> {
    composite_rotate_impl(underlying, animated)
        .map(|value| preserve_transform_matrix_values(value, &[underlying, animated]))
}

fn composite_rotate_impl(underlying: &StyleValueData, animated: &StyleValueData) -> Option<StyleValueData> {
    let (underlying_axis, underlying_angle) = decode_rotation(underlying)?;
    let (animated_axis, animated_angle) = decode_rotation(animated)?;

    if let Some((axis, underlying_angle, animated_angle)) =
        common_rotation_axis(underlying_axis, underlying_angle, animated_axis, animated_angle)
    {
        return Some(individual_rotation_value(axis, underlying_angle + animated_angle));
    }

    let to_quaternion = |axis: [f64; 3], angle_degrees: f64| {
        let length = axis.iter().map(|component| component * component).sum::<f64>().sqrt();
        let half_angle = angle_degrees.to_radians() / 2.0;
        let (sin_half_angle, cos_half_angle) = trigonometry::sincos_f64(half_angle);
        [
            axis[0] / length * sin_half_angle,
            axis[1] / length * sin_half_angle,
            axis[2] / length * sin_half_angle,
            cos_half_angle,
        ]
    };
    let [x1, y1, z1, w1] = to_quaternion(
        underlying_axis,
        effective_rotation_radians(underlying)
            .map(f64::to_degrees)
            .unwrap_or(underlying_angle),
    );
    let [x2, y2, z2, w2] = to_quaternion(
        animated_axis,
        effective_rotation_radians(animated)
            .map(f64::to_degrees)
            .unwrap_or(animated_angle),
    );

    let mut product = [
        w1 * x2 + x1 * w2 + y1 * z2 - z1 * y2,
        w1 * y2 - x1 * z2 + y1 * w2 + z1 * x2,
        w1 * z2 + x1 * y2 - y1 * x2 + z1 * w2,
        w1 * w2 - x1 * x2 - y1 * y2 - z1 * z2,
    ];
    if product[3] < 0.0 {
        product = product.map(|component| -component);
    }
    let angle = 2.0 * math::acos(product[3].clamp(-1.0, 1.0));
    let sin_half_angle = (1.0 - product[3] * product[3]).max(0.0).sqrt();
    let axis = if sin_half_angle < 1e-5 {
        [0.0, 0.0, 1.0]
    } else {
        [
            product[0] / sin_half_angle,
            product[1] / sin_half_angle,
            product[2] / sin_half_angle,
        ]
    };
    Some(individual_rotation_value(axis, angle.to_degrees()))
}

fn composite_scale(
    underlying: &StyleValueData,
    animated: &StyleValueData,
    operation: FfiCompositeOperation,
) -> Option<StyleValueData> {
    let (Some(mut underlying), Some(mut animated)) =
        (decode_scale_components(underlying), decode_scale_components(animated))
    else {
        return None;
    };
    let is_3d = underlying.len() == 3 || animated.len() == 3;
    if is_3d {
        underlying.resize(3, 1.0);
        animated.resize(3, 1.0);
    }
    let values = underlying
        .into_iter()
        .zip(animated)
        .map(|(underlying, animated)| {
            let value = match operation {
                FfiCompositeOperation::Accumulate => underlying + animated - 1.0,
                _ => underlying * animated,
            };
            retained_number(value)
        })
        .collect();
    Some(StyleValueData::Transformation(StyleValueBox::new(
        TransformationPayload {
            property: crate::css::property_metadata::property_id::SCALE,
            transform_function: if is_3d {
                TRANSFORM_FUNCTION_SCALE_3D
            } else {
                TRANSFORM_FUNCTION_SCALE
            },
            values: RetainedStyleValueDataList::from_retained_values(values),
            matrix_values: crate::css::style_value::RetainedStyleValueDataList::from_retained_values(Vec::new()),
        },
    )))
}

fn composite_translate(
    underlying: &StyleValueData,
    animated: &StyleValueData,
    operation: FfiCompositeOperation,
) -> Option<StyleValueData> {
    let (Some(mut underlying), Some(mut animated)) = (
        decode_translate_components(underlying),
        decode_translate_components(animated),
    ) else {
        return None;
    };
    let is_3d = underlying.len() == 3 || animated.len() == 3;
    if is_3d {
        underlying.resize_with(3, retained_zero_px);
        animated.resize_with(3, retained_zero_px);
    }
    let values = underlying
        .iter()
        .zip(animated.iter())
        .map(|(underlying, animated)| {
            composite_scalar_value(underlying.data(), animated.data(), operation).into_value()
        })
        .collect::<Option<Vec<_>>>()?;
    Some(StyleValueData::Transformation(StyleValueBox::new(
        TransformationPayload {
            property: crate::css::property_metadata::property_id::TRANSLATE,
            transform_function: if is_3d {
                TRANSFORM_FUNCTION_TRANSLATE_3D
            } else {
                TRANSFORM_FUNCTION_TRANSLATE
            },
            values: RetainedStyleValueDataList::from_retained_values(values),
            matrix_values: crate::css::style_value::RetainedStyleValueDataList::from_retained_values(Vec::new()),
        },
    )))
}

fn composite_individual_transform(
    property: u16,
    underlying: &StyleValueData,
    animated: &StyleValueData,
    operation: FfiCompositeOperation,
) -> Option<StyleValueData> {
    if property == crate::css::property_metadata::property_id::ROTATE {
        return composite_rotate(underlying, animated);
    }
    if property == crate::css::property_metadata::property_id::SCALE {
        return composite_scale(underlying, animated, operation);
    }
    if property == crate::css::property_metadata::property_id::TRANSLATE {
        return composite_translate(underlying, animated, operation);
    }
    None
}

/// Combines two tuples component by component: an absent or keyword component combines only with
/// an equal one, which it keeps, and every other pair combines through `combine`. None where the
/// tuples do not match.
fn combine_tuples(
    from: &RetainedStyleValueDataList,
    to: &RetainedStyleValueDataList,
    combine: impl Fn(&StyleValueData, &StyleValueData) -> AnimationValueResult,
) -> Option<StyleValueData> {
    let (from, to) = (from.as_slice(), to.as_slice());
    if from.len() != to.len() {
        return None;
    }
    let values = from
        .iter()
        .zip(to)
        .map(
            |(from_value, to_value)| match (from_value.optional_data(), to_value.optional_data()) {
                (None, None) => Some(RetainedStyleValueData::none()),
                (Some(StyleValueData::Keyword { keyword: from }), Some(StyleValueData::Keyword { keyword: to })) => {
                    (from == to).then(|| from_value.clone())
                }
                (Some(StyleValueData::Keyword { .. }), _) | (_, Some(StyleValueData::Keyword { .. })) => None,
                (Some(from), Some(to)) => combine(from, to).into_value(),
                _ => None,
            },
        )
        .collect::<Option<Vec<_>>>()?;
    Some(StyleValueData::Tuple {
        values: RetainedStyleValueDataList::from_retained_values(values),
    })
}

fn add_paths(base: &StyleValueData, value: &StyleValueData, count: f64) -> Option<StyleValueArc> {
    let base = base.basic_shape()?.path.parsed()?;
    let value = value.basic_shape()?.path.parsed()?;
    let absolute_base = base.to_absolute();
    let absolute_value = value.to_absolute();
    let path = absolute_base
        .as_ref()
        .unwrap_or(base)
        .add(absolute_value.as_ref().unwrap_or(value), count)?;
    crate::css::parser::positions_shapes_parser::path_value(path, 0).map(StyleValueArc::new)
}

pub(crate) fn dash_array_lengths_differ(a: &StyleValueData, b: &StyleValueData) -> bool {
    matches!(
        (a, b),
        (StyleValueData::ValueList { values: a, .. }, StyleValueData::ValueList { values: b, .. }) if a.len() != b.len()
    )
}

// https://svgwg.org/svg2-draft/painting.html#StrokeDashing
// AD-HOC: SVG 2 makes stroke-dasharray non-additive, but SVG animations on the web add dashes with zero padding.
fn add_dash_arrays(base: &StyleValueData, delta: &StyleValueData, implicit_start: bool) -> Option<StyleValueArc> {
    let StyleValueData::ValueList {
        values: offsets,
        separator,
        collapsible,
    } = delta
    else {
        return None;
    };
    let offsets = offsets.as_slice();
    let values = match base {
        StyleValueData::ValueList { values, .. } => values.as_slice(),
        _ if crate::css::style_value::is_none_keyword(base) => &[],
        _ => return None,
    };
    if implicit_start && values.len() >= offsets.len() {
        return None;
    }
    let mut sums = Vec::with_capacity(values.len().max(offsets.len()));
    if implicit_start {
        sums.extend_from_slice(values);
        sums.resize_with(offsets.len(), retained_zero_px);
    } else {
        for (value, offset) in values.iter().zip(offsets) {
            sums.push(composite_scalar_value(value.data(), offset.data(), FfiCompositeOperation::Add).into_value()?);
        }
        let longer = if values.len() > offsets.len() { values } else { offsets };
        sums.extend_from_slice(&longer[sums.len()..]);
    }
    Some(StyleValueArc::new(StyleValueData::ValueList {
        values: RetainedStyleValueDataList::from_retained_values(sums),
        separator: *separator,
        collapsible: *collapsible,
    }))
}

pub(crate) fn add_animation_values(from: &StyleValueData, by: &StyleValueData) -> Option<StyleValueArc> {
    if let StyleValueData::Transformation(transform) = from
        && transform.property == crate::css::property_metadata::property_id::TRANSLATE
    {
        return composite_translate(from, by, FfiCompositeOperation::Add).map(StyleValueArc::new);
    }
    if from.basic_shape().is_some() {
        return add_paths(from, by, 1.0);
    }
    composite_scalar_value(from, by, FfiCompositeOperation::Add)
        .into_value()
        .map(RetainedStyleValueData::into_arc)
}

fn scaled_smil_value(value: &StyleValueData, count: f64) -> Option<StyleValueData> {
    use crate::css::calc::{BASE_TYPE_ANGLE, BASE_TYPE_LENGTH, BASE_TYPE_PERCENT, CalcNode, CalcNodeHandle, ResolveAs};

    Some(match *value {
        StyleValueData::Length { unit, value } => StyleValueData::Length {
            unit,
            value: value * count,
        },
        StyleValueData::Percentage { value } => StyleValueData::Percentage { value: value * count },
        StyleValueData::Number { value } => StyleValueData::Number { value: value * count },
        StyleValueData::Angle { value, unit } => StyleValueData::Angle {
            unit: 0,
            value: angle_to_degrees(value, unit)? * count,
        },
        StyleValueData::OpacityValue { value: ref endpoint } => {
            let StyleValueData::Number { value } = *endpoint.data() else {
                return None;
            };
            StyleValueData::OpacityValue {
                value: retained_number(value * count),
            }
        }
        StyleValueData::Calculated(ref calculation) => {
            let ty = calculation.resolved_type.to_calc();
            if !ty.matches_number(Some(ResolveAs::Number))
                && !matches!(
                    ty.entry_with_value_1_while_all_others_are_0(),
                    Some(BASE_TYPE_LENGTH | BASE_TYPE_ANGLE | BASE_TYPE_PERCENT)
                )
            {
                return None;
            }
            let product = CalcNode::Product(vec![
                calculation.rust_calculation.node_arc(),
                numeric_calculation_node(&StyleValueData::Number { value: count })?,
            ]);
            let mut scaled = calculation.clone();
            scaled.rust_calculation = CalcNodeHandle::from_arc(Arc::new(product));
            StyleValueData::Calculated(scaled)
        }
        StyleValueData::Transformation(ref transform)
            if transform.property == crate::css::property_metadata::property_id::TRANSLATE =>
        {
            let values = transform
                .values
                .as_slice()
                .iter()
                .map(|component| scaled_smil_value(component.data(), count).map(RetainedStyleValueData::from_owned))
                .collect::<Option<Vec<_>>>()?;
            let mut scaled = transform.clone();
            scaled.values = RetainedStyleValueDataList::from_retained_values(values);
            StyleValueData::Transformation(scaled)
        }
        _ => return None,
    })
}

fn accumulate_smil_value(
    context: &FfiAnimationContext,
    value: &StyleValueData,
    last: &StyleValueData,
    count: f64,
) -> Option<RetainedStyleValueData> {
    use crate::css::color_resolution::{ColorResolutionInput, EMPTY_INPUT, resolve_color_for_interpolation};

    match (value, last) {
        (StyleValueData::Integer { value }, StyleValueData::Integer { value: endpoint }) => {
            Some(RetainedStyleValueData::from_owned(StyleValueData::Integer {
                value: (f64::from(*value) + f64::from(*endpoint) * count) as i32,
            }))
        }
        (_, StyleValueData::BasicShape { .. }) => add_paths(value, last, count).map(RetainedStyleValueData::from_arc),
        (
            _,
            StyleValueData::ColorFunction(_)
            | StyleValueData::ColorMix(_)
            | StyleValueData::LightDark(_)
            | StyleValueData::ContrastColor { .. }
            | StyleValueData::Keyword { .. },
        ) => {
            let input = ColorResolutionInput {
                current_color_value: context.current_color.and_then(|color| color.optional_data()),
                ..EMPTY_INPUT
            };
            let srgb = |color| {
                let color = resolve_color_for_interpolation(color, &input)?;
                crate::css::color_conversion::convert(color.color_type, COLOR_TYPE_SRGB, color.components)
            };
            let sample = srgb(value)?;
            let endpoint = srgb(last)?;
            let channel = |i: usize| ((f64::from(sample[i]) + f64::from(endpoint[i]) * count) * 255.0).round() as u8;
            Some(retained_legacy_color(channel(0), channel(1), channel(2), channel(3)))
        }
        _ => add_animation_values(value, &scaled_smil_value(last, count)?).map(RetainedStyleValueData::from_arc),
    }
}

fn composite_scalar_value(
    underlying: &StyleValueData,
    animated: &StyleValueData,
    operation: FfiCompositeOperation,
) -> AnimationValueResult {
    if matches!(operation, FfiCompositeOperation::Replace) {
        return handled_without_value();
    }

    if let Some(context) = animation_calculation_context(underlying).or_else(|| animation_calculation_context(animated))
        && let (Some(underlying), Some(animated)) =
            (numeric_calculation_node(underlying), numeric_calculation_node(animated))
        && let Some((calculation, resolved_type)) = crate::css::calc::add_calculations(
            underlying,
            animated,
            context.has_percentages_resolve_as,
            context.resolve_as_is_number,
            context.resolve_as_base,
        )
    {
        // https://drafts.csswg.org/css-values-4/#combine-math
        // Addition of math functions, with each other or with numeric values and other numeric-valued functions, is defined as Vresult = calc(VA + VB).
        return handled_retained_value(retained_calculation(calculation, resolved_type, &context));
    }

    let needs_calculation = match (underlying, animated) {
        (StyleValueData::Calculated(_), _) | (_, StyleValueData::Calculated(_)) => true,
        (StyleValueData::Length { unit: a, .. }, StyleValueData::Length { unit: b, .. }) => a != b,
        _ => std::mem::discriminant(underlying) != std::mem::discriminant(animated),
    };
    if needs_calculation
        && let (Some(underlying), Some(animated)) = (
            length_percentage_calculation_node(underlying),
            length_percentage_calculation_node(animated),
        )
        && let Some((calculation, resolved_type)) =
            crate::css::calc::add_length_percentage_calculations(underlying, animated)
    {
        // https://drafts.csswg.org/css-values-4/#combine-mixed
        // Addition of <percentage> is defined the same as interpolation except by adding each component rather than interpolating it.
        return handled_retained_value(retained_length_percentage_calculation(calculation, resolved_type, &[]));
    }

    match (underlying, animated) {
        (StyleValueData::ColorFunction { .. }, StyleValueData::ColorFunction { .. }) => {
            // AD-HOC: css-values-4 states that the <color> type is not additive, but other engines
            // combine colors by adding their premultiplied components in the interpolation color space,
            // and WPT css/css-color/animation/color-composition.html expects that behavior.
            combine_legacy_rgb(underlying, animated, ColorCombination::Add)
                .or_else(|| combine_modern_color(underlying, animated, ColorCombination::Add))
                .map_or_else(handled_without_value, owned)
        }
        (StyleValueData::BasicShape { .. }, StyleValueData::BasicShape { .. }) => {
            composite_basic_shape(underlying, animated, operation).map_or_else(handled_without_value, owned)
        }
        (StyleValueData::RadialSize(radial_size_payload_1), StyleValueData::RadialSize(radial_size_payload_2)) => {
            let RadialSizePayload {
                component_count: underlying_component_count,
                is_extent_0: underlying_is_extent_0,
                value_0: underlying_value_0,
                is_extent_1: underlying_is_extent_1,
                value_1: underlying_value_1,
                ..
            } = &**radial_size_payload_1;
            let RadialSizePayload {
                component_count: animated_component_count,
                is_extent_0: animated_is_extent_0,
                value_0: animated_value_0,
                is_extent_1: animated_is_extent_1,
                value_1: animated_value_1,
                ..
            } = &**radial_size_payload_2;
            composite_radial_size(
                RadialSizeComponents {
                    component_count: *underlying_component_count,
                    is_extent_0: *underlying_is_extent_0,
                    value_0: underlying_value_0,
                    is_extent_1: *underlying_is_extent_1,
                    value_1: underlying_value_1,
                },
                RadialSizeComponents {
                    component_count: *animated_component_count,
                    is_extent_0: *animated_is_extent_0,
                    value_0: animated_value_0,
                    is_extent_1: *animated_is_extent_1,
                    value_1: animated_value_1,
                },
                operation,
            )
            .map_or_else(handled_without_value, owned)
        }
        (StyleValueData::Number { value: underlying }, StyleValueData::Number { value: animated }) => {
            // https://drafts.csswg.org/css-values-4/#combine-numbers
            // Addition of <number> is defined as Vresult = VA + VB.
            owned(StyleValueData::Number {
                value: underlying + animated,
            })
        }
        (StyleValueData::Integer { value: underlying }, StyleValueData::Integer { value: animated }) => {
            // https://drafts.csswg.org/css-values-4/#combine-integers
            // Addition of <integer> is defined as Vresult = VA + VB.
            owned(StyleValueData::Integer {
                value: underlying.saturating_add(*animated),
            })
        }
        (
            StyleValueData::Angle {
                value: underlying,
                unit: underlying_unit,
            },
            StyleValueData::Angle {
                value: animated,
                unit: animated_unit,
            },
        ) if underlying_unit == animated_unit => {
            // https://drafts.csswg.org/css-values-4/#combine-dimensions
            // Addition of compatible dimensions is defined as Vresult = VA + VB.
            owned(StyleValueData::Angle {
                value: underlying + animated,
                unit: *underlying_unit,
            })
        }
        (
            StyleValueData::Flex {
                value: underlying,
                unit: underlying_unit,
            },
            StyleValueData::Flex {
                value: animated,
                unit: animated_unit,
            },
        ) if underlying_unit == animated_unit => owned(StyleValueData::Flex {
            value: underlying + animated,
            unit: *underlying_unit,
        }),
        (
            StyleValueData::Frequency {
                value: underlying,
                unit: underlying_unit,
            },
            StyleValueData::Frequency {
                value: animated,
                unit: animated_unit,
            },
        ) if underlying_unit == animated_unit => owned(StyleValueData::Frequency {
            value: underlying + animated,
            unit: *underlying_unit,
        }),
        (
            StyleValueData::Length {
                value: underlying,
                unit: underlying_unit,
            },
            StyleValueData::Length {
                value: animated,
                unit: animated_unit,
            },
        ) if underlying_unit == animated_unit => owned(StyleValueData::Length {
            value: underlying + animated,
            unit: *underlying_unit,
        }),
        (StyleValueData::Percentage { value: underlying }, StyleValueData::Percentage { value: animated }) => {
            // https://drafts.csswg.org/css-values-4/#combine-mixed
            // Addition of <percentage> is defined the same as interpolation except by adding each component rather than interpolating it.
            owned(StyleValueData::Percentage {
                value: underlying + animated,
            })
        }
        (
            StyleValueData::Resolution {
                value: underlying,
                unit: underlying_unit,
            },
            StyleValueData::Resolution {
                value: animated,
                unit: animated_unit,
            },
        ) if underlying_unit == animated_unit => owned(StyleValueData::Resolution {
            value: underlying + animated,
            unit: *underlying_unit,
        }),
        (
            StyleValueData::Time {
                value: underlying,
                unit: underlying_unit,
            },
            StyleValueData::Time {
                value: animated,
                unit: animated_unit,
            },
        ) if underlying_unit == animated_unit => owned(StyleValueData::Time {
            value: underlying + animated,
            unit: *underlying_unit,
        }),
        (StyleValueData::OpacityValue { value: underlying }, StyleValueData::OpacityValue { value: animated }) => {
            let (StyleValueData::Number { value: underlying }, StyleValueData::Number { value: animated }) =
                (underlying.data(), animated.data())
            else {
                return handled_without_value();
            };

            // https://drafts.csswg.org/css-color-4/#propdef-opacity
            // Computed value: specified number, clamped to the range [0,1]
            let number = RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Number {
                value: (underlying + animated).clamp(0.0, 1.0),
            }));
            owned(StyleValueData::OpacityValue { value: number })
        }
        (
            StyleValueData::BackgroundSize(background_size_payload_1),
            StyleValueData::BackgroundSize(background_size_payload_2),
        ) => {
            let BackgroundSizePayload {
                size_x: underlying_x,
                size_y: underlying_y,
            } = &**background_size_payload_1;
            let BackgroundSizePayload {
                size_x: animated_x,
                size_y: animated_y,
            } = &**background_size_payload_2;
            let x = composite_scalar_value(underlying_x.data(), animated_x.data(), operation);
            let y = composite_scalar_value(underlying_y.data(), animated_y.data(), operation);
            if !x.handled || !y.handled {
                return handled_without_value();
            }
            let (Some(x_value), Some(y_value)) = (x.value, y.value) else {
                return handled_without_value();
            };
            owned(StyleValueData::BackgroundSize(StyleValueBox::new(
                BackgroundSizePayload {
                    size_x: x_value,
                    size_y: y_value,
                },
            )))
        }
        (StyleValueData::Edge { offset: underlying, .. }, StyleValueData::Edge { offset: animated, .. }) => {
            let (Some(underlying), Some(animated)) = (underlying.optional_data(), animated.optional_data()) else {
                return handled_without_value();
            };
            let result = composite_scalar_value(underlying, animated, operation);
            let Some(result_value) = result.into_value() else {
                return handled_without_value();
            };
            owned(StyleValueData::Edge {
                has_edge: false,
                edge: 0,
                offset: result_value,
            })
        }
        (StyleValueData::Position(position_payload_1), StyleValueData::Position(position_payload_2)) => {
            let PositionPayload {
                edge_x: underlying_x,
                edge_y: underlying_y,
            } = &**position_payload_1;
            let PositionPayload {
                edge_x: animated_x,
                edge_y: animated_y,
            } = &**position_payload_2;
            let x = composite_scalar_value(underlying_x.data(), animated_x.data(), operation);
            let y = composite_scalar_value(underlying_y.data(), animated_y.data(), operation);
            if !x.handled || !y.handled {
                return handled_without_value();
            }
            let (Some(x_value), Some(y_value)) = (x.value, y.value) else {
                return handled_without_value();
            };
            owned(StyleValueData::Position(StyleValueBox::new(PositionPayload {
                edge_x: x_value,
                edge_y: y_value,
            })))
        }
        (StyleValueData::Rect(rect_payload_1), StyleValueData::Rect(rect_payload_2)) => {
            let RectPayload {
                top: underlying_top,
                right: underlying_right,
                bottom: underlying_bottom,
                left: underlying_left,
            } = &**rect_payload_1;
            let RectPayload {
                top: animated_top,
                right: animated_right,
                bottom: animated_bottom,
                left: animated_left,
            } = &**rect_payload_2;
            let combine = |underlying: &RetainedStyleValueData, animated: &RetainedStyleValueData| {
                // NB: An auto offset has no amount to add, so combining it with another auto keeps it auto.
                if let (
                    StyleValueData::Keyword {
                        keyword: underlying_keyword,
                    },
                    StyleValueData::Keyword {
                        keyword: animated_keyword,
                    },
                ) = (underlying.data(), animated.data())
                    && underlying_keyword == animated_keyword
                {
                    return Ok(Some(animated.clone_retained()));
                }
                let result = composite_scalar_value(underlying.data(), animated.data(), operation);
                if !result.handled {
                    return Err(());
                }
                let Some(result_value) = result.value else {
                    return Ok(None);
                };
                Ok(Some(result_value))
            };
            let value = (|| {
                let Some(top) = combine(underlying_top, animated_top)? else {
                    return Ok(None);
                };
                let Some(right) = combine(underlying_right, animated_right)? else {
                    return Ok(None);
                };
                let Some(bottom) = combine(underlying_bottom, animated_bottom)? else {
                    return Ok(None);
                };
                let Some(left) = combine(underlying_left, animated_left)? else {
                    return Ok(None);
                };
                Ok(Some(StyleValueData::Rect(StyleValueBox::new(RectPayload {
                    top,
                    right,
                    bottom,
                    left,
                }))))
            })();
            match value {
                Err(()) => handled_without_value(),
                Ok(None) => handled_without_value(),
                Ok(Some(value)) => owned(value),
            }
        }
        (
            StyleValueData::BorderRadius(border_radius_payload_1),
            StyleValueData::BorderRadius(border_radius_payload_2),
        ) => {
            let BorderRadiusPayload {
                horizontal_radius: underlying_horizontal,
                vertical_radius: underlying_vertical,
                ..
            } = &**border_radius_payload_1;
            let BorderRadiusPayload {
                horizontal_radius: animated_horizontal,
                vertical_radius: animated_vertical,
                ..
            } = &**border_radius_payload_2;

            let horizontal =
                composite_scalar_value(underlying_horizontal.data(), animated_horizontal.data(), operation);
            let Some(horizontal) = horizontal.into_value() else {
                return handled_without_value();
            };
            let vertical = composite_scalar_value(underlying_vertical.data(), animated_vertical.data(), operation);
            let Some(vertical) = vertical.into_value() else {
                return handled_without_value();
            };
            owned(StyleValueData::BorderRadius(StyleValueBox::new(BorderRadiusPayload {
                is_elliptical: !radius_components_equal(horizontal.data(), vertical.data()),
                horizontal_radius: horizontal,
                vertical_radius: vertical,
            })))
        }
        (
            StyleValueData::BorderRadiusRect(border_radius_rect_payload_1),
            StyleValueData::BorderRadiusRect(border_radius_rect_payload_2),
        ) => {
            let BorderRadiusRectPayload {
                top_left: underlying_top_left,
                top_right: underlying_top_right,
                bottom_right: underlying_bottom_right,
                bottom_left: underlying_bottom_left,
            } = &**border_radius_rect_payload_1;
            let BorderRadiusRectPayload {
                top_left: animated_top_left,
                top_right: animated_top_right,
                bottom_right: animated_bottom_right,
                bottom_left: animated_bottom_left,
            } = &**border_radius_rect_payload_2;
            // https://drafts.csswg.org/web-animations-1/#animating-properties
            // Corresponding individual components of the computed values are combined (interpolated, added, or accumulated) using the indicated procedure for that value type (see CSS Values 4 § 3 Combining Values: Interpolation, Addition, and Accumulation).
            // If the number of components or the types of corresponding components do not match, or if any component value uses discrete animation and the two corresponding values do not match, then the property values combine as discrete.
            let combine = |underlying: &RetainedStyleValueData, animated: &RetainedStyleValueData| {
                let result = composite_scalar_value(underlying.data(), animated.data(), operation);
                if !result.handled {
                    return Err(());
                }
                let Some(result_value) = result.value else {
                    return Ok(None);
                };
                Ok(Some(result_value))
            };
            let value = (|| {
                let Some(top_left) = combine(underlying_top_left, animated_top_left)? else {
                    return Ok(None);
                };
                let Some(top_right) = combine(underlying_top_right, animated_top_right)? else {
                    return Ok(None);
                };
                let Some(bottom_right) = combine(underlying_bottom_right, animated_bottom_right)? else {
                    return Ok(None);
                };
                let Some(bottom_left) = combine(underlying_bottom_left, animated_bottom_left)? else {
                    return Ok(None);
                };
                Ok(Some(StyleValueData::BorderRadiusRect(StyleValueBox::new(
                    BorderRadiusRectPayload {
                        top_left,
                        top_right,
                        bottom_right,
                        bottom_left,
                    },
                ))))
            })();
            match value {
                Err(()) => handled_without_value(),
                Ok(None) => handled_without_value(),
                Ok(Some(value)) => owned(value),
            }
        }
        (
            StyleValueData::BorderImageSlice(border_image_slice_payload_1),
            StyleValueData::BorderImageSlice(border_image_slice_payload_2),
        ) => {
            let BorderImageSlicePayload {
                top: underlying_top,
                right: underlying_right,
                bottom: underlying_bottom,
                left: underlying_left,
                fill: underlying_fill,
            } = &**border_image_slice_payload_1;
            let BorderImageSlicePayload {
                top: animated_top,
                right: animated_right,
                bottom: animated_bottom,
                left: animated_left,
                fill: animated_fill,
            } = &**border_image_slice_payload_2;
            // https://drafts.csswg.org/web-animations-1/#animating-properties
            // Corresponding individual components of the computed values are combined (interpolated, added, or accumulated) using the indicated procedure for that value type (see CSS Values 4 § 3 Combining Values: Interpolation, Addition, and Accumulation).
            // If the number of components or the types of corresponding components do not match, or if any component value uses discrete animation and the two corresponding values do not match, then the property values combine as discrete.
            if underlying_fill != animated_fill {
                return handled_without_value();
            }
            let combine = |underlying: &RetainedStyleValueData, animated: &RetainedStyleValueData| {
                let result = composite_scalar_value(underlying.data(), animated.data(), operation);
                if !result.handled {
                    return Err(());
                }
                let Some(result_value) = result.value else {
                    return Ok(None);
                };
                Ok(Some(result_value))
            };
            let value = (|| {
                let Some(top) = combine(underlying_top, animated_top)? else {
                    return Ok(None);
                };
                let Some(right) = combine(underlying_right, animated_right)? else {
                    return Ok(None);
                };
                let Some(bottom) = combine(underlying_bottom, animated_bottom)? else {
                    return Ok(None);
                };
                let Some(left) = combine(underlying_left, animated_left)? else {
                    return Ok(None);
                };
                Ok(Some(StyleValueData::BorderImageSlice(StyleValueBox::new(
                    BorderImageSlicePayload {
                        top,
                        right,
                        bottom,
                        left,
                        fill: *underlying_fill,
                    },
                ))))
            })();
            match value {
                Err(()) => handled_without_value(),
                Ok(None) => handled_without_value(),
                Ok(Some(value)) => owned(value),
            }
        }
        (
            StyleValueData::OpenTypeTagged(open_type_tagged_payload_1),
            StyleValueData::OpenTypeTagged(open_type_tagged_payload_2),
        ) => {
            let OpenTypeTaggedPayload {
                tag_name: underlying_tag,
                packed_tag: underlying_packed_tag,
                value: underlying_value,
                ..
            } = &**open_type_tagged_payload_1;
            let OpenTypeTaggedPayload {
                tag_name: animated_tag,
                value: animated_value,
                ..
            } = &**open_type_tagged_payload_2;

            // https://drafts.csswg.org/web-animations-1/#animating-properties
            // Corresponding individual components of the computed values are combined (interpolated, added, or accumulated) using the indicated procedure for that value type (see CSS Values 4 § 3 Combining Values: Interpolation, Addition, and Accumulation).
            // If the number of components or the types of corresponding components do not match, or if any component value uses discrete animation and the two corresponding values do not match, then the property values combine as discrete.
            if underlying_tag != animated_tag {
                return handled_without_value();
            }
            let value = composite_scalar_value(underlying_value.data(), animated_value.data(), operation);
            let Some(retained_value) = value.into_value() else {
                return handled_without_value();
            };
            owned(StyleValueData::OpenTypeTagged(StyleValueBox::new(
                OpenTypeTaggedPayload {
                    mode: OPEN_TYPE_MODE_FONT_VARIATION_SETTINGS,
                    tag_name: underlying_tag.clone(),
                    packed_tag: *underlying_packed_tag,
                    value: retained_value,
                },
            )))
        }
        (StyleValueData::Function(function_payload_1), StyleValueData::Function(function_payload_2)) => {
            let FunctionPayload {
                name: underlying_name,
                value: underlying_value,
            } = &**function_payload_1;
            let FunctionPayload {
                name: animated_name,
                value: animated_value,
            } = &**function_payload_2;
            // https://drafts.csswg.org/web-animations-1/#animating-properties
            // Corresponding individual components of the computed values are combined (interpolated, added, or accumulated) using the indicated procedure for that value type (see CSS Values 4 § 3 Combining Values: Interpolation, Addition, and Accumulation).
            // If the number of components or the types of corresponding components do not match, or if any component value uses discrete animation and the two corresponding values do not match, then the property values combine as discrete.
            if underlying_name != animated_name {
                return handled_without_value();
            }
            let value = composite_scalar_value(underlying_value.data(), animated_value.data(), operation);
            let Some(retained_value) = value.into_value() else {
                return handled_without_value();
            };
            owned(StyleValueData::Function(StyleValueBox::new(FunctionPayload {
                name: underlying_name.clone(),
                value: retained_value,
            })))
        }
        (
            StyleValueData::TextIndent {
                length_percentage: underlying,
                hanging: underlying_hanging,
                each_line: underlying_each_line,
            },
            StyleValueData::TextIndent {
                length_percentage: animated,
                hanging: animated_hanging,
                each_line: animated_each_line,
            },
        ) => {
            if underlying_hanging != animated_hanging || underlying_each_line != animated_each_line {
                return handled_without_value();
            }
            let result = composite_scalar_value(underlying.data(), animated.data(), operation);
            let Some(result_value) = result.into_value() else {
                return handled_without_value();
            };
            owned(StyleValueData::TextIndent {
                length_percentage: result_value,
                hanging: *underlying_hanging,
                each_line: *underlying_each_line,
            })
        }
        (StyleValueData::Ratio { .. }, StyleValueData::Ratio { .. }) => {
            // https://drafts.csswg.org/css-values-4/#combine-ratio
            // Addition of <ratio>s is not possible.
            handled_without_value()
        }
        (
            StyleValueData::Tuple {
                values: underlying_values,
            },
            StyleValueData::Tuple {
                values: animated_values,
            },
        ) => {
            // https://drafts.csswg.org/web-animations-1/#animating-properties
            // Corresponding individual components of the computed values are combined (interpolated, added, or accumulated) using the indicated procedure for that value type (see CSS Values 4 § 3 Combining Values: Interpolation, Addition, and Accumulation).
            // If the number of components or the types of corresponding components do not match, or if any component value uses discrete animation and the two corresponding values do not match, then the property values combine as discrete.
            combine_tuples(underlying_values, animated_values, |underlying, animated| {
                composite_scalar_value(underlying, animated, operation)
            })
            .map_or_else(handled_without_value, owned)
        }
        (
            StyleValueData::ValueList {
                values: underlying_values,
                separator: underlying_separator,
                ..
            },
            StyleValueData::ValueList {
                values: animated_values,
                separator: animated_separator,
                collapsible,
            },
        ) => {
            if underlying_values.as_slice().len() != animated_values.as_slice().len()
                || underlying_separator != animated_separator
            {
                return handled_without_value();
            }

            let mut values = Vec::with_capacity(underlying_values.as_slice().len());
            for (underlying, animated) in underlying_values.as_slice().iter().zip(animated_values.as_slice()) {
                let result = composite_scalar_value(underlying.data(), animated.data(), operation);
                let Some(result_value) = result.into_value() else {
                    return handled_without_value();
                };
                values.push(result_value);
            }
            owned(StyleValueData::ValueList {
                values: RetainedStyleValueDataList::from_retained_values(values),
                separator: *underlying_separator,
                collapsible: *collapsible,
            })
        }
        (
            StyleValueData::GridTrackSizeList(grid_track_size_list_payload_1),
            StyleValueData::GridTrackSizeList(grid_track_size_list_payload_2),
        ) => {
            let GridTrackSizeListPayload {
                is_subgrid: underlying_is_subgrid,
                entries: underlying_entries,
                ..
            } = &**grid_track_size_list_payload_1;
            let GridTrackSizeListPayload {
                is_subgrid: animated_is_subgrid,
                entries: animated_entries,
                ..
            } = &**grid_track_size_list_payload_2;

            let Some(entries) = composite_grid_track_entries(
                *underlying_is_subgrid,
                underlying_entries.as_slice(),
                *animated_is_subgrid,
                animated_entries.as_slice(),
                operation,
            ) else {
                return handled_without_value();
            };
            owned(StyleValueData::GridTrackSizeList(StyleValueBox::new(
                GridTrackSizeListPayload {
                    is_subgrid: false,
                    preserve_line_name_sets: false,
                    entries: RetainedGridTrackEntryList::from_retained_entries(entries),
                },
            )))
        }
        (
            StyleValueData::Transformation(underlying_transformation),
            StyleValueData::Transformation(animated_transformation),
        ) if underlying_transformation.property == animated_transformation.property
            && is_individual_transform_property(underlying_transformation.property) =>
        {
            composite_individual_transform(underlying_transformation.property, underlying, animated, operation)
                .map_or_else(handled_without_value, owned)
        }
        // none is the identity value of the individual transform properties, so composing onto or
        // with it yields the other value unchanged.
        (StyleValueData::Keyword { keyword }, StyleValueData::Transformation(transformation))
            if *keyword == crate::css::style_compute::none_keyword()
                && is_individual_transform_property(transformation.property) =>
        {
            handled_copied_value(animated)
        }
        (StyleValueData::Transformation(transformation), StyleValueData::Keyword { keyword })
            if *keyword == crate::css::style_compute::none_keyword()
                && is_individual_transform_property(transformation.property) =>
        {
            handled_copied_value(underlying)
        }
        _ => handled_without_value(),
    }
}

fn interpolate_scalar_value(
    property_id: u16,
    from: &StyleValueData,
    to: &StyleValueData,
    delta: f64,
    range_overrides: &[NumericRangeOverride],
) -> AnimationValueResult {
    if let Some(context) = animation_calculation_context(from).or_else(|| animation_calculation_context(to))
        && let (Some(from), Some(to)) = (numeric_calculation_node(from), numeric_calculation_node(to))
        && let Some((calculation, resolved_type)) = crate::css::calc::interpolate_calculations(
            from,
            to,
            delta,
            context.has_percentages_resolve_as,
            context.resolve_as_is_number,
            context.resolve_as_base,
        )
    {
        // https://drafts.csswg.org/css-values-4/#combine-math
        // Interpolation of math functions, with each other or with numeric values and other numeric-valued functions, is defined as Vresult = calc((1 - p) * VA + p * VB).
        return handled_retained_value(retained_calculation(calculation, resolved_type, &context));
    }

    // https://drafts.csswg.org/css-values-4/#combine-mixed
    // The computed value of a percentage-dimension mix is defined as
    // a computed percentage if the dimension component is zero
    let dimension_component_is_zero = match (from, to) {
        (StyleValueData::Length { value, .. }, StyleValueData::Percentage { .. }) => *value * (1.0 - delta) == 0.0,
        (StyleValueData::Percentage { .. }, StyleValueData::Length { value, .. }) => *value * delta == 0.0,
        _ => false,
    };
    if dimension_component_is_zero {
        let percentage = match (from, to) {
            (StyleValueData::Length { .. }, StyleValueData::Percentage { value }) => *value * delta,
            (StyleValueData::Percentage { value }, StyleValueData::Length { .. }) => *value * (1.0 - delta),
            _ => unreachable!(),
        };
        let range = accepted_range(property_id, VALUE_TYPE_PERCENTAGE, range_overrides);
        return owned(StyleValueData::Percentage {
            value: clamp_to_range(percentage, range),
        });
    }

    if (matches!(from, StyleValueData::Calculated { .. })
        || matches!(to, StyleValueData::Calculated { .. })
        || std::mem::discriminant(from) != std::mem::discriminant(to))
        && let (Some(from), Some(to)) = (
            length_percentage_calculation_node(from),
            length_percentage_calculation_node(to),
        )
        && let Some((calculation, resolved_type)) =
            crate::css::calc::interpolate_length_percentage_calculations(from, to, delta)
    {
        return handled_retained_value(retained_length_percentage_calculation(
            calculation,
            resolved_type,
            range_overrides,
        ));
    }

    match (from, to) {
        (StyleValueData::ColorFunction { .. }, StyleValueData::ColorFunction { .. }) => {
            combine_legacy_rgb(from, to, ColorCombination::Interpolate(delta as f32))
                .or_else(|| combine_modern_color(from, to, ColorCombination::Interpolate(delta as f32)))
                .map_or_else(not_handled, owned)
        }
        (StyleValueData::BasicShape { .. }, StyleValueData::BasicShape { .. }) => {
            interpolate_basic_shape(property_id, from, to, delta).map_or_else(handled_without_value, owned)
        }
        (StyleValueData::RadialSize(radial_size_payload_1), StyleValueData::RadialSize(radial_size_payload_2)) => {
            let RadialSizePayload {
                component_count: from_component_count,
                is_extent_0: from_is_extent_0,
                value_0: from_value_0,
                is_extent_1: from_is_extent_1,
                value_1: from_value_1,
                ..
            } = &**radial_size_payload_1;
            let RadialSizePayload {
                component_count: to_component_count,
                is_extent_0: to_is_extent_0,
                value_0: to_value_0,
                is_extent_1: to_is_extent_1,
                value_1: to_value_1,
                ..
            } = &**radial_size_payload_2;
            interpolate_radial_size(
                property_id,
                RadialSizeComponents {
                    component_count: *from_component_count,
                    is_extent_0: *from_is_extent_0,
                    value_0: from_value_0,
                    is_extent_1: *from_is_extent_1,
                    value_1: from_value_1,
                },
                RadialSizeComponents {
                    component_count: *to_component_count,
                    is_extent_0: *to_is_extent_0,
                    value_0: to_value_0,
                    is_extent_1: *to_is_extent_1,
                    value_1: to_value_1,
                },
                delta,
            )
            .map_or_else(handled_without_value, owned)
        }
        (from_value @ StyleValueData::Keyword { keyword: from }, StyleValueData::Keyword { keyword: to })
            if from == to =>
        {
            handled_copied_value(from_value)
        }
        (StyleValueData::Tuple { values: from_values }, StyleValueData::Tuple { values: to_values }) => {
            // https://drafts.csswg.org/web-animations-1/#animating-properties
            // Corresponding individual components of the computed values are combined (interpolated, added, or accumulated) using the indicated procedure for that value type (see CSS Values 4 § 3 Combining Values: Interpolation, Addition, and Accumulation).
            // If the number of components or the types of corresponding components do not match, or if any component value uses discrete animation and the two corresponding values do not match, then the property values combine as discrete.
            combine_tuples(from_values, to_values, |from, to| {
                interpolate_scalar_value(property_id, from, to, delta, range_overrides)
            })
            .map_or_else(not_handled, owned)
        }
        (StyleValueData::Number { value: from }, StyleValueData::Number { value: to }) => {
            owned(StyleValueData::Number {
                value: interpolate_f64(
                    *from,
                    *to,
                    delta,
                    accepted_range(property_id, VALUE_TYPE_NUMBER, range_overrides),
                ),
            })
        }
        (StyleValueData::Integer { value: from }, StyleValueData::Integer { value: to }) => {
            owned(StyleValueData::Integer {
                value: interpolate_i32(
                    *from,
                    *to,
                    delta,
                    accepted_range(property_id, VALUE_TYPE_INTEGER, range_overrides),
                ),
            })
        }
        (
            StyleValueData::Angle {
                value: from,
                unit: from_unit,
            },
            StyleValueData::Angle {
                value: to,
                unit: to_unit,
            },
        ) => {
            let (Some(from), Some(to)) = (angle_to_degrees(*from, *from_unit), angle_to_degrees(*to, *to_unit)) else {
                return not_handled();
            };
            owned(StyleValueData::Angle {
                value: interpolate_f64(
                    from,
                    to,
                    delta,
                    accepted_range(property_id, VALUE_TYPE_ANGLE, range_overrides),
                ),
                unit: 0,
            })
        }
        (
            StyleValueData::Flex {
                value: from,
                unit: from_unit,
            },
            StyleValueData::Flex {
                value: to,
                unit: to_unit,
            },
        ) if from_unit == to_unit => owned(StyleValueData::Flex {
            value: interpolate_f64(
                *from,
                *to,
                delta,
                accepted_range(property_id, VALUE_TYPE_FLEX, range_overrides),
            ),
            unit: *from_unit,
        }),
        (
            StyleValueData::Frequency {
                value: from,
                unit: from_unit,
            },
            StyleValueData::Frequency {
                value: to,
                unit: to_unit,
            },
        ) if from_unit == to_unit => owned(StyleValueData::Frequency {
            value: interpolate_f64(
                *from,
                *to,
                delta,
                accepted_range(property_id, VALUE_TYPE_FREQUENCY, range_overrides),
            ),
            unit: *from_unit,
        }),
        (
            StyleValueData::Length {
                value: from,
                unit: from_unit,
            },
            StyleValueData::Length {
                value: to,
                unit: to_unit,
            },
        ) if from_unit == to_unit => owned(StyleValueData::Length {
            value: interpolate_f64(
                *from,
                *to,
                delta,
                accepted_range(property_id, VALUE_TYPE_LENGTH, range_overrides),
            ),
            unit: *from_unit,
        }),
        (StyleValueData::Percentage { value: from }, StyleValueData::Percentage { value: to }) => {
            owned(StyleValueData::Percentage {
                value: interpolate_f64(
                    *from,
                    *to,
                    delta,
                    accepted_range(property_id, VALUE_TYPE_PERCENTAGE, range_overrides),
                ),
            })
        }
        (
            StyleValueData::Resolution {
                value: from,
                unit: from_unit,
            },
            StyleValueData::Resolution {
                value: to,
                unit: to_unit,
            },
        ) if from_unit == to_unit => owned(StyleValueData::Resolution {
            value: interpolate_f64(
                *from,
                *to,
                delta,
                accepted_range(property_id, VALUE_TYPE_RESOLUTION, range_overrides),
            ),
            unit: *from_unit,
        }),
        (
            StyleValueData::Time {
                value: from,
                unit: from_unit,
            },
            StyleValueData::Time {
                value: to,
                unit: to_unit,
            },
        ) if from_unit == to_unit => owned(StyleValueData::Time {
            value: interpolate_f64(
                *from,
                *to,
                delta,
                accepted_range(property_id, VALUE_TYPE_TIME, range_overrides),
            ),
            unit: *from_unit,
        }),
        (StyleValueData::OpacityValue { value: from }, StyleValueData::OpacityValue { value: to }) => {
            let (StyleValueData::Number { value: from }, StyleValueData::Number { value: to }) =
                (from.data(), to.data())
            else {
                return not_handled();
            };
            let number = RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Number {
                value: interpolate_f64(*from, *to, delta, Some((0.0, 1.0))),
            }));
            owned(StyleValueData::OpacityValue { value: number })
        }
        (StyleValueData::Superellipse { parameter: from }, StyleValueData::Superellipse { parameter: to }) => {
            let (StyleValueData::Number { value: from }, StyleValueData::Number { value: to }) =
                (from.data(), to.data())
            else {
                return not_handled();
            };

            // https://drafts.csswg.org/css-borders-4/#corner-shape-interpolation
            let from_normalized_value = normalized_super_ellipse_half_corner(*from);
            let to_normalized_value = normalized_super_ellipse_half_corner(*to);
            let interpolated_value =
                interpolate_f64(from_normalized_value, to_normalized_value, delta, Some((0.0, 1.0)));
            let parameter = RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Number {
                value: interpolation_value_to_super_ellipse_parameter(interpolated_value),
            }));
            owned(StyleValueData::Superellipse { parameter })
        }
        (
            StyleValueData::BackgroundSize(background_size_payload_1),
            StyleValueData::BackgroundSize(background_size_payload_2),
        ) => {
            let BackgroundSizePayload {
                size_x: from_x,
                size_y: from_y,
            } = &**background_size_payload_1;
            let BackgroundSizePayload {
                size_x: to_x,
                size_y: to_y,
            } = &**background_size_payload_2;
            let x = interpolate_scalar_value(property_id, from_x.data(), to_x.data(), delta, range_overrides);
            let y = interpolate_scalar_value(property_id, from_y.data(), to_y.data(), delta, range_overrides);
            if !x.handled || !y.handled {
                return not_handled();
            }
            let (Some(x_value), Some(y_value)) = (x.value, y.value) else {
                return handled_without_value();
            };
            owned(StyleValueData::BackgroundSize(StyleValueBox::new(
                BackgroundSizePayload {
                    size_x: x_value,
                    size_y: y_value,
                },
            )))
        }
        (StyleValueData::Edge { offset: from, .. }, StyleValueData::Edge { offset: to, .. }) => {
            let (Some(from), Some(to)) = (from.optional_data(), to.optional_data()) else {
                return not_handled();
            };
            let Some(offset) = interpolate_translate_component(property_id, from, to, delta) else {
                return handled_without_value();
            };
            owned(StyleValueData::Edge {
                has_edge: false,
                edge: 0,
                offset,
            })
        }
        (StyleValueData::Position(position_payload_1), StyleValueData::Position(position_payload_2)) => {
            let PositionPayload {
                edge_x: from_x,
                edge_y: from_y,
            } = &**position_payload_1;
            let PositionPayload {
                edge_x: to_x,
                edge_y: to_y,
            } = &**position_payload_2;
            // https://www.w3.org/TR/css-values-4/#combine-positions
            // FIXME: Interpolation of <position> is defined as the independent interpolation of each component (x, y) normalized as an offset from the top left corner as a <length-percentage>.
            let x = interpolate_scalar_value(property_id, from_x.data(), to_x.data(), delta, range_overrides);
            let y = interpolate_scalar_value(property_id, from_y.data(), to_y.data(), delta, range_overrides);
            if !x.handled || !y.handled {
                return not_handled();
            }
            let (Some(x_value), Some(y_value)) = (x.value, y.value) else {
                return handled_without_value();
            };
            owned(StyleValueData::Position(StyleValueBox::new(PositionPayload {
                edge_x: x_value,
                edge_y: y_value,
            })))
        }
        (StyleValueData::Rect(rect_payload_1), StyleValueData::Rect(rect_payload_2)) => {
            let RectPayload {
                top: from_top,
                right: from_right,
                bottom: from_bottom,
                left: from_left,
            } = &**rect_payload_1;
            let RectPayload {
                top: to_top,
                right: to_right,
                bottom: to_bottom,
                left: to_left,
            } = &**rect_payload_2;
            let combine = |from: &RetainedStyleValueData, to: &RetainedStyleValueData| {
                let result = interpolate_scalar_value(property_id, from.data(), to.data(), delta, range_overrides);
                if !result.handled {
                    return Err(());
                }
                let Some(result_value) = result.value else {
                    return Ok(None);
                };
                Ok(Some(result_value))
            };
            let value = (|| {
                let Some(top) = combine(from_top, to_top)? else {
                    return Ok(None);
                };
                let Some(right) = combine(from_right, to_right)? else {
                    return Ok(None);
                };
                let Some(bottom) = combine(from_bottom, to_bottom)? else {
                    return Ok(None);
                };
                let Some(left) = combine(from_left, to_left)? else {
                    return Ok(None);
                };
                Ok(Some(StyleValueData::Rect(StyleValueBox::new(RectPayload {
                    top,
                    right,
                    bottom,
                    left,
                }))))
            })();
            match value {
                Err(()) => not_handled(),
                Ok(None) => handled_without_value(),
                Ok(Some(value)) => owned(value),
            }
        }
        (
            StyleValueData::BorderRadius(border_radius_payload_1),
            StyleValueData::BorderRadius(border_radius_payload_2),
        ) => {
            let BorderRadiusPayload {
                horizontal_radius: from_horizontal,
                vertical_radius: from_vertical,
                ..
            } = &**border_radius_payload_1;
            let BorderRadiusPayload {
                horizontal_radius: to_horizontal,
                vertical_radius: to_vertical,
                ..
            } = &**border_radius_payload_2;

            let horizontal = interpolate_scalar_value(
                property_id,
                from_horizontal.data(),
                to_horizontal.data(),
                delta,
                range_overrides,
            );
            if !horizontal.handled {
                return not_handled();
            }
            let Some(horizontal) = horizontal.value else {
                return handled_without_value();
            };
            let vertical = interpolate_scalar_value(
                property_id,
                from_vertical.data(),
                to_vertical.data(),
                delta,
                range_overrides,
            );
            if !vertical.handled {
                return not_handled();
            }
            let Some(vertical) = vertical.value else {
                return handled_without_value();
            };
            owned(StyleValueData::BorderRadius(StyleValueBox::new(BorderRadiusPayload {
                is_elliptical: !radius_components_equal(horizontal.data(), vertical.data()),
                horizontal_radius: horizontal,
                vertical_radius: vertical,
            })))
        }
        (
            StyleValueData::BorderRadiusRect(border_radius_rect_payload_1),
            StyleValueData::BorderRadiusRect(border_radius_rect_payload_2),
        ) => {
            let BorderRadiusRectPayload {
                top_left: from_top_left,
                top_right: from_top_right,
                bottom_right: from_bottom_right,
                bottom_left: from_bottom_left,
            } = &**border_radius_rect_payload_1;
            let BorderRadiusRectPayload {
                top_left: to_top_left,
                top_right: to_top_right,
                bottom_right: to_bottom_right,
                bottom_left: to_bottom_left,
            } = &**border_radius_rect_payload_2;
            // https://drafts.csswg.org/web-animations-1/#animating-properties
            // Corresponding individual components of the computed values are combined (interpolated, added, or accumulated) using the indicated procedure for that value type (see CSS Values 4 § 3 Combining Values: Interpolation, Addition, and Accumulation).
            // If the number of components or the types of corresponding components do not match, or if any component value uses discrete animation and the two corresponding values do not match, then the property values combine as discrete.
            let combine = |from: &RetainedStyleValueData, to: &RetainedStyleValueData| {
                let result =
                    interpolate_scalar_value(property_id, from.data(), to.data(), delta, BORDER_RADIUS_RECT_RANGES);
                if !result.handled {
                    return Err(());
                }
                let Some(result_value) = result.value else {
                    return Ok(None);
                };
                Ok(Some(result_value))
            };
            let value = (|| {
                let Some(top_left) = combine(from_top_left, to_top_left)? else {
                    return Ok(None);
                };
                let Some(top_right) = combine(from_top_right, to_top_right)? else {
                    return Ok(None);
                };
                let Some(bottom_right) = combine(from_bottom_right, to_bottom_right)? else {
                    return Ok(None);
                };
                let Some(bottom_left) = combine(from_bottom_left, to_bottom_left)? else {
                    return Ok(None);
                };
                Ok(Some(StyleValueData::BorderRadiusRect(StyleValueBox::new(
                    BorderRadiusRectPayload {
                        top_left,
                        top_right,
                        bottom_right,
                        bottom_left,
                    },
                ))))
            })();
            match value {
                Err(()) => not_handled(),
                Ok(None) => handled_without_value(),
                Ok(Some(value)) => owned(value),
            }
        }
        (
            StyleValueData::BorderImageSlice(border_image_slice_payload_1),
            StyleValueData::BorderImageSlice(border_image_slice_payload_2),
        ) => {
            let BorderImageSlicePayload {
                top: from_top,
                right: from_right,
                bottom: from_bottom,
                left: from_left,
                fill: from_fill,
            } = &**border_image_slice_payload_1;
            let BorderImageSlicePayload {
                top: to_top,
                right: to_right,
                bottom: to_bottom,
                left: to_left,
                fill: to_fill,
            } = &**border_image_slice_payload_2;
            // https://drafts.csswg.org/web-animations-1/#animating-properties
            // Corresponding individual components of the computed values are combined (interpolated, added, or accumulated) using the indicated procedure for that value type (see CSS Values 4 § 3 Combining Values: Interpolation, Addition, and Accumulation).
            // If the number of components or the types of corresponding components do not match, or if any component value uses discrete animation and the two corresponding values do not match, then the property values combine as discrete.
            if from_fill != to_fill {
                return handled_without_value();
            }
            let combine = |from: &RetainedStyleValueData, to: &RetainedStyleValueData| {
                let result = interpolate_scalar_value(property_id, from.data(), to.data(), delta, range_overrides);
                if !result.handled {
                    return Err(());
                }
                let Some(result_value) = result.value else {
                    return Ok(None);
                };
                Ok(Some(result_value))
            };
            let value = (|| {
                let Some(top) = combine(from_top, to_top)? else {
                    return Ok(None);
                };
                let Some(right) = combine(from_right, to_right)? else {
                    return Ok(None);
                };
                let Some(bottom) = combine(from_bottom, to_bottom)? else {
                    return Ok(None);
                };
                let Some(left) = combine(from_left, to_left)? else {
                    return Ok(None);
                };
                Ok(Some(StyleValueData::BorderImageSlice(StyleValueBox::new(
                    BorderImageSlicePayload {
                        top,
                        right,
                        bottom,
                        left,
                        fill: *from_fill,
                    },
                ))))
            })();
            match value {
                Err(()) => not_handled(),
                Ok(None) => handled_without_value(),
                Ok(Some(value)) => owned(value),
            }
        }
        (
            StyleValueData::OpenTypeTagged(open_type_tagged_payload_1),
            StyleValueData::OpenTypeTagged(open_type_tagged_payload_2),
        ) => {
            let OpenTypeTaggedPayload {
                tag_name: from_tag,
                packed_tag: from_packed_tag,
                value: from_value,
                ..
            } = &**open_type_tagged_payload_1;
            let OpenTypeTaggedPayload {
                tag_name: to_tag,
                value: to_value,
                ..
            } = &**open_type_tagged_payload_2;

            // https://drafts.csswg.org/web-animations-1/#animating-properties
            // Corresponding individual components of the computed values are combined (interpolated, added, or accumulated) using the indicated procedure for that value type (see CSS Values 4 § 3 Combining Values: Interpolation, Addition, and Accumulation).
            // If the number of components or the types of corresponding components do not match, or if any component value uses discrete animation and the two corresponding values do not match, then the property values combine as discrete.
            if from_tag != to_tag {
                return handled_without_value();
            }
            let value =
                interpolate_scalar_value(property_id, from_value.data(), to_value.data(), delta, range_overrides);
            if !value.handled {
                return not_handled();
            }
            let Some(retained_value) = value.value else {
                return handled_without_value();
            };
            owned(StyleValueData::OpenTypeTagged(StyleValueBox::new(
                OpenTypeTaggedPayload {
                    mode: OPEN_TYPE_MODE_FONT_VARIATION_SETTINGS,
                    tag_name: from_tag.clone(),
                    packed_tag: *from_packed_tag,
                    value: retained_value,
                },
            )))
        }
        (StyleValueData::Function(function_payload_1), StyleValueData::Function(function_payload_2)) => {
            let FunctionPayload {
                name: from_name,
                value: from_value,
            } = &**function_payload_1;
            let FunctionPayload {
                name: to_name,
                value: to_value,
            } = &**function_payload_2;
            // https://drafts.csswg.org/web-animations-1/#animating-properties
            // Corresponding individual components of the computed values are combined (interpolated, added, or accumulated) using the indicated procedure for that value type (see CSS Values 4 § 3 Combining Values: Interpolation, Addition, and Accumulation).
            // If the number of components or the types of corresponding components do not match, or if any component value uses discrete animation and the two corresponding values do not match, then the property values combine as discrete.
            if from_name != to_name {
                return handled_without_value();
            }
            let value =
                interpolate_scalar_value(property_id, from_value.data(), to_value.data(), delta, range_overrides);
            if !value.handled {
                return not_handled();
            }
            let Some(retained_value) = value.value else {
                return handled_without_value();
            };
            owned(StyleValueData::Function(StyleValueBox::new(FunctionPayload {
                name: from_name.clone(),
                value: retained_value,
            })))
        }
        (
            StyleValueData::TextIndent {
                length_percentage: from,
                hanging: from_hanging,
                each_line: from_each_line,
            },
            StyleValueData::TextIndent {
                length_percentage: to,
                hanging: to_hanging,
                each_line: to_each_line,
            },
        ) => {
            if from_hanging != to_hanging || from_each_line != to_each_line {
                return handled_without_value();
            }
            let result = interpolate_scalar_value(property_id, from.data(), to.data(), delta, range_overrides);
            if !result.handled {
                return not_handled();
            }
            let Some(result_value) = result.value else {
                return handled_without_value();
            };
            owned(StyleValueData::TextIndent {
                length_percentage: result_value,
                hanging: *from_hanging,
                each_line: *from_each_line,
            })
        }
        (StyleValueData::Ratio(ratio_payload_1), StyleValueData::Ratio(ratio_payload_2)) => {
            let RatioPayload {
                numerator: from_numerator,
                denominator: from_denominator,
            } = &**ratio_payload_1;
            let RatioPayload {
                numerator: to_numerator,
                denominator: to_denominator,
            } = &**ratio_payload_2;
            let (
                StyleValueData::Number { value: from_numerator },
                StyleValueData::Number {
                    value: from_denominator,
                },
                StyleValueData::Number { value: to_numerator },
                StyleValueData::Number { value: to_denominator },
            ) = (
                from_numerator.data(),
                from_denominator.data(),
                to_numerator.data(),
                to_denominator.data(),
            )
            else {
                return not_handled();
            };

            // https://drafts.csswg.org/css-values/#combine-ratio
            // If either <ratio> is degenerate, the values cannot be interpolated.
            if !from_numerator.is_finite()
                || *from_numerator == 0.0
                || !from_denominator.is_finite()
                || *from_denominator == 0.0
                || !to_numerator.is_finite()
                || *to_numerator == 0.0
                || !to_denominator.is_finite()
                || *to_denominator == 0.0
            {
                return handled_without_value();
            }

            // The interpolation of a <ratio> is defined by converting each <ratio> to a number by dividing the first value
            // by the second (so a ratio of 3 / 2 would become 1.5), taking the logarithm of that result (so the 1.5 would
            // become approximately 0.176), then interpolating those values. The result during the interpolation is
            // converted back to a <ratio> by inverting the logarithm, then interpreting the result as a <ratio> with the
            // result as the first value and 1 as the second value.
            let from_number = math::log(from_numerator / from_denominator);
            let to_number = math::log(to_numerator / to_denominator);
            let value = math::exp(interpolate_f64(
                from_number,
                to_number,
                delta,
                accepted_range(property_id, VALUE_TYPE_RATIO, range_overrides),
            ));
            owned(StyleValueData::Ratio(StyleValueBox::new(RatioPayload {
                numerator: RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Number { value })),
                denominator: RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Number {
                    value: 1.0,
                })),
            })))
        }
        (
            StyleValueData::ValueList {
                values: from_values,
                separator,
                collapsible,
            },
            StyleValueData::ValueList { values: to_values, .. },
        ) => {
            // https://www.w3.org/TR/web-animations/#by-computed-value
            // If the number of components or the types of corresponding components do not match,
            // or if any component value uses discrete animation and the two corresponding values do not match,
            // then the property values combine as discrete.
            if from_values.as_slice().len() != to_values.as_slice().len() {
                return not_handled();
            }

            let mut values = Vec::with_capacity(from_values.as_slice().len());
            for (from, to) in from_values.as_slice().iter().zip(to_values.as_slice()) {
                let result = interpolate_scalar_value(property_id, from.data(), to.data(), delta, range_overrides);
                if !result.handled {
                    return not_handled();
                }
                let Some(result_value) = result.value else {
                    return handled_without_value();
                };
                values.push(result_value);
            }
            owned(StyleValueData::ValueList {
                values: RetainedStyleValueDataList::from_retained_values(values),
                separator: *separator,
                collapsible: *collapsible,
            })
        }
        _ => not_handled(),
    }
}

#[cfg(test)]
fn interpolate_rotate_3d(
    context: Option<&FfiAnimationContext>,
    property: u16,
    transform_function: u8,
    from_arguments: &RetainedStyleValueDataList,
    to_arguments: &RetainedStyleValueDataList,
    delta: f64,
) -> Option<StyleValueData> {
    interpolate_rotate_3d_with_phases(
        context,
        property,
        transform_function,
        from_arguments.as_slice(),
        to_arguments.as_slice(),
        delta,
        None,
    )
}

fn interpolate_rotate_3d_with_phases(
    context: Option<&FfiAnimationContext>,
    property: u16,
    transform_function: u8,
    from_arguments: &[RetainedStyleValueData],
    to_arguments: &[RetainedStyleValueData],
    delta: f64,
    phases: Option<(f64, f64)>,
) -> Option<StyleValueData> {
    let ([from_x, from_y, from_z, from_angle], [to_x, to_y, to_z, to_angle]) = (from_arguments, to_arguments) else {
        return None;
    };
    let from_angle = resolve_animation_angle(context, from_angle.data())?;
    let to_angle = resolve_animation_angle(context, to_angle.data())?;
    let from_axis = [
        resolve_animation_number(context, from_x.data())?,
        resolve_animation_number(context, from_y.data())?,
        resolve_animation_number(context, from_z.data())?,
    ];
    let to_axis = [
        resolve_animation_number(context, to_x.data())?,
        resolve_animation_number(context, to_y.data())?,
        resolve_animation_number(context, to_z.data())?,
    ];

    let length = |vector: [f64; 3]| vector.iter().map(|component| component * component).sum::<f64>().sqrt();
    let normalize = |vector: [f64; 3]| {
        let length = length(vector);
        [vector[0] / length, vector[1] / length, vector[2] / length]
    };
    let epsilon = 1e-5;
    let from_axis_normalized = if length(from_axis) > epsilon {
        normalize(from_axis)
    } else {
        [0.0, 0.0, 1.0]
    };
    let to_axis_normalized = if length(to_axis) > epsilon {
        normalize(to_axis)
    } else {
        [0.0, 0.0, 1.0]
    };
    let axis_difference = [
        from_axis_normalized[0] - to_axis_normalized[0],
        from_axis_normalized[1] - to_axis_normalized[1],
        from_axis_normalized[2] - to_axis_normalized[2],
    ];

    // https://drafts.csswg.org/css-transforms-2/#interpolation-of-transform-functions
    // For interpolations with the primitive rotate3d(), the direction vectors of the transform functions get
    // normalized first. If the normalized vectors are not equal and both rotation angles are non-zero the
    // transform functions get converted into 4x4 matrices first and interpolated as defined in section
    // Interpolation of Matrices afterwards. Otherwise the rotation angle gets interpolated numerically and the
    // rotation vector of the non-zero angle is used or (0, 0, 1) if both angles are zero.
    let (result_axis, result_angle) = if length(axis_difference) < epsilon || from_angle == 0.0 || to_angle == 0.0 {
        let result_axis = if to_angle != 0.0 {
            to_axis_normalized
        } else if from_angle != 0.0 {
            from_axis_normalized
        } else {
            [0.0, 0.0, 1.0]
        };
        (result_axis, interpolate_f64(from_angle, to_angle, delta, None))
    } else {
        let to_quaternion = |axis: [f64; 3], angle: f64| {
            let half_angle = angle / 2.0;
            let (sin_half_angle, cos_half_angle) = trigonometry::sincos_f64(half_angle);
            [
                axis[0] * sin_half_angle,
                axis[1] * sin_half_angle,
                axis[2] * sin_half_angle,
                cos_half_angle,
            ]
        };
        let (from_phase, to_phase) = phases.unwrap_or((from_angle.to_radians(), to_angle.to_radians()));
        let mut from_quaternion = to_quaternion(from_axis_normalized, from_phase);
        let to_quaternion = to_quaternion(to_axis_normalized, to_phase);

        // https://drafts.csswg.org/css-transforms-2/#interpolation-of-decomposed-3d-matrix-values
        let mut product = from_quaternion
            .iter()
            .zip(to_quaternion)
            .map(|(from, to)| from * to)
            .sum::<f64>()
            .clamp(-1.0, 1.0);

        // AD-HOC: The specification's slerp pseudocode interpolates the quaternions as given, but a
        // quaternion and its negation represent the same rotation. A negative dot product means
        // the interpolation would travel the long way around the sphere. Negate one input to take
        // the shortest path, as other engines do.
        if product < 0.0 {
            from_quaternion = from_quaternion.map(|component| -component);
            product = -product;
        }
        let interpolated_quaternion = if product.abs() >= 1.0 {
            from_quaternion
        } else {
            let theta = math::acos(product);
            let (sine, cosine) = trigonometry::sincos_f64(delta * theta);
            let weight = sine / (1.0 - product * product).sqrt();
            let from_multiplier = cosine - product * weight;
            if weight.abs() < f64::from(f32::EPSILON) {
                from_quaternion.map(|component| component * from_multiplier)
            } else if from_multiplier.abs() < f64::from(f32::EPSILON) {
                to_quaternion.map(|component| component * weight)
            } else {
                std::array::from_fn(|index| from_quaternion[index] * from_multiplier + to_quaternion[index] * weight)
            }
        };

        let mut axis = [
            interpolated_quaternion[0],
            interpolated_quaternion[1],
            interpolated_quaternion[2],
        ];
        let sin_half_angle = (1.0 - interpolated_quaternion[3] * interpolated_quaternion[3])
            .max(0.0)
            .sqrt();
        let angle = 2.0 * math::acos(interpolated_quaternion[3].clamp(-1.0, 1.0));
        if sin_half_angle >= epsilon {
            axis = axis.map(|component| component / sin_half_angle);
        } else {
            // The rotation angle is zero, so the axis is arbitrary.
            axis = [0.0, 0.0, 1.0];
        }
        (axis, angle.to_degrees())
    };

    let mut arguments = Vec::with_capacity(4);
    for value in result_axis {
        let argument = RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Number { value }));
        arguments.push(argument);
    }
    let angle = RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Angle {
        value: result_angle,
        unit: 0,
    }));
    arguments.push(angle);

    Some(StyleValueData::Transformation(StyleValueBox::new(
        TransformationPayload {
            property,
            transform_function,
            values: RetainedStyleValueDataList::from_retained_values(arguments),
            matrix_values: crate::css::style_value::RetainedStyleValueDataList::from_retained_values(Vec::new()),
        },
    )))
}

fn retained_number(value: f64) -> RetainedStyleValueData {
    RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Number { value }))
}

/// A polygon's rounding radius, which is zero when omitted.
fn polygon_radius(radius: &RetainedStyleValueData) -> RetainedStyleValueData {
    if radius.optional_data().is_some() {
        radius.clone_retained()
    } else {
        retained_zero_px()
    }
}

/// Clamps a length that only accepts non-negative values, such as one extrapolated past an endpoint.
fn clamp_negative_length_to_zero(value: RetainedStyleValueData) -> RetainedStyleValueData {
    match value.optional_data() {
        Some(StyleValueData::Length { value: length, .. }) if *length < 0.0 => retained_zero_px(),
        _ => value,
    }
}

fn retained_zero_px() -> RetainedStyleValueData {
    RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Length {
        value: 0.0,
        unit: crate::css::style_compute::px_length_unit(),
    }))
}

fn retained_length(value: f64, unit: u8) -> RetainedStyleValueData {
    RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Length { value, unit }))
}

fn retained_none_keyword() -> RetainedStyleValueData {
    RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Keyword {
        keyword: crate::css::style_compute::none_keyword(),
    }))
}

fn is_2d_transform(function: u8) -> bool {
    matches!(
        function,
        TRANSFORM_FUNCTION_ROTATE
            | TRANSFORM_FUNCTION_SCALE
            | TRANSFORM_FUNCTION_SCALE_X
            | TRANSFORM_FUNCTION_SCALE_Y
            | TRANSFORM_FUNCTION_TRANSLATE
            | TRANSFORM_FUNCTION_TRANSLATE_X
            | TRANSFORM_FUNCTION_TRANSLATE_Y
    )
}

fn is_3d_primitive(function: u8) -> bool {
    matches!(
        function,
        TRANSFORM_FUNCTION_ROTATE_3D | TRANSFORM_FUNCTION_SCALE_3D | TRANSFORM_FUNCTION_TRANSLATE_3D
    )
}

fn is_3d_transform(function: u8) -> bool {
    is_2d_transform(function)
        || is_3d_primitive(function)
        || matches!(
            function,
            TRANSFORM_FUNCTION_ROTATE_X
                | TRANSFORM_FUNCTION_ROTATE_Y
                | TRANSFORM_FUNCTION_ROTATE_Z
                | TRANSFORM_FUNCTION_SCALE_Z
                | TRANSFORM_FUNCTION_TRANSLATE_Z
        )
}

// OPTIMIZATION: Borrow transform lists and arguments until padding or conversion requires storage.
type TransformSlice<'a> = std::borrow::Cow<'a, [RetainedStyleValueData]>;

fn convert_2d_transform_to_primitive(
    function: u8,
    arguments: &RetainedStyleValueDataList,
) -> Option<(u8, TransformSlice<'_>)> {
    let arguments = arguments.as_slice();
    match (function, arguments) {
        (TRANSFORM_FUNCTION_SCALE, [x]) => Some((
            TRANSFORM_FUNCTION_SCALE,
            vec![x.clone_retained(), x.clone_retained()].into(),
        )),
        (TRANSFORM_FUNCTION_SCALE | TRANSFORM_FUNCTION_TRANSLATE, [_, _]) | (TRANSFORM_FUNCTION_ROTATE, [_]) => {
            Some((function, arguments.into()))
        }
        (TRANSFORM_FUNCTION_SCALE_X, [x]) => Some((
            TRANSFORM_FUNCTION_SCALE,
            vec![x.clone_retained(), retained_number(1.0)].into(),
        )),
        (TRANSFORM_FUNCTION_SCALE_Y, [y]) => Some((
            TRANSFORM_FUNCTION_SCALE,
            vec![retained_number(1.0), y.clone_retained()].into(),
        )),
        (TRANSFORM_FUNCTION_TRANSLATE | TRANSFORM_FUNCTION_TRANSLATE_X, [x]) => Some((
            TRANSFORM_FUNCTION_TRANSLATE,
            vec![x.clone_retained(), retained_zero_px()].into(),
        )),
        (TRANSFORM_FUNCTION_TRANSLATE_Y, [y]) => Some((
            TRANSFORM_FUNCTION_TRANSLATE,
            vec![retained_zero_px(), y.clone_retained()].into(),
        )),
        _ => None,
    }
}

// https://drafts.csswg.org/css-transforms-1/#transform-primitives
// https://drafts.csswg.org/css-transforms-2/#transform-primitives
fn convert_3d_transform_to_primitive(
    function: u8,
    arguments: &RetainedStyleValueDataList,
) -> Option<(u8, Vec<RetainedStyleValueData>)> {
    let converted_2d;
    let (function, arguments) = if is_2d_transform(function) {
        converted_2d = convert_2d_transform_to_primitive(function, arguments)?;
        (converted_2d.0, converted_2d.1.as_ref())
    } else {
        (function, arguments.as_slice())
    };

    match (function, arguments) {
        (TRANSFORM_FUNCTION_ROTATE | TRANSFORM_FUNCTION_ROTATE_Z, [angle]) => Some((
            TRANSFORM_FUNCTION_ROTATE_3D,
            vec![
                retained_number(0.0),
                retained_number(0.0),
                retained_number(1.0),
                angle.clone_retained(),
            ],
        )),
        (TRANSFORM_FUNCTION_ROTATE_X, [angle]) => Some((
            TRANSFORM_FUNCTION_ROTATE_3D,
            vec![
                retained_number(1.0),
                retained_number(0.0),
                retained_number(0.0),
                angle.clone_retained(),
            ],
        )),
        (TRANSFORM_FUNCTION_ROTATE_Y, [angle]) => Some((
            TRANSFORM_FUNCTION_ROTATE_3D,
            vec![
                retained_number(0.0),
                retained_number(1.0),
                retained_number(0.0),
                angle.clone_retained(),
            ],
        )),
        (TRANSFORM_FUNCTION_SCALE, [x, y]) => Some((
            TRANSFORM_FUNCTION_SCALE_3D,
            vec![x.clone_retained(), y.clone_retained(), retained_number(1.0)],
        )),
        (TRANSFORM_FUNCTION_SCALE_Z, [z]) => Some((
            TRANSFORM_FUNCTION_SCALE_3D,
            vec![retained_number(1.0), retained_number(1.0), z.clone_retained()],
        )),
        (TRANSFORM_FUNCTION_TRANSLATE, [x, y]) => Some((
            TRANSFORM_FUNCTION_TRANSLATE_3D,
            vec![x.clone_retained(), y.clone_retained(), retained_zero_px()],
        )),
        (TRANSFORM_FUNCTION_TRANSLATE_Z, [z]) => Some((
            TRANSFORM_FUNCTION_TRANSLATE_3D,
            vec![retained_zero_px(), retained_zero_px(), z.clone_retained()],
        )),
        _ => None,
    }
}

fn convert_transform_pair_to_common_primitive<'a>(
    from_function: u8,
    from_arguments: &'a RetainedStyleValueDataList,
    to_function: u8,
    to_arguments: &'a RetainedStyleValueDataList,
) -> Option<(u8, TransformSlice<'a>, TransformSlice<'a>)> {
    if matches!(
        (from_function, to_function),
        (
            TRANSFORM_FUNCTION_MATRIX | TRANSFORM_FUNCTION_MATRIX_3D | TRANSFORM_FUNCTION_PERSPECTIVE,
            _,
        ) | (
            _,
            TRANSFORM_FUNCTION_MATRIX | TRANSFORM_FUNCTION_MATRIX_3D | TRANSFORM_FUNCTION_PERSPECTIVE,
        )
    ) {
        return None;
    }
    // https://drafts.csswg.org/css-transforms-2/#interpolation-of-transform-functions
    // "Two transform functions with the same name and the same number of arguments are interpolated numerically without a
    // former conversion."
    // NB: Converting both would make the sample at progress zero compare unequal to the transition's start value when the
    //     style changes back before the next animation frame. Rotations convert, to interpolate around an axis.
    if from_function == to_function
        && matches!(
            from_function,
            TRANSFORM_FUNCTION_TRANSLATE
                | TRANSFORM_FUNCTION_TRANSLATE_X
                | TRANSFORM_FUNCTION_TRANSLATE_Y
                | TRANSFORM_FUNCTION_TRANSLATE_Z
                | TRANSFORM_FUNCTION_SCALE
                | TRANSFORM_FUNCTION_SCALE_X
                | TRANSFORM_FUNCTION_SCALE_Y
                | TRANSFORM_FUNCTION_SCALE_Z
        )
        && from_arguments.as_slice().len() == to_arguments.as_slice().len()
    {
        return Some((
            from_function,
            from_arguments.as_slice().into(),
            to_arguments.as_slice().into(),
        ));
    }

    // https://drafts.csswg.org/css-transforms-2/#interpolation-of-transform-functions
    // If both transform functions share a primitive in the two-dimensional space, both transform functions get
    // converted to the two-dimensional primitive. If one or both transform functions are three-dimensional
    // transform functions, the common three-dimensional primitive is used.
    let both_2d = is_2d_transform(from_function) && is_2d_transform(to_function);
    let either_3d = is_3d_transform(from_function) || is_3d_transform(to_function);
    let convert = |function, arguments: &'a RetainedStyleValueDataList| {
        if both_2d {
            return convert_2d_transform_to_primitive(function, arguments);
        }
        if either_3d && !is_3d_primitive(function) {
            let (function, values) = convert_3d_transform_to_primitive(function, arguments)?;
            return Some((function, values.into()));
        }
        Some((function, arguments.as_slice().into()))
    };
    let (from_function, from_arguments) = convert(from_function, from_arguments)?;
    let (to_function, to_arguments) = convert(to_function, to_arguments)?;
    (from_function == to_function && from_arguments.len() == to_arguments.len()).then_some((
        from_function,
        from_arguments,
        to_arguments,
    ))
}

fn identity_transformation(property: u16, function: u8) -> Option<RetainedStyleValueData> {
    // https://drafts.csswg.org/css-transforms-1/#identity-transform-function
    // A transform function that is equivalent to a identity 4x4 matrix (see Mathematical Description of Transform
    // Functions). Examples for identity transform functions are translate(0), translateX(0), translateY(0), scale(1),
    // scaleX(1), scaleY(1), rotate(0), skew(0, 0), skewX(0), skewY(0) and matrix(1, 0, 0, 1, 0, 0).

    // https://drafts.csswg.org/css-transforms-2/#identity-transform-function
    // In addition to the identity transform function in CSS Transforms, examples for identity transform functions
    // include translate3d(0, 0, 0), translateZ(0), scaleZ(1), rotate3d(1, 1, 1, 0), rotateX(0), rotateY(0), rotateZ(0)
    // and matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1). A special case is perspective: perspective(none).
    // The value of m34 becomes infinitesimal small and the transform function is therefore assumed to be equal to the
    // identity matrix.
    let arguments = match function {
        TRANSFORM_FUNCTION_MATRIX => vec![
            retained_number(1.0),
            retained_number(0.0),
            retained_number(0.0),
            retained_number(1.0),
            retained_number(0.0),
            retained_number(0.0),
        ],
        TRANSFORM_FUNCTION_MATRIX_3D => (0..16)
            .map(|index| retained_number(if index % 5 == 0 { 1.0 } else { 0.0 }))
            .collect(),
        TRANSFORM_FUNCTION_PERSPECTIVE => vec![retained_none_keyword()],
        TRANSFORM_FUNCTION_ROTATE
        | TRANSFORM_FUNCTION_ROTATE_X
        | TRANSFORM_FUNCTION_ROTATE_Y
        | TRANSFORM_FUNCTION_ROTATE_Z
        | TRANSFORM_FUNCTION_SKEW
        | TRANSFORM_FUNCTION_SKEW_X
        | TRANSFORM_FUNCTION_SKEW_Y => {
            let angle =
                RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Angle { value: 0.0, unit: 0 }));
            vec![angle]
        }
        TRANSFORM_FUNCTION_ROTATE_3D => vec![
            retained_number(1.0),
            retained_number(1.0),
            retained_number(1.0),
            RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Angle { value: 0.0, unit: 0 })),
        ],
        TRANSFORM_FUNCTION_TRANSLATE
        | TRANSFORM_FUNCTION_TRANSLATE_X
        | TRANSFORM_FUNCTION_TRANSLATE_Y
        | TRANSFORM_FUNCTION_TRANSLATE_Z => vec![retained_zero_px()],
        TRANSFORM_FUNCTION_TRANSLATE_3D => vec![retained_zero_px(), retained_zero_px(), retained_zero_px()],
        TRANSFORM_FUNCTION_SCALE
        | TRANSFORM_FUNCTION_SCALE_X
        | TRANSFORM_FUNCTION_SCALE_Y
        | TRANSFORM_FUNCTION_SCALE_Z => vec![retained_number(1.0)],
        TRANSFORM_FUNCTION_SCALE_3D => vec![retained_number(1.0), retained_number(1.0), retained_number(1.0)],
        _ => return None,
    };
    let transformation = RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Transformation(
        StyleValueBox::new(TransformationPayload {
            property,
            transform_function: function,
            values: RetainedStyleValueDataList::from_retained_values(arguments),
            matrix_values: crate::css::style_value::RetainedStyleValueDataList::from_retained_values(Vec::new()),
        }),
    )));
    Some(transformation)
}

type Matrix4 = [[f64; 4]; 4];

struct DecomposedMatrix {
    translation: [f64; 3],
    scale: [f64; 3],
    skew: [f64; 3],
    rotation: [f64; 4],
    perspective: [f64; 4],
}

fn identity_matrix() -> Matrix4 {
    std::array::from_fn(|row| std::array::from_fn(|column| if row == column { 1.0 } else { 0.0 }))
}

fn multiply_matrices(left: Matrix4, right: Matrix4) -> Matrix4 {
    DoubleMatrix4x4 { elements: left }
        .multiplied(DoubleMatrix4x4 { elements: right })
        .elements
}

// Reduce the matrix with partial pivoting. For an unaugmented matrix the
// pivots alone establish invertibility. Eliminate above them only when we
// need the inverse, and skip columns already reduced.
fn reduce_matrix<const N: usize>(matrix: &mut [[f64; N]; 4]) -> Option<()> {
    #[inline(always)]
    fn eliminate<const N: usize>(matrix: &mut [[f64; N]; 4], column: usize) -> Option<()> {
        // Absolute values have the same ordering as their unsigned bits, including NaNs.
        let pivot_row = (column..4).max_by_key(|&row| matrix[row][column].abs().to_bits())?;
        let pivot = matrix[pivot_row][column];
        if pivot == 0.0 {
            return None;
        }
        matrix.swap(column, pivot_row);
        for value in &mut matrix[column][column + 1..] {
            *value /= pivot;
        }
        let pivot_values = matrix[column];
        for (row, values) in matrix.iter_mut().enumerate() {
            if row == column || (N == 4 && row < column) {
                continue;
            }
            let factor = values[column];
            for index in column + 1..N {
                values[index] -= factor * pivot_values[index];
            }
        }
        Some(())
    }
    // Keep the pivot column constant so each step can operate on just the remaining lanes.
    eliminate(matrix, 0)?;
    eliminate(matrix, 1)?;
    eliminate(matrix, 2)?;
    eliminate(matrix, 3)
}

fn affine_part(matrix: &Matrix4) -> Matrix4 {
    [matrix[0], matrix[1], matrix[2], [0.0, 0.0, 0.0, 1.0]]
}

fn check_affine_matrix_invertible(matrix: &Matrix4) -> Option<()> {
    // With an independent, nonzero Z scale, only the XY block can be singular. Match the pivot
    // order and division in reduce_matrix. A determinant can round to zero for different inputs.
    let [a, b, c, _] = matrix;
    if a[2] == 0.0 && b[2] == 0.0 && c[0] == 0.0 && c[1] == 0.0 && c[2] != 0.0 {
        let (top, bottom) = if a[0].abs().to_bits() > b[0].abs().to_bits() {
            (a, b)
        } else {
            (b, a)
        };
        if top[0] == 0.0 || bottom[1] - bottom[0] * (top[1] / top[0]) == 0.0 {
            return None;
        }
        return Some(());
    }
    reduce_matrix(&mut affine_part(matrix))
}

fn invert_matrix(matrix: Matrix4) -> Option<Matrix4> {
    let mut augmented = [[0.0; 8]; 4];
    for row in 0..4 {
        augmented[row][..4].copy_from_slice(&matrix[row]);
        augmented[row][row + 4] = 1.0;
    }
    reduce_matrix(&mut augmented)?;
    Some(std::array::from_fn(|row| {
        std::array::from_fn(|column| augmented[row][column + 4])
    }))
}

fn vector_length(vector: [f64; 3]) -> f64 {
    vector.iter().map(|component| component * component).sum::<f64>().sqrt()
}

fn vector_dot(left: [f64; 3], right: [f64; 3]) -> f64 {
    left.iter().zip(right).map(|(left, right)| left * right).sum()
}

fn vector_cross(left: [f64; 3], right: [f64; 3]) -> [f64; 3] {
    [
        left[1] * right[2] - left[2] * right[1],
        left[2] * right[0] - left[0] * right[2],
        left[0] * right[1] - left[1] * right[0],
    ]
}

// https://drafts.csswg.org/css-transforms-1/#supporting-functions
fn combine_vectors(left: [f64; 3], right: [f64; 3], left_scale: f64, right_scale: f64) -> [f64; 3] {
    std::array::from_fn(|index| left_scale * left[index] + right_scale * right[index])
}

// https://drafts.csswg.org/css-transforms-2/#decomposing-a-3d-matrix
fn decompose_matrix(mut matrix: Matrix4) -> Option<DecomposedMatrix> {
    // Normalize the matrix.
    if matrix[3][3] == 0.0 {
        return None;
    }
    let normalization = matrix[3][3];
    if normalization != 1.0 {
        for row in &mut matrix {
            for value in row {
                *value /= normalization;
            }
        }
    }

    // perspectiveMatrix is used to solve for perspective, but it also provides
    // an easy way to test for singularity of the upper 3x3 component.
    // First, isolate perspective.
    let perspective = if matrix[3][0] != 0.0 || matrix[3][1] != 0.0 || matrix[3][2] != 0.0 {
        // rightHandSide is the right hand side of the equation.
        // Note: It is the bottom side in a row-major matrix
        let bottom_side = matrix[3];
        // Solve the equation by inverting perspectiveMatrix and multiplying
        // rightHandSide by the inverse.
        let inverse_perspective_matrix = invert_matrix(affine_part(&matrix))?;
        std::array::from_fn(|row| {
            (0..4)
                .map(|column| inverse_perspective_matrix[column][row] * bottom_side[column])
                .sum()
        })
    } else {
        // No perspective.
        // OPTIMIZATION: Only the singularity check needs perspectiveMatrix in this case.
        check_affine_matrix_invertible(&matrix)?;
        [0.0, 0.0, 0.0, 1.0]
    };

    // Next take care of translation
    let translation = [matrix[0][3], matrix[1][3], matrix[2][3]];

    // Now get scale and shear. 'row' is a 3 element array of 3 component vectors
    let mut row: [[f64; 3]; 3] =
        std::array::from_fn(|column| [matrix[0][column], matrix[1][column], matrix[2][column]]);

    // Compute X scale factor and normalize first row.
    let mut scale = [0.0; 3];
    scale[0] = vector_length(row[0]);
    row[0] = row[0].map(|value| value / scale[0]);

    // Compute XY shear factor and make 2nd row orthogonal to 1st.
    let mut skew = [0.0; 3];
    skew[0] = vector_dot(row[0], row[1]);
    row[1] = combine_vectors(row[1], row[0], 1.0, -skew[0]);

    // Now, compute Y scale and normalize 2nd row.
    scale[1] = vector_length(row[1]);
    row[1] = row[1].map(|value| value / scale[1]);
    skew[0] /= scale[1];

    // OPTIMIZATION: The unit Z axis is already orthogonal to a 2D transform. Require positive
    //               zeros for the two shears to stay positive, and let the full arithmetic
    //               propagate non-finite results from the first two normalizations.
    let positive_zeros = |values: [f64; 4]| values.iter().all(|value| value.to_bits() == 0);
    if row[2][2] == 1.0
        && positive_zeros([row[0][2], row[1][2], row[2][0], row[2][1]])
        && (row[0][0] + row[0][1] + row[1][0] + row[1][1]).is_finite()
    {
        scale[2] = 1.0;
    } else {
        // Compute XZ and YZ shears, orthogonalize 3rd row
        skew[1] = vector_dot(row[0], row[2]);
        row[2] = combine_vectors(row[2], row[0], 1.0, -skew[1]);
        skew[2] = vector_dot(row[1], row[2]);
        row[2] = combine_vectors(row[2], row[1], 1.0, -skew[2]);

        // Next, get Z scale and normalize 3rd row.
        scale[2] = vector_length(row[2]);
        row[2] = row[2].map(|value| value / scale[2]);
        skew[1] /= scale[2];
        skew[2] /= scale[2];
    }

    // At this point, the matrix (in rows) is orthonormal.
    // Check for a coordinate system flip.  If the determinant
    // is -1, then negate the matrix and the scaling factors.
    let pdum3 = vector_cross(row[1], row[2]);
    if vector_dot(row[0], pdum3) < 0.0 {
        for index in 0..3 {
            scale[index] *= -1.0;
            row[index] = row[index].map(|value| -value);
        }
    }

    // Now, get the rotations out
    let mut rotation = [
        0.5 * (1.0 + row[0][0] - row[1][1] - row[2][2]).max(0.0).sqrt(),
        0.5 * (1.0 - row[0][0] + row[1][1] - row[2][2]).max(0.0).sqrt(),
        0.5 * (1.0 - row[0][0] - row[1][1] + row[2][2]).max(0.0).sqrt(),
        0.5 * (1.0 + row[0][0] + row[1][1] + row[2][2]).max(0.0).sqrt(),
    ];
    if row[2][1] > row[1][2] {
        rotation[0] = -rotation[0];
    }
    if row[0][2] > row[2][0] {
        rotation[1] = -rotation[1];
    }
    if row[1][0] > row[0][1] {
        rotation[2] = -rotation[2];
    }

    Some(DecomposedMatrix {
        translation,
        scale,
        skew,
        rotation,
        perspective,
    })
}

// https://drafts.csswg.org/css-transforms-2/#recomposing-to-a-3d-matrix
#[inline(always)]
fn rotation_matrix_from_quaternion([x, y, z, w]: [f64; 4]) -> DoubleMatrix4x4 {
    // Construct a composite rotation matrix from the quaternion values
    // rotationMatrix is a identity 4x4 matrix initially
    // NB: Unlike the other matrices in the pseudo-code, rotationMatrix is indexed by row and then column. Read the
    //     other way, it would be the inverse of the rotation that decomposing a matrix extracts.
    let mut rotation_matrix = identity_matrix();
    rotation_matrix[0][0] = 1.0 - 2.0 * (y * y + z * z);
    rotation_matrix[0][1] = 2.0 * (x * y - z * w);
    rotation_matrix[0][2] = 2.0 * (x * z + y * w);
    rotation_matrix[1][0] = 2.0 * (x * y + z * w);
    rotation_matrix[1][1] = 1.0 - 2.0 * (x * x + z * z);
    rotation_matrix[1][2] = 2.0 * (y * z - x * w);
    rotation_matrix[2][0] = 2.0 * (x * z - y * w);
    rotation_matrix[2][1] = 2.0 * (y * z + x * w);
    rotation_matrix[2][2] = 1.0 - 2.0 * (x * x + y * y);
    DoubleMatrix4x4 {
        elements: rotation_matrix,
    }
}

// https://drafts.csswg.org/css-transforms-2/#recomposing-to-a-3d-matrix
fn recompose_matrix(values: DecomposedMatrix) -> Matrix4 {
    let mut matrix = identity_matrix();

    // apply perspective
    matrix[3] = values.perspective;

    // apply translation
    for row in &mut matrix {
        for column in 0..3 {
            row[3] += values.translation[column] * row[column];
        }
    }

    // apply rotation
    let matrix = DoubleMatrix4x4 { elements: matrix }.multiplied(rotation_matrix_from_quaternion(values.rotation));

    // apply skew
    // INTEROP: Like Blink, WebKit and Gecko, apply each skew independently. Clearing YZ only in the XZ
    //          branch as in the spec would apply YZ again with XY when XZ is zero.
    let mut matrix = matrix.skewed_3d(values.skew).elements;

    // apply scale
    for index in 0..3 {
        for row in &mut matrix {
            row[index] *= values.scale[index];
        }
    }
    matrix
}

// https://drafts.csswg.org/css-transforms-2/#interpolation-of-decomposed-3d-matrix-values
fn slerp_quaternions(from: [f64; 4], to: [f64; 4], delta: f64) -> [f64; 4] {
    let product = from
        .iter()
        .zip(to)
        .map(|(from, to)| from * to)
        .sum::<f64>()
        .clamp(-1.0, 1.0);
    if product.abs() >= 1.0 {
        return from;
    }
    let theta = math::acos(product);
    let (sine, cosine) = trigonometry::sincos_f64(delta * theta);
    let weight = sine / (1.0 - product * product).sqrt();
    let from_multiplier = cosine - product * weight;
    if weight.abs() < f64::from(f32::EPSILON) {
        return from.map(|component| component * from_multiplier);
    }
    if from_multiplier.abs() < f64::from(f32::EPSILON) {
        return to.map(|component| component * weight);
    }
    std::array::from_fn(|index| from[index] * from_multiplier + to[index] * weight)
}

/// Whether `matrix` has the values of the identity matrix everywhere but in the six that `matrix()` takes.
/// https://drafts.csswg.org/css-transforms-1/#2d-matrix
fn is_2d_matrix(matrix: &Matrix4) -> bool {
    let identity = identity_matrix();
    matrix[2] == identity[2] && matrix[3] == identity[3] && matrix[0][2] == 0.0 && matrix[1][2] == 0.0
}

/// The parts of a matrix that is the product of a translation, a rotation, a skew along the x-axis and a scale.
struct Decomposed2dMatrix {
    translation: [f64; 2],
    /// In degrees.
    angle: f64,
    skew: f64,
    scale: [f64; 2],
}

/// https://drafts.csswg.org/css-transforms-1/#decomposing-a-2d-matrix
// INTEROP: Take a skew out of the matrix before the scale of the y-axis, as WPT expects. The spec takes the scale
//          first, and interpolates the components of the matrix that remains.
fn decompose_2d_matrix(matrix: &Matrix4) -> Option<Decomposed2dMatrix> {
    let x_axis = [matrix[0][0], matrix[1][0]];
    let y_axis = [matrix[0][1], matrix[1][1]];
    let determinant = x_axis[0] * y_axis[1] - x_axis[1] * y_axis[0];
    if determinant == 0.0 || !determinant.is_finite() {
        return None;
    }

    // If determinant is negative, one axis was flipped.
    // Flip axis with minimum unit vector dot product.
    let mut x_scale = math::hypot(x_axis[0], x_axis[1]);
    if determinant < 0.0 && x_axis[0] < y_axis[1] {
        x_scale = -x_scale;
    }
    let y_scale = determinant / x_scale;

    let [cosine, sine] = x_axis.map(|component| component / x_scale);
    Some(Decomposed2dMatrix {
        translation: [matrix[0][3], matrix[1][3]],
        angle: math::atan2(sine, cosine).to_degrees(),
        skew: (cosine * y_axis[0] + sine * y_axis[1]) / y_scale,
        scale: [x_scale, y_scale],
    })
}

/// https://drafts.csswg.org/css-transforms-1/#interpolation-of-2d-matrices
fn interpolate_2d_matrices(from: &Matrix4, to: &Matrix4, delta: f64) -> Option<Matrix4> {
    let mut from = decompose_2d_matrix(from)?;
    let mut to = decompose_2d_matrix(to)?;

    // https://drafts.csswg.org/css-transforms-1/#interpolation-of-decomposed-2d-matrix-values
    // If x-axis of one is flipped, and y-axis of the other, convert to an unflipped rotation.
    if (from.scale[0] < 0.0 && to.scale[1] < 0.0) || (from.scale[1] < 0.0 && to.scale[0] < 0.0) {
        from.scale = from.scale.map(|scale| -scale);
        from.angle += if from.angle < 0.0 { 180.0 } else { -180.0 };
    }

    // Don't rotate the long way around.
    if from.angle == 0.0 {
        from.angle = 360.0;
    }
    if to.angle == 0.0 {
        to.angle = 360.0;
    }
    if (from.angle - to.angle).abs() > 180.0 {
        if from.angle > to.angle {
            from.angle -= 360.0;
        } else {
            to.angle -= 360.0;
        }
    }

    let interpolate_pair = |from: [f64; 2], to: [f64; 2]| -> [f64; 2] {
        std::array::from_fn(|index| interpolate_f64(from[index], to[index], delta, None))
    };
    let translation = interpolate_pair(from.translation, to.translation);
    let scale = interpolate_pair(from.scale, to.scale);
    let skew = interpolate_f64(from.skew, to.skew, delta, None);
    // NB: Without a full turn, whose sine isn't quite zero.
    let angle = interpolate_f64(from.angle, to.angle, delta, None) % 360.0;
    let (sine, cosine) = trigonometry::sincos_f64(angle.to_radians());

    // https://drafts.csswg.org/css-transforms-1/#recomposing-to-a-2d-matrix
    let mut matrix = identity_matrix();
    matrix[0][0] = cosine * scale[0];
    matrix[1][0] = sine * scale[0];
    matrix[0][1] = (cosine * skew - sine) * scale[1];
    matrix[1][1] = (sine * skew + cosine) * scale[1];
    matrix[0][3] = translation[0];
    matrix[1][3] = translation[1];
    Some(matrix)
}

fn interpolate_matrices(from: Matrix4, to: Matrix4, delta: f64) -> Option<Matrix4> {
    if is_2d_matrix(&from) && is_2d_matrix(&to) {
        return interpolate_2d_matrices(&from, &to, delta);
    }
    let from = decompose_matrix(from)?;
    let to = decompose_matrix(to)?;
    let interpolate_array = |from: [f64; 3], to: [f64; 3]| {
        std::array::from_fn(|index| interpolate_f64(from[index], to[index], delta, None))
    };
    let perspective =
        std::array::from_fn(|index| interpolate_f64(from.perspective[index], to.perspective[index], delta, None));
    Some(recompose_matrix(DecomposedMatrix {
        translation: interpolate_array(from.translation, to.translation),
        scale: interpolate_array(from.scale, to.scale),
        skew: interpolate_array(from.skew, to.skew),
        rotation: slerp_quaternions(from.rotation, to.rotation, delta),
        perspective,
    }))
}

fn transformation_to_matrix(
    context: Option<&FfiAnimationContext>,
    function: u8,
    arguments: &[RetainedStyleValueData],
) -> Option<Matrix4> {
    let number = |argument: &RetainedStyleValueData| match argument.data() {
        StyleValueData::Number { value } => Some(*value),
        StyleValueData::Percentage { value } => Some(*value / 100.0),
        _ => None,
    };
    let length = |argument: &RetainedStyleValueData, reference_length: Option<f64>| match argument.data() {
        StyleValueData::Length { value, unit } => crate::css::style_compute::absolute_length_to_px(*value, *unit),
        StyleValueData::Percentage { value } => {
            reference_length.map(|reference_length| value / 100.0 * reference_length)
        }
        _ => None,
    };
    let angle = |argument: &RetainedStyleValueData| match argument.data() {
        value @ StyleValueData::Angle { .. } => Some(crate::css::table_group_builder::transform_angle_radians(value)),
        _ => None,
    };
    let numbers = || arguments.iter().map(number).collect::<Option<Vec<_>>>();
    let reference_box = context
        .filter(|context| context.has_transform_reference_box)
        .map(|context| {
            (
                context.transform_reference_box_width,
                context.transform_reference_box_height,
            )
        });
    let translation_matrix = |x: f64, y: f64, z: f64| {
        let mut matrix = identity_matrix();
        matrix[0][3] = x;
        matrix[1][3] = y;
        matrix[2][3] = z;
        matrix
    };
    let scale_matrix = |x: f64, y: f64, z: f64| {
        let mut matrix = identity_matrix();
        matrix[0][0] = x;
        matrix[1][1] = y;
        matrix[2][2] = z;
        matrix
    };
    let rotation_matrix = |axis: [f64; 3], angle: f64| {
        let axis_length = vector_length(axis);
        if axis_length < 1e-5 {
            return identity_matrix();
        }
        let [x, y, z] = axis.map(|component| component / axis_length);
        let (sine, cosine) = trigonometry::sincos_f64(angle);
        let one_minus_cosine = 1.0 - cosine;
        [
            [
                cosine + x * x * one_minus_cosine,
                x * y * one_minus_cosine - z * sine,
                x * z * one_minus_cosine + y * sine,
                0.0,
            ],
            [
                y * x * one_minus_cosine + z * sine,
                cosine + y * y * one_minus_cosine,
                y * z * one_minus_cosine - x * sine,
                0.0,
            ],
            [
                z * x * one_minus_cosine - y * sine,
                z * y * one_minus_cosine + x * sine,
                cosine + z * z * one_minus_cosine,
                0.0,
            ],
            [0.0, 0.0, 0.0, 1.0],
        ]
    };

    match (function, arguments) {
        (TRANSFORM_FUNCTION_MATRIX, [a, b, c, d, e, f]) => Some([
            [number(a)?, number(c)?, 0.0, number(e)?],
            [number(b)?, number(d)?, 0.0, number(f)?],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ]),
        (TRANSFORM_FUNCTION_MATRIX_3D, values) if values.len() == 16 => {
            let values = numbers()?;
            Some(std::array::from_fn(|row| {
                std::array::from_fn(|column| values[column * 4 + row])
            }))
        }
        (TRANSFORM_FUNCTION_PERSPECTIVE, [argument]) => match argument.data() {
            StyleValueData::Keyword { keyword } if *keyword == crate::css::style_compute::none_keyword() => {
                Some(identity_matrix())
            }
            _ => {
                let depth = length(argument, None)?.max(1.0);
                let mut matrix = identity_matrix();
                matrix[3][2] = -1.0 / depth;
                Some(matrix)
            }
        },
        (TRANSFORM_FUNCTION_TRANSLATE | TRANSFORM_FUNCTION_TRANSLATE_X, [x]) => Some(translation_matrix(
            length(x, reference_box.map(|(width, _)| width))?,
            0.0,
            0.0,
        )),
        (TRANSFORM_FUNCTION_TRANSLATE, [x, y]) => Some(translation_matrix(
            length(x, reference_box.map(|(width, _)| width))?,
            length(y, reference_box.map(|(_, height)| height))?,
            0.0,
        )),
        (TRANSFORM_FUNCTION_TRANSLATE_Y, [y]) => Some(translation_matrix(
            0.0,
            length(y, reference_box.map(|(_, height)| height))?,
            0.0,
        )),
        (TRANSFORM_FUNCTION_TRANSLATE_Z, [z]) => Some(translation_matrix(0.0, 0.0, length(z, None)?)),
        (TRANSFORM_FUNCTION_TRANSLATE_3D, [x, y, z]) => Some(translation_matrix(
            length(x, reference_box.map(|(width, _)| width))?,
            length(y, reference_box.map(|(_, height)| height))?,
            length(z, None)?,
        )),
        (TRANSFORM_FUNCTION_SCALE, [value]) => {
            let value = number(value)?;
            Some(scale_matrix(value, value, 1.0))
        }
        (TRANSFORM_FUNCTION_SCALE, [x, y]) => Some(scale_matrix(number(x)?, number(y)?, 1.0)),
        (TRANSFORM_FUNCTION_SCALE_X, [x]) => Some(scale_matrix(number(x)?, 1.0, 1.0)),
        (TRANSFORM_FUNCTION_SCALE_Y, [y]) => Some(scale_matrix(1.0, number(y)?, 1.0)),
        (TRANSFORM_FUNCTION_SCALE_Z, [z]) => Some(scale_matrix(1.0, 1.0, number(z)?)),
        (TRANSFORM_FUNCTION_SCALE_3D, [x, y, z]) => Some(scale_matrix(number(x)?, number(y)?, number(z)?)),
        (TRANSFORM_FUNCTION_ROTATE | TRANSFORM_FUNCTION_ROTATE_Z, [value]) => {
            Some(rotation_matrix([0.0, 0.0, 1.0], angle(value)?))
        }
        (TRANSFORM_FUNCTION_ROTATE_X, [value]) => Some(rotation_matrix([1.0, 0.0, 0.0], angle(value)?)),
        (TRANSFORM_FUNCTION_ROTATE_Y, [value]) => Some(rotation_matrix([0.0, 1.0, 0.0], angle(value)?)),
        (TRANSFORM_FUNCTION_ROTATE_3D, [x, y, z, value]) => {
            Some(rotation_matrix([number(x)?, number(y)?, number(z)?], angle(value)?))
        }
        (TRANSFORM_FUNCTION_SKEW | TRANSFORM_FUNCTION_SKEW_X, [x]) => {
            let mut matrix = identity_matrix();
            matrix[0][1] = math::tan(angle(x)?);
            Some(matrix)
        }
        (TRANSFORM_FUNCTION_SKEW, [x, y]) => {
            let mut matrix = identity_matrix();
            matrix[0][1] = math::tan(angle(x)?);
            matrix[1][0] = math::tan(angle(y)?);
            Some(matrix)
        }
        (TRANSFORM_FUNCTION_SKEW_Y, [y]) => {
            let mut matrix = identity_matrix();
            matrix[1][0] = math::tan(angle(y)?);
            Some(matrix)
        }
        _ => None,
    }
}

fn matrix_transformation(property: u16, matrix: Matrix4) -> StyleValueData {
    let arguments = (0..16)
        .map(|index| retained_number(matrix[index % 4][index / 4]))
        .collect();
    StyleValueData::Transformation(StyleValueBox::new(TransformationPayload {
        property,
        transform_function: TRANSFORM_FUNCTION_MATRIX_3D,
        values: RetainedStyleValueDataList::from_retained_values(arguments),
        matrix_values: crate::css::style_value::RetainedStyleValueDataList::from_retained_values(Vec::new()),
    }))
}

enum TransformMatrixInterpolationError {
    NotConvertible,
    NonInvertible,
}

fn interpolate_transform_matrix_suffix(
    context: Option<&FfiAnimationContext>,
    property: u16,
    from: &[RetainedStyleValueData],
    to: &[RetainedStyleValueData],
    delta: f64,
) -> Result<RetainedStyleValueData, TransformMatrixInterpolationError> {
    let from = post_multiply_transformations(context, from).ok_or(TransformMatrixInterpolationError::NotConvertible)?;
    let to = post_multiply_transformations(context, to).ok_or(TransformMatrixInterpolationError::NotConvertible)?;
    let matrix = interpolate_matrices(from, to, delta).ok_or(TransformMatrixInterpolationError::NonInvertible)?;
    let transformation = RetainedStyleValueData::from_arc(StyleValueArc::new(matrix_transformation(property, matrix)));
    Ok(transformation)
}

fn padded_transform_lists<'a>(
    from_values: &'a [RetainedStyleValueData],
    to_values: &'a [RetainedStyleValueData],
) -> Option<(TransformSlice<'a>, TransformSlice<'a>)> {
    let mut from_values = TransformSlice::Borrowed(from_values);
    let mut to_values = TransformSlice::Borrowed(to_values);
    // https://drafts.csswg.org/css-transforms-1/#interpolation-of-transforms
    // * Treating none as a list of zero length, if Va or Vb differ in length:
    //   * extend the shorter list to the length of the longer list, setting the function at each additional
    //     position to the identity transform function matching the function at the corresponding position in the
    //     longer list. Both transform function lists are then interpolated following the next rule.
    if from_values.len() != to_values.len() {
        let (shorter, longer) = if from_values.len() < to_values.len() {
            (&mut from_values, &to_values)
        } else {
            (&mut to_values, &from_values)
        };
        let mut padded = Vec::with_capacity(longer.len());
        padded.extend_from_slice(shorter);
        for transformation in &longer[shorter.len()..] {
            let StyleValueData::Transformation(transformation_payload) = transformation.data() else {
                return None;
            };
            let TransformationPayload {
                property,
                transform_function,
                ..
            } = &**transformation_payload;
            padded.push(identity_transformation(*property, *transform_function)?);
        }
        *shorter = TransformSlice::Owned(padded);
    }
    Some((from_values, to_values))
}

/// Whether the transform lists can interpolate argument by argument without a reference box.
/// Leave list padding, conversion between functions and matrix decomposition to the full interpolator.
pub(crate) fn can_interpolate_matching_transforms(from: &StyleValueData, to: &StyleValueData) -> bool {
    let (Some((from, from_separator, from_collapsible)), Some((to, to_separator, to_collapsible))) =
        (transform_list_values(from), transform_list_values(to))
    else {
        return false;
    };
    if from.len() != to.len() || from_separator != to_separator || from_collapsible != to_collapsible {
        return false;
    }

    from.iter().zip(to).all(|(from, to)| {
        let (StyleValueData::Transformation(from), StyleValueData::Transformation(to)) = (from.data(), to.data())
        else {
            return false;
        };
        let function = from.transform_function;
        if function != to.transform_function || !is_2d_transform(function) {
            return false;
        }

        let (from, to) = (from.values.as_slice(), to.values.as_slice());
        if from.len() != to.len() {
            return false;
        }
        match from.len() {
            1 => {}
            2 if matches!(function, TRANSFORM_FUNCTION_SCALE | TRANSFORM_FUNCTION_TRANSLATE) => {}
            _ => return false,
        }
        from.iter().zip(to).all(|(from, to)| match (from.data(), to.data()) {
            (StyleValueData::Angle { unit: 0, .. }, StyleValueData::Angle { unit: 0, .. })
            | (StyleValueData::Number { .. }, StyleValueData::Number { .. })
            | (StyleValueData::Percentage { .. }, StyleValueData::Percentage { .. }) => true,
            (StyleValueData::Length { unit: from, .. }, StyleValueData::Length { unit: to, .. }) => from == to,
            _ => false,
        })
    })
}

fn interpolate_transform_list(
    context: Option<&FfiAnimationContext>,
    property_id: u16,
    from: &StyleValueData,
    to: &StyleValueData,
    delta: f64,
) -> Option<Option<StyleValueData>> {
    let endpoints = [from, to];
    let sources = if delta == 0.0 {
        &endpoints[..1]
    } else if delta == 1.0 {
        &endpoints[1..]
    } else {
        &endpoints[..]
    };
    interpolate_transform_list_impl(context, property_id, from, to, delta)
        .map(|result| result.map(|value| preserve_transform_matrix_values(value, sources)))
}

fn interpolate_transform_list_impl(
    context: Option<&FfiAnimationContext>,
    property_id: u16,
    from: &StyleValueData,
    to: &StyleValueData,
    delta: f64,
) -> Option<Option<StyleValueData>> {
    if matches!(from, StyleValueData::Keyword { keyword } if *keyword == crate::css::style_compute::none_keyword())
        && matches!(to, StyleValueData::Keyword { keyword } if *keyword == crate::css::style_compute::none_keyword())
    {
        // https://drafts.csswg.org/css-transforms-1/#interpolation-of-transforms
        // * If both Va and Vb are none:
        //   * Vresult is none.
        return Some(Some(StyleValueData::Keyword {
            keyword: crate::css::style_compute::none_keyword(),
        }));
    }

    let (from_values, from_separator, from_collapsible) = transform_list_values(from)?;
    let (to_values, to_separator, to_collapsible) = transform_list_values(to)?;
    let (separator, collapsible) = if from_values.is_empty() {
        (to_separator, to_collapsible)
    } else {
        (from_separator, from_collapsible)
    };
    if !from_values.is_empty()
        && !to_values.is_empty()
        && (from_separator != to_separator || from_collapsible != to_collapsible)
    {
        return None;
    }
    let (from_values, to_values) = padded_transform_lists(from_values, to_values)?;

    // https://drafts.csswg.org/css-transforms-1/#interpolation-of-transforms
    // *  Let Vresult be an empty list. Beginning at the start of Va and Vb, compare the corresponding functions at each
    //    position:
    //   * While the functions have either the same name, or are derivatives of the same primitive transform
    //     function, interpolate the corresponding pair of functions as described in § 10 Interpolation of
    //     primitives and derived transform functions and append the result to Vresult.
    let mut transformations = Vec::with_capacity(from_values.len());
    for (index, (from, to)) in from_values.iter().zip(to_values.iter()).enumerate() {
        let (
            StyleValueData::Transformation(transformation_payload_1),
            StyleValueData::Transformation(transformation_payload_2),
        ) = (from.data(), to.data())
        else {
            return None;
        };
        let TransformationPayload {
            property: from_property,
            transform_function: from_function,
            values: from_arguments,
            ..
        } = &**transformation_payload_1;
        let TransformationPayload {
            transform_function: to_function,
            values: to_arguments,
            ..
        } = &**transformation_payload_2;

        if from_function == to_function && *from_function == TRANSFORM_FUNCTION_PERSPECTIVE {
            let ([from_argument], [to_argument]) = (from_arguments.as_slice(), to_arguments.as_slice()) else {
                return None;
            };
            let (Some((from_reciprocal_depth, from_unit)), Some((to_reciprocal_depth, to_unit))) = (
                reciprocal_perspective_depth(from_argument),
                reciprocal_perspective_depth(to_argument),
            ) else {
                return None;
            };
            if from_unit.is_some() && to_unit.is_some() && from_unit != to_unit {
                return None;
            }

            // https://drafts.csswg.org/css-transforms-2/#interpolation-of-transform-functions
            // The transform functions <matrix()>, matrix3d() and perspective() get converted into 4x4 matrices first and
            // interpolated as defined in section Interpolation of Matrices afterwards.
            // OPTIMIZATION: A perspective matrix's only varying component is the negative reciprocal of its depth, so
            //               interpolating that component and inverting it produces the same result without materializing
            //               and decomposing two matrices.
            let reciprocal_depth = interpolate_f64(from_reciprocal_depth, to_reciprocal_depth, delta, None);
            let argument = perspective_from_reciprocal_depth(reciprocal_depth, from_unit.or(to_unit));
            let transformation = RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Transformation(
                StyleValueBox::new(TransformationPayload {
                    property: *from_property,
                    transform_function: *from_function,
                    values: RetainedStyleValueDataList::from_retained_values(vec![argument]),
                    matrix_values: crate::css::style_value::RetainedStyleValueDataList::from_retained_values(Vec::new()),
                }),
            )));
            transformations.push(transformation);
            continue;
        }
        let Some((transform_function, from_arguments, to_arguments)) =
            convert_transform_pair_to_common_primitive(*from_function, from_arguments, *to_function, to_arguments)
        else {
            // https://drafts.csswg.org/css-transforms-2/#interpolation-of-transform-functions
            // The transform functions <matrix()>, matrix3d() and perspective() get converted into 4x4 matrices first and
            // interpolated as defined in section Interpolation of Matrices afterwards.
            let is_matrix_pair = from_function == to_function
                && matches!(*from_function, TRANSFORM_FUNCTION_MATRIX | TRANSFORM_FUNCTION_MATRIX_3D);
            // https://drafts.csswg.org/css-transforms-1/#interpolation-of-transforms
            //   * If the pair do not have a common name or primitive transform function, post-multiply the remaining
            //     transform functions in each of Va and Vb respectively to produce two 4x4 matrices. Interpolate these two
            //     matrices as described in § 11 Interpolation of Matrices, append the result to Vresult, and cease
            //     iterating over Va and Vb.
            let end = if is_matrix_pair { index + 1 } else { from_values.len() };
            let transformation = interpolate_transform_matrix_suffix(
                context,
                *from_property,
                &from_values[index..end],
                &to_values[index..end],
                delta,
            );
            match transformation {
                Ok(transformation) => transformations.push(transformation),
                Err(TransformMatrixInterpolationError::NotConvertible) => return None,
                Err(TransformMatrixInterpolationError::NonInvertible) => {
                    // https://drafts.csswg.org/css-transforms-1/#interpolation-of-transforms
                    // In some cases, an animation might cause a transformation matrix to be singular or non-invertible.
                    // For example, an animation in which scale moves from 1 to -1. At the time when the matrix is in
                    // such a state, the transformed element is not rendered.
                    // If one of the matrices for interpolation is non-invertible, the used animation function must
                    // fall-back to a discrete animation according to the rules of the respective animation specification.
                    return Some(None);
                }
            }
            if is_matrix_pair {
                continue;
            }
            break;
        };

        // https://drafts.csswg.org/css-transforms-2/#interpolation-of-transform-functions
        // Two different types of transform functions that share the same primitive, or transform functions of the same
        // type with different number of arguments can be interpolated. Both transform functions need a former
        // conversion to the common primitive first and get interpolated numerically afterwards. The computed value will
        // be the primitive with the resulting interpolated arguments.
        if transform_function == TRANSFORM_FUNCTION_ROTATE_3D {
            let transformation = interpolate_rotate_3d_with_phases(
                context,
                *from_property,
                transform_function,
                &from_arguments,
                &to_arguments,
                delta,
                effective_rotation_radians(from.data()).zip(effective_rotation_radians(to.data())),
            )?;
            let transformation = RetainedStyleValueData::from_arc(StyleValueArc::new(transformation));
            transformations.push(transformation);
            continue;
        }

        let mut arguments = Vec::with_capacity(from_arguments.len());
        for (from, to) in from_arguments.iter().zip(to_arguments.iter()) {
            if matches!(
                transform_function,
                TRANSFORM_FUNCTION_TRANSLATE
                    | TRANSFORM_FUNCTION_TRANSLATE_3D
                    | TRANSFORM_FUNCTION_TRANSLATE_X
                    | TRANSFORM_FUNCTION_TRANSLATE_Y
                    | TRANSFORM_FUNCTION_TRANSLATE_Z
            ) {
                arguments.push(interpolate_translate_component(
                    property_id,
                    from.data(),
                    to.data(),
                    delta,
                )?);
                continue;
            }
            arguments.push(interpolate_scalar_value(property_id, from.data(), to.data(), delta, &[]).into_value()?);
        }
        let transformation = RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Transformation(
            StyleValueBox::new(TransformationPayload {
                property: *from_property,
                transform_function,
                values: RetainedStyleValueDataList::from_retained_values(arguments),
                matrix_values: crate::css::style_value::RetainedStyleValueDataList::from_retained_values(Vec::new()),
            }),
        )));
        transformations.push(transformation);
    }

    Some(Some(StyleValueData::ValueList {
        values: RetainedStyleValueDataList::from_retained_values(transformations),
        separator,
        collapsible,
    }))
}

fn transform_list_values(value: &StyleValueData) -> Option<(&[RetainedStyleValueData], u8, bool)> {
    match value {
        StyleValueData::ValueList {
            values,
            separator,
            collapsible,
        } => Some((values.as_slice(), *separator, *collapsible)),
        StyleValueData::Keyword { keyword } if *keyword == crate::css::style_compute::none_keyword() => {
            Some((&[], 0, false))
        }
        _ => None,
    }
}

/// A registered custom property's `<transform-list>`, or its `<transform-function>` as a list of one. The keyword none
/// belongs to neither type.
fn custom_property_transform_list(value: &StyleValueData) -> Option<StyleValueData> {
    match value {
        StyleValueData::Transformation(_) => Some(transform_list_from_values(
            vec![RetainedStyleValueData::from_arc(StyleValueArc::new(value.clone()))],
            0,
            false,
        )),
        StyleValueData::ValueList {
            values, separator: 0, ..
        } if values
            .as_slice()
            .iter()
            .all(|value| matches!(value.data(), StyleValueData::Transformation(_))) =>
        {
            Some(value.clone())
        }
        _ => None,
    }
}

fn holds_3d_transform(value: &StyleValueData) -> bool {
    match value {
        StyleValueData::Transformation(transformation) => {
            !is_2d_transform(transformation.transform_function)
                && !matches!(
                    transformation.transform_function,
                    TRANSFORM_FUNCTION_MATRIX
                        | TRANSFORM_FUNCTION_SKEW
                        | TRANSFORM_FUNCTION_SKEW_X
                        | TRANSFORM_FUNCTION_SKEW_Y
                )
        }
        StyleValueData::ValueList { values, .. } => {
            values.as_slice().iter().any(|value| holds_3d_transform(value.data()))
        }
        _ => false,
    }
}

/// Whether the arguments of a `matrix3d()` are those of a 2D transform.
fn matrix_arguments_are_2d(arguments: &[RetainedStyleValueData]) -> bool {
    const TOLERANCE: f64 = 1e-6;
    [2, 3, 6, 7, 8, 9, 10, 11, 14, 15].iter().all(|&index| {
        let expected = if matches!(index, 10 | 15) { 1.0 } else { 0.0 };
        matches!(arguments[index].data(), StyleValueData::Number { value } if (value - expected).abs() <= TOLERANCE)
    })
}

/// The transform list `list`, combined from 2D functions only, with each `matrix3d()` in it that is a 2D transform as
/// a `matrix()`. Interpolating with a mirrored matrix goes through 3D ones.
fn with_2d_matrices(list: StyleValueData) -> StyleValueData {
    let Some((values, separator, collapsible)) = transform_list_values(&list) else {
        return list;
    };
    let values = values
        .iter()
        .map(|value| match value.data() {
            StyleValueData::Transformation(transformation)
                if transformation.transform_function == TRANSFORM_FUNCTION_MATRIX_3D
                    && matrix_arguments_are_2d(transformation.values.as_slice()) =>
            {
                let arguments = transformation.values.as_slice();
                RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Transformation(
                    StyleValueBox::new(TransformationPayload {
                        property: transformation.property,
                        transform_function: TRANSFORM_FUNCTION_MATRIX,
                        values: RetainedStyleValueDataList::from_retained_values(
                            [0, 1, 4, 5, 12, 13].map(|index| arguments[index].clone()).to_vec(),
                        ),
                        matrix_values: RetainedStyleValueDataList::from_retained_values(Vec::new()),
                    }),
                )))
            }
            _ => value.clone(),
        })
        .collect();
    transform_list_from_values(values, separator, collapsible)
}

/// `list`, combined from `from` and `to`, as a value of their type, or none where they aren't of the same type.
fn custom_property_transform_like(
    from: &StyleValueData,
    to: &StyleValueData,
    list: StyleValueData,
) -> Option<StyleValueData> {
    let list = if holds_3d_transform(from) || holds_3d_transform(to) {
        list
    } else {
        with_2d_matrices(list)
    };
    match (from, to) {
        (StyleValueData::ValueList { .. }, StyleValueData::ValueList { .. }) => Some(list),
        (StyleValueData::Transformation(_), StyleValueData::Transformation(_)) => match &list {
            StyleValueData::ValueList { values, .. } if values.as_slice().len() == 1 => {
                Some(values.as_slice()[0].data().clone())
            }
            _ => None,
        },
        _ => None,
    }
}

fn transform_list_from_values(values: Vec<RetainedStyleValueData>, separator: u8, collapsible: bool) -> StyleValueData {
    if values.is_empty() {
        return StyleValueData::Keyword {
            keyword: crate::css::style_compute::none_keyword(),
        };
    }
    StyleValueData::ValueList {
        values: RetainedStyleValueDataList::from_retained_values(values),
        separator,
        collapsible,
    }
}

fn post_multiply_transformations(
    context: Option<&FfiAnimationContext>,
    transformations: &[RetainedStyleValueData],
) -> Option<Matrix4> {
    let mut result = identity_matrix();
    for transformation in transformations {
        let StyleValueData::Transformation(transformation_payload) = transformation.data() else {
            return None;
        };
        let TransformationPayload {
            transform_function,
            values,
            matrix_values,
            ..
        } = &**transformation_payload;
        result = multiply_matrices(
            result,
            transformation_to_matrix(
                context,
                *transform_function,
                if matrix_values.as_slice().is_empty() {
                    values.as_slice()
                } else {
                    matrix_values.as_slice()
                },
            )?,
        );
    }
    Some(result)
}

// https://drafts.csswg.org/css-transforms-2/#combining-transform-lists
// Instead of interpolating the individual parameters, they are combined using arithmetic addition-- except in the
// case of parameters whose value is one in the identity transform function (e.g. scale parameters and matrix elements
// m11, m22, m33, and m44), which combine using accumulation for one-based values as follows:
//     Vresult = Va + Vb - 1
fn accumulate_decomposed_matrices(
    underlying: DecomposedMatrix,
    animated: DecomposedMatrix,
) -> Option<DecomposedMatrix> {
    let add =
        |underlying: [f64; 3], animated: [f64; 3]| std::array::from_fn(|index| underlying[index] + animated[index]);
    let mut perspective: [f64; 4] =
        std::array::from_fn(|index| underlying.perspective[index] + animated.perspective[index]);
    perspective[3] -= 1.0;

    // INTEROP: A quaternion has no meaningful per-component addition, so the rotations accumulate by composing them,
    //          which is what the rotations of an accumulated transform list do.
    let rotation = rotation_matrix_from_quaternion(underlying.rotation)
        .multiplied(rotation_matrix_from_quaternion(animated.rotation));
    let rotation = decompose_matrix(rotation.elements)?.rotation;

    Some(DecomposedMatrix {
        translation: add(underlying.translation, animated.translation),
        scale: std::array::from_fn(|index| underlying.scale[index] + animated.scale[index] - 1.0),
        skew: add(underlying.skew, animated.skew),
        rotation,
        perspective,
    })
}

fn accumulate_matrices(underlying: Matrix4, animated: Matrix4) -> Option<Matrix4> {
    let underlying = decompose_matrix(underlying)?;
    let animated = decompose_matrix(animated)?;
    Some(recompose_matrix(accumulate_decomposed_matrices(underlying, animated)?))
}

fn rotation_quaternion(axis: [f64; 3], angle: f64) -> Option<[f64; 4]> {
    let length = vector_length(axis);
    if length < 1e-5 {
        return (angle == 0.0).then_some([0.0, 0.0, 0.0, 1.0]);
    }
    let (sin_half_angle, cos_half_angle) = trigonometry::sincos_f64(angle / 2.0);
    Some([
        axis[0] / length * sin_half_angle,
        axis[1] / length * sin_half_angle,
        axis[2] / length * sin_half_angle,
        cos_half_angle,
    ])
}

fn accumulate_rotate_3d(
    context: Option<&FfiAnimationContext>,
    underlying: &[RetainedStyleValueData],
    animated: &[RetainedStyleValueData],
    phases: Option<(f64, f64)>,
) -> Option<Vec<RetainedStyleValueData>> {
    let decode = |arguments: &[RetainedStyleValueData]| {
        let [x, y, z, angle] = arguments else {
            return None;
        };
        Some((
            [
                resolve_animation_number(context, x.data())?,
                resolve_animation_number(context, y.data())?,
                resolve_animation_number(context, z.data())?,
            ],
            resolve_animation_angle(context, angle.data())?,
        ))
    };
    let (underlying_axis, underlying_angle) = decode(underlying)?;
    let (animated_axis, animated_angle) = decode(animated)?;
    let rotation = |axis: [f64; 3], angle: f64| {
        let mut arguments: Vec<_> = axis.into_iter().map(retained_number).collect();
        arguments.push(RetainedStyleValueData::from_arc(StyleValueArc::new(
            StyleValueData::Angle { value: angle, unit: 0 },
        )));
        arguments
    };

    let normalize = |axis: [f64; 3]| {
        let length = vector_length(axis);
        (length >= 1e-5).then(|| axis.map(|component| component / length))
    };
    let (underlying_normalized, animated_normalized) = (normalize(underlying_axis), normalize(animated_axis));
    if underlying_angle == 0.0 {
        return Some(rotation(animated_axis, animated_angle));
    }
    if animated_angle == 0.0 {
        return Some(rotation(underlying_axis, underlying_angle));
    }
    if let (Some(underlying_normalized), Some(animated_normalized)) = (underlying_normalized, animated_normalized)
        && vector_length(combine_vectors(underlying_normalized, animated_normalized, 1.0, -1.0)) < 1e-5
    {
        return Some(rotation(underlying_axis, underlying_angle + animated_angle));
    }

    // NB: Rotations about different axes accumulate by composing them, which multiplying their quaternions does.
    let (underlying_phase, animated_phase) =
        phases.unwrap_or((underlying_angle.to_radians(), animated_angle.to_radians()));
    let [ax, ay, az, aw] = rotation_quaternion(underlying_axis, underlying_phase)?;
    let [bx, by, bz, bw] = rotation_quaternion(animated_axis, animated_phase)?;
    let quaternion = [
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ];
    let axis = [quaternion[0], quaternion[1], quaternion[2]];
    let sin_half_angle = vector_length(axis);
    if sin_half_angle < 1e-9 {
        return Some(rotation([0.0, 0.0, 1.0], 0.0));
    }
    let angle = 2.0 * math::atan2(sin_half_angle, quaternion[3]);
    Some(rotation(
        axis.map(|component| component / sin_half_angle),
        angle.to_degrees(),
    ))
}

fn reciprocal_perspective_depth(argument: &RetainedStyleValueData) -> Option<(f64, Option<u8>)> {
    match argument.data() {
        StyleValueData::Length { value, unit } => Some((1.0 / value.max(1.0), Some(*unit))),
        StyleValueData::Keyword { keyword } if *keyword == crate::css::style_compute::none_keyword() => {
            Some((0.0, None))
        }
        _ => None,
    }
}

fn perspective_from_reciprocal_depth(reciprocal_depth: f64, unit: Option<u8>) -> RetainedStyleValueData {
    // NB: A depth that is not positive has no perspective effect, which perspective(none) expresses.
    if reciprocal_depth <= 0.0 {
        return retained_none_keyword();
    }
    RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Length {
        value: 1.0 / reciprocal_depth,
        unit: unit.unwrap_or_else(crate::css::style_compute::px_length_unit),
    }))
}

// Accumulates a pair of transform functions that share a name or primitive, or returns None where only their
// matrices can be accumulated.
fn accumulate_transform_functions(
    context: Option<&FfiAnimationContext>,
    property: u16,
    underlying: &StyleValueData,
    animated: &StyleValueData,
) -> Option<RetainedStyleValueData> {
    let value = accumulate_transform_functions_impl(context, property, underlying, animated)?;
    if !has_transform_matrix_values(underlying) && !has_transform_matrix_values(animated) {
        return Some(value);
    }
    Some(RetainedStyleValueData::from_arc(StyleValueArc::new(
        preserve_transform_matrix_values(value.data().clone(), &[underlying, animated]),
    )))
}

fn accumulate_transform_functions_impl(
    context: Option<&FfiAnimationContext>,
    property: u16,
    underlying: &StyleValueData,
    animated: &StyleValueData,
) -> Option<RetainedStyleValueData> {
    let (
        StyleValueData::Transformation(transformation_payload_1),
        StyleValueData::Transformation(transformation_payload_2),
    ) = (underlying, animated)
    else {
        return None;
    };
    let TransformationPayload {
        transform_function: underlying_function,
        values: underlying_arguments,
        ..
    } = &**transformation_payload_1;
    let TransformationPayload {
        transform_function: animated_function,
        values: animated_arguments,
        ..
    } = &**transformation_payload_2;

    let transformation = |transform_function: u8, arguments: Vec<RetainedStyleValueData>| {
        RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Transformation(StyleValueBox::new(
            TransformationPayload {
                property,
                transform_function,
                values: RetainedStyleValueDataList::from_retained_values(arguments),
                matrix_values: crate::css::style_value::RetainedStyleValueDataList::from_retained_values(Vec::new()),
            },
        ))))
    };

    if underlying_function == animated_function && *underlying_function == TRANSFORM_FUNCTION_PERSPECTIVE {
        let ([underlying_argument], [animated_argument]) =
            (underlying_arguments.as_slice(), animated_arguments.as_slice())
        else {
            return None;
        };
        let (underlying_reciprocal_depth, underlying_unit) = reciprocal_perspective_depth(underlying_argument)?;
        let (animated_reciprocal_depth, animated_unit) = reciprocal_perspective_depth(animated_argument)?;
        if underlying_unit.is_some() && animated_unit.is_some() && underlying_unit != animated_unit {
            return None;
        }
        // NB: The varying component of a perspective matrix is the negative reciprocal of its depth, which is zero in
        //     the identity transform function, so accumulating it adds the reciprocals.
        let argument = perspective_from_reciprocal_depth(
            underlying_reciprocal_depth + animated_reciprocal_depth,
            underlying_unit.or(animated_unit),
        );
        return Some(transformation(TRANSFORM_FUNCTION_PERSPECTIVE, vec![argument]));
    }

    let (transform_function, underlying_arguments, animated_arguments) = convert_transform_pair_to_common_primitive(
        *underlying_function,
        underlying_arguments,
        *animated_function,
        animated_arguments,
    )?;
    let arguments = match transform_function {
        TRANSFORM_FUNCTION_ROTATE_3D => accumulate_rotate_3d(
            context,
            &underlying_arguments,
            &animated_arguments,
            effective_rotation_radians(underlying).zip(effective_rotation_radians(animated)),
        )?,
        TRANSFORM_FUNCTION_SCALE
        | TRANSFORM_FUNCTION_SCALE_3D
        | TRANSFORM_FUNCTION_SCALE_X
        | TRANSFORM_FUNCTION_SCALE_Y
        | TRANSFORM_FUNCTION_SCALE_Z => underlying_arguments
            .iter()
            .zip(animated_arguments.iter())
            .map(|(underlying, animated)| {
                Some(retained_number(
                    resolve_animation_number(context, underlying.data())?
                        + resolve_animation_number(context, animated.data())?
                        - 1.0,
                ))
            })
            .collect::<Option<Vec<_>>>()?,
        TRANSFORM_FUNCTION_ROTATE
        | TRANSFORM_FUNCTION_ROTATE_X
        | TRANSFORM_FUNCTION_ROTATE_Y
        | TRANSFORM_FUNCTION_ROTATE_Z
        | TRANSFORM_FUNCTION_SKEW
        | TRANSFORM_FUNCTION_SKEW_X
        | TRANSFORM_FUNCTION_SKEW_Y
        | TRANSFORM_FUNCTION_TRANSLATE
        | TRANSFORM_FUNCTION_TRANSLATE_3D
        | TRANSFORM_FUNCTION_TRANSLATE_X
        | TRANSFORM_FUNCTION_TRANSLATE_Y
        | TRANSFORM_FUNCTION_TRANSLATE_Z => underlying_arguments
            .iter()
            .zip(animated_arguments.iter())
            .map(|(underlying, animated)| {
                composite_scalar_value(underlying.data(), animated.data(), FfiCompositeOperation::Add).into_value()
            })
            .collect::<Option<Vec<_>>>()?,
        _ => return None,
    };
    Some(transformation(transform_function, arguments))
}

// https://drafts.csswg.org/css-transforms-2/#combining-transform-lists
// Returns None where the lists do not combine and the animated value replaces the underlying one.
fn composite_transform_list(
    context: &FfiAnimationContext,
    underlying: &StyleValueData,
    animated: &StyleValueData,
    operation: FfiCompositeOperation,
) -> Option<StyleValueData> {
    if matches!(operation, FfiCompositeOperation::Replace) {
        return None;
    }
    let (underlying_values, underlying_separator, underlying_collapsible) = transform_list_values(underlying)?;
    let (animated_values, animated_separator, animated_collapsible) = transform_list_values(animated)?;
    let (separator, collapsible) = if underlying_values.is_empty() {
        (animated_separator, animated_collapsible)
    } else {
        (underlying_separator, underlying_collapsible)
    };

    match operation {
        FfiCompositeOperation::Replace => unreachable!(),
        FfiCompositeOperation::Add => {
            // Addition of two transform lists Va and Vb is defined as list concatenation such that Vresult is equal to
            // Vb appended to Va.
            let values = underlying_values
                .iter()
                .chain(animated_values)
                .map(RetainedStyleValueData::clone_retained)
                .collect();
            Some(transform_list_from_values(values, separator, collapsible))
        }
        FfiCompositeOperation::Accumulate => {
            // Accumulation of two transform lists Va and Vb follows the same steps as interpolation with regards to
            // matching transform functions including padding lists with identity transform functions, converting
            // none to an identity transform function, and converting both arguments to matrices as necessary (see
            // CSS Transforms 1 § 9 Interpolation of Transforms).
            let (underlying_values, animated_values) = padded_transform_lists(underlying_values, animated_values)?;
            let mut values = Vec::with_capacity(underlying_values.len());
            for (index, (underlying_value, animated_value)) in
                underlying_values.iter().zip(animated_values.iter()).enumerate()
            {
                let StyleValueData::Transformation(transformation_payload) = underlying_value.data() else {
                    return None;
                };
                let TransformationPayload { property, .. } = &**transformation_payload;
                if let Some(value) = accumulate_transform_functions(
                    Some(context),
                    *property,
                    underlying_value.data(),
                    animated_value.data(),
                ) {
                    values.push(value);
                    continue;
                }
                let is_matrix_pair = matches!(
                    (underlying_value.data(), animated_value.data()),
                    (
                        StyleValueData::Transformation(underlying_function),
                        StyleValueData::Transformation(animated_function),
                    ) if underlying_function.transform_function == animated_function.transform_function
                        && matches!(underlying_function.transform_function, TRANSFORM_FUNCTION_MATRIX | TRANSFORM_FUNCTION_MATRIX_3D)
                );
                let end = if is_matrix_pair {
                    index + 1
                } else {
                    underlying_values.len()
                };
                let underlying_matrix = post_multiply_transformations(Some(context), &underlying_values[index..end])?;
                let animated_matrix = post_multiply_transformations(Some(context), &animated_values[index..end])?;
                // NB: Accumulating a non-invertible matrix falls back to replacing the underlying value.
                let matrix = accumulate_matrices(underlying_matrix, animated_matrix)?;
                values.push(RetainedStyleValueData::from_arc(StyleValueArc::new(
                    matrix_transformation(*property, matrix),
                )));
                if !is_matrix_pair {
                    break;
                }
            }
            Some(transform_list_from_values(values, separator, collapsible))
        }
    }
}

fn retained_legacy_color(red: u8, green: u8, blue: u8, alpha: u8) -> RetainedStyleValueData {
    RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::ColorFunction(StyleValueBox::new(
        ColorFunctionPayload {
            color_base: ColorBase {
                has_color_type: true,
                color_type: COLOR_TYPE_RGB,
                color_syntax: COLOR_SYNTAX_LEGACY,
            },
            channel_0: retained_number(red as f64),
            channel_1: retained_number(green as f64),
            channel_2: retained_number(blue as f64),
            alpha: retained_number(alpha as f64 / 255.0),
            has_name: false,
            name: empty_retained_fly_string(),
            origin_color: empty_retained_style_value(),
        },
    ))))
}

fn retained_transparent_legacy_color() -> RetainedStyleValueData {
    retained_legacy_color(0, 0, 0, 0)
}

fn resolve_animation_length(context: Option<&FfiAnimationContext>, value: &StyleValueData) -> Option<f64> {
    match value {
        StyleValueData::Length { value, unit } => crate::css::style_compute::absolute_length_to_px(*value, *unit),
        StyleValueData::Calculated { .. } => crate::css::calc::resolve_calculated_length_with_context(
            value,
            context?.length_resolution_context.as_ref()?,
        ),
        _ => None,
    }
}

fn interpolate_animation_length(
    context: Option<&FfiAnimationContext>,
    from: &StyleValueData,
    to: &StyleValueData,
    delta: f64,
    range: Option<(f64, f64)>,
) -> Option<RetainedStyleValueData> {
    Some(retained_length(
        interpolate_f64(
            resolve_animation_length(context, from)?,
            resolve_animation_length(context, to)?,
            delta,
            range,
        ),
        crate::css::style_compute::px_length_unit(),
    ))
}

fn resolve_animation_angle(context: Option<&FfiAnimationContext>, value: &StyleValueData) -> Option<f64> {
    match value {
        StyleValueData::Angle { value, unit } => angle_to_degrees(*value, *unit),
        StyleValueData::Calculated { .. } => context
            .and_then(|context| context.length_resolution_context)
            .and_then(|context| crate::css::calc::resolve_calculated_angle_with_context(value, &context))
            .or_else(|| crate::css::calc::resolve_calculated_angle_without_context(value)),
        _ => None,
    }
}

fn resolve_animation_number(context: Option<&FfiAnimationContext>, value: &StyleValueData) -> Option<f64> {
    match value {
        StyleValueData::Number { value } => Some(*value),
        StyleValueData::Calculated { .. } => context
            .and_then(|context| context.length_resolution_context)
            .and_then(|context| crate::css::calc::resolve_calculated_number_with_context(value, &context))
            .or_else(|| crate::css::calc::resolve_calculated_number_without_context(value)),
        _ => None,
    }
}

fn resolve_animation_color(
    context: Option<&FfiAnimationContext>,
    color: &RetainedStyleValueData,
) -> Option<RetainedStyleValueData> {
    let use_current_color = match color.optional_data() {
        None => true,
        Some(StyleValueData::Keyword { keyword }) => *keyword == crate::css::style_compute::current_color_keyword(),
        Some(_) => false,
    };
    if !use_current_color {
        return Some(color.clone_retained());
    }
    let current_color = context?.current_color?;
    current_color.optional_data()?;
    Some(current_color.clone())
}

enum RootAnimationColor<'a> {
    Borrowed(&'a StyleValueData),
    Owned(StyleValueData),
}

impl RootAnimationColor<'_> {
    fn data(&self) -> &StyleValueData {
        match self {
            Self::Borrowed(value) => value,
            Self::Owned(value) => value,
        }
    }
}

fn resolve_root_animation_color<'a>(
    context: Option<&'a FfiAnimationContext>,
    color: &'a StyleValueData,
) -> Option<RootAnimationColor<'a>> {
    match color {
        StyleValueData::ColorFunction { .. } => Some(RootAnimationColor::Borrowed(color)),
        StyleValueData::Keyword { keyword } if *keyword == crate::css::style_compute::current_color_keyword() => {
            let current_color = context?.current_color?.optional_data()?;
            let Some((components, missing)) = legacy_srgb_components(current_color) else {
                // A current color outside the legacy sRGB syntaxes, such as color(display-p3 ...), interpolates as is.
                return matches!(current_color, StyleValueData::ColorFunction { .. })
                    .then_some(RootAnimationColor::Borrowed(current_color));
            };
            if missing.iter().any(|component| *component) {
                return None;
            }
            let to_byte = |value: f32| (value * 255.0).round().clamp(0.0, 255.0) as u8;
            let alpha = to_byte(components[3]);
            Some(RootAnimationColor::Owned(StyleValueData::ColorFunction(
                StyleValueBox::new(ColorFunctionPayload {
                    color_base: ColorBase {
                        has_color_type: true,
                        color_type: COLOR_TYPE_RGB,
                        color_syntax: COLOR_SYNTAX_LEGACY,
                    },
                    channel_0: retained_number(to_byte(components[0]) as f64),
                    channel_1: retained_number(to_byte(components[1]) as f64),
                    channel_2: retained_number(to_byte(components[2]) as f64),
                    alpha: retained_number(alpha as f64 / 255.0),
                    has_name: false,
                    name: empty_retained_fly_string(),
                    origin_color: empty_retained_style_value(),
                }),
            )))
        }
        _ => None,
    }
}

fn blank_shadow(other: &StyleValueData) -> Option<RetainedStyleValueData> {
    let StyleValueData::Shadow(shadow_payload) = other else {
        return None;
    };
    let ShadowPayload {
        shadow_type, placement, ..
    } = &**shadow_payload;
    let value = RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Shadow(StyleValueBox::new(
        ShadowPayload {
            shadow_type: *shadow_type,
            color: retained_transparent_legacy_color(),
            offset_x: retained_zero_px(),
            offset_y: retained_zero_px(),
            blur_radius: retained_zero_px(),
            spread_distance: retained_zero_px(),
            placement: *placement,
        },
    ))));
    Some(value)
}

fn interpolate_shadow(
    context: Option<&FfiAnimationContext>,
    property_id: u16,
    from: &StyleValueData,
    to: &StyleValueData,
    delta: f64,
) -> Option<StyleValueData> {
    let (StyleValueData::Shadow(shadow_payload_1), StyleValueData::Shadow(shadow_payload_2)) = (from, to) else {
        return None;
    };
    let ShadowPayload {
        shadow_type: from_shadow_type,
        color: from_color,
        offset_x: from_offset_x,
        offset_y: from_offset_y,
        blur_radius: from_blur_radius,
        spread_distance: from_spread_distance,
        placement: from_placement,
    } = &**shadow_payload_1;
    let ShadowPayload {
        shadow_type: to_shadow_type,
        color: to_color,
        offset_x: to_offset_x,
        offset_y: to_offset_y,
        blur_radius: to_blur_radius,
        spread_distance: to_spread_distance,
        placement: to_placement,
    } = &**shadow_payload_2;
    // https://drafts.csswg.org/web-animations-1/#animating-shadow-lists
    // However, if both input shadows are inset or both input shadows are not inset, then the interpolated shadow must
    // match the input shadows in that regard. If any pair of input shadows has one inset and the other not inset, the
    // entire shadow-list uses discrete animation.
    if from_shadow_type != to_shadow_type || from_placement != to_placement {
        return None;
    }

    let from_blur_default = retained_zero_px();
    let to_blur_default = retained_zero_px();
    let from_spread_default = retained_zero_px();
    let to_spread_default = retained_zero_px();
    let from_blur_radius = if from_blur_radius.optional_data().is_some() {
        from_blur_radius
    } else {
        &from_blur_default
    };
    let to_blur_radius = if to_blur_radius.optional_data().is_some() {
        to_blur_radius
    } else {
        &to_blur_default
    };
    let from_spread_distance = if from_spread_distance.optional_data().is_some() {
        from_spread_distance
    } else {
        &from_spread_default
    };
    let to_spread_distance = if to_spread_distance.optional_data().is_some() {
        to_spread_distance
    } else {
        &to_spread_default
    };
    let from_color = resolve_animation_color(context, from_color)?;
    let to_color = resolve_animation_color(context, to_color)?;

    let interpolate = |from: &RetainedStyleValueData, to: &RetainedStyleValueData, ranges: &[NumericRangeOverride]| {
        interpolate_scalar_value(property_id, from.data(), to.data(), delta, ranges).into_value()
    };
    let color = interpolate(&from_color, &to_color, &[])?;
    let offset_x = interpolate_animation_length(context, from_offset_x.data(), to_offset_x.data(), delta, None)
        .or_else(|| interpolate(from_offset_x, to_offset_x, &[]))?;
    let offset_y = interpolate_animation_length(context, from_offset_y.data(), to_offset_y.data(), delta, None)
        .or_else(|| interpolate(from_offset_y, to_offset_y, &[]))?;
    let blur_radius = interpolate_animation_length(
        context,
        from_blur_radius.data(),
        to_blur_radius.data(),
        delta,
        Some((0.0, f64::INFINITY)),
    )
    .or_else(|| interpolate(from_blur_radius, to_blur_radius, NONNEGATIVE_LENGTH_RANGE))?;
    let spread_distance = interpolate_animation_length(
        context,
        from_spread_distance.data(),
        to_spread_distance.data(),
        delta,
        None,
    )
    .or_else(|| interpolate(from_spread_distance, to_spread_distance, &[]))?;

    Some(StyleValueData::Shadow(StyleValueBox::new(ShadowPayload {
        shadow_type: *from_shadow_type,
        color,
        offset_x,
        offset_y,
        blur_radius,
        spread_distance,
        placement: *from_placement,
    })))
}

fn shadow_list_entries(value: &StyleValueData) -> Option<(Vec<RetainedStyleValueData>, u8, bool)> {
    // https://drafts.csswg.org/web-animations-1/#animating-shadow-lists
    // Each shadow in the list (treating none as a 0-length list) is interpolated component-wise as with by computed
    // value behavior.
    match value {
        StyleValueData::Keyword { keyword } if *keyword == crate::css::style_compute::none_keyword() => {
            Some((Vec::new(), 0, false))
        }
        StyleValueData::ValueList {
            values,
            separator,
            collapsible,
        } => Some((
            values
                .as_slice()
                .iter()
                .map(RetainedStyleValueData::clone_retained)
                .collect(),
            *separator,
            *collapsible,
        )),
        _ => None,
    }
}

fn pad_shadow_lists(first: &mut Vec<RetainedStyleValueData>, second: &mut Vec<RetainedStyleValueData>) -> bool {
    // https://drafts.csswg.org/web-animations-1/#animating-shadow-lists
    // If the lists of shadows have different lengths, then the shorter list is padded at the end with shadows whose
    // color is transparent, whose lengths are all 0, and whose inset (or not) matches the longer list.
    while first.len() < second.len() {
        let Some(shadow) = blank_shadow(second[first.len()].data()) else {
            return false;
        };
        first.push(shadow);
    }
    while second.len() < first.len() {
        let Some(shadow) = blank_shadow(first[second.len()].data()) else {
            return false;
        };
        second.push(shadow);
    }
    true
}

fn accumulate_shadow(
    context: &FfiAnimationContext,
    underlying: &StyleValueData,
    animated: &StyleValueData,
) -> Option<StyleValueData> {
    let (StyleValueData::Shadow(shadow_payload_1), StyleValueData::Shadow(shadow_payload_2)) = (underlying, animated)
    else {
        return None;
    };
    let ShadowPayload {
        shadow_type: underlying_shadow_type,
        color: underlying_color,
        offset_x: underlying_offset_x,
        offset_y: underlying_offset_y,
        blur_radius: underlying_blur_radius,
        spread_distance: underlying_spread_distance,
        placement: underlying_placement,
    } = &**shadow_payload_1;
    let ShadowPayload {
        shadow_type: animated_shadow_type,
        color: animated_color,
        offset_x: animated_offset_x,
        offset_y: animated_offset_y,
        blur_radius: animated_blur_radius,
        spread_distance: animated_spread_distance,
        placement: animated_placement,
    } = &**shadow_payload_2;
    if underlying_shadow_type != animated_shadow_type || underlying_placement != animated_placement {
        return None;
    }

    let resolve_length = |value: &RetainedStyleValueData| match value.optional_data() {
        Some(value) => resolve_animation_length(Some(context), value),
        None => Some(0.0),
    };
    let add_lengths = |underlying: &RetainedStyleValueData, animated: &RetainedStyleValueData| {
        Some(retained_length(
            resolve_length(underlying)? + resolve_length(animated)?,
            crate::css::style_compute::px_length_unit(),
        ))
    };
    let underlying_color = resolve_animation_color(Some(context), underlying_color)?;
    let animated_color = resolve_animation_color(Some(context), animated_color)?;
    let color = composite_scalar_value(
        underlying_color.data(),
        animated_color.data(),
        FfiCompositeOperation::Accumulate,
    )
    .into_value()?;

    Some(StyleValueData::Shadow(StyleValueBox::new(ShadowPayload {
        shadow_type: *underlying_shadow_type,
        color,
        offset_x: add_lengths(underlying_offset_x, animated_offset_x)?,
        offset_y: add_lengths(underlying_offset_y, animated_offset_y)?,
        blur_radius: add_lengths(underlying_blur_radius, animated_blur_radius)?,
        spread_distance: if underlying_spread_distance.optional_data().is_some()
            || animated_spread_distance.optional_data().is_some()
        {
            add_lengths(underlying_spread_distance, animated_spread_distance)?
        } else {
            empty_retained_style_value()
        },
        placement: *underlying_placement,
    })))
}

fn composite_shadow_list(
    context: &FfiAnimationContext,
    underlying: &StyleValueData,
    animated: &StyleValueData,
    operation: FfiCompositeOperation,
) -> AnimationValueResult {
    let (
        Some((mut underlying_shadows, underlying_separator, underlying_collapsible)),
        Some((mut animated_shadows, animated_separator, animated_collapsible)),
    ) = (shadow_list_entries(underlying), shadow_list_entries(animated))
    else {
        return handled_without_value();
    };
    let (separator, collapsible) = if underlying_shadows.is_empty() {
        (animated_separator, animated_collapsible)
    } else {
        (underlying_separator, underlying_collapsible)
    };

    let shadows = match operation {
        FfiCompositeOperation::Replace => return handled_without_value(),
        FfiCompositeOperation::Add => {
            // https://drafts.csswg.org/web-animations-1/#animating-shadow-lists
            // Addition of two shadow lists Va and Vb is defined as list concatenation such that Vresult is equal to Va
            // extended with Vb.
            underlying_shadows.extend(animated_shadows);
            underlying_shadows
        }
        FfiCompositeOperation::Accumulate => {
            // https://drafts.csswg.org/web-animations-1/#animating-shadow-lists
            // Accumulation of shadow lists follows the matching rules for interpolation above, performing addition on
            // each component according to its type, or falling back to discrete animation if the inset values do not
            // match.
            if !pad_shadow_lists(&mut underlying_shadows, &mut animated_shadows) {
                return handled_without_value();
            }
            let mut shadows = Vec::with_capacity(underlying_shadows.len());
            for (underlying_shadow, animated_shadow) in underlying_shadows.iter().zip(&animated_shadows) {
                let Some(shadow) = accumulate_shadow(context, underlying_shadow.data(), animated_shadow.data()) else {
                    return handled_without_value();
                };
                shadows.push(RetainedStyleValueData::from_arc(StyleValueArc::new(shadow)));
            }
            shadows
        }
    };
    if shadows.is_empty() {
        return handled_retained_value(retained_none_keyword());
    }
    owned(StyleValueData::ValueList {
        values: RetainedStyleValueDataList::from_retained_values(shadows),
        separator,
        collapsible,
    })
}

fn interpolate_shadow_list(
    context: Option<&FfiAnimationContext>,
    property_id: u16,
    from: &StyleValueData,
    to: &StyleValueData,
    delta: f64,
) -> AnimationValueResult {
    // https://drafts.csswg.org/css-backgrounds/#box-shadow
    // Animation type: by computed value, treating none as a zero-item list and appending blank shadows
    //                 (transparent 0 0 0 0) with a corresponding inset keyword as needed to match the longer list if
    //                 the shorter list is otherwise compatible with the longer one
    let Some((mut from_shadows, from_separator, from_collapsible)) = shadow_list_entries(from) else {
        return not_handled();
    };
    let Some((mut to_shadows, to_separator, to_collapsible)) = shadow_list_entries(to) else {
        return not_handled();
    };
    let from_was_empty = from_shadows.is_empty();

    if !pad_shadow_lists(&mut from_shadows, &mut to_shadows) {
        return not_handled();
    }

    let mut shadows = Vec::with_capacity(from_shadows.len());
    for (from_shadow, to_shadow) in from_shadows.iter().zip(&to_shadows) {
        let Some(shadow) = interpolate_shadow(context, property_id, from_shadow.data(), to_shadow.data(), delta) else {
            return discrete_value(context, from, to, delta);
        };
        let shadow = RetainedStyleValueData::from_arc(StyleValueArc::new(shadow));
        shadows.push(shadow);
    }

    let use_to_metadata = from_was_empty && !to_shadows.is_empty();
    owned(StyleValueData::ValueList {
        values: RetainedStyleValueDataList::from_retained_values(shadows),
        separator: if use_to_metadata { to_separator } else { from_separator },
        collapsible: if use_to_metadata {
            to_collapsible
        } else {
            from_collapsible
        },
    })
}

fn retained_filter(kind: u8, color_operation: u8, value: RetainedStyleValueData) -> RetainedStyleValueData {
    RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Filter {
        kind,
        color_operation,
        value,
    }))
}

fn initial_filter_value(
    value: &StyleValueData,
    use_transparent_drop_shadow_color: bool,
) -> Option<RetainedStyleValueData> {
    let StyleValueData::Filter {
        kind,
        color_operation,
        value,
    } = value
    else {
        return None;
    };
    let initial = match *kind {
        FILTER_KIND_BLUR => retained_zero_px(),
        FILTER_KIND_DROP_SHADOW => {
            let StyleValueData::Shadow(shadow_payload) = value.data() else {
                return None;
            };
            let ShadowPayload {
                shadow_type, placement, ..
            } = &**shadow_payload;
            RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Shadow(StyleValueBox::new(
                ShadowPayload {
                    shadow_type: *shadow_type,
                    color: if use_transparent_drop_shadow_color {
                        retained_transparent_legacy_color()
                    } else {
                        empty_retained_style_value()
                    },
                    offset_x: retained_zero_px(),
                    offset_y: retained_zero_px(),
                    blur_radius: retained_zero_px(),
                    spread_distance: empty_retained_style_value(),
                    placement: *placement,
                },
            ))))
        }
        FILTER_KIND_HUE_ROTATE => {
            RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Angle { value: 0.0, unit: 0 }))
        }
        FILTER_KIND_COLOR => retained_number(if matches!(*color_operation, 2 | 3 | 6) {
            0.0
        } else {
            1.0
        }),
        _ => return None,
    };
    Some(retained_filter(*kind, *color_operation, initial))
}

// https://drafts.fxtf.org/filter-effects/#interpolation-of-filter-functions
fn interpolate_filter_function(
    context: Option<&FfiAnimationContext>,
    property_id: u16,
    from: &StyleValueData,
    to: &StyleValueData,
    delta: f64,
) -> Option<RetainedStyleValueData> {
    let (
        StyleValueData::Filter {
            kind: from_kind,
            color_operation: from_color_operation,
            value: from_value,
        },
        StyleValueData::Filter {
            kind: to_kind,
            color_operation: to_color_operation,
            value: to_value,
        },
    ) = (from, to)
    else {
        return None;
    };
    if from_kind != to_kind {
        return None;
    }

    let value = match *from_kind {
        FILTER_KIND_BLUR => interpolate_animation_length(
            context,
            from_value.data(),
            to_value.data(),
            delta,
            Some((0.0, f32::MAX as f64)),
        )
        .or_else(|| {
            interpolate_scalar_value(
                property_id,
                from_value.data(),
                to_value.data(),
                delta,
                NONNEGATIVE_LENGTH_RANGE,
            )
            .into_value()
        })?,
        FILTER_KIND_DROP_SHADOW => {
            let mut shadow = interpolate_shadow(context, property_id, from_value.data(), to_value.data(), delta)?;
            let (
                StyleValueData::Shadow(shadow_payload_1),
                StyleValueData::Shadow(shadow_payload_2),
                StyleValueData::Shadow(shadow_payload_3),
            ) = (from_value.data(), to_value.data(), &mut shadow)
            else {
                return None;
            };
            let ShadowPayload {
                blur_radius: from_blur_radius,
                ..
            } = &**shadow_payload_1;
            let ShadowPayload {
                blur_radius: to_blur_radius,
                ..
            } = &**shadow_payload_2;
            let ShadowPayload {
                blur_radius,
                spread_distance,
                ..
            } = &mut **shadow_payload_3;

            let selected_blur_radius = if delta >= 0.5 { to_blur_radius } else { from_blur_radius };
            if selected_blur_radius.optional_data().is_none() {
                *blur_radius = empty_retained_style_value();
            }
            *spread_distance = empty_retained_style_value();
            RetainedStyleValueData::from_arc(StyleValueArc::new(shadow))
        }
        FILTER_KIND_HUE_ROTATE => {
            let from = resolve_animation_angle(context, from_value.data())?;
            let to = resolve_animation_angle(context, to_value.data())?;
            RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Angle {
                value: interpolate_f64(from, to, delta, None),
                unit: 0,
            }))
        }
        FILTER_KIND_COLOR if from_color_operation == to_color_operation => {
            let ranges = if matches!(*from_color_operation, 2 | 3 | 4 | 6) {
                &[NumericRangeOverride {
                    value_type: VALUE_TYPE_NUMBER,
                    min: 0.0,
                    max: 1.0,
                }][..]
            } else {
                &[NumericRangeOverride {
                    value_type: VALUE_TYPE_NUMBER,
                    min: 0.0,
                    max: f32::MAX as f64,
                }][..]
            };
            interpolate_scalar_value(property_id, from_value.data(), to_value.data(), delta, ranges).into_value()?
        }
        _ => return None,
    };
    Some(retained_filter(*from_kind, *from_color_operation, value))
}

fn accumulate_filter_function(
    context: &FfiAnimationContext,
    underlying: &StyleValueData,
    animated: &StyleValueData,
) -> Option<RetainedStyleValueData> {
    let (
        StyleValueData::Filter {
            kind: underlying_kind,
            color_operation: underlying_color_operation,
            value: underlying_value,
        },
        StyleValueData::Filter {
            kind: animated_kind,
            color_operation: animated_color_operation,
            value: animated_value,
        },
    ) = (underlying, animated)
    else {
        return None;
    };
    if underlying_kind != animated_kind {
        return None;
    }

    let value = match *underlying_kind {
        FILTER_KIND_BLUR => retained_length(
            resolve_animation_length(Some(context), underlying_value.data())?
                + resolve_animation_length(Some(context), animated_value.data())?,
            crate::css::style_compute::px_length_unit(),
        ),
        FILTER_KIND_HUE_ROTATE => RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Angle {
            value: resolve_animation_angle(Some(context), underlying_value.data())?
                + resolve_animation_angle(Some(context), animated_value.data())?,
            unit: 0,
        })),
        FILTER_KIND_COLOR if underlying_color_operation == animated_color_operation => {
            let underlying = resolve_animation_number(Some(context), underlying_value.data())?;
            let animated = resolve_animation_number(Some(context), animated_value.data())?;
            retained_number(if matches!(*underlying_color_operation, 0 | 1 | 4 | 5) {
                underlying + animated - 1.0
            } else {
                underlying + animated
            })
        }
        FILTER_KIND_DROP_SHADOW => {
            let (StyleValueData::Shadow(shadow_payload), StyleValueData::Shadow(animated_shadow)) =
                (underlying_value.data(), animated_value.data())
            else {
                return None;
            };
            let ShadowPayload {
                color: animated_color,
                offset_x: animated_offset_x,
                offset_y: animated_offset_y,
                blur_radius: animated_blur_radius,
                ..
            } = &**animated_shadow;

            let ShadowPayload {
                shadow_type,
                color: underlying_color,
                offset_x: underlying_offset_x,
                offset_y: underlying_offset_y,
                blur_radius: underlying_blur_radius,
                placement,
                ..
            } = &**shadow_payload;
            let add_lengths = |underlying: &RetainedStyleValueData, animated: &RetainedStyleValueData| {
                Some(retained_length(
                    resolve_animation_length(Some(context), underlying.data())?
                        + resolve_animation_length(Some(context), animated.data())?,
                    crate::css::style_compute::px_length_unit(),
                ))
            };
            let offset_x = add_lengths(underlying_offset_x, animated_offset_x)?;
            let offset_y = add_lengths(underlying_offset_y, animated_offset_y)?;
            let blur_radius =
                if underlying_blur_radius.optional_data().is_some() || animated_blur_radius.optional_data().is_some() {
                    let underlying = match underlying_blur_radius.optional_data() {
                        Some(value) => resolve_animation_length(Some(context), value)?,
                        None => 0.0,
                    };
                    let animated = match animated_blur_radius.optional_data() {
                        Some(value) => resolve_animation_length(Some(context), value)?,
                        None => 0.0,
                    };
                    retained_length(underlying + animated, crate::css::style_compute::px_length_unit())
                } else {
                    empty_retained_style_value()
                };
            let color_bytes = |color: &RetainedStyleValueData| {
                let color = resolve_animation_color(Some(context), color)?;
                let (components, _) = legacy_srgb_components(color.data())?;
                let byte = |value: f32| (value * 255.0).round().clamp(0.0, 255.0) as u8;
                Some([
                    byte(components[0]),
                    byte(components[1]),
                    byte(components[2]),
                    byte(components[3]),
                ])
            };
            let underlying_color = color_bytes(underlying_color)?;
            let animated_color = color_bytes(animated_color)?;
            let add_color_component =
                |underlying: u8, animated: u8| u16::from(underlying).saturating_add(u16::from(animated)).min(255) as u8;
            let color = retained_legacy_color(
                add_color_component(underlying_color[0], animated_color[0]),
                add_color_component(underlying_color[1], animated_color[1]),
                add_color_component(underlying_color[2], animated_color[2]),
                add_color_component(underlying_color[3], animated_color[3]),
            );
            RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Shadow(StyleValueBox::new(
                ShadowPayload {
                    shadow_type: *shadow_type,
                    color,
                    offset_x,
                    offset_y,
                    blur_radius,
                    spread_distance: empty_retained_style_value(),
                    placement: *placement,
                },
            ))))
        }
        _ => return None,
    };
    Some(retained_filter(*underlying_kind, *underlying_color_operation, value))
}

fn composite_filter_list(
    context: &FfiAnimationContext,
    underlying: &StyleValueData,
    animated: &StyleValueData,
    operation: FfiCompositeOperation,
) -> AnimationValueResult {
    if matches!(operation, FfiCompositeOperation::Replace) {
        return handled_without_value();
    }
    let list = |value: &StyleValueData| -> Option<(Vec<RetainedStyleValueData>, u8, bool)> {
        match value {
            StyleValueData::Keyword { keyword } if *keyword == crate::css::style_compute::none_keyword() => {
                Some((Vec::new(), 0, false))
            }
            StyleValueData::ValueList {
                values,
                separator,
                collapsible,
            } => Some((
                values
                    .as_slice()
                    .iter()
                    .map(RetainedStyleValueData::clone_retained)
                    .collect(),
                *separator,
                *collapsible,
            )),
            _ => None,
        }
    };
    let Some((mut underlying_filters, underlying_separator, underlying_collapsible)) = list(underlying) else {
        return handled_without_value();
    };
    let Some((mut animated_filters, animated_separator, animated_collapsible)) = list(animated) else {
        return handled_without_value();
    };
    let underlying_was_empty = underlying_filters.is_empty();

    // https://drafts.fxtf.org/filter-effects/#addition
    // Given two filter values representing an base value (base filter list) and a value to add (added filter list),
    // returns the concatenation of the the two lists: ‘base filter list added filter list’.
    if matches!(operation, FfiCompositeOperation::Add) {
        if underlying_filters.is_empty() && animated_filters.is_empty() {
            return handled_without_value();
        }
        let use_animated_metadata = underlying_was_empty;
        underlying_filters.append(&mut animated_filters);
        return owned(StyleValueData::ValueList {
            values: RetainedStyleValueDataList::from_retained_values(underlying_filters),
            separator: if use_animated_metadata {
                animated_separator
            } else {
                underlying_separator
            },
            collapsible: if use_animated_metadata {
                animated_collapsible
            } else {
                underlying_collapsible
            },
        });
    }

    // https://drafts.fxtf.org/filter-effects/#accumulation
    // Accumulation of <filter-value-list>s follows the same matching and extending rules as interpolation, falling
    // back to replace behavior if the lists do not match. However instead of interpolating the matching
    // <filter-function> pairs, their arguments are arithmetically added together - except in the case of
    // <filter-function>s whose initial value for interpolation is 1, which combine using one-based addition:
    // Vresult = Va + Vb - 1
    if !underlying_filters
        .iter()
        .chain(&animated_filters)
        .all(|value| matches!(value.data(), StyleValueData::Filter { .. }))
    {
        return handled_without_value();
    }
    while underlying_filters.len() < animated_filters.len() {
        let Some(value) = initial_filter_value(animated_filters[underlying_filters.len()].data(), false) else {
            return handled_without_value();
        };
        underlying_filters.push(value);
    }
    while animated_filters.len() < underlying_filters.len() {
        let Some(value) = initial_filter_value(underlying_filters[animated_filters.len()].data(), false) else {
            return handled_without_value();
        };
        animated_filters.push(value);
    }
    if underlying_filters.is_empty() {
        return handled_without_value();
    }

    let mut filters = Vec::with_capacity(underlying_filters.len());
    for (underlying, animated) in underlying_filters.iter().zip(&animated_filters) {
        let Some(filter) = accumulate_filter_function(context, underlying.data(), animated.data()) else {
            return handled_without_value();
        };
        filters.push(filter);
    }
    owned(StyleValueData::ValueList {
        values: RetainedStyleValueDataList::from_retained_values(filters),
        separator: if underlying_was_empty {
            animated_separator
        } else {
            underlying_separator
        },
        collapsible: if underlying_was_empty {
            animated_collapsible
        } else {
            underlying_collapsible
        },
    })
}

fn interpolate_filter_list(
    context: Option<&FfiAnimationContext>,
    property_id: u16,
    from: &StyleValueData,
    to: &StyleValueData,
    delta: f64,
) -> AnimationValueResult {
    let list = |value: &StyleValueData| -> Option<(Vec<RetainedStyleValueData>, u8, bool)> {
        match value {
            StyleValueData::Keyword { keyword } if *keyword == crate::css::style_compute::none_keyword() => {
                Some((Vec::new(), 0, false))
            }
            StyleValueData::ValueList {
                values,
                separator,
                collapsible,
            } if values
                .as_slice()
                .iter()
                .all(|value| matches!(value.data(), StyleValueData::Filter { .. })) =>
            {
                Some((
                    values
                        .as_slice()
                        .iter()
                        .map(RetainedStyleValueData::clone_retained)
                        .collect(),
                    *separator,
                    *collapsible,
                ))
            }
            _ => None,
        }
    };
    let Some((mut from_filters, from_separator, from_collapsible)) = list(from) else {
        return discrete_value(context, from, to, delta);
    };
    let Some((mut to_filters, to_separator, to_collapsible)) = list(to) else {
        return discrete_value(context, from, to, delta);
    };
    if from_filters.is_empty() && to_filters.is_empty() {
        return discrete_value(context, from, to, delta);
    }
    let from_was_empty = from_filters.is_empty();

    // https://drafts.fxtf.org/filter-effects/#interpolation-of-filters
    // If both filters have a <filter-value-list> of same length without <url> and for each <filter-function> for which there is a corresponding item in each list
    // Interpolate each <filter-function> pair following the rules in section Interpolation of Filter Functions.

    // If both filters have a <filter-value-list> of different length without <url> and for each <filter-function> for which there is a corresponding item in each list

    // 1. Append the missing equivalent <filter-function>s from the longer list to the end of the shorter list. The new added <filter-function>s must be initialized to their initial values for interpolation.
    while from_filters.len() < to_filters.len() {
        let Some(value) = initial_filter_value(to_filters[from_filters.len()].data(), true) else {
            return discrete_value(context, from, to, delta);
        };
        from_filters.push(value);
    }
    while to_filters.len() < from_filters.len() {
        let Some(value) = initial_filter_value(from_filters[to_filters.len()].data(), true) else {
            return discrete_value(context, from, to, delta);
        };
        to_filters.push(value);
    }

    // If one filter is none and the other is a <filter-value-list> without <url>
    //
    // 1. Replace none with the corresponding <filter-value-list> of the other filter. The new <filter-function>s must be initialized to their initial values for interpolation.

    // 2. Interpolate each <filter-function> pair following the rules in section Interpolation of Filter Functions.
    let mut filters = Vec::with_capacity(from_filters.len());
    for (from_filter, to_filter) in from_filters.iter().zip(&to_filters) {
        let Some(filter) =
            interpolate_filter_function(context, property_id, from_filter.data(), to_filter.data(), delta)
        else {
            return discrete_value(context, from, to, delta);
        };
        filters.push(filter);
    }

    let use_to_metadata = from_was_empty && !to_filters.is_empty();
    owned(StyleValueData::ValueList {
        values: RetainedStyleValueDataList::from_retained_values(filters),
        separator: if use_to_metadata { to_separator } else { from_separator },
        collapsible: if use_to_metadata {
            to_collapsible
        } else {
            from_collapsible
        },
    })
}

fn is_four_sided_property(property_id: u16) -> bool {
    matches!(
        property_id,
        crate::css::property_metadata::property_id::BORDER_IMAGE_OUTSET
            | crate::css::property_metadata::property_id::BORDER_IMAGE_WIDTH
            | crate::css::property_metadata::property_id::MASK_BORDER_OUTSET
            | crate::css::property_metadata::property_id::MASK_BORDER_WIDTH
    )
}

/// The top, right, bottom and left components of a value given as one to four sides.
fn expand_four_sides(value: &StyleValueData) -> Option<[RetainedStyleValueData; 4]> {
    // https://drafts.csswg.org/css-backgrounds/#border-image-outset
    // Computed value: four values, each a number or absolute length
    // https://drafts.csswg.org/css-backgrounds/#border-image-width
    // Computed value: four values, each either a number, the keyword auto, or a computed <length-percentage> value
    let sides = match value {
        StyleValueData::ValueList {
            values, separator: 0, ..
        } => values.as_slice(),
        StyleValueData::ValueList { .. } => return None,
        _ => {
            let side = RetainedStyleValueData::from_arc(StyleValueArc::new(value.clone()));
            return Some([side.clone(), side.clone(), side.clone(), side]);
        }
    };
    // https://drafts.csswg.org/css-backgrounds/#border-image-outset
    // If there is only one component value, it applies to all sides. If there are two values, the top and bottom are
    // set to the first value and the right and left are set to the second. If there are three values, the top is set
    // to the first value, the left and right are set to the second, and the bottom is set to the third. If there are
    // four values they apply to the top, right, bottom, and left, respectively.
    let (top, right, bottom, left) = match sides {
        [all] => (all, all, all, all),
        [vertical, horizontal] => (vertical, horizontal, vertical, horizontal),
        [top, horizontal, bottom] => (top, horizontal, bottom, horizontal),
        [top, right, bottom, left] => (top, right, bottom, left),
        _ => return None,
    };
    Some([top.clone(), right.clone(), bottom.clone(), left.clone()])
}

/// Builds the shortest one to four value list that expands to the given sides.
fn shortest_four_sides(sides: [RetainedStyleValueData; 4]) -> StyleValueData {
    let [top, right, bottom, left] = sides;
    let mut values = vec![top, right, bottom, left];
    if values[3].data() == values[1].data() {
        values.pop();
        if values[2].data() == values[0].data() {
            values.pop();
            if values[1].data() == values[0].data() {
                values.pop();
            }
        }
    }
    if values.len() == 1 {
        return values.pop().unwrap().data().clone();
    }
    StyleValueData::ValueList {
        values: RetainedStyleValueDataList::from_retained_values(values),
        separator: 0,
        collapsible: true,
    }
}

fn combine_four_sides(
    from: &StyleValueData,
    to: &StyleValueData,
    combine: impl Fn(&StyleValueData, &StyleValueData) -> AnimationValueResult,
) -> Option<AnimationValueResult> {
    let (Some(from_sides), Some(to_sides)) = (expand_four_sides(from), expand_four_sides(to)) else {
        return None;
    };
    let mut sides = Vec::with_capacity(4);
    for (from_side, to_side) in from_sides.iter().zip(&to_sides) {
        let result = combine(from_side.data(), to_side.data());
        if !result.handled {
            return None;
        }
        let Some(value) = result.value else {
            return Some(handled_without_value());
        };
        sides.push(value);
    }
    let sides: [RetainedStyleValueData; 4] = sides.try_into().ok()?;
    Some(owned(shortest_four_sides(sides)))
}

fn combine_scrollbar_color(
    context: Option<&FfiAnimationContext>,
    from: &StyleValueData,
    to: &StyleValueData,
    combine: impl Fn(&StyleValueData, &StyleValueData) -> AnimationValueResult,
) -> Option<StyleValueData> {
    // https://drafts.csswg.org/css-scrollbars/#scrollbar-color
    // Computed value: specified keyword or two computed colors
    // Animation type: by computed value
    let (
        StyleValueData::ScrollbarColor(scrollbar_color_payload_1),
        StyleValueData::ScrollbarColor(scrollbar_color_payload_2),
    ) = (from, to)
    else {
        return None;
    };
    let ScrollbarColorPayload {
        thumb_color: from_thumb_color,
        track_color: from_track_color,
    } = &**scrollbar_color_payload_1;
    let ScrollbarColorPayload {
        thumb_color: to_thumb_color,
        track_color: to_track_color,
    } = &**scrollbar_color_payload_2;
    let combine_colors = |from: &RetainedStyleValueData, to: &RetainedStyleValueData| {
        let from = resolve_animation_color(context, from)?;
        let to = resolve_animation_color(context, to)?;
        combine(from.data(), to.data()).into_value()
    };
    Some(StyleValueData::ScrollbarColor(StyleValueBox::new(
        ScrollbarColorPayload {
            thumb_color: combine_colors(from_thumb_color, to_thumb_color)?,
            track_color: combine_colors(from_track_color, to_track_color)?,
        },
    )))
}

fn is_gap_decoration_list_property(property_id: u16) -> bool {
    matches!(
        property_id,
        crate::css::property_metadata::property_id::COLUMN_RULE_COLOR
            | crate::css::property_metadata::property_id::COLUMN_RULE_WIDTH
            | crate::css::property_metadata::property_id::ROW_RULE_COLOR
            | crate::css::property_metadata::property_id::ROW_RULE_WIDTH
    )
}

/// The longest gap decoration list that animation expands or produces. Longer lists animate discretely.
const MAX_INTERPOLATED_GAP_DECORATION_LIST_LENGTH: usize = 10000;

/// A gap decoration list split around its auto repeater, with its integer repeaters expanded.
struct GapDecorationListSegments<'a> {
    leading: Vec<&'a StyleValueData>,
    auto_repeated: Option<Vec<&'a StyleValueData>>,
    trailing: Vec<&'a StyleValueData>,
}

fn gap_decoration_list_segments(value: &StyleValueData) -> Option<GapDecorationListSegments<'_>> {
    let items: Vec<&StyleValueData> = match value {
        StyleValueData::ValueList { values, .. } => values.as_slice().iter().map(|value| value.data()).collect(),
        value => vec![value],
    };
    let mut segments = GapDecorationListSegments {
        leading: Vec::new(),
        auto_repeated: None,
        trailing: Vec::new(),
    };
    for item in items {
        let StyleValueData::Function(function_payload) = item else {
            match segments.auto_repeated {
                Some(_) => segments.trailing.push(item),
                None => segments.leading.push(item),
            }
            continue;
        };
        let StyleValueData::ValueList { values, .. } = function_payload.value.data() else {
            return None;
        };
        let (count, repeated) = values.as_slice().split_first()?;
        let repeated: Vec<&StyleValueData> = repeated.iter().map(|value| value.data()).collect();
        match count.data() {
            StyleValueData::Integer { value: count } => {
                let segment = match segments.auto_repeated {
                    Some(_) => &mut segments.trailing,
                    None => &mut segments.leading,
                };
                let expanded_length = usize::try_from(*count).ok()?.checked_mul(repeated.len())?;
                if segment.len() + expanded_length > MAX_INTERPOLATED_GAP_DECORATION_LIST_LENGTH {
                    return None;
                }
                for _ in 0..*count {
                    segment.extend(repeated.iter().copied());
                }
            }
            StyleValueData::Keyword { .. } => segments.auto_repeated = Some(repeated),
            _ => return None,
        }
    }
    Some(segments)
}

/// Combines two gap decoration lists item by item: integer repeaters are expanded, lists of differing lengths are
/// repeated to their least common multiple, and lists with auto repeaters combine segment by segment.
/// https://drafts.csswg.org/css-gaps-1/#interpolation-behavior
fn combine_gap_decoration_lists(
    from: &StyleValueData,
    to: &StyleValueData,
    combine: &dyn Fn(&StyleValueData, &StyleValueData) -> Option<RetainedStyleValueData>,
) -> Option<StyleValueData> {
    let combine_items = |from: &[&StyleValueData], to: &[&StyleValueData], allow_repetition: bool| {
        if from.len() != to.len() && !allow_repetition {
            return None;
        }
        if from.is_empty() || to.is_empty() {
            return (from.is_empty() && to.is_empty()).then(Vec::new);
        }
        let (mut a, mut b) = (from.len(), to.len());
        while b != 0 {
            (a, b) = (b, a % b);
        }
        let length = (from.len() / a).checked_mul(to.len())?;
        if length > MAX_INTERPOLATED_GAP_DECORATION_LIST_LENGTH {
            return None;
        }
        (0..length)
            .map(|index| combine(from[index % from.len()], to[index % to.len()]))
            .collect::<Option<Vec<_>>>()
    };
    let comma_list = |values: Vec<RetainedStyleValueData>| StyleValueData::ValueList {
        values: RetainedStyleValueDataList::from_retained_values(values),
        separator: 1,
        collapsible: false,
    };

    let (Some(from_segments), Some(to_segments)) =
        (gap_decoration_list_segments(from), gap_decoration_list_segments(to))
    else {
        return None;
    };
    match (&from_segments.auto_repeated, &to_segments.auto_repeated) {
        // Expansion, then list interpolation.
        (None, None) => combine_items(&from_segments.leading, &to_segments.leading, true).map(|mut values| {
            let neither_is_a_list =
                !matches!(from, StyleValueData::ValueList { .. }) && !matches!(to, StyleValueData::ValueList { .. });
            if neither_is_a_list && values.len() == 1 {
                values.pop().expect("one value").data().clone()
            } else {
                comma_list(values)
            }
        }),
        // Interpolation with auto repeaters, segment by segment.
        (Some(from_auto), Some(to_auto)) => (|| {
            let leading = combine_items(&from_segments.leading, &to_segments.leading, false)?;
            let auto_repeated = combine_items(from_auto, to_auto, true)?;
            let trailing = combine_items(&from_segments.trailing, &to_segments.trailing, false)?;
            if leading.len() + auto_repeated.len() + trailing.len() > MAX_INTERPOLATED_GAP_DECORATION_LIST_LENGTH {
                return None;
            }
            let repeat = StyleValueData::Function(crate::css::style_value::StyleValueBox::new(
                crate::css::style_value::FunctionPayload {
                    name: crate::css::css_string::CssString::from_utf16(&"repeat".encode_utf16().collect::<Vec<_>>()),
                    value: RetainedStyleValueData::from_owned(comma_list(
                        std::iter::once(RetainedStyleValueData::from_owned(StyleValueData::Keyword {
                            keyword: crate::css::css_enums::keyword::AUTO,
                        }))
                        .chain(auto_repeated)
                        .collect(),
                    )),
                },
            ));
            Some(comma_list(
                leading
                    .into_iter()
                    .chain(std::iter::once(RetainedStyleValueData::from_owned(repeat)))
                    .chain(trailing)
                    .collect(),
            ))
        })(),
        // Only one of the lists has an auto repeater.
        _ => None,
    }
}

fn interpolate_gap_decoration_list(
    context: Option<&FfiAnimationContext>,
    property_id: u16,
    from: &StyleValueData,
    to: &StyleValueData,
    delta: f64,
) -> AnimationValueResult {
    let interpolate = |from: &StyleValueData, to: &StyleValueData| {
        // https://drafts.csswg.org/css-color-4/#interpolation
        // Interpolating to or from currentcolor is possible. The numerical value used for this purpose is the used value.
        if let (Some(from), Some(to)) = (
            resolve_root_animation_color(context, from),
            resolve_root_animation_color(context, to),
        ) {
            return interpolate_scalar_value(property_id, from.data(), to.data(), delta, &[]).into_value();
        }
        interpolate_scalar_value(property_id, from, to, delta, &[]).into_value()
    };
    match combine_gap_decoration_lists(from, to, &interpolate) {
        Some(value) => owned(value),
        None => discrete_value(context, from, to, delta),
    }
}

/// The interpolation of two computed colors of a custom property, where at least one reads currentcolor, at `delta`.
/// The element's color isn't known while its custom properties animate, so the result keeps currentcolor in a mix of
/// the two, which the value resolves against the element's color wherever it is used.
fn current_color_interpolation_mix(from: &StyleValueData, to: &StyleValueData, delta: f64) -> Option<StyleValueData> {
    // NB: Only a single color is mixed. Lists of colors, which a mix can't hold, keep the discrete swap.
    let is_computed_color = |value: &StyleValueData| match value {
        StyleValueData::Keyword { keyword } => *keyword == crate::css::style_compute::current_color_keyword(),
        StyleValueData::ColorFunction(_)
        | StyleValueData::ColorMix(_)
        | StyleValueData::LightDark(_)
        | StyleValueData::ContrastColor { .. } => true,
        _ => false,
    };
    if !is_computed_color(from)
        || !is_computed_color(to)
        || !(crate::css::style_value::value_depends_on_current_color(from)
            || crate::css::style_value::value_depends_on_current_color(to))
    {
        return None;
    }
    // NB: A mix only takes percentages from 0% to 100%, so an easing that overshoots falls back to the discrete swap.
    if !(0.0..=1.0).contains(&delta) {
        return None;
    }
    // https://drafts.csswg.org/css-color-4/#interpolation-space
    // Legacy colors interpolate in sRGB, and the result is a legacy color too. Other colors interpolate in Oklab by
    // default. The mix records which in its syntax, taking currentcolor as legacy, since its used value is.
    let is_legacy = |value: &StyleValueData| match value {
        StyleValueData::Keyword { .. } => true,
        StyleValueData::ColorFunction(payload) => payload.color_base.color_syntax == COLOR_SYNTAX_LEGACY,
        // NB: A mix that an earlier interpolation made, which a retargeted transition starts from.
        StyleValueData::ColorMix(payload) => payload.color_base.color_syntax == COLOR_SYNTAX_LEGACY,
        _ => false,
    };
    let (color_syntax, color_space) = if is_legacy(from) && is_legacy(to) {
        // Gfx::RectangularColorSpace::Srgb.
        (COLOR_SYNTAX_LEGACY, 0)
    } else {
        (
            COLOR_SYNTAX_MODERN,
            crate::css::color_resolution::RECTANGULAR_COLOR_SPACE_OKLAB,
        )
    };
    let percentage =
        |value: f64| RetainedStyleValueData::from_owned(StyleValueData::Percentage { value: value * 100.0 });
    Some(StyleValueData::ColorMix(StyleValueBox::new(
        crate::css::style_value::ColorMixPayload {
            color_base: ColorBase {
                has_color_type: false,
                color_type: 0,
                color_syntax,
            },
            color_interpolation_method: RetainedStyleValueData::from_owned(StyleValueData::ColorInterpolationMethod {
                is_polar: false,
                color_space,
                hue_interpolation_method: 0,
            }),
            colors: RetainedStyleValueDataList::from_retained_values(vec![
                RetainedStyleValueData::from_owned(from.clone()),
                RetainedStyleValueData::from_owned(to.clone()),
            ]),
            percentages: RetainedStyleValueDataList::from_retained_values(vec![
                percentage(1.0 - delta),
                percentage(delta),
            ]),
        },
    )))
}

pub(crate) fn interpolate_value(
    context: Option<&FfiAnimationContext>,
    property_id: u16,
    from: &StyleValueData,
    to: &StyleValueData,
    delta: f64,
) -> AnimationValueResult {
    if property_id == crate::css::property_metadata::property_id::CUSTOM {
        // https://drafts.css-houdini.org/css-properties-values-api/#animation-behavior-of-custom-properties
        // When referenced by animations and transitions, custom property values interpolate by computed value, in accordance with the type that they parsed as.
        if let (Some(from_list), Some(to_list)) =
            (custom_property_transform_list(from), custom_property_transform_list(to))
            && let Some(Some(list)) = interpolate_transform_list(context, property_id, &from_list, &to_list, delta)
            && let Some(value) = custom_property_transform_like(from, to, list)
        {
            return owned(value);
        }
        let result = interpolate_scalar_value(property_id, from, to, delta, &[]);
        if !result.handled
            && let Some(mix) = current_color_interpolation_mix(from, to, delta)
        {
            return owned(mix);
        }
        if !result.handled || result.value.is_none() && context.is_some_and(|context| context.allow_discrete) {
            return discrete_value(context, from, to, delta);
        }
        return result;
    }
    let animation_type = property_animation_type(property_id);
    if animation_type == ANIMATION_TYPE_NONE {
        // https://www.w3.org/TR/web-animations-1/#not-animatable
        // The property is not animatable. It is not processed when listed in an animation keyframe, and is not affected by transitions.
        // NB: Such values are normally filtered before evaluation. Preserve the C++ scalar API's
        //     existing endpoint behavior if one reaches this lower-level operation.
        return unsafe { handled_borrowed_value(to) };
    }
    if animation_type == ANIMATION_TYPE_DISCRETE {
        // https://www.w3.org/TR/web-animations-1/#discrete
        // The property’s values cannot be meaningfully combined, thus it is not additive and interpolation swaps from Va to Vb at 50% (p=0.5), i.e.
        return discrete_value(context, from, to, delta);
    }
    if is_sizing_property(property_id)
        && let Some(value) = combine_calc_size(context, from, to, |from, to| {
            // https://drafts.csswg.org/css-sizing-4/#interpolate-calc-size
            // If they can be interpolated, the result’s calc-size calculation is the interpolation of the two input calc-size calculations.
            crate::css::calc::interpolate_calc_size_calculations(from, to, delta)
        })
    {
        return owned(value);
    }
    if let (Some(resolved_from), Some(resolved_to)) = (
        resolve_root_animation_color(context, from),
        resolve_root_animation_color(context, to),
    ) {
        // https://drafts.csswg.org/css-color-4/#interpolation
        // Interpolating to or from currentcolor is possible. The numerical value used for this purpose is the used value.
        let result = interpolate_scalar_value(property_id, resolved_from.data(), resolved_to.data(), delta, &[]);
        if result.handled {
            return result;
        }
    }
    if animation_type == ANIMATION_TYPE_CUSTOM
        && matches!(
            property_id,
            crate::css::property_metadata::property_id::FILTER
                | crate::css::property_metadata::property_id::BACKDROP_FILTER
        )
    {
        let result = interpolate_filter_list(context, property_id, from, to, delta);
        if result.handled {
            return result;
        }
    }
    if animation_type == ANIMATION_TYPE_CUSTOM
        && matches!(
            property_id,
            crate::css::property_metadata::property_id::BOX_SHADOW
                | crate::css::property_metadata::property_id::TEXT_SHADOW
        )
    {
        let result = interpolate_shadow_list(context, property_id, from, to, delta);
        if result.handled {
            return result;
        }
    }
    let is_stroke_dasharray = animation_type == ANIMATION_TYPE_CUSTOM
        && property_id == crate::css::property_metadata::property_id::STROKE_DASHARRAY;
    if is_stroke_dasharray
        && (!matches!(from, StyleValueData::ValueList { .. }) || !matches!(to, StyleValueData::ValueList { .. }))
    {
        // https://svgwg.org/svg2-draft/painting.html#StrokeDashing
        // If either start or end compute to none or are invalid, start or end are combined using the discrete animation type.
        return discrete_value(context, from, to, delta);
    }
    if is_gap_decoration_list_property(property_id) {
        return interpolate_gap_decoration_list(context, property_id, from, to, delta);
    }
    if animation_type == ANIMATION_TYPE_REPEATABLE_LIST || is_stroke_dasharray {
        // https://svgwg.org/svg2-draft/painting.html#StrokeDashing
        // Otherwise, repeat both dash patterns of start and end value list until the length of elements in
        // both value lists match. Each item is then combined by computed value.
        // https://drafts.csswg.org/web-animations-1/#repeatable-list
        // Same as by computed value except that if the two lists have differing numbers of items, they are first repeated to the least common multiple number of items.
        // Each item is then combined by computed value.
        // If a pair of values cannot be combined or if any component value uses discrete animation, then the property values combine as discrete.
        let from_list = match from {
            StyleValueData::ValueList {
                values,
                separator,
                collapsible,
            } => Some((values.as_slice(), *separator, *collapsible)),
            _ => None,
        };
        let to_list = match to {
            StyleValueData::ValueList {
                values,
                separator,
                collapsible,
            } => Some((values.as_slice(), *separator, *collapsible)),
            _ => None,
        };
        if from_list.is_none() && to_list.is_none() {
            let result = interpolate_scalar_value(property_id, from, to, delta, &[]);
            if result.handled && result.value.is_some() {
                return result;
            }
            return discrete_value(context, from, to, delta);
        }

        let (separator, collapsible) = from_list
            .map(|(_, separator, collapsible)| (separator, collapsible))
            .or_else(|| to_list.map(|(_, separator, collapsible)| (separator, collapsible)))
            .expect("at least one repeatable value is a list");
        let from_length = from_list.map_or_else(|| to_list.unwrap().0.len(), |(values, _, _)| values.len());
        let to_length = to_list.map_or_else(|| from_list.unwrap().0.len(), |(values, _, _)| values.len());
        if from_length == 0 || to_length == 0 {
            return owned(StyleValueData::ValueList {
                values: RetainedStyleValueDataList::from_retained_values(Vec::new()),
                separator,
                collapsible,
            });
        }

        let mut a = from_length;
        let mut b = to_length;
        while b != 0 {
            (a, b) = (b, a % b);
        }
        let Some(list_size) = (from_length / a)
            .checked_mul(to_length)
            .filter(|size| *size <= from_length.max(to_length).max(MAX_REPEATED_LIST_LENGTH))
        else {
            return discrete_value(context, from, to, delta);
        };

        let mut values = Vec::with_capacity(list_size);
        for index in 0..list_size {
            let from_value = from_list.map_or(from, |(values, _, _)| values[index % from_length].data());
            let to_value = to_list.map_or(to, |(values, _, _)| values[index % to_length].data());
            let ranges = if is_stroke_dasharray {
                STROKE_DASHARRAY_RANGES
            } else {
                &[]
            };
            let result = interpolate_scalar_value(property_id, from_value, to_value, delta, ranges);
            let Some(result_value) = result.into_value() else {
                return discrete_value(context, from, to, delta);
            };
            values.push(result_value);
        }
        return owned(StyleValueData::ValueList {
            values: RetainedStyleValueDataList::from_retained_values(values),
            separator,
            collapsible,
        });
    }
    if animation_type == ANIMATION_TYPE_CUSTOM
        && property_id == crate::css::property_metadata::property_id::FONT_STYLE
        && let (
            StyleValueData::FontStyle {
                font_style: from_font_style,
                angle_value: from_angle,
            },
            StyleValueData::FontStyle {
                font_style: to_font_style,
                angle_value: to_angle,
            },
        ) = (from, to)
    {
        // https://drafts.csswg.org/css-fonts-4/#font-style-prop
        // Animation type: by computed value type; normal animates as oblique 0deg
        let normalize = |font_style: u8, angle: &RetainedStyleValueData| {
            if font_style == FONT_STYLE_NORMAL {
                return Some((FONT_STYLE_OBLIQUE, Some((0.0, 0))));
            }
            match angle.optional_data() {
                Some(StyleValueData::Angle { value, unit }) => Some((font_style, Some((*value, *unit)))),
                Some(_) => None,
                None => Some((font_style, None)),
            }
        };
        let (Some((from_font_style, from_angle)), Some((to_font_style, to_angle))) = (
            normalize(*from_font_style, from_angle),
            normalize(*to_font_style, to_angle),
        ) else {
            return discrete_value(context, from, to, delta);
        };
        // https://drafts.csswg.org/web-animations-1/#by-computed-value
        // If the number of components or the types of corresponding components do not match, or if any component value uses discrete animation and the two corresponding values do not match, then the property values combine as discrete.
        if from_font_style != to_font_style {
            return discrete_value(context, from, to, delta);
        }
        let angle_value = match (from_angle, to_angle) {
            (Some((from_value, from_unit)), Some((to_value, to_unit))) => {
                let (Some(from_value), Some(to_value)) = (
                    angle_to_degrees(from_value, from_unit),
                    angle_to_degrees(to_value, to_unit),
                ) else {
                    return discrete_value(context, from, to, delta);
                };
                RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Angle {
                    value: interpolate_f64(from_value, to_value, delta, Some((-90.0, 90.0))),
                    unit: 0,
                }))
            }
            _ => RetainedStyleValueData::none(),
        };
        return owned(StyleValueData::FontStyle {
            font_style: from_font_style,
            angle_value,
        });
    }
    if animation_type == ANIMATION_TYPE_CUSTOM && property_id == crate::css::property_metadata::property_id::VISIBILITY
    {
        let result = interpolate_visibility(context, from, to, delta);
        if result.handled {
            return result;
        }
    }
    if animation_type == ANIMATION_TYPE_CUSTOM
        && property_id == crate::css::property_metadata::property_id::CONTENT_VISIBILITY
    {
        let result = interpolate_content_visibility(context, from, to, delta);
        if result.handled {
            return result;
        }
    }
    if animation_type == ANIMATION_TYPE_CUSTOM && property_id == crate::css::property_metadata::property_id::DISPLAY {
        let result = interpolate_display(context, from, to, delta);
        if result.handled {
            return result;
        }
    }
    if animation_type == ANIMATION_TYPE_CUSTOM && property_id == crate::css::property_metadata::property_id::OFFSET_PATH
    {
        return interpolate_offset_path(property_id, from, to, delta)
            .map_or_else(|| discrete_value(context, from, to, delta), owned);
    }
    if animation_type == ANIMATION_TYPE_CUSTOM
        && property_id == crate::css::property_metadata::property_id::OFFSET_ROTATE
    {
        return interpolate_offset_rotate(from, to, delta)
            .map_or_else(|| discrete_value(context, from, to, delta), owned);
    }
    if animation_type == ANIMATION_TYPE_CUSTOM && property_id == crate::css::property_metadata::property_id::SCALE {
        let result = interpolate_scale(from, to, delta);
        if result.handled {
            return result;
        }
    }
    if animation_type == ANIMATION_TYPE_CUSTOM && property_id == crate::css::property_metadata::property_id::TRANSLATE {
        let result = interpolate_translate(from, to, delta);
        if result.handled {
            return result;
        }
    }
    if animation_type == ANIMATION_TYPE_CUSTOM && property_id == crate::css::property_metadata::property_id::ROTATE {
        let result = interpolate_individual_rotate(context, from, to, delta);
        if result.handled {
            return result;
        }
    }
    if animation_type == ANIMATION_TYPE_CUSTOM
        && property_id == crate::css::property_metadata::property_id::FONT_VARIATION_SETTINGS
    {
        let result = interpolate_font_variation_settings(context, property_id, from, to, delta);
        if result.handled {
            return result;
        }
    }
    if animation_type == ANIMATION_TYPE_CUSTOM
        && property_id == crate::css::property_metadata::property_id::TRANSFORM
        && let Some(value) = interpolate_transform_list(context, property_id, from, to, delta)
    {
        return value.map_or_else(
            || {
                if context.is_some_and(|context| context.allow_discrete) {
                    discrete_value(context, from, to, delta)
                } else {
                    handled_without_value()
                }
            },
            owned,
        );
    }
    if animation_type == ANIMATION_TYPE_CUSTOM
        && matches!(
            property_id,
            crate::css::property_metadata::property_id::GRID_TEMPLATE_COLUMNS
                | crate::css::property_metadata::property_id::GRID_TEMPLATE_ROWS
        )
        && let (
            StyleValueData::GridTrackSizeList(grid_track_size_list_payload_1),
            StyleValueData::GridTrackSizeList(grid_track_size_list_payload_2),
        ) = (from, to)
    {
        let GridTrackSizeListPayload {
            is_subgrid: from_is_subgrid,
            entries: from_entries,
            ..
        } = &**grid_track_size_list_payload_1;
        let GridTrackSizeListPayload {
            is_subgrid: to_is_subgrid,
            entries: to_entries,
            ..
        } = &**grid_track_size_list_payload_2;
        let Some(entries) = interpolate_grid_track_entries(
            property_id,
            *from_is_subgrid,
            from_entries.as_slice(),
            *to_is_subgrid,
            to_entries.as_slice(),
            delta,
        ) else {
            return discrete_value(context, from, to, delta);
        };
        return owned(StyleValueData::GridTrackSizeList(StyleValueBox::new(
            GridTrackSizeListPayload {
                is_subgrid: false,
                preserve_line_name_sets: false,
                entries: RetainedGridTrackEntryList::from_retained_entries(entries),
            },
        )));
    }
    if animation_type == ANIMATION_TYPE_CUSTOM {
        // NB: C++ treats values declined by a property's specialized custom algorithm as discrete.
        return discrete_value(context, from, to, delta);
    }
    assert_eq!(animation_type, ANIMATION_TYPE_BY_COMPUTED_VALUE);
    if property_id == crate::css::property_metadata::property_id::SCROLLBAR_COLOR
        && let Some(value) = combine_scrollbar_color(context, from, to, |from, to| {
            interpolate_scalar_value(property_id, from, to, delta, &[])
        })
    {
        return owned(value);
    }
    let result = if is_four_sided_property(property_id) {
        combine_four_sides(from, to, |from, to| {
            interpolate_scalar_value(property_id, from, to, delta, &[])
        })
        .unwrap_or_else(not_handled)
    } else {
        interpolate_scalar_value(property_id, from, to, delta, &[])
    };
    // https://drafts.csswg.org/web-animations-1/#by-computed-value
    // If the number of components or the types of corresponding components do not match, or if any component value uses discrete animation and the two corresponding values do not match, then the property values combine as discrete.
    if !result.handled || result.value.is_none() && context.is_some_and(|context| context.allow_discrete) {
        return discrete_value(context, from, to, delta);
    }
    result
}

enum BatchAnimationValue<'a> {
    Borrowed(&'a StyleValueData),
    Owned(StyleValueArc),
}

impl BatchAnimationValue<'_> {
    fn data(&self) -> &StyleValueData {
        match self {
            Self::Borrowed(value) => value,
            Self::Owned(value) => value,
        }
    }
}

/// The most items two lists of different lengths are repeated to. Without a limit, lists of a few thousand items each
/// would take gigabytes. Lists that would get longer than this, and than both already are, don't combine.
const MAX_REPEATED_LIST_LENGTH: usize = 65536;

// https://drafts.csswg.org/web-animations-1/#repeatable-list
// "if the two lists have differing numbers of items, they are first repeated to the least common multiple number of items"
/// Both lists with as many items as each other, or none where they already have, or aren't both lists with items.
fn repeat_lists_to_same_length(
    first: &StyleValueData,
    second: &StyleValueData,
) -> Option<(StyleValueData, StyleValueData)> {
    let (
        StyleValueData::ValueList {
            values: first_items, ..
        },
        StyleValueData::ValueList {
            values: second_items, ..
        },
    ) = (first, second)
    else {
        return None;
    };
    let (first_length, second_length) = (first_items.as_slice().len(), second_items.as_slice().len());
    if first_length == second_length || first_length == 0 || second_length == 0 {
        return None;
    }
    let (mut a, mut b) = (first_length, second_length);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    let length = (first_length / a)
        .checked_mul(second_length)
        .filter(|length| *length <= first_length.max(second_length).max(MAX_REPEATED_LIST_LENGTH))?;
    let repeated = |list: &StyleValueData| {
        let StyleValueData::ValueList {
            values,
            separator,
            collapsible,
        } = list
        else {
            unreachable!("both values are lists");
        };
        StyleValueData::ValueList {
            values: RetainedStyleValueDataList::from_retained_values(
                values.as_slice().iter().cycle().take(length).cloned().collect(),
            ),
            separator: *separator,
            collapsible: *collapsible,
        }
    };
    Some((repeated(first), repeated(second)))
}

fn composite_batch_value<'a>(
    context: &FfiAnimationContext,
    property_id: u16,
    underlying: &'a StyleValueData,
    animated: &'a StyleValueData,
    operation: FfiCompositeOperation,
) -> BatchAnimationValue<'a> {
    let result = if matches!(
        property_id,
        crate::css::property_metadata::property_id::FILTER
            | crate::css::property_metadata::property_id::BACKDROP_FILTER
    ) {
        composite_filter_list(context, underlying, animated, operation)
    } else if matches!(operation, FfiCompositeOperation::Replace) {
        handled_without_value()
    } else if matches!(
        property_id,
        crate::css::property_metadata::property_id::BOX_SHADOW
            | crate::css::property_metadata::property_id::TEXT_SHADOW
    ) {
        composite_shadow_list(context, underlying, animated, operation)
    } else if property_id == crate::css::property_metadata::property_id::SCROLLBAR_COLOR {
        combine_scrollbar_color(Some(context), underlying, animated, |underlying, animated| {
            composite_scalar_value(underlying, animated, operation)
        })
        .map_or_else(handled_without_value, owned)
    } else if is_four_sided_property(property_id) {
        combine_four_sides(underlying, animated, |underlying, animated| {
            composite_scalar_value(underlying, animated, operation)
        })
        .unwrap_or_else(handled_without_value)
    } else if property_id != crate::css::property_metadata::property_id::CUSTOM
        && let (Some(underlying), Some(animated)) = (
            resolve_root_animation_color(Some(context), underlying),
            resolve_root_animation_color(Some(context), animated),
        )
    {
        // NB: A custom property keeps currentcolor, which stands for the color of the element that uses the property.
        composite_scalar_value(underlying.data(), animated.data(), operation)
    } else if property_id == crate::css::property_metadata::property_id::STROKE_DASHARRAY {
        // https://svgwg.org/svg2-draft/painting.html#StrokeDashing
        // stroke-dasharray values are not additive.
        handled_without_value()
    } else if property_id == crate::css::property_metadata::property_id::OFFSET_PATH {
        composite_offset_path(underlying, animated, operation).map_or_else(handled_without_value, owned)
    } else if property_id == crate::css::property_metadata::property_id::OFFSET_ROTATE {
        composite_offset_rotate(underlying, animated).map_or_else(handled_without_value, owned)
    } else if property_id == crate::css::property_metadata::property_id::CUSTOM
        && let (Some(underlying_list), Some(animated_list)) = (
            custom_property_transform_list(underlying),
            custom_property_transform_list(animated),
        )
    {
        // NB: A single transform function can't hold the concatenation of two, so it accumulates instead.
        let operation = if matches!(animated, StyleValueData::Transformation(_)) {
            FfiCompositeOperation::Accumulate
        } else {
            operation
        };
        composite_transform_list(context, &underlying_list, &animated_list, operation)
            .and_then(|list| custom_property_transform_like(underlying, animated, list))
            .map_or_else(handled_without_value, owned)
    } else if property_id == crate::css::property_metadata::property_id::TRANSFORM {
        composite_transform_list(context, underlying, animated, operation).map_or_else(handled_without_value, owned)
    } else if is_gap_decoration_list_property(property_id) {
        combine_gap_decoration_lists(underlying, animated, &|underlying, animated| {
            if let (Some(underlying), Some(animated)) = (
                resolve_root_animation_color(Some(context), underlying),
                resolve_root_animation_color(Some(context), animated),
            ) {
                return composite_scalar_value(underlying.data(), animated.data(), operation).into_value();
            }
            composite_scalar_value(underlying, animated, operation).into_value()
        })
        .map_or_else(handled_without_value, owned)
    } else if is_sizing_property(property_id) {
        combine_calc_size(
            Some(context),
            underlying,
            animated,
            crate::css::calc::add_calc_size_calculations,
        )
        .map_or_else(|| composite_scalar_value(underlying, animated, operation), owned)
    } else if property_id != crate::css::property_metadata::property_id::CUSTOM
        && property_animation_type(property_id) == ANIMATION_TYPE_REPEATABLE_LIST
        && let Some((underlying, animated)) = repeat_lists_to_same_length(underlying, animated)
    {
        composite_scalar_value(&underlying, &animated, operation)
    } else {
        composite_scalar_value(underlying, animated, operation)
    };
    assert!(result.handled);
    let Some(value) = result.value else {
        return BatchAnimationValue::Borrowed(animated);
    };
    BatchAnimationValue::Owned(value.into_arc())
}

/// `value` accumulated onto `base`, or `value` as it is where the two can't be combined.
fn accumulate_onto<'a>(
    context: &FfiAnimationContext,
    property_id: u16,
    base: &StyleValueData,
    value: BatchAnimationValue<'a>,
) -> BatchAnimationValue<'a> {
    match composite_batch_value(
        context,
        property_id,
        base,
        value.data(),
        FfiCompositeOperation::Accumulate,
    ) {
        BatchAnimationValue::Owned(sum) => BatchAnimationValue::Owned(sum),
        BatchAnimationValue::Borrowed(_) => value,
    }
}

/// The most iterations of an integer or a transform to accumulate one at a time. More of them are first combined with
/// each other, which can lose what the value they go onto would have kept: they may add up to an integer that is out of
/// range, or to a matrix that has no inverse.
const MAX_ITERATIONS_ACCUMULATED_ONE_BY_ONE: f64 = 16.0;

/// `last` accumulated `count` times onto `value`.
fn accumulate_iterations<'a>(
    context: &FfiAnimationContext,
    property_id: u16,
    last: &StyleValueData,
    count: f64,
    value: BatchAnimationValue<'a>,
) -> BatchAnimationValue<'a> {
    let is_transform = property_id == crate::css::property_metadata::property_id::TRANSFORM
        || property_id == crate::css::property_metadata::property_id::CUSTOM
            && custom_property_transform_list(last).is_some();
    if (is_transform || matches!(last, StyleValueData::Integer { .. }))
        && count <= MAX_ITERATIONS_ACCUMULATED_ONE_BY_ONE
    {
        return (0..count as u32).fold(value, |value, _| accumulate_onto(context, property_id, last, value));
    }
    if !is_transform {
        return match repeatedly_accumulated_value(context, property_id, last, count) {
            Some(accumulated) => accumulate_onto(context, property_id, accumulated.data(), value),
            None => value,
        };
    }
    let once = accumulate_onto(context, property_id, last, value);
    // NB: Where the functions of the two lists didn't match, the rest of the list is now a matrix, and each further
    //     iteration accumulates the matrix of what `last` holds there.
    let collapsed = if property_id == crate::css::property_metadata::property_id::CUSTOM {
        // NB: A custom property may hold a function that is in no list, and keeps 2D matrices as such.
        custom_property_transform_list(last)
            .zip(custom_property_transform_list(once.data()))
            .and_then(|(last_list, once_list)| collapse_transform_list_like(context, &last_list, &once_list))
            .and_then(|list| custom_property_transform_like(last, once.data(), list))
    } else {
        collapse_transform_list_like(context, last, once.data())
    };
    let last = collapsed.as_ref().unwrap_or(last);
    match repeatedly_accumulated_value(context, property_id, last, count - 1.0) {
        Some(rest) => accumulate_onto(context, property_id, rest.data(), once),
        None => once,
    }
}

/// `list` with its functions from where `accumulated` first holds a matrix that `list` doesn't as one matrix, or none
/// where it has no such place.
fn collapse_transform_list_like(
    context: &FfiAnimationContext,
    list: &StyleValueData,
    accumulated: &StyleValueData,
) -> Option<StyleValueData> {
    let is_matrix = |value: &RetainedStyleValueData| {
        matches!(value.data(), StyleValueData::Transformation(transformation)
            if matches!(transformation.transform_function, TRANSFORM_FUNCTION_MATRIX | TRANSFORM_FUNCTION_MATRIX_3D))
    };
    let (values, separator, collapsible) = transform_list_values(list)?;
    let (accumulated_values, ..) = transform_list_values(accumulated)?;
    let index = values
        .iter()
        .zip(accumulated_values)
        .position(|(value, accumulated)| is_matrix(accumulated) && !is_matrix(value))?;
    let StyleValueData::Transformation(transformation) = values[index].data() else {
        return None;
    };
    let matrix = post_multiply_transformations(Some(context), &values[index..])?;
    let mut collapsed = values[..index].to_vec();
    collapsed.push(RetainedStyleValueData::from_arc(StyleValueArc::new(
        matrix_transformation(transformation.property, matrix),
    )));
    Some(transform_list_from_values(collapsed, separator, collapsible))
}

/// `value` accumulated onto itself until it is there `count` times.
/// OPTIMIZATION: Doubling the value takes few steps for even the largest count, which script chooses.
fn repeatedly_accumulated_value<'a>(
    context: &FfiAnimationContext,
    property_id: u16,
    value: &'a StyleValueData,
    count: f64,
) -> Option<BatchAnimationValue<'a>> {
    let mut remaining = count;
    let mut doubled = BatchAnimationValue::Borrowed(value);
    let mut result: Option<BatchAnimationValue<'a>> = None;
    while remaining >= 1.0 {
        if remaining % 2.0 == 1.0 {
            result = Some(match result {
                Some(result) => accumulate_onto(context, property_id, doubled.data(), result),
                None => match &doubled {
                    BatchAnimationValue::Borrowed(value) => BatchAnimationValue::Borrowed(value),
                    BatchAnimationValue::Owned(value) => BatchAnimationValue::Owned(value.clone()),
                },
            });
        }
        remaining = (remaining / 2.0).floor();
        if remaining >= 1.0 {
            let sum = match composite_batch_value(
                context,
                property_id,
                doubled.data(),
                doubled.data(),
                FfiCompositeOperation::Accumulate,
            ) {
                BatchAnimationValue::Owned(sum) => sum,
                // NB: A value that doesn't combine with itself doesn't accumulate at all.
                BatchAnimationValue::Borrowed(_) => return None,
            };
            doubled = BatchAnimationValue::Owned(sum);
        }
    }
    result
}

/// The endpoint indices in a property's keyframe sequence for the current sample.
pub(crate) fn keyframe_interval(
    keyframe_count: usize,
    current_key: f64,
    key_at: impl Fn(usize) -> i64,
) -> (usize, usize) {
    assert!(keyframe_count >= 2);
    // https://drafts.csswg.org/web-animations-1/#the-effect-value-of-a-keyframe-animation-effect
    // 1. Let interval endpoints be an empty sequence of keyframes.
    // 2. Populate interval endpoints by following the steps from the first matching condition from below:
    // NB: The first and the last property-specific keyframes are at the computed keyframe offsets 0 and 1.
    let last_index = keyframe_count - 1;

    let mut start_index = 0;
    let mut end_index = 1;
    if current_key < key_at(0) as f64 && key_at(1) == key_at(0) {
        // If iteration progress < 0 and there is more than one keyframe in property-specific keyframes with a computed
        // keyframe offset of 0,
        //     Add the first keyframe in property-specific keyframes to interval endpoints.
        end_index = start_index;
    } else if current_key >= key_at(last_index) as f64 && key_at(last_index - 1) == key_at(last_index) {
        // If iteration progress ≥ 1 and there is more than one keyframe in property-specific keyframes with a computed
        // keyframe offset of 1,
        //     Add the last keyframe in property-specific keyframes to interval endpoints.
        start_index = last_index;
        end_index = last_index;
    } else {
        // Otherwise,
        // 1. Append to interval endpoints the last keyframe in property-specific keyframes whose computed keyframe offset is less than or equal
        //    to iteration progress and less than 1. If there is no such keyframe (because, for example, the iteration progress is negative),
        //    add the last keyframe whose computed keyframe offset is 0.
        // 2. Append to interval endpoints the next keyframe in property-specific keyframes after the one added in the previous step.
        for next_index in 2..keyframe_count {
            if current_key < key_at(end_index) as f64 {
                break;
            }
            start_index = end_index;
            end_index = next_index;
        }
    }

    (start_index, end_index)
}

fn evaluate_animation_value(
    context: &FfiAnimationContext,
    input: &AnimationValueInput,
    underlying_override: Option<&StyleValueData>,
) -> AnimatedProperty {
    // NB: What the percentages of a custom property's transform refer to isn't known until another property uses it.
    let context = &FfiAnimationContext {
        has_transform_reference_box: context.has_transform_reference_box
            && input.property_id != crate::css::property_metadata::property_id::CUSTOM,
        ..*context
    };
    let keyframes = input.keyframes;
    let plan = |index: usize| &input.keyframe_plans[keyframes[index].keyframe];
    let (start_index, end_index) = keyframe_interval(keyframes.len(), input.current_key, |index| plan(index).key);
    let start_keyframe = &keyframes[start_index];
    let end_keyframe = &keyframes[end_index];
    let (start_plan, end_plan) = (plan(start_index), plan(end_index));

    // 13. If there is only one keyframe in interval endpoints return the property value of target property on that
    //     keyframe.
    // NB: Interpolating from that keyframe to itself returns its value, as step 12 composites it.
    let progress = if start_index == end_index {
        0.0
    } else {
        let interval_progress = (input.current_key - start_plan.key as f64) / (end_plan.key - start_plan.key) as f64;
        start_plan.easing.evaluate_at(interval_progress, false)
    };
    let Some(end) = end_keyframe.value.optional_data() else {
        if start_keyframe.value.optional_data().is_none() {
            return AnimatedProperty {
                value: None,
                #[cfg(test)]
                start_index,
                #[cfg(test)]
                end_index,
                apply: false,
            };
        }
        return AnimatedProperty {
            value: Some(start_keyframe.value.clone()),
            #[cfg(test)]
            start_index,
            #[cfg(test)]
            end_index,
            apply: true,
        };
    };
    let underlying = underlying_override
        .or(input.underlying)
        .expect("an animated property must have an underlying value");
    let start = start_keyframe
        .value
        .optional_data()
        .or(input.initial)
        .expect("an animated property must have an initial value");
    // https://drafts.csswg.org/web-animations-1/#the-effect-value-of-a-keyframe-animation-effect
    // NB: Steps 8 and 9 generate implicit endpoints with "a property value set to underlying value, a
    //     keyframe-specific composite operation of replace". Take the current underlying value, including
    //     the effects already composed beneath this one, rather than the value captured during preparation.
    let smil_dashes =
        input.smil_additive && input.property_id == crate::css::property_metadata::property_id::STROKE_DASHARRAY;
    let composite = |value, operation| {
        if input.smil_additive && matches!(operation, FfiCompositeOperation::Add) {
            if smil_dashes {
                return add_dash_arrays(underlying, value, false)
                    .map_or(BatchAnimationValue::Borrowed(value), BatchAnimationValue::Owned);
            }
            return add_paths(underlying, value, 1.0)
                .map_or(BatchAnimationValue::Borrowed(underlying), BatchAnimationValue::Owned);
        }
        composite_batch_value(context, input.property_id, underlying, value, operation)
    };
    let start = if start_keyframe.is_implicit && smil_dashes && matches!(end_plan.composite, FfiCompositeOperation::Add)
    {
        add_dash_arrays(underlying, end, true)
            .map_or(BatchAnimationValue::Borrowed(underlying), BatchAnimationValue::Owned)
    } else if start_keyframe.is_implicit {
        BatchAnimationValue::Borrowed(underlying)
    } else {
        composite(start, start_plan.composite)
    };
    let end = if end_keyframe.is_implicit {
        BatchAnimationValue::Borrowed(underlying)
    } else {
        composite(end, end_plan.composite)
    };
    // https://drafts.csswg.org/web-animations-2/#the-effect-value-of-a-keyframe-animation-effect
    // "If this keyframe effect has an iteration composite operation of accumulate, apply the following step current
    // iteration times: replace the property value of target property on keyframe with the result of combining the
    // property value on the final keyframe in property-specific keyframes (Va) with the property value on keyframe
    // (Vb) using the accumulation procedure defined for target property."
    let last = keyframes
        .last()
        .filter(|keyframe| !keyframe.is_implicit)
        .and_then(|keyframe| keyframe.value.optional_data())
        .unwrap_or(underlying);
    let count = input.accumulated_iterations.floor();
    let accumulates = count >= 1.0 && count.is_finite();
    let is_replace = |plan: &AnimationKeyframePlan| matches!(plan.composite, FfiCompositeOperation::Replace);
    // NB: Accumulating onto the interpolated value comes to the same as onto both endpoints, and doesn't clamp the
    //     endpoints to the range of the property before they are interpolated. It doesn't come to the same for rotations,
    //     nor where the interpolated value itself may be out of the range of the property.
    let accumulates_endpoints = matches!(
        input.property_id,
        crate::css::property_metadata::property_id::TRANSFORM | crate::css::property_metadata::property_id::ROTATE
    ) || custom_property_transform_list(last).is_some()
        || !(0.0..=1.0).contains(&progress)
        || !is_replace(start_plan)
        || !is_replace(end_plan);
    let (start, end) = if accumulates && accumulates_endpoints {
        (
            accumulate_iterations(context, input.property_id, last, count, start),
            accumulate_iterations(context, input.property_id, last, count, end),
        )
    } else {
        (start, end)
    };
    let result = if smil_dashes && dash_array_lengths_differ(start.data(), end.data()) {
        discrete_value(Some(context), start.data(), end.data(), progress)
    } else {
        interpolate_value(Some(context), input.property_id, start.data(), end.data(), progress)
    };
    assert!(result.handled);
    let value = result.value.map(|value| {
        if !accumulates || accumulates_endpoints {
            return value;
        }
        let value_to_accumulate_onto = BatchAnimationValue::Borrowed(value.data());
        match accumulate_iterations(context, input.property_id, last, count, value_to_accumulate_onto) {
            // NB: Interpolating the sum with itself keeps it, but for clamping it to the range of the property.
            BatchAnimationValue::Owned(sum) if !matches!(&*sum, StyleValueData::Calculated(_)) => {
                interpolate_value(Some(context), input.property_id, &sum, &sum, 0.0)
                    .into_value()
                    .unwrap_or_else(|| RetainedStyleValueData::from_arc(sum))
            }
            BatchAnimationValue::Owned(sum) => RetainedStyleValueData::from_arc(sum),
            BatchAnimationValue::Borrowed(_) => value.clone(),
        }
    });
    AnimatedProperty {
        value,
        #[cfg(test)]
        start_index,
        #[cfg(test)]
        end_index,
        apply: true,
    }
}

/// One effect an element samples: its description, and how far along it is on the scale the host
/// keys keyframes by.
pub(crate) struct SelectedEffect<'a> {
    pub(crate) effect: &'a crate::css::style::effect_descriptions::PublishedEffect,
    pub(crate) current_key: f64,
}

/// The custom-property stores the keyframes of an element being sampled read.
#[derive(Clone, Copy)]
pub(crate) struct KeyframeStores {
    /// The store the element holds now, which a keyframe's substitution reads, as the host's
    /// resolver read it.
    pub(crate) substitution: *const std::ffi::c_void,
    /// The same beneath this sample's animations, which an animation composes over.
    pub(crate) base: *const std::ffi::c_void,
    /// The store of the element the sampled one inherits from, which a keyframe saying `inherit`
    /// takes from.
    pub(crate) inheritance: *const std::ffi::c_void,
}

impl KeyframeStores {
    /// # Safety
    /// `store` must be null or a live custom-property store.
    unsafe fn store<'a>(
        store: *const std::ffi::c_void,
    ) -> Option<&'a crate::css::custom_properties::CustomPropertyStore> {
        unsafe {
            store
                .cast::<crate::css::custom_properties::CustomPropertyStore>()
                .as_ref()
        }
    }
}

/// What the substitution of a keyframe value against an element read: the custom-property stores the element holds
/// and inherits from, held so that neither address names another store while a conversion made against them is kept,
/// and the generation of the custom property registrations.
struct KeyframeConversionInputs {
    substitution: Option<Arc<crate::css::custom_properties::CustomPropertyStore>>,
    inheritance: Option<Arc<crate::css::custom_properties::CustomPropertyStore>>,
    registration_generation: u64,
}

impl KeyframeConversionInputs {
    /// # Safety
    /// Each store of `stores` must be null or a live custom-property store.
    unsafe fn retain(stores: KeyframeStores, registration_generation: u64) -> Self {
        let retain = |store: *const std::ffi::c_void| {
            let store = store.cast::<crate::css::custom_properties::CustomPropertyStore>();
            // SAFETY: Guaranteed by the caller: a store lives in the Arc its holders count.
            (!store.is_null()).then(|| unsafe {
                Arc::increment_strong_count(store);
                Arc::from_raw(store)
            })
        };
        Self {
            substitution: retain(stores.substitution),
            inheritance: retain(stores.inheritance),
            registration_generation,
        }
    }

    /// Whether these are the inputs `stores` and `registration_generation` name.
    fn are(&self, stores: KeyframeStores, registration_generation: u64) -> bool {
        let address = |store: &Option<Arc<crate::css::custom_properties::CustomPropertyStore>>| {
            store
                .as_ref()
                .map_or(std::ptr::null(), Arc::as_ptr)
                .cast::<std::ffi::c_void>()
        };
        address(&self.substitution) == stores.substitution
            && address(&self.inheritance) == stores.inheritance
            && self.registration_generation == registration_generation
    }
}

/// A keyframe value an effect wrote, for the property it was written for, and the value it substituted to.
struct KeyframeConversion {
    written: RetainedStyleValueData,
    property: u16,
    root_custom_property_name: Box<[u16]>,
    converted: RetainedStyleValueData,
}

impl KeyframeConversion {
    fn converts(&self, property: u16, root_custom_property_name: &[u16], written: &RetainedStyleValueData) -> bool {
        self.written.pointer() == written.pointer()
            && self.property == property
            && *self.root_custom_property_name == *root_custom_property_name
    }
}

/// The keyframe values of the effects an element samples as they substituted against what the element held, which a
/// later sample reuses while what they read stands.
pub(crate) struct KeyframeConversions {
    inputs: KeyframeConversionInputs,
    conversions: Vec<KeyframeConversion>,
}

/// The conversions a sample reuses and those it makes.
pub(crate) struct KeyframeConversionCache {
    kept: Option<Arc<KeyframeConversions>>,
    reused: Vec<bool>,
    made: Vec<KeyframeConversion>,
}

impl KeyframeConversionCache {
    /// The cache of a sample against `stores`, reusing what `kept` holds where it was made against the same inputs.
    pub(crate) fn new(
        kept: Option<&Arc<KeyframeConversions>>,
        stores: KeyframeStores,
        registration_generation: u64,
    ) -> Self {
        let kept = kept
            .filter(|kept| kept.inputs.are(stores, registration_generation))
            .cloned();
        Self {
            reused: vec![false; kept.as_ref().map_or(0, |kept| kept.conversions.len())],
            kept,
            made: Vec::new(),
        }
    }

    /// What `written` substitutes to for `property`: what an earlier sample substituted it to where its substitution
    /// reads only the element's custom-property stores, else what `substitute` makes of it.
    fn convert(
        &mut self,
        property: u16,
        root_custom_property_name: &[u16],
        written: &RetainedStyleValueData,
        substitute: impl FnOnce() -> RetainedStyleValueData,
    ) -> RetainedStyleValueData {
        if !crate::css::style::RetainedState::keyframe_substitution_reads_only_stores(written.data()) {
            return substitute();
        }
        if let Some(kept) = &self.kept
            && let Some(index) = kept
                .conversions
                .iter()
                .position(|conversion| conversion.converts(property, root_custom_property_name, written))
        {
            self.reused[index] = true;
            return kept.conversions[index].converted.clone();
        }
        if let Some(made) = self
            .made
            .iter()
            .find(|conversion| conversion.converts(property, root_custom_property_name, written))
        {
            return made.converted.clone();
        }
        let converted = substitute();
        self.made.push(KeyframeConversion {
            written: written.clone(),
            property,
            root_custom_property_name: root_custom_property_name.into(),
            converted: converted.clone(),
        });
        converted
    }

    /// The conversions the next sample may reuse: those this one reused and made.
    ///
    /// # Safety
    /// Each store of `stores` must be null or a live custom-property store.
    pub(crate) unsafe fn finish(
        self,
        stores: KeyframeStores,
        registration_generation: u64,
    ) -> Option<Arc<KeyframeConversions>> {
        if self.made.is_empty() && self.reused.iter().all(|&reused| reused) {
            return self.kept;
        }
        let mut conversions = self.made;
        if let Some(kept) = &self.kept {
            conversions.extend(
                kept.conversions
                    .iter()
                    .zip(&self.reused)
                    .filter(|&(_, &reused)| reused)
                    .map(|(conversion, _)| KeyframeConversion {
                        written: conversion.written.clone(),
                        property: conversion.property,
                        root_custom_property_name: conversion.root_custom_property_name.clone(),
                        converted: conversion.converted.clone(),
                    }),
            );
        }
        if conversions.is_empty() {
            return None;
        }
        Some(Arc::new(KeyframeConversions {
            // SAFETY: Guaranteed by the caller.
            inputs: unsafe { KeyframeConversionInputs::retain(stores, registration_generation) },
            conversions,
        }))
    }
}

/// The endpoints selected for a custom property's current animation sample.
pub(crate) struct CustomPropertyInterval {
    interval_span: [CustomPropertyKeyframeLookup; 2],
    /// The final keyframe, where the effect accumulates its value with each iteration and the span doesn't hold it.
    accumulated_keyframe: Option<CustomPropertyKeyframeLookup>,
    /// Index of the effect in the sample's composite order.
    pub(crate) effect_index: usize,
    pub(crate) custom_name_id: u32,
    pub(crate) cyclic: [bool; 2],
    pub(crate) name: crate::css::retained_fly_string::RetainedUtf16FlyString,
    /// Written endpoint values; empty for neutral endpoints and for cached unregistered intervals.
    pub(crate) declared_values: [RetainedStyleValueData; 2],
    /// Fresh interval values awaiting cache insertion.
    pub(crate) values_to_retain: Option<[RetainedStyleValueData; 2]>,
}

impl CustomPropertyInterval {
    pub(crate) fn declaration_indices(&self) -> [usize; 2] {
        self.interval_span.map(|lookup| lookup.declaration_index)
    }
}

/// The custom properties the effects an element samples declare, each minted into the number the
/// animation core keys it by, with what the element's environment and the document's registry say
/// of it.
pub(crate) struct AnimatedCustomProperties {
    stores: KeyframeStores,
    names: Vec<crate::css::retained_fly_string::RetainedUtf16FlyString>,
    units: Vec<Vec<u16>>,
    pub(crate) intervals: Vec<CustomPropertyInterval>,
    pub(crate) registration_generation: u64,
    /// Whether any interval values are resolved afresh rather than retained across samples.
    pub(crate) has_uncached_interval_values: bool,
}

type Registry = crate::css::custom_properties::CustomPropertyRegistry;

impl AnimatedCustomProperties {
    /// The number a name animates under, minting one where it is new.
    fn mint(&mut self, name: &crate::css::retained_fly_string::RetainedUtf16FlyString) -> u32 {
        if let Some(index) = self.names.iter().position(|minted| minted == name) {
            return index as u32 + 1;
        }
        // SAFETY: the name owns one reference to a live fly string.
        self.units
            .push(match unsafe { ak::utf16_string_units(name.raw_word()) } {
                ak::Utf16StringUnits::Ascii(bytes) | ak::Utf16StringUnits::Latin1(bytes) => {
                    bytes.iter().map(|&unit| u16::from(unit)).collect()
                }
                ak::Utf16StringUnits::Utf16(units) => units.to_vec(),
            });
        self.names.push(name.clone());
        self.names.len() as u32
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    pub(crate) fn name(&self, name_id: u32) -> &crate::css::retained_fly_string::RetainedUtf16FlyString {
        &self.names[name_id as usize - 1]
    }

    fn units(&self, name_id: u32) -> &[u16] {
        &self.units[name_id as usize - 1]
    }

    fn initial_value(&self, registry: &Registry, name_id: u32) -> RetainedStyleValueData {
        registry.initial_value(self.units(name_id))
    }

    /// The value an animation of a name composes over: the element's own beneath this sample's
    /// animations, and otherwise the initial value.
    fn underlying_value(&self, registry: &Registry, name_id: u32) -> RetainedStyleValueData {
        unsafe { KeyframeStores::store(self.stores.base) }
            .and_then(|store| store.get(self.name(name_id).raw()))
            .map_or_else(|| self.initial_value(registry, name_id), |entry| entry.value.clone())
    }

    /// What a keyframe saying `inherit` takes: the whole environment the element inherits from,
    /// which makes `inherit` on a name registered `inherits: false` take the parent's value, and
    /// otherwise the initial value.
    fn inherited_value(&self, registry: &Registry, name_id: u32) -> RetainedStyleValueData {
        unsafe { KeyframeStores::store(self.stores.inheritance) }
            .and_then(|store| store.get(self.name(name_id).raw()))
            .map_or_else(|| self.initial_value(registry, name_id), |entry| entry.value.clone())
    }

    /// The buffers the evaluation indexes by name number: what an animation of each name composes
    /// over, and what a keyframe saying `initial` takes.
    pub(crate) fn underlying_and_initial_values(
        &self,
        registry: &Registry,
    ) -> (Vec<RetainedStyleValueData>, Vec<RetainedStyleValueData>) {
        (1..=self.names.len() as u32)
            .map(|name_id| {
                (
                    self.underlying_value(registry, name_id),
                    self.initial_value(registry, name_id),
                )
            })
            .unzip()
    }

    /// The computed value of one resolved custom-property declaration: the value its source names,
    /// computed against a registration's syntax in the element's computation context, which is
    /// what gives a registered name its typed interpolation, and as written otherwise. And what
    /// computing it read of that context.
    pub(crate) fn computed_value(
        &self,
        registry: &Registry,
        property: &ResolvedAnimationProperty,
        finalization: &crate::css::custom_properties::CustomPropertyFinalization<'_>,
    ) -> (
        RetainedStyleValueData,
        crate::css::custom_properties::RegisteredValueReads,
    ) {
        let name_id = property.custom_name_id;
        let value = match property.value_source {
            FfiAnimationSpecifiedValueSource::Inherited => self.inherited_value(registry, name_id),
            FfiAnimationSpecifiedValueSource::Initial => self.initial_value(registry, name_id),
            FfiAnimationSpecifiedValueSource::Underlying => self.underlying_value(registry, name_id),
            FfiAnimationSpecifiedValueSource::Value => property.value.clone(),
        };
        if !registry.name_has_syntax(self.units(name_id)) {
            return (value, Default::default());
        }
        // SAFETY: The sample keeps the name alive while it is retained for the lookup.
        let name = unsafe { ak::Utf16FlyString::from_raw_borrowed(self.name(name_id).raw()) };
        registry
            .finalize_custom_property_value(
                unsafe { KeyframeStores::store(self.stores.inheritance) },
                name.raw_identity(),
                &name,
                CustomPropertyValueToFinalize::StyleValue(value),
                finalization,
            )
            .unwrap_or_else(|fallback| (fallback, Default::default()))
    }
}

/// The declarations of the effects an element samples, resolved, and what resolving them read.
pub(crate) struct PublishedAnimationDeclarations {
    pub(crate) resolved: Box<ResolvedAnimationDeclarations>,
    pub(crate) custom_properties: AnimatedCustomProperties,
    /// The `SUBSTITUTION_MARK_*` bits of what the values and easings substituted against the
    /// element held.
    pub(crate) substitution_marks: u8,
}

#[derive(Clone, Copy)]
struct CustomPropertyKeyframeLookup {
    keyframe_index: usize,
    declaration_index: usize,
}

/// Build a sequence of lookups for each custom property, in keyframe order.
fn build_custom_property_keyframe_lookups(
    effect: &PublishedEffect,
    custom_properties: &mut AnimatedCustomProperties,
) -> BTreeMap<u32, Vec<CustomPropertyKeyframeLookup>> {
    let mut property_lookups = BTreeMap::<_, Vec<_>>::new();
    let mut declaration_index = 0;
    for (keyframe_index, keyframe) in effect.keyframes().iter().enumerate() {
        for declaration in effect.custom_declarations_of(keyframe) {
            let name_id = custom_properties.mint(&declaration.name);

            property_lookups
                .entry(name_id)
                .or_default()
                .push(CustomPropertyKeyframeLookup {
                    keyframe_index,
                    declaration_index,
                });

            declaration_index += 1;
        }
    }
    property_lookups
}

fn select_custom_property_interval_span(
    effect: &PublishedEffect,
    keyframe_lookups: &[CustomPropertyKeyframeLookup],
    current_key: f64,
) -> [CustomPropertyKeyframeLookup; 2] {
    let first_lookup = keyframe_lookups[0];
    let first_composite = effect.composite_of(&effect.keyframes()[first_lookup.keyframe_index]);
    let first_value = &effect.custom_declaration_at(first_lookup.declaration_index).value;

    let can_use_constant_interpolation = !matches!(first_value, KeyframeValue::ElementValue)
        && keyframe_lookups.iter().all(|lookup| {
            let composite = effect.composite_of(&effect.keyframes()[lookup.keyframe_index]);
            let value = &effect.custom_declaration_at(lookup.declaration_index).value;
            composite == first_composite && value == first_value
        });

    // When declared values and composite operations are equal, use the same endpoints
    // across all intervals so discrete properties reuse their retained values.
    let (start, end) = if can_use_constant_interpolation {
        (0, keyframe_lookups.len() - 1)
    } else {
        keyframe_interval(keyframe_lookups.len(), current_key, |index| {
            effect.keyframes()[keyframe_lookups[index].keyframe_index].key
        })
    };

    [keyframe_lookups[start], keyframe_lookups[end]]
}

/// Select contributing intervals in effect order, before substituting or retaining their values.
fn select_contributing_custom_property_intervals(
    selected: &[SelectedEffect<'_>],
    custom_properties: &mut AnimatedCustomProperties,
    registry: &Registry,
    is_important: impl Fn(usize) -> bool,
) -> Vec<Vec<CustomPropertyInterval>> {
    let mut intervals_by_effect = Vec::with_capacity(selected.len());
    // NB: A replacing interval hides lower effects for its property. Neutral and additive
    //     endpoints keep the intervals whose underlying values they need.
    let mut replaced_names = HashSet::new();
    for (effect_index, selection) in selected.iter().enumerate().rev() {
        let effect = selection.effect;
        let mut intervals = Vec::new();
        for (name_id, keyframe_lookups) in build_custom_property_keyframe_lookups(effect, custom_properties) {
            if keyframe_lookups.len() < 2
                || (!effect.is_transition() && is_important(custom_properties.name(name_id).raw()))
            {
                continue;
            }
            if replaced_names.contains(&name_id) {
                continue;
            }
            let interval_span = select_custom_property_interval_span(effect, &keyframe_lookups, selection.current_key);
            let interpolable = registry.name_has_interpolable_syntax(custom_properties.units(name_id));
            let accumulated_keyframe = keyframe_lookups.last().copied().filter(|lookup| {
                interpolable
                    && effect.description().accumulates_iterations()
                    && lookup.declaration_index != interval_span[1].declaration_index
                    // NB: A single selected endpoint has no value plan, and must not get one from this keyframe.
                    && interval_span[0].keyframe_index != interval_span[1].keyframe_index
            });
            let accumulates_underlying = accumulated_keyframe.is_some_and(|lookup| {
                matches!(
                    effect.custom_declaration_at(lookup.declaration_index).value,
                    KeyframeValue::ElementValue
                )
            });
            let replaces_underlying = !accumulates_underlying
                && interval_span.iter().all(|lookup| {
                    let composite_replaces = !interpolable
                        || effect.composite_of(&effect.keyframes()[lookup.keyframe_index])
                            == FfiCompositeOperation::Replace;
                    let has_declared_value = matches!(
                        effect.custom_declaration_at(lookup.declaration_index).value,
                        KeyframeValue::Declared(_)
                    );
                    composite_replaces && has_declared_value
                });
            // NB: A single selected endpoint has no value plan, so it cannot hide lower effects.
            if replaces_underlying && interval_span[0].keyframe_index != interval_span[1].keyframe_index {
                replaced_names.insert(name_id);
            }
            intervals.push(CustomPropertyInterval {
                interval_span,
                accumulated_keyframe,
                effect_index,
                custom_name_id: name_id,
                cyclic: [false; 2],
                name: custom_properties.name(name_id).clone(),
                declared_values: interval_span.map(|lookup| {
                    match &effect.custom_declaration_at(lookup.declaration_index).value {
                        KeyframeValue::Declared(value) => value.clone(),
                        _ => RetainedStyleValueData::none(),
                    }
                }),
                values_to_retain: None,
            });
        }
        intervals_by_effect.push(intervals);
    }
    intervals_by_effect.reverse();
    intervals_by_effect
}

/// Resolve the declarations of the effects an element samples from their descriptions: each
/// keyframe's easing and each value written as a token stream substituted against the element, a
/// keyframe holding the element's own value given it, and every custom property minted into a
/// number. The random caching keys a value needs that are not drawn yet go to `random_requests`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_published_animation_declarations(
    engine: &crate::css::style::StyleEngine,
    node: crate::css::style::tree::StyleNodeID,
    pseudo: Option<u8>,
    selected: &[SelectedEffect<'_>],
    longhands: crate::css::style::ViewLonghands<'_>,
    stores: KeyframeStores,
    writing_mode: u8,
    direction: u8,
    important_property_bitmap: &[u8],
    conversions: &std::cell::RefCell<KeyframeConversionCache>,
    random_requests: &std::cell::RefCell<Vec<crate::css::style::random_bases::RandomBaseRequest>>,
) -> PublishedAnimationDeclarations {
    use crate::animations::keyframes::KeyframeEasing;
    use crate::css::style::effect_descriptions::easing_from_computed_timing_function;
    let registry = engine.custom_property_registry();
    let mut custom_properties = AnimatedCustomProperties {
        stores,
        names: Vec::new(),
        units: Vec::new(),
        intervals: Vec::new(),
        registration_generation: engine.custom_property_registration_generation(),
        has_uncached_interval_values: false,
    };
    let substitution_marks = std::cell::Cell::new(0_u8);
    let style_query_references = std::cell::RefCell::new(None);
    let substitute = |property, root_name: &[u16], written: &RetainedStyleValueData| {
        substitution_marks.set(substitution_marks.get() | substitution_marks_of(written.data()));
        conversions.borrow_mut().convert(property, root_name, written, || {
            engine.substitute_keyframe_value(
                node,
                pseudo,
                stores.substitution,
                stores.inheritance,
                property,
                root_name,
                written,
                &style_query_references,
                Some(random_requests),
            )
        })
    };
    let mut keyframes = Vec::new();
    let mut easings = Vec::new();
    let mut effects = Vec::new();
    let mut declarations = Vec::new();
    let mut base_urls = Vec::new();
    let important_names = std::cell::LazyCell::new(|| longhands.important_custom_property_names(engine));
    let intervals_by_effect =
        select_contributing_custom_property_intervals(selected, &mut custom_properties, registry, |name| {
            important_names.contains(&name)
        });
    for (selection, intervals) in selected.iter().zip(intervals_by_effect) {
        let effect = selection.effect;
        let is_transition = effect.is_transition();
        let style_sheet_resource_context = match effect.resource_context() {
            None => FfiAnimationStyleSheetResourceContext {
                base_url: std::ptr::null(),
                base_url_length: 0,
                has_value: false,
                origin_clean: false,
            },
            Some(resource_context) => {
                base_urls.push(std::sync::Arc::clone(&resource_context.base_url));
                FfiAnimationStyleSheetResourceContext {
                    base_url: resource_context.base_url.as_ptr(),
                    base_url_length: resource_context.base_url.len(),
                    has_value: true,
                    origin_clean: resource_context.origin_clean,
                }
            }
        };
        let first_keyframe_index = keyframes.len();
        for keyframe in effect.keyframes() {
            let keyframe_index = keyframes.len();
            keyframes.push((keyframe.key, effect.composite_of(keyframe)));
            // A keyframe's own easing written as a value substitutes against the element; one that
            // resolves to no easing runs its animation's, as does one that declares none.
            let written_easing = match &keyframe.easing {
                KeyframeEasing::Value(written) => Some(written),
                KeyframeEasing::None | KeyframeEasing::Easing(_) => None,
            };
            let substituted_easing = written_easing.and_then(|written| {
                let substituted;
                let mut value = written.data();
                if matches!(value, StyleValueData::Unresolved { .. }) {
                    substituted = substitute(
                        crate::css::property_metadata::property_id::ANIMATION_TIMING_FUNCTION,
                        &[],
                        written,
                    );
                    value = substituted.data();
                }
                if let StyleValueData::ValueList { values, .. } = value {
                    value = values.as_slice().first()?.data();
                }
                easing_from_computed_timing_function(value)
            });
            easings.push(match (&keyframe.easing, substituted_easing) {
                (KeyframeEasing::Easing(easing), _) => easing.clone(),
                (_, Some(substituted_easing)) => substituted_easing,
                (_, None) => effect.default_easing(),
            });
            let keyframe_declarations = effect.declarations_of(keyframe);
            // The values of the shorthands written with arbitrary substitution functions that this keyframe's
            // longhands pend the substitution of, each already standing for its longhands.
            let mut substituted_shorthand_values: Vec<*const StyleValueData> = Vec::new();
            for declaration in keyframe_declarations.clone() {
                let (value, use_initial) = match &declaration.value {
                    KeyframeValue::ElementValue => {
                        let Some(value) = longhands.handle(declaration.property_id) else {
                            continue;
                        };
                        (value.clone_retained(), true)
                    }
                    KeyframeValue::Declared(value) => match value.data() {
                        // https://drafts.csswg.org/css-values-5/#pending-substitution-value
                        // The longhands of a shorthand written with an arbitrary substitution function take their
                        // parts of its value once it substitutes, so the shorthand stands for them.
                        StyleValueData::PendingSubstitution { .. } => {
                            // NB: The longhands of a shorthand nested in the one written (`background-position` in
                            //     `background`) pend the nested shorthand's pending value in turn.
                            fn written_shorthand_value(value: &RetainedStyleValueData) -> &RetainedStyleValueData {
                                match value.data() {
                                    StyleValueData::PendingSubstitution {
                                        original_shorthand_value,
                                        ..
                                    } => written_shorthand_value(original_shorthand_value),
                                    _ => value,
                                }
                            }
                            let original_shorthand_value = written_shorthand_value(value);
                            let original = original_shorthand_value.pointer();
                            if substituted_shorthand_values.contains(&original) {
                                continue;
                            }
                            substituted_shorthand_values.push(original);
                            let pending_longhands = keyframe_declarations
                                .clone()
                                .filter(|candidate| {
                                    matches!(&candidate.value, KeyframeValue::Declared(written)
                                        if matches!(written.data(), StyleValueData::PendingSubstitution { .. })
                                            && written_shorthand_value(written).pointer() == original)
                                })
                                .map(|candidate| candidate.property_id)
                                .collect::<Vec<_>>();
                            // NB: A later declaration may have replaced some of the written shorthand's longhands,
                            //     so this takes the smallest shorthand with the pending longhands whose grammar
                            //     parses the substituted value (`border` rather than `border-width` for
                            //     `border: 2px solid` where only the widths still pend).
                            // https://drafts.csswg.org/css-values-5/#invalid-at-computed-value-time
                            let Some((shorthand, value)) =
                                crate::css::property_metadata::shorthands_with_leaf_longhands(&pending_longhands)
                                    .into_iter()
                                    .map(|shorthand| (shorthand, substitute(shorthand, &[], original_shorthand_value)))
                                    .find(|(_, value)| !matches!(value.data(), StyleValueData::GuaranteedInvalid))
                            else {
                                continue;
                            };
                            // NB: Only the longhands that still pend the shorthand's value take their parts of it; a
                            //     later declaration in the keyframe replaced the others.
                            crate::css::style_compute::expand_shorthands_with(
                                shorthand,
                                &value,
                                false,
                                &mut |longhand, data, _| {
                                    if pending_longhands.contains(&longhand) {
                                        declarations.push(AnimationDeclaration {
                                            keyframe_index,
                                            property_id: longhand,
                                            custom_name_id: 0,
                                            custom_is_inherited: false,
                                            value: data.clone_retained(),
                                            style_sheet_resource_context,
                                            use_initial: false,
                                            is_transition,
                                        });
                                    }
                                },
                            );
                            continue;
                        }
                        StyleValueData::Unresolved { .. } => {
                            let value = substitute(declaration.property_id, &[], value);
                            // https://drafts.csswg.org/css-values-5/#invalid-at-computed-value-time
                            if matches!(value.data(), StyleValueData::GuaranteedInvalid) {
                                continue;
                            }
                            (value, false)
                        }
                        _ => (value.clone_retained(), false),
                    },
                };
                declarations.push(AnimationDeclaration {
                    keyframe_index,
                    property_id: declaration.property_id,
                    custom_name_id: 0,
                    custom_is_inherited: false,
                    value,
                    style_sheet_resource_context,
                    use_initial,
                    is_transition,
                });
            }
        }
        for mut interval in intervals {
            let name_id = interval.custom_name_id;
            let name = custom_properties.units(name_id);
            let (retained_interval_values, can_retain_interval_values) = effect
                .retained_custom_property_interval_values(
                    interval.declaration_indices(),
                    registry.name_has_interpolable_syntax(name),
                );
            let has_retained_values = retained_interval_values.is_some();
            let mut value_of = |lookup: CustomPropertyKeyframeLookup| {
                let declaration = effect.custom_declaration_at(lookup.declaration_index);
                match &declaration.value {
                    KeyframeValue::ElementValue => custom_properties.underlying_value(registry, name_id),
                    // A custom property's value is a token stream; only the substitution functions
                    // in it resolve against the element.
                    KeyframeValue::Declared(value) if holds_arbitrary_substitution(value.data()) => {
                        substitute(crate::css::property_metadata::property_id::CUSTOM, name, value)
                    }
                    KeyframeValue::Declared(value) => value.clone_retained(),
                }
            };
            let interval_values = match retained_interval_values {
                Some(values) => values,
                None => interval.interval_span.map(&mut value_of),
            };
            let accumulated_value = interval.accumulated_keyframe.map(|lookup| (lookup, value_of(lookup)));
            // SAFETY: The sample keeps the name alive while it is retained for the lookup.
            let interned_name = unsafe { ak::Utf16FlyString::from_raw_borrowed(custom_properties.name(name_id).raw()) };
            let custom_is_inherited = registry.name_inherits(&interned_name);
            interval.values_to_retain =
                (can_retain_interval_values && !has_retained_values).then(|| interval_values.clone());
            if has_retained_values && !registry.is_registered(&interned_name) {
                interval.declared_values.fill(RetainedStyleValueData::none());
            }
            for (lookup, value) in interval
                .interval_span
                .into_iter()
                .zip(interval_values)
                .chain(accumulated_value)
            {
                let declaration = effect.custom_declaration_at(lookup.declaration_index);
                declarations.push(AnimationDeclaration {
                    keyframe_index: first_keyframe_index + lookup.keyframe_index,
                    property_id: crate::css::property_metadata::property_id::CUSTOM,
                    custom_name_id: name_id,
                    custom_is_inherited,
                    value,
                    style_sheet_resource_context,
                    use_initial: matches!(declaration.value, KeyframeValue::ElementValue),
                    is_transition,
                });
            }
            custom_properties.has_uncached_interval_values |= !can_retain_interval_values;
            custom_properties.intervals.push(interval);
        }
        effects.push(EffectKeyframes {
            first_keyframe_index,
            keyframe_count: keyframes.len() - first_keyframe_index,
            smil_base_value: effect
                .description()
                .keyframe_set
                .as_ref()
                .and_then(|set| set.smil_base_value()),
            result_of_transition: is_transition,
        });
    }
    let keyframes = keyframes
        .into_iter()
        .zip(easings)
        .map(|((key, composite), easing)| AnimationKeyframePlan { key, easing, composite })
        .collect();
    let below_author_styles = std::cell::LazyCell::new(|| engine.cascade_below_author_styles(node, pseudo, longhands));
    let declared_below_author_styles = |property| {
        below_author_styles.declared_value(property, &|property, written| substitute(property, &[], written))
    };
    let mut resolved = resolve_animation_declarations(
        &declarations,
        &effects,
        keyframes,
        writing_mode,
        direction,
        important_property_bitmap,
        &declared_below_author_styles,
    );
    resolved.uses_tree_counting_function |= style_query_references
        .into_inner()
        .as_ref()
        .is_some_and(|dependencies| dependencies.sibling_position);
    resolved._base_urls = base_urls;
    engine.want_first_available_font_loads_for(node, pseudo, resolved.font_metric_reads);
    PublishedAnimationDeclarations {
        resolved: Box::new(resolved),
        custom_properties,
        substitution_marks: substitution_marks.get(),
    }
}

/// Whether a token stream holds an arbitrary-substitution function, which resolves against the
/// element: the host's `UnresolvedStyleValue::contains_arbitrary_substitution_function`.
fn holds_arbitrary_substitution(value: &StyleValueData) -> bool {
    matches!(
        value,
        StyleValueData::Unresolved(unresolved) if unresolved.presence().has_any()
    )
}

struct AnimationPreparationKey {
    /// The descriptions of the effects the preparation was made from, which it holds, so that no other description
    /// can take the place of one.
    effects: Box<[std::sync::Arc<crate::css::style::effect_descriptions::EffectDescription>]>,
    /// The custom-property environments a preparation that substituted keyframe values against the
    /// element was made under, which it holds for only as long as they stand.
    custom_property_environments: Option<[u64; 2]>,
}

impl AnimationPreparationKey {
    fn matches(&self, sampled: &[SampledAnimationEffect], custom_property_environments: [u64; 2]) -> bool {
        self.effects.len() == sampled.len()
            && self
                .effects
                .iter()
                .zip(sampled)
                .all(|(effect, sampled)| std::sync::Arc::ptr_eq(effect, &sampled.description))
            && self
                .custom_property_environments
                .is_none_or(|environments| environments == custom_property_environments)
    }
}

pub(crate) struct PreparedAnimationBatch {
    key: AnimationPreparationKey,
    resolved: ResolvedAnimationDeclarations,
    keyframes_by_value: Vec<Vec<AnimationKeyframeValue>>,
    /// The context the preparation was made in, without the current color, which each sample
    /// reads from its own working set.
    context: FfiAnimationContext<'static>,
}

impl PreparedAnimationBatch {
    /// Whether the preparation substituted keyframe values against the element's custom properties.
    pub(crate) fn reads_custom_properties(&self) -> bool {
        self.key.custom_property_environments.is_some()
    }

    /// Replace cyclic intervals' keyframe values and report whether recomposition is needed.
    pub(crate) fn replace_cyclic_custom_property_endpoints(
        &mut self,
        intervals: &[CustomPropertyInterval],
        registry: &Registry,
        inherited: Option<&crate::css::custom_properties::CustomPropertyStore>,
    ) -> bool {
        let mut has_cyclic_interval = false;
        for interval in intervals {
            if !interval.cyclic.contains(&true) {
                continue;
            }
            // SAFETY: The interval retains the name while it is borrowed for the lookup.
            let name = unsafe { ak::Utf16FlyString::from_raw_borrowed(interval.name.raw()) };
            let registered = registry.is_registered(&name);
            let fallback = registry.invalid_at_computed_value_time(&interval.name, inherited);
            for (plan, keyframes) in self.resolved.value_plans.iter().zip(&mut self.keyframes_by_value) {
                if plan.custom_name_id != interval.custom_name_id || plan.effect_index != interval.effect_index {
                    continue;
                }
                // NB: Custom-property plans contain only the selected interval's two endpoints.
                //     The final keyframe follows them where the effect accumulates it.
                let keyframes = &mut keyframes[..interval.cyclic.len()];
                // AD-HOC: Compose a registered custom property's selected interval as unset if it has a cyclic endpoint
                //         and two explicit keyframe values, matching Chromium. Keep unset as a marker until all effects
                //         are composed so later additive effects do not add the inherited or initial value.
                let fallback = if registered && keyframes.iter().all(|keyframe| !keyframe.is_implicit) {
                    RetainedStyleValueData::shared_keyword(crate::css::css_enums::keyword::UNSET)
                } else {
                    &fallback
                };
                for (keyframe, cyclic) in keyframes.iter_mut().zip(interval.cyclic) {
                    if cyclic || registered {
                        keyframe.value = fallback.clone();
                    }
                }
            }
            has_cyclic_interval = true;
        }
        has_cyclic_interval
    }
}

// SAFETY: A prepared batch is immutable while shared: sampling reads its plans and copies
// its context. The raw pointers its resolved declarations hold name the base URLs and random
// sharing values those declarations retain for the batch's lifetime. An animated overlay caches
// one behind an `Arc`, and an installed overlay is reachable from the computed catalog that every
// evaluation worker borrows; nothing but the animation round, which runs on the engine's thread
// between evaluation passes, ever constructs, replaces or reads one.
unsafe impl Send for PreparedAnimationBatch {}
unsafe impl Sync for PreparedAnimationBatch {}

/// Whether an animated overlay already holds the endpoint preparation for the `sampled` effects
/// under the custom-property environments a sample reads.
pub(crate) fn animation_preparation_matches(
    overlay: Option<&crate::css::animated_overlay::AnimatedOverlay>,
    sampled: &[SampledAnimationEffect],
    custom_property_environments: [u64; 2],
) -> bool {
    overlay
        .and_then(|overlay| overlay.animation_preparation.as_ref())
        .is_some_and(|preparation| preparation.key.matches(sampled, custom_property_environments))
}

fn snap_animated_border_width(
    property_id: u16,
    value: RetainedStyleValueData,
    device_pixels_per_css_pixel: f64,
) -> RetainedStyleValueData {
    use crate::css::property_metadata::property_id as prop;
    // https://drafts.csswg.org/css-backgrounds/#border-width
    // Computed value: absolute length, snapped as a border width
    // NB: An animated value is a computed value too, so it is snapped like one.
    if !matches!(
        property_id,
        prop::BORDER_BOTTOM_WIDTH
            | prop::BORDER_LEFT_WIDTH
            | prop::BORDER_RIGHT_WIDTH
            | prop::BORDER_TOP_WIDTH
            | prop::COLUMN_RULE_WIDTH
            | prop::OUTLINE_WIDTH
            | prop::ROW_RULE_WIDTH
    ) || device_pixels_per_css_pixel <= 0.0
    {
        return value;
    }
    snap_animated_line_width(value, device_pixels_per_css_pixel)
}

/// Snaps an animated line width, or each line width of a gap decoration width list.
fn snap_animated_line_width(value: RetainedStyleValueData, device_pixels_per_css_pixel: f64) -> RetainedStyleValueData {
    match value.optional_data() {
        Some(StyleValueData::ValueList {
            values,
            separator,
            collapsible,
        }) => RetainedStyleValueData::from_owned(StyleValueData::ValueList {
            values: RetainedStyleValueDataList::from_retained_values(
                values
                    .as_slice()
                    .iter()
                    .map(|value| snap_animated_line_width(value.clone(), device_pixels_per_css_pixel))
                    .collect(),
            ),
            separator: *separator,
            collapsible: *collapsible,
        }),
        Some(StyleValueData::Function(function_payload)) => {
            RetainedStyleValueData::from_owned(StyleValueData::Function(crate::css::style_value::StyleValueBox::new(
                crate::css::style_value::FunctionPayload {
                    name: function_payload.name.clone(),
                    value: snap_animated_line_width(function_payload.value.clone(), device_pixels_per_css_pixel),
                },
            )))
        }
        Some(StyleValueData::Length { value: length, unit })
            if *unit == crate::css::style_compute::px_length_unit() && *length >= 0.0 =>
        {
            let snapped = crate::css::style_compute::snap_a_length_as_a_border_width(
                device_pixels_per_css_pixel,
                crate::css::css_pixels::CssPixels::nearest_value_for(*length),
            )
            .to_double();
            retained_length(snapped, *unit)
        }
        _ => value,
    }
}

/// Complete the Rust-owned animation plan and compose every interval without
/// consulting C++ or the DOM. On the first sample this consumes the declarations and keyframe
/// values the batch carries. Later samples can reuse that preparation from the animated overlay.
/// Answers the final value of each custom property the effects animate, by the number it animates
/// under, in that order.
pub(crate) fn evaluate_animations(mut batch: ComputedAnimationBatch<'_>) -> Vec<(u32, RetainedStyleValueData)> {
    let preparation = prepare_animations(&mut batch);
    evaluate_prepared_animations(&preparation, &mut batch)
}

/// Complete or reuse the animation plan and prepare its keyframe values for evaluation.
pub(crate) fn prepare_animations(batch: &mut ComputedAnimationBatch<'_>) -> Arc<PreparedAnimationBatch> {
    let ComputedAnimationBatch {
        context: sample_context,
        sampled_effects: sampled,
        custom_property_environments,
        cache_preparation,
        preparation_reads_custom_property_environments,
        preparation_inputs,
        overlay,
        ..
    } = batch;
    let preparation = overlay
        .animation_preparation
        .as_ref()
        .filter(|preparation| preparation.key.matches(sampled, *custom_property_environments))
        .cloned()
        .unwrap_or_else(|| {
            let AnimationPreparationInputs {
                mut resolved,
                computed_keyframe_values,
            } = preparation_inputs
                .take()
                .expect("a sample without a matching preparation carries its inputs");
            assert_eq!(computed_keyframe_values.len(), resolved.properties.len());
            let keyframes_by_value = resolved
                .value_plans
                .iter()
                .map(|plan| {
                    // NB: Keep the computed base alongside the keyframes for subsequent samples.
                    if let Some(index) = plan.smil_base_index {
                        resolved.properties[index].value = computed_keyframe_values[index].clone();
                    }
                    plan.property_indices
                        .iter()
                        .map(|&property_index| AnimationKeyframeValue {
                            keyframe: resolved.properties[property_index].keyframe_index,
                            value: computed_keyframe_values[property_index].clone(),
                            is_implicit: resolved.properties[property_index].is_implicit,
                        })
                        .collect()
                })
                .collect();
            std::sync::Arc::new(PreparedAnimationBatch {
                key: AnimationPreparationKey {
                    effects: sampled.iter().map(|sampled| sampled.description.clone()).collect(),
                    custom_property_environments: preparation_reads_custom_property_environments
                        .then_some(*custom_property_environments),
                },
                resolved: *resolved,
                keyframes_by_value,
                context: FfiAnimationContext {
                    allow_discrete: sample_context.allow_discrete,
                    allow_keyword_size_interpolation: sample_context.allow_keyword_size_interpolation,
                    current_color: None,
                    length_resolution_context: sample_context.length_resolution_context,
                    has_transform_reference_box: sample_context.has_transform_reference_box,
                    transform_reference_box_width: sample_context.transform_reference_box_width,
                    transform_reference_box_height: sample_context.transform_reference_box_height,
                },
            })
        });
    if *cache_preparation {
        overlay.animation_preparation = Some(preparation.clone());
    } else {
        overlay.animation_preparation = None;
    }
    preparation
}

pub(crate) fn evaluate_prepared_animations(
    preparation: &PreparedAnimationBatch,
    batch: &mut ComputedAnimationBatch<'_>,
) -> Vec<(u32, RetainedStyleValueData)> {
    let ComputedAnimationBatch {
        context: sample_context,
        device_pixels_per_css_pixel,
        sampled_effects: sampled,
        underlying_longhands,
        overlay,
        custom_underlying_values,
        custom_initial_values,
        ..
    } = batch;
    let resolved = &preparation.resolved;
    let context = FfiAnimationContext {
        current_color: sample_context.current_color,
        has_transform_reference_box: sample_context.has_transform_reference_box,
        transform_reference_box_width: sample_context.transform_reference_box_width,
        transform_reference_box_height: sample_context.transform_reference_box_height,
        ..preparation.context
    };

    // https://www.w3.org/TR/web-animations-1/#effect-stacks
    // NB: Inputs arrive in composite order. Keep each result as the underlying value for the
    //     next effect affecting the same property.
    let mut custom_final_values = std::collections::BTreeMap::<u32, RetainedStyleValueData>::new();
    let mut previous_values = Vec::<(u16, u32, RetainedStyleValueData)>::with_capacity(resolved.value_plans.len());
    let mut first_smil_transform = None;
    for (plan, keyframes) in resolved.value_plans.iter().zip(&preparation.keyframes_by_value) {
        assert!(plan.effect_index < sampled.len());
        let (underlying, initial) = if plan.custom_name_id != 0 {
            let custom_index = (plan.custom_name_id - 1) as usize;
            (
                custom_underlying_values[custom_index].optional_data(),
                custom_initial_values[custom_index].optional_data(),
            )
        } else {
            let underlying = match plan.smil_base_index {
                Some(index) => resolved.properties[index].value.optional_data(),
                None => underlying_longhands
                    .handle(plan.property_id)
                    .expect("an animated longhand must have an underlying computed value")
                    .optional_data(),
            };
            (underlying, crate::css::style_compute::initial_value(plan.property_id))
        };
        let accumulates_sampled_value = sampled[plan.effect_index]
            .description
            .keyframe_set
            .as_ref()
            .is_some_and(|set| set.smil_accumulate());
        let input = AnimationValueInput {
            accumulated_iterations: if accumulates_sampled_value {
                0.0
            } else {
                sampled[plan.effect_index].accumulated_iterations
            },
            smil_additive: sampled[plan.effect_index]
                .description
                .keyframe_set
                .as_ref()
                .is_some_and(|set| set.smil_additive()),
            property_id: plan.property_id,
            custom_name_id: plan.custom_name_id,
            result_of_transition: plan.result_of_transition,
            underlying,
            initial,
            current_key: sampled[plan.effect_index].current_key,
            keyframes,
            keyframe_plans: &resolved.keyframes,
        };
        let previous_value = previous_values
            .iter()
            .rev()
            .find(|(property_id, custom_name_id, _)| {
                *property_id == input.property_id && *custom_name_id == input.custom_name_id
            })
            .and_then(|(_, _, value)| value.optional_data());
        let sample = &sampled[plan.effect_index];
        if let Some(set) = &sample.description.keyframe_set
            && let Some(transform) = set.smil_transform()
        {
            let sampled_transform = transform.sample(
                set,
                sample.current_key,
                sample.accumulated_iterations,
                first_smil_transform,
            );
            let value = sampled_transform.style_value();
            let value = if set.has_additive_keyframe()
                && let Some(base) = previous_value.or(underlying)
                && let Some(sum) = composite_transform_list(&context, base, &value, FfiCompositeOperation::Add)
            {
                if transform_list_values(base).is_some_and(|(items, _, _)| items.is_empty()) {
                    first_smil_transform = Some(sampled_transform);
                }
                RetainedStyleValueData::from_owned(sum)
            } else {
                first_smil_transform = Some(sampled_transform);
                RetainedStyleValueData::from_arc(value)
            };
            previous_values.push((input.property_id, 0, value.clone()));
            overlay.set_owned(input.property_id, value, false, false);
            continue;
        }
        let mut result = evaluate_animation_value(&context, &input, previous_value);
        let count = sampled[plan.effect_index].accumulated_iterations;
        if accumulates_sampled_value
            && count > 0.0
            && let Some(value) = &result.value
            && let Some(last) = keyframes.last().and_then(|frame| frame.value.optional_data())
            && let Some(sum) = accumulate_smil_value(&context, value.data(), last, count)
        {
            result.value = Some(sum);
        }
        if !result.apply {
            assert!(result.value.is_none());
            continue;
        }
        if input.custom_name_id != 0 {
            if let Some(value) = result.value {
                previous_values.push((input.property_id, input.custom_name_id, value.clone()));
                custom_final_values.insert(input.custom_name_id, value);
            }
            continue;
        }
        if let Some(value) = result.value {
            previous_values.push((input.property_id, input.custom_name_id, value.clone()));
            let value = snap_animated_border_width(input.property_id, value, *device_pixels_per_css_pixel);
            overlay.set_owned(input.property_id, value, false, input.result_of_transition);
        } else {
            let value = RetainedStyleValueData::from_owned(StyleValueData::Keyword {
                keyword: crate::css::css_enums::keyword::HIDDEN,
            });
            overlay.set_owned(
                crate::css::property_metadata::property_id::VISIBILITY,
                value,
                false,
                input.result_of_transition,
            );
        }
    }
    custom_final_values.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::easing::FfiEasingKind;

    #[test]
    fn preserves_lower_custom_property_effects_for_single_endpoint_intervals() {
        use crate::animations::easing::CompactEasing;
        use crate::animations::effect::AnimationEffectId;
        use crate::animations::keyframes::{
            CompositeOperationOrAuto, FINAL_KEY, KeyframeEasing, KeyframeProperty, KeyframeSet,
        };
        use crate::css::retained_fly_string::RetainedUtf16FlyString;
        use crate::css::style::effect_descriptions::{EffectAnimation, EffectDescription};

        let name = RetainedUtf16FlyString::from_utf16(&"--value".encode_utf16().collect::<Vec<_>>());
        let values = [1.0, 1.0, 2.0, 3.0, 4.0, 5.0]
            .map(|value| RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Number { value })));
        let keys = [0, FINAL_KEY, 0, 0, FINAL_KEY, FINAL_KEY];
        let effects = [(0, 2), (2, 4)].map(|(first_keyframe, keyframe_count)| {
            let keyframes = (first_keyframe..first_keyframe + keyframe_count)
                .map(|index| {
                    (
                        keys[index],
                        CompositeOperationOrAuto::Replace,
                        KeyframeEasing::None,
                        vec![(
                            KeyframeProperty::Custom(name.clone()),
                            KeyframeValue::Declared(values[index].clone()),
                        )],
                    )
                })
                .collect();
            PublishedEffect::new(Arc::new(EffectDescription {
                keyframe_set: Some(Arc::new(KeyframeSet::from_keyframes_as_given(keyframes))),
                animation: EffectAnimation::Animation(CompactEasing::Linear),
                ..EffectDescription::new(AnimationEffectId(u64::try_from(first_keyframe).unwrap()))
            }))
        });
        let registry = Registry::shared_empty();
        let mut custom_properties = AnimatedCustomProperties {
            stores: KeyframeStores {
                substitution: std::ptr::null(),
                base: std::ptr::null(),
                inheritance: std::ptr::null(),
            },
            names: Vec::new(),
            units: Vec::new(),
            intervals: Vec::new(),
            registration_generation: 0,
            has_uncached_interval_values: false,
        };

        #[expect(clippy::cast_precision_loss)]
        let final_key = FINAL_KEY as f64;
        for (current_key, expected_span, lower_count) in
            [(final_key / 2.0, [1, 2], 0), (final_key, [3, 3], 1), (-1.0, [0, 0], 1)]
        {
            let selected = effects
                .iter()
                .map(|effect| SelectedEffect { effect, current_key })
                .collect::<Vec<_>>();
            let intervals =
                select_contributing_custom_property_intervals(&selected, &mut custom_properties, registry, |_| false);
            assert_eq!(intervals[1][0].declaration_indices(), expected_span);
            assert_eq!(intervals[0].len(), lower_count, "lower effect count at {current_key}");
        }
    }

    #[test]
    fn resolves_keyframe_property_conflicts_as_one_batch() {
        use crate::css::property_metadata::property_id;
        let value = || RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Number { value: 1.0 }));
        let candidates = [
            AnimationPropertyConflictCandidate {
                custom_name_id: 0,
                custom_is_inherited: false,
                keyframe_index: 0,
                physical_property_id: property_id::BORDER_TOP_COLOR,
                source_property_id: property_id::BORDER,
                source_longhand_id: property_id::BORDER_TOP_COLOR,
                value: value(),
                style_sheet_resource_context: FfiAnimationStyleSheetResourceContext::empty(),
                use_initial: false,
                suppressed_by_important: false,
                is_transition: false,
            },
            AnimationPropertyConflictCandidate {
                custom_name_id: 0,
                custom_is_inherited: false,
                keyframe_index: 0,
                physical_property_id: property_id::BORDER_TOP_COLOR,
                source_property_id: property_id::BORDER_TOP,
                source_longhand_id: property_id::BORDER_TOP_COLOR,
                value: value(),
                style_sheet_resource_context: FfiAnimationStyleSheetResourceContext::empty(),
                use_initial: false,
                suppressed_by_important: false,
                is_transition: false,
            },
            AnimationPropertyConflictCandidate {
                custom_name_id: 0,
                custom_is_inherited: false,
                keyframe_index: 0,
                physical_property_id: property_id::BORDER_TOP_COLOR,
                source_property_id: property_id::BORDER_TOP_COLOR,
                source_longhand_id: property_id::BORDER_TOP_COLOR,
                value: value(),
                style_sheet_resource_context: FfiAnimationStyleSheetResourceContext::empty(),
                use_initial: false,
                suppressed_by_important: false,
                is_transition: false,
            },
            AnimationPropertyConflictCandidate {
                custom_name_id: 0,
                custom_is_inherited: false,
                keyframe_index: 0,
                physical_property_id: property_id::BORDER_TOP_COLOR,
                source_property_id: property_id::BORDER_TOP_COLOR,
                source_longhand_id: property_id::BORDER_TOP_COLOR,
                value: value(),
                style_sheet_resource_context: FfiAnimationStyleSheetResourceContext::empty(),
                use_initial: true,
                suppressed_by_important: false,
                is_transition: false,
            },
            AnimationPropertyConflictCandidate {
                custom_name_id: 0,
                custom_is_inherited: false,
                keyframe_index: 1,
                physical_property_id: property_id::BORDER_TOP_COLOR,
                source_property_id: property_id::BORDER,
                source_longhand_id: property_id::BORDER_TOP_COLOR,
                value: value(),
                style_sheet_resource_context: FfiAnimationStyleSheetResourceContext::empty(),
                use_initial: true,
                suppressed_by_important: false,
                is_transition: false,
            },
        ];
        let mut selected = [false; 5];
        let mut value_sources = [FfiAnimationSpecifiedValueSource::Value; 5];
        resolve_animation_property_conflicts(&candidates, &mut selected, &mut value_sources);
        assert_eq!(selected, [false, false, true, false, true]);
    }

    #[test]
    fn resolves_animation_css_wide_keywords() {
        use crate::css::property_metadata::property_id;
        use crate::css::style_compute::keyword;
        let keyword_value = |keyword| StyleValueData::Keyword { keyword };

        assert_eq!(
            animation_specified_value_source(
                &keyword_value(keyword::INHERIT),
                crate::css::property_metadata::property_is_inherited(property_id::MARGIN_LEFT)
            ),
            FfiAnimationSpecifiedValueSource::Inherited
        );
        assert_eq!(
            animation_specified_value_source(
                &keyword_value(keyword::UNSET),
                crate::css::property_metadata::property_is_inherited(property_id::COLOR)
            ),
            FfiAnimationSpecifiedValueSource::Inherited
        );
        assert_eq!(
            animation_specified_value_source(
                &keyword_value(keyword::UNSET),
                crate::css::property_metadata::property_is_inherited(property_id::MARGIN_LEFT)
            ),
            FfiAnimationSpecifiedValueSource::Initial
        );
        assert_eq!(
            animation_specified_value_source(
                &keyword_value(keyword::INITIAL),
                crate::css::property_metadata::property_is_inherited(property_id::COLOR)
            ),
            FfiAnimationSpecifiedValueSource::Initial
        );
        assert_eq!(
            animation_specified_value_source(
                &keyword_value(keyword::REVERT),
                crate::css::property_metadata::property_is_inherited(property_id::COLOR)
            ),
            FfiAnimationSpecifiedValueSource::Inherited
        );
        assert_eq!(
            animation_specified_value_source(
                &keyword_value(keyword::REVERT_LAYER),
                crate::css::property_metadata::property_is_inherited(property_id::COLOR)
            ),
            FfiAnimationSpecifiedValueSource::Underlying
        );
    }

    #[test]
    fn builds_property_specific_animation_plans() {
        use crate::css::property_metadata::property_id;

        let values = [
            StyleValueArc::new(StyleValueData::Number { value: 0.0 }),
            StyleValueArc::new(StyleValueData::Number { value: 0.5 }),
            StyleValueArc::new(StyleValueData::Number { value: 1.0 }),
        ];
        let declarations = [
            AnimationDeclaration {
                custom_name_id: 0,
                custom_is_inherited: false,
                keyframe_index: 0,
                property_id: property_id::OPACITY,
                value: RetainedStyleValueData::from_arc(values[0].clone()),
                style_sheet_resource_context: FfiAnimationStyleSheetResourceContext::empty(),
                use_initial: false,
                is_transition: false,
            },
            AnimationDeclaration {
                custom_name_id: 0,
                custom_is_inherited: false,
                keyframe_index: 1,
                property_id: property_id::COLOR,
                value: RetainedStyleValueData::from_arc(values[1].clone()),
                style_sheet_resource_context: FfiAnimationStyleSheetResourceContext::empty(),
                use_initial: false,
                is_transition: false,
            },
            AnimationDeclaration {
                custom_name_id: 0,
                custom_is_inherited: false,
                keyframe_index: 2,
                property_id: property_id::OPACITY,
                value: RetainedStyleValueData::from_arc(values[2].clone()),
                style_sheet_resource_context: FfiAnimationStyleSheetResourceContext::empty(),
                use_initial: false,
                is_transition: false,
            },
        ];
        let keyframes = [0, 50, 100]
            .map(|key| AnimationKeyframePlan {
                key,
                easing: Easing::default(),
                composite: FfiCompositeOperation::Replace,
            })
            .into();
        let effects = [EffectKeyframes {
            first_keyframe_index: 0,
            keyframe_count: 3,
            smil_base_value: None,
            result_of_transition: false,
        }];

        let resolved = resolve_animation_declarations(&declarations, &effects, keyframes, 0, 0, &[], &|_| None);
        assert_eq!(resolved.value_plans.len(), 1);
        let plan = &resolved.value_plans[0];
        assert_eq!(plan.property_id, property_id::OPACITY);
        assert_eq!(plan.property_indices.len(), 2);
        assert_eq!(resolved.properties[plan.property_indices[0]].keyframe_index, 0);
        assert_eq!(resolved.properties[plan.property_indices[1]].keyframe_index, 2);
    }

    #[test]
    fn retains_synthesized_pending_substitution_values() {
        let original = RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Number { value: 1.0 }));
        let pending = StyleValueArc::new(StyleValueData::PendingSubstitution {
            original_shorthand: crate::css::property_metadata::property_id::BORDER,
            original_shorthand_value: original,
        });
        let declaration = AnimationDeclaration {
            keyframe_index: 0,
            property_id: crate::css::property_metadata::property_id::BORDER,
            custom_name_id: 0,
            custom_is_inherited: false,
            value: RetainedStyleValueData::from_arc(pending),
            style_sheet_resource_context: FfiAnimationStyleSheetResourceContext::empty(),
            use_initial: false,
            is_transition: false,
        };
        let resolved = resolve_animation_declarations(&[declaration], &[], Vec::new(), 0, 0, &[], &|_| None);
        assert!(!resolved.properties.is_empty());
        let mut found_synthesized = false;
        for property in &resolved.properties {
            let value = property.value.data();
            if let StyleValueData::PendingSubstitution {
                original_shorthand_value,
                ..
            } = value
                && matches!(
                    original_shorthand_value.data(),
                    StyleValueData::PendingSubstitution { .. }
                )
            {
                found_synthesized = true;
            }
        }
        assert!(found_synthesized);
    }

    #[test]
    fn reads_important_property_snapshot() {
        use crate::css::property_metadata::{FIRST_LONGHAND_PROPERTY_ID, property_id};
        let important_index = usize::from(property_id::COLOR - FIRST_LONGHAND_PROPERTY_ID);
        let mut bitmap = vec![0; important_index / 8 + 1];
        bitmap[important_index / 8] |= 1 << (important_index % 8);
        assert!(property_is_important(property_id::COLOR, &bitmap));
        assert!(!property_is_important(property_id::MARGIN_LEFT, &bitmap));
        assert!(animation_property_is_suppressed(false, property_id::COLOR, &bitmap));
        assert!(!animation_property_is_suppressed(true, property_id::COLOR, &bitmap));
        assert!(!property_is_important(FIRST_LONGHAND_PROPERTY_ID - 1, &bitmap));
    }

    fn animation_context(allow_discrete: bool) -> FfiAnimationContext<'static> {
        FfiAnimationContext {
            allow_discrete,
            allow_keyword_size_interpolation: false,
            current_color: None,
            length_resolution_context: None,
            has_transform_reference_box: false,
            transform_reference_box_width: 0.0,
            transform_reference_box_height: 0.0,
        }
    }

    fn calculated_number(value: f64) -> StyleValueData {
        StyleValueData::Calculated(StyleValueBox::new(CalculatedPayload {
            rust_calculation: crate::css::calc::CalcNodeHandle::from_arc(Arc::new(
                crate::css::calc::CalcNode::Numeric(crate::css::calc::CalcNumericValue::Number {
                    value,
                    number_type: 0,
                }),
            )),
            resolve_as_is_number: false,
            resolve_as_base: 0,
            resolved_type: crate::css::calc::FfiNumericType::from_calc(Some(
                crate::css::calc::CalcNumericType::default(),
            )),
            has_percentages_resolve_as: false,
            percentages_resolve_as: 0,
            resolve_numbers_as_integers: false,
            accepted_ranges: RetainedNumericRangeList::empty(),
        }))
    }

    #[test]
    fn constructs_easing_values_without_child_wrappers() {
        let points = [
            FfiLinearEasingPoint {
                input: 0.0,
                output: 0.0,
            },
            FfiLinearEasingPoint {
                input: 1.0,
                output: 1.0,
            },
        ];
        for (kind, expected) in [
            (FfiEasingKind::Linear, "linear(0 0%, 1 100%)"),
            (FfiEasingKind::CubicBezier, "cubic-bezier(0, 0, 1, 1)"),
            (FfiEasingKind::Steps, "steps(4)"),
        ] {
            let descriptor = FfiEasingDescriptor {
                kind,
                linear_points: points.as_ptr(),
                linear_point_count: points.len(),
                x1: 0.0,
                y1: 0.0,
                x2: 1.0,
                y2: 1.0,
                interval_count: 4,
                step_position: 1,
            };
            let value = unsafe { StyleValueArc::from_raw(style_value_from_easing(&descriptor)) };
            assert_eq!(
                crate::css::serialize::serialize_style_value_to_utf16(&value),
                expected.encode_utf16().collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn evaluates_composited_animation_value() {
        let underlying = StyleValueData::Number { value: 2.0 };
        let number = |value| RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Number { value }));
        let linear_easing = || Easing::CubicBezier {
            x1: 0.0,
            y1: 0.0,
            x2: 1.0,
            y2: 1.0,
        };
        let plans = [0, 50, 100].map(|key| AnimationKeyframePlan {
            key,
            easing: linear_easing(),
            composite: FfiCompositeOperation::Add,
        });
        let keyframes = [3.0, 5.0, 9.0]
            .into_iter()
            .enumerate()
            .map(|(keyframe, value)| AnimationKeyframeValue {
                keyframe,
                value: number(value),
                is_implicit: false,
            })
            .collect::<Vec<_>>();
        let input = AnimationValueInput {
            smil_additive: false,
            accumulated_iterations: 0.0,
            property_id: crate::css::property_metadata::property_id::FLEX_GROW,
            custom_name_id: 0,
            result_of_transition: false,
            underlying: Some(&underlying),
            initial: Some(&underlying),
            current_key: 75.0,
            keyframes: &keyframes,
            keyframe_plans: &plans,
        };
        let result = evaluate_animation_value(&animation_context(true), &input, None);
        assert!(result.apply);
        assert!(result.value.is_some());
        assert_eq!(result.start_index, 1);
        assert_eq!(result.end_index, 2);
        let value = result.value.unwrap().into_arc();
        assert!(matches!(&*value, StyleValueData::Number { value } if *value == 9.0));
    }

    #[test]
    fn evaluates_overlapping_keyframes_at_the_ends() {
        let underlying = StyleValueData::Number { value: 0.0 };
        let plans = [0, 0, 100, 100].map(|key| AnimationKeyframePlan {
            key,
            easing: Easing::default(),
            composite: FfiCompositeOperation::Replace,
        });
        let keyframes = [1.0, 2.0, 3.0, 4.0]
            .into_iter()
            .enumerate()
            .map(|(keyframe, value)| AnimationKeyframeValue {
                keyframe,
                value: RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Number { value })),
                is_implicit: false,
            })
            .collect::<Vec<_>>();
        let evaluate = |current_key| {
            let input = AnimationValueInput {
                smil_additive: false,
                accumulated_iterations: 0.0,
                property_id: crate::css::property_metadata::property_id::FLEX_GROW,
                custom_name_id: 0,
                result_of_transition: false,
                underlying: Some(&underlying),
                initial: Some(&underlying),
                current_key,
                keyframes: &keyframes,
                keyframe_plans: &plans,
            };
            let result = evaluate_animation_value(&animation_context(true), &input, None);
            assert!(result.apply);
            match &*result.value.unwrap().into_arc() {
                StyleValueData::Number { value } => *value,
                _ => panic!("expected a number"),
            }
        };

        assert_eq!(evaluate(-10.0), 1.0);
        assert_eq!(evaluate(0.0), 2.0);
        assert_eq!(evaluate(50.0), 2.5);
        assert_eq!(evaluate(100.0), 4.0);
        assert_eq!(evaluate(110.0), 4.0);
    }

    #[test]
    fn evaluates_missing_keyframe_values() {
        let underlying = StyleValueData::Number { value: 2.0 };
        let initial = StyleValueData::Number { value: 1.0 };
        let start = || RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Number { value: 3.0 }));
        let end = || RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Number { value: 5.0 }));
        let easing = || Easing::CubicBezier {
            x1: 0.0,
            y1: 0.0,
            x2: 1.0,
            y2: 1.0,
        };
        let plans = [0, 100].map(|key| AnimationKeyframePlan {
            key,
            easing: easing(),
            composite: FfiCompositeOperation::Replace,
        });
        let evaluate = |start_value, end_value| {
            let keyframes = [
                AnimationKeyframeValue {
                    keyframe: 0,
                    value: start_value,
                    is_implicit: false,
                },
                AnimationKeyframeValue {
                    keyframe: 1,
                    value: end_value,
                    is_implicit: false,
                },
            ];
            let input = AnimationValueInput {
                smil_additive: false,
                accumulated_iterations: 0.0,
                property_id: crate::css::property_metadata::property_id::FLEX_GROW,
                custom_name_id: 0,
                result_of_transition: false,
                underlying: Some(&underlying),
                initial: Some(&initial),
                current_key: 50.0,
                keyframes: &keyframes,
                keyframe_plans: &plans,
            };
            evaluate_animation_value(&animation_context(true), &input, None)
        };

        let result = evaluate(RetainedStyleValueData::none(), end());
        assert!(result.apply);
        let value = result.value.unwrap().into_arc();
        assert!(matches!(&*value, StyleValueData::Number { value } if *value == 3.0));

        let result = evaluate(start(), RetainedStyleValueData::none());
        assert!(result.apply);
        let value = result.value.unwrap().into_arc();
        assert!(matches!(&*value, StyleValueData::Number { value } if *value == 3.0));

        let result = evaluate(RetainedStyleValueData::none(), RetainedStyleValueData::none());
        assert!(!result.apply);
        assert!(result.value.is_none());
    }

    #[test]
    fn evaluates_discrete_animation_values() {
        let from = StyleValueArc::new(StyleValueData::Keyword { keyword: 1 });
        let to = StyleValueArc::new(StyleValueData::Keyword { keyword: 2 });
        let property_id = crate::css::property_metadata::property_id::ALIGN_CONTENT;

        let result = interpolate_value(Some(&animation_context(true)), property_id, &from, &to, 0.25);
        assert!(result.handled);
        let value = result.value.unwrap().into_arc();
        assert!(matches!(&*value, StyleValueData::Keyword { keyword: 1 }));

        let result = interpolate_value(Some(&animation_context(true)), property_id, &from, &to, 0.75);
        assert!(result.handled);
        let value = result.value.unwrap().into_arc();
        assert!(matches!(&*value, StyleValueData::Keyword { keyword: 2 }));

        let result = interpolate_value(Some(&animation_context(false)), property_id, &from, &to, 0.75);
        assert!(result.handled);
        assert!(result.value.is_none());
    }

    #[test]
    fn evaluates_incompatible_by_computed_values_as_discrete() {
        let property_id = crate::css::property_metadata::property_id::FLEX_GROW;
        let from = StyleValueArc::new(StyleValueData::Keyword { keyword: 1 });
        let to = StyleValueArc::new(StyleValueData::Keyword { keyword: 2 });

        let result = interpolate_value(Some(&animation_context(true)), property_id, &from, &to, 0.25);
        assert!(result.handled);
        assert_eq!(
            result.value.as_ref().map(RetainedStyleValueData::pointer),
            Some(StyleValueArc::as_ptr(&from))
        );

        let result = interpolate_value(Some(&animation_context(true)), property_id, &from, &to, 0.75);
        assert!(result.handled);
        assert_eq!(
            result.value.as_ref().map(RetainedStyleValueData::pointer),
            Some(StyleValueArc::as_ptr(&to))
        );

        let result = interpolate_value(Some(&animation_context(false)), property_id, &from, &to, 0.75);
        assert!(result.handled);
        assert!(result.value.is_none());
    }

    #[test]
    fn preserves_not_animatable_endpoint_behavior() {
        let from = StyleValueArc::new(StyleValueData::Keyword { keyword: 1 });
        let to = StyleValueArc::new(StyleValueData::Keyword { keyword: 2 });
        let result = interpolate_value(
            Some(&animation_context(true)),
            crate::css::property_metadata::property_id::ANIMATION_DURATION,
            &from,
            &to,
            0.25,
        );
        assert!(result.handled);
        let value = result.value.unwrap().into_arc();
        assert!(matches!(&*value, StyleValueData::Keyword { keyword: 2 }));
    }

    #[test]
    fn evaluates_declined_custom_animation_values_as_discrete() {
        let from = StyleValueArc::new(StyleValueData::Keyword { keyword: 1 });
        let to = StyleValueArc::new(StyleValueData::Keyword { keyword: 2 });
        let property_id = crate::css::property_metadata::property_id::SCALE;

        let result = interpolate_value(Some(&animation_context(true)), property_id, &from, &to, 0.75);
        assert!(result.handled);
        let value = result.value.unwrap().into_arc();
        assert!(matches!(&*value, StyleValueData::Keyword { keyword: 2 }));

        let result = interpolate_value(Some(&animation_context(false)), property_id, &from, &to, 0.75);
        assert!(result.handled);
        assert!(result.value.is_none());
    }

    #[test]
    fn normalizes_repeatable_scalar_and_list_values() {
        let property_id = crate::css::property_metadata::property_id::OBJECT_POSITION;
        let from = StyleValueArc::new(StyleValueData::Number { value: 10.0 });
        let to = StyleValueArc::new(StyleValueData::ValueList {
            values: RetainedStyleValueDataList::from_retained_values(vec![
                retained_number(20.0),
                retained_number(30.0),
            ]),
            separator: 1,
            collapsible: false,
        });

        let result = interpolate_value(Some(&animation_context(true)), property_id, &from, &to, 0.5);
        assert!(result.handled);
        let value = result.value.unwrap().into_arc();
        let StyleValueData::ValueList { values, .. } = &*value else {
            panic!("expected a repeatable value list");
        };
        assert!(matches!(values.as_slice()[0].data(), StyleValueData::Number { value } if *value == 15.0));
        assert!(matches!(values.as_slice()[1].data(), StyleValueData::Number { value } if *value == 20.0));
    }

    #[test]
    fn interpolates_repeatable_scalar_values() {
        let from = StyleValueArc::new(StyleValueData::Number { value: 10.0 });
        let to = StyleValueArc::new(StyleValueData::Number { value: 20.0 });
        let result = interpolate_value(
            Some(&animation_context(true)),
            crate::css::property_metadata::property_id::OBJECT_POSITION,
            &from,
            &to,
            0.5,
        );
        assert!(result.handled);
        let value = result.value.unwrap().into_arc();
        assert!(matches!(&*value, StyleValueData::Number { value } if *value == 15.0));
    }

    #[test]
    fn interpolates_mixed_length_percentage_values() {
        let from = StyleValueArc::new(StyleValueData::Length { value: 10.0, unit: 0 });
        let to = StyleValueArc::new(StyleValueData::Percentage { value: 50.0 });
        let result = interpolate_value(
            Some(&animation_context(true)),
            crate::css::property_metadata::property_id::WIDTH,
            &from,
            &to,
            0.5,
        );
        assert!(result.handled);
        let value = result.value.unwrap().into_arc();
        assert!(matches!(&*value, StyleValueData::Calculated { .. }));
    }

    #[test]
    fn combines_lengths_with_different_units_discretely() {
        let from = StyleValueArc::new(StyleValueData::Length { value: 10.0, unit: 0 });
        let to = StyleValueArc::new(StyleValueData::Length { value: 20.0, unit: 1 });
        let result = interpolate_value(
            Some(&animation_context(true)),
            crate::css::property_metadata::property_id::WIDTH,
            &from,
            &to,
            0.75,
        );
        assert!(result.handled);
        let value = result.value.unwrap().into_arc();
        assert!(matches!(&*value, StyleValueData::Length { value, unit } if *value == 20.0 && *unit == 1));
    }

    #[test]
    fn interpolates_rotate_3d_with_a_zero_axis() {
        let retained_angle =
            |value| RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Angle { value, unit: 0 }));
        let from = RetainedStyleValueDataList::from_retained_values(vec![
            retained_number(0.0),
            retained_number(0.0),
            retained_number(0.0),
            retained_angle(90.0),
        ]);
        let to = RetainedStyleValueDataList::from_retained_values(vec![
            retained_number(1.0),
            retained_number(0.0),
            retained_number(0.0),
            retained_angle(180.0),
        ]);
        let result = interpolate_rotate_3d(
            None,
            crate::css::property_metadata::property_id::TRANSFORM,
            0,
            &from,
            &to,
            0.5,
        )
        .expect("rotate3d values should interpolate");
        let StyleValueData::Transformation(transformation_payload) = result else {
            panic!("expected a transform function");
        };
        let TransformationPayload { values, .. } = &*transformation_payload;
        assert!(values.as_slice().iter().all(|value| match value.data() {
            StyleValueData::Number { value } | StyleValueData::Angle { value, .. } => value.is_finite(),
            _ => false,
        }));
    }

    #[test]
    fn composes_mixed_length_percentage_values() {
        let underlying = StyleValueArc::new(StyleValueData::Length { value: 10.0, unit: 0 });
        let animated = StyleValueArc::new(StyleValueData::Percentage { value: 50.0 });
        let result = composite_scalar_value(&underlying, &animated, FfiCompositeOperation::Add);
        assert!(result.handled);
        let value = result.value.unwrap().into_arc();
        assert!(matches!(&*value, StyleValueData::Calculated { .. }));
    }

    #[test]
    fn owns_unsupported_composition_decisions() {
        let underlying = StyleValueArc::new(StyleValueData::Keyword {
            keyword: crate::css::style_compute::none_keyword(),
        });
        let animated = StyleValueArc::new(StyleValueData::Number { value: 4.0 });
        let result = composite_scalar_value(&underlying, &animated, FfiCompositeOperation::Add);
        assert!(result.handled);
        assert!(result.value.is_none());
    }

    #[test]
    fn combines_general_calculated_numeric_values() {
        let from = StyleValueArc::new(calculated_number(2.0));
        let to = StyleValueArc::new(StyleValueData::Number { value: 4.0 });
        let result = interpolate_value(
            Some(&animation_context(true)),
            crate::css::property_metadata::property_id::FLEX_GROW,
            &from,
            &to,
            0.5,
        );
        assert!(result.handled);
        let value = result.value.unwrap().into_arc();
        assert!(matches!(&*value, StyleValueData::Calculated { .. }));

        let result = composite_scalar_value(&from, &to, FfiCompositeOperation::Add);
        assert!(result.handled);
        let value = result.value.unwrap().into_arc();
        assert!(matches!(&*value, StyleValueData::Calculated { .. }));
    }

    fn parsed(property: u16, source: &str) -> StyleValueArc {
        use crate::css::css_tokenizer::{TokenizerInput, tokenize_for_parser};
        use crate::css::parser::component_value::consume_a_list_of_component_values;
        use crate::css::parser::value_parser::{ParseContext, ParseOutcome, parse_css_value};
        let units: Vec<_> = source.encode_utf16().collect();
        let values = consume_a_list_of_component_values(tokenize_for_parser(TokenizerInput::Utf16(&units))).unwrap();
        // All fields are scalars or nullable pointers.
        let context = ParseContext::default();
        let ParseOutcome::Parsed(value) = parse_css_value(&context, property, &values) else {
            panic!("invalid test value {source}");
        };
        value
    }

    fn computed_transform_value(property: u16, source: &str) -> RetainedStyleValueData {
        let value = parsed(property, source);
        match crate::css::absolutize::absolutize_with_element_facts(
            &value,
            &crate::css::style_compute::FfiLengthResolutionContext::default(),
            None,
            &[],
            None,
        )
        .unwrap()
        {
            crate::css::absolutize::Absolutized::Changed(value) => value,
            crate::css::absolutize::Absolutized::Unchanged => RetainedStyleValueData::from_arc(value),
        }
    }

    fn assert_identity_transform(value: &StyleValueData) {
        let values = if let StyleValueData::ValueList { values, .. } = value {
            values.as_slice().to_vec()
        } else {
            vec![RetainedStyleValueData::from_arc(StyleValueArc::new(value.clone()))]
        };
        let matrix = post_multiply_transformations(None, &values).unwrap();
        for (actual, expected) in matrix
            .into_iter()
            .flatten()
            .zip(identity_matrix().into_iter().flatten())
        {
            assert!((actual - expected).abs() < 1e-6, "{matrix:?}");
        }
    }

    #[test]
    fn matching_transform_checks_agree_with_interpolation() {
        use crate::css::property_metadata::property_id::TRANSFORM;
        for (start, end, simple) in [
            ("translate(9px) rotate(25deg)", "translate(9px) rotate(-25deg)", true),
            ("scale(1, 2) translateX(40%)", "scale(0, 3) translateX(10%)", true),
            ("translate(10px, 30%) scaleY(1)", "translate(0px, 60%) scaleY(2)", true),
            ("none", "rotate(25deg)", false),
            ("translateX(5px)", "translateX(10%)", false),
            ("translateX(calc(10% + 5px))", "translateX(20%)", false),
            ("scale(1) rotate(30deg)", "scale(2) translateX(5px)", false),
            ("translateZ(1px)", "translateZ(2px)", false),
            ("translate(5px)", "translate(5px, 0px)", false),
            ("rotate(30deg)", "scale(1)", false),
            ("matrix(0,0,0,0,0,0)", "matrix(1,0,0,1,0,0)", false),
        ] {
            let from = computed_transform_value(TRANSFORM, start);
            let to = computed_transform_value(TRANSFORM, end);
            assert_eq!(
                can_interpolate_matching_transforms(from.data(), to.data()),
                simple,
                "{start} to {end}"
            );
            if simple {
                let context = FfiAnimationContext {
                    has_transform_reference_box: true,
                    transform_reference_box_width: 120.0,
                    transform_reference_box_height: 80.0,
                    ..animation_context(false)
                };
                let midpoint = |context| serialized(interpolate_value(context, TRANSFORM, from.data(), to.data(), 0.5));
                let direct = midpoint(None).expect("matching transforms interpolate without a reference box");
                assert_eq!(Some(direct), midpoint(Some(&context)), "{start} to {end}");
            }
        }
    }

    #[test]
    fn unchanged_transform_angles_retain_precision_through_animation() {
        use crate::css::property_metadata::property_id;
        for (property, source) in [
            (property_id::TRANSFORM, "rotate(1e30turn)"),
            (property_id::TRANSFORM, "rotate3d(0,0,1,1e30turn)"),
            (property_id::ROTATE, "1e30turn"),
            (property_id::ROTATE, "z 1e30turn"),
        ] {
            let value = computed_transform_value(property, source);
            for delta in [0.0, 0.25, 0.5, 1.0] {
                let result = interpolate_value(None, property, value.data(), value.data(), delta)
                    .into_value()
                    .unwrap();
                assert_identity_transform(result.data());
            }
        }
    }

    #[test]
    fn affine_decomposition_uses_the_same_pivots_as_perspective() {
        for [a, b, c, d] in [
            [0.0, 1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0, 2.0],
            [2.0, 1.0, 4.0, 2.0],
            [5.0, 1.0, 3.0, 0.6],
            [1.0, 1.0, 1.0, 1.0 + f64::EPSILON],
        ] {
            let matrix = [
                [a, b, 0.0, 5.0],
                [c, d, 0.0, 0.0],
                [0.0, 0.0, 2.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ];
            assert_eq!(decompose_matrix(matrix).is_some(), invert_matrix(matrix).is_some());
        }
        let matrix = [
            [2.0, 0.0, 0.0, 4.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.125, 0.0, -0.5, 1.0],
        ];
        assert_eq!(recompose_matrix(decompose_matrix(matrix).unwrap()), matrix);
    }

    #[test]
    fn recompose_applies_each_skew_once_without_xz_skew() {
        let matrix = [
            [1.0, 2.0, 0.0, 0.0],
            [0.0, 1.0, 3.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        assert_eq!(recompose_matrix(decompose_matrix(matrix).unwrap()), matrix);
        assert_eq!(interpolate_matrices(matrix, matrix, 0.5), Some(matrix));
    }

    #[test]
    fn interpolates_and_accumulates_transform_lists() {
        use crate::css::property_metadata::property_id::TRANSFORM;
        let context = animation_context(false);
        for (start, end, halfway, accumulated) in [
            (
                "translate(2px)",
                "translate(6px) scale(3)",
                "translate(4px) scale(2)",
                "translate(8px) scale(3)",
            ),
            ("none", "scale(3, 5)", "scale(2, 3)", "scale(3, 5)"),
            ("scale(3)", "scale3d(5, 7, 3)", "scale3d(4, 5, 2)", "scale3d(7, 9, 3)"),
            (
                "translateX(4px)",
                "translate(8px, 6px)",
                "translate(6px, 3px)",
                "translate(12px, 6px)",
            ),
        ] {
            let start = computed_transform_value(TRANSFORM, start);
            let end = computed_transform_value(TRANSFORM, end);
            for (from, to) in [(start.data(), end.data()), (end.data(), start.data())] {
                assert_eq!(
                    serialized(interpolate_value(None, TRANSFORM, from, to, 0.5)).as_deref(),
                    Some(halfway)
                );
                let result = composite_transform_list(&context, from, to, FfiCompositeOperation::Accumulate).unwrap();
                assert_eq!(serialized(owned(result)).as_deref(), Some(accumulated));
            }
        }
    }

    #[test]
    fn transform_accumulation_retains_unchanged_angle_precision() {
        use crate::css::property_metadata::property_id;
        let value = computed_transform_value(property_id::TRANSFORM, "rotate(1e30turn)");
        let zero = computed_transform_value(property_id::TRANSFORM, "rotate(0deg)");
        let context = animation_context(false);
        let result =
            composite_transform_list(&context, value.data(), zero.data(), FfiCompositeOperation::Accumulate).unwrap();
        assert_identity_transform(&result);
        let value = computed_transform_value(property_id::ROTATE, "1e30turn");
        let zero = computed_transform_value(property_id::ROTATE, "0deg");
        assert_identity_transform(&composite_rotate(value.data(), zero.data()).unwrap());
    }

    #[test]
    fn changed_animation_angles_do_not_reuse_literal_precision() {
        use crate::css::property_metadata::property_id;
        let from = computed_transform_value(property_id::TRANSFORM, "rotate(1e30turn)");
        let to = computed_transform_value(property_id::TRANSFORM, "rotate(90deg)");
        let value = interpolate_value(None, property_id::TRANSFORM, from.data(), to.data(), 0.5)
            .into_value()
            .unwrap();
        assert!(!has_transform_matrix_values(value.data()));
        // Equal canonical values with distinct used phases must not pick an arbitrary source.
        let to = computed_transform_value(property_id::TRANSFORM, &format!("rotate({}deg)", 1e30f64 * 360.0));
        let value = interpolate_value(None, property_id::TRANSFORM, from.data(), to.data(), 0.0)
            .into_value()
            .unwrap();
        assert_identity_transform(value.data());
        let value = interpolate_value(None, property_id::TRANSFORM, from.data(), to.data(), 0.5)
            .into_value()
            .unwrap();
        assert!(!has_transform_matrix_values(value.data()));
    }

    #[test]
    fn different_axis_quaternions_use_precise_literal_angles() {
        use crate::css::property_metadata::property_id;
        let from = computed_transform_value(property_id::TRANSFORM, "rotate3d(1,0,0,1e30turn)");
        let to = computed_transform_value(property_id::TRANSFORM, "rotate3d(0,1,0,1e30turn)");
        let result = interpolate_value(None, property_id::TRANSFORM, from.data(), to.data(), 0.5)
            .into_value()
            .unwrap();
        assert_identity_transform(result.data());
        let context = animation_context(false);
        let result =
            composite_transform_list(&context, from.data(), to.data(), FfiCompositeOperation::Accumulate).unwrap();
        assert_identity_transform(&result);
        let from = computed_transform_value(property_id::ROTATE, "x 1e30turn");
        let to = computed_transform_value(property_id::ROTATE, "y 1e30turn");
        assert_identity_transform(&composite_rotate(from.data(), to.data()).unwrap());
        assert_identity_transform(
            interpolate_value(None, property_id::ROTATE, from.data(), to.data(), 0.5)
                .into_value()
                .unwrap()
                .data(),
        );
    }

    // The value a handled interpolation or composition produced, serialized; nothing where it declined to combine.
    fn serialized(result: AnimationValueResult) -> Option<String> {
        assert!(result.handled);
        (result.value.is_some()).then(|| {
            let value = result.value.unwrap().into_arc();
            String::from_utf16(&crate::css::serialize::serialize_style_value_to_utf16(&value)).unwrap()
        })
    }

    #[test]
    fn interpolates_and_adds_structured_values() {
        use crate::css::property_metadata::property_id;
        for (property, from, to, halfway, sum) in [
            (
                property_id::TEXT_INDENT,
                "2px hanging",
                "6px hanging",
                "4px hanging",
                "8px hanging",
            ),
            (property_id::BACKGROUND_POSITION_X, "4px", "8px", "6px", "12px"),
            (
                property_id::OBJECT_POSITION,
                "4px 8px",
                "8px 16px",
                "6px 12px",
                "12px 24px",
            ),
            (
                property_id::CLIP,
                "rect(1px, 2px, 3px, 4px)",
                "rect(3px, 6px, 9px, 12px)",
                "rect(2px, 4px, 6px, 8px)",
                "rect(4px, 8px, 12px, 16px)",
            ),
            (
                property_id::BORDER_IMAGE_SLICE,
                "1 2 3 4 fill",
                "3 6 9 12 fill",
                "2 4 6 8 fill",
                "4 8 12 16 fill",
            ),
            (
                property_id::BORDER_TOP_LEFT_RADIUS,
                "2px 4px",
                "6px 8px",
                "4px 6px",
                "8px 12px",
            ),
            (
                property_id::BACKGROUND_SIZE,
                "4px 8px",
                "8px 16px",
                "6px 12px",
                "12px 24px",
            ),
            (
                property_id::FONT_VARIATION_SETTINGS,
                "\"wght\" 100",
                "\"wght\" 300",
                "\"wght\" 200",
                "\"wght\" 400",
            ),
        ] {
            let (from, to) = (parsed(property, from), parsed(property, to));
            assert_eq!(
                serialized(interpolate_value(None, property, &from, &to, 0.5)).as_deref(),
                Some(halfway)
            );
            assert_eq!(
                serialized(composite_scalar_value(&from, &to, FfiCompositeOperation::Add)).as_deref(),
                Some(sum)
            );
        }
    }

    #[test]
    fn composing_a_transform_property_with_none_copies_its_value() {
        use crate::css::property_metadata::property_id;
        // The word before a shared value is its reference count. This value isn't shared, so nothing may change the word.
        #[repr(C)]
        struct Unshared {
            preceding_word: std::sync::atomic::AtomicUsize,
            value: StyleValueData,
        }
        let none = StyleValueData::Keyword {
            keyword: crate::css::style_compute::none_keyword(),
        };
        for (property, source) in [
            (property_id::TRANSLATE, "4px 8px"),
            (property_id::ROTATE, "30deg"),
            (property_id::SCALE, "2 3"),
        ] {
            let transform = Unshared {
                preceding_word: 1234.into(),
                value: (*parsed(property, source)).clone(),
            };
            for (underlying, animated) in [(&none, &transform.value), (&transform.value, &none)] {
                let sum = composite_scalar_value(underlying, animated, FfiCompositeOperation::Add)
                    .into_value()
                    .unwrap()
                    .into_arc();
                assert_eq!(
                    transform.preceding_word.load(std::sync::atomic::Ordering::Relaxed),
                    1234,
                    "{source}"
                );
                assert!(*sum == transform.value);
            }
        }
    }

    #[test]
    fn accumulating_onto_none_returns_a_value_of_its_own() {
        use crate::css::property_metadata::property_id;
        let none = StyleValueData::Keyword {
            keyword: crate::css::style_compute::none_keyword(),
        };
        let last = parsed(property_id::TRANSLATE, "4px 8px");
        let sum = accumulate_smil_value(&animation_context(true), &none, &last, 3.0).unwrap();
        let sum = sum.into_arc();
        assert!(StyleValueArc::is_unique(&sum));
        assert_eq!(
            serialized(handled_retained_value(RetainedStyleValueData::from_arc(sum))).as_deref(),
            Some("12px 24px")
        );
    }

    #[test]
    fn declines_to_interpolate_unlike_structured_values() {
        use crate::css::property_metadata::property_id;
        for (property, from, to) in [
            (property_id::BORDER_IMAGE_SLICE, "1 2 3 4 fill", "3 6 9 12"),
            (property_id::FONT_VARIATION_SETTINGS, "\"wght\" 100", "\"slnt\" 300"),
        ] {
            let (from, to) = (parsed(property, from), parsed(property, to));
            assert_eq!(serialized(interpolate_value(None, property, &from, &to, 0.5)), None);
        }
    }

    #[test]
    fn clamps_extrapolated_structured_values() {
        use crate::css::property_metadata::property_id;
        let property = property_id::BORDER_IMAGE_SLICE;
        let (from, to) = (parsed(property, "1 2 3 4 fill"), parsed(property, "3 6 9 12 fill"));
        assert_eq!(
            serialized(interpolate_value(None, property, &from, &to, -1.0)).as_deref(),
            Some("0 fill")
        );

        let result = interpolate_value(
            None,
            property_id::MARGIN_TOP,
            &border_radius_rect([(1.0, 1.0); 4]),
            &border_radius_rect([(3.0, 3.0); 4]),
            -1.0,
        );
        assert_eq!(serialized(result).as_deref(), Some("0px"));
    }

    // Corner radii, horizontal and vertical, from the top left corner clockwise.
    fn border_radius_rect(corners: [(f64, f64); 4]) -> StyleValueArc {
        let px = |value| {
            RetainedStyleValueData::from_owned(StyleValueData::Length {
                value,
                unit: crate::css::style_compute::px_length_unit(),
            })
        };
        let [top_left, top_right, bottom_right, bottom_left] = corners.map(|(horizontal, vertical)| {
            RetainedStyleValueData::from_owned(StyleValueData::BorderRadius(StyleValueBox::new(BorderRadiusPayload {
                is_elliptical: horizontal != vertical,
                horizontal_radius: px(horizontal),
                vertical_radius: px(vertical),
            })))
        });
        StyleValueArc::new(StyleValueData::BorderRadiusRect(StyleValueBox::new(
            BorderRadiusRectPayload {
                top_left,
                top_right,
                bottom_right,
                bottom_left,
            },
        )))
    }

    #[test]
    fn interpolates_and_adds_border_radius_rects() {
        let from = border_radius_rect([(1.0, 2.0), (2.0, 3.0), (3.0, 4.0), (4.0, 5.0)]);
        let to = border_radius_rect([(3.0, 4.0), (4.0, 5.0), (5.0, 6.0), (6.0, 7.0)]);
        let property = crate::css::property_metadata::property_id::MARGIN_TOP;
        assert_eq!(
            serialized(interpolate_value(None, property, &from, &to, 0.5)).as_deref(),
            Some("2px 3px 4px 5px / 3px 4px 5px 6px")
        );
        assert_eq!(
            serialized(composite_scalar_value(&from, &to, FfiCompositeOperation::Add)).as_deref(),
            Some("4px 6px 8px 10px / 6px 8px 10px 12px")
        );
    }

    #[test]
    fn compares_gradients_by_value() {
        use crate::css::property_metadata::property_id::BACKGROUND_IMAGE;
        let radial = "radial-gradient(farthest-corner, currentcolor, red)";
        assert!(parsed(BACKGROUND_IMAGE, radial) == parsed(BACKGROUND_IMAGE, radial));
        assert!(
            parsed(BACKGROUND_IMAGE, "radial-gradient(50px 30px, red, blue)")
                != parsed(BACKGROUND_IMAGE, "radial-gradient(50px 40px, red, blue)")
        );
        let legacy = "conic-gradient(rgb(255, 0, 0), rgb(0, 0, 255))";
        assert!(parsed(BACKGROUND_IMAGE, legacy) == parsed(BACKGROUND_IMAGE, legacy));
        assert!(
            parsed(BACKGROUND_IMAGE, legacy) != parsed(BACKGROUND_IMAGE, "conic-gradient(rgb(255 0 0), rgb(0 0 255))")
        );
    }

    #[test]
    fn resolves_halfway_superellipses_to_superellipse_zero() {
        let property = crate::css::property_metadata::property_id::CORNER_TOP_LEFT_SHAPE;
        let (from, to) = (
            parsed(property, "superellipse(-infinity)"),
            parsed(property, "superellipse(infinity)"),
        );
        let result = interpolate_value(None, property, &from, &to, 0.5);
        assert!(result.handled);
        let value = result.value.unwrap().into_arc();
        let text = crate::css::serialize::serialize_resolved_style_value_to_utf16(&value);
        assert_eq!(String::from_utf16(&text).unwrap(), "superellipse(0)");
    }

    #[test]
    fn adds_opacities_up_to_one() {
        let opacity = || {
            StyleValueArc::new(StyleValueData::OpacityValue {
                value: retained_number(0.75),
            })
        };
        let result = composite_scalar_value(&opacity(), &opacity(), FfiCompositeOperation::Add);
        assert_eq!(serialized(result).as_deref(), Some("1"));
    }
}
