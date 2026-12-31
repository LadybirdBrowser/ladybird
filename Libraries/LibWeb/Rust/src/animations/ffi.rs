/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The C ABI through which LibWeb's C++ (the DOM, style computation, SVG and the event loop) reaches the animation
//! records, and the host functions the records call back into.

use super::animated_style_updates::animations_of;
use super::animation::{
    AnimationCell, AnimationHandle, AnimationKind, AnimationRecord, AttachmentRangeEdge, AttachmentRangeEdgeOffset,
    CSS_ANIMATION_PLAY_STATE_PAUSED, CSS_ANIMATION_PLAY_STATE_RUNNING, CssAnimationFlag, CssAnimationState,
    CssTransitionState, HostCellKind, OwningElement, TransitionPhase,
};
use super::composite_order::composite_order;
use super::document_animations::{DocumentAnimationSetKind, DocumentAnimations};
use super::easing::CompactEasing;
use super::effect::{
    AnimationEffectCell, AnimationEffectId, AnimationEffectRecord, EffectFlag, EffectHandle, resolve_effect_timing,
};
use super::element_animations::{AnimationOwnerSlot, ElementAnimations, StyleEngineTarget, TransitionProperty};
use super::host_effects::{AnimationRoots, PlaybackEventType, in_execution_context, perform_host_effects};
use super::host_timing::FfiAnimationKind;
use super::keyframes::{KeyframeProperty, KeyframeSet};
use super::pending_animation_events::{
    FfiPendingAnimationEvent, PendingAnimationEvent, PendingAnimationEventKind, TimeEventType,
};
use super::procedures::{self, AnimationError, DidSeek, Invalidate, Procedures, SynchronouslyNotify};
use super::provisional_transitions::TransitionTarget;
use super::rendering_trace::note_rendering_trace_event;
use super::snapshot::{CompactEffectTiming, EffectTimingSnapshot};
use super::throttling::is_held_in_skipped_contents;
use super::timeline::{
    ScrollTimelineSource, ScrollTimelineState, TimelineHandle, TimelineKind, ViewTimelineInset, ViewTimelineInsetEdge,
    ViewTimelineState,
};
use super::timeline_host::{create_timeline, default_document_timeline};
use super::timing::{AnimationPlayState, OptionalTimeValue, TimeValue};
use super::transitions::{self, LaneAdoption, ProvisionalTransitionTiming, TransitionOrigin};
use crate::css::animation::FfiCompositeOperation;
use crate::css::retained_fly_string::RetainedUtf16FlyString;
use crate::css::style::animations::AppliedAnimationDefinition;
use crate::css::style::engine_calls::EngineWrite;
use crate::css::style_value::{RetainedStyleValueData, StyleValueData, retain_style_value};
use crate::css::transition::{
    FfiExistingTransition, FfiLaneTransition, FfiTransitionAction, FfiTransitionActionKind, HostTransitionsSeen,
};
use crate::dom::element_tree_positions::compare_elements_in_tree_order_for_composite_order;
use crate::dom::node_ref::NodeRef;
use crate::render_state::{ArenaChange, DocumentHost};
use libwebcommon_rust::high_resolution_time::clocks::unsafe_shared_current_time;
use smallvec::SmallVec;
use std::cmp::Ordering;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;

fn pseudo_element_serialization(pseudo_element: Option<u8>) -> RetainedUtf16FlyString {
    match pseudo_element.map(crate::css::selector::pseudo_element_from_ffi) {
        Some(crate::css::selector::PseudoElementType::UnknownWebKit) => RetainedUtf16FlyString::from_utf16(&[]),
        Some(pseudo_element) => {
            let serialization: Vec<u16> = "::"
                .encode_utf16()
                .chain(pseudo_element.name().encode_utf16())
                .collect();
            RetainedUtf16FlyString::from_utf16(&serialization)
        }
        None => RetainedUtf16FlyString::none(),
    }
}

