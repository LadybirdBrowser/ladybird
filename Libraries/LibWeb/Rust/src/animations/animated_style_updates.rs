/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2021-2025, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2021-2026, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2024, Matthew Olsson <mattco@serenityos.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2025, Simon Farre <simon.farre.cx@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! When a document samples the effects of its animations into style, and which of them it may leave for a later read.

use super::animation_effect::AnimationUpdateContext;
use super::document_animations::{CssAnimationsBegin, DocumentAnimations};
use super::effect::EffectHandle;
use super::effect_target::is_in_hidden_navigable;
use super::rendering_update::{request_observation_samples, sample_effects};
use super::throttling::can_skip_per_frame_style_update;
use super::timeline_source::row_of;
use crate::css::css_pixels::CssPixelSize;
use crate::dom::bindings::may_run_script_and_node;
use crate::dom::document::{layout_is_up_to_date, request_rendering_update};
use crate::dom::entry_node::EntryNode;
use crate::dom::hooks::main_thread_task_generation;
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::layout::host_reads::read_arena;
use crate::layout::node_data::NodeSlotId;
use crate::painting::ffi::committed_transform_reference_box_size;
use crate::render_state::{BegunRead, DocumentHost};
use crate::stage::MayRunScript;
use crate::stage::{MainThread, OnMainThread};
use std::cell::Cell;
use std::rc::Rc;

/// What a document knows of its animated style updates.
#[derive(Default)]
pub(crate) struct AnimatedStyleUpdates {
    needed: Cell<bool>,
    running: Cell<bool>,
    /// Whether an effect that can skip its per-frame style update may be left unsampled.
    pub(super) has_throttled: Cell<bool>,
    /// Whether to look for effects that can skip their per-frame style update before the next read.
    needs_throttled_check: Cell<bool>,
    /// Whether the next update samples the throttled effects too.
    forces_throttled: Cell<bool>,
    /// The task that last forced the throttled effects to be sampled.
    last_forced_task_generation: Cell<Option<u64>>,
}

pub(crate) fn animations_of(document: NodeRef) -> *mut DocumentAnimations {
    document.document_core().animations().get().as_ptr()
}

/// Reads flags of the updates in place, for the checks that each read of layout makes.
fn read_updates<T>(document: NodeRef, read: impl FnOnce(&Rc<AnimatedStyleUpdates>) -> T) -> T {
    // SAFETY: The document is live, and the borrow ends here, as `read` only reads flags or counts a reference.
    read(unsafe { &(*animations_of(document)).style_updates })
}

fn updates_of(document: NodeRef) -> Rc<AnimatedStyleUpdates> {
    read_updates(document, Rc::clone)
}

pub(crate) fn needs_animated_style_update(document: NodeRef) -> bool {
    read_updates(document, |updates| updates.needed.get())
}

#[unsafe(no_mangle)]
pub extern "C" fn animations_document_needs_animated_style_update(document: EntryNode<'_>) -> bool {
    let (_, document) = document.enter();
    needs_animated_style_update(document)
}

/// Has the next animated style update of `document` sample `effect`, whose target is in it.
pub(super) fn set_needs_animated_style_update(document: NodeRef, effect: &EffectHandle) {
    // SAFETY: The document is live, and the borrow ends here.
    unsafe { &mut *animations_of(document) }
        .needing_animated_style_update()
        .insert(effect);
    if updates_of(document).needed.replace(true) {
        return;
    }
    if !is_in_hidden_navigable(document) {
        request_rendering_update(document);
    }
}

pub(crate) fn clear_needs_animated_style_update(document: NodeRef) {
    updates_of(document).needed.set(false);
    // SAFETY: The document is live, and the borrow ends here.
    unsafe { &mut *animations_of(document) }.forget_effects_needing_animated_style_update();
}

/// Notes that a sample of `effects`, which all have the same target, resolved percentages of transforms against a
/// reference box of the size `reference_box`, or had no box to resolve them against.
pub(crate) fn note_transform_percentages_resolved_against(
    document: NodeRef,
    effects: &[EffectHandle],
    reference_box: Option<CssPixelSize>,
) {
    // SAFETY: The document is live, and the borrow ends with this function.
    let resolving = unsafe { &mut *animations_of(document) }.resolving_transform_percentages();
    for effect in effects {
        effect.borrow_mut().transform_percentages_resolved_against = reference_box;
        resolving.insert(effect);
    }
}

/// Notes that a sample of `effects` resolved no percentages of transforms, so no layout has them sampled again.
pub(crate) fn note_no_transform_percentages_resolved(document: NodeRef, effects: &[EffectHandle]) {
    // SAFETY: The document is live, and the borrow ends with this function.
    let resolving = unsafe { &mut *animations_of(document) }.resolving_transform_percentages();
    if resolving.is_empty() {
        return;
    }
    for effect in effects {
        resolving.remove(effect);
    }
}

