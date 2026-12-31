/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What an animation commits to the style attribute of its target.

use std::collections::BTreeSet;

use ak::Utf16String;

use super::animated_style_updates::animations_of;
use super::animation::AnimationRecordRef;
use super::composite_order::composite_order;
use super::document_animations::DocumentAnimations;
use super::ffi::element_tree_order;

use crate::css::custom_property_registration::registered_custom_property_initial_value;
use crate::css::property_metadata::{expanded_longhands_for_shorthand, property_id};
use crate::css::style::computed_style_read::{is_in_display_none_subtree, unscaled_by_zoom};
use crate::css::style::scope_sheets::layout_node_arena_host;
use crate::css::style::style_computer::compute_style_for_animation_commit;
use crate::css::style_compute::map_logical_alias_to_physical;
use crate::css::style_value::RetainedStyleValueData;
use crate::dom::abstract_element::AbstractElement;
use crate::dom::cssom_view::{forced_read, layout_node};
use crate::dom::document::{UpdateLayoutReason, update_layout};
use crate::dom::element;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::pseudo_element::associated_shadow_host_pseudo_element;
use crate::dom::trace::InterfaceObjectRef;
use crate::stage::{MainThread, OnMainThread};

/// Why the styles of an animation cannot be committed.
pub enum CommitStylesError {
    TargetCannotHaveInlineStyle,
    TargetIsNotBeingRendered,
}

/// The declarations an animation commits, and the inline style of its target, which takes them.
pub struct CommittedStyles {
    pub inline_style: InterfaceObjectRef,
    /// The property, the name of a custom one, and the value of each declaration.
    pub declarations: Vec<(u16, Utf16String, RetainedStyleValueData)>,
}

fn can_have_style_attribute(element: NodeRef) -> bool {
    let class_id = element.class_id();
    [
        NodeClassId::HTMLElement,
        NodeClassId::SVGElement,
        NodeClassId::MathMLElement,
    ]
    .iter()
    .any(|&base| class_id.is_a(base))
}

