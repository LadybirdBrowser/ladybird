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

use super::document_animations::{CssAnimationsBegin, DocumentAnimations};
use super::effect::EffectHandle;
use super::rendering_update::{request_observation_samples, sample_effects};
use super::throttling::can_skip_per_frame_style_update;
use super::timeline_host::document_animations;
use crate::dom::document::layout_is_up_to_date;
use crate::dom::entry_node::EntryNode;
use crate::dom::hooks::main_thread_task_generation;
use crate::dom::node_ref::NodeRef;
use crate::stage::MainThread;
use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::NonNull;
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

unsafe extern "C" {
    fn web_animation_document_is_in_hidden_navigable(document: NonNull<c_void>) -> bool;
    fn web_animation_request_rendering_update(document: NonNull<c_void>);
}

pub(crate) fn animations_of(document: NodeRef) -> *mut DocumentAnimations {
    // SAFETY: The document is live, and the reference ends here.
    std::ptr::from_mut(unsafe { document_animations(document.as_host_pointer()) })
}

fn updates_of(document: NodeRef) -> Rc<AnimatedStyleUpdates> {
    // SAFETY: The document is live, and the borrow ends here.
    unsafe { &*animations_of(document) }.style_updates.clone()
}

pub(super) fn request_rendering_update(document: NodeRef) {
    // SAFETY: The document is live.
    unsafe { web_animation_request_rendering_update(document.as_host_pointer()) };
}

pub(crate) fn needs_animated_style_update(document: NodeRef) -> bool {
    updates_of(document).needed.get()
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
    // SAFETY: The document is live.
    if unsafe { web_animation_document_is_in_hidden_navigable(document.as_host_pointer()) } {
        return;
    }
    request_rendering_update(document);
}

pub(crate) fn clear_needs_animated_style_update(document: NodeRef) {
    updates_of(document).needed.set(false);
    // SAFETY: The document is live, and the borrow ends here.
    unsafe { &mut *animations_of(document) }.forget_effects_needing_animated_style_update();
}

pub(crate) fn sample_effects_needing_style_update(main_thread: &mut MainThread<'_>, document: NodeRef) {
    let updates = updates_of(document);
    if !updates.needed.get() {
        return;
    }
    begin_update(document);
    updates.needed.set(false);

    let has_throttled = sample_effects(
        main_thread,
        document,
        updates.forces_throttled.get(),
        updates.has_throttled.get(),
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
}

#[unsafe(no_mangle)]
pub extern "C" fn animations_document_sample_effects_needing_style_update(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter();
    sample_effects_needing_style_update(&mut main_thread, document);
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

fn note_animations_that_can_skip_per_frame_style_updates(document: NodeRef) {
    let updates = updates_of(document);
    if !updates.needs_throttled_check.get() || updates.has_throttled.get() || !layout_is_up_to_date(document) {
        return;
    }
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
    let updates = updates_of(document);
    if !updates.has_throttled.get() {
        return;
    }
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
    let updates = updates_of(document);
    if !updates.has_throttled.get() {
        return;
    }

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

#[unsafe(no_mangle)]
pub extern "C" fn animations_flush_throttled_animation_style_update_for_node(node: EntryNode<'_>) {
    let (mut main_thread, node) = node.enter();
    flush_throttled_animation_style_update_for_node(&mut main_thread, node);
}

#[unsafe(no_mangle)]
pub extern "C" fn animations_document_note_throttled_animation_style_update(document: EntryNode<'_>) {
    let (_, document) = document.enter();
    updates_of(document).has_throttled.set(true);
}

#[unsafe(no_mangle)]
pub extern "C" fn animations_document_note_layout_tree_build(document: EntryNode<'_>) {
    let (_, document) = document.enter();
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
#[repr(C)]
pub struct FfiAnimatedStyleBesideFlownUpdate {
    pub needed: bool,
    pub forces_throttled: bool,
    pub css_animations_begin: CssAnimationsBegin,
}

#[unsafe(no_mangle)]
pub extern "C" fn animations_document_begin_flown_style_drain(
    document: EntryNode<'_>,
) -> FfiAnimatedStyleBesideFlownUpdate {
    let (_, document) = document.enter();
    let updates = updates_of(document);
    // SAFETY: The document is live, and the borrow ends with this function.
    let animations = unsafe { &mut *animations_of(document) };
    animations.set_aside_effects_needing_animated_style_update(false);
    FfiAnimatedStyleBesideFlownUpdate {
        needed: updates.needed.replace(false),
        forces_throttled: updates.forces_throttled.replace(false),
        css_animations_begin: std::mem::take(&mut animations.css_animations_begin),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn animations_document_end_flown_style_drain(
    document: EntryNode<'_>,
    beside: FfiAnimatedStyleBesideFlownUpdate,
) {
    let (_, document) = document.enter();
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

#[unsafe(no_mangle)]
pub extern "C" fn animations_request_reentrant_animation_style_flush_for_testing(node: EntryNode<'_>) {
    let (mut main_thread, node) = node.enter();
    let document = node.document();
    begin_update(document);
    flush_throttled_animation_style_update_for_node(&mut main_thread, node);
    finish_update(document);
}

#[unsafe(no_mangle)]
pub extern "C" fn animations_document_run_empty_animation_style_update_for_testing(document: EntryNode<'_>) -> bool {
    let (mut main_thread, document) = document.enter();
    clear_needs_animated_style_update(document);
    updates_of(document).needed.set(true);
    sample_effects_needing_style_update(&mut main_thread, document);
    updates_of(document).has_throttled.get()
}

#[cfg(test)]
mod ffi_test_stubs {
    use super::*;

    #[unsafe(no_mangle)]
    extern "C" fn web_animation_document_is_in_hidden_navigable(_document: NonNull<c_void>) -> bool {
        unreachable!("the tests update no animated style")
    }

    #[unsafe(no_mangle)]
    extern "C" fn web_animation_request_rendering_update(_document: NonNull<c_void>) {
        unreachable!("the tests update no animated style")
    }
}
