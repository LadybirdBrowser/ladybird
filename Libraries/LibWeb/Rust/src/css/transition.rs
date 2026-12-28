/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CSS transition decisions.

use crate::css::property_metadata::property_id::DISPLAY;
use crate::css::style_value::StyleValueData;

#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(u8)]
pub enum FfiTransitionActionKind {
    None,
    Remove,
    Cancel,
    Start,
    RemoveAndStart,
    CancelRemoveAndStart,
}

/// A transition the target holds for a property, running or completed, as of the style change event.
#[repr(C)]
pub struct FfiExistingTransition {
    pub property_id: u16,
    /// The raw name of the custom property it transitions, or 0 for a longhand.
    pub custom_name: usize,
    /// Where it transitions a custom property and is running, the value it holds the property at, which the overlay of
    /// the target's environment answers. Null otherwise: the record of a longhand holds its current value.
    pub custom_current_value: *const StyleValueData,
    /// Whether the transition is running rather than completed.
    pub running: bool,
    pub ended: bool,
    pub end_value: *const StyleValueData,
    pub reversing_adjusted_start_value: *const StyleValueData,
    /// The output of the transition's timing function at the time of the style change event, where it is running.
    pub timing_function_output: f64,
    pub reversing_shortening_factor: f64,
}

/// The target of a transition step.
pub struct FfiTransitionInput {
    /// The target's style node.
    pub target_node: u32,
    /// The target's pseudo-element kind, or `u8::MAX` for an element.
    pub target_pseudo_kind: u8,
    /// The slot of the row of the box of the target's element, a `NodeSlotId`'s index, invalid where it has none.
    pub element_box_slot: u32,
}

/// What a transition step does to one property's transitions. Where it starts a transition, the values and timing
/// function the transition runs with, which the records the step decided over and the existing transition hold;
/// null otherwise.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct FfiTransitionAction {
    pub property_id: u16,
    /// The raw name of the custom property the action is for, or 0 for a longhand.
    pub custom_name: usize,
    pub kind: FfiTransitionActionKind,
    pub delay: f64,
    pub active_duration: f64,
    pub reversing_shortening_factor: f64,
    pub start_value: *const StyleValueData,
    pub end_value: *const StyleValueData,
    pub reversing_adjusted_start_value: *const StyleValueData,
    pub timing_function: *const StyleValueData,
}

/// One property a transition step decides over: its matching `transition-property` entry, if any, the transition the
/// target holds for it, if any, and the values the decision compares.
#[derive(Clone, Copy)]
struct TransitionProperty {
    property_id: u16,
    before_change_value: *const StyleValueData,
    after_change_value: *const StyleValueData,
    current_value: *const StyleValueData,
    existing_end_value: *const StyleValueData,
    reversing_adjusted_start_value: *const StyleValueData,
    timing_function: *const StyleValueData,
    has_matching_transition: bool,
    allow_discrete: bool,
    has_running_transition: bool,
    has_completed_transition: bool,
    has_ended_transition: bool,
    delay: f64,
    duration: f64,
    old_timing_function_output: f64,
    old_reversing_shortening_factor: f64,
}

impl TransitionProperty {
    fn new(property_id: u16, entry: Option<&TransitionEntry>, existing: Option<&FfiExistingTransition>) -> Self {
        Self {
            property_id,
            before_change_value: std::ptr::null(),
            after_change_value: std::ptr::null(),
            current_value: std::ptr::null(),
            existing_end_value: existing.map_or(std::ptr::null(), |existing| existing.end_value),
            reversing_adjusted_start_value: existing
                .map_or(std::ptr::null(), |existing| existing.reversing_adjusted_start_value),
            timing_function: entry.map_or(std::ptr::null(), |entry| entry.timing_function),
            has_matching_transition: entry.is_some(),
            allow_discrete: entry
                .is_some_and(|entry| entry.behavior == crate::css::css_enums::transition_behavior::ALLOW_DISCRETE),
            has_running_transition: existing.is_some_and(|existing| existing.running),
            has_completed_transition: existing.is_some_and(|existing| !existing.running),
            has_ended_transition: existing.is_some_and(|existing| existing.ended),
            delay: entry.map_or(0.0, |entry| entry.delay),
            duration: entry.map_or(0.0, |entry| entry.duration),
            old_timing_function_output: existing.map_or(0.0, |existing| existing.timing_function_output),
            old_reversing_shortening_factor: existing.map_or(1.0, |existing| existing.reversing_shortening_factor),
        }
    }
}

impl FfiTransitionAction {
    /// Has the action start a transition of `property` from `start_value` to its after-change value.
    fn start(
        mut self,
        kind: FfiTransitionActionKind,
        property: &TransitionProperty,
        start_value: *const StyleValueData,
        reversing_adjusted_start_value: *const StyleValueData,
    ) -> Self {
        self.kind = kind;
        self.start_value = start_value;
        self.end_value = property.after_change_value;
        self.reversing_adjusted_start_value = reversing_adjusted_start_value;
        self.timing_function = property.timing_function;
        self
    }
}

fn property_values_are_transitionable(
    context: &crate::css::animation::FfiAnimationContext,
    property_id: u16,
    old_value: *const StyleValueData,
    new_value: *const StyleValueData,
    allow_discrete: bool,
) -> bool {
    // https://drafts.css-houdini.org/css-properties-values-api/#animation-behavior-of-custom-properties
    // When referenced by animations and transitions, custom property values interpolate by computed value, in
    // accordance with the type that they parsed as.
    if property_id == crate::css::property_metadata::property_id::CUSTOM {
        return allow_discrete
            || crate::css::animation::interpolate_value(
                Some(context),
                property_id,
                unsafe { &*old_value },
                unsafe { &*new_value },
                0.5,
            )
            .value
            .is_some();
    }
    let animation_type = crate::css::property_metadata::property_animation_type(property_id);

    // https://drafts.csswg.org/css-transitions/#transitionable
    // When comparing the before-change style and after-change style for a given property, the property values are transitionable if they have an animation type that is neither not animatable nor discrete.
    if animation_type == crate::css::animation::ANIMATION_TYPE_NONE
        || !allow_discrete && animation_type == crate::css::animation::ANIMATION_TYPE_DISCRETE
    {
        return false;
    }
    if allow_discrete {
        return true;
    }

    // SAFETY: The transition step keeps both computed values alive for the comparison.
    let (old_value, new_value) = unsafe { (&*old_value, &*new_value) };
    if property_id == crate::css::property_metadata::property_id::TRANSFORM
        && crate::css::animation::can_interpolate_matching_transforms(old_value, new_value)
    {
        return true;
    }
    // OPTIMIZATION: Two legacy sRGB colors always interpolate.
    if crate::css::animation::are_legacy_srgb_colors(old_value, new_value) {
        return true;
    }

    let result = crate::css::animation::interpolate_value(Some(context), property_id, old_value, new_value, 0.5);
    assert!(result.handled);
    result.value.is_some()
}

pub(crate) fn values_equal(first: *const StyleValueData, second: *const StyleValueData) -> bool {
    assert!(!first.is_null());
    assert!(!second.is_null());
    let (first, second) = unsafe { (&*first, &*second) };
    std::ptr::eq(first, second) || first == second
}

fn decide_transition(
    context: &crate::css::animation::FfiAnimationContext,
    input: &TransitionProperty,
    values_originate_from_current_color: bool,
) -> FfiTransitionAction {
    let existing_end_value_differs = input.has_matching_transition
        && (input.has_running_transition || input.has_completed_transition)
        && !values_equal(input.existing_end_value, input.after_change_value);
    // https://drafts.csswg.org/css-transitions/#transition-combined-duration
    // Define the combined duration of the transition as the sum of max(matching transition duration, 0s) and the matching transition delay.
    let combined_duration = input.duration.max(0.0) + input.delay;
    // Checking transitionability can interpolate the two values. Wait until we know which pair the algorithm needs.
    let can_transition_from = |value| {
        property_values_are_transitionable(
            context,
            input.property_id,
            value,
            input.after_change_value,
            input.allow_discrete,
        )
    };
    let mut action = FfiTransitionAction {
        property_id: input.property_id,
        custom_name: 0,
        kind: FfiTransitionActionKind::None,
        delay: input.delay,
        active_duration: input.duration,
        reversing_shortening_factor: 1.0,
        start_value: std::ptr::null(),
        end_value: std::ptr::null(),
        reversing_adjusted_start_value: std::ptr::null(),
        timing_function: std::ptr::null(),
    };

    // https://drafts.csswg.org/css-transitions/#starting
    // For each element and property, the implementation must act as follows:

    // 1. If all of the following are true:
    // - the element does not have a running transition for the property,
    // - there is a matching transition-property value, and
    // - the before-change style is different from the after-change style for that property, and the values for the property are transitionable,
    // - the element does not have a completed transition for the property or the end value of the completed transition is different from the
    //   after-change style for the property,
    // - the combined duration is greater than 0s,
    if !input.has_running_transition
        && input.has_matching_transition
        && (!input.has_completed_transition || existing_end_value_differs)
        && combined_duration > 0.0
        && !values_originate_from_current_color
        && !values_equal(input.before_change_value, input.after_change_value)
        && can_transition_from(input.before_change_value)
    {
        // then implementations must remove the completed transition (if present) from the set of completed transitions
        // and start a transition whose:
        // - start time is the time of the style change event plus the matching transition delay,
        // - end time is the start time plus the matching transition duration,
        // - start value is the value of the transitioning property in the before-change style,
        // - end value is the value of the transitioning property in the after-change style,
        // - reversing-adjusted start value is the same as the start value, and
        // - reversing shortening factor is 1.
        let kind = if input.has_completed_transition {
            FfiTransitionActionKind::RemoveAndStart
        } else {
            FfiTransitionActionKind::Start
        };
        return action.start(kind, input, input.before_change_value, input.before_change_value);
    }

    // 2. Otherwise, if the element has a completed transition for the property and the end value of the completed transition is different from the
    //    after-change style for the property, then implementations must remove the completed transition from the set of completed transitions.
    if input.has_completed_transition && existing_end_value_differs {
        action.kind = FfiTransitionActionKind::Remove;
        return action;
    }

    // 3. If the element has a running transition or completed transition for the property, and there is not a matching transition-property value,
    //    then implementations must cancel the running transition or remove the completed transition from the set of completed transitions.
    if !input.has_matching_transition {
        action.kind = if input.has_running_transition {
            FfiTransitionActionKind::Cancel
        } else if input.has_completed_transition {
            FfiTransitionActionKind::Remove
        } else {
            FfiTransitionActionKind::None
        };
        return action;
    }

    // 4. If the element has a running transition for the property, there is a matching transition-property value, and the end value of the running
    //    transition is not equal to the value of the property in the after-change style, then:
    if input.has_running_transition && existing_end_value_differs {
        // 1. If the current value of the property in the running transition is equal to the value of the property in the after-change style, or if
        //    these two values are not transitionable, then implementations must cancel the running transition.
        if values_equal(input.current_value, input.after_change_value) || !can_transition_from(input.current_value) {
            action.kind = FfiTransitionActionKind::Cancel;
            return action;
        }

        // 2. Otherwise, if the combined duration is less than or equal to 0s, or if the current value of the property in the running transition is
        //    not transitionable with the value of the property in the after-change style, then implementations must cancel the running transition.
        if combined_duration <= 0.0 {
            action.kind = FfiTransitionActionKind::Cancel;
            return action;
        }

        // 3. Otherwise, if the reversing-adjusted start value of the running transition is the same as the value of the property in the after-change style
        //    (see the section on reversing of transitions for why these case exists),
        if values_equal(input.reversing_adjusted_start_value, input.after_change_value) {
            // implementations must cancel the running transition and start a new transition whose:
            // - reversing-adjusted start value is the end value of the running transition,
            // - reversing shortening factor is the absolute value, clamped to the range [0, 1], of the sum of:
            //   1. the output of the timing function of the old transition at the time of the style change event,
            //      times the reversing shortening factor of the old transition
            //   2. 1 minus the reversing shortening factor of the old transition.
            let term_1 = input.old_timing_function_output * input.old_reversing_shortening_factor;
            let term_2 = 1.0 - input.old_reversing_shortening_factor;
            let reversing_shortening_factor = (term_1 + term_2).abs().clamp(0.0, 1.0);
            action.reversing_shortening_factor = reversing_shortening_factor;
            action.delay = if input.delay >= 0.0 {
                input.delay
            } else {
                reversing_shortening_factor * input.delay
            };
            // - start time is the time of the style change event plus:
            //   1. if the matching transition delay is nonnegative, the matching transition delay, or
            //   2. if the matching transition delay is negative, the product of the new transition’s reversing shortening factor and the matching transition delay,
            // - end time is the start time plus the product of the matching transition duration and the new transition’s reversing shortening factor,
            // - start value is the current value of the property in the running transition,
            // - end value is the value of the property in the after-change style,
            action.active_duration = input.duration * reversing_shortening_factor;
            return action.start(
                FfiTransitionActionKind::CancelRemoveAndStart,
                input,
                input.current_value,
                input.existing_end_value,
            );
        }

        // 4. Otherwise,
        // implementations must cancel the running transition and start a new transition whose:
        // - start time is the time of the style change event plus the matching transition delay,
        // - end time is the start time plus the matching transition duration,
        // - start value is the current value of the property in the running transition,
        // - end value is the value of the property in the after-change style,
        // - reversing-adjusted start value is the same as the start value, and
        // - reversing shortening factor is 1.
        return action.start(
            FfiTransitionActionKind::CancelRemoveAndStart,
            input,
            input.current_value,
            input.current_value,
        );
    }

    action
}

