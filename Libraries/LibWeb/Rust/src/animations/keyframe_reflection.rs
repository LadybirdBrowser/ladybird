/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The keyframes script reads of an effect whose keyframes come from CSS, a `@keyframes` rule or a CSS transition,
//! and those a copy of such an effect takes.
//! https://drafts.csswg.org/css-animations-2/#keyframes

use super::animation::AnimationKind;
use super::bindings_api::ParsedEasing;
use super::effect::AnimationEffectRecord;
use super::keyframes::{
    CompositeOperationOrAuto, KeyframeOrigin, KeyframeProperty, KeyframeSet, NamedRangeKeyframeOffset, ResourceContext,
    offset_of_key,
};
use super::timeline_state::TimelineState;
use crate::css::style::style_computer;
use crate::css::style_value::RetainedStyleValueData;
use crate::dom::abstract_element::AbstractElement;
use crate::dom::node_ref::NodeRef;
use crate::stage::MainThread;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;

/// A keyframe of CSS as script reads it.
pub(crate) struct CssKeyframe {
    pub(crate) offset: f64,
    /// https://drafts.csswg.org/scroll-animations-1/#named-range-keyframes
    /// The point of a named timeline range the keyframe is attached to, in place of its offset, if any.
    pub(crate) named_range_offset: Option<NamedRangeKeyframeOffset>,
    /// The computed keyframe offset, which a keyframe attached to a named timeline range only has where the timeline
    /// places it.
    pub(crate) computed_offset: Option<f64>,
    pub(crate) easing: ParsedEasing,
    pub(crate) composite: CompositeOperationOrAuto,
    pub(crate) properties: Vec<(KeyframeProperty, RetainedStyleValueData)>,
}

impl CssKeyframe {
    /// Sets the value the keyframe gives `property`, in place of what it gave it before.
    fn set(&mut self, property: KeyframeProperty, value: RetainedStyleValueData) {
        match self.properties.iter_mut().find(|(declared, _)| *declared == property) {
            Some((_, declared_value)) => *declared_value = value,
            None => self.properties.push((property, value)),
        }
    }
}

/// What reading the keyframes of CSS of an effect reads of it, which holds no borrow of its record.
pub(crate) struct ReflectedEffect {
    keyframes: Option<Arc<KeyframeSet>>,
    /// The timeline of the associated animation as it sees it, which places keyframes attached to named timeline ranges.
    timeline: Option<TimelineState>,
    /// https://drafts.csswg.org/css-animations-2/#keyframes
    /// The easing a keyframe of the effect that declares none of its own runs: the `animation-timing-function` of its
    /// CSS animation, and `linear` for any other.
    default_easing: ParsedEasing,
    target: Option<NonNull<c_void>>,
    /// The host's `PseudoElement` of the target pseudo-selector, if any.
    pseudo_element: Option<u8>,
}

impl ReflectedEffect {
    pub(crate) fn of(effect: &AnimationEffectRecord) -> Self {
        let default_easing = effect
            .associated_animation()
            .map_or_else(ParsedEasing::linear, |animation| {
                let animation = animation.borrow();
                let AnimationKind::CssAnimation(state) = animation.kind() else {
                    return ParsedEasing::linear();
                };
                state
                    .applied_definition
                    .as_ref()
                    .and_then(|definition| ParsedEasing::of_timing_function(definition.timing_function()))
                    .unwrap_or_else(ParsedEasing::ease)
            });
        Self {
            keyframes: effect.given_keyframes().cloned(),
            timeline: effect
                .associated_animation()
                .and_then(|animation| animation.borrow().timeline_state()),
            default_easing,
            target: effect.target_element(),
            pseudo_element: effect.pseudo_element().map(|pseudo_element| pseudo_element.kind),
        }
    }
}