/// Runs `procedure`, which does not throw, on `animation` and then performs what it asked for, in order, holding no
/// borrow of any record.
pub(crate) fn run_procedure(animation: &AnimationHandle, procedure: impl FnOnce(&mut Procedures<'_>)) {
    run_procedure_on(animation, |procedures| {
        procedure(procedures);
        Ok(())
    })
    .expect("the procedure does not throw");
}

/// Runs `procedure` on `animation` and then performs what it asked for, in order, holding no borrow of any record.
pub(crate) fn run_procedure_on(
    animation: &AnimationHandle,
    procedure: impl FnOnce(&mut Procedures<'_>) -> Result<(), AnimationError>,
) -> Result<(), AnimationError> {
    let ((), effects) = procedures::run(animation, procedure)?;
    perform_host_effects(effects);
    Ok(())
}

pub(crate) fn invalidate(invalidate: bool) -> Invalidate {
    if invalidate { Invalidate::Yes } else { Invalidate::No }
}

/// The property a host names by its id, or by the raw fly string of a custom property's name where that is not zero.
///
/// # Safety
/// `custom_name` must be zero or a live raw fly string.
unsafe fn keyframe_property(property_id: u16, custom_name: usize) -> KeyframeProperty {
    match custom_name {
        0 => KeyframeProperty::Id(property_id),
        // SAFETY: Guaranteed by the caller.
        name => KeyframeProperty::Custom(unsafe { RetainedUtf16FlyString::from_borrowed_raw(name) }),
    }
}

/// # Safety
/// `value` must be null or a live style value.
unsafe fn retained_optional_value(value: *const c_void) -> RetainedStyleValueData {
    if value.is_null() {
        return RetainedStyleValueData::none();
    }
    // SAFETY: Guaranteed by the caller.
    unsafe { retained_value(value) }
}

/// # Safety
/// `value` must be a live style value.
unsafe fn retained_value(value: *const c_void) -> RetainedStyleValueData {
    // SAFETY: Guaranteed by the caller.
    unsafe { RetainedStyleValueData::from_retained_pointer(retain_style_value(value.cast::<StyleValueData>())) }
}

/// The host's `AnimationEffect` of `effect`, while it is alive.
#[unsafe(no_mangle)]
pub extern "C" fn animations_effect_object_cell(effect: &AnimationEffectCell) -> *mut c_void {
    effect.object_cell().map_or(std::ptr::null_mut(), NonNull::as_ptr)
}

/// Has the next animated style update sample `effect`, which changed.
pub(super) fn invalidate_effect(effect: &AnimationEffectCell) {
    effect.borrow_mut().forget_what_the_host_concluded();
    super::compositor_update::set_needs_animated_style_update(effect);
}

/// A new idle CSS animation named `name` with no associated effect.
pub(crate) fn new_css_animation(name: RetainedUtf16FlyString) -> AnimationHandle {
    AnimationHandle::new(AnimationKind::CssAnimation(CssAnimationState {
        name,
        // https://drafts.csswg.org/css-animations-1/#animation-timing-function
        // NB: The initial value of animation-timing-function is ease.
        default_easing: CompactEasing::of(super::easing::keyword_cubic_bezier(0)),
        applied_definition: None,
        named_timeline: RetainedUtf16FlyString::none(),
        name_index: 0,
        last_css_play_state: None,
        flags: 0,
    }))
}

/// What a CSS transition is of and runs between, as the host starts one and reads it: the longhand by its id, or, where
/// `custom_name` is not zero, the custom property of that raw fly string, and the values, which a transition the host
/// reads lends it for as long as it holds the transition.
pub struct TransitionDescription {
    pub generation: u64,
    pub start_time: f64,
    pub reversing_shortening_factor: f64,
    pub custom_name: usize,
    pub start_value: *const c_void,
    pub end_value: *const c_void,
    pub reversing_adjusted_start_value: *const c_void,
    pub property_id: u16,
}

/// https://www.w3.org/TR/web-animations-1/#remove-replaced-animations
pub(super) fn remove_replaced_animations(document: NodeRef, roots: AnimationRoots<'_>) {
    // SAFETY: The document is live, and the borrow ends here.
    let timelines = unsafe { &*animations_of(document) }.timelines.clone();
    let effects = procedures::remove_replaced_animations(
        timelines.iter().map(|timeline| &**timeline),
        |element| element_node_document(element) == document.as_host_pointer(),
        &mut element_tree_order(),
    );
    // NB: What the procedure performs for an animation it removes can run the GC, which must not collect the animation.
    for (animation, _) in effects.iter() {
        roots.keep_alive(animation);
    }
    perform_host_effects(effects);
}

/// Applies the timing, attachment range, easing, composite operation and play state the style computation computed in
/// `definition` to the CSS animation `animation`, whose timeline is updated.
/// https://drafts.csswg.org/css-animations-2/#animations
///
/// # Safety
/// The values `definition` names must be null or live style values.
unsafe fn apply_css_animation_properties(
    animation: &AnimationHandle,
    definition: &crate::css::style_compute::FfiComputedAnimation,
) {
    use crate::css::css_enums::{animation_composition, animation_direction, animation_fill_mode};
    use libcompositing_rust::animation_timing::effect_timing::{
        FillMode as SpecifiedFillMode, PlaybackDirection, SpecifiedIterationDuration,
    };

    let has_flag = |flag: CssAnimationFlag| animation.borrow().css_animation().has_flag(flag);

    // NB: An edge of the range that script set is no longer the style's to change.
    let [current_start, current_end] = animation.borrow().range();
    let edge = |name, px, percentage, calculated| AttachmentRangeEdge {
        name,
        offset: AttachmentRangeEdgeOffset {
            px,
            percentage,
            // SAFETY: Guaranteed by the caller.
            calculated: unsafe { retained_optional_value(calculated) },
        },
    };
    let start = if has_flag(CssAnimationFlag::ScriptSetRangeStart) {
        current_start
    } else {
        edge(
            definition.range_start_name,
            definition.range_start_px,
            definition.range_start_percentage,
            definition.range_start_calculated,
        )
    };
    let end = if has_flag(CssAnimationFlag::ScriptSetRangeEnd) {
        current_end
    } else {
        edge(
            definition.range_end_name,
            definition.range_end_px,
            definition.range_end_percentage,
            definition.range_end_calculated,
        )
    };
    if animation.borrow_mut().set_range([start, end]) {
        run_procedure(animation, |procedures| procedures.attachment_range_changed());
    }

    let effect = animation
        .borrow()
        .effect()
        .cloned()
        .expect("a CSS animation the style applies to has an associated effect");
    let mut specified = *effect.borrow().specified_timing();
    specified.iteration_duration = if definition.duration_is_auto {
        SpecifiedIterationDuration::AUTO
    } else {
        SpecifiedIterationDuration::milliseconds(definition.duration)
    };
    specified.start_delay = definition.delay;
    specified.iteration_count = definition.iteration_count;
    specified.fill_mode = match definition.fill_mode {
        animation_fill_mode::BACKWARDS => SpecifiedFillMode::Backwards,
        animation_fill_mode::BOTH => SpecifiedFillMode::Both,
        animation_fill_mode::FORWARDS => SpecifiedFillMode::Forwards,
        animation_fill_mode::NONE => SpecifiedFillMode::None,
        fill_mode => unreachable!("animation-fill-mode {fill_mode} is a keyword of the property"),
    };
    specified.playback_direction = match definition.direction {
        animation_direction::ALTERNATE => PlaybackDirection::Alternate,
        animation_direction::ALTERNATE_REVERSE => PlaybackDirection::AlternateReverse,
        animation_direction::NORMAL => PlaybackDirection::Normal,
        animation_direction::REVERSE => PlaybackDirection::Reverse,
        direction => unreachable!("animation-direction {direction} is a keyword of the property"),
    };
    effect.borrow_mut().set_specified_timing(specified);
    // https://drafts.csswg.org/web-animations-2/#updating-animationeffect-timing
    // Timing properties may also be updated due to a style change. Any change to a CSS animation property that affects
    // timing requires rerunning the procedure to normalize specified timing.
    let timeline = animation.borrow().timeline_state();
    effect.borrow_mut().normalize_specified_timing(timeline.as_ref());

    // NB: animation-timing-function is applied per-keyframe, not as the effect-level timing function. The effect-level
    //     timing function remains linear. The effect's description for the style engine gives it to every keyframe that
    //     declares no easing of its own.
    // SAFETY: Guaranteed by the caller.
    let timing_function = unsafe { definition.timing_function.cast::<StyleValueData>().as_ref() }
        .expect("a computed animation has a timing function");
    let default_easing = crate::css::style::effect_descriptions::easing_from_computed_timing_function(timing_function)
        .expect("a computed animation-timing-function describes an easing");
    animation
        .borrow_mut()
        .set_css_animation_default_easing(CompactEasing::of(default_easing));
    effect.borrow_mut().set_composite(match definition.composition {
        animation_composition::ACCUMULATE => FfiCompositeOperation::Accumulate,
        animation_composition::ADD => FfiCompositeOperation::Add,
        animation_composition::REPLACE => FfiCompositeOperation::Replace,
        composition => unreachable!("animation-composition {composition} is a keyword of the property"),
    });

    // NB: The style changed the timing of the associated effect, and its composite operation, which invalidates the
    //     style it produces.
    run_procedure(animation, |procedures| {
        procedures.update_finished_state(DidSeek::No, SynchronouslyNotify::No, Invalidate::Yes, None);
    });

    if animation.borrow().css_animation().last_css_play_state == Some(definition.play_state) {
        return;
    }
    if !has_flag(CssAnimationFlag::ScriptOverrodePlayState) {
        let play_state = animation.borrow().play_state();
        // NB: Neither procedure throws for a CSS animation, which has an associated effect.
        let result = match definition.play_state {
            CSS_ANIMATION_PLAY_STATE_RUNNING if play_state != AnimationPlayState::Running => {
                run_procedure_on(animation, |procedures| procedures.play_from_css())
            }
            CSS_ANIMATION_PLAY_STATE_PAUSED if play_state != AnimationPlayState::Paused => {
                run_procedure_on(animation, |procedures| procedures.pause_from_css())
            }
            _ => Ok(()),
        };
        assert!(result.is_ok(), "playing or pausing a CSS animation throws nothing");
    }
    animation.borrow_mut().css_animation_mut().last_css_play_state = Some(definition.play_state);
}

pub(crate) struct CssAnimationApplication<'a> {
    pub(crate) roots: AnimationRoots<'a>,
    pub(crate) timeline_declarations_generation: u64,
}

/// Invalidates the style the associated effect of `animation` produces.
fn invalidate_associated_effect(animation: &AnimationHandle) {
    let effect = animation.borrow().effect().cloned();
    if let Some(effect) = effect {
        invalidate_effect(&effect);
    }
}

/// Sets the keyframes of `effect` to `keyframes` of CSS, answering whether that changed them. An effect whose keyframes
/// from CSS script replaced takes none.
///
/// # Safety
/// `keyframes` must be null or a keyframe set the host holds a reference to.
unsafe fn set_effect_keyframes(effect: &EffectHandle, keyframes: *const c_void) -> bool {
    if effect.borrow().ignores_css_keyframes() {
        return false;
    }
    let keyframes = keyframes.cast::<KeyframeSet>();
    let current = effect.borrow().given_keyframes().map_or(std::ptr::null(), Arc::as_ptr);
    if std::ptr::eq(current, keyframes) {
        return false;
    }
    // SAFETY: Guaranteed by the caller.
    let keyframes = (!keyframes.is_null()).then(|| unsafe { KeyframeSet::retained_from_host(keyframes) });
    effect.borrow_mut().set_keyframes(keyframes);
    effect.borrow_mut().forget_what_the_host_concluded();
    true
}

/// The timeline of the name `definition` names for `owner`.
///
/// # Safety
/// The definition must name a live CSS string, and the call must be made on the main thread.
unsafe fn named_timeline_of(
    definition: &crate::css::style_compute::FfiComputedAnimation,
    owner: OwningElement,
    application: &CssAnimationApplication<'_>,
) -> Option<TimelineHandle> {
    // SAFETY: Guaranteed by the caller.
    let name = unsafe { definition.timeline_name.as_ref() }
        .map_or_else(RetainedUtf16FlyString::none, |name| name.to_fly_string());
    // SAFETY: Guaranteed by the caller.
    unsafe {
        super::named_timelines::target_timeline(
            owner,
            &name,
            application.timeline_declarations_generation,
            application.roots,
        )
    }
}

/// The anonymous scroll timeline source `definition` describes for `owner`.
fn anonymous_scroll_source(
    definition: &crate::css::style_compute::FfiComputedAnimation,
    owner: OwningElement,
) -> ScrollTimelineSource {
    ScrollTimelineSource::Anonymous {
        scroller: definition.scroll_scroller,
        target: owner.element,
        pseudo_element: owner.pseudo_element,
    }
}

/// The inset of the view() timeline `definition` describes.
///
/// # Safety
/// The calculations of the inset must be null or live style values.
pub(crate) unsafe fn retained_view_inset(inset: &crate::css::style_compute::FfiViewTimelineInset) -> ViewTimelineInset {
    let edge = |is_auto, px, percentage, calculated| ViewTimelineInsetEdge {
        is_auto,
        px,
        percentage,
        // SAFETY: Guaranteed by the caller.
        calculated: unsafe { retained_optional_value(calculated) },
    };
    ViewTimelineInset {
        start: edge(
            inset.start_is_auto,
            inset.start_px,
            inset.start_percentage,
            inset.start_calculated,
        ),
        end: edge(
            inset.end_is_auto,
            inset.end_px,
            inset.end_percentage,
            inset.end_calculated,
        ),
    }
}

/// Whether the CSS animation `animation`, owned by `owner`, takes the timeline `definition` describes in place of the
/// one it has.
/// NB: Unrelated style changes shouldn't cause us to recreate anonymous timelines, to achieve this we drop updates
///     between two equivalent anonymous timelines. The comparison is made against the description of the requested
///     timeline, so that the timeline a definition names is only ever created when it will replace the one the
///     animation already has.
///
/// # Safety
/// The values `definition` names must be null or live.
unsafe fn should_update_timeline(
    animation: &AnimationHandle,
    definition: &crate::css::style_compute::FfiComputedAnimation,
    owner: OwningElement,
    application: &CssAnimationApplication<'_>,
) -> bool {
    use crate::css::style_compute::FfiAnimationTimelineKind;
    let old_timeline = animation.borrow().timeline().cloned();
    let same = |timeline: Option<TimelineHandle>| match (&old_timeline, &timeline) {
        (Some(old), Some(new)) => old.ptr_eq(new),
        (None, None) => true,
        _ => false,
    };
    match definition.timeline_kind {
        FfiAnimationTimelineKind::None => return old_timeline.is_some(),
        FfiAnimationTimelineKind::Document => {
            return !same(Some(default_document_timeline(element_node_document(owner.element))));
        }
        // SAFETY: Guaranteed by the caller.
        FfiAnimationTimelineKind::Named => return !same(unsafe { named_timeline_of(definition, owner, application) }),
        FfiAnimationTimelineKind::View | FfiAnimationTimelineKind::Scroll => {}
    }
    let Some(old_timeline) = old_timeline else {
        return true;
    };
    let record = old_timeline.borrow();
    let Some(scroll) = record.scroll() else {
        return true;
    };
    if scroll.axis != definition.scroll_axis {
        return true;
    }
    if definition.timeline_kind == FfiAnimationTimelineKind::View {
        let Some(view) = &scroll.view else {
            return true;
        };
        let ScrollTimelineSource::Anonymous {
            target, pseudo_element, ..
        } = scroll.source
        else {
            return true;
        };
        // SAFETY: Guaranteed by the caller.
        return target != owner.element
            || pseudo_element != owner.pseudo_element
            || !view
                .inset
                .equals(&unsafe { retained_view_inset(&definition.view_inset) });
    }
    if scroll.view.is_some() {
        return true;
    }
    match (scroll.source, anonymous_scroll_source(definition, owner)) {
        (
            ScrollTimelineSource::Anonymous {
                scroller,
                target,
                pseudo_element,
            },
            ScrollTimelineSource::Anonymous {
                scroller: new_scroller,
                target: new_target,
                pseudo_element: new_pseudo_element,
            },
        ) => scroller != new_scroller || target != new_target || pseudo_element != new_pseudo_element,
        _ => true,
    }
}

/// The timeline `definition` describes for the CSS animation owned by `owner`, a new anonymous one for scroll() and
/// view(), or none.
///
/// # Safety
/// The values `definition` names must be null or live.
unsafe fn materialize_timeline(
    definition: &crate::css::style_compute::FfiComputedAnimation,
    owner: OwningElement,
    application: &CssAnimationApplication<'_>,
) -> Option<TimelineHandle> {
    use crate::css::style_compute::FfiAnimationTimelineKind;
    let document = element_node_document(owner.element);
    let scroll = |source, view| {
        TimelineKind::Scroll(Box::new(ScrollTimelineState {
            source,
            axis: definition.scroll_axis,
            last_max_scroll_offset: None,
            followed_scroller: None,
            view,
        }))
    };
    match definition.timeline_kind {
        FfiAnimationTimelineKind::Document => Some(default_document_timeline(document)),
        FfiAnimationTimelineKind::None => None,
        FfiAnimationTimelineKind::Scroll => Some(create_timeline(
            document,
            scroll(anonymous_scroll_source(definition, owner), None),
        )),
        FfiAnimationTimelineKind::View => Some(create_timeline(
            document,
            scroll(
                ScrollTimelineSource::Anonymous {
                    scroller: SCROLLER_NEAREST,
                    target: owner.element,
                    pseudo_element: owner.pseudo_element,
                },
                Some(ViewTimelineState {
                    // SAFETY: Guaranteed by the caller.
                    inset: unsafe { retained_view_inset(&definition.view_inset) },
                    last_metrics: None,
                    subject_style_node: None,
                }),
            ),
        )),
        // SAFETY: Guaranteed by the caller.
        FfiAnimationTimelineKind::Named => unsafe { named_timeline_of(definition, owner, application) },
    }
}

/// The host's `CSS::Scroller::Nearest`, which a view timeline finds its source from its subject with.
pub(crate) const SCROLLER_NEAREST: u8 = 1;

/// Applies `definition` to the CSS animation `animation`, whose associated effect runs the keyframes the caller gave it.
///
/// # Safety
/// The values `definition` names must be null or live style values.
unsafe fn apply_css_animation_definition(
    animation: &AnimationHandle,
    definition: &crate::css::style_compute::FfiComputedAnimation,
    owner: OwningElement,
    application: &CssAnimationApplication<'_>,
) {
    use crate::css::style_compute::FfiAnimationTimelineKind;

    // FIXME: Don't apply overridden properties as defined here: https://drafts.csswg.org/css-animations-2/#animations

    // NB: Recorded before the early return below, so that the definition always says what the style computation last
    //     computed.
    // NB: An animation that names its timeline looks it up again from its owning element as the timelines its document
    //     declares change, also while the name finds no timeline. The record notes the name it follows.
    let named_timeline =
        if definition.timeline_kind == FfiAnimationTimelineKind::Named && !definition.timeline_name.is_null() {
            // SAFETY: The style computation names a live CSS string.
            unsafe { &*definition.timeline_name }.to_fly_string()
        } else {
            RetainedUtf16FlyString::none()
        };
    // SAFETY: Guaranteed by the caller.
    let applies_the_same_properties = unsafe { note_css_animation_definition(animation, definition, named_timeline) };

    let script_set_timeline = animation
        .borrow()
        .css_animation()
        .has_flag(CssAnimationFlag::ScriptSetTimeline);
    // NB: An animation that names its timeline follows it as the declarations of its document change.
    if definition.timeline_kind == FfiAnimationTimelineKind::Named {
        let document = element_node_document(owner.element);
        // SAFETY: The document of the owner of an animation is live, and the borrow ends here.
        unsafe { super::timeline_host::document_animations(document) }
            .set_mut(DocumentAnimationSetKind::FollowingNamedTimelines)
            .insert(animation);
    }
    // SAFETY: The definition lives for the call.
    let update_timeline =
        !script_set_timeline && unsafe { should_update_timeline(animation, definition, owner, application) };

    // NB: Style feedback can recompute an animation's owning element. Reapplying unchanged properties would invalidate
    //     the effect and turn that feedback into an endless cycle.
    if !update_timeline && applies_the_same_properties {
        return;
    }

    in_execution_context(animation, || {
        if update_timeline {
            // SAFETY: The definition lives for the call.
            let timeline = unsafe { materialize_timeline(definition, owner, application) };
            run_procedure(animation, |procedures| {
                procedures.set_timeline(timeline);
            });
        }
        // SAFETY: Guaranteed by the caller.
        unsafe { apply_css_animation_properties(animation, definition) };
    });
}

/// https://drafts.csswg.org/css-animations-1/#animations
/// Applies `definitions`, the animation definitions the style computation computed for `owner`, whose CSS animations are
/// at `slot` of `animations`, and which is in a `display: none` subtree where `in_display_none_subtree`: claims the CSS
/// animation of each definition that claims one, creates one for each other definition, cancels each animation no
/// definition claims, and sets the CSS animations of the owner to those of the definitions, publishing them to
/// `style_engine`.
///
/// # Safety
/// `animations` must be the lists of the element of `owner`, which live for the call and to which nothing holds a
/// reference, and the values and keyframe sets of `definitions` must be live.
pub(crate) unsafe fn apply_css_animation_definitions(
    owner: OwningElement,
    animations: *mut ElementAnimations,
    slot: AnimationOwnerSlot,
    definitions: &[crate::css::style_compute::FfiComputedAnimation],
    in_display_none_subtree: bool,
    style_engine: Option<StyleEngineTarget<'_>>,
    application: &CssAnimationApplication<'_>,
) {
    let roots = application.roots;
    // NB: What the host performs can change the lists, so no borrow of them outlives a read.
    // SAFETY: Guaranteed by the caller.
    let existing_animations: SmallVec<[AnimationHandle; 1]> =
        unsafe { &*animations }.css_animations(slot).iter().cloned().collect();
    for animation in &existing_animations {
        roots.keep_alive(animation);
    }
    let mut existing_animation_was_claimed: SmallVec<[bool; 1]> = smallvec::smallvec![false; existing_animations.len()];
    let mut new_animations: SmallVec<[AnimationHandle; 1]> = SmallVec::with_capacity(definitions.len());

    // NB: Which existing animation each definition claims is decided by the style computation, from the names of the
    //     animations this element holds, which it publishes. So are the keyframes each definition runs, from the
    //     `@keyframes` every style scope publishes.
    for (name_index, definition) in definitions.iter().enumerate().rev() {
        let name_index = u32::try_from(name_index).expect("animation-name has fewer than 2^32 entries");
        let animation = if let Ok(matched_index) = usize::try_from(definition.matched_existing_index) {
            assert!(
                !existing_animation_was_claimed[matched_index],
                "a definition claims an animation only once"
            );
            existing_animation_was_claimed[matched_index] = true;
            let animation = existing_animations[matched_index].clone();
            let effect = animation.borrow().effect().cloned();
            if let Some(effect) = effect {
                // SAFETY: Guaranteed by the caller.
                if unsafe { set_effect_keyframes(&effect, definition.keyframe_set) } {
                    invalidate_associated_effect(&animation);
                }
                // SAFETY: Guaranteed by the caller.
                unsafe { apply_css_animation_definition(&animation, definition, owner, application) };
            }
            if set_css_animation_name_index(&animation, name_index) {
                let target = animation
                    .borrow()
                    .effect()
                    .and_then(|effect| effect.borrow().target_element());
                if let Some(target) = target {
                    // SAFETY: The effect keeps its target alive.
                    let target = unsafe { crate::dom::node_ref::NodeRef::from_cell_unchecked(target.cast()) };
                    if let Some(animations) = target.element_animations_pointer() {
                        // SAFETY: Nothing holds a reference to the lists here.
                        unsafe { &mut *animations.as_ptr() }.invalidate_composite_order();
                    }
                }
            }
            animation
        } else {
            if in_display_none_subtree {
                continue;
            }
            // An animation applies to an element if its name appears as one of the identifiers in the computed value
            // of the animation-name property and the animation uses a valid @keyframes rule
            // FIXME:
            // CSS Animations generated using the markup defined in this specification are not added to the global
            // animation list when they are created. Instead, these animations are appended to the global animation
            // list at the first moment when they transition out of the idle play state after being disassociated from
            // their owning element. CSS Animations that have been disassociated from their owning element but are
            // still idle do not have a defined composite order.
            // NB: Script gets the object of the animation, a CSSAnimation, as it first asks for it.
            // SAFETY: The style computation names a live CSS string.
            let name = unsafe { definition.name.as_ref() }
                .map_or_else(RetainedUtf16FlyString::none, |name| name.to_fly_string());
            let animation = new_css_animation(name);
            roots.keep_alive(&animation);
            animation.borrow_mut().set_owning_element(Some(owner));
            let effect = EffectHandle::new();
            // SAFETY: Guaranteed by the caller.
            unsafe { set_effect_keyframes(&effect, definition.keyframe_set) };
            run_procedure(&animation, |procedures| {
                procedures.set_the_associated_effect(Some(&effect), Invalidate::Yes);
            });
            // SAFETY: Guaranteed by the caller.
            unsafe { apply_css_animation_definition(&animation, definition, owner, application) };
            set_css_animation_name_index(&animation, name_index);
            // NB: The effect targets the owning pseudo-element, if any, before it is associated with its target.
            effect.borrow_mut().set_pseudo_element(
                owner.pseudo_element.unwrap_or(0),
                pseudo_element_serialization(owner.pseudo_element),
            );
            // NB: The keyframes of a CSS animation read the attributes their rule read, which the style engine noted
            //     as the rule was published.
            perform_host_effects(procedures::set_effect_target(&effect, Some(owner.element)));
            invalidate_associated_effect(&animation);
            animation
        };
        new_animations.push(animation);
    }

    // Once an animation has started it continues until it ends or the animation-name is removed
    // NB: An animation no definition claimed is one whose animation-name entry has gone. Canceling it from the style
    //     computation needs no invalidation, as the effect stack is computed after this.
    for (animation, _) in existing_animations
        .iter()
        .zip(&existing_animation_was_claimed)
        .filter(|(_, claimed)| !**claimed)
    {
        cancel_animation(animation, Invalidate::No);
    }

    // NB: The animations were created in reverse definition order, so flip it back.
    new_animations.reverse();
    // SAFETY: Guaranteed by the caller.
    unsafe { &mut *animations }.set_css_animations(slot, new_animations.into_iter(), style_engine);
}

/// Has the CSS animations of `document` whose effects skipped per-frame animation ticks take their current phase and
/// iteration as those they last dispatched events for, once its timelines are updated to now.
pub(crate) fn prepare_to_observe_css_animation_events(document: NodeRef) {
    let animations = animations_of(document);
    // SAFETY: The document is live, and the borrow ends before the host performs anything.
    let document = unsafe { &mut *animations };
    let associated = document.associated_animations();
    let effects_to_synchronize: Vec<(AnimationHandle, EffectHandle)> = associated
        .into_iter()
        .filter_map(|animation| {
            let effect = {
                let record = animation.borrow();
                if record.ffi_kind() != FfiAnimationKind::CssAnimation {
                    return None;
                }
                record.effect()?.clone()
            };
            // NB: An animation in skipped contents sends the events it owes once a rendering update finds them shown.
            let skipped = effect.borrow().has_flag(EffectFlag::PerFrameAnimationTickWasSkipped)
                && !document.held_in_skipped_contents.contains(&animation)
                && !is_held_in_skipped_contents(&animation);
            skipped.then_some((animation, effect))
        })
        .collect();
    if effects_to_synchronize.is_empty() {
        return;
    }
    // NB: The animations stay alive while the timelines update, which can run script.
    AnimationRoots::scope(|roots| {
        for (animation, _) in &effects_to_synchronize {
            roots.keep_alive(animation);
        }
        super::timeline_host::update_timelines_to_now(animations, roots);
    });

    // OPTIMIZATION: Events which occurred while there were no listeners were intentionally not sampled. Establish
    //               the current phase as the baseline so a newly added listener only observes future events.
    for (_, effect) in &effects_to_synchronize {
        let animation = effect.borrow().associated_animation();
        let local_time = animation
            .as_ref()
            .and_then(|animation| animation.borrow().current_time());
        let fill_mode = effect.borrow().timing().fill_mode;
        let resolved = resolve_effect_timing(effect, local_time, fill_mode, animation.as_deref(), false);
        let mut record = effect.borrow_mut();
        record.previous_phase = resolved.phase;
        record.previous_current_iteration = resolved.current_iteration.unwrap_or(0.0);
        record.set_flag(EffectFlag::PerFrameAnimationTickWasSkipped, false);
    }
}

/// Looks the named timeline each CSS animation of `document` follows up again from its owning element, where the
/// timelines its elements declare, whose declarations are at `declarations_generation`, changed since they last did, and
/// sets it as the animation's timeline where it changed, answering whether that changed the timeline of any.
pub(super) fn update_named_timelines(
    document: NodeRef,
    declarations_generation: u64,
    roots: AnimationRoots<'_>,
) -> bool {
    // SAFETY: The document is live, and has timelines on the main thread only.
    if !unsafe {
        super::named_timelines::tracked_animations_need_update(document.as_host_pointer(), declarations_generation)
    } {
        return false;
    }
    // SAFETY: The document is live, and the borrow ends before the host performs anything.
    let following = unsafe { &mut *animations_of(document) }
        .set_mut(DocumentAnimationSetKind::FollowingNamedTimelines)
        .alive();
    for animation in &following {
        roots.keep_alive(animation);
    }
    let mut any_timeline_changed = false;
    for animation in &following {
        if update_named_timeline(animation, declarations_generation, roots) {
            any_timeline_changed = true;
        }
    }
    any_timeline_changed
}

/// Looks the named timeline the CSS animation `animation` follows up again from its owning element, and sets it as the
/// animation's timeline, answering whether that changed its timeline.
fn update_named_timeline(animation: &AnimationHandle, declarations_generation: u64, roots: AnimationRoots<'_>) -> bool {
    let (named_timeline, owner) = {
        let record = animation.borrow();
        let state = record.css_animation();
        if state.named_timeline.raw() == 0 || state.has_flag(CssAnimationFlag::ScriptSetTimeline) {
            return false;
        }
        // NB: The owning element of a CSS animation is the element whose style names the timeline, which the animation
        //     keeps alive.
        let owner = record
            .owning_element()
            .expect("a CSS animation that follows a named timeline has an owning element");
        (state.named_timeline.clone(), owner)
    };
    // SAFETY: The caller runs on the main thread, and the animation keeps its owning element alive.
    let timeline =
        unsafe { super::named_timelines::target_timeline(owner, &named_timeline, declarations_generation, roots) };
    let current = animation.borrow().timeline().cloned();
    let unchanged = match (&current, &timeline) {
        (Some(current), Some(timeline)) => current.ptr_eq(timeline),
        (None, None) => true,
        _ => false,
    };
    if unchanged {
        return false;
    }
    in_execution_context(animation, || {
        run_procedure(animation, |procedures| procedures.set_timeline(timeline));
    });
    true
}

/// Sets the position of the CSS animation `animation` in `animation-name`, answering whether that changed it.
fn set_css_animation_name_index(animation: &AnimationCell, name_index: u32) -> bool {
    std::mem::replace(&mut animation.borrow_mut().css_animation_mut().name_index, name_index) != name_index
}

/// Notes that the style computation applied `definition` to the CSS animation `animation`, which follows the named
/// timeline `named_timeline` where that is not none, answering whether that sets the same properties as the definition
/// it last applied, whatever keyframes each gives the animation's effect.
///
/// # Safety
/// The values `definition` names must be null or live style values, and its keyframe set null or one the host holds a
/// reference to.
unsafe fn note_css_animation_definition(
    animation: &AnimationCell,
    definition: &crate::css::style_compute::FfiComputedAnimation,
    named_timeline: RetainedUtf16FlyString,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let definition = unsafe { Arc::new(AppliedAnimationDefinition::retained(definition)) };
    let mut animation = animation.borrow_mut();
    let state = animation.css_animation_mut();
    state.named_timeline = named_timeline;
    let applies_the_same_properties = state
        .applied_definition
        .as_ref()
        .is_some_and(|applied| applied.applies_the_same_properties(&definition));
    state.applied_definition = Some(definition);
    // NB: The effect is described anew under a definition that sets other properties, so that the interval values the
    //     style engine retained for its custom properties under the last one are let go of.
    if !applies_the_same_properties && let Some(effect) = animation.effect() {
        effect.borrow_mut().describe_anew();
    }
    applies_the_same_properties
}

/// What a CSS transition starts with: its owning element, which its effect targets, the serialization of the owner's
/// pseudo-element, the transition, whose start and end times include its delay, the timing its effect runs with: its
/// delay and duration, in milliseconds, and the computed value of its timing function, and the effective zoom of the
/// owner its values were computed at.
pub(crate) struct TransitionStart {
    pub owner: OwningElement,
    pub pseudo_element_serialization: RetainedUtf16FlyString,
    pub transition: TransitionDescription,
    /// The time the play that starts the transition becomes ready at, or none where its pending play task decides it.
    pub initial_ready_time: Option<f64>,
    pub delay: f64,
    pub duration: f64,
    pub timing_function: *const c_void,
    pub computed_value_zoom: f32,
}

/// The easing of the computed timing function `value`, with its serialization, as `EffectTiming.easing` reads it.
fn timing_function_and_serialization(value: &StyleValueData) -> (CompactEasing, RetainedUtf16FlyString) {
    use crate::css::serialize::{SerializationMode, TextSink, serialize_style_value};
    use libcompositing_rust::easing::FfiEasingKind;
    let easing = crate::css::style::effect_descriptions::easing_from_computed_timing_function(value)
        .expect("a computed transition-timing-function describes an easing");
    let mode = if matches!(value, StyleValueData::Easing(_)) && easing.kind() == FfiEasingKind::CubicBezier {
        SerializationMode::Normal
    } else {
        SerializationMode::ResolvedValue
    };
    let mut sink = TextSink::new();
    serialize_style_value(&mut sink, value, mode);
    (
        CompactEasing::of(easing),
        RetainedUtf16FlyString::from_fly_string(ak::Utf16FlyString::from_utf8(&sink.into_string())),
    )
}

/// https://drafts.csswg.org/css-transitions/#starting
/// Starts the CSS transition `start` describes on `timeline` provisionally. It is associated with its target only once
/// committed.
///
/// # Safety
/// `start` must name live host objects, style values and raw fly strings.
unsafe fn start_a_provisional_transition(start: TransitionStart, timeline: Option<TimelineHandle>) -> AnimationHandle {
    let description = &start.transition;
    // SAFETY: Guaranteed by the caller.
    let state = unsafe {
        CssTransitionState {
            custom_property_name: RetainedUtf16FlyString::from_borrowed_raw(description.custom_name),
            generation: description.generation,
            start_time: description.start_time,
            start_value: retained_value(description.start_value),
            end_value: retained_value(description.end_value),
            reversing_adjusted_start_value: retained_value(description.reversing_adjusted_start_value),
            reversing_shortening_factor: description.reversing_shortening_factor,
            property_id: description.property_id,
            previous_phase: TransitionPhase::Idle,
            provisional: true,
            initial_ready_time: start.initial_ready_time,
            adopted_from_lane: false,
            dropped_by_style: false,
            revived_by_script: false,
            effect_started_with: None,
        }
    };
    // NB: Script gets the object of the transition, a CSSTransition, as it first asks for it.
    let transition = AnimationHandle::new(AnimationKind::CssTransition(state));

    // FIXME:
    // Transitions generated using the markup defined in this specification are not added to the global animation list
    // when they are created. Instead, these animations are appended to the global animation list at the first moment
    // when they transition out of the idle play state after being disassociated from their owning element. Transitions
    // that have been disassociated from their owning element but are still idle do not have a defined composite order.

    // NB: The transition's associated effect is a keyframe effect. The current style computation collects this effect
    //     before publishing its result, so scheduling a second animated style update here would evaluate the same
    //     transition twice. The record keeps the effect the transition is started with. The values of a transition are
    //     computed values, which read no attributes.
    let effect = EffectHandle::new();
    perform_host_effects(procedures::set_effect_target(&effect, Some(start.owner.element)));
    // SAFETY: Guaranteed by the caller.
    unsafe {
        let mut effect = effect.borrow_mut();
        effect.set_pseudo_element(
            start.owner.pseudo_element.unwrap_or(0),
            start.pseudo_element_serialization,
        );
        effect.set_keyframes(Some(Arc::new(KeyframeSet::for_transition(
            keyframe_property(description.property_id, description.custom_name),
            retained_value(description.start_value),
            retained_value(description.end_value),
            start.computed_value_zoom,
        ))));
    }
    transition.borrow_mut().set_owning_element(Some(start.owner));

    // NB: The record sets the timing of the effect, sets it as the transition's associated effect and plays the
    //     transition, which creates its ready promise.
    // SAFETY: Guaranteed by the caller.
    let timing_function =
        unsafe { start.timing_function.cast::<StyleValueData>().as_ref() }.expect("a transition has a timing function");
    let (timing_function, timing_function_serialization) = timing_function_and_serialization(timing_function);
    let timing = ProvisionalTransitionTiming {
        delay: start.delay,
        duration: start.duration,
        timing_function,
        timing_function_serialization,
    };
    run_procedure(&transition, |procedures| {
        procedures.set_timeline(timeline);
        procedures.start_a_provisional_transition(&effect, timing);
    });
    transition
}

/// Discards the CSS transition `animation`, which was started provisionally, setting its timeline to none.
fn discard_provisional_transition(animation: &AnimationHandle) {
    run_procedure(animation, |procedures| {
        procedures.set_timeline(None);
    });
    procedures::run(animation, |procedures| {
        procedures.discard_provisional_transition();
        Ok(())
    })
    .expect("discarding a provisional transition does not throw");
}

/// Cancels `animation`, which the style of its owning element no longer has, invalidating the style of its target as
/// `invalidate` asks.
pub(super) fn cancel_animation(animation: &AnimationHandle, invalidate: Invalidate) {
    let cancel = || {
        run_procedure(animation, |procedures| procedures.cancel(invalidate));
    };
    // NB: Canceling an animation that is not idle settles its promises and creates its cancel event.
    if animation.borrow().play_state() == AnimationPlayState::Idle {
        cancel();
    } else {
        in_execution_context(animation, cancel);
    }
    animation.borrow_mut().note_dropped_by_style();
}

pub(crate) struct TransitionStep<'a> {
    pub(crate) target: OwningElement,
    pub(crate) animations: NonNull<ElementAnimations>,
    /// The slot of the target in the lists, where it can own transitions.
    pub(crate) slot: Option<AnimationOwnerSlot>,
    pub(crate) has_last_animation_frame_timestamp: bool,
    pub(crate) style_change_event_time: f64,
    pub(crate) generation: u64,
    pub(crate) custom_property_overlay: Option<&'a crate::css::custom_properties::CustomPropertyStore>,
    pub(crate) host: &'a DocumentHost,
    pub(crate) read: &'a crate::render_state::BegunRead,
    /// The before-change style, or none where the target has none to start transitions from.
    pub(crate) before: Option<&'a Arc<crate::css::style::pipeline::Record>>,
    pub(crate) after: &'a Arc<crate::css::style::pipeline::Record>,
    pub(crate) input: crate::css::transition::FfiTransitionInput,
}