fn value_is_current_color(value: *const StyleValueData) -> bool {
    matches!(
        unsafe { value.as_ref() },
        Some(StyleValueData::Keyword { keyword })
            if *keyword == crate::css::style_compute::keyword::CURRENTCOLOR
    )
}

fn computed_value(
    longhands: crate::css::style::ViewLonghands<'_>,
    overlay: Option<&crate::css::animated_overlay::AnimatedOverlay>,
    property_id: u16,
) -> *const StyleValueData {
    longhands
        .overlay_value(overlay, property_id)
        .or_else(|| longhands.handle(property_id))
        .expect("a transition property must have a computed value")
        .pointer()
}

/// Whether the records `first` and `second` compute `property_id` to different values, without their animations.
pub(crate) fn records_compute_differently(
    engine: &crate::css::style::StyleEngine,
    first: u64,
    second: u64,
    property_id: u16,
) -> bool {
    let value = |record| {
        let view = engine.style_record_view(record)?;
        Some(view.longhands().handle(property_id)?.pointer())
    };
    match (value(first), value(second)) {
        (Some(first), Some(second)) => !values_equal(first, second),
        _ => true,
    }
}

// Whether the computed value of the property is the currentcolor keyword, or a list of nothing else, which a change of
// color alone leaves the same. A value that holds currentcolor among other parts, like a shadow, can change in those.
fn originates_from_current_color(longhands: crate::css::style::ViewLonghands<'_>, property_id: u16) -> bool {
    let value = longhands
        .inheritance_dependent_value(property_id)
        .filter(|value| crate::css::style_value::retained_value_depends_on_current_color(value))
        .or_else(|| longhands.handle(property_id))
        .expect("a transition property must have a computed value");
    match value.data() {
        StyleValueData::ValueList { values, .. } => {
            !values.as_slice().is_empty()
                && values
                    .as_slice()
                    .iter()
                    .all(|value| value_is_current_color(value.data()))
        }
        value => value_is_current_color(value),
    }
}

fn prepare_transition_values(
    before_style: (
        crate::css::style::ViewLonghands<'_>,
        Option<&crate::css::animated_overlay::AnimatedOverlay>,
    ),
    after_longhands: crate::css::style::ViewLonghands<'_>,
    after_overlay: Option<&crate::css::animated_overlay::AnimatedOverlay>,
    inherited_animation: Option<crate::css::style::InheritedAnimatedValue<'_>>,
    property: &mut TransitionProperty,
) -> Option<bool> {
    let (before_longhands, before_overlay) = before_style;
    // The previous style can still hold the last sample of an ended transition.
    let before_overlay = before_overlay.filter(|overlay| {
        !property.has_ended_transition
            || overlay
                .get(property.property_id)
                .is_none_or(|entry| !entry.result_of_transition)
    });
    property.before_change_value = computed_value(before_longhands, before_overlay, property.property_id);
    if !property.has_matching_transition {
        return Some(false);
    }
    // NB: A record the engine derived holds an inherited animated value in its table, where one
    //     the host computed holds the ancestor's base value and an inherited overlay entry: the
    //     ancestor's entry and base value stand in for that entry and table value.
    if let Some(entry) = after_overlay
        .and_then(|overlay| overlay.get(property.property_id))
        .filter(|entry| !entry.result_of_transition && !entry.post_compute_adjustment)
        .or(match inherited_animation {
            Some(crate::css::style::InheritedAnimatedValue::Animation(entry)) => Some(entry),
            _ => None,
        })
    {
        property.before_change_value = entry.value_pointer();
        property.after_change_value = entry.value_pointer();
        let originates_from_current_color = value_is_current_color(entry.value_pointer());
        if property.has_running_transition {
            property.current_value = computed_value(after_longhands, after_overlay, property.property_id);
        }
        return Some(originates_from_current_color);
    } else if let Some(crate::css::style::InheritedAnimatedValue::BeneathTransitions(base_value)) = inherited_animation
    {
        property.after_change_value = std::ptr::from_ref(base_value);
    } else {
        property.after_change_value = computed_value(after_longhands, None, property.property_id);
    }
    if property.has_running_transition {
        property.current_value = computed_value(after_longhands, after_overlay, property.property_id);
    }
    // NB: Whether the table values originate from currentColor matters only where they differ, which the caller
    //     knows once the before-change value is final.
    None
}

/// A transition step's question to the style engine: what the step does to the transitions of its target as its style
/// changes from the record `before` to the record `after`, the record the target installed. The transitions resolve
/// their lengths against `after`.
pub(crate) struct TransitionDecision {
    pub(crate) before: std::sync::Arc<crate::css::style::pipeline::Record>,
    pub(crate) after: std::sync::Arc<crate::css::style::pipeline::Record>,
    /// The target's style node, where the target is an element: only an element's own record inherits from its
    /// inheritance parent.
    pub(crate) element: Option<crate::css::style::tree::StyleNodeID>,
    /// The style node of the element the target originates from, where the target is a pseudo-element that inherits
    /// from it, which highlight pseudo-elements do not.
    pub(crate) originating_element: Option<crate::css::style::tree::StyleNodeID>,
}