/// Whether a layout of `document` can have it sample animations again.
pub(crate) fn has_animations_resolving_transform_percentages(document: NodeRef) -> bool {
    // SAFETY: The document is live, and the borrow ends here.
    !unsafe { &mut *animations_of(document) }
        .resolving_transform_percentages()
        .is_empty()
}

/// Has the next animated style update of `document` sample the effects again that resolved percentages of transforms
/// against a box to which the layout just committed gave another size. Answers whether there are any.
pub(crate) fn resample_transforms_of_resized_boxes(
    main_thread: &MainThread<'_>,
    document: NodeRef,
    host: &DocumentHost,
    read: &BegunRead,
) -> bool {
    let mut effects = Vec::new();
    // SAFETY: The document is live, and the borrow ends here.
    unsafe { &mut *animations_of(document) }
        .resolving_transform_percentages()
        .take_each(|effect| effects.push(effect.clone()));
    if effects.is_empty() {
        return false;
    }
    let box_of_target = |effect: &EffectHandle| {
        let effect = effect.borrow();
        // SAFETY: The effect keeps its target alive.
        let element = unsafe { NodeRef::from_cell_unchecked(effect.target_element()?.cast()) };
        if element.document() != document {
            return None;
        }
        let pseudo_element = effect.pseudo_element().map(|pseudo_element| pseudo_element.kind);
        row_of(main_thread, host, element, pseudo_element)
    };
    let boxes: Vec<NodeSlotId> = effects
        .iter()
        .map(|effect| box_of_target(effect).unwrap_or(NodeSlotId::INVALID))
        .collect();
    let reference_boxes = read_arena(host, read, boxes, |arena, boxes| {
        let rows = arena.paintable_rows();
        boxes
            .into_iter()
            .map(|slot| committed_transform_reference_box_size(&rows, slot))
            .collect::<Vec<_>>()
    });
    let mut any_resized = false;
    for (effect, reference_box) in effects.iter().zip(reference_boxes) {
        if effect.borrow().transform_percentages_resolved_against == reference_box {
            // SAFETY: The document is live, and the borrow ends here.
            unsafe { &mut *animations_of(document) }
                .resolving_transform_percentages()
                .insert(effect);
        } else {
            set_needs_animated_style_update(document, effect);
            any_resized = true;
        }
    }
    any_resized
}

pub(crate) fn sample_effects_needing_style_update(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    let updates = updates_of(document);
    if !updates.needed.get() {
        return;
    }
    begin_update(document);
    updates.needed.set(false);

    AnimationUpdateContext::update(main_thread, |main_thread, context| {
        let has_throttled = sample_effects(
            main_thread,
            document,
            updates.forces_throttled.get(),
            updates.has_throttled.get(),
            context,
        );
        let forced_throttled = updates.forces_throttled.replace(false);
        if let Some(has_throttled) = has_throttled {
            updates.has_throttled.set(has_throttled);
            if forced_throttled {
                updates
                    .last_forced_task_generation
                    .set(Some(main_thread_task_generation(main_thread)));
            }
        }
        finish_update(document);
    });
}

fn begin_update(document: NodeRef) {
    let was_running = updates_of(document).running.replace(true);
    assert!(!was_running, "animated style updates do not nest");
}

fn finish_update(document: NodeRef) {
    let was_running = updates_of(document).running.replace(false);
    assert!(was_running, "the animated style update runs until it finishes");
    // SAFETY: The document is live.
    unsafe { DocumentAnimations::request_samples_asked_for_during_update(animations_of(document)) };
}

fn has_throttled_animations(document: NodeRef) -> bool {
    read_updates(document, |updates| updates.has_throttled.get())
}

fn note_animations_that_can_skip_per_frame_style_updates(document: NodeRef) {
    let is_check_due = read_updates(document, |updates| {
        updates.needs_throttled_check.get() && !updates.has_throttled.get()
    });
    if !is_check_due || !layout_is_up_to_date(document) {
        return;
    }
    let updates = updates_of(document);
    updates.needs_throttled_check.set(false);
    // SAFETY: The document is live, and the borrow ends here.
    let associated = unsafe { &mut *animations_of(document) }.associated_animations();
    let any_can_skip = associated.iter().any(|animation| {
        let effect = animation.borrow().effect().cloned();
        effect.is_some_and(|effect| can_skip_per_frame_style_update(&effect))
    });
    if any_can_skip {
        updates.has_throttled.set(true);
    }
}

/// Has the next animated style update of `document` sample its throttled effects, once per task.
pub(crate) fn flush_throttled_animation_style_update(main_thread: &mut MainThread<'_>, document: NodeRef) {
    note_animations_that_can_skip_per_frame_style_updates(document);
    if !has_throttled_animations(document) {
        return;
    }
    let updates = updates_of(document);
    if !updates.needed.get()
        && updates.last_forced_task_generation.get() == Some(main_thread_task_generation(main_thread))
    {
        return;
    }
    updates.has_throttled.set(false);
    updates.forces_throttled.set(true);
    updates.needed.set(true);
}

