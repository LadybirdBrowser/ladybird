/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What an element does with the animations that target it, and with the ones it and its pseudo-elements own.
//! https://drafts.csswg.org/web-animations-1/#animatable

use super::animated_style_updates::animations_of;
use super::animation::{AnimationHandle, CSS_ANIMATION_PLAY_STATE_PAUSED, CSS_ANIMATION_PLAY_STATE_RUNNING};
use super::effect::EffectHandle;
use super::element_animations::{AnimationOwnerSlot, StyleEngineTarget, ensure_element_animations};
use super::ffi::{cancel_animation, run_procedure_on};
use super::host_effects::AnimationRoots;
use super::procedures::Invalidate;
use crate::css::style::arrival_walk::identified_host;
use crate::css::style::arrivals::record_element_associated_with_animation;
use crate::css::style::document_style::is_in_style_stabilization_epoch;
use crate::css::style::element_facts::{ELEMENT_FACTS_ALL, record_element_facts};
use crate::dom::links::change_associated_animation_count;
use crate::dom::node_object_hooks::with_temporary_execution_context;
use crate::dom::node_ref::NodeRef;
use crate::stage::MainThread;
use crate::stage::MayRunScript;

pub(super) fn associate_with_animation(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    animation: &AnimationHandle,
) {
    // SAFETY: The element is live, and the borrow ends here.
    if !unsafe { ensure_element_animations(element).as_mut() }.associate(animation.clone()) {
        return;
    }
    animation.borrow_mut().did_associate_with_target();
    let document = element.document();
    // SAFETY: The document is live, and the borrow ends here.
    unsafe { &mut *animations_of(document) }.associate(animation, is_in_style_stabilization_epoch(document));
    // The style engine computes no record for an element whose animations compose its style.
    record_element_facts(main_thread, element, ELEMENT_FACTS_ALL);

    change_associated_animation_count(element, 1);
    record_element_associated_with_animation(main_thread, element);
}

/// Disassociates `animation`, whose associated effect `effect` targeted the element, from it.
pub(super) fn disassociate_from_animation(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    animation: &AnimationHandle,
    effect: &EffectHandle,
) {
    let was_associated = element.element_animations_pointer().is_some_and(|mut animations| {
        // SAFETY: The element is live, and the borrow ends here.
        unsafe { animations.as_mut() }.disassociate(animation)
    });
    // SAFETY: The document is live, and the borrow ends here.
    unsafe { &mut *animations_of(element.document()) }.disassociate(animation, Some(effect));
    record_element_facts(main_thread, element, ELEMENT_FACTS_ALL);

    if was_associated {
        change_associated_animation_count(element, -1);
    }
}

/// Moves the animations of `element` from `old_document` to `new_document`, its new node document.
pub(crate) fn move_animations_to_document(element: NodeRef, old_document: NodeRef, new_document: NodeRef) {
    let Some(animations) = element.element_animations() else {
        return;
    };
    let in_style_stabilization_epoch = is_in_style_stabilization_epoch(new_document);
    for animation in animations.associated() {
        let effect = animation.borrow().effect().cloned();
        // SAFETY: The documents are live, and each borrow ends with its call.
        unsafe {
            (*animations_of(old_document)).disassociate(animation, effect.as_deref());
            (*animations_of(new_document)).associate(animation, in_style_stabilization_epoch);
        }
    }
}

/// https://drafts.csswg.org/css-animations-2/#owning-element-section
/// If the display property of an element is set to none and its display value would compute to none when ignoring the
/// Transitions and Animations cascade origins, then terminate running animations with this owning element.
/// Cancels the CSS animations and transitions of `element` and its pseudo-elements, or of the owner at `slot` alone,
/// where that is a pseudo-element that is no longer rendered, while its element is.
pub(crate) fn cancel_css_animations_and_transitions(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    slot: Option<AnimationOwnerSlot>,
) {
    let Some(mut animations) = element.element_animations_pointer() else {
        return;
    };
    let style_engine = identified_host(&element)
        .zip(element.style_node_id())
        .map(|(host, node)| StyleEngineTarget { host, node });
    // SAFETY: The element is live, and the borrow ends before the host performs anything.
    let taken = unsafe { animations.as_mut() }.take_css_animations_and_transitions(slot, style_engine);
    AnimationRoots::scope(|roots| {
        for animation in &taken {
            roots.keep_alive(animation);
        }
        for animation in &taken {
            cancel_animation(main_thread, animation, Invalidate::No);
        }
    });
}

/// https://drafts.csswg.org/css-animations-2/#owning-element-section
/// Updating display to a value other than none will start all animations applied to the element by the animation-name
/// property.
/// Plays or pauses each CSS animation that `element` and its pseudo-elements own as its `animation-play-state` last
/// computed, the element's first and then each pseudo-element's in the order of the host's `PseudoElement`.
pub(crate) fn play_or_pause_css_animations(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    let mut previous_slot = None;
    AnimationRoots::scope(|roots| {
        // NB: What the host performs can change the lists, which are read anew for each owner and no borrow of which
        //     outlives the read.
        while let Some((slot, css_animations)) = element
            .element_animations()
            .and_then(|animations| animations.css_animations_after(previous_slot))
        {
            previous_slot = Some(slot);
            for animation in &css_animations {
                roots.keep_alive(animation);
            }
            for animation in &css_animations {
                let play_state = animation.borrow().css_animation().last_css_play_state;
                let plays = match play_state {
                    Some(CSS_ANIMATION_PLAY_STATE_RUNNING) => true,
                    Some(CSS_ANIMATION_PLAY_STATE_PAUSED) => false,
                    _ => {
                        unreachable!("a CSS-defined animation has the play state animation-play-state computed for it")
                    }
                };
                with_temporary_execution_context(main_thread, element, |main_thread| {
                    run_procedure_on(main_thread, animation, |procedures| {
                        if plays {
                            procedures.play_from_css()
                        } else {
                            procedures.pause_from_css()
                        }
                    })
                    .expect("playing or pausing an animation from CSS does not throw");
                });
            }
        }
    });
}
