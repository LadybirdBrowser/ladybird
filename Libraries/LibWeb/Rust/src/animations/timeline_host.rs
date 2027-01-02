/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The timelines associated with a document: what the document keeps of them, what moves them, and what they ask of
//! the document and its layout.

use super::animated_style_updates::animations_of;
use super::document_animations::DocumentAnimations;
use super::effect::EffectFlag;
use super::ffi::{run_procedure, update_named_timelines};
use super::host_effects::AnimationRoots;
use super::procedures::update_leaves_animation_as_it_is;
use super::rendering_trace::note_rendering_trace_event;
use super::throttling::{can_skip_per_frame_animation_tick, is_held_in_skipped_contents};
use super::timeline::{ScrollTimelineSource, TimelineCell, TimelineHandle, TimelineKind, TimelineUpdate};
use super::timeline_source::{FoundBoxes, find_scroll_timeline_boxes, source_for_observation};
use super::timing::TimeValueType;
use super::timing::TimelineSample;
use super::timing::{TimeValue, is_at_timeline_boundary};
use crate::css::style::document_style::timeline_declarations_generation;
use crate::dom::cssom_view::forced_read;
use crate::dom::document::{
    UpdateLayoutReason, current_high_resolution_time, relative_high_resolution_time, update_layout,
};
use crate::dom::hooks::main_thread_task_generation;
use crate::dom::node_object_hooks::with_temporary_execution_context;
use crate::dom::node_ref::NodeRef;
use crate::stage::MayRunScript;
use std::ffi::c_void;
use std::ptr::NonNull;

crate::stage::main_thread_ffi_entries!(without_host);

/// What the host's `DOM::Document` `document` knows of animations, which lives as long as the document.
///
/// # Safety
/// The document must be live, and the caller must not hold the reference across anything that reaches it again.
pub(crate) unsafe fn document_animations<'a>(document: NonNull<c_void>) -> &'a mut DocumentAnimations {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        NodeRef::from_cell_unchecked(document.cast())
            .document_core()
            .animations()
            .get()
            .as_mut()
    }
}

/// The generation of the task that the event loop runs, in which script reads one current time of a timeline.
fn task_generation() -> u64 {
    // SAFETY: Timelines are updated and observed on the main thread.
    main_thread_task_generation(&mut unsafe { main_thread() })
}

fn document_of(timeline: &TimelineCell) -> NodeRef {
    // SAFETY: The document of a timeline that is updated or observed is live.
    unsafe { NodeRef::from_cell_unchecked(timeline.document().cast()) }
}

/// https://drafts.csswg.org/web-animations-1/#animation-frame-loop
/// Updates the animations associated with `timeline` as its current time changed.
fn update_associated_animations(
    main_thread: &mut MayRunScript<'_>,
    timeline: &TimelineCell,
    roots: AnimationRoots<'_>,
    boundary_changed: bool,
) {
    // Note: Due to the hierarchical nature of the timing model, updating the current time of a timeline also involves:
    // - Updating the current time of any animations associated with the timeline.
    // - Running the update an animation's finished state procedure for any animations whose current time has been
    //   updated.
    // - Queueing animation events for any such animations.
    // NB: Since we dispatch events for all animations regardless of whether they have a timeline we handle them all
    //     together in the host's update of the animations of its document.
    note_rendering_trace_event("animation timeline updated its animations");
    // NB: Updating an animation can run script that changes which animations are associated with this timeline. Skip
    //     the ones it disassociates. The host keeps the animations alive through it.
    // OPTIMIZATION: Only the animations an update may change are updated, in the order they are associated with the
    //               timeline. The others stay as they are until a procedure runs on them, which notes that they need
    //               updates again.
    let animations = timeline.associated_animations_needing_update();
    for animation in &animations {
        roots.keep_alive(animation);
    }
    for animation in &animations {
        let is_associated = timeline.associated_animations().borrow().contains(animation);
        if is_associated && is_held_in_skipped_contents(animation) {
            // SAFETY: The document of a timeline that is updated is live, and the borrow ends here.
            unsafe { document_animations(timeline.document()) }
                .held_in_skipped_contents
                .insert(animation);
            continue;
        }
        if is_associated {
            run_procedure(main_thread, animation, |procedures| {
                procedures.update(boundary_changed);
            });
        }
        if !is_associated || update_leaves_animation_as_it_is(animation) {
            timeline.animations_needing_update().borrow_mut().remove(animation);
        }
    }
}

