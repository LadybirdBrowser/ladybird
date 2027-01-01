/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a document knows of the animations associated with it.

use core::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::rc::Rc;

use libgc_api::{Trace, Visitor};

use super::animated_style_updates::AnimatedStyleUpdates;
use super::animation::{AnimationCell, AnimationHandle, AnimationKind, WaitsForUpdate, WeakAnimationSet};
use super::compositor_timers::CompositorAnimationTimers;
use super::compositor_update::{ForcedCompositorFrames, request_observation_sample, set_needs_animated_style_update};
use super::effect::{AnimationEffectCell, EffectFlag, EffectHandle, WeakEffectSet};
use super::named_timelines::NamedTimelines;
use super::pending_animation_events::PendingAnimationEvents;
use super::provisional_transitions::ProvisionalTransitions;
use super::throttling::is_held_in_skipped_contents;
use super::timeline::TimelineHandle;

/// The field of a document's core that owns what the document knows of animations.
#[repr(transparent)]
pub struct DocumentAnimationsField(Cell<*mut c_void>);

impl DocumentAnimationsField {
    pub(crate) fn new() -> Self {
        Self(Cell::new(Box::into_raw(Box::<DocumentAnimations>::default()).cast()))
    }

    #[inline(always)]
    pub(crate) fn get(&self) -> NonNull<DocumentAnimations> {
        NonNull::new(self.0.get().cast()).expect("a document has its animations until it is destroyed")
    }

    /// Frees what the document knows of animations, as it is destroyed.
    ///
    /// # Safety
    ///
    /// Nothing may read what the document knows of animations after this.
    pub(crate) unsafe fn release(&self) {
        let animations = self.get();
        self.0.set(std::ptr::null_mut());
        // SAFETY: new() made the box, which nothing reads anymore.
        drop(unsafe { Box::from_raw(animations.as_ptr()) });
    }
}

// SAFETY: Visits live cells, on the thread that owns the heap of the document, which alone traces documents. The
//         allocators of documents have no write barriers, so every collection traces them.
unsafe impl Trace for DocumentAnimationsField {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        // SAFETY: Nothing changes what the document knows of animations while the collector traces it.
        let animations = unsafe { self.get().as_ref() };
        // SAFETY: The records name live cells.
        let mut visit = |cell| unsafe { visitor.visit_foreign_cell(cell) };
        animations.pending_events.for_each_host_cell(&mut visit);
        // NB: The document keeps alive the elements and transitions its provisional transition actions decide over.
        animations.provisional_transitions.for_each_host_cell(&mut visit);
        // NB: The document keeps the timelines associated with it alive, and the objects script sees of them.
        for timeline in &animations.timelines {
            timeline.for_each_holder_cell(&mut visit);
        }
        if let Some(named_timelines) = &animations.named_timelines {
            named_timelines.borrow().for_each_element(&mut visit);
        }
    }
}

/// The animations a document knows of, none of which it keeps alive, and the timelines associated with it, which it
/// does.
#[derive(Default)]
pub struct DocumentAnimations {
    /// The animations associated with the elements of the document, those of its shadow trees included.
    associated: WeakAnimationSet,
    /// The animations associated with the document while style and layout feedback is provisional, whose events
    /// stay provisional with them until the outermost style stabilization epoch commits.
    created_in_stabilization_epoch: WeakAnimationSet,
    /// The CSS animations of the elements of the document that follow a named timeline, which look it up again as
    /// the timelines the document declares change.
    following_named_timelines: WeakAnimationSet,
    /// The animations that a rendering update left as they are, since they are in skipped contents.
    pub(crate) held_in_skipped_contents: WeakAnimationSet,
    pub(super) style_updates: Rc<AnimatedStyleUpdates>,
    pub(super) compositor_timers: Rc<CompositorAnimationTimers>,
    pub(crate) last_frame_timestamp: Option<f64>,
    /// The effects whose animated style the next animated style update samples.
    needing_animated_style_update: WeakEffectSet,
    /// The effects asked for an observation sample while an animated style update ran, which they are asked for as it
    /// finishes.
    needing_animated_style_update_after_current_update: WeakEffectSet,
    /// The effects dirtied beside the transaction of a style update that flew, which the next style update samples.
    needing_animated_style_update_beside_flown_style_update: WeakEffectSet,
    /// The effects whose last sample resolved percentages of transforms, which a layout that gives the box of their
    /// target another size has sampled again.
    resolving_transform_percentages: WeakEffectSet,
    /// https://www.w3.org/TR/web-animations-1/#pending-animation-event-queue
    pub(crate) pending_events: PendingAnimationEvents,
    /// https://www.w3.org/TR/web-animations-1/#timeline-associated-with-a-document
    /// In the order they were associated with the document.
    pub(crate) timelines: Vec<TimelineHandle>,
    /// https://www.w3.org/TR/web-animations-1/#document-default-document-timeline
    pub(crate) default_timeline: Option<TimelineHandle>,
    /// The transition actions the outermost style stabilization epoch decided, which it commits as it ends.
    pub(crate) provisional_transitions: ProvisionalTransitions,
    /// The visual context nodes the last update of the document's compositor animations kept forced on its boxes.
    pub(crate) forced_compositor_frames: ForcedCompositorFrames,
    pub(crate) force_visual_context_tree_rebuild_on_next_update_for_testing: bool,
    /// Whether the document is in its outermost style stabilization epoch, whose events are provisional.
    pub(crate) in_style_stabilization_epoch: bool,
    /// The timelines the elements of the document declare by name, once an animation looked one up.
    pub(crate) named_timelines: Option<Rc<RefCell<NamedTimelines>>>,
    /// The rendering update that a CSS animation begins with which is associated with the document now.
    pub(crate) css_animations_begin: CssAnimationsBegin,
    /// The CSS animations that began beside a rendering update in flight, and wait for the next one.
    pub(crate) waiting_for_next_update: WeakAnimationSet,
    /// Whether a style read may shorten the wait of any of them, as it has not since the last one began to wait.
    pub(crate) style_read_shortens_waits: bool,
}