/// https://drafts.csswg.org/web-animations-1/#commit-computed-styles
/// Answers none where the animation has no target, and leaves the steps that change the inline style to the caller.
pub fn commit_computed_styles(
    cx: impl OnMainThread,
    animation: &AnimationRecordRef,
) -> Result<Option<CommittedStyles>, CommitStylesError> {
    let main_thread = &mut MainThread::of(cx);

    // 1. Let targets be the set of all effect targets for animation effects associated with animation.
    let Some(effect) = animation.cell().borrow().effect().cloned() else {
        return Ok(None);
    };
    let Some(target) = effect.borrow().target_element() else {
        return Ok(None);
    };
    // SAFETY: The animation, which the caller holds, keeps the target of its effect alive.
    let target = unsafe { NodeRef::from_cell_unchecked(target.cast()) };

    // 2. For each target in targets:
    //    1. If target is not an element capable of having a style attribute (for example, it is a pseudo-element or is
    //       an element in a document format for which style attributes are not defined) throw a
    //       "NoModificationAllowedError" DOMException and abort these steps.
    // NB: An element that stands for a pseudo-element of another element, as the elements of a view transition tree
    //     do, is that pseudo-element.
    if effect.borrow().pseudo_element().is_some()
        || associated_shadow_host_pseudo_element(target).is_some()
        || !can_have_style_attribute(target)
    {
        return Err(CommitStylesError::TargetCannotHaveInlineStyle);
    }

    // 2. If, after applying any pending style changes, target is not being rendered, throw an "InvalidStateError"
    //    DOMException and abort these steps.
    let document = target.document();
    update_layout(main_thread, document, UpdateLayoutReason::AnimationCommitStyles);
    let element = AbstractElement::of_element(target);
    let (Some(host), Some(computed_style)) = (layout_node_arena_host(document, true), element.held_style(main_thread))
    else {
        return Err(CommitStylesError::TargetIsNotBeingRendered);
    };
    let computed_values = computed_style.computed_values();
    let is_rendered_without_box =
        || computed_values.display().is_contents() && !is_in_display_none_subtree(&computed_style);
    if !target.is_connected() || (layout_node(main_thread, host, target).is_none() && !is_rendered_without_box()) {
        return Err(CommitStylesError::TargetIsNotBeingRendered);
    }

    // 4. Let targeted properties be the set of physical longhand properties that are a target property for at
    //    least one animation effect associated with animation whose effect target is target.
    let keyframes = effect.borrow().keyframes().cloned();
    let mut targeted_properties = BTreeSet::new();
    for property in keyframes.iter().flat_map(|keyframes| keyframes.target_properties()) {
        let longhands = match expanded_longhands_for_shorthand(*property) {
            [] => std::slice::from_ref(property),
            longhands => longhands,
        };
        targeted_properties.extend(longhands.iter().map(|&longhand| {
            map_logical_alias_to_physical(longhand, computed_values.writing_mode(), computed_values.direction())
        }));
    }

    // 5. For each property, property, in targeted properties:
    //    1. Let partialEffectStack be a copy of the effect stack for property on target.
    //    2. If animation's replace state is removed, add all animation effects associated with animation whose
    //       effect target is target and that include property as a target property to partialEffectStack.
    //    3. Remove from partialEffectStack any animation effects whose associated animation has a higher composite
    //       order than animation.
    let mut effects = Vec::new();
    if let Some(animations) = target.element_animations_pointer() {
        // SAFETY: The target is live, and nothing else holds a reference to its lists.
        let animations = unsafe { &mut *animations.as_ptr() };
        animations.sort_in_composite_order(&mut element_tree_order());
        effects.extend(
            animations
                .associated()
                .iter()
                .filter(|other| {
                    composite_order(&other.borrow(), &animation.cell().borrow(), &mut element_tree_order()).is_lt()
                })
                .filter_map(|other| other.borrow().effect().cloned())
                .filter(|effect| effect.borrow().pseudo_element().is_none()),
        );
    }
    effects.push(effect);

    // 4. Let effect value be the result of calculating the result of partialEffectStack for property using
    //    target's computed style (see §5.4.3 Calculating the result of an effect stack) and setting the
    //    endpoint-inclusive active interval flag to true when calculating the animation effect phase
    //    (see §4.6.6 Animation effect phases and states).
    // NB: A timeline script observed ahead of its current time in this task is sampled at that time, as the style
    //     update above was, so the committed values are those of the time script read.
    let read = host.begun_read_of_script_call(forced_read());
    let committed_style = DocumentAnimations::at_observed_times(animations_of(document), false, || {
        compute_style_for_animation_commit(main_thread, host, read, element, &effects)
    });

    let mut declarations: Vec<_> = targeted_properties
        .into_iter()
        .map(|property| {
            let value = committed_style.effective_value(property).clone().into_arc();
            let value = unscaled_by_zoom(property, value, computed_values.effective_zoom());
            (property, Utf16String::default(), value)
        })
        .collect();

    let mut custom_properties = element.custom_property_data(main_thread);
    if element.custom_property_data_is_animation_overlay(main_thread) {
        custom_properties = custom_properties.and_then(|overlay| overlay.chain_parent().cloned());
    }
    for name in keyframes
        .iter()
        .flat_map(|keyframes| keyframes.target_custom_properties())
    {
        let value = committed_style
            .animated_custom_property(name.raw())
            .or_else(|| Some(&custom_properties.as_ref()?.get(name.raw())?.value))
            .cloned();
        let name = name.to_fly_string();
        if let Some(value) = value.or_else(|| registered_custom_property_initial_value(document, &name)) {
            declarations.push((property_id::CUSTOM, name.into(), value));
        }
    }

    // 3. Let inline style be the result of getting the CSS declaration block corresponding to target's style
    //    attribute. If target does not have a style attribute, let inline style be a new empty CSS declaration block
    //    with the owner node set to target.
    Ok(Some(CommittedStyles {
        inline_style: element::style(target),
        declarations,
    }))
}