/// Updates the current time of `timeline` from the boxes it follows, if its source has any, and its associated
/// animations with it, unless that leaves it as it was where `only_if_stale`. Answers whether it updated it.
fn update_from_boxes(
    main_thread: &mut MayRunScript<'_>,
    timeline: &TimelineCell,
    found: Option<FoundBoxes>,
    task_generation: u64,
    only_if_stale: bool,
    roots: AnimationRoots<'_>,
) -> bool {
    measure_boxes(timeline, found, task_generation, only_if_stale, |previous_sample| {
        let boundary_changed = previous_sample.is_some_and(|previous| {
            let current = timeline.sample();
            previous.current_time == current.current_time
                && is_at_timeline_boundary(Some(&previous)) != is_at_timeline_boundary(Some(&current))
        });
        update_associated_animations(main_thread, timeline, roots, boundary_changed);
    })
}

/// Updates the current time of `timeline` as [`update_from_boxes`] does, but leaves its associated animations to
/// `update_associated_animations`, which gets the sample before the update of a timeline with a subject.
fn measure_boxes(
    timeline: &TimelineCell,
    found: Option<FoundBoxes>,
    task_generation: u64,
    only_if_stale: bool,
    update_associated_animations: impl FnOnce(Option<TimelineSample>),
) -> bool {
    let subject_style_node = found.as_ref().and_then(|found| found.subject_style_node);
    let (scroller, subject) = match found {
        Some(found) => {
            let record = timeline.borrow();
            let scroll = record.scroll().expect("the host lays out scroll timelines");
            found.host.ask(forced_read(), |state| {
                let arena = state.arena_mut();
                arena.settle_scrollable_overflow();
                scroll.measure(arena, &found.boxes)
            })
        }
        None => (None, None),
    };
    let previous_sample = subject.is_some().then(|| timeline.sample());
    timeline.update_current_time(
        TimelineUpdate::Layout {
            scroller: scroller.as_ref(),
            subject: subject.as_ref(),
            subject_style_node,
        },
        task_generation,
        only_if_stale,
        || update_associated_animations(previous_sample),
    )
}

/// The source of the scroll timeline `timeline`, and whether it is a view timeline.
fn source_of(timeline: &TimelineCell) -> (ScrollTimelineSource, bool) {
    let record = timeline.borrow();
    let scroll = record.scroll().expect("a scroll timeline has a source");
    (scroll.source, scroll.view.is_some())
}

/// Updates the current time of the scroll timeline `timeline` from where the render state lays out the boxes it
/// follows, unless that leaves it as it was where `only_if_stale`, answering whether it updated it.
pub(crate) fn update_current_time_from_layout(
    main_thread: &mut MayRunScript<'_>,
    timeline: &TimelineCell,
    only_if_stale: bool,
    roots: AnimationRoots<'_>,
) -> bool {
    let task_generation = task_generation();
    let (source, is_view) = source_of(timeline);
    // NB: The boxes are measured where the render state of the document whose viewport or element the source
    //     propagates to lays them out.
    // SAFETY: Timelines are updated on the main thread, and the elements the source names are live while the timeline
    //         is.
    let found = unsafe { find_scroll_timeline_boxes(source, is_view) };
    update_from_boxes(main_thread, timeline, found, task_generation, only_if_stale, roots)
}