impl TransitionDecision {
    /// https://drafts.csswg.org/css-transitions-2/#starting
    /// `actions` as the step takes them, which start nothing where it leaves its target unrendered.
    pub(crate) fn actions_for_rendering<'a>(
        &self,
        actions: &'a [FfiTransitionAction],
        existing: &[FfiExistingTransition],
    ) -> std::borrow::Cow<'a, [FfiTransitionAction]> {
        use FfiTransitionActionKind as Kind;
        if self.renders_target(actions, existing) {
            return actions.into();
        }
        // Implementations must also cancel any running transitions on elements that are no longer being rendered and
        // remove transitions on them from the set of completed transitions.
        let held = |action: &FfiTransitionAction| {
            existing.iter().find(|transition| {
                transition.property_id == action.property_id && transition.custom_name == action.custom_name
            })
        };
        let actions = actions.iter().map(|action| {
            let kind = match action.kind {
                Kind::None => match held(action) {
                    Some(transition) if transition.running => Kind::Cancel,
                    Some(_) => Kind::Remove,
                    None => Kind::None,
                },
                Kind::Start => Kind::None,
                Kind::RemoveAndStart => Kind::Remove,
                Kind::CancelRemoveAndStart => Kind::Cancel,
                kind => kind,
            };
            FfiTransitionAction {
                kind,
                start_value: std::ptr::null(),
                ..*action
            }
        });
        actions.collect()
    }

    /// Whether the target's `display` is other than `none` as the step's style change event samples it. A transition of
    /// `display` that the step starts decides this, else the composed animations and retained transitions do.
    fn renders_target(&self, actions: &[FfiTransitionAction], existing: &[FfiExistingTransition]) -> bool {
        let display_action = actions.iter().find(|action| action.property_id == DISPLAY);
        if let Some(action) = display_action.filter(|action| !action.start_value.is_null()) {
            // SAFETY: The records of a started transition hold its timing function.
            let progress = unsafe { action.timing_function.as_ref() }
                .and_then(crate::css::style::effect_descriptions::easing_from_computed_timing_function)
                .map(|easing| started_transition_timing(action, easing))
                .and_then(|timing| timing.key(&timing.easing))
                .map(crate::animations::keyframes::offset_of_key);
            if let Some(progress) = progress {
                // https://drafts.csswg.org/css-display-4/#display-animation
                // During interpolation between none and any other display value, p values between 0 and 1 map to the
                // non-none value.
                // NB: The step transitions `display` toward its after-change value, so only one toward `none` can leave
                //     the target unrendered, once its eased progress reaches 1.
                // SAFETY: The records of a started transition hold its end value.
                let toward_none = matches!(unsafe { action.end_value.as_ref() }, Some(StyleValueData::Display { raw })
                    if crate::css::style_compute::display_is_none(*raw));
                return progress < 1.0 || !toward_none;
            }
        }

        // A transition supplies the overlay's `display` after the step only where the step keeps one of `display` that
        // has not ended.
        // FIXME: Tell which transition supplied the overlay's `display`, and read that of the animations beneath one
        //        the step ends instead of the target's own.
        let keeps_display_transition = display_action
            .is_some_and(|action| action.kind == FfiTransitionActionKind::None)
            && existing.iter().any(|transition| {
                transition.property_id == DISPLAY && transition.custom_name == 0 && !transition.ended
            });

        // FIXME: Where the target's own `display` becomes `none`, the host then terminates the CSS animations that may
        //        have kept it rendered here.
        let after = crate::css::style::StyleRecordView::of_host_record(&self.after);
        let overlay = after.animated_overlay.filter(|overlay| {
            keeps_display_transition || overlay.get(DISPLAY).is_some_and(|entry| !entry.result_of_transition)
        });
        !after.longhands().effective_display(overlay).is_none()
    }

    /// Runs the CSS Transitions decision algorithm for every property the after-change style's `transition-*` values
    /// name, then for every property of an `existing` transition they do not name, and answers one action per property
    /// in that order. The transitions resolve their transforms against `reference_box`, the transform reference box of
    /// the box of the target's element, where it was laid out.
    pub(crate) fn decide(
        &self,
        engine: &crate::css::style::StyleEngine,
        reference_box: Option<crate::css::css_pixels::CssPixelSize>,
        existing: &[FfiExistingTransition],
    ) -> Vec<FfiTransitionAction> {
        let after_longhands = crate::css::style::StyleRecordView::of_host_record(&self.after).longhands();
        // A declaration whose delay and duration are each the single value 0s starts nothing, so it matters only to a
        // target holding a transition it could cancel.
        if existing.is_empty()
            && crate::css::style_compute::transition_delay_and_duration_are_single_zero(after_longhands)
        {
            return Vec::new();
        }
        self.decide_over(engine, reference_box, None, None, existing)
    }

    /// What the values of the decision interpolate in, with `after_overlay` over the after-change record.
    fn animation_context<'a>(
        &'a self,
        engine: &crate::css::style::StyleEngine,
        reference_box: Option<crate::css::css_pixels::CssPixelSize>,
        after_overlay: Option<&'a crate::css::animated_overlay::AnimatedOverlay>,
    ) -> crate::css::animation::FfiAnimationContext<'a> {
        let after = crate::css::style::StyleRecordView::of_host_record(&self.after);
        let after_longhands = after.longhands();
        let mut context = crate::css::animation::FfiAnimationContext {
            allow_discrete: false,
            // The value that matters is the one in the after-change style.
            allow_keyword_size_interpolation: crate::css::animation::allows_keyword_size_interpolation(
                after_longhands,
                after_overlay,
            ),
            current_color: Some(
                after_longhands.effective_value(after_overlay, crate::css::property_metadata::property_id::COLOR),
            ),
            length_resolution_context: Some(engine.transition_length_resolution_context(&self.after)),
            has_transform_reference_box: false,
            transform_reference_box_width: 0.0,
            transform_reference_box_height: 0.0,
        };
        context.set_transform_reference_box(reference_box);
        context
    }

    /// Runs the CSS Transitions decision algorithm for the custom properties the after-change style's `transition-*`
    /// values name, then for those of `existing` transitions they do not name. The longhands are `decide`'s.
    pub(crate) fn decide_custom_properties(
        &self,
        engine: &crate::css::style::StyleEngine,
        existing: &[FfiExistingTransition],
    ) -> CustomPropertyDecisions {
        use crate::css::custom_properties::CustomPropertyStore;
        let mut decisions = CustomPropertyDecisions::default();
        let existing_for = |name: usize| existing.iter().find(|existing| existing.custom_name == name);
        let has_existing = existing.iter().any(|existing| existing.custom_name != 0);
        // A shared store gives both sides the same values, including the registry defaults.
        // Existing transitions may still need to be cancelled or reversed.
        let shared = same_custom_properties(&self.before, &self.after);
        if !has_existing && shared {
            return decisions;
        }
        let after = crate::css::style::StyleRecordView::of_host_record(&self.after);
        let after_longhands = after.longhands();
        if !has_existing && crate::css::style_compute::transition_delay_and_duration_are_single_zero(after_longhands) {
            return decisions;
        }
        let entries = crate::css::style_compute::custom_property_transition_entries(after_longhands);
        if !has_existing && entries.is_empty() {
            return decisions;
        }
        let before_store = self.before.custom_properties();
        let after_store = self.after.custom_properties();

        let mut names: Vec<ak::Utf16FlyString> = entries.named_properties().cloned().collect();
        // A `transition: all` entry names every custom property either style holds.
        if entries.names_all_properties() && !shared {
            for store in [before_store, after_store].into_iter().flatten() {
                names.extend(store.held_names().cloned());
            }
        }
        for existing in existing.iter().filter(|existing| existing.custom_name != 0) {
            // SAFETY: The caller keeps the name of the transition alive.
            names.push(unsafe { ak::Utf16FlyString::from_raw_borrowed(existing.custom_name) });
        }
        names.sort_unstable_by_key(ak::Utf16FlyString::raw_identity);
        names.dedup_by_key(|name| name.raw_identity());

        let registry = engine.custom_property_registry();
        let value_in = |store: Option<&std::sync::Arc<CustomPropertyStore>>, name: &ak::Utf16FlyString| {
            store
                .and_then(|store| store.get(name.raw_identity()))
                .map_or_else(|| registry.initial_value(&name.to_utf16()), |entry| entry.value.clone())
        };
        let context = self.animation_context(engine, None, after.animated_overlay);
        for name in names {
            let raw_name = name.raw_identity();
            let existing = existing_for(raw_name);
            let mut property = TransitionProperty::new(
                crate::css::property_metadata::property_id::CUSTOM,
                entries.entry_for(raw_name),
                existing,
            );
            let before_value = value_in(before_store, &name);
            let after_value = value_in(after_store, &name);
            property.before_change_value = before_value.pointer();
            property.after_change_value = after_value.pointer();
            if let Some(existing) = existing.filter(|existing| existing.running) {
                property.current_value = existing.custom_current_value;
            }
            let mut action = decide_transition(&context, &property, false);
            action.custom_name = raw_name;
            if action.kind == FfiTransitionActionKind::None && action.start_value.is_null() && existing.is_none() {
                continue;
            }
            decisions.actions.push(action);
            decisions.values.extend([before_value, after_value]);
            decisions.names.push(name);
        }
        decisions
    }

    /// As `decide`, using the caller's transition entries and animated values where given. A hover step has
    /// already expanded the entries and sampled the running transitions over the after-change record.
    fn decide_over(
        &self,
        engine: &crate::css::style::StyleEngine,
        reference_box: Option<crate::css::css_pixels::CssPixelSize>,
        after_overlay: Option<&crate::css::animated_overlay::AnimatedOverlay>,
        entries: Option<&[TransitionEntry]>,
        existing: &[FfiExistingTransition],
    ) -> Vec<FfiTransitionAction> {
        let inheritance_parent = self
            .originating_element
            .or_else(|| self.element.and_then(|element| engine.inheritance_parent(element)));
        let before = crate::css::style::StyleRecordView::of_host_record(&self.before);
        let after = crate::css::style::StyleRecordView::of_host_record(&self.after);
        let (before_longhands, before_overlay) = (before.longhands(), before.animated_overlay);
        let after_longhands = after.longhands();
        let after_overlay = after_overlay.or(after.animated_overlay);
        let context = self.animation_context(engine, reference_box, after_overlay);
        let existing_for = |property_id| existing.iter().find(|existing| existing.property_id == property_id);
        // OPTIMIZATION: A target inherits an animated value only from an ancestor holding one, so one walk up the
        //               tree, taken for the first inherited property, answers for every property where none does.
        let ancestors_hold_animated_values = std::cell::OnceCell::new();
        let inherits_animated_values = |parent: crate::css::style::tree::StyleNodeID| {
            *ancestors_hold_animated_values.get_or_init(|| engine.inheritance_chain_holds_animated_values(parent))
        };
        let shared_longhands = before_longhands.shared_with(after_longhands);
        let filtered_entries;
        let entries = if let Some(entries) = entries {
            entries
        } else {
            // OPTIMIZATION: Avoid expanding `all` into hundreds of entries that the filter below would
            //               discard. Keep shared values where an animation may change them or there's a
            //               transition to act on.
            filtered_entries = crate::css::style_compute::transition_entries(after_longhands, || {
                if inheritance_parent.is_some_and(inherits_animated_values) {
                    return None;
                }
                let animated = before_overlay
                    .into_iter()
                    .chain(after_overlay)
                    .flat_map(|overlay| overlay.entries())
                    .map(|entry| entry.property);
                let active = animated.chain(existing.iter().map(|transition| transition.property_id));
                Some(shared_longhands.longhands_to_compare(crate::css::computed_values::longhand_mask(active)))
            });
            &filtered_entries
        };
        let matched = entries
            .iter()
            .map(|entry| (entry.property_id, Some(entry), existing_for(entry.property_id)));
        let unmatched = existing
            .iter()
            .filter(|existing| {
                existing.custom_name == 0 && entries.iter().all(|entry| entry.property_id != existing.property_id)
            })
            .map(|existing| (existing.property_id, None, Some(existing)));
        // OPTIMIZATION: A `transition: all` entry names every longhand, and a style change moves few of them. A
        //               longhand that both records hold the very same value of, with no overlay entry for it, no
        //               animated value to inherit and no transition to act on, is one the step leaves alone.
        matched
            .chain(unmatched)
            .filter(|&(property_id, _, existing)| {
                let holds_the_same_value = existing.is_none()
                    && shared_longhands.holds(property_id)
                    && before_overlay.is_none_or(|overlay| overlay.get(property_id).is_none())
                    && after_overlay.is_none_or(|overlay| overlay.get(property_id).is_none())
                    && !inheritance_parent.is_some_and(|parent| {
                        after_longhands.is_inherited(property_id) && inherits_animated_values(parent)
                    });
                !holds_the_same_value
            })
            .filter_map(|(property_id, entry, existing)| {
                let mut property = TransitionProperty::new(property_id, entry, existing);
                let inherited_animation = inheritance_parent
                    .filter(|&parent| {
                        after_longhands.is_inherited(property_id)
                            && after_overlay
                                .and_then(|overlay| overlay.get(property_id))
                                .is_none_or(|entry| !entry.inherited)
                            && inherits_animated_values(parent)
                    })
                    .and_then(|parent| engine.inherited_animated_value(parent, after_longhands, property_id));
                let overlay_values_originate_from_current_color = prepare_transition_values(
                    (before_longhands, before_overlay),
                    after_longhands,
                    after_overlay,
                    inherited_animation,
                    &mut property,
                );
                // Without a transition to update, the only possible action is to start one, which
                // requires different before- and after-change values.
                let same_value = std::ptr::eq(property.before_change_value, property.after_change_value);
                if same_value && existing.is_none() {
                    return None;
                }
                let values_originate_from_current_color =
                    overlay_values_originate_from_current_color.unwrap_or_else(|| {
                        !same_value
                            && originates_from_current_color(before_longhands, property_id)
                            && originates_from_current_color(after_longhands, property_id)
                    });
                let action = decide_transition(&context, &property, values_originate_from_current_color);
                // Keep no-op actions only for existing transitions.
                (existing.is_some() || action.kind != FfiTransitionActionKind::None || !action.start_value.is_null())
                    .then_some(action)
            })
            .collect()
    }
}