/// What a transition step that changed the effects that compose over the target's style leaves composing over it.
pub(crate) struct TransitionStepOutcome {
    /// The effects that compose over the target's style, in composite order.
    pub(crate) effects: Vec<EffectHandle>,
    pub(crate) started_transitions: bool,
}

/// Records the decision `action` for the provisional state at `index` of `document`, which supersedes any an earlier
/// pass of the epoch made, discarding the transition that one started, if any. Returns whether it discarded one.
///
/// # Safety
/// `document` must be live, and no reference to it may be held across the call.
unsafe fn decide_provisional_transition(
    document: *mut DocumentAnimations,
    index: usize,
    action: FfiTransitionActionKind,
) -> bool {
    let discarded = {
        // SAFETY: Guaranteed by the caller.
        let state = unsafe { &mut *document }.provisional_transitions.state_mut(index);
        note_rendering_trace_event("provisional transition decision");
        if state.has_decision {
            note_rendering_trace_event("provisional transition decision superseded");
        }
        state.has_decision = true;
        state.action = action;
        state.proposed.take()
    };
    let Some(discarded) = discarded else {
        return false;
    };
    discard_provisional_transition(&discarded);
    true
}

/// https://drafts.csswg.org/css-transitions/#starting
/// Runs the transition step `step` describes in the outermost style stabilization epoch of `document`: the style engine
/// decides what it does to each property's transitions, and the transitions it starts start provisionally, on the
/// document timeline of the target. A transition action is provisional until the epoch commits; a later pass of the
/// epoch decides again, superseding the decision of this one. Where the step changes the effects that compose over the
/// target's style, it answers them: those of the relevant animations of the element that target the same element or
/// pseudo-element as the step, beside those of the SVG animation elements, which script does not see, and those whose
/// transitions the step replaces, and those of the transitions it started.
///
/// # Safety
/// `document` must be live for the call, `step` must name live lists and hosts, and nothing may hold a reference to
/// either.
pub(crate) unsafe fn run_transition_step(
    document: *mut DocumentAnimations,
    step: &TransitionStep<'_>,
    roots: AnimationRoots<'_>,
) -> Option<TransitionStepOutcome> {
    let target = TransitionTarget {
        element: step.target.element,
        pseudo_element: step.target.pseudo_element,
    };
    let (animations, slot) = (step.animations, step.slot);
    let t = step.style_change_event_time;

    // NB: The element holds each transition, which lends what is read of it for as long as the element holds it. A
    //     running transition of a custom property holds it at what the overlay of the target's environment answers.
    //     One not sampled yet holds it at its start value.
    let overlay = step.custom_property_overlay;
    // SAFETY: Guaranteed by the caller.
    let held = slot.map_or(&[][..], |slot| unsafe { animations.as_ref() }.transitions(slot));
    let existing: SmallVec<[FfiExistingTransition; 4]> = held
        .iter()
        .map(|transition| {
            let record = transition.borrow();
            let mut existing = record.existing_transition();
            if existing.custom_name != 0 && existing.running {
                existing.custom_current_value = overlay
                    .and_then(|store| store.get(existing.custom_name))
                    .map_or(record.css_transition().start_value.pointer(), |entry| {
                        entry.value.pointer()
                    });
            }
            existing
        })
        .collect();

    // NB: The values of the transitions the step starts are computed values of the after-change style.
    let computed_value_zoom = crate::css::style::StyleRecordView::of_host_record(step.after)
        .longhands()
        .effective_zoom();
    let serialization = pseudo_element_serialization(step.target.pseudo_element);
    let mut timeline = None;
    let mut started: SmallVec<[AnimationHandle; 2]> = SmallVec::new();
    let mut replaced: SmallVec<[AnimationEffectId; 2]> = SmallVec::new();
    let mut discarded_proposals = false;
    let mut on_actions = |actions: &[FfiTransitionAction]| {
        let mut decided: SmallVec<[usize; 4]> = SmallVec::new();
        for action in actions {
            let property = TransitionProperty {
                property_id: action.property_id,
                custom_name: action.custom_name,
            };
            // SAFETY: Guaranteed by the caller.
            let index = unsafe {
                (*document)
                    .provisional_transitions
                    .ensure(target, animations, slot, property)
            };
            decided.push(index);
            // SAFETY: Guaranteed by the caller.
            discarded_proposals |= unsafe { decide_provisional_transition(document, index, action.kind) };
            if action.kind != FfiTransitionActionKind::None && action.kind != FfiTransitionActionKind::Start {
                // SAFETY: Guaranteed by the caller.
                let state = unsafe { &*document }.provisional_transitions.state(index);
                let committed = state
                    .committed
                    .as_ref()
                    .expect("an action on a transition has one to act on");
                if let Some(effect) = committed.borrow().effect() {
                    replaced.push(effect.borrow().id());
                }
            }
            if action.start_value.is_null() {
                continue;
            }
            let start = TransitionStart {
                owner: step.target,
                pseudo_element_serialization: serialization.clone(),
                initial_ready_time: step.has_last_animation_frame_timestamp.then_some(t),
                transition: TransitionDescription {
                    generation: step.generation,
                    start_time: t + action.delay,
                    reversing_shortening_factor: action.reversing_shortening_factor,
                    custom_name: action.custom_name,
                    start_value: action.start_value.cast(),
                    end_value: action.end_value.cast(),
                    reversing_adjusted_start_value: action.reversing_adjusted_start_value.cast(),
                    property_id: action.property_id,
                },
                delay: action.delay,
                duration: action.active_duration,
                timing_function: action.timing_function.cast(),
                computed_value_zoom,
            };
            let timeline = timeline
                .get_or_insert_with(|| default_document_timeline(element_node_document(target.element)))
                .clone();
            // SAFETY: The action names live style values and raw fly strings, and the step live host objects.
            let transition = unsafe { start_a_provisional_transition(start, Some(timeline)) };
            started.push(transition.clone());
            // SAFETY: Guaranteed by the caller.
            unsafe { &mut *document }
                .provisional_transitions
                .state_mut(index)
                .proposed = Some(transition);
        }
        // NB: A property an earlier pass of the epoch decided over that this one does not leaves its transitions as
        //     they are.
        // SAFETY: Guaranteed by the caller.
        let indices = unsafe { &*document }.provisional_transitions.indices_of(target);
        for index in indices {
            if !decided.contains(&index) {
                // SAFETY: Guaranteed by the caller.
                discarded_proposals |=
                    unsafe { decide_provisional_transition(document, index, FfiTransitionActionKind::None) };
            }
        }
    };
    // NB: A step without a before-change style starts nothing, and withdraws any transitions proposed by earlier
    //     passes of the epoch.
    match step.before {
        None => on_actions(&[]),
        Some(before) => crate::css::style::engine_calls::decide_transitions(
            step.host,
            step.read,
            before,
            step.after,
            &step.input,
            &existing,
            &mut on_actions,
        ),
    }

    // NB: A transition action is provisional until the stabilization epoch commits, but the style published by this
    //     pass must already reflect that decision. The effect stack is rebuilt without the transitions being removed,
    //     and with any proposed replacements on top, but without the discarded proposals of earlier passes.
    if replaced.is_empty() && started.is_empty() && !discarded_proposals {
        return None;
    }
    let started_transitions = !started.is_empty();
    // SAFETY: Guaranteed by the caller.
    let mut remaining: Vec<AnimationHandle> = unsafe { animations.as_ref() }
        .associated()
        .iter()
        .filter(|animation| {
            if matches!(animation.borrow().kind(), AnimationKind::Smil { .. }) {
                return false;
            }
            // OPTIMIZATION: Leave out the canceled transitions still associated with the element without sampling their
            //               timeline.
            if animation.borrow().playback().is_idle_at_any_timeline_time() {
                return false;
            }
            let Some(effect) = animation.borrow().effect().cloned() else {
                return false;
            };
            let effect = effect.borrow();
            if effect.pseudo_element().map(|pseudo_element| pseudo_element.kind) != target.pseudo_element
                || replaced.contains(&effect.id())
            {
                return false;
            }
            procedures::query(animation, |procedures| procedures.is_relevant())
        })
        .cloned()
        .collect();
    remaining.extend(started);
    let mut tree_order = element_tree_order();
    remaining.sort_by(|a, b| composite_order(&a.borrow(), &b.borrow(), &mut tree_order));
    let effects = remaining
        .iter()
        .map(|animation| {
            roots.keep_alive(animation);
            animation
                .borrow()
                .effect()
                .expect("the animation has an effect")
                .clone()
        })
        .collect();
    Some(TransitionStepOutcome {
        effects,
        started_transitions,
    })
}