/// The keyframes of CSS the effect runs as they are declared: those of each block of its `@keyframes` rule, or those
/// of its CSS transition, with the blocks of one offset, easing and composite operation merged.
fn declared_css_keyframes(effect: &ReflectedEffect) -> Vec<CssKeyframe> {
    let mut frames: Vec<CssKeyframe> = Vec::new();
    let Some(set) = effect.keyframes.as_deref() else {
        return frames;
    };

    let default_easing = &effect.default_easing;
    let timeline = effect.timeline.as_ref();
    let mut append_frame =
        |key: i64,
         named_range_offset: Option<NamedRangeKeyframeOffset>,
         easing: Option<&RetainedStyleValueData>,
         composite: CompositeOperationOrAuto,
         declarations: &mut dyn Iterator<Item = (KeyframeProperty, &RetainedStyleValueData)>| {
            let offset = offset_of_key(key as f64);
            // AD-HOC: Step 2.2 uses the computed timing function. Substitution-dependent keyframe easings use the
            //         animation-wide easing for web compatibility.
            let easing = easing
                .and_then(ParsedEasing::of_timing_function)
                .unwrap_or_else(|| default_easing.clone());
            let matching = frames.iter().position(|frame| {
                frame.named_range_offset == named_range_offset
                    && (named_range_offset.is_some() || frame.offset == offset)
                    && frame.easing.serialization() == easing.serialization()
                    && frame.composite == composite
            });
            let index = match (matching, named_range_offset) {
                (Some(index), None) => index,
                // NB: A block attached to a named timeline range merges into an earlier one of the same point, easing
                //     and composite operation, which takes its place in the order.
                (Some(index), Some(_)) => {
                    let frame = frames.remove(index);
                    frames.push(frame);
                    frames.len() - 1
                }
                (None, _) => {
                    frames.push(CssKeyframe {
                        offset,
                        named_range_offset,
                        computed_offset: match named_range_offset {
                            Some(named) => timeline.and_then(|timeline| {
                                timeline.offset_of_named_range_keyframe(named.name, named.percentage)
                            }),
                            None => Some(offset),
                        },
                        easing,
                        composite,
                        properties: Vec::new(),
                    });
                    frames.len() - 1
                }
            };
            for (property, value) in declarations {
                frames[index].set(property, value.clone_retained());
            }
        };
    match set.declared_keyframes() {
        // 2.3.1. Cascade together all of its declaration blocks such that for each CSS property (except those that are
        //        "not animatable", which must be ignored) the last declaration among all its <keyframe-block>
        //        declarations takes precedence.
        Some(declared) => {
            for keyframe in declared.keyframes() {
                append_frame(
                    keyframe.key,
                    keyframe.named_range_offset,
                    keyframe.easing.as_ref(),
                    keyframe.composite,
                    &mut declared
                        .declarations_of(keyframe)
                        .iter()
                        .map(|(property, value)| (property.clone(), value)),
                );
            }
        }
        None => {
            for keyframe in set.keyframes() {
                let declarations = set.declarations_of(keyframe).iter().filter_map(|declaration| {
                    Some((
                        KeyframeProperty::Id(declaration.property_id),
                        declaration.value.declared()?,
                    ))
                });
                let custom_declarations = set.custom_declarations_of(keyframe).iter().filter_map(|declaration| {
                    Some((
                        KeyframeProperty::Custom(declaration.name.clone()),
                        declaration.value.declared()?,
                    ))
                });
                append_frame(
                    keyframe.key,
                    None,
                    None,
                    keyframe.composite,
                    &mut declarations.chain(custom_declarations),
                );
            }
        }
    }
    frames
}

/// The keyframes of CSS a copy of the effect takes: those it declares, by their offsets, with the values of a CSS
/// transition unscaled by the effective zoom they were computed at.
pub(crate) fn css_keyframes_of_copy(effect: &ReflectedEffect) -> Vec<CssKeyframe> {
    let mut frames = declared_css_keyframes(effect);
    sort_in_computed_order(&mut frames);
    if let Some(set) = effect.keyframes.as_deref()
        && set.origin() == KeyframeOrigin::Transition
    {
        unscale_by_zoom(&mut frames, f64::from(set.computed_value_zoom()));
    }
    frames
}

/// The style sheet the keyframes of the effect come from, which a copy of it resolves URLs against.
pub(crate) fn resource_context(effect: &AnimationEffectRecord) -> Option<ResourceContext> {
    effect.keyframes()?.resource_context().cloned()
}