/// What a transition step does to the transitions of custom properties, with what its actions point into.
#[derive(Default)]
pub(crate) struct CustomPropertyDecisions {
    pub(crate) actions: Vec<FfiTransitionAction>,
    values: Vec<crate::css::style_value::RetainedStyleValueData>,
    names: Vec<ak::Utf16FlyString>,
}

/// What the transition step a style update's row owes decides, where nothing but the engine's records decides it
/// (see [`DecidedTransitionStep::of_rows`]).
pub(crate) struct RowTransitions {
    pub(crate) node: crate::css::style::tree::StyleNodeID,
    /// The records the step decided over: the before-change style, and the record the row moves the element to.
    pub(crate) before: std::sync::Arc<crate::css::style::pipeline::Record>,
    pub(crate) after: std::sync::Arc<crate::css::style::pipeline::Record>,
    actions: Vec<FfiTransitionAction>,
    /// The time of the style change event, in the document timeline's milliseconds, where the caller knew it.
    at: Option<f64>,
    /// The transitions the element runs, the host's or those a lane's hover started, as they stood when the step was
    /// decided.
    running: Vec<RunningTransitionAt>,
    /// The host's transitions the earlier steps of a lane's hover on the element saw.
    host_seen_before: HostTransitionsSeen,
    /// The values of the running transitions over the after-change style, which the decision read their current values
    /// from, kept until the values it compared are retained.
    #[expect(dead_code, reason = "the actions point into it")]
    after_overlay: Option<Box<crate::css::animated_overlay::AnimatedOverlay>>,
}

/// Whether `before` and `after` hold the same custom-property environment.
fn same_custom_properties(
    before: &crate::css::style::pipeline::Record,
    after: &crate::css::style::pipeline::Record,
) -> bool {
    match (before.custom_properties(), after.custom_properties()) {
        (Some(before), Some(after)) => std::sync::Arc::ptr_eq(before, after),
        (None, None) => true,
        _ => false,
    }
}

/// A transition an element runs, as it stands at the time a step decides at: one the host runs, as the engine's
/// description of its effect says, or one a lane's hover started, as the lane runs it.
struct RunningTransitionAt {
    /// The description of its effect, which a sample of it composes: the host's, or the lane's own.
    description: std::sync::Arc<crate::css::style::effect_descriptions::EffectDescription>,
    /// The identity of the host's effect, where the host runs it.
    host_identity: Option<crate::animations::effect::AnimationEffectId>,
    property_id: u16,
    /// The key its keyframes are sampled at then, or none once it has ended.
    key: Option<f64>,
    /// Whether it is past its active interval then and no longer contributes a value.
    ended: bool,
    /// Its local time then, which it runs on from.
    local_time: f64,
    timing: crate::css::style::animations::EffectTiming,
    start_value: *const StyleValueData,
    end_value: *const StyleValueData,
    reversing_adjusted_start_value: *const StyleValueData,
    reversing_shortening_factor: f64,
    /// The timing function it eases with, where a lane's hover started it: the host keeps that of its own.
    timing_function: *const StyleValueData,
    /// The time it started at, in the document timeline's milliseconds: that of the style change event that started it,
    /// where a lane's hover started it.
    started_at: f64,
}

/// The transitions the host runs on the element `node` names, as they stand at `at`, the time a step decides at, in
/// the document timeline's milliseconds. The CSS animations the host runs on it are not among them: the ticks sample
/// those as they are.
fn host_transitions_at(
    engine: &crate::css::style::StyleEngine,
    node: crate::css::style::tree::StyleNodeID,
    at: f64,
) -> Result<Vec<RunningTransitionAt>, &'static str> {
    use crate::css::style::animations::AnimationTimelineSamples;
    let effects = engine.element_animation_effects(node, 0);
    if effects.is_empty() {
        return Err("an element with animations the host has not described");
    }
    let samples = AnimationTimelineSamples::at_tick(at, &[]);
    effects
        .iter()
        .filter_map(|effect| {
            if !effect.is_transition() {
                return None;
            }
            let Some(timing) = effect.effect_timing() else {
                return Some(Err("a transition the host has not sampled"));
            };
            // An idle transition, one with neither a start time nor a hold time, runs nothing.
            if timing.has_no_time() {
                return None;
            }
            Some(host_transition_at(effect, timing, samples, at))
        })
        .collect()
}

/// The transition the host runs of the effect `effect`, with `timing`, as it stands with its timeline at `samples`, the
/// time `at` a step decides at. A transition whose play is pending holds its start until the host's next rendering
/// update resolves its start time: it runs from the time the step decides at, which the host takes in. One that script
/// paused, or set to run at another rate, the lane cannot run on as the host does.
fn host_transition_at(
    effect: &crate::css::style::effect_descriptions::PublishedEffect,
    timing: crate::css::style::animations::EffectTiming,
    samples: crate::css::style::animations::AnimationTimelineSamples<'_>,
    at: f64,
) -> Result<RunningTransitionAt, &'static str> {
    if timing.is_paused() {
        return Err("a paused transition");
    }
    if timing.timing.playback().playback_rate != 1.0 {
        return Err("a transition that runs at another rate");
    }
    let reversing = effect.reversing().ok_or("a transition the host has not described")?;
    let key = timing
        .key_at(samples)
        .ok_or("a transition on a timeline a tick does not move")?;
    let local_time = timing
        .local_time_at(samples)
        .ok_or("a transition on a timeline a tick does not move")?;
    let ended = timing
        .has_ended_at(samples)
        .ok_or("a transition on a timeline a tick does not move")?;
    let (property_id, start_value, end_value) =
        transition_values(effect).ok_or("a transition the host has not described")?;
    Ok(RunningTransitionAt {
        description: effect.description().clone(),
        host_identity: Some(effect.identity),
        property_id,
        key,
        ended,
        local_time,
        timing,
        start_value,
        end_value,
        reversing_adjusted_start_value: reversing.adjusted_start_value.pointer(),
        reversing_shortening_factor: reversing.shortening_factor,
        timing_function: std::ptr::null(),
        started_at: at - local_time,
    })
}

/// The property a transition's effect animates, and the values it runs between, where its two keyframes each declare a
/// value of the same property.
fn transition_values(
    effect: &crate::css::style::effect_descriptions::PublishedEffect,
) -> Option<(u16, *const StyleValueData, *const StyleValueData)> {
    use crate::animations::keyframes::KeyframeValue;
    let [start, end] = effect.keyframes() else {
        return None;
    };
    let value = |keyframe| {
        let mut declarations = effect.declarations_of(keyframe);
        match (declarations.next(), declarations.next()) {
            (Some(declaration), None) => match &declaration.value {
                KeyframeValue::Declared(value) => Some((declaration.property_id, value.pointer())),
                KeyframeValue::ElementValue => None,
            },
            _ => None,
        }
    };
    let (property_id, start_value) = value(start)?;
    let (end_property_id, end_value) = value(end)?;
    (property_id == end_property_id).then_some((property_id, start_value, end_value))
}

impl RowTransitions {
    /// Whether the step `row` owes has no before-change style to start transitions from: the host holds no style for
    /// the element, as below an element it did not display, or held none before the epoch, or the style it moves from
    /// is under `display: none`.
    fn moves_from_no_rendered_style(
        engine: &crate::css::style::StyleEngine,
        row: &crate::css::style::bridge::FfiStyleDelta,
    ) -> bool {
        let Some(node) = crate::css::style::tree::StyleNodeID::from_raw(row.style_node) else {
            return false;
        };
        if !row.owes_a_transition_step || row.owes_an_animation_plan || row.pseudo_kind != u8::MAX {
            return false;
        }
        if !engine.host_holds_style(node) || matches!(engine.transition_baseline(node, u8::MAX), Some(None)) {
            return true;
        }
        Self::before_change_record(engine, node, row).is_some_and(|before| {
            crate::css::style::StyleRecordView::of_host_record(before).dependency_flags
                & crate::css::computed_longhand_table::IN_DISPLAY_NONE_SUBTREE
                != 0
        })
    }

    /// The element of `row` where the step it owes reads nothing of the element but the records it moves between: it
    /// runs no animation, and no earlier sample of one left anything a sample reads.
    fn node_deciding_over_records_alone(
        engine: &crate::css::style::StyleEngine,
        row: &crate::css::style::bridge::FfiStyleDelta,
    ) -> Option<crate::css::style::tree::StyleNodeID> {
        use crate::css::style::bridge::element_adjustment_fact::HAS_ANIMATIONS;
        if !row.owes_a_transition_step || row.owes_an_animation_plan || row.pseudo_kind != u8::MAX {
            return None;
        }
        let node = crate::css::style::tree::StyleNodeID::from_raw(row.style_node)?;
        (engine.element_adjustment_facts(node) & HAS_ANIMATIONS == 0
            && !engine.keyframes_read_parent_reset_values(node)
            && engine.sampled_custom_property_store(node).is_none())
        .then_some(node)
    }