/// Updates the current time of `timeline`: a document timeline's from the now timestamp `timestamp`, and a scroll
/// timeline's from the layout of its scroller, which ignores the timestamp, unless that leaves it as it was where
/// `only_if_stale`. Answers whether the timeline was updated.
pub(crate) fn update_current_time(
    main_thread: &mut MayRunScript<'_>,
    timeline: &TimelineCell,
    timestamp: f64,
    only_if_stale: bool,
    roots: AnimationRoots<'_>,
) -> bool {
    // https://drafts.csswg.org/scroll-animations-1/#ref-for-dom-animationtimeline-currenttime
    // NB: The scroll progress is calculated from the layout of the scroller. The passed timestamp is ignored.
    if timeline.borrow().scroll().is_some() {
        return update_current_time_from_layout(main_thread, timeline, only_if_stale, roots);
    }
    let task_generation = task_generation();
    timeline.update_current_time(TimelineUpdate::Timestamp(timestamp), task_generation, false, || {
        update_associated_animations(main_thread, timeline, roots, false);
    })
}

/// Whether the associated effect of an animation associated with `timeline` goes without a per-frame tick.
fn has_animation_without_per_frame_tick(timeline: &TimelineCell) -> bool {
    // NB: Script reads the current time often, so stop at the first one.
    timeline.associated_animations().borrow().iter().any(|animation| {
        let effect = animation.borrow().effect().cloned();
        effect.is_some_and(|effect| {
            effect.borrow().has_flag(EffectFlag::PerFrameAnimationTickWasSkipped)
                || can_skip_per_frame_animation_tick(&effect)
        })
    })
}

/// https://drafts.csswg.org/web-animations-1/#dom-animationtimeline-currenttime
/// The current time of `timeline` as script observes it.
pub(crate) fn current_time_for_observation(timeline: &TimelineCell) -> Option<TimeValue> {
    let can_sample = {
        let record = timeline.borrow();
        record.is_monotonically_increasing() && record.can_sample_current_time_at_timestamp()
    };
    if !can_sample || !has_animation_without_per_frame_tick(timeline) {
        return timeline.current_time();
    }
    let task_generation = task_generation();
    let (observed_in, observed_current_time) = timeline.borrow().observed_in_task_generation();
    if observed_in == Some(task_generation) {
        return observed_current_time;
    }

    // OPTIMIZATION: An animation skipped by the per-frame sampler does not keep the rendering update loop alive.
    //               Sample document timelines only when script observes them, and at most once per event-loop task
    //               so all reads within a stable state agree.
    let current_time = timeline.current_time_at_timestamp(
        current_high_resolution_time(document_of(timeline)),
        Some(task_generation),
    );
    note_rendering_trace_event("animation timeline synchronized");
    current_time
}

/// The host's `DOM::Element` that is the source of the scroll timeline `timeline` as script observes it, or none.
pub(crate) fn scroll_timeline_source(
    main_thread: &mut MayRunScript<'_>,
    timeline: &TimelineCell,
) -> Option<NonNull<c_void>> {
    let (source, is_view) = source_of(timeline);
    // SAFETY: Script observes the source on the main thread, and the elements the source names are live while the
    //         timeline's object is.
    unsafe { source_for_observation(main_thread, source, is_view) }
}