/// Commits the transition actions the outermost style stabilization epoch of `document` decided, as the epoch commits:
/// each removes the transition its property had, after cancelling it where the action does, or commits the transition
/// the epoch started, which associates it with its target.
///
/// # Safety
/// `document` must be live for the call, and nothing may hold a reference to it.
pub(crate) unsafe fn commit_provisional_transitions(document: *mut DocumentAnimations) {
    // NB: The states stay with the document until every action is taken, which keeps what they name alive.
    let mut index = 0;
    // SAFETY: Guaranteed by the caller, for each read below; no borrow outlives the read.
    while index < unsafe { &*document }.provisional_transitions.len() {
        let (action, animations, slot, property, committed, proposed) = {
            // SAFETY: As above.
            let state = unsafe { &*document }.provisional_transitions.state(index);
            (
                state.action,
                state.animations,
                state.slot,
                state.property,
                state.committed.clone(),
                state.proposed.clone(),
            )
        };
        index += 1;
        let remove_committed_transition = || {
            let (Some(slot), Some(committed)) = (slot, committed.as_ref()) else {
                return;
            };
            // SAFETY: The state keeps the element that owns the lists alive, and nothing else refers to them here.
            let animations = unsafe { &mut *animations.as_ptr() };
            if animations
                .transition(slot, property)
                .is_some_and(|transition| transition.ptr_eq(committed))
            {
                animations.remove_transition(slot, property);
            }
        };
        let cancel_committed_transition = || {
            let committed = committed
                .as_ref()
                .expect("a cancelled transition is one the target held");
            cancel_animation(committed, Invalidate::Yes);
        };
        let commit_proposed_transition = || {
            let proposed = proposed.clone().expect("a started transition was proposed");
            // SAFETY: The state keeps the element that owns the lists alive. Associating the transition with its
            //         target reaches the lists again, after this borrow ends.
            let effects = transitions::commit_provisional_transition(
                slot.map(|slot| (unsafe { &mut *animations.as_ptr() }, slot)),
                proposed,
                TransitionOrigin::StyleChange,
            );
            perform_host_effects(effects);
            note_rendering_trace_event("transition started");
        };
        match action {
            FfiTransitionActionKind::None => continue,
            FfiTransitionActionKind::Remove => remove_committed_transition(),
            FfiTransitionActionKind::Cancel => {
                cancel_committed_transition();
                remove_committed_transition();
            }
            FfiTransitionActionKind::Start => commit_proposed_transition(),
            FfiTransitionActionKind::RemoveAndStart => {
                remove_committed_transition();
                commit_proposed_transition();
            }
            FfiTransitionActionKind::CancelRemoveAndStart => {
                cancel_committed_transition();
                remove_committed_transition();
                commit_proposed_transition();
            }
        }
        note_rendering_trace_event("transition action committed");
    }
    // SAFETY: Guaranteed by the caller.
    drop(unsafe { &mut *document }.provisional_transitions.take());
}