    /// The before-change style of the step `row` owes its element `node`: the record the epoch keeps for it, none where
    /// the element held no style before the epoch, or else the record it held.
    fn before_change_record<'a>(
        engine: &'a crate::css::style::StyleEngine,
        node: crate::css::style::tree::StyleNodeID,
        row: &crate::css::style::bridge::FfiStyleDelta,
    ) -> Option<&'a std::sync::Arc<crate::css::style::pipeline::Record>> {
        engine
            .transition_baseline(node, u8::MAX)
            .unwrap_or_else(|| engine.host_record(row.old_style_record))
    }

    /// Decides the step `row` owes, with the transform reference box of the element's box where one is known, or
    /// answers why the host has to.
    ///
    /// `at`, the time of the style change event in the document timeline's milliseconds where the caller knows it,
    /// decides the step of an element whose animations are all transitions the engine describes, as they stand then,
    /// and of one whose transitions name values it inherits from ancestors that run none. `lane` names the transitions
    /// a lane's hover started on the element, which it runs in place of the host's, where it runs any: the step decides
    /// over those as they stand at `at`.
    fn decide(
        engine: &mut crate::css::style::StyleEngine,
        row: &crate::css::style::bridge::FfiStyleDelta,
        reference_box: Option<crate::css::css_pixels::CssPixelSize>,
        at: Option<f64>,
        lane: Option<LaneTransitions<'_>>,
    ) -> Result<Self, &'static str> {
        use crate::css::property_metadata::property_id as prop;
        use crate::css::style::bridge::element_adjustment_fact::HAS_ANIMATIONS;

        if !row.owes_a_transition_step || row.owes_an_animation_plan || row.pseudo_kind != u8::MAX {
            return Err("a row that owes no step of its own");
        }
        let node = crate::css::style::tree::StyleNodeID::from_raw(row.style_node).ok_or("no style node")?;
        let (running, lane_effects, host_seen_before) =
            match (lane, engine.element_adjustment_facts(node) & HAS_ANIMATIONS != 0, at) {
                (Some(lane), _, Some(at)) => (
                    lane.transitions.running_at(at - lane.start_time)?,
                    Some(&lane.transitions.effects[..]),
                    lane.transitions.host_seen.clone(),
                ),
                (Some(_), _, None) => return Err("transitions a lane runs"),
                (None, false, _) => (Vec::new(), None, HostTransitionsSeen::default()),
                (None, true, Some(at)) => (
                    host_transitions_at(engine, node, at)?,
                    None,
                    HostTransitionsSeen::default(),
                ),
                (None, true, None) => return Err("an element with animations"),
            };
        let before = Self::before_change_record(engine, node, row)
            .ok_or("a record that is gone")?
            .clone();
        let after = engine
            .host_record(row.new_style_record)
            .ok_or("a record that is gone")?
            .clone();
        let before_view = crate::css::style::StyleRecordView::of_host_record(&before);
        let after_view = crate::css::style::StyleRecordView::of_host_record(&after);
        let after_longhands = after_view.longhands();
        if (before_view.dependency_flags | after_view.dependency_flags)
            & crate::css::computed_longhand_table::IN_DISPLAY_NONE_SUBTREE
            != 0
        {
            return Err("a style under display: none");
        }
        if after_view.animated_overlay.is_some() {
            return Err("an animated record");
        }
        // The host holds the custom property values a transition runs over.
        let custom_entries = crate::css::style_compute::custom_property_transition_entries(after_longhands);
        if !custom_entries.is_empty() && !same_custom_properties(&before, &after) {
            return Err("a transition of a custom property");
        }
        // A declaration whose delay and duration are each the single value 0s starts nothing, so it matters only to an
        // element running transitions it could cancel, as `TransitionDecision::decide` has it.
        let entries = if running.is_empty()
            && crate::css::style_compute::transition_delay_and_duration_are_single_zero(after_longhands)
        {
            Vec::new()
        } else {
            // OPTIMIZATION: `all` names transform. Without its reference box we will leave the step to
            //               the host, so avoid expanding `all` into hundreds of longhands just to find it.
            if reference_box.is_none() && custom_entries.names_all_properties() {
                return Err("a transition of transform");
            }
            crate::css::style_compute::transition_entries(after_longhands, || None)
        };
        // A transform interpolates against the box it transforms.
        if reference_box.is_none() && entries.iter().any(|entry| entry.property_id == prop::TRANSFORM) {
            return Err("a transition of transform");
        }
        // An inherited value moves with the animations of the ancestors it comes from, which the main thread composes. Only a
        // caller that knows the time of the style change takes the values of ancestors that run none.
        if entries
            .iter()
            .any(|entry| after_longhands.is_inherited(entry.property_id))
            && (at.is_none() || engine.inheritance_ancestors_animate(node))
        {
            return Err("a transition of an inherited value");
        }
        // The transitions the element runs, as the host's step hands them to the decision.
        let existing: Vec<_> = running
            .iter()
            .map(|transition| FfiExistingTransition {
                property_id: transition.property_id,
                custom_name: 0,
                custom_current_value: std::ptr::null(),
                running: transition.key.is_some(),
                ended: transition.ended,
                end_value: transition.end_value,
                reversing_adjusted_start_value: transition.reversing_adjusted_start_value,
                // The output of the timing function of a running transition at the time of the style change event.
                timing_function_output: transition.key.map_or(0.0, crate::animations::keyframes::offset_of_key),
                reversing_shortening_factor: transition.reversing_shortening_factor,
            })
            .collect();
        // The after-change style holds the current values of the transitions the element runs, as the overlay of the
        // record the host installed holds them.
        let after_overlay = match (running.is_empty(), at) {
            (false, Some(at)) => {
                let mut composed = crate::css::style_compute::SampledEffects::new();
                for transition in &running {
                    if let Some(current_key) = transition.key {
                        composed.push(crate::css::animation::SampledAnimationEffect {
                            accumulated_iterations: 0.0,
                            description: transition.description.clone(),
                            current_key,
                        });
                    }
                }
                let mut overlay = Box::new(crate::css::animated_overlay::AnimatedOverlay::default());
                engine
                    .sample_over_record(
                        node,
                        &after,
                        &mut overlay,
                        lane_effects,
                        composed,
                        reference_box,
                        crate::css::style::animations::AnimationTimelineSamples::at_tick(at, &[]),
                    )
                    .map_err(|_| "a transition sample the host composes")?;
                Some(overlay)
            }
            _ => None,
        };
        let decision = TransitionDecision {
            before,
            after,
            element: Some(node),
            originating_element: None,
        };
        let actions = decision.decide_over(
            engine,
            reference_box,
            after_overlay.as_deref(),
            Some(&entries),
            &existing,
        );
        let TransitionDecision { before, after, .. } = decision;
        Ok(Self {
            node,
            before,
            after,
            actions,
            at,
            running,
            host_seen_before,
            after_overlay,
        })
    }
}

/// The host's transitions the steps of a lane's hover on an element saw, by their effects' identities.
#[derive(Clone, Default)]
pub(crate) struct HostTransitionsSeen {
    /// Those a step ended as they ran, in place of which the host runs what the steps decided.
    pub(crate) cancelled: smallvec::SmallVec<[crate::animations::effect::AnimationEffectId; 2]>,
    /// Every one a step decided beside, whether it ran then, ended by itself, or a step ended it: one the steps neither
    /// ended nor left running ended by itself.
    pub(crate) seen: smallvec::SmallVec<[crate::animations::effect::AnimationEffectId; 2]>,
}

/// The transitions a lane's hover started on an element, which the lane runs in place of those the host runs on it,
/// with when it started them, in the document timeline's milliseconds.
#[derive(Clone, Copy)]
pub(crate) struct LaneTransitions<'a> {
    pub(crate) transitions: &'a HoverTransitions,
    pub(crate) start_time: f64,
}

/// The transition step a style update decided beside the row of an element that owes one, which the host's step
/// reads rather than asking where it decides over the same inputs.
pub(crate) struct DecidedTransitionStep {
    node: u32,
    decided: std::sync::Arc<DecidedMove>,
}

/// What a transition step decides for each element a style update moves from the record `before` to the record `after`.
pub(crate) struct DecidedMove {
    before: std::sync::Arc<crate::css::style::pipeline::Record>,
    after: std::sync::Arc<crate::css::style::pipeline::Record>,
    actions: Box<[FfiTransitionAction]>,
    /// The first sample of the transitions the step starts.
    fresh_sample: Option<FreshTransitionSample>,
}

// SAFETY: The values a decision points at live in the records it decided over, which it holds, and nothing writes them.
unsafe impl Send for DecidedMove {}
// SAFETY: As above.
unsafe impl Sync for DecidedMove {}

impl DecidedTransitionStep {
    /// Decides the steps `rows` owe where the host's step decides over nothing but what the engine holds: the element
    /// runs no animation and owes no animation plan, so the record the row moves it to is its after-change style; its
    /// before-change style is the one the epoch keeps for it, or else the record it held; and no property its
    /// transitions name reads a value it inherits, which an ancestor's animation can move before the host decides, or
    /// its box, which a frame can lay out first. Each transition is decided as one the element has none of yet, which
    /// the host checks.
    // OPTIMIZATION: Such a step reads nothing of its element but the two records, and the elements of a list often make
    //               the same move, so each move is decided once.
    pub(crate) fn of_rows(
        engine: &mut crate::css::style::StyleEngine,
        rows: &[crate::css::style::bridge::FfiStyleDelta],
    ) -> Vec<Self> {
        // NB: A move keeps its records alive, so that no other record takes the address one is found by.
        let mut moves = crate::css::style::fast_hash::FastMap::default();
        rows.iter()
            .filter_map(|row| {
                let node = RowTransitions::node_deciding_over_records_alone(engine, row)?;
                let records = [
                    RowTransitions::before_change_record(engine, node, row)?.clone(),
                    engine.host_record(row.new_style_record)?.clone(),
                ];
                let (_, decided) = moves
                    .entry(records.each_ref().map(std::sync::Arc::as_ptr))
                    .or_insert_with(|| (records, DecidedMove::of_row(engine, row)));
                Some(Self {
                    node: row.style_node,
                    decided: decided.clone()?,
                })
            })
            .collect()
    }

    pub(crate) fn node(&self) -> u32 {
        self.node
    }

    /// Answers the step `decision` asks from this one, where it asks the same: from the same records, of a target with
    /// no `existing` transition.
    pub(crate) fn answer(
        &self,
        decision: &TransitionDecision,
        existing: &[FfiExistingTransition],
    ) -> Option<&std::sync::Arc<DecidedMove>> {
        (std::sync::Arc::ptr_eq(&decision.before, &self.decided.before)
            && std::sync::Arc::ptr_eq(&decision.after, &self.decided.after)
            && existing.is_empty())
        .then_some(&self.decided)
    }
}

impl DecidedMove {
    fn of_row(
        engine: &mut crate::css::style::StyleEngine,
        row: &crate::css::style::bridge::FfiStyleDelta,
    ) -> Option<std::sync::Arc<Self>> {
        let RowTransitions {
            node,
            before,
            after,
            actions,
            ..
        } = RowTransitions::decide(engine, row, None, None, None).ok()?;
        let fresh_sample = FreshTransitionSample::of_step(engine, node, &after, &actions);
        Some(std::sync::Arc::new(Self {
            before,
            after,
            actions: actions.into_boxed_slice(),
            fresh_sample,
        }))
    }

    pub(crate) fn actions(&self) -> &[FfiTransitionAction] {
        &self.actions
    }

    pub(crate) fn fresh_sample(&self) -> Option<&FreshTransitionSample> {
        self.fresh_sample.as_ref()
    }
}

/// The first sample of the transitions a decided step starts, taken beside the step over the record it moves its
/// element to, which the host's sample of them reads rather than asks. Each transition has only just started, so it
/// samples at the key its delay and easing give at its start, whatever the time.
pub(crate) struct FreshTransitionSample {
    after: std::sync::Arc<crate::css::style::pipeline::Record>,
    /// The key each transition the step starts samples at, in the order the step starts them.
    keys: Box<[f64]>,
    overlay: crate::css::animated_overlay::AnimatedOverlay,
    result: crate::css::style_compute::HostAnimationSampleResult,
}