/// Associates the new timeline `timeline` with its document, and gives it its first current time.
pub(crate) fn associate_new_timeline(timeline: &TimelineHandle) {
    // SAFETY: The document of a new timeline is live, and the borrow ends here.
    unsafe { document_animations(timeline.document()) }
        .timelines
        .push(timeline.clone());
    let timestamp = match timeline.borrow().kind {
        // NB: The document hasn't processed an animation frame yet, we use the navigation start time, which is either
        //     the time that the previous document started to be unloaded or the creation time of the current document.
        TimelineKind::Document { .. } => {
            // SAFETY: As above.
            let last_frame_timestamp = unsafe { document_animations(timeline.document()) }.last_frame_timestamp;
            last_frame_timestamp.unwrap_or_else(|| {
                let document = document_of(timeline);
                let navigation_start_time = document.document_core().load_timing_info().navigation_start_time;
                relative_high_resolution_time(document, navigation_start_time)
            })
        }
        // NB: The passed timestamp is ignored for ScrollTimelines so we can just pass 0 here.
        TimelineKind::Scroll(_) => 0.0,
        TimelineKind::Internal { .. } => return,
    };
    // NB: No animation is associated with a new timeline yet, so there is none to update.
    let nothing_to_update = |_: Option<TimelineSample>| {};
    if timeline.borrow().scroll().is_some() {
        let (source, is_view) = source_of(timeline);
        // SAFETY: As in update_current_time_from_layout().
        let found = unsafe { find_scroll_timeline_boxes(source, is_view) };
        measure_boxes(timeline, found, task_generation(), false, nothing_to_update);
    } else {
        timeline.update_current_time(TimelineUpdate::Timestamp(timestamp), task_generation(), false, || {});
    }
}

/// Has the default timeline of `document`, a loaded one, go on from the time that its page knows, rather than from its
/// time origin until the first frame.
pub(crate) fn restore_time_of_default_document_timeline(document: NodeRef) {
    let now = current_high_resolution_time(document);
    let document_cell = NonNull::from(document.cell()).cast();
    // SAFETY: The document is live, and the borrow ends here.
    unsafe { document_animations(document_cell) }.last_frame_timestamp = Some(now);
    // NB: No animation is associated with the timeline yet.
    default_document_timeline(document_cell).update_current_time(
        TimelineUpdate::Timestamp(now),
        task_generation(),
        false,
        || {},
    );
}

/// Sets the current time of the Internals interface's timeline `timeline` to `time`, in milliseconds, or, where
/// `for_observation`, the time a read of it observes, updating its associated animations.
pub(crate) fn set_internal_time(
    main_thread: &mut MayRunScript<'_>,
    timeline: &TimelineCell,
    time: Option<f64>,
    for_observation: bool,
) {
    let task_generation = task_generation();
    timeline.set_internal_time(time, for_observation, task_generation, || {
        // NB: The animations the timeline updates stay alive through it, which can run script.
        AnimationRoots::scope(|roots| update_associated_animations(main_thread, timeline, roots, false));
    });
}

/// https://www.w3.org/TR/web-animations-1/#document-default-document-timeline
/// The default document timeline of the host's `DOM::Document` `document`.
pub(crate) fn default_document_timeline(document: NonNull<c_void>) -> TimelineHandle {
    // SAFETY: The document is live, and the borrow ends before the timeline is associated with it.
    if let Some(timeline) = &unsafe { document_animations(document) }.default_timeline {
        return timeline.clone();
    }
    // The DocumentTimeline object representing the default document timeline. The default document timeline has an
    // origin time of zero.
    let timeline = TimelineHandle::new(document, TimelineKind::Document { origin_time: 0.0 });
    // SAFETY: As above.
    unsafe { document_animations(document) }.default_timeline = Some(timeline.clone());
    associate_new_timeline(&timeline);
    timeline
}