/// AD-HOC: Runs the transitions the hover of a clock lane left the element whose lists `animations` are, `element`,
///         running beside a task, which the screen showed, in place of those its steps ended, as the rendering update
///         that takes them in begins: `lane_transitions` are those the lane leaves the element running, and the lane's
///         steps ended and saw those of the document's transitions `host_seen` names. A transition this starts is of
///         the generation `generation`, on the document timeline, with values computed at the element's effective zoom
///         `effective_zoom`.
///
/// # Safety
/// `animations` must be the lists of `element`, which live for the call and to which nothing holds a reference, and
/// `lane_transitions` must name live style values.
pub(crate) unsafe fn adopt_lane_transitions(
    animations: *mut ElementAnimations,
    element: NonNull<c_void>,
    host_seen: &HostTransitionsSeen,
    lane_transitions: &[FfiLaneTransition],
    generation: u64,
    effective_zoom: f32,
    roots: AnimationRoots<'_>,
) {
    let slot = AnimationOwnerSlot(0);
    let timeline = Some(default_document_timeline(element_node_document(element)));
    // NB: What the host performs can change the lists, so no borrow of them outlives a read.
    // SAFETY: Guaranteed by the caller, for each read below.
    let lists = || unsafe { &mut *animations };
    let transition_of = |property_id: u16| {
        lists()
            .transition(
                slot,
                TransitionProperty {
                    property_id,
                    custom_name: 0,
                },
            )
            .cloned()
    };
    let run = |transition: &AnimationHandle,
               procedure: &mut dyn FnMut(&mut Procedures<'_>) -> Result<(), AnimationError>| {
        if let Ok(((), effects)) = procedures::run(transition, |procedures| procedure(procedures)) {
            perform_host_effects(effects);
        }
    };
    let is_running = |transition: &AnimationHandle| {
        let transition = transition.borrow();
        transition.play_state() != AnimationPlayState::Idle && !transition.playback().is_finished
    };
    // NB: The start time of a transition is a time of the document timeline, which validating it as script sets it
    //     would only read as milliseconds.
    let set_start_time = |transition: &AnimationHandle, start_time: f64| {
        run(transition, &mut |procedures| {
            procedures.set_start_time_for_bindings(Some(TimeValue::milliseconds(start_time)));
            Ok(())
        });
    };

    // NB: The record of each running transition decides what becomes of it (see LaneAdoption). One the steps saw end by
    //     itself ends as it does, with its events, and so does one script finished meanwhile.
    let existing: SmallVec<[AnimationHandle; 4]> = lists().transitions(slot).iter().cloned().collect();
    let mut ended: SmallVec<[AnimationHandle; 4]> = SmallVec::new();
    let mut host_decides: SmallVec<[TransitionProperty; 4]> = SmallVec::new();
    for transition in &existing {
        roots.keep_alive(transition);
        if !is_running(transition) {
            continue;
        }
        let adoption = transition
            .borrow()
            .lane_adoption(lane_transitions, &host_seen.cancelled, &host_seen.seen);
        match adoption {
            LaneAdoption::Stands => {}
            LaneAdoption::Ends => ended.push(transition.clone()),
            LaneAdoption::HostDecides => host_decides.push(TransitionProperty::of(&transition.borrow())),
        }
    }
    for transition in &ended {
        run(transition, &mut |procedures| {
            procedures.cancel(Invalidate::Yes);
            Ok(())
        });
        let property = TransitionProperty::of(&transition.borrow());
        lists().remove_transition(slot, property);
    }
    // NB: A transition of the host's whose play is still pending runs from when the lane took it to start.
    for lane_transition in lane_transitions
        .iter()
        .filter(|lane_transition| lane_transition.host_identity != AnimationEffectId::default())
    {
        let Some(transition) = transition_of(lane_transition.property_id) else {
            continue;
        };
        if !transition.borrow().is_host_transition_of(lane_transition) {
            continue;
        }
        let timing = transition.borrow().timing_state(None);
        if timing.playback.start_time.get().is_none()
            && (timing.playback.has_pending_play_task || timing.playback.has_pending_pause_task)
            && timing.play_state != AnimationPlayState::Paused
        {
            set_start_time(&transition, lane_transition.start_time);
        }
    }
    for lane_transition in lane_transitions
        .iter()
        .filter(|lane_transition| lane_transition.host_identity == AnimationEffectId::default())
    {
        let property = TransitionProperty {
            property_id: lane_transition.property_id,
            custom_name: 0,
        };
        if host_decides.contains(&property) {
            continue;
        }
        if let Some(current) = transition_of(lane_transition.property_id) {
            if current.borrow().runs_as_lane_does(lane_transitions) {
                continue;
            }
            // NB: A completed transition of the property gives way to the one the lane started. One the lane saw end,
            //     which the host's timeline has yet to reach, ends now.
            if is_running(&current) {
                run(&current, &mut |procedures| procedures.finish_an_animation());
            }
            lists().remove_transition(slot, property);
        }
        let start = TransitionStart {
            owner: OwningElement {
                element,
                pseudo_element: None,
            },
            pseudo_element_serialization: RetainedUtf16FlyString::none(),
            initial_ready_time: Some(lane_transition.start_time),
            transition: TransitionDescription {
                generation,
                start_time: lane_transition.start_time + lane_transition.delay,
                reversing_shortening_factor: lane_transition.reversing_shortening_factor,
                custom_name: 0,
                start_value: lane_transition.start_value.cast(),
                end_value: lane_transition.end_value.cast(),
                reversing_adjusted_start_value: lane_transition.reversing_adjusted_start_value.cast(),
                property_id: lane_transition.property_id,
            },
            delay: lane_transition.delay,
            duration: lane_transition.duration,
            timing_function: lane_transition.timing_function.cast(),
            computed_value_zoom: effective_zoom,
        };
        // SAFETY: Guaranteed by the caller.
        let transition = unsafe { start_a_provisional_transition(start, timeline.clone()) };
        roots.keep_alive(&transition);
        let effects = transitions::commit_provisional_transition(
            Some((lists(), slot)),
            transition.clone(),
            TransitionOrigin::Lane,
        );
        // NB: Associating the transition with its target reaches the lists again.
        perform_host_effects(effects);
        set_start_time(&transition, lane_transition.start_time);
    }
}