impl FreshTransitionSample {
    /// Samples the transitions `actions` start over `after`, each between the values and with the easing the action
    /// names, as the host starts them: delayed, filling backwards, and held at their start.
    fn of_step(
        engine: &mut crate::css::style::StyleEngine,
        node: crate::css::style::tree::StyleNodeID,
        after: &std::sync::Arc<crate::css::style::pipeline::Record>,
        actions: &[FfiTransitionAction],
    ) -> Option<Self> {
        let fresh = started_transition_effects(actions)?;
        let mut composed = crate::css::style_compute::SampledEffects::new();
        for effect in &fresh {
            composed.push(crate::css::animation::SampledAnimationEffect {
                accumulated_iterations: 0.0,
                description: effect.description().clone(),
                current_key: effect.key()?,
            });
        }
        if composed.is_empty() {
            return None;
        }
        let keys = composed.iter().map(|effect| effect.current_key).collect();
        let mut overlay = crate::css::animated_overlay::AnimatedOverlay::default();
        let result = engine
            .sample_over_record(
                node,
                after,
                &mut overlay,
                Some(&fresh),
                composed,
                None,
                crate::css::style::animations::AnimationTimelineSamples::default(),
            )
            .ok()?;
        // The preparation is keyed by the step's own effects, which the host's are not.
        overlay.animation_preparation = None;
        Some(Self {
            after: after.clone(),
            keys,
            overlay,
            result,
        })
    }

    /// Answers the host's sample `input`, where it samples what this one did: the transitions the step started, over
    /// the record it moved its element to, each at the key this one sampled it at. Writes the overlay into the working
    /// set and answers what the sample found, with the timing each effect was sampled with, which the engine keeps.
    pub(crate) fn answer(
        &self,
        input: &crate::css::style_compute::AnimationSampleInput,
        host: &mut dyn crate::css::style_compute::AnimationSampleHost,
    ) -> Option<(
        crate::css::style_compute::HostAnimationSampleResult,
        crate::css::style::animations::SampledEffectTimings,
    )> {
        if !input
            .style_record
            .as_ref()
            .is_some_and(|record| std::sync::Arc::ptr_eq(record, &self.after))
            || input.has_animated_overlay
        {
            return None;
        }
        let effects = &input.effects;
        if effects.len() != self.keys.len() {
            return None;
        }
        let samples_alike = effects.iter().zip(&self.keys).all(|(effect, key)| {
            effect
                .timing
                .key(effect.description.timing_function.as_easing())
                .is_some_and(|sampled_key| sampled_key.to_bits() == key.to_bits())
        });
        if !samples_alike {
            return None;
        }
        let timings = effects
            .iter()
            .map(|effect| (effect.description.identity, effect.timing))
            .collect();
        if self.result.outcome == crate::css::style_compute::HostAnimationSampleOutcome::Evaluated {
            *host.overlay_for_mutation() = self.overlay.clone();
        }
        Some((self.result.clone(), timings))
    }
}

/// The effects of the transitions `actions` start, each between the values and with the easing the action names, with
/// the timing the host starts them with: delayed, filling backwards, and held at their start. None where an action does
/// other than start a transition, or an easing cannot be read.
fn started_transition_effects(
    actions: &[FfiTransitionAction],
) -> Option<Vec<crate::css::style::effect_descriptions::PublishedEffect>> {
    use crate::css::style::effect_descriptions::PublishedEffect;
    use crate::css::style_value::{RetainedStyleValueData, retain_style_value};

    let mut effects = Vec::new();
    for action in actions {
        match action.kind {
            FfiTransitionActionKind::None => continue,
            FfiTransitionActionKind::Start => {}
            _ => return None,
        }
        // SAFETY: The action's timing function lives in the record the step moves to.
        let easing = crate::css::style::effect_descriptions::easing_from_computed_timing_function(unsafe {
            &*action.timing_function
        })?;
        let identity = crate::animations::effect::AnimationEffectId(effects.len() as u64 + 1);
        // SAFETY: The decision compared live values, which the records it decided over hold.
        let [start, end] = [action.start_value, action.end_value]
            .map(|value| unsafe { RetainedStyleValueData::from_retained_pointer(retain_style_value(value)) });
        effects.push(PublishedEffect::lane_transition(
            identity,
            action.property_id,
            start,
            end,
            started_transition_timing(action, easing),
        ));
    }
    Some(effects)
}

/// The transitions the move of a hover's row leaves its element running, which the render owner shows in the element's
/// box, sampling them itself: those the move started, and those it ran before that run on. The host takes them in from
/// the time they started here.
#[derive(Clone)]
pub(crate) struct HoverTransitions {
    pub(crate) node: crate::css::style::tree::StyleNodeID,
    /// The record the row moved its element to, the after-change style, which the transitions sample over.
    pub(crate) after: u64,
    effects: Vec<crate::css::style::effect_descriptions::PublishedEffect>,
    /// How each of the effects runs.
    runs: Vec<HoverTransitionRun>,
    /// The properties the transitions animate.
    properties: Vec<u16>,
    /// How long after they start the transitions have all ended, in milliseconds.
    pub(crate) duration: f64,
    /// Whether the render owner decided the step over transitions the element ran, the host's or those a hover started,
    /// as they stood when it started.
    pub(crate) decided_over_running: bool,
    /// The host's transitions the hover's steps on the element saw, this one's and those before it.
    pub(crate) host_seen: HostTransitionsSeen,
    /// The properties of the running transitions of the host's that the step ended.
    pub(crate) ended_host_properties: smallvec::SmallVec<[u16; 2]>,
    /// The element's descendants that inherit an inherited property the transitions animate, in tree order, each with
    /// the properties it inherits, whose values the render owner composes over them as it samples the transitions.
    pub(crate) inheriting: crate::css::style::hover_lane::InheritingDescendants,
    /// Whether every element in the element's subtree inherits what the transitions animate, so that the render owner
    /// repaints it all as it samples them.
    pub(crate) inheriting_covers_subtree: bool,
}

/// How a transition a hover's step leaves its element running runs.
#[derive(Clone)]
struct HoverTransitionRun {
    timing: crate::css::style::animations::EffectTiming,
    /// Its local time as the step happens: none for one the step starts, and how far it ran for one that runs on.
    local_time: f64,
    reversing_adjusted_start_value: crate::css::style_value::RetainedStyleValueData,
    reversing_shortening_factor: f64,
    /// The timing function it eases with, where a hover started it.
    timing_function: Option<crate::css::style_value::RetainedStyleValueData>,
    /// The identity of the host's effect, where the host runs it.
    host_identity: Option<crate::animations::effect::AnimationEffectId>,
    /// The time it started at, in the document timeline's milliseconds: that of the style change event that started it,
    /// where a hover started it.
    started_at: f64,
}

/// A timing a transition starts with: delayed, filling backwards, and held at its start.
fn started_transition_timing(
    action: &FfiTransitionAction,
    easing: crate::css::easing::Easing,
) -> crate::css::style::animations::EffectTiming {
    use crate::animations::snapshot::{CompactEffectTiming, EffectTimingSnapshot};
    use crate::animations::timing::{
        AnimationEffectTiming, AnimationPlayback, FillMode, OptionalTimeValue, PlaybackDirection, TimeValue,
    };
    crate::css::style::animations::EffectTiming {
        timing: CompactEffectTiming::from(&EffectTimingSnapshot {
            effect: AnimationEffectTiming {
                start_delay: TimeValue::milliseconds(action.delay),
                end_delay: TimeValue::milliseconds(0.0),
                iteration_duration: TimeValue::milliseconds(action.active_duration),
                iteration_start: 0.0,
                iteration_count: 1.0,
                fill_mode: FillMode::Backwards,
                playback_direction: PlaybackDirection::Normal,
            },
            playback: AnimationPlayback {
                hold_time: OptionalTimeValue::from(Some(TimeValue::milliseconds(0.0))),
                ..AnimationPlayback::default()
            },
            ..EffectTimingSnapshot::default()
        }),
        easing,
    }
}

/// The effects of the transitions a step decided over the transitions an element runs leaves it running, each with how
/// it runs: those it starts, between the values its actions name, and those that run on, as they ran.
fn hover_transition_effects(
    decision: &RowTransitions,
) -> Result<
    (
        Vec<crate::css::style::effect_descriptions::PublishedEffect>,
        Vec<HoverTransitionRun>,
    ),
    &'static str,
> {
    use crate::css::style::effect_descriptions::PublishedEffect;
    use crate::css::style_value::{RetainedStyleValueData, retain_style_value};
    use FfiTransitionActionKind as Kind;
    // SAFETY: The values a decision compared live in the records it decided over, or in the effects of the transitions
    //         it decided over, which the caller keeps live.
    let retain = |value: *const StyleValueData| {
        (!value.is_null()).then(|| unsafe { RetainedStyleValueData::from_retained_pointer(retain_style_value(value)) })
    };
    let mut effects = Vec::new();
    let mut runs = Vec::new();
    for action in &decision.actions {
        let running = decision
            .running
            .iter()
            .find(|transition| transition.property_id == action.property_id);
        let identity = crate::animations::effect::AnimationEffectId(effects.len() as u64 + 1);
        match action.kind {
            Kind::None => {
                // A running transition the step leaves runs on as it ran. So does one a hover started that has ended,
                // which the host takes in as the screen showed it, a completed transition of the property.
                if let Some(transition) =
                    running.filter(|transition| transition.key.is_some() || transition.host_identity.is_none())
                {
                    let mut timing = transition.timing.clone();
                    let hold_time = timing.timing.playback().hold_time.value;
                    timing.timing.set_hold_time(Some(hold_time));
                    effects.push(PublishedEffect::lane_transition(
                        identity,
                        action.property_id,
                        retain(transition.start_value).ok_or("a transition without values")?,
                        retain(transition.end_value).ok_or("a transition without values")?,
                        timing.clone(),
                    ));
                    runs.push(HoverTransitionRun {
                        timing,
                        local_time: transition.local_time,
                        reversing_adjusted_start_value: retain(transition.reversing_adjusted_start_value)
                            .ok_or("a transition without values")?,
                        reversing_shortening_factor: transition.reversing_shortening_factor,
                        timing_function: retain(transition.timing_function),
                        host_identity: transition.host_identity,
                        started_at: transition.started_at,
                    });
                }
                continue;
            }
            Kind::Remove | Kind::Cancel => continue,
            Kind::Start | Kind::RemoveAndStart | Kind::CancelRemoveAndStart => {}
        }
        // SAFETY: The action's timing function lives in the record the step moves to.
        let easing = crate::css::style::effect_descriptions::easing_from_computed_timing_function(unsafe {
            &*action.timing_function
        })
        .ok_or("a timing function the engine cannot read")?;
        let timing = started_transition_timing(action, easing);
        effects.push(PublishedEffect::lane_transition(
            identity,
            action.property_id,
            retain(action.start_value).ok_or("a transition without values")?,
            retain(action.end_value).ok_or("a transition without values")?,
            timing.clone(),
        ));
        runs.push(HoverTransitionRun {
            timing,
            local_time: 0.0,
            reversing_adjusted_start_value: retain(action.reversing_adjusted_start_value)
                .ok_or("a transition without values")?,
            reversing_shortening_factor: action.reversing_shortening_factor,
            timing_function: retain(action.timing_function),
            host_identity: None,
            started_at: decision.at.ok_or("a step at no time")?,
        });
    }
    Ok((effects, runs))
}