/// https://drafts.csswg.org/css-animations-2/#keyframes
/// Step 4: shifts the keyframes whose offset was a <percentage>, from or to to the front of the list, stably sorted by
/// their offsets, leaving those attached to named timeline ranges after them in the order they were declared.
fn sort_in_computed_order(frames: &mut [CssKeyframe]) {
    frames.sort_by(
        |first, second| match (first.named_range_offset, second.named_range_offset) {
            (None, None) => first.offset.total_cmp(&second.offset),
            (None, Some(_)) => std::cmp::Ordering::Less,
            (Some(_), None) => std::cmp::Ordering::Greater,
            (Some(_), Some(_)) => std::cmp::Ordering::Equal,
        },
    );
}

/// https://drafts.csswg.org/css-animations-2/#keyframes
/// The keyframes of CSS the effect runs as `getKeyframes()` returns them: the values a `@keyframes` rule declares
/// computed against the target, with its implicit endpoints taking the target's own values, and those of a CSS
/// transition, each by its offset, and unscaled by the effective zoom they were computed at.
pub(crate) fn computed_css_keyframes(main_thread: &mut MainThread<'_>, effect: &ReflectedEffect) -> Vec<CssKeyframe> {
    let mut frames = declared_css_keyframes(effect);
    let Some(set) = effect.keyframes.as_deref() else {
        return frames;
    };
    if set.origin() == KeyframeOrigin::Transition {
        unscale_by_zoom(&mut frames, f64::from(set.computed_value_zoom()));
        return frames;
    }
    if set.declared_keyframes().is_none() {
        return frames;
    }
    let mut has_custom_properties = false;
    for frame in &mut frames {
        frame.properties.retain(|(property, _)| {
            let is_custom = matches!(property, KeyframeProperty::Custom(_));
            has_custom_properties |= is_custom;
            !is_custom
        });
    }
    let default_easing = &effect.default_easing;
    if !has_custom_properties && frames.iter().all(|frame| frame.properties.is_empty()) {
        return Vec::new();
    }

    let target = effect.target.map(|target| AbstractElement {
        // SAFETY: The effect keeps its target alive.
        element: unsafe { NodeRef::from_cell_unchecked(target.cast()) },
        pseudo_element: effect.pseudo_element,
    });
    if let Some(target) = target
        && let Some(underlying_values) =
            compute_css_keyframe_values(main_thread, target, &mut frames, set.resource_context())
    {
        for offset in [0.0, 1.0] {
            let mut present: Vec<u16> = Vec::new();
            let mut destination = None;
            for (index, frame) in frames.iter().enumerate() {
                // NB: A keyframe attached to a named timeline range counts as positioned at or before 0%, or at or
                //     after 100%, where the timeline places it so, but never takes the values of an implicit endpoint.
                let at_endpoint = match (frame.named_range_offset, frame.computed_offset) {
                    (Some(_), Some(computed)) => {
                        (offset == 0.0 && computed <= 0.0) || (offset == 1.0 && computed >= 1.0)
                    }
                    (Some(_), None) => false,
                    (None, _) => frame.offset == offset,
                };
                if !at_endpoint {
                    continue;
                }
                present.extend(frame.properties.iter().filter_map(|(property, _)| match property {
                    KeyframeProperty::Id(property_id) => Some(*property_id),
                    KeyframeProperty::Custom(_) => None,
                }));
                // AD-HOC: Step 3.1 uses the default composite. Underlying-value endpoints use "replace", even for an
                //         additive effect, so their values aren't added to themselves.
                if destination.is_none()
                    && frame.named_range_offset.is_none()
                    && frame.easing.serialization() == default_easing.serialization()
                    && matches!(
                        frame.composite,
                        CompositeOperationOrAuto::Auto | CompositeOperationOrAuto::Replace
                    )
                {
                    destination = Some(index);
                }
            }
            // NB: Only the properties of keyframes the timeline places, or that are not attached to named timeline
            //     ranges, are animated properties.
            let reachable = |property_id: u16| {
                frames.iter().any(|frame| {
                    frame.computed_offset.is_some()
                        && frame
                            .properties
                            .iter()
                            .any(|(property, _)| *property == KeyframeProperty::Id(property_id))
                })
            };
            let missing: Vec<_> = underlying_values
                .iter()
                .filter(|(property_id, _)| !present.contains(property_id) && reachable(*property_id))
                .map(|(property_id, value)| (KeyframeProperty::Id(*property_id), value.clone_retained()))
                .collect();
            // AD-HOC: Custom properties contribute keyframe offsets and implicit endpoints, but their values are
            //         omitted from CSS keyframe reflection for web compatibility.
            if missing.is_empty() && !has_custom_properties {
                continue;
            }
            // 3.2. For any property in animated properties that is not otherwise present in a keyframe with an offset
            //      of 0% or one that would be positioned earlier in the used keyframe order, add the computed value of
            //      that property on element to initial keyframe's keyframe values.
            match destination {
                Some(destination) => {
                    for (property, value) in missing {
                        frames[destination].set(property, value);
                    }
                }
                None => {
                    // AD-HOC: Step 3.3 prepends the initial keyframe. For web compatibility, reflected synthetic
                    //         endpoints follow explicitly declared frames at the same offset.
                    frames.push(CssKeyframe {
                        offset,
                        named_range_offset: None,
                        computed_offset: Some(offset),
                        easing: default_easing.clone(),
                        composite: CompositeOperationOrAuto::Replace,
                        properties: missing,
                    });
                }
            }
        }
    }
    // 4. The computed order of keyframes—which is the order returned by getKeyframes()—is found by shifting any
    //    keyframes whose offset was specified as a <percentage>, from keyword, or to keyword to the front of the list
    //    (after the generated initial keyframe, if any), and performing a stable sort on these keyframes by their
    //    keyframe offsets.
    sort_in_computed_order(&mut frames);
    let zoom = target
        .and_then(|target| target.installed_style(main_thread))
        .map_or(1.0, |style| f64::from(style.computed_values().effective_zoom()));
    unscale_by_zoom(&mut frames, zoom);
    frames
}