/// The host's `SVGAnimationElement` whose animation the SMIL animation `animation` is.
#[unsafe(no_mangle)]
pub extern "C" fn animations_smil_animation_element(animation: &AnimationCell) -> *mut c_void {
    smil_animation_element(animation).as_ptr()
}

/// The host's `SVGAnimationElement` whose animation `animation` is.
pub(crate) fn smil_animation_element(animation: &AnimationCell) -> NonNull<c_void> {
    match animation.borrow().kind() {
        AnimationKind::Smil { animation_element, .. } => *animation_element,
        _ => unreachable!("the animation is an SVG animation element's"),
    }
}

/// The tree order of the host's `DOM::Element`s as composite order compares them.
pub(crate) fn element_tree_order() -> impl FnMut(NonNull<c_void>, NonNull<c_void>) -> Ordering {
    |first, second| {
        // SAFETY: Animations compare live elements of the host on the main thread.
        unsafe { compare_elements_in_tree_order_for_composite_order(first, second) }
    }
}

/// Takes a reference of the host's own to `animation`, which the host holds a reference to.
///
/// # Safety
/// `animation` must be an animation the host holds a reference to.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn animations_animation_retain(animation: *const AnimationCell) {
    // SAFETY: Guaranteed by the caller.
    let _ = unsafe { AnimationHandle::retained_from_host(animation) }.into_raw();
}