// SAFETY: The effects retain the values they interpolate, which nothing writes, and the render owner alone reads them.
unsafe impl Send for HoverTransitions {}

// SAFETY: Nothing writes the transitions once the lane runs them, which the host reads beside it as it takes them in.
unsafe impl Sync for HoverTransitions {}

/// One transition a lane's hover leaves an element running, as the host takes it in.
#[repr(C)]
pub struct FfiLaneTransition {
    pub property_id: u16,
    /// The identity of the effect of the host's transition it is, which the host keeps, or 0 for one the lane started.
    pub host_identity: crate::animations::effect::AnimationEffectId,
    /// The time it started at, in the document timeline's milliseconds: that of the style change event that started it,
    /// where the lane started it, and where the lane took one the host runs to start, which the host takes in where its
    /// play is still pending.
    pub start_time: f64,
    pub delay: f64,
    pub duration: f64,
    pub start_value: *const StyleValueData,
    pub end_value: *const StyleValueData,
    pub reversing_adjusted_start_value: *const StyleValueData,
    pub reversing_shortening_factor: f64,
    /// The timing function it eases with, or null where the host runs it.
    pub timing_function: *const StyleValueData,
}

impl HoverTransitions {
    /// The transitions the move of `row` leaves its element running, decided as the host's step decides them where
    /// nothing but the engine's records decides it, none where the move starts none and the element runs none, or why
    /// the host has to decide them.
    ///
    /// `at` is the time of the style change event in the document timeline's milliseconds, at which the decision reads
    /// the transitions the element runs: those `lane` names, which a lane's hover started on it, where it does, and
    /// those the host runs on it otherwise.
    pub(crate) fn of_row(
        engine: &mut crate::css::style::StyleEngine,
        row: &crate::css::style::bridge::FfiStyleDelta,
        reference_box: Option<crate::css::css_pixels::CssPixelSize>,
        at: f64,
        lane: Option<LaneTransitions<'_>>,
    ) -> Result<Option<Self>, &'static str> {
        // NB: As the host's step, a move from no style or from one under `display: none` starts no transition, and an
        //     element there runs none, unless the move renders it and it starts them from its starting style, which
        //     the host computes.
        if RowTransitions::moves_from_no_rendered_style(engine, row) {
            let renders = engine.host_record(row.new_style_record).is_some_and(|after| {
                crate::css::style::StyleRecordView::of_host_record(after).dependency_flags
                    & crate::css::computed_longhand_table::IN_DISPLAY_NONE_SUBTREE
                    == 0
            });
            if renders && engine.has_starting_style_rules() {
                return Err("transitions from a starting style");
            }
            return Ok(None);
        }
        let decision = RowTransitions::decide(engine, row, reference_box, Some(at), lane)?;
        let (effects, runs) = hover_transition_effects(&decision)?;
        let (node, after) = (decision.node, row.new_style_record);
        let decided_over_running = !decision.running.is_empty();
        if effects.is_empty() && !decided_over_running {
            return Ok(None);
        }
        // The ticks sample the transitions a hover started on an element in place of its CSS animations, which they
        // sample as they are otherwise: an element that runs transitions beside CSS animations is the host's.
        if engine
            .element_animation_effects(node, 0)
            .iter()
            .any(|effect| !effect.is_transition())
        {
            return Err("transitions beside animations");
        }
        let duration = runs
            .iter()
            .map(|run| {
                let timing = run.timing.timing.effect();
                timing.start_delay.value + timing.iteration_duration.value - run.local_time
            })
            .fold(0.0, f64::max);
        let properties = effects
            .iter()
            .filter_map(|effect| effect.declarations_of(effect.keyframes().first()?).next())
            .map(|declaration| declaration.property_id)
            .collect();
        // A running transition of the host's the step leaves no run of ended with the step.
        let mut host_seen = decision.host_seen_before;
        let mut ended_host_properties = smallvec::SmallVec::new();
        for transition in &decision.running {
            let Some(identity) = transition.host_identity else {
                continue;
            };
            if !host_seen.seen.contains(&identity) {
                host_seen.seen.push(identity);
            }
            if transition.key.is_some() && runs.iter().all(|run| run.host_identity != Some(identity)) {
                ended_host_properties.push(transition.property_id);
                if !host_seen.cancelled.contains(&identity) {
                    host_seen.cancelled.push(identity);
                }
            }
        }
        Ok(Some(Self {
            node,
            after,
            effects,
            runs,
            properties,
            duration,
            decided_over_running,
            host_seen,
            ended_host_properties,
            inheriting: Vec::new(),
            inheriting_covers_subtree: false,
        }))
    }

    /// The transitions as they stand `elapsed` milliseconds after they started, as a step then decides over them.
    fn running_at(&self, elapsed: f64) -> Result<Vec<RunningTransitionAt>, &'static str> {
        self.effects
            .iter()
            .zip(&self.runs)
            .map(|(effect, run)| {
                let (property_id, start_value, end_value) =
                    transition_values(effect).ok_or("a transition without values")?;
                let local_time = run.local_time + elapsed;
                let mut timing = run.timing.clone();
                timing.hold_at(local_time);
                let key = timing
                    .key_at(Default::default())
                    .expect("the host's samples move every timeline");
                let ended = timing
                    .has_ended_at(Default::default())
                    .expect("the host's samples move every timeline");
                Ok(RunningTransitionAt {
                    description: effect.description().clone(),
                    host_identity: run.host_identity,
                    property_id,
                    key,
                    ended,
                    local_time,
                    timing: run.timing.clone(),
                    start_value,
                    end_value,
                    reversing_adjusted_start_value: run.reversing_adjusted_start_value.pointer(),
                    reversing_shortening_factor: run.reversing_shortening_factor,
                    timing_function: run
                        .timing_function
                        .as_ref()
                        .map_or(std::ptr::null(), |timing_function| timing_function.pointer()),
                    started_at: run.started_at,
                })
            })
            .collect()
    }

    /// Each transition, as the host runs it from the update that takes it in.
    pub(crate) fn lane_transitions(&self) -> impl Iterator<Item = FfiLaneTransition> + '_ {
        self.effects.iter().zip(&self.runs).filter_map(|(effect, run)| {
            let (property_id, start_value, end_value) = transition_values(effect)?;
            Some(FfiLaneTransition {
                property_id,
                host_identity: run.host_identity.unwrap_or_default(),
                start_time: run.started_at,
                delay: run.timing.timing.effect().start_delay.value,
                duration: run.timing.timing.effect().iteration_duration.value,
                start_value,
                end_value,
                reversing_adjusted_start_value: run.reversing_adjusted_start_value.pointer(),
                reversing_shortening_factor: run.reversing_shortening_factor,
                timing_function: run
                    .timing_function
                    .as_ref()
                    .map_or(std::ptr::null(), |timing_function| timing_function.pointer()),
            })
        })
    }

    /// The properties of the running transitions of the host's that the step leaves running.
    pub(crate) fn kept_host_properties(&self) -> impl Iterator<Item = u16> + '_ {
        self.effects
            .iter()
            .zip(&self.runs)
            .filter(|(_, run)| run.host_identity.is_some())
            .filter_map(|(effect, _)| transition_values(effect).map(|(property, _, _)| property))
    }

    /// The properties the transitions animate.
    pub(crate) fn properties(&self) -> &[u16] {
        &self.properties
    }

    /// The inherited properties the transitions animate, which the element's descendants inherit.
    pub(crate) fn inherited_properties(&self) -> smallvec::SmallVec<[u16; 2]> {
        self.properties
            .iter()
            .copied()
            .filter(|&property| crate::css::property_metadata::property_is_inherited(property))
            .collect()
    }

    /// The non-inherited style groups the transitions animate, which the element's children read from the composition
    /// only where they inherit them explicitly; none where one is in no group.
    pub(crate) fn non_inherited_style_groups(&self) -> Option<u32> {
        self.properties
            .iter()
            .filter(|&&property| !crate::css::property_metadata::property_is_inherited(property))
            .try_fold(0u32, |groups, &property| {
                let group = crate::css::property_metadata::property_style_group_index(property)?;
                Some(groups | 1 << group)
            })
    }

    /// The record the transitions show `elapsed` milliseconds after they started, composed over the after-change
    /// style, pinned for the element's box.
    pub(crate) fn sample(
        &self,
        engine: &mut crate::css::style::StyleEngine,
        elapsed: f64,
        transform_reference_box: Option<crate::css::css_pixels::CssPixelSize>,
        scroll_snaps: bool,
    ) -> Result<
        (
            crate::css::style::layout_style::DerivedStyleRecord,
            crate::css::animated_overlay::AnimatedOverlay,
        ),
        crate::css::style::engine_sample::NeedsHost,
    > {
        use crate::css::style::engine_sample::NeedsHost;
        let mut composed = crate::css::style_compute::SampledEffects::new();
        for (effect, run) in self.effects.iter().zip(&self.runs) {
            let mut timing = run.timing.clone();
            timing.hold_at(run.local_time + elapsed);
            let Some(current_key) = timing
                .key_at(Default::default())
                .expect("the host's samples move every timeline")
            else {
                continue;
            };
            composed.push(crate::css::animation::SampledAnimationEffect {
                accumulated_iterations: 0.0,
                description: effect.description().clone(),
                current_key,
            });
        }
        let after = engine.host_record(self.after).ok_or(NeedsHost)?.clone();
        engine.sample_composed_over_record(
            self.node,
            &after,
            crate::css::animated_overlay::AnimatedOverlay::default(),
            Some(&self.effects),
            composed,
            transform_reference_box,
            // The render owner records the frames that show the sample, with the visual contexts it moves, and
            // composes the values the descendants inherit over them.
            crate::css::style::SampleBounds {
                scroll_snaps,
                subtree_follows: self.inheriting_covers_subtree,
            },
            Default::default(),
        )
    }
}

/// One `transition-property` entry's attributes, as they apply to one physical longhand. The timing function is
/// borrowed from the computed longhand table the entry was read from.
pub(crate) struct TransitionEntry {
    pub(crate) property_id: u16,
    pub(crate) delay: f64,
    pub(crate) duration: f64,
    pub(crate) timing_function: *const StyleValueData,
    pub(crate) behavior: u8,
}