/// Unscales the values of the longhands `frames` give by the effective zoom `zoom`.
/// https://drafts.csswg.org/css-viewport/#zoom-om
fn unscale_by_zoom(frames: &mut [CssKeyframe], zoom: f64) {
    use crate::css::property_metadata::property_id;
    for frame in frames {
        for (property, value) in &mut frame.properties {
            if matches!(
                property,
                KeyframeProperty::Id(property_id::ZOOM) | KeyframeProperty::Custom(_)
            ) {
                continue;
            }
            let unscaled = crate::css::absolutize::rust_style_value_unscaled_by_zoom(value.data(), zoom);
            if !unscaled.is_null() {
                // SAFETY: The unscaled value is retained for the caller.
                *value = unsafe { RetainedStyleValueData::from_retained_pointer(unscaled) };
            }
        }
    }
}

/// Answers the values of `target` itself for each longhand, or none where it has no style.
fn compute_css_keyframe_values(
    main_thread: &mut MainThread<'_>,
    target: AbstractElement,
    frames: &mut [CssKeyframe],
    resource_context: Option<&ResourceContext>,
) -> Option<Vec<(u16, RetainedStyleValueData)>> {
    let declarations = frames
        .iter()
        .map(|frame| {
            frame
                .properties
                .iter()
                .filter_map(|(property, value)| match property {
                    KeyframeProperty::Id(property_id) => Some((*property_id, value.clone())),
                    KeyframeProperty::Custom(_) => None,
                })
                .collect()
        })
        .collect();
    let computed =
        style_computer::compute_css_keyframe_values(main_thread, target, declarations, resource_context.cloned())?;
    for (frame, values) in frames.iter_mut().zip(computed.frames) {
        frame.properties = values
            .into_iter()
            .map(|(property_id, value)| (KeyframeProperty::Id(property_id), value))
            .collect();
    }
    Some(computed.underlying)
}