/// Gives up a reference the host took to `animation` with `animations_animation_retain`, or was handed.
///
/// # Safety
/// `animation` must be an animation the host holds a reference to, which it gives up.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn animations_animation_unretain(animation: *const AnimationCell) {
    // SAFETY: Guaranteed by the caller.
    drop(unsafe { AnimationHandle::from_raw(animation) });
}

/// What a new document knows of animations, which the document owns.
#[unsafe(no_mangle)]
pub extern "C" fn animations_document_animations_create() -> *mut DocumentAnimations {
    Box::into_raw(Box::default())
}

/// Destroys what a document knows of animations, which keeps none of them alive.
///
/// # Safety
/// `animations` must be what `animations_document_animations_create` handed out, which the host gives up.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn animations_document_animations_destroy(animations: *mut DocumentAnimations) {
    // SAFETY: Guaranteed by the caller.
    drop(unsafe { Box::from_raw(animations) });
}

/// Begins the outermost style stabilization epoch of a document.
#[unsafe(no_mangle)]
pub extern "C" fn animations_document_animations_begin_style_stabilization_epoch(animations: &mut DocumentAnimations) {
    animations.begin_style_stabilization_epoch();
}

/// Commits the events a document queued during its outermost style stabilization epoch to its pending animation event
/// queue as the epoch commits, answering how many it committed.
#[unsafe(no_mangle)]
pub extern "C" fn animations_document_animations_commit_provisional_events(
    animations: &mut DocumentAnimations,
) -> usize {
    animations.commit_provisional_events()
}