/// Whether the `transition-*` values of `longhands` give any longhand a matching entry, stopping at the first. A
/// declaration whose delay and duration are each the single value `0s`, which is how nearly every element declares no
/// transition at all, starts nothing, so it gives none unless the element `has_existing_transitions` it could still
/// cancel.
pub(crate) fn has_matching_transition_entries(
    longhands: crate::css::style::ViewLonghands<'_>,
    has_existing_transitions: bool,
) -> bool {
    (has_existing_transitions || !crate::css::style_compute::transition_delay_and_duration_are_single_zero(longhands))
        && crate::css::style_compute::has_transition_entries(longhands)
}

#[cfg(test)]
#[allow(clippy::arc_with_non_send_sync)]
mod tests {
    use super::*;

    fn animation_context() -> crate::css::animation::FfiAnimationContext<'static> {
        crate::css::animation::FfiAnimationContext {
            allow_discrete: false,
            allow_keyword_size_interpolation: false,
            current_color: None,
            length_resolution_context: None,
            has_transform_reference_box: false,
            transform_reference_box_width: 0.0,
            transform_reference_box_height: 0.0,
        }
    }

    fn by_computed_value_property() -> u16 {
        (crate::css::property_metadata::FIRST_LONGHAND_PROPERTY_ID
            ..=crate::css::property_metadata::LAST_LONGHAND_PROPERTY_ID)
            .find(|property_id| {
                crate::css::property_metadata::property_animation_type(*property_id)
                    == crate::css::animation::ANIMATION_TYPE_BY_COMPUTED_VALUE
            })
            .unwrap()
    }

    fn input(
        before_change_value: &StyleValueData,
        after_change_value: &StyleValueData,
        current_value: &StyleValueData,
    ) -> TransitionProperty {
        TransitionProperty {
            property_id: by_computed_value_property(),
            before_change_value,
            after_change_value,
            current_value,
            existing_end_value: std::ptr::null(),
            reversing_adjusted_start_value: std::ptr::null(),
            timing_function: std::ptr::null(),
            has_matching_transition: true,
            allow_discrete: false,
            has_running_transition: false,
            has_completed_transition: false,
            has_ended_transition: false,
            delay: 0.0,
            duration: 100.0,
            old_timing_function_output: 0.0,
            old_reversing_shortening_factor: 1.0,
        }
    }

    #[test]
    fn starts_an_initial_transition() {
        let before = StyleValueData::Number { value: 0.0 };
        let after = StyleValueData::Number { value: 1.0 };
        assert_eq!(
            decide_transition(&animation_context(), &input(&before, &after, &before), false).kind,
            FfiTransitionActionKind::Start
        );
    }

    #[test]
    fn equal_nested_values_do_not_start_a_transition() {
        let nested_value = || {
            let number = crate::css::style_value::RetainedStyleValueData::from_arc(
                crate::css::style_value_arc::StyleValueArc::new(StyleValueData::Number { value: 0.5 }),
            );
            StyleValueData::OpacityValue { value: number }
        };
        let before = nested_value();
        let after = nested_value();
        assert_eq!(
            decide_transition(&animation_context(), &input(&before, &after, &before), false).kind,
            FfiTransitionActionKind::None
        );
    }

    #[test]
    fn current_color_origins_are_equivalent() {
        let before = StyleValueData::Number { value: 0.0 };
        let after = StyleValueData::Number { value: 1.0 };
        let input = input(&before, &after, &before);
        assert_eq!(
            decide_transition(&animation_context(), &input, true).kind,
            FfiTransitionActionKind::None
        );
    }

    #[test]
    fn nested_current_color_origin_is_recognized() {
        let current_color = crate::css::style_value::RetainedStyleValueData::from_owned(StyleValueData::Keyword {
            keyword: crate::css::style_compute::keyword::CURRENTCOLOR,
        });
        let nested = StyleValueData::ValueList {
            values: crate::css::style_value::RetainedStyleValueDataList::from_retained_values(vec![current_color]),
            separator: 0,
            collapsible: false,
        };
        let nested = crate::css::style_value::RetainedStyleValueData::from_owned(nested);
        let value_of = |property| match property == by_computed_value_property() {
            true => nested.clone(),
            false => crate::css::style_compute::initial_value_handle(property).clone(),
        };

        assert!(crate::css::style::ViewLonghands::with_test_record(
            value_of,
            |longhands| { originates_from_current_color(longhands, by_computed_value_property()) }
        ));
    }

    #[test]
    fn removes_a_completed_transition_before_replacement() {
        let before = StyleValueData::Number { value: 0.0 };
        let after = StyleValueData::Number { value: 1.0 };
        let mut input = input(&before, &after, &before);
        input.has_completed_transition = true;
        input.existing_end_value = &raw const before;
        assert_eq!(
            decide_transition(&animation_context(), &input, false).kind,
            FfiTransitionActionKind::RemoveAndStart
        );
    }

    #[test]
    fn adjusts_a_reversing_transition() {
        let before = StyleValueData::Number { value: 0.0 };
        let after = StyleValueData::Number { value: 1.0 };
        let current = StyleValueData::Number { value: 0.5 };
        let mut input = input(&before, &after, &current);
        input.has_running_transition = true;
        input.existing_end_value = &raw const before;
        input.reversing_adjusted_start_value = &raw const after;
        input.delay = -20.0;
        input.old_timing_function_output = 0.25;
        input.old_reversing_shortening_factor = 0.5;
        let action = decide_transition(&animation_context(), &input, false);
        assert_eq!(action.kind, FfiTransitionActionKind::CancelRemoveAndStart);
        assert_eq!(action.reversing_shortening_factor, 0.625);
        assert_eq!(action.delay, -12.5);
        assert_eq!(action.active_duration, 62.5);
    }

    #[test]
    fn an_ended_transition_leaves_no_value_in_the_before_change_style() {
        use crate::css::property_metadata::property_id::OPACITY;
        use crate::css::style::pipeline::Record;
        use crate::css::style_value::RetainedStyleValueData;

        let number = |value| RetainedStyleValueData::from_owned(StyleValueData::Number { value });
        let (stale, base, target) = (number(0.0), number(0.625), number(0.75));
        let record_with_opacity = |opacity: &RetainedStyleValueData| {
            std::sync::Arc::new(Record::of_test_values(|property| match property {
                OPACITY => opacity.clone(),
                _ => crate::css::style_compute::initial_value_handle(property).clone(),
            }))
        };
        let mut overlay = crate::css::animated_overlay::AnimatedOverlay::default();
        overlay.set_owned(OPACITY, stale.clone(), false, true);
        let decision = TransitionDecision {
            before: std::sync::Arc::new(Record::of_test_sample(&record_with_opacity(&base), overlay)),
            after: record_with_opacity(&target),
            element: None,
            originating_element: None,
        };
        let entry = TransitionEntry {
            property_id: OPACITY,
            delay: 0.0,
            duration: 100.0,
            timing_function: std::ptr::null(),
            behavior: 0,
        };
        let engine = crate::css::style::StyleEngine::new();
        let start_value = |ended| {
            let existing = FfiExistingTransition {
                property_id: OPACITY,
                custom_name: 0,
                custom_current_value: std::ptr::null(),
                running: false,
                ended,
                end_value: base.pointer(),
                reversing_adjusted_start_value: stale.pointer(),
                timing_function_output: 0.0,
                reversing_shortening_factor: 1.0,
            };
            let actions = decision.decide_over(&engine, None, None, Some(std::slice::from_ref(&entry)), &[existing]);
            assert_eq!(actions[0].kind, FfiTransitionActionKind::RemoveAndStart);
            actions[0].start_value
        };
        assert!(values_equal(start_value(true), base.pointer()));
        assert!(values_equal(start_value(false), stale.pointer()));
    }

    #[test]
    fn hover_transitions_publish_timing_without_changing_sampling() {
        use crate::css::style::tree::StyleNodeID;
        use crate::css::style_value::RetainedStyleValueData;
        use FfiTransitionActionKind as Kind;

        let start = RetainedStyleValueData::from_owned(StyleValueData::Number { value: 1.0 });
        let end = RetainedStyleValueData::from_owned(StyleValueData::Number { value: 0.5 });
        let easing = RetainedStyleValueData::from_owned(StyleValueData::Keyword {
            keyword: crate::css::css_enums::keyword::LINEAR,
        });
        // NB: Keys are percentages of an iteration, scaled.
        let key_of = |percentage: f64| percentage * crate::animations::keyframes::KEY_SCALE_FACTOR;
        for (kind, local_time, key, next_key) in [
            (Kind::None, 600.0, key_of(50.0), key_of(75.0)),
            (Kind::Start, 0.0, 0.0, key_of(15.0)),
            (Kind::RemoveAndStart, 0.0, 0.0, key_of(15.0)),
            (Kind::CancelRemoveAndStart, 0.0, 0.0, key_of(15.0)),
        ] {
            let action = FfiTransitionAction {
                property_id: crate::css::property_metadata::property_id::OPACITY,
                custom_name: 0,
                kind,
                delay: 100.0,
                active_duration: 1000.0,
                reversing_shortening_factor: 1.0,
                start_value: start.pointer(),
                end_value: end.pointer(),
                reversing_adjusted_start_value: start.pointer(),
                timing_function: easing.pointer(),
            };
            let mut timing = started_transition_timing(&action, Default::default());
            timing.hold_at(local_time);
            let running = if kind == Kind::None {
                vec![RunningTransitionAt {
                    description: std::sync::Arc::new(crate::css::style::effect_descriptions::EffectDescription::new(
                        crate::animations::effect::AnimationEffectId(1),
                    )),
                    host_identity: None,
                    property_id: action.property_id,
                    key: Some(key),
                    ended: false,
                    local_time,
                    timing: timing.clone(),
                    start_value: start.pointer(),
                    end_value: end.pointer(),
                    reversing_adjusted_start_value: start.pointer(),
                    reversing_shortening_factor: 1.0,
                    timing_function: easing.pointer(),
                    started_at: 500.0,
                }]
            } else {
                Vec::new()
            };
            let record = || {
                std::sync::Arc::new(crate::css::style::pipeline::Record::of_test_values(|property| {
                    crate::css::style_compute::initial_value_handle(property).clone()
                }))
            };
            let decision = RowTransitions {
                node: StyleNodeID::element(1),
                before: record(),
                after: record(),
                actions: vec![action],
                at: Some(500.0),
                running,
                host_seen_before: HostTransitionsSeen::default(),
                after_overlay: None,
            };
            let (effects, runs) = hover_transition_effects(&decision).unwrap();
            let published_timing = effects[0].timing.as_ref().unwrap();
            assert!(published_timing.implies_will_change(Default::default()));
            assert_eq!(*published_timing, timing.timing);
            assert_eq!(runs[0].timing.timing, timing.timing);
            assert_eq!(runs[0].local_time, local_time);
            assert_eq!(runs[0].timing.key_at(Default::default()), Some(Some(key)));
            let mut sampled_timing = runs[0].timing.clone();
            sampled_timing.hold_at(local_time + 250.0);
            assert_eq!(sampled_timing.key_at(Default::default()), Some(Some(next_key)));
        }
    }
}
