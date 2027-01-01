/*
 * Copyright (c) 2023-2024, Matthew Olsson <mattco@serenityos.org>.
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Animation, https://www.w3.org/TR/web-animations-1/#the-animation-interface

use core::cell::RefCell;
use core::ffi::c_void;
use core::ops::Deref;
use core::ptr::NonNull;
use libweb_rust::dom::bindings::OnMainThread;
use libweb_rust::dom::bindings::ScriptHook;

use ak::Utf16String;
pub(crate) use libcompositing_rust::animation_timing::{AnimationPlayState, AnimationReplaceState};
use libcompositing_rust::animation_timing::{TimeValue, TimeValueType};
use libjs_rust::api::{
    EmbedderCell, EmbedderClass, EmbedderValue, Gc, MarkedVec, Realm, RecordedCell, ThrowCompletionOr, Trace, Value,
    Visitor, Vm,
};
use libweb_rust::AnimationRecordRef;
use libweb_rust::dom::bindings::EventTargetCell;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::web_animations::{
    AnimationException, AnimationHooks, AnimationInterfaceKind, AnimationProcedure, AnimationRoots,
    AttachmentRangeEdgeValue, CommitStylesError, CssAnimationFlag, CssEventType, EffectRecordRef, ObjectEffect,
    PROPERTY_ID_ANIMATION_RANGE_END, PROPERTY_ID_ANIMATION_RANGE_START, PendingAnimationEvent,
    PendingAnimationEventKind, PlaybackEventType, TimeEventType, absolutize_style_value,
    append_pending_animation_event, attachment_range_edge_from_computed_value, commit_computed_styles,
    numeric_type_matches_time, parse_property_value, style_value_has_relative_length,
};

use libwebcommon_rust::high_resolution_time::clocks::unsafe_shared_current_time;

use super::animation_effect::{AnyAnimationEffect, effect_object};
use super::animation_playback_event::{
    AnimationPlaybackEvent, AnimationPlaybackEventInit, time_value_as_css_numberish,
};
use super::animation_timeline::{AnyAnimationTimeline, timeline_object_of_record};
use crate::bindings::conversions::{ToJs, window_proxy_object};
use crate::bindings::event_target::CppEventTarget;
use crate::bindings::global_object::realm_window_associated_document;
use crate::bindings::interface::{
    Ref, Wrappable, allocate, cell_from_abi, cell_into_abi, realm_of_node_document, with_temporary_execution_context,
};
use crate::bindings::promise::{TaskPriority, TaskSource, queue_a_global_task, queue_a_global_task_with_cell};
use crate::bindings::world::on_main_thread;
use crate::bindings::world::{self, BrandedCallContext, StoredPromise, ToWorldValue};
use crate::bindings::{Exception, WebIdlResult};
use crate::css::css_animation::CSSAnimation;
use crate::css::css_keyword_value::CSSKeywordValue;
use crate::css::css_numeric_value::{AnyCSSNumericValue, CSSNumberish};
use crate::css::css_style_properties::commit_styles;
use crate::css::css_transition::CSSTransition;
use crate::css::typed_om::reify_a_numeric_value;
use crate::dom::event::{AnyEvent, EventInit};
use crate::dom::event_target::dispatch;

// https://drafts.csswg.org/web-animations-2/#dictdef-timelinerangeoffset
pub(crate) struct TimelineRangeOffset {
    pub(crate) range_name: Option<Option<Utf16String>>,
    pub(crate) offset: Option<AnyCSSNumericValue>,
}

/// The union (TimelineRangeOffset or CSSNumericValue or CSSKeywordValue or DOMString) of an attachment range edge.
pub(crate) enum TimelineRangeValue {
    TimelineRangeOffset(TimelineRangeOffset),
    CSSNumericValue(AnyCSSNumericValue),
    CSSKeywordValue(Ref<CSSKeywordValue>),
    DOMString(Utf16String),
}

fn exception_of(exception: AnimationException) -> Exception {
    match exception {
        AnimationException::InvalidState(message) => Exception::dom("InvalidStateError", message),
        AnimationException::TypeError(message) => Exception::type_error(message),
    }
}

fn run(cx: impl OnMainThread, animation: &AnimationRecordRef, procedure: AnimationProcedure) -> WebIdlResult<()> {
    animation.run(cx, procedure).map_err(exception_of)
}

/// The current time of the timeline of the animation as script observes it, which is unresolved where it has none.
fn timeline_time_for_observation(cx: impl OnMainThread, animation: &AnimationRecordRef) -> Option<TimeValue> {
    animation.timeline()?.current_time_for_observation(cx)
}

/// https://www.w3.org/TR/web-animations-1/#animation-current-time
/// As script observes it.
pub(crate) fn current_time_for_observation(cx: impl OnMainThread, animation: &AnimationRecordRef) -> Option<TimeValue> {
    animation.current_time_at(timeline_time_for_observation(cx, animation))
}

/// AD-HOC: What an update of the timing of the associated effect tells the animation.
pub(crate) fn effect_timing_changed(cx: impl OnMainThread, animation: &AnimationRecordRef) {
    animation.update_finished_state(cx, true, None);
}

/// The realm of the node document's relevant global object of `element`, a live `DOM::Element` of the host.
fn realm_of_element(element: NonNull<c_void>) -> Gc<Realm> {
    // SAFETY: The caller holds something that keeps the element alive, which is a node.
    realm_of_node_document(unsafe { element.cast::<NodeCell>().as_ref() })
}

// https://www.w3.org/TR/web-animations-1/#update-an-animations-finished-state
// https://www.w3.org/TR/web-animations-1/#cancel-an-animation
// https://www.w3.org/TR/web-animations-1/#remove-replaced-animations
fn playback_event_type_name(r#type: PlaybackEventType) -> &'static [u8] {
    match r#type {
        PlaybackEventType::Finish => b"finish",
        PlaybackEventType::Cancel => b"cancel",
        PlaybackEventType::Remove => b"remove",
    }
}

/// A new AnimationPlaybackEvent that neither bubbles nor can be canceled, for the user agent to dispatch.
/// https://drafts.csswg.org/web-animations-2/#animationplaybackevent
fn create_animation_playback_event(
    vm: &Vm,
    unsafe_creation_time: f64,
    r#type: PlaybackEventType,
    current_time: Option<TimeValue>,
    timeline_time: Option<TimeValue>,
) -> Ref<AnimationPlaybackEvent> {
    let event_init = AnimationPlaybackEventInit {
        parent: EventInit::default(),
        current_time: current_time.map(|time| time_value_as_css_numberish(vm, time)),
        timeline_time: timeline_time.map(|time| time_value_as_css_numberish(vm, time)),
    };
    AnimationPlaybackEvent::create(
        vm,
        unsafe_creation_time,
        &Utf16String::from_ascii(playback_event_type_name(r#type)),
        event_init,
    )
}

/// https://drafts.csswg.org/web-animations-1/#default-document-timeline
/// Of the host's `DOM::Document`.
/// https://html.spec.whatwg.org/multipage/webappapis.html#concept-relevant-realm
/// That of the object of the animation, or for a CSS animation or transition without one, of the document of its
/// owning element, and for the animation of an SVG animation element, of the document of that element.
pub(crate) fn animation_relevant_realm(animation: &AnimationRecordRef) -> Option<Gc<Realm>> {
    if let Some(object) = existing_animation_object(animation) {
        return Some(object.realm);
    }
    let element = animation
        .owning_element()
        .map(|(element, _)| element)
        .or_else(|| animation.smil_animation_element())?;
    Some(realm_of_element(element))
}

// https://www.w3.org/TR/web-animations-1/#the-animation-interface
pub(crate) struct Animation {
    event_target: CppEventTarget,
    realm: Gc<Realm>,
    // NB: The animation's state, which lives as long as the animation.
    record: AnimationRecordRef,

    // https://www.w3.org/TR/web-animations-1/#current-ready-promise
    // NB: Created as script first asks for it. Until then, it is pending while the animation has a pending play or
    //     pause task, and resolved otherwise.
    current_ready_promise: RecordedCell<Option<StoredPromise>>,

    // https://www.w3.org/TR/web-animations-1/#current-finished-promise
    // NB: Created as script first asks for it. Until then, it is resolved while the animation is finished, and pending
    //     otherwise.
    current_finished_promise: RecordedCell<Option<StoredPromise>>,
}

// SAFETY: Visits the event target, the realm, the promises and the cells of the host the record names.
unsafe impl Trace for Animation {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.event_target.trace(visitor);
        visitor.visit(self.realm);
        self.current_ready_promise.trace(visitor);
        self.current_finished_promise.trace(visitor);
        self.record.for_each_named_cell(|cell| {
            // SAFETY: The record names live cells of the host, which the animation keeps alive.
            visitor.visit(unsafe { Gc::from_non_null(cell) });
        });
    }
}

impl Wrappable for Animation {
    const TRACED_ON_OWNER_THREAD_ONLY: bool = true;
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.realm)
    }

    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }

    const FINALIZES: bool = true;

    fn finalize(object: Ref<Self>) {
        object.finalize_animation();
    }
}

/// An object script sees of an animation, of the interface its kind picks.
#[derive(Clone, Copy, PartialEq, Trace)]
#[allow(clippy::enum_variant_names, reason = "the variants have the interfaces’ names")]
pub(crate) enum AnyAnimation {
    Animation(Ref<Animation>),
    CSSAnimation(Ref<CSSAnimation>),
    CSSTransition(Ref<CSSTransition>),
}

impl Deref for AnyAnimation {
    type Target = Animation;

    fn deref(&self) -> &Animation {
        match self {
            Self::Animation(animation) => animation,
            Self::CSSAnimation(animation) => animation,
            Self::CSSTransition(animation) => animation,
        }
    }
}

impl ToJs for AnyAnimation {
    fn to_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        match self {
            Self::Animation(animation) => animation.to_js(cx),
            Self::CSSAnimation(animation) => animation.to_js(cx),
            Self::CSSTransition(animation) => animation.to_js(cx),
        }
    }
}

impl AnyAnimation {
    fn cell(self) -> *mut c_void {
        match self {
            Self::Animation(animation) => cell_into_abi(animation),
            Self::CSSAnimation(animation) => cell_into_abi(animation),
            Self::CSSTransition(animation) => cell_into_abi(animation),
        }
    }

    fn event_target_owner(self) {
        match self {
            Self::Animation(animation) => animation.event_target.set_owner(animation),
            Self::CSSAnimation(animation) => animation.event_target.set_owner(animation),
            Self::CSSTransition(animation) => animation.event_target.set_owner(animation),
        }
    }
}

impl ToWorldValue for AnyAnimation {
    fn to_world_value<'w>(self, cx: &BrandedCallContext<'w>) -> world::Value<'w> {
        match self {
            Self::Animation(animation) => animation.to_world_value(cx),
            Self::CSSAnimation(animation) => animation.to_world_value(cx),
            Self::CSSTransition(animation) => animation.to_world_value(cx),
        }
    }
}

/// The object of the animation, if it has one.
pub(crate) fn existing_animation_object(animation: &AnimationRecordRef) -> Option<AnyAnimation> {
    let cell = animation.object_cell()?.as_ptr();
    // SAFETY: The object cell of an animation is the live cell of its object, of the interface its kind picks.
    Some(unsafe {
        match animation.kind() {
            AnimationInterfaceKind::Script => AnyAnimation::Animation(cell_from_abi(cell)),
            AnimationInterfaceKind::CssAnimation => AnyAnimation::CSSAnimation(cell_from_abi(cell)),
            AnimationInterfaceKind::CssTransition => AnyAnimation::CSSTransition(cell_from_abi(cell)),
            AnimationInterfaceKind::Smil => unreachable!("script never sees the animation of an SVG animation element"),
        }
    })
}

/// The object script sees of the animation, a CSS animation or transition or one script created, which a CSS animation
/// or transition gets as script first asks for it.
pub(crate) fn animation_object(vm: &Vm, animation: &AnimationRecordRef) -> AnyAnimation {
    if let Some(object) = existing_animation_object(animation) {
        return object;
    }
    let (owner, _) = animation
        .owning_element()
        .expect("an animation without an object is a CSS animation or transition, which has an owning element");
    // NB: The realm is that of the document of the owning element as script first asks for the object.
    let realm = realm_of_element(owner);
    let base = Animation::new(realm, animation.clone());
    let object = match animation.kind() {
        AnimationInterfaceKind::CssAnimation => AnyAnimation::CSSAnimation(CSSAnimation::allocate(vm, base)),
        AnimationInterfaceKind::CssTransition => AnyAnimation::CSSTransition(CSSTransition::allocate(vm, base)),
        AnimationInterfaceKind::Script | AnimationInterfaceKind::Smil => {
            unreachable!("only CSS animations and transitions get their objects lazily")
        }
    };
    object.event_target_owner();
    animation.set_object_cell(NonNull::new(object.cell()));
    object
}

impl Animation {
    pub(crate) fn new(realm: Gc<Realm>, record: AnimationRecordRef) -> Self {
        Self {
            event_target: CppEventTarget::new(),
            realm,
            record,
            current_ready_promise: RecordedCell::new(None),
            current_finished_promise: RecordedCell::new(None),
        }
    }

    /// The animation's state, which lives as long as the animation.
    pub(crate) fn record(&self) -> &AnimationRecordRef {
        &self.record
    }

    pub(crate) fn finalize_animation(&self) {
        // NB: The record can outlive the animation until what holds the record is swept.
        self.record.did_finalize_object();
    }

    // https://www.w3.org/TR/web-animations-1/#dom-animation-animation
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        effect: Option<AnyAnimationEffect>,
        timeline: Option<Option<AnyAnimationTimeline>>,
    ) -> WebIdlResult<Ref<Self>> {
        let vm = cx.vm();
        let realm = cx.realm();
        // NB: A missing timeline is the default document timeline of the Document associated with the Window that is
        //     the current global object.
        let timeline = match timeline {
            Some(timeline) => timeline.map(|timeline| timeline.record().clone()),
            None => Some(libweb_rust::web_animations::TimelineRecordRef::default_of_document(
                realm_window_associated_document(realm).cell(),
            )),
        };

        Ok(Self::create(
            vm,
            realm,
            effect.as_ref().map(|effect| effect.record()),
            timeline.as_ref(),
        ))
    }

    /// The procedure of the Animation() constructor, in the realm.
    pub(crate) fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        effect: Option<&EffectRecordRef>,
        timeline: Option<&libweb_rust::web_animations::TimelineRecordRef>,
    ) -> Ref<Self> {
        // 1. Let animation be a new Animation object.
        let animation = allocate(vm, |_| Self::new(realm, AnimationRecordRef::new_script_animation()));
        animation.event_target.set_owner(animation);
        animation.record.set_object_cell(NonNull::new(cell_into_abi(animation)));

        // 2. Run the procedure to set the timeline of an animation on animation passing timeline as the new timeline;
        //    or, if the timeline argument is missing, passing the default document timeline of the Document associated
        //    with the Window that is the current global object.
        animation.record.set_timeline(on_main_thread(vm), timeline);

        // 3. Run the procedure to set the associated effect of an animation on animation passing source as the new
        //    effect.
        animation.record.set_effect(on_main_thread(vm), effect);

        animation
    }

    /// The object of the animation in the realm of its record, with its promises settled in that realm.
    fn object(&self) -> AnyAnimation {
        existing_animation_object(&self.record).expect("an animation is the object of its record while it is alive")
    }

    // https://www.w3.org/TR/web-animations-1/#dom-animation-id
    pub(crate) fn id(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.record.dom_id())
    }

    pub(crate) fn set_id(&self, _: &BrandedCallContext<'_>, id: Utf16String) -> WebIdlResult<()> {
        self.record.set_dom_id(&id);
        Ok(())
    }

    // https://www.w3.org/TR/web-animations-1/#dom-animation-effect
    pub(crate) fn effect(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<AnyAnimationEffect>> {
        Ok(self.record.effect().map(|effect| effect_object(cx.vm(), &effect)))
    }

    pub(crate) fn set_effect(
        &self,
        cx: &BrandedCallContext<'_>,
        effect: Option<AnyAnimationEffect>,
    ) -> WebIdlResult<()> {
        // Setting this attribute updates the object’s associated effect using the procedure to set the associated
        // effect of an animation.
        // NB: The procedure runs in the record. Where new effect is the associated effect of another animation, it
        //     sets that one's associated effect too, on that one's timeline. The old effect stays alive while the host
        //     performs what the procedure asks, which recomputes the style of its target.
        let _old_effect: Option<EffectRecordRef> = self.record.effect();
        self.record
            .set_effect(cx, effect.as_ref().map(|effect| effect.record()));
        Ok(())
    }

    // https://www.w3.org/TR/web-animations-1/#dom-animation-timeline
    pub(crate) fn timeline(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<AnyAnimationTimeline>> {
        self.record.update_style_of_owning_element(cx);
        Ok(self
            .record
            .timeline()
            .filter(libweb_rust::web_animations::TimelineRecordRef::is_exposed_to_script)
            .map(|timeline| timeline_object_of_record(cx.vm(), &timeline)))
    }

    // https://www.w3.org/TR/web-animations-1/#animation-set-the-timeline-of-an-animation
    // https://drafts.csswg.org/web-animations-2/#setting-the-timeline
    pub(crate) fn set_timeline(
        &self,
        cx: &BrandedCallContext<'_>,
        timeline: Option<AnyAnimationTimeline>,
    ) -> WebIdlResult<()> {
        // AD-HOC: When the timeline of a CSS animation is modified by the author from JS we should no longer apply
        //         changes to the `animation-timeline` property. See https://github.com/w3c/csswg-drafts/issues/13472
        if self.record.kind() == AnimationInterfaceKind::CssAnimation {
            self.record.set_css_animation_flag(CssAnimationFlag::ScriptSetTimeline);
        }
        // NB: The procedure runs in the record.
        self.record
            .set_timeline(cx, timeline.as_ref().map(|timeline| timeline.record()));
        Ok(())
    }

    // https://drafts.csswg.org/web-animations-2/#validating-a-css-numberish-time
    fn validate_a_css_numberish_time(&self, time: Option<CSSNumberish>) -> WebIdlResult<Option<TimeValue>> {
        // The procedure to validate a CSSNumberish time for an input value of time is based on the first condition
        // that matches:
        let progress_based = self.record.has_progress_based_timeline();
        let numeric_type = match &time {
            Some(CSSNumberish::CSSNumericValue(value)) => Some(value.numeric_type()),
            _ => None,
        };

        // If all of the following conditions are true:
        //  - The animation is associated with a progress-based timeline, and
        //  - time is not a CSSNumericValue with percent units:
        // AD-HOC: An unresolved time is valid for a progress-based timeline too, as other engines agree. The callers
        //         handle it as their procedures say.
        if progress_based
            && time.is_some()
            && !numeric_type
                .as_ref()
                .is_some_and(|numeric_type| numeric_type.matches_percentage())
        {
            // throw a TypeError.
            // return false;
            return Err(Exception::type_error(
                "CSSNumberish must be a percentage for progress-based animations",
            ));
        }

        // If all of the following conditions are true:
        //  - The animation is not associated with a progress-based timeline, and
        //  - time is a CSSNumericValue, and
        //  - the units of time are not duration units:
        // AD-HOC: While it's not mentioned in the spec WPT also expects us to support CSSNumericValue number value, see
        //         https://github.com/w3c/csswg-drafts/issues/13196
        if !progress_based
            && let Some(numeric_type) = &numeric_type
            && !numeric_type_matches_time(numeric_type)
            && !numeric_type.matches_number(None)
        {
            // throw a TypeError.
            // return false.
            return Err(Exception::type_error(
                "CSSNumericValue must be a time for non-progress based animations",
            ));
        }

        // Otherwise
        // return true.

        // AD-HOC: The spec doesn't say when we should absolutize the validated value so we do it here and return the
        //         absolutized value instead of a boolean
        let Some(time) = time else {
            return Ok(None);
        };
        Ok(Some(match time {
            CSSNumberish::Double(milliseconds) => TimeValue {
                r#type: TimeValueType::Milliseconds,
                value: milliseconds,
            },
            CSSNumberish::CSSNumericValue(value) => {
                let calculation = value.create_calculation_node()?;
                libweb_rust::web_animations::time_value_of_calculation(calculation, value.numeric_type())
                    .ok_or_else(|| Exception::type_error("Invalid CSSNumberish time"))?
            }
        }))
    }

    // https://drafts.csswg.org/web-animations-2/#dom-animation-starttime
    pub(crate) fn start_time(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CSSNumberish>> {
        self.record.update_style_of_owning_element(cx);
        Ok(self
            .record
            .playback()
            .start_time
            .get()
            .map(|time| time_value_as_css_numberish(cx.vm(), time)))
    }

    // https://www.w3.org/TR/web-animations-1/#dom-animation-starttime
    // https://drafts.csswg.org/web-animations-1/#set-the-start-time
    // https://drafts.csswg.org/web-animations-2/#set-the-start-time
    pub(crate) fn set_start_time(
        &self,
        cx: &BrandedCallContext<'_>,
        new_start_time: Option<CSSNumberish>,
    ) -> WebIdlResult<()> {
        // Setting this attribute updates the start time using the procedure to set the start time of this object to
        // the new value.

        // 1. Let valid start time be the result of running the validate a CSSNumberish time procedure with new start
        //    time as the input.
        // 2. If valid start time is false, abort this procedure.
        // AD-HOC: The validate_a_css_numberish_time throws on validation failure which is handled by the ? operator so
        //         there is no need to assign the `valid start time` variable here.
        let new_start_time = self.validate_a_css_numberish_time(new_start_time)?;

        // NB: The other steps run in the record.
        self.record.set_start_time(cx, new_start_time);
        Ok(())
    }

    // https://drafts.csswg.org/web-animations-2/#dom-animation-currenttime
    pub(crate) fn current_time(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CSSNumberish>> {
        self.record.update_style_of_owning_element(cx);
        Ok(current_time_for_observation(cx, &self.record).map(|time| time_value_as_css_numberish(cx.vm(), time)))
    }

    // https://drafts.csswg.org/web-animations-1/#animation-set-the-current-time
    // https://drafts.csswg.org/web-animations-2/#set-the-current-time
    pub(crate) fn set_current_time(
        &self,
        cx: &BrandedCallContext<'_>,
        seek_time: Option<CSSNumberish>,
    ) -> WebIdlResult<()> {
        // AD-HOC: We validate here instead of within silently_set_current_time so we have access to the `TimeValue`
        //         value within this function.
        let seek_time = self.validate_a_css_numberish_time(seek_time)?;

        // NB: The procedure runs in the record.
        self.record.set_current_time(cx, seek_time).map_err(exception_of)
    }

    // https://www.w3.org/TR/web-animations-1/#dom-animation-playbackrate
    pub(crate) fn playback_rate(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.record.playback_rate())
    }

    pub(crate) fn set_playback_rate(&self, cx: &BrandedCallContext<'_>, playback_rate: f64) -> WebIdlResult<()> {
        // Setting this attribute follows the procedure to set the playback rate of this object to the new value.
        run(cx, &self.record, AnimationProcedure::SetPlaybackRate(playback_rate))
    }

    // https://drafts.csswg.org/web-animations-2/#dom-animation-rangestart
    pub(crate) fn range_start(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<TimelineRangeValue> {
        self.record.update_style_of_owning_element(cx);
        let [start, _] = self.record.range();
        Ok(range_edge_to_bindings(cx.vm(), start, false))
    }

    pub(crate) fn set_range_start(&self, cx: &BrandedCallContext<'_>, value: TimelineRangeValue) -> WebIdlResult<()> {
        self.set_range_edge(cx, value, false)
    }

    // https://drafts.csswg.org/web-animations-2/#dom-animation-rangeend
    pub(crate) fn range_end(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<TimelineRangeValue> {
        self.record.update_style_of_owning_element(cx);
        let [_, end] = self.record.range();
        Ok(range_edge_to_bindings(cx.vm(), end, true))
    }

    pub(crate) fn set_range_end(&self, cx: &BrandedCallContext<'_>, value: TimelineRangeValue) -> WebIdlResult<()> {
        self.set_range_edge(cx, value, true)
    }

    fn set_range_edge(&self, cx: &BrandedCallContext<'_>, value: TimelineRangeValue, is_end: bool) -> WebIdlResult<()> {
        let document = realm_window_associated_document(self.realm);
        let edge = parse_timeline_range_edge(cx, document.cell(), value, is_end)?;
        self.record.set_range_edge(cx, is_end, edge);
        // AD-HOC: Like the timeline, a range edge script sets takes precedence over the animation-range-start or
        //         animation-range-end property from then on, as WPT expects
        //         (scroll-animations/css/animation-range-ignored.html).
        if self.record.kind() == AnimationInterfaceKind::CssAnimation {
            self.record.set_css_animation_flag(if is_end {
                CssAnimationFlag::ScriptSetRangeEnd
            } else {
                CssAnimationFlag::ScriptSetRangeStart
            });
        }
        Ok(())
    }

    // https://www.w3.org/TR/web-animations-1/#dom-animation-playstate
    pub(crate) fn play_state(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<AnimationPlayState> {
        // NB: Script observes the play state of an animation with the style of the document of its owning element
        //     computed, at the current time it observes.
        self.record.update_style_of_owning_document(cx);
        let current_time = current_time_for_observation(cx, &self.record);
        Ok(self.record.play_state_at(current_time))
    }

    // https://www.w3.org/TR/web-animations-1/#dom-animation-replacestate
    pub(crate) fn replace_state(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<AnimationReplaceState> {
        Ok(self.record.replace_state())
    }

    // https://www.w3.org/TR/web-animations-1/#dom-animation-pending
    pub(crate) fn pending(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        self.record.update_style_of_owning_element(cx);
        Ok(self.record.pending())
    }

    // https://www.w3.org/TR/web-animations-1/#current-ready-promise
    fn current_ready_promise(&self, vm: &Vm) -> StoredPromise {
        if let Some(promise) = self.current_ready_promise.get() {
            return promise;
        }
        // The current ready promise is initially a resolved Promise created using the procedure to create a new
        // resolved Promise with the animation itself as its value and created in the relevant Realm of the animation.
        // NB: A promise the procedures replaced, which script did not ask for yet, is pending while the animation has
        //     a pending play or pause task.
        let promise = StoredPromise::create(vm, self.realm);
        self.current_ready_promise.set(Some(promise));
        if !self.record.pending() {
            promise.resolve(vm, self.object());
        }
        promise
    }

    // https://www.w3.org/TR/web-animations-1/#current-finished-promise
    fn current_finished_promise(&self, vm: &Vm) -> StoredPromise {
        if let Some(promise) = self.current_finished_promise.get() {
            return promise;
        }
        // The current finished promise is initially a pending Promise object.
        // NB: A promise the procedures resolved, which script did not ask for yet, is resolved while the animation is
        //     finished.
        let promise = StoredPromise::create(vm, self.realm);
        self.current_finished_promise.set(Some(promise));
        if self.record.playback().is_finished {
            promise.resolve(vm, self.object());
        }
        promise
    }

    // https://www.w3.org/TR/web-animations-1/#dom-animation-ready
    pub(crate) fn ready<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Promise<'w>> {
        self.record.update_style_of_owning_element(&*cx);
        Ok(self.current_ready_promise(cx.vm()).load(cx))
    }

    // https://www.w3.org/TR/web-animations-1/#dom-animation-finished
    pub(crate) fn finished<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Promise<'w>> {
        self.record.update_style_of_owning_element(&*cx);
        // NB: An animation that script observes finished ahead of the timeline's own current time settles its finished
        //     promise as it reads it, at the time it observes.
        if let Some(timeline) = self.record.timeline() {
            let observed_timeline_time = timeline_time_for_observation(&*cx, &self.record);
            let observed_current_time = self.record.current_time_at(observed_timeline_time);
            let current_time = self.record.current_time_at(timeline.current_time());
            if !self.record.playback().is_finished
                && self.record.play_state_at(current_time) != AnimationPlayState::Finished
                && self.record.play_state_at(observed_current_time) == AnimationPlayState::Finished
            {
                let previous_override = timeline.style_sampling_override();
                timeline.set_style_sampling_override(Some(observed_timeline_time));
                self.record.update_finished_state(&*cx, false, observed_current_time);
                timeline.set_style_sampling_override(previous_override);
            }
        }
        Ok(self.current_finished_promise(cx.vm()).load(cx))
    }

    /// Settles a promise of the animation, or queues a playback event of it, as a procedure asked.
    fn perform_effect(&self, vm: &Vm, effect: ObjectEffect) {
        let reject = |promise: &RecordedCell<Option<StoredPromise>>| {
            // OPTIMIZATION: A promise that was never created is one nothing can observe. Rejecting it does nothing,
            //               and the new promise the record then implies is just like it, so this only matters for a
            //               created one.
            let Some(promise) = promise.take() else {
                return;
            };
            promise.reject_with_exception(vm, Exception::dom("AbortError", "Animation was cancelled"));
            promise.mark_as_handled(vm);
        };
        let resolve = |promise: &RecordedCell<Option<StoredPromise>>| {
            // NB: Resolving a promise with the animation reads its "then" property, which script can observe, so a
            //     promise that was never created is created to be resolved.
            let promise = match promise.get() {
                Some(promise) => promise,
                None => {
                    let created = StoredPromise::create(vm, self.realm);
                    promise.set(Some(created));
                    created
                }
            };
            promise.resolve(vm, self.object());
        };
        match effect {
            // NB: The new promise is the pending one the record now implies, which script creates as it asks for it.
            ObjectEffect::ReplaceReadyPromise => self.current_ready_promise.set(None),
            ObjectEffect::ResolveReadyPromise => resolve(&self.current_ready_promise),
            ObjectEffect::RejectReadyPromise => reject(&self.current_ready_promise),
            ObjectEffect::ReplaceFinishedPromise => self.current_finished_promise.set(None),
            ObjectEffect::ResolveFinishedPromise => resolve(&self.current_finished_promise),
            ObjectEffect::RejectFinishedPromise => reject(&self.current_finished_promise),
            ObjectEffect::QueuePlaybackEvent {
                r#type,
                current_time,
                timeline_time,
                scheduled_timeline_time,
            } => self.queue_playback_event(vm, r#type, current_time, timeline_time, scheduled_timeline_time),
        }
    }

    /// Creates an AnimationPlaybackEvent of the animation and appends it to the pending animation event queue of the
    /// animation's document for timing, or queues a task to dispatch it at the animation without one, as a procedure
    /// asked.
    fn queue_playback_event(
        &self,
        vm: &Vm,
        r#type: PlaybackEventType,
        current_time: Option<TimeValue>,
        timeline_time: Option<TimeValue>,
        scheduled_timeline_time: Option<TimeValue>,
    ) {
        let unsafe_creation_time = unsafe_shared_current_time();

        // If animation has a document for timing, then append finishEvent to its document for timing's pending
        // animation event queue along with its target, animation.
        // NB: The same steps apply to cancelEvent and removeEvent.
        if let Some(timeline) = self.record.timeline() {
            let document = timeline.document();
            // https://www.w3.org/TR/web-animations-1/#animation-time-to-origin-relative-time
            // NB: The procedure converted the time to a timeline time.
            let scheduled_event_time = scheduled_timeline_time
                .and_then(|time| timeline.convert_a_timeline_time_to_an_origin_relative_time(time));
            // NB: The queue holds what the event is, which the document creates as it dispatches it, with the time
            //     stamp of now, when the event is created in the spec.
            // SAFETY: The document is live.
            unsafe {
                append_pending_animation_event(
                    document,
                    self.record.clone(),
                    PendingAnimationEvent {
                        kind: PendingAnimationEventKind::Playback,
                        css_event_type: CssEventType::AnimationStart,
                        playback_event_type: r#type,
                        time_event_type: TimeEventType::Begin,
                        detail: 0,
                        elapsed_time: 0.0,
                        current_time: current_time.into(),
                        timeline_time: timeline_time.into(),
                        scheduled_event_time: scheduled_event_time.into(),
                        unsafe_creation_time,
                    },
                );
            }
            return;
        }

        let event = create_animation_playback_event(vm, unsafe_creation_time, r#type, current_time, timeline_time);

        // Otherwise, queue a task to dispatch finishEvent at animation. The task source for this task is the DOM
        // manipulation task source.
        let task = queue_a_global_task(
            vm,
            self.realm.global_object(),
            TaskSource::DOMManipulation,
            (self.object(), event),
            |_, (animation, event)| {
                animation.event_target.dispatch_event(event);
            },
        );
        // NB: The task that dispatches a finish event is the one the record notes as its finish notification task.
        if r#type == PlaybackEventType::Finish {
            self.record.set_finish_notification_task(task.host_id());
        }
    }

    // https://www.w3.org/TR/web-animations-1/#dom-animation-cancel
    pub(crate) fn cancel(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // NB: Canceling an animation that is not idle settles its promises and creates its cancel event.
        if self.record.is_idle() {
            return run(cx, &self.record, AnimationProcedure::Cancel);
        }
        with_temporary_execution_context(self.realm, || run(cx, &self.record, AnimationProcedure::Cancel))
    }

    // https://www.w3.org/TR/web-animations-1/#dom-animation-finish
    pub(crate) fn finish(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // NB: Finishing an animation can resolve its current ready promise.
        with_temporary_execution_context(self.realm, || run(cx, &self.record, AnimationProcedure::Finish))
    }

    // https://www.w3.org/TR/web-animations-1/#dom-animation-play
    pub(crate) fn play(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        run(cx, &self.record, AnimationProcedure::Play)
    }

    // https://www.w3.org/TR/web-animations-1/#dom-animation-pause
    pub(crate) fn pause(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        run(cx, &self.record, AnimationProcedure::Pause)
    }

    // https://www.w3.org/TR/web-animations-1/#dom-animation-updateplaybackrate
    pub(crate) fn update_playback_rate(&self, cx: &BrandedCallContext<'_>, playback_rate: f64) -> WebIdlResult<()> {
        run(cx, &self.record, AnimationProcedure::UpdatePlaybackRate(playback_rate))
    }

    // https://www.w3.org/TR/web-animations-1/#dom-animation-reverse
    pub(crate) fn reverse(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        run(cx, &self.record, AnimationProcedure::Reverse)
    }

    // https://drafts.csswg.org/web-animations-1/#dom-animation-commitstyles
    pub(crate) fn commit_styles(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        match commit_computed_styles(cx, &self.record) {
            Ok(Some(styles)) => {
                // 5.5. Set a CSS declaration of property for effect value in inline style.
                // 6. Update style attribute for inline style.
                commit_styles(styles);
                Ok(())
            }
            Ok(None) => Ok(()),
            Err(CommitStylesError::TargetCannotHaveInlineStyle) => Err(Exception::dom(
                "NoModificationAllowedError",
                "The animation target cannot have an inline style",
            )),
            Err(CommitStylesError::TargetIsNotBeingRendered) => Err(Exception::dom(
                "InvalidStateError",
                "The animation target is not being rendered",
            )),
        }
    }

    // https://www.w3.org/TR/web-animations-1/#dom-animation-persist
    pub(crate) fn persist(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        run(cx, &self.record, AnimationProcedure::Persist)
    }

    /// The bytes of the object, and those of the object of its associated effect.
    pub(crate) fn memory_size(object: AnyAnimation) -> usize {
        let object_size = match object {
            AnyAnimation::Animation(_) => size_of::<Animation>(),
            AnyAnimation::CSSAnimation(_) => size_of::<CSSAnimation>(),
            AnyAnimation::CSSTransition(_) => size_of::<CSSTransition>(),
        };
        let effect_size = object
            .record
            .effect()
            .and_then(|effect| super::animation_effect::existing_effect_object(&effect))
            .map_or(0, |effect| effect.memory_size());
        object_size + effect_size
    }
}

/// The value the attribute rangeStart, or rangeEnd where `is_end`, reads of an edge: either a TimelineRangeOffset or the
/// DOMString "normal".
fn range_edge_to_bindings(vm: &Vm, edge: AttachmentRangeEdgeValue, is_end: bool) -> TimelineRangeValue {
    use crate::css::css_unit_value::CSSUnitValue;

    if edge.is_normal(is_end) {
        return TimelineRangeValue::DOMString(Utf16String::from_ascii(b"normal"));
    }

    let px = AnyCSSNumericValue::CSSUnitValue(CSSUnitValue::create(vm, edge.px, "px"));
    let percentage = AnyCSSNumericValue::CSSUnitValue(CSSUnitValue::create(vm, edge.percentage, "percent"));
    let mut offset = if edge.px == 0.0 { percentage } else { px };
    if edge.px != 0.0 && edge.percentage != 0.0 {
        let values = libjs_rust::api::MarkedVec::new(vm);
        values.push(CSSNumberish::CSSNumericValue(percentage));
        if let Ok(sum) = px.add(vm, &values) {
            offset = sum;
        }
    }
    if let Some(calculated) = &edge.calculated
        && let Some(reified) = reify_a_numeric_value(vm, calculated)
    {
        offset = reified;
    }

    let range_name = libweb_rust::web_animations::timeline_range_name_to_string(edge.name)
        .map(|name| Utf16String::from_ascii(name.as_bytes()));
    TimelineRangeValue::TimelineRangeOffset(TimelineRangeOffset {
        range_name: Some(range_name),
        offset: Some(offset),
    })
}

fn invalid_timeline_range() -> Exception {
    Exception::type_error("Invalid timeline range")
}

/// https://drafts.csswg.org/web-animations-2/#dom-keyframeanimationoptions-rangestart
/// The edge `value` gives as the start of an attachment range, or as its end where `is_end`, for `document`.
pub(crate) fn parse_timeline_range_edge(
    cx: &BrandedCallContext<'_>,
    document: &NodeCell,
    value: TimelineRangeValue,
    is_end: bool,
) -> WebIdlResult<AttachmentRangeEdgeValue> {
    let property = if is_end {
        PROPERTY_ID_ANIMATION_RANGE_END
    } else {
        PROPERTY_ID_ANIMATION_RANGE_START
    };
    // A DOMString value is parsed as an 'animation-range-end' value to yield a TimelineRangeOffset rangeName and offset
    // or alternatively a CSSKeywordValue with the value of "normal"; a CSSNumericValue is interpreted as a
    // TimelineRangeOffset with that offset and a null rangeName.
    // NB: The spec says 'animation-range-end' for rangeStart too; a start edge is parsed as an
    //     'animation-range-start' value.
    let parse = |text: &Utf16String| -> WebIdlResult<AttachmentRangeEdgeValue> {
        let parsed = parse_property_value(property, text).ok_or_else(invalid_timeline_range)?;
        // NB: Arbitrary substitution functions and CSS-wide keywords have nothing to substitute or inherit from here.
        // AD-HOC: Relative lengths are not allowed, as they have no element to resolve against. This matches other
        //         engines. See https://github.com/w3c/csswg-drafts/issues/13852
        if parsed.is_css_wide_keyword()
            || parsed.is_unresolved()
            || parsed.is_pending_substitution()
            || style_value_has_relative_length(&parsed)
        {
            return Err(invalid_timeline_range());
        }
        let computed = absolutize_style_value(cx, document, &parsed);
        attachment_range_edge_from_computed_value(&computed, is_end).ok_or_else(invalid_timeline_range)
    };
    let normal = || Utf16String::from_ascii(b"normal");
    match value {
        TimelineRangeValue::TimelineRangeOffset(offset) => {
            let mut text = String::new();
            if let Some(Some(range_name)) = &offset.range_name {
                text.push_str(&String::from_utf16_lossy(&range_name.to_utf16()));
            }
            if let Some(offset) = offset.offset {
                text.push(' ');
                text.push_str(&String::from_utf16_lossy(&offset.to_css_string().to_utf16()));
            }
            // NB: A TimelineRangeOffset that gives neither a range name nor an offset is the default edge.
            if text.is_empty() {
                return parse(&normal());
            }
            parse(&Utf16String::from_utf8(&text))
        }
        TimelineRangeValue::CSSNumericValue(offset) => parse(&offset.to_css_string()),
        // Passing a CSSKeywordValue with a value other than "normal" as the rangeStart or rangeEnd value to any API
        // defined to accept KeyframeAnimationOptions throws a TypeError.
        TimelineRangeValue::CSSKeywordValue(keyword) => {
            if !String::from_utf16_lossy(&keyword.raw_value().to_utf16()).eq_ignore_ascii_case("normal") {
                return Err(invalid_timeline_range());
            }
            parse(&normal())
        }
        TimelineRangeValue::DOMString(text) => parse(&text),
    }
}

/// The realm of the object of the animation, or of the element it animates where script never saw it.
fn relevant_realm(animation: &AnimationRecordRef) -> Gc<Realm> {
    if let Some(object) = existing_animation_object(animation) {
        return object.realm;
    }
    let element = animation.owning_element().map(|(element, _)| element);
    realm_of_element(
        element
            .or_else(|| animation.smil_animation_element())
            .expect("an animation without an object has an owning element or an SVG animation element"),
    )
}

/// What the task that runs the finish notification steps of an animation holds until it has run them.
struct FinishNotification {
    animation: RefCell<Option<AnimationRecordRef>>,
    realm: Gc<Realm>,
}

// SAFETY: Visits the realm, and the cells that keep alive what the record names.
unsafe impl Trace for FinishNotification {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        visitor.visit(self.realm);
        if let Some(animation) = self.animation.borrow().as_ref() {
            animation.visit_host_cells(visitor);
        }
    }
}

static FINISH_NOTIFICATION_CLASS: EmbedderClass<FinishNotification> =
    EmbedderClass::new("FinishNotification").traced_on_owner_thread_only();

impl EmbedderValue for FinishNotification {
    const CLASS: &'static EmbedderClass<Self> = &FINISH_NOTIFICATION_CLASS;
}

/// Runs the finish notification steps of the animation that the cell holds.
///
/// # Safety
///
/// `cell` must be a live cell of FINISH_NOTIFICATION_CLASS whose steps have not run.
unsafe extern "C" fn run_finish_notification(cell: *mut c_void) {
    let cell = NonNull::new(cell.cast::<EmbedderCell<FinishNotification>>()).expect("the task keeps its cell alive");
    // SAFETY: Guaranteed by the caller.
    let notification = unsafe { Gc::from_non_null(cell) };
    let animation = notification.animation.borrow().clone().expect("the steps run once");
    let vm = Vm::of_this_thread();
    with_temporary_execution_context(notification.realm, || {
        animation.run_finish_notification_steps(on_main_thread(vm));
    });
    notification.animation.take();
}

/// An animation in the list of a MarkedVec, whose roots LibGC gathers on the main thread.
#[derive(Clone)]
struct RootedAnimation(AnimationRecordRef);

// SAFETY: Visits the cells that keep alive what the record names.
unsafe impl Trace for RootedAnimation {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.0.visit_host_cells(visitor);
    }
}

pub(crate) const HOOKS: AnimationHooks = AnimationHooks {
    perform_object_effect: ScriptHook::new(|animation, effect| {
        // NB: Only an animation with an object has promises script can observe, and hears its playback events.
        if let Some(object) = existing_animation_object(animation) {
            object.perform_effect(Vm::of_this_thread(), effect);
        }
    }),
    queue_finish_notification_task: |animation| {
        let realm = relevant_realm(animation);
        let notification = FINISH_NOTIFICATION_CLASS.allocate(Vm::of_this_thread(), |_| FinishNotification {
            animation: RefCell::new(Some(animation.clone())),
            realm,
        });
        // SAFETY: The cell is live, and is the one that the steps take.
        let task = unsafe {
            queue_a_global_task_with_cell(
                realm.global_object(),
                TaskSource::DOMManipulation,
                TaskPriority::Normal,
                notification.as_ptr().cast(),
                run_finish_notification,
            )
        };
        animation.set_finish_notification_task(task.host_id());
    },
    with_temporary_execution_context: |animation, steps| {
        with_temporary_execution_context(relevant_realm(animation), steps);
    },
    with_animation_roots: |steps| {
        let animations = MarkedVec::new(Vm::of_this_thread());
        steps(AnimationRoots::new(&|animation| {
            animations.push(RootedAnimation(animation));
        }));
    },
};

/// Dispatches a queued AnimationPlaybackEvent with its original creation time.
fn dispatch_pending_playback_event(vm: &Vm, animation: &AnimationRecordRef, event: &PendingAnimationEvent) {
    let object = existing_animation_object(animation).expect("only an animation with an object queues playback events");
    let playback_event = create_animation_playback_event(
        vm,
        event.unsafe_creation_time,
        event.playback_event_type,
        event.current_time.get(),
        event.timeline_time.get(),
    );
    object.event_target.dispatch_event(playback_event);
}

/// Creates the event of a CSS animation or transition the pending animation event queue held, and dispatches it at the
/// owning element of the animation.
fn dispatch_pending_css_event(vm: &Vm, animation: &AnimationRecordRef, event: &PendingAnimationEvent) {
    use crate::css::animation_event::{AnimationEvent, AnimationEventInit, EventAnimation};
    use crate::css::transition_event::{TransitionEvent, TransitionEventInit};
    use libweb_rust::dom::bindings::OnMainThreadByContract;
    use libweb_rust::dom::view_transition_tree::view_transition_pseudo_element_target;
    use libweb_rust::web_animations::pseudo_element_name;

    let (owning_element, pseudo_element) = animation
        .owning_element()
        .expect("a CSS animation or transition with events has an owning element");
    // NB: The event of an animation of an element of a view transition tree is the event of the view transition
    //     pseudo-element that element stands for.
    // SAFETY: Events are dispatched on the main thread.
    let cx = unsafe { OnMainThreadByContract::new() };
    let (owning_element, pseudo_element) = match view_transition_pseudo_element_target(cx, owning_element) {
        Some((originating_element, pseudo_element)) => (originating_element, pseudo_element),
        None => (
            owning_element,
            pseudo_element.map_or_else(Utf16String::default, |pseudo_element| {
                Utf16String::from_utf8(&format!("::{}", pseudo_element_name(pseudo_element)))
            }),
        ),
    };
    let event_name = Utf16String::from_utf8(match event.css_event_type {
        CssEventType::AnimationStart => "animationstart",
        CssEventType::AnimationEnd => "animationend",
        CssEventType::AnimationIteration => "animationiteration",
        CssEventType::AnimationCancel => "animationcancel",
        CssEventType::TransitionRun => "transitionrun",
        CssEventType::TransitionStart => "transitionstart",
        CssEventType::TransitionEnd => "transitionend",
        CssEventType::TransitionCancel => "transitioncancel",
    });
    let parent = EventInit {
        bubbles: true,
        cancelable: false,
        composed: false,
    };
    let event_animation = Some(EventAnimation::of_record(animation.clone()));
    let css_event: AnyEvent = if animation.kind() == AnimationInterfaceKind::CssTransition {
        let init = TransitionEventInit {
            parent,
            animation: None,
            elapsed_time: event.elapsed_time,
            property_name: animation.css_transition_property(),
            pseudo_element,
        };
        TransitionEvent::create_for_animation(vm, event.unsafe_creation_time, &event_name, init, event_animation).into()
    } else {
        let init = AnimationEventInit {
            parent,
            animation: None,
            animation_name: animation.css_animation_name(),
            elapsed_time: event.elapsed_time,
            pseudo_element,
        };
        AnimationEvent::create_for_animation(vm, event.unsafe_creation_time, &event_name, init, event_animation).into()
    };
    // SAFETY: The owning element is live, as the animation keeps it alive.
    dispatch(
        vm,
        unsafe { owning_element.cast::<EventTargetCell>().as_ref() },
        css_event,
    );
}

/// Creates the time event of the animation of an SVG animation element the pending animation event queue held, and
/// dispatches it at the element.
fn dispatch_pending_time_event(vm: &Vm, animation: &AnimationRecordRef, event: &PendingAnimationEvent) {
    use crate::dom::document::{CppDocument, relevant_window_proxy};
    use crate::svg::time_event::TimeEvent;

    let element = animation
        .smil_animation_element()
        .expect("a time event is of the animation of an SVG animation element");
    let r#type = Utf16String::from_utf8(match event.time_event_type {
        TimeEventType::Begin => "beginEvent",
        TimeEventType::End => "endEvent",
        TimeEventType::Repeat => "repeatEvent",
    });
    // NB: The view is the WindowProxy of the Window of the element's node document as the event is dispatched, if it
    //     has one, which is the element's relevant Window.
    // SAFETY: The animation keeps its animation element alive, and its node document is live.
    let has_window = unsafe {
        let cx = crate::bindings::world::on_main_thread(vm);
        let document =
            libweb_rust::dom::bindings::node_document(cx, element.cast::<libweb_rust::dom::node::NodeCell>().as_ref());
        CppDocument::from_raw(core::ptr::from_ref(document.cell()).cast_mut().cast())
    }
    .window()
    .is_some();
    // SAFETY: As above.
    let view = has_window
        .then(|| unsafe { window_proxy_object(relevant_window_proxy(element.cast().as_ref())) })
        .flatten();
    let time_event = TimeEvent::create(vm, event.unsafe_creation_time, &r#type, view, event.detail);
    // SAFETY: The animation keeps its animation element alive.
    dispatch(
        vm,
        unsafe { element.cast::<EventTargetCell>().as_ref() },
        time_event.into(),
    );
}

/// Creates the event `event` that the pending animation event queue held for `animation`, and dispatches it.
/// See [`libweb_rust::dom::dispatch::EventHooks`].
pub(crate) fn dispatch_pending_animation_event(animation: &AnimationRecordRef, event: &PendingAnimationEvent) {
    let vm = Vm::of_this_thread();
    match event.kind {
        PendingAnimationEventKind::Css => dispatch_pending_css_event(vm, animation, event),
        PendingAnimationEventKind::Playback => dispatch_pending_playback_event(vm, animation, event),
        PendingAnimationEventKind::Time => dispatch_pending_time_event(vm, animation, event),
    }
}