/// Has the next animated style update sample the throttled effects that a read of the style or layout of `node` sees.
pub(crate) fn flush_throttled_animation_style_update_for_node(main_thread: &mut MainThread<'_>, node: NodeRef) {
    let document = node.document();
    // Only an animation that can skip a per-frame style update has anything for this read to catch
    // up on. Sampling and painting record whether any can, as do reads after a visibility or layout
    // tree change, and the document-wide flush above already trusts that record, so walking every
    // associated animation to find none is wasted on every synchronous geometry read of a page that
    // animates.
    note_animations_that_can_skip_per_frame_style_updates(document);
    if !has_throttled_animations(document) {
        return;
    }

    let updates = updates_of(document);
    let task_generation = main_thread_task_generation(main_thread);
    let flush_animations_targeting = |target: NodeRef| {
        if let Some(animations) = target.element_animations() {
            request_observation_samples(animations, document, updates.running.get(), task_generation);
        }
    };

    // An animation changes what this read sees only if its target is the node itself, one of its
    // shadow-including ancestors, or one of its shadow-including descendants. An element's own
    // animation list answers the first two directions along the ancestor chain, and the count of
    // animations in a subtree prunes the third to the branches that hold one. A page with hundreds
    // of throttled animations therefore costs a read that is far away from all of them one walk to
    // the root, instead of two ancestor tests against every animation in the document.
    for ancestor in core::iter::successors(Some(node), |node| node.parent_or_shadow_host()) {
        flush_animations_targeting(ancestor);
    }
    for_each_descendant_in_animated_branches(node, &flush_animations_targeting);
}

fn for_each_descendant_in_animated_branches(node: NodeRef, callback: &impl Fn(NodeRef)) {
    if node.associated_animation_count_in_subtree().get() == 0 {
        return;
    }
    for child in node.shadow_root().into_iter().chain(node.children()) {
        if child.associated_animation_count_in_subtree().get() == 0 {
            continue;
        }
        callback(child);
        for_each_descendant_in_animated_branches(child, callback);
    }
}

pub(super) fn note_throttled_animation_style_update(document: NodeRef) {
    updates_of(document).has_throttled.set(true);
}

pub(crate) fn note_layout_tree_build(document: NodeRef) {
    updates_of(document).needs_throttled_check.set(true);
}

pub(crate) fn throttled_animation_visibility_changed(main_thread: &mut MainThread<'_>, document: NodeRef) {
    let updates = updates_of(document);
    if !updates.has_throttled.get() {
        updates.needs_throttled_check.set(true);
        return;
    }
    flush_throttled_animation_style_update(main_thread, document);
    request_rendering_update(document);
}

/// What a document had pending beside the transaction of a style update that flew, which waits for the next style update
/// while the transaction drains.
pub(crate) struct AnimatedStyleBesideFlownUpdate {
    needed: bool,
    forces_throttled: bool,
    css_animations_begin: CssAnimationsBegin,
}

pub(crate) fn begin_flown_style_drain(document: NodeRef) -> AnimatedStyleBesideFlownUpdate {
    let updates = updates_of(document);
    // SAFETY: The document is live, and the borrow ends with this function.
    let animations = unsafe { &mut *animations_of(document) };
    animations.set_aside_effects_needing_animated_style_update(false);
    AnimatedStyleBesideFlownUpdate {
        needed: updates.needed.replace(false),
        forces_throttled: updates.forces_throttled.replace(false),
        css_animations_begin: std::mem::take(&mut animations.css_animations_begin),
    }
}

pub(crate) fn end_flown_style_drain(document: NodeRef, beside: AnimatedStyleBesideFlownUpdate) {
    let updates = updates_of(document);
    // SAFETY: The document is live, and the borrow ends with this function.
    let animations = unsafe { &mut *animations_of(document) };
    animations.css_animations_begin = beside.css_animations_begin;
    animations.set_aside_effects_needing_animated_style_update(true);
    updates.needed.set(updates.needed.get() | beside.needed);
    updates
        .forces_throttled
        .set(updates.forces_throttled.get() | beside.forces_throttled);
}

pub fn request_reentrant_animation_style_flush_for_testing(cx: impl OnMainThread, node: &NodeCell) {
    let (mut main_thread, node) = may_run_script_and_node(cx, node);
    let document = node.document();
    begin_update(document);
    flush_throttled_animation_style_update_for_node(&mut main_thread, node);
    finish_update(document);
}

pub fn run_empty_animation_style_update_for_testing(cx: impl OnMainThread, document: &NodeCell) -> bool {
    let (mut main_thread, document) = may_run_script_and_node(cx, document);
    clear_needs_animated_style_update(document);
    updates_of(document).needed.set(true);
    sample_effects_needing_style_update(&mut main_thread, document);
    has_throttled_animations(document)
}