/// https://www.w3.org/TR/web-animations-1/#update-animations-and-send-events
/// https://drafts.csswg.org/css-transitions-2/#event-dispatch
/// https://www.w3.org/TR/css-animations-2/#event-dispatch
/// For each animation associated with a document whose animations `animations` are, whether or not it has a timeline,
/// appends the events the animation frame established for a CSS animation or transition to the pending animation event
/// queue of the document, or, where `provisional`, to the events it queues during its style stabilization epoch, along
/// with the time events of the animation of an SVG animation element, and disassociates the animation from the target
/// of its associated effect where it is inert, as a procedure scheduled. Answers how many events it queued.
///
/// # Safety
/// `animations` must be what a live document knows of animations, which the host may reach as it performs.
pub(super) unsafe fn queue_animation_events(
    animations: *mut DocumentAnimations,
    provisional: bool,
    roots: AnimationRoots<'_>,
) -> usize {
    // SAFETY: Guaranteed by the caller, and the borrow ends before the host performs anything.
    let associated = unsafe { &mut *animations }
        .set_mut(DocumentAnimationSetKind::Associated)
        .alive();
    for animation in &associated {
        roots.keep_alive(animation);
    }
    let mut queued_count = 0;
    for animation in &associated {
        if is_held_in_skipped_contents(animation) {
            continue;
        }
        let events = animation.borrow_mut().take_css_events();
        let smil_animation_element = match *animation.borrow().kind() {
            AnimationKind::Smil { animation_element, .. } => Some(animation_element),
            _ => None,
        };
        if let Some(animation_element) = smil_animation_element {
            let mut unsafe_creation_time = None;
            let queue = |current: &AnimationHandle, time_event_type, detail| {
                // NB: A time event is scheduled at the origin-relative time of the current time of a document timeline.
                let timeline = current.borrow().timeline().cloned();
                let scheduled_event_time = timeline
                    .filter(|timeline| matches!(timeline.borrow().kind, TimelineKind::Document { .. }))
                    .and_then(|timeline| {
                        timeline.convert_a_timeline_time_to_an_origin_relative_time(timeline.current_time())
                    })
                    .into();
                let event = FfiPendingAnimationEvent {
                    kind: PendingAnimationEventKind::Time,
                    css_event_type: super::css_events::FfiCssEventType::AnimationStart,
                    playback_event_type: PlaybackEventType::Finish,
                    time_event_type,
                    detail,
                    elapsed_time: 0.0,
                    current_time: OptionalTimeValue::UNRESOLVED,
                    timeline_time: OptionalTimeValue::UNRESOLVED,
                    scheduled_event_time,
                    unsafe_creation_time: *unsafe_creation_time.get_or_insert_with(unsafe_shared_current_time),
                };
                // NB: The events go to the queue of the animation element's node document, which it may have moved to.
                // SAFETY: The animation element's node document is live, and the borrow ends here.
                let queue_document =
                    unsafe { super::timeline_host::document_animations(element_node_document(animation_element)) };
                let provisional = queue_document.in_style_stabilization_epoch;
                queue_document.pending_events.append(
                    PendingAnimationEvent {
                        animation: current.clone(),
                        event,
                    },
                    provisional,
                );
                queued_count += 1;
            };
            // SAFETY: This runs on the main thread, and the animation keeps its animation element alive.
            unsafe { crate::svg::animation::queue_time_events_if_necessary(animation_element, queue) };
        } else if !events.as_slice().is_empty() {
            let unsafe_creation_time = unsafe_shared_current_time();
            for css_event in events.as_slice() {
                let event = FfiPendingAnimationEvent {
                    kind: PendingAnimationEventKind::Css,
                    css_event_type: css_event.r#type,
                    playback_event_type: PlaybackEventType::Finish,
                    time_event_type: TimeEventType::Begin,
                    detail: 0,
                    elapsed_time: css_event.elapsed_time,
                    current_time: OptionalTimeValue::UNRESOLVED,
                    timeline_time: OptionalTimeValue::UNRESOLVED,
                    scheduled_event_time: events.scheduled_event_time,
                    unsafe_creation_time,
                };
                // SAFETY: Guaranteed by the caller; the borrow ends before the host performs anything.
                unsafe { &mut *animations }.pending_events.append(
                    PendingAnimationEvent {
                        animation: animation.clone(),
                        event,
                    },
                    provisional,
                );
            }
            queued_count += events.as_slice().len();
        }
        if animation.borrow().disassociation_from_target_pending {
            run_procedure(animation, |procedures| {
                procedures.disassociate_from_target_if_inert();
            });
        }
    }
    queued_count
}

/// Calls `visit` with `context` and each GC cell of the host that keeps alive the elements the records of the events a
/// document queued name, and the timelines associated with the document, which the document visits as the GC traces
/// it.
#[unsafe(no_mangle)]
pub extern "C" fn animations_document_animations_visit_edges(
    animations: &DocumentAnimations,
    context: *mut c_void,
    visit: unsafe extern "C" fn(context: *mut c_void, cell: *mut c_void, kind: HostCellKind),
) {
    animations.pending_events.for_each_host_cell(|cell, kind| {
        // SAFETY: The host visits a cell of an animation it queued an event of.
        unsafe { visit(context, cell.as_ptr(), kind) }
    });
    // NB: The document keeps alive the elements and transitions its provisional transition actions decide over.
    animations.provisional_transitions.for_each_host_cell(|cell, kind| {
        // SAFETY: The host visits a cell the document's provisional transition actions keep alive.
        unsafe { visit(context, cell.as_ptr(), kind) }
    });
    // NB: The document keeps the timelines associated with it alive, and the objects script sees of them.
    for timeline in &animations.timelines {
        timeline.for_each_holder_cell(|cell, kind| {
            // SAFETY: The host visits a cell of a timeline associated with the document.
            unsafe { visit(context, cell.as_ptr(), kind) }
        });
    }
    if let Some(named_timelines) = &animations.named_timelines {
        // SAFETY: The host visits an element of the document that declares timelines.
        named_timelines
            .borrow()
            .for_each_element(|element| unsafe { visit(context, element.as_ptr(), HostCellKind::Element) });
    }
}

/// New empty lists of the animations of an element, which the element owns.
#[unsafe(no_mangle)]
pub extern "C" fn animations_element_animations_create() -> *mut ElementAnimations {
    Box::into_raw(Box::default())
}

/// Destroys the lists of the animations of an element, giving up the references they hold.
///
/// # Safety
/// `animations` must be lists `animations_element_animations_create` handed out, which the host gives up, and
/// `element` null or the element whose lists they are.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn animations_element_animations_destroy(
    animations: *mut ElementAnimations,
    element: *mut c_void,
) {
    // SAFETY: Guaranteed by the caller.
    let mut animations = unsafe { Box::from_raw(animations) };
    if let Some(element) = NonNull::new(element) {
        animations.forget_element_as_target_of_disassociated(element);
    }
    drop(animations);
}

/// Calls `visit` with `context` and each GC cell of the host that keeps alive what an animation the lists hold names.
#[unsafe(no_mangle)]
pub extern "C" fn animations_element_animations_for_each_host_cell(
    animations: &ElementAnimations,
    context: *mut c_void,
    visit: unsafe extern "C" fn(context: *mut c_void, cell: *mut c_void, kind: HostCellKind),
) {
    animations.for_each_host_cell(|cell, kind| {
        // SAFETY: The host visits a cell of an animation it holds.
        unsafe { visit(context, cell.as_ptr(), kind) }
    });
}

/// What the host samples of one element's effects: the description of each effect, in composite order, and the
/// effects it samples, each with the timing it samples it with.
pub(crate) struct SampledEffectDescriptions {
    pub(crate) descriptions: smallvec::SmallVec<[Arc<crate::css::style::effect_descriptions::EffectDescription>; 4]>,
    pub(crate) sampled: crate::css::style_compute::HostSampledEffects,
}

/// The timing the host samples `effect` with, whose animation is `animation`.
fn sampled_effect_timing(effect: &AnimationEffectRecord, animation: &AnimationRecord) -> CompactEffectTiming {
    let timeline = animation.timeline();
    CompactEffectTiming::from(&EffectTimingSnapshot {
        effect: effect.timing(),
        playback: *animation.playback(),
        timeline: timeline.map(|timeline| timeline.sample()).unwrap_or_default(),
        has_timeline: timeline.is_some(),
        clock: timeline.map(|timeline| timeline.clock()).unwrap_or_default(),
    })
}

/// Has the style engine keep the timing `animation` has now for its effect on `target`, which samples to the style the
/// element shows already.
pub(super) fn publish_effect_timing(animation: &AnimationCell, target: NodeRef) {
    let (Some(host), Some(node)) = (target.document_core().style_engine_host(), target.style_node_id()) else {
        return;
    };
    let animation = animation.borrow();
    let effect = animation.effect().expect("the animation has an effect").borrow();
    host.queue_change(ArenaChange::Engine(EngineWrite::AnimationEffectTimings {
        node,
        timings: Box::new([(effect.id(), sampled_effect_timing(&effect, &animation))]),
    }));
}

/// The descriptions of `effects` and the timing the host samples each with an animation with.
pub(crate) fn describe_sampled_effects(effects: &[EffectHandle]) -> SampledEffectDescriptions {
    let mut described = SampledEffectDescriptions {
        descriptions: smallvec::SmallVec::with_capacity(effects.len()),
        sampled: smallvec::SmallVec::with_capacity(effects.len()),
    };
    for effect in effects {
        let effect = effect.borrow();
        let description = effect.description().clone();
        described.descriptions.push(description.clone());
        let Some(animation) = effect.associated_animation() else {
            continue;
        };
        // NB: The style engine samples the animation's timeline as the timing model reads it now, with what moves it
        //     as a clock tick samples it.
        let animation = animation.borrow();
        described.sampled.push(crate::css::style_compute::HostSampledEffect {
            description,
            timing: sampled_effect_timing(&effect, &animation),
            is_smil: matches!(animation.kind(), AnimationKind::Smil { .. }),
        });
    }
    described
}

unsafe extern "C" {
    fn ladybird_animations_document_is_active(document: NonNull<c_void>) -> bool;
}

/// The host's `DOM::Document` that is the node document of the host's `DOM::Element` `element`, which something the
/// caller holds keeps alive.
/// https://dom.spec.whatwg.org/#concept-node-document
pub(crate) fn element_node_document(element: NonNull<c_void>) -> NonNull<c_void> {
    if cfg!(test) {
        return element;
    }
    // SAFETY: Guaranteed by the caller.
    let element = unsafe { crate::dom::node_ref::NodeRef::from_cell_unchecked(element.cast()) };
    NonNull::from(element.document().cell()).cast()
}

/// Whether the host's `DOM::Document` `document`, which something the caller holds keeps alive, is an active document.
/// https://html.spec.whatwg.org/multipage/document-sequences.html#active-document
pub(crate) fn document_is_active(document: NonNull<c_void>) -> bool {
    // SAFETY: Guaranteed by the caller, and the host only reads the document.
    unsafe { ladybird_animations_document_is_active(document) }
}

#[cfg(test)]
mod ffi_test_stubs {
    #[unsafe(no_mangle)]
    extern "C" fn ladybird_animations_document_is_active(_document: std::ptr::NonNull<std::ffi::c_void>) -> bool {
        true
    }
}