/// The time of the default document timeline of the host's `DOM::Document` `document`, in milliseconds, if it is
/// active.
pub(crate) fn document_timeline_time(document: NonNull<c_void>) -> Option<f64> {
    default_document_timeline(document)
        .current_time()
        .filter(|time| time.r#type == TimeValueType::Milliseconds)
        .map(|time| time.value)
}

/// The time of the document's timeline its rendering update sampled the animations at: the frames sampled after the
/// update's never show them before it.
#[unsafe(no_mangle)]
pub extern "C" fn animations_document_rendering_update_timestamp(document: NonNull<c_void>) -> f64 {
    document_timeline_time(document).unwrap_or(f64::NEG_INFINITY)
}

/// A new timeline associated with the host's `DOM::Document` `document`, of `kind`.
pub(crate) fn create_timeline(document: NonNull<c_void>, kind: TimelineKind) -> TimelineHandle {
    let timeline = TimelineHandle::new(document, kind);
    associate_new_timeline(&timeline);
    timeline
}

impl DocumentAnimations {
    /// Runs `run` with the timelines associated with the document at the times script observed of them: all of them
    /// where `all`, or else those script observed ahead of their current time in this task.
    pub(crate) fn at_observed_times<R>(this: *mut Self, all: bool, run: impl FnOnce() -> R) -> R {
        // SAFETY: The caller passes what a live document knows of animations, and the borrow ends here.
        let timelines = unsafe { &*this }.timelines.clone();
        if timelines.is_empty() {
            return run();
        }
        let task_generation = task_generation();
        let mut overridden = Vec::new();
        for timeline in &timelines {
            if !all && timeline.borrow().observed_ahead_in_task_generation() != Some(task_generation) {
                continue;
            }
            let previous = timeline.borrow().style_sampling_override();
            let current_time = current_time_for_observation(timeline);
            timeline.borrow_mut().set_style_sampling_override(Some(current_time));
            overridden.push((timeline, previous));
        }
        let result = run();
        for (timeline, previous) in overridden.into_iter().rev() {
            timeline.borrow_mut().set_style_sampling_override(previous);
        }
        result
    }
}

/// Updates the timelines of `document` that the style and the layout that just ran left stale, and then style and
/// layout again if that moved any.
/// https://drafts.csswg.org/scroll-animations-1/#stale-timelines
pub(crate) fn update_stale_timelines(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    with_temporary_execution_context(main_thread, document, |main_thread| {
        // NB: The animations stay alive through what can run script.
        let updated = AnimationRoots::scope(|roots| {
            // NB: The animations that name their timeline find the timelines that style update and layout declared. An
            //     animation that moved to another timeline takes its time from it in this frame, so the timelines
            //     update their current time and style and layout run again.
            let animations_changed_timeline =
                update_named_timelines(main_thread, document, timeline_declarations_generation(document), roots);

            // NB: Updating a timeline can run script, which can associate new timelines with the document.
            // SAFETY: The document is live, and the borrow ends here.
            let timelines = unsafe { &*animations_of(document) }.timelines.clone();
            let mut updated = animations_changed_timeline;
            for timeline in &timelines {
                if timeline.borrow().scroll().is_some() {
                    updated |=
                        update_current_time_from_layout(main_thread, timeline, !animations_changed_timeline, roots);
                }
            }
            updated
        });
        if updated {
            update_layout(main_thread, document, UpdateLayoutReason::HTMLEventLoopRenderingUpdate);
        }
    });
}

/// Updates the current time of every timeline associated with the host's `DOM::Document` `document` to now.
pub(crate) fn update_timelines_to_now(
    main_thread: &mut MayRunScript<'_>,
    animations: *mut DocumentAnimations,
    roots: AnimationRoots<'_>,
) {
    // SAFETY: The caller passes what a live document knows of animations, and the borrow ends here.
    let Some(document) = unsafe { &*animations }
        .timelines
        .first()
        .map(|timeline| document_of(timeline))
    else {
        return;
    };
    update_timelines_to(main_thread, animations, current_high_resolution_time(document), roots);
}

pub(crate) fn update_timelines_to(
    main_thread: &mut MayRunScript<'_>,
    animations: *mut DocumentAnimations,
    timestamp: f64,
    roots: AnimationRoots<'_>,
) {
    // NB: Updating a timeline can run script, which can associate new timelines with the document.
    // SAFETY: The caller passes what a live document knows of animations, and the borrow ends here.
    let timelines = unsafe { &*animations }.timelines.clone();
    for timeline in &timelines {
        update_current_time(main_thread, timeline, timestamp, false, roots);
    }
}