/// The rendering update that a CSS animation which a style update of the document creates now begins with.
#[expect(dead_code, reason = "C++ constructs the variants")]
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CssAnimationsBegin {
    /// The one that runs, or else the next one.
    #[default]
    WithTheUpdate,
    /// The next one, whose update of the timelines finds the animation: script beside an update in flight had its style
    /// updated.
    AfterTheUpdateInFlight,
    /// The next one, whose style update would have created the animation, had the update in flight not taken in what was
    /// written beside it.
    InTheNextUpdate,
}

/// One of the sets of animations a document knows of.
#[derive(Clone, Copy)]
pub enum DocumentAnimationSetKind {
    /// The animations associated with the elements of the document.
    Associated,
    /// The CSS animations of the elements of the document that follow a named timeline.
    FollowingNamedTimelines,
}

impl DocumentAnimations {
    /// Begins the outermost style stabilization epoch, during which the document has created no animations and queued
    /// no events yet.
    pub(crate) fn begin_style_stabilization_epoch(&mut self) {
        assert!(
            !self.pending_events.has_provisional_events(),
            "no events are provisional outside a style stabilization epoch"
        );
        self.created_in_stabilization_epoch.prune();
        assert!(
            self.created_in_stabilization_epoch.entry_count() == 0,
            "no animations are created in a style stabilization epoch before it begins"
        );
        assert!(
            self.provisional_transitions.is_empty(),
            "no transition actions are provisional outside a style stabilization epoch"
        );
        self.in_style_stabilization_epoch = true;
    }

    /// Commits the events queued during the outermost style stabilization epoch to the pending animation event queue,
    /// as the epoch commits, and forgets which animations it created, answering how many events it committed.
    pub(crate) fn commit_provisional_events(&mut self) -> usize {
        self.in_style_stabilization_epoch = false;
        let created_in_epoch = &self.created_in_stabilization_epoch;
        // An animation created and canceled inside this epoch was never part of an externally committed style. Its
        // cancellation is provisional too, so no observer may receive it.
        let committed = self.pending_events.commit_provisional_events(|animation| {
            created_in_epoch.contains(animation)
                && animation.borrow().play_state() == super::timing::AnimationPlayState::Idle
        });
        self.created_in_stabilization_epoch.clear();
        committed
    }

    /// Associates `animation` with the document, as one created during its style stabilization epoch where
    /// `in_style_stabilization_epoch`.
    pub(crate) fn associate(&mut self, animation: &AnimationHandle, in_style_stabilization_epoch: bool) {
        self.associated.insert(animation);
        if self.css_animations_begin != CssAnimationsBegin::WithTheUpdate
            && matches!(animation.borrow().kind(), AnimationKind::CssAnimation(_))
        {
            animation.borrow_mut().waits_for_update = match self.css_animations_begin {
                CssAnimationsBegin::InTheNextUpdate => WaitsForUpdate::EndOfNext,
                _ => WaitsForUpdate::EndOfThis,
            };
            self.waiting_for_next_update.insert(animation);
            self.style_read_shortens_waits = true;
        }
        if in_style_stabilization_epoch {
            self.created_in_stabilization_epoch.insert(animation);
        }
    }

    /// Has the CSS animations that wait for the end of the next rendering update wait only for the end of the one in
    /// flight, if any, as a style read between the two updates would have created them.
    pub(crate) fn note_style_read(&mut self) {
        if !std::mem::take(&mut self.style_read_shortens_waits) {
            return;
        }
        for animation in self.waiting_for_next_update.iter() {
            let waits_for_update = match animation.borrow().waits_for_update {
                WaitsForUpdate::EndOfNext => WaitsForUpdate::EndOfThis,
                WaitsForUpdate::EndOfNextOnly => WaitsForUpdate::No,
                waits_for_update => waits_for_update,
            };
            animation.borrow_mut().waits_for_update = waits_for_update;
        }
    }

