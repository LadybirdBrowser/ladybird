/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://drafts.csswg.org/web-animations-1/#the-animatable-interface-mixin

use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Gc, MarkedVec, Object};
use libweb_rust::AnimationRecordRef;
use libweb_rust::web_animations::{associated_animations, sort_in_composite_order, update_style_of_node_document};

use super::animation::{AnyAnimation, TimelineRangeValue, animation_object, parse_timeline_range_edge};
use super::animation_timeline::AnyAnimationTimeline;
use super::keyframe_effect::{
    KeyframeEffect, KeyframeEffectOptions, KeyframesArgument, UnrestrictedDoubleOrKeyframeEffectOptions,
    process_a_keyframes_argument, pseudo_element_parsing,
};
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::realm_of_node_document;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::on_main_thread;
use crate::bindings::world::with_call_context;
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::document::document_of;

// https://drafts.csswg.org/web-animations-1/#dictdef-keyframeanimationoptions
pub(crate) struct KeyframeAnimationOptions {
    pub(crate) parent: KeyframeEffectOptions,
    pub(crate) id: Utf16String,
    pub(crate) timeline: Option<Option<AnyAnimationTimeline>>,
    // https://drafts.csswg.org/web-animations-2/#dom-keyframeanimationoptions-rangestart
    pub(crate) range_start: TimelineRangeValue,
    // https://drafts.csswg.org/web-animations-2/#dom-keyframeanimationoptions-rangeend
    pub(crate) range_end: TimelineRangeValue,
}

/// The union (unrestricted double or KeyframeAnimationOptions) of the options of Animatable.animate().
pub(crate) enum UnrestrictedDoubleOrKeyframeAnimationOptions {
    UnrestrictedDouble(f64),
    KeyframeAnimationOptions(KeyframeAnimationOptions),
}

/// https://drafts.csswg.org/web-animations-1/#dom-animatable-animate
pub(crate) fn animate(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    keyframes: Option<Gc<Object>>,
    options: UnrestrictedDoubleOrKeyframeAnimationOptions,
) -> WebIdlResult<AnyAnimation> {
    let vm = cx.vm();

    // 1. Let target be the object on which this method was called.
    let target = NonNull::from(this.cell()).cast();

    // INTEROP: Like Chrome, the keyframes are processed before the range is parsed, so the keyframes' getters run first.
    let keyframes = process_a_keyframes_argument(vm, keyframes)?;

    // NB: The getters of the keyframes can move the target to another document, whose default document timeline the
    //     animation then gets.
    let document = document_of(vm, this.cell());
    let realm = realm_of_node_document(this.cell());

    let (effect_options, animation_options) = match options {
        UnrestrictedDoubleOrKeyframeAnimationOptions::UnrestrictedDouble(duration) => (
            UnrestrictedDoubleOrKeyframeEffectOptions::UnrestrictedDouble(duration),
            None,
        ),
        UnrestrictedDoubleOrKeyframeAnimationOptions::KeyframeAnimationOptions(options) => (
            UnrestrictedDoubleOrKeyframeEffectOptions::KeyframeEffectOptions(options.parent),
            Some((options.id, options.timeline, options.range_start, options.range_end)),
        ),
    };

    // https://drafts.csswg.org/web-animations-2/#dom-keyframeanimationoptions-rangestart
    // https://drafts.csswg.org/web-animations-2/#dom-keyframeanimationoptions-rangeend
    let mut timeline_option = None;
    let mut id = None;
    let mut range = None;
    if let Some((options_id, options_timeline, range_start, range_end)) = animation_options {
        range = Some((
            parse_timeline_range_edge(cx, document.cell(), range_start, false)?,
            parse_timeline_range_edge(cx, document.cell(), range_end, true)?,
        ));
        timeline_option = options_timeline;
        id = Some(options_id);
    }

    // 2. Construct a new KeyframeEffect object, effect, in the relevant Realm of target by using the same procedure as
    //    the KeyframeEffect(target, keyframes, options) constructor, passing target as the target argument, and the
    //    keyframes and options arguments as supplied.
    //
    //    If the above procedure causes an exception to be thrown, propagate the exception and abort this procedure.
    with_call_context(vm, realm, |effect_cx| {
        let effect = effect_cx.with_brand(|cx| {
            KeyframeEffect::construct_for_target(
                cx,
                target.as_ptr(),
                KeyframesArgument::Processed(keyframes),
                effect_options,
            )
        })?;

        // 3. If options is a KeyframeAnimationOptions object, let timeline be the timeline member of options or, if
        //    timeline member of options is missing, the default document timeline of the node document of the element on
        //    which this method was called.
        let timeline = match timeline_option {
            Some(timeline) => timeline.map(|timeline| timeline.record().clone()),
            None => Some(libweb_rust::web_animations::TimelineRecordRef::default_of_document(
                document.cell(),
            )),
        };

        // 4. Construct a new Animation object, animation, in the relevant Realm of target by using the same procedure as
        //    the Animation() constructor, passing effect and timeline as arguments of the same name.
        let animation =
            super::animation::Animation::create(vm, realm, Some(effect.effect().record()), timeline.as_ref());

        // 5. If options is a KeyframeAnimationOptions object, assign the value of the id member of options to animation’s
        //    id attribute.
        if let Some(id) = id {
            animation.record().set_dom_id(&id);
        }

        // 6. Run the procedure to play an animation for animation with the auto-rewind flag set to true.
        animation
            .record()
            .play_an_animation(on_main_thread(vm))
            .map_err(|exception| match exception {
                libweb_rust::web_animations::AnimationException::InvalidState(message) => {
                    Exception::dom("InvalidStateError", message)
                }
                libweb_rust::web_animations::AnimationException::TypeError(message) => Exception::type_error(message),
            })?;

        if let Some((start, end)) = range {
            animation.record().set_range_edge(on_main_thread(vm), false, start);
            animation.record().set_range_edge(on_main_thread(vm), true, end);
        }

        // 7. Return animation.
        Ok(AnyAnimation::Animation(animation))
    })
}

