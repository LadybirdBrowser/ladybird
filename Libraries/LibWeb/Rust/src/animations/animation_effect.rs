/*
 * Copyright (c) 2023-2024, Matthew Olsson <mattco@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Sampling animation effects into the styles of their targets.

use super::document_animations::DocumentAnimations;
use super::effect::EffectHandle;
use super::ffi::element_tree_order;
use super::provisional_transitions::TransitionTarget;
use super::timeline_host::document_animations;
use super::timing::{AnimationPlayState, AnimationReplaceState};
use crate::css::property_metadata::property_id;
use crate::css::style::bridge::{
    AnimationOverlayPublication, FIRST_ELEMENT_REFERENCE_PSEUDO_ELEMENT_KIND,
    LAST_ELEMENT_REFERENCE_PSEUDO_ELEMENT_KIND, LayoutTreeRebuildRoot, animation_working_set_changes_installed_style,
    assigns_pseudo_element_record,
};
use crate::css::style::computed_style_read::{
    display_is_none_ignoring_animations, has_inclusive_ancestor_hidden_by_display_none,
};
use crate::css::style::document_style::{is_in_style_stabilization_epoch, style_stabilization_has_style_reactions};
use crate::css::style::pipeline::Record;
use crate::css::style::style_computer::{
    AnimationRefreshRequest, holds_style, publish_sampled_animation_overlays, record_published_style_to_recompute,
    record_transition_stabilization_baseline, refresh_animations_into_each, stop_publishing_animated_custom_properties,
};
use crate::css::style::style_invalidation::StyleInvalidation;
use crate::css::style_compute::AnimationWorkingSet;
use crate::dom::abstract_element::AbstractElement;
use crate::dom::cssom_view::forced_read;
use crate::dom::element_style::{refresh_computed_style, set_needs_layout_tree_rebuild};
use crate::dom::layout_invalidation::{LayoutTreeUpdateReason, LayoutUpdateReason, set_needs_layout_update};
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::rooted_nodes::{RootedNodes, with_rooted_nodes};
use crate::fast_hash::FastMap;
use crate::html::input_shadow_tree;
use crate::layout::node_style::{
    apply_animated_style_to_box, repaint_box_after_animated_style_change, schedule_accumulated_visual_context_update,
};
use crate::render_state::{BegunRead, DocumentHost};
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::svg::referrers::followed_shape_changed;
use crate::svg::svg_element;
use smallvec::SmallVec;
use std::sync::Arc;

const ELEMENT_REFERENCE_PSEUDO_ELEMENT_KINDS: std::ops::RangeInclusive<u8> =
    FIRST_ELEMENT_REFERENCE_PSEUDO_ELEMENT_KIND..=LAST_ELEMENT_REFERENCE_PSEUDO_ELEMENT_KIND;

struct ElementData {
    target: AbstractElement,
    style_before_update: Arc<Record>,
    target_style: AnimationWorkingSet,
    effects: SmallVec<[EffectHandle; 1]>,
    /// Whether the record the update samples over was computed by this style update, so that the base
    /// adjustments the sampled values feed into were made over the values the element holds now.
    base_is_current: bool,
}

impl ElementData {
    fn new(main_thread: &MainThread<'_>, target: AbstractElement) -> Option<Self> {
        let style = target.held_style(main_thread)?;
        Some(Self {
            target,
            target_style: AnimationWorkingSet::over(&style),
            style_before_update: style,
            effects: SmallVec::new(),
            base_is_current: false,
        })
    }

    fn is_republished(&self, main_thread: &MainThread<'_>) -> bool {
        !holds_style(main_thread, self.target, &self.style_before_update)
    }
}

/// This object lives for the duration of an animation update, and is used to store per-element data about animated CSS
/// properties.
pub(crate) struct AnimationUpdateContext<'a, 'nodes> {
    rooted_elements: &'a mut RootedNodes<'nodes>,
    elements: Vec<ElementData>,
    indices: FastMap<(NodeRef, Option<u8>), usize>,
}

impl AnimationUpdateContext<'_, '_> {
    pub(super) fn update(
        main_thread: &mut MayRunScript<'_>,
        steps: impl FnOnce(&mut MayRunScript<'_>, &mut AnimationUpdateContext<'_, '_>),
    ) {
        with_rooted_nodes(main_thread, |main_thread, rooted_elements| {
            let mut context = AnimationUpdateContext {
                rooted_elements,
                elements: Vec::new(),
                indices: FastMap::default(),
            };
            steps(main_thread, &mut context);

            // NB: Animation-only updates skip the usual computed property change steps. Updating an input's
            //     shadow tree can flush deferred styles and start another animation, so wait until sampling finishes.
            for data in &context.elements {
                let element = data.target.element;
                if data.target.pseudo_element.is_none() && element.class_id() == NodeClassId::HTMLInputElement {
                    let old_style = data.style_before_update.computed_values();
                    input_shadow_tree::animated_style_changed(main_thread, element, old_style);
                }
            }
        });
    }

    pub(super) fn publish(&mut self, main_thread: &mut MainThread<'_>) {
        publish(main_thread, &mut self.elements);
    }

    /// Has the update apply `effect` to the style of `target`, answering whether `target` has one.
    fn add_effect(&mut self, main_thread: &MainThread<'_>, target: AbstractElement, effect: &EffectHandle) -> bool {
        let key = (target.element, target.pseudo_element);
        let index = match self.indices.get(&key) {
            Some(&index) => index,
            None => {
                let Some(data) = ElementData::new(main_thread, target) else {
                    return false;
                };
                self.rooted_elements.push(target.element);
                self.elements.push(data);
                self.indices.insert(key, self.elements.len() - 1);
                self.elements.len() - 1
            }
        };
        self.elements[index].effects.push(effect.clone());
        true
    }
}

/// Samples just the animations of `target`, as the installation of a style does, without collecting dirty effects first.
pub(crate) fn sample_installed_style(main_thread: &mut MainThread<'_>, target: AbstractElement) {
    if let Some(mut data) = ElementData::new(main_thread, target) {
        data.base_is_current = true;
        publish(main_thread, std::slice::from_mut(&mut data));
    }
}

fn style_engine_host(document: &NodeRef) -> Option<&DocumentHost> {
    document.document_core().style_engine_host()
}

/// Answers whether there is a style to publish the effects over.
fn collect_effects(data: &mut ElementData) -> bool {
    let AbstractElement {
        element,
        pseudo_element,
    } = data.target;
    // Disconnected elements no longer have a style-engine row to publish refreshed
    // animation style into.
    let document = element.document();
    let Some((node, host)) = element.style_node_id().zip(style_engine_host(&document)) else {
        return false;
    };
    // NB: The engine assigns no record to a pseudo-element that is not rendered, so the style a read of it holds
    //     has no record for its animations to compose over, and it reads as it computes to without them.
    if pseudo_element.is_some_and(|kind| !ELEMENT_REFERENCE_PSEUDO_ELEMENT_KINDS.contains(&kind))
        && !assigns_pseudo_element_record(
            host,
            host.begun_read_of_script_call(forced_read()),
            node,
            data.target.pseudo_element_for_host(),
        )
    {
        return false;
    }
    let target_element = element.as_host_pointer();
    // Provisionally started transitions are not associated with the element yet, so they are
    // never among the collected effects, but their values are already part of the published
    // style. Collect them first, in composite order below every associated effect, or this
    // update would rebuild the style without them.
    // SAFETY: The document is live, and the borrow ends here.
    let mut effects: SmallVec<[EffectHandle; 1]> = unsafe { document_animations(document.as_host_pointer()) }
        .provisional_transitions
        .proposed_effects(TransitionTarget {
            element: target_element,
            pseudo_element,
        })
        .collect();
    if let Some(animations) = element.element_animations_pointer() {
        // SAFETY: The element is live, and nothing else holds a reference to its lists.
        let animations = unsafe { &mut *animations.as_ptr() };
        animations.sort_in_composite_order(&mut element_tree_order());
        effects.extend(
            animations
                .associated()
                .iter()
                .filter(|animation| animation.borrow().play_state() != AnimationPlayState::Idle)
                .filter_map(|animation| animation.borrow().effect().cloned())
                .filter(|effect| {
                    let effect = effect.borrow();
                    effect.target_element() == Some(target_element)
                        && effect.pseudo_element().map(|pseudo_element| pseudo_element.kind) == pseudo_element
                }),
        );
    }
    // A dirty effect may have just become irrelevant. Include it once so rebuilding the
    // animated overlay removes its terminal contribution.
    for dirty_effect in std::mem::take(&mut data.effects) {
        // NB: The effect of a removed animation no longer takes part in the style, even where script changes it.
        let was_removed = dirty_effect
            .borrow()
            .associated_animation()
            .is_some_and(|animation| animation.borrow().playback().replace_state == AnimationReplaceState::Removed);
        if !was_removed && !effects.iter().any(|effect| effect.ptr_eq(&dirty_effect)) {
            effects.push(dirty_effect);
        }
    }
    data.effects = effects;
    true
}

fn publish(main_thread: &mut MainThread<'_>, elements: &mut [ElementData]) {
    // Installing a style or detaching an effect publishes one element at a time.
    // Keep the first sample inline for these updates.
    let mut samples: SmallVec<[&mut ElementData; 1]> = elements
        .iter_mut()
        .filter_map(|data| collect_effects(data).then_some(data))
        .collect();
    for samples in samples.chunk_by_mut(|a, b| a.target.element.document() == b.target.element.document()) {
        publish_samples_of_document(main_thread, samples);
    }
}

/// The render owner samples every element of a document in one call, and publishes what it sampled in another,
/// before any of their styles is installed.
fn publish_samples_of_document(main_thread: &mut MainThread<'_>, samples: &mut [&mut ElementData]) {
    let document = samples[0].target.element.document();
    let host = style_engine_host(&document).expect("a document with style nodes has a style engine");
    let read = host.begun_read_of_script_call(forced_read());

    let mut requests = SmallVec::new();
    for sample in samples.iter_mut() {
        if sample.is_republished(main_thread) {
            continue;
        }
        // NB: An element left with no effects, as where its style just removed its last animation, has nothing to
        //     sample, and what it animated of its custom properties ends here.
        if sample.effects.is_empty() {
            stop_publishing_animated_custom_properties(main_thread, read, sample.target);
        } else {
            requests.push(AnimationRefreshRequest {
                target: sample.target,
                effects: &sample.effects,
                working_set: &mut sample.target_style,
            });
        }
    }
    // A timeline script observed ahead of its current time in this task is sampled at that time, as an update of the
    // effects needing it is, or the style installed here and the one that update sampled would keep disagreeing about
    // an effect that ended between the two times.
    // SAFETY: The document is live, and the reference ends here.
    let animations = std::ptr::from_mut(unsafe { document_animations(document.as_host_pointer()) });
    DocumentAnimations::at_observed_times(animations, false, || {
        refresh_animations_into_each(main_thread, host, read, document, requests);
    });

    let publications: SmallVec<[&ElementData; 1]> = samples
        .iter()
        .map(|sample| &**sample)
        .filter(|sample| {
            !sample.is_republished(main_thread)
                && animation_working_set_changes_installed_style(&sample.target_style, &sample.style_before_update)
        })
        .collect();
    let published = publish_sampled_animation_overlays(
        main_thread,
        host,
        read,
        document,
        publications.iter().map(|data| (data.target, &data.target_style)),
    );
    let in_stabilization_epoch = is_in_style_stabilization_epoch(document);
    for (data, publication) in publications.into_iter().zip(published) {
        // An earlier entry already republished this style with the current animation values.
        if data.is_republished(main_thread) {
            continue;
        }
        let requires_base_style_recomputation = publication.invalidation.requires_base_style_recomputation;
        if in_stabilization_epoch
            && data.target_style.animates()
            && (style_stabilization_has_style_reactions(document) || requires_base_style_recomputation)
        {
            let before_change_style = Some(data.style_before_update.clone());
            record_transition_stabilization_baseline(main_thread, data.target, before_change_style);
        }
        // Box-type, overflow, and text-alignment adjustments consume the unadjusted base values,
        // which an animation-only overlay update deliberately does not reconstruct. Publish an
        // exact feedback action so the ordinary reaction path re-cascades that base before the
        // frame becomes observable.
        let recompute_base_style = requires_base_style_recomputation && !data.base_is_current;
        install_publication(main_thread, read, data.target, publication, recompute_base_style);
    }
}

fn install_publication(
    main_thread: &mut MainThread<'_>,
    read: &BegunRead,
    target: AbstractElement,
    publication: AnimationOverlayPublication,
    recompute_base_style: bool,
) {
    let element = target.element;
    let invalidation = StyleInvalidation::unpack(publication.invalidation.invalidation);
    let style = publication
        .record
        .expect("the engine holds the record an element installed");
    refresh_computed_style(main_thread, read, target, style);
    if target.pseudo_element.is_none() && element.class_id().is_a(NodeClassId::SVGElement) {
        svg_element::note_paint_resource_description_may_have_changed(main_thread, element);
        // NB: Text that follows the element takes its geometry and its own transform.
        if element.class_id().is_a(NodeClassId::SVGGeometryElement)
            && (invalidation.needs_relayout() || invalidation.updates_visual_contexts())
        {
            followed_shape_changed(main_thread, element);
        }
    }
    if recompute_base_style {
        record_published_style_to_recompute(main_thread, element);
    }

    // NB: Publishing the composition had the style engine restyle the element's pseudo-elements and the
    //     children that compute from what the composition moved, in its next pass.

    apply_animated_style_to_box(main_thread, read, target, &publication.invalidation);

    if invalidation.needs_relayout() {
        set_needs_layout_update(main_thread, element, LayoutUpdateReason::KeyframeEffect);
    }
    if invalidation.needs_layout_tree_rebuild() {
        let rebuild_root = match target.pseudo_element {
            Some(_) => LayoutTreeRebuildRoot::PARENT,
            None => invalidation.layout_tree_rebuild_root(),
        };
        let reason = LayoutTreeUpdateReason::KeyframeEffect;
        set_needs_layout_tree_rebuild(main_thread, read, element, reason, rebuild_root);
    }
    if invalidation.updates_visual_contexts() {
        schedule_accumulated_visual_context_update(main_thread, read, target, invalidation.rebuilds_visual_contexts());
    }
    repaint_box_after_animated_style_change(main_thread, read, target, invalidation);
}

fn is_in_display_none_subtree_ignoring_animations(main_thread: &MainThread<'_>, target: AbstractElement) -> bool {
    if target.pseudo_element.is_some()
        && target
            .installed_style(main_thread)
            .is_none_or(display_is_none_ignoring_animations)
    {
        return true;
    }
    has_inclusive_ancestor_hidden_by_display_none(main_thread, target.element)
}

/// Has `context` update the animated style of the target of `effect`, answering whether it does: a target that is not
/// connected or not displayed keeps the style it has, if any.
pub(crate) fn update_computed_properties(
    main_thread: &MainThread<'_>,
    effect: &EffectHandle,
    context: &mut AnimationUpdateContext<'_, '_>,
) -> bool {
    let (target, animates_display) = {
        let effect = effect.borrow();
        let Some(element) = effect.target_element() else {
            return false;
        };
        let target = AbstractElement {
            // SAFETY: The effect keeps its target alive.
            element: unsafe { NodeRef::from_cell_unchecked(element.cast()) },
            pseudo_element: effect.pseudo_element().map(|pseudo_element| pseudo_element.kind),
        };
        let animates_display = effect.keyframes().is_some_and(|keyframes| {
            keyframes
                .target_properties()
                .binary_search(&property_id::DISPLAY)
                .is_ok()
        });
        (target, animates_display)
    };
    if !target.element.is_connected() {
        return false;
    }

    // An effect that animates `display` can be the very thing holding its `display: none` target visible, and
    // the update being skipped is the one that applies or removes that override, so it must always run.
    // NB: A descendant's retained style can still describe a display-none subtree while ancestor visibility
    //     reactions are propagating, so inspect the current target and ancestor styles before skipping its update.
    // NB: Only a pseudo-element can skip it. What an element animates reaches the SVG paint servers below it, which
    //     keep their style under display: none.
    if target.pseudo_element.is_some()
        && !animates_display
        && is_in_display_none_subtree_ignoring_animations(main_thread, target)
    {
        return false;
    }

    context.add_effect(main_thread, target, effect)
}

/// Recomputes the style of the target of `effect`, which no longer applies as it did.
pub(super) fn recompute_style(main_thread: &mut MayRunScript<'_>, effect: &EffectHandle) {
    AnimationUpdateContext::update(main_thread, |main_thread, context| {
        update_computed_properties(main_thread, effect, context);
        context.publish(main_thread);
    });
}