    /// Has the CSS animations that wait for the end of a rendering update of the document know that one ends.
    pub(crate) fn note_end_of_rendering_update(&mut self) {
        self.css_animations_begin = CssAnimationsBegin::WithTheUpdate;
        if self.waiting_for_next_update.entry_count() == 0 {
            return;
        }
        for animation in std::mem::take(&mut self.waiting_for_next_update).alive() {
            let waits_for_update = match animation.borrow().waits_for_update {
                WaitsForUpdate::EndOfNext => WaitsForUpdate::EndOfNextOnly,
                _ => WaitsForUpdate::No,
            };
            animation.borrow_mut().waits_for_update = waits_for_update;
            if waits_for_update != WaitsForUpdate::No {
                self.waiting_for_next_update.insert(&animation);
                self.style_read_shortens_waits = true;
            }
        }
    }

    /// Disassociates `animation` from the document, whose associated effect `effect` was, which no animated style
    /// update of the document samples anymore.
    pub(crate) fn disassociate(&mut self, animation: &AnimationCell, effect: Option<&AnimationEffectCell>) {
        if let Some(effect) = effect {
            self.needing_animated_style_update.remove(effect);
            self.needing_animated_style_update_after_current_update.remove(effect);
            self.needing_animated_style_update_beside_flown_style_update
                .remove(effect);
            self.resolving_transform_percentages.remove(effect);
        }
        self.associated.remove(animation);
        self.held_in_skipped_contents.remove(animation);
    }

    /// Has the animations of contents that are no longer skipped run again from the next rendering update on, which this
    /// asks for.
    ///
    /// # Safety
    /// `this` must be what a live document knows of animations, which asking for a sample reaches.
    pub(crate) unsafe fn resume_animations_in_shown_contents(this: *mut Self) {
        // SAFETY: Guaranteed by the caller, and the borrow ends here.
        let held = unsafe { &mut *this }.held_in_skipped_contents.alive();
        for animation in &held {
            if is_held_in_skipped_contents(animation) {
                continue;
            }
            // SAFETY: As above.
            unsafe { &mut *this }.held_in_skipped_contents.remove(animation);
            let effect = animation.borrow().effect().cloned();
            if let Some(effect) = effect {
                // NB: The next rendering update sends the events the animation owes, whatever listener is added before.
                effect
                    .borrow_mut()
                    .set_flag(EffectFlag::PerFrameAnimationTickWasSkipped, false);
                set_needs_animated_style_update(&effect);
            }
        }
    }

    /// The animations associated with the elements of the document that are alive.
    pub(crate) fn associated_animations(&mut self) -> Vec<AnimationHandle> {
        self.associated.alive()
    }

    /// Whether `animation` is associated with an element of the document.
    pub(crate) fn is_associated(&self, animation: &AnimationCell) -> bool {
        self.associated.contains(animation)
    }

    /// The effects whose animated style the next animated style update samples.
    pub(crate) fn needing_animated_style_update(&mut self) -> &mut WeakEffectSet {
        &mut self.needing_animated_style_update
    }

    /// The effects asked for an observation sample while an animated style update ran.
    pub(crate) fn needing_animated_style_update_after_current_update(&mut self) -> &mut WeakEffectSet {
        &mut self.needing_animated_style_update_after_current_update
    }

    /// The effects whose last sample resolved percentages of transforms.
    pub(super) fn resolving_transform_percentages(&mut self) -> &mut WeakEffectSet {
        &mut self.resolving_transform_percentages
    }

    pub(super) fn forget_effects_needing_animated_style_update(&mut self) {
        self.needing_animated_style_update.take_each(|_| {});
        self.needing_animated_style_update_after_current_update
            .take_each(|_| {});
    }

    /// Asks for an observation sample of each effect that asked for one while the animated style update that finishes
    /// ran.
    ///
    /// # Safety
    /// `this` must be what a live document knows of animations, which asking for a sample reaches.
    pub(super) unsafe fn request_samples_asked_for_during_update(this: *mut Self) {
        let mut effects = Vec::new();
        // SAFETY: Guaranteed by the caller, and the borrow ends here.
        unsafe { &mut *this }
            .needing_animated_style_update_after_current_update
            .take_each(|effect| effects.push(effect.clone()));
        for effect in &effects {
            request_observation_sample(effect);
        }
    }

    /// Sets aside the effects the next animated style update samples while the transaction of a style update that
    /// flew drains, or restores those set aside, where `restore`.
    pub(crate) fn set_aside_effects_needing_animated_style_update(&mut self, restore: bool) {
        let (from, to) = if restore {
            (
                &mut self.needing_animated_style_update_beside_flown_style_update,
                &mut self.needing_animated_style_update,
            )
        } else {
            (
                &mut self.needing_animated_style_update,
                &mut self.needing_animated_style_update_beside_flown_style_update,
            )
        };
        from.take_each(|effect: &EffectHandle| {
            to.insert(effect);
        });
    }

    pub(crate) fn set_mut(&mut self, kind: DocumentAnimationSetKind) -> &mut WeakAnimationSet {
        match kind {
            DocumentAnimationSetKind::Associated => &mut self.associated,
            DocumentAnimationSetKind::FollowingNamedTimelines => &mut self.following_named_timelines,
        }
    }
}