// https://drafts.csswg.org/web-animations-1/#dictdef-getanimationsoptions
pub(crate) struct GetAnimationsOptions {
    pub(crate) subtree: bool,
    pub(crate) pseudo_element: Option<Utf16String>,
}

/// https://drafts.csswg.org/web-animations-1/#dom-animatable-getanimations
pub(crate) fn get_animations<'vm>(
    this: &DomNode,
    cx: &BrandedCallContext<'vm>,
    options: GetAnimationsOptions,
) -> WebIdlResult<MarkedVec<'vm, AnyAnimation>> {
    // 1. Let object be the object on which this method was called.
    // 2. Let pseudoElement be the result of pseudo-element parsing applied to pseudoElement of options, or null if
    //    options is not passed.
    let _pseudo_element = pseudo_element_parsing(options.pseudo_element.as_ref())?;

    // 3. If pseudoElement is not null, then let target be the pseudo-element identified by pseudoElement with object
    //    as the originating element. Otherwise, let target be object.
    // FIXME: We can't refer to pseudo-elements directly, and they also can't be animated yet.

    // 4. If options is passed with subtree set to true, then return the set of relevant animations for a subtree of
    //    target. Otherwise, return the set of relevant animations for target.
    // The list returned by the above algorithm is sorted using the composite order described for the associated
    // animations of effects in § 5.4.2 The effect stack.
    Ok(sorted_relevant_animations(this, options.subtree, cx))
}

/// The relevant animations of the element or the document or shadow root `node`, and those of its subtree where
/// `subtree` is set, after the pending style changes are applied, sorted in composite order.
pub(super) fn sorted_relevant_animations<'vm>(
    node: &DomNode,
    subtree: bool,
    cx: &BrandedCallContext<'vm>,
) -> MarkedVec<'vm, AnyAnimation> {
    update_style_of_node_document(cx, node.cell());
    #[cfg_attr(
        ladybird_gc_lints,
        expect(
            gc_container_on_stack,
            reason = "the elements below `node` keep their animations alive, and no script runs here"
        )
    )]
    let mut relevant_animations = associated_animations(cx, node.cell(), subtree);
    relevant_animations.retain(AnimationRecordRef::is_exposed_relevant);

    sort_in_composite_order(&mut relevant_animations);

    let vm = cx.vm();
    let animations = MarkedVec::new(vm);
    for animation in &relevant_animations {
        animations.push(animation_object(vm, animation));
    }
    animations
}
