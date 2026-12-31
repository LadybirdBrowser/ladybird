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

//! What an animation frame does with the animations of a document, and what keeps the next one coming.

use super::animated_style_updates::animations_of;
use super::animation::AnimationRecordRef;
use super::compositor_update::service_compositor_animation_wakeup;
use super::ffi::{element_tree_order, queue_animation_events, remove_replaced_animations};
use super::host_effects::AnimationRoots;
use super::pending_animation_events::PendingAnimationEvent;
use super::rendering_trace::note_rendering_trace_event;
use super::rendering_update::frame_pump;
use super::timeline_host::update_timelines_to;
use crate::css::style::document_style::is_in_style_stabilization_epoch;
use crate::dom::dispatch::dispatch_pending_animation_event;
use crate::dom::document::request_rendering_update;
use crate::dom::entry_node::EntryNode;
use crate::dom::node::NodeCell;
use crate::dom::node_object_hooks::with_temporary_execution_context;
use crate::dom::node_ref::NodeRef;
use crate::painting::ffi::render_state_republish_visual_animations;
use crate::render_state::BegunRead;
use crate::stage::MainThread;
use crate::svg::animation::update_animation_references;

unsafe extern "C" {
    fn web_animation_schedule_wakeup(document: &NodeCell, delay_ms: f64);
    /// Has the document ask for a frame again and again, or stop asking for them.
    fn web_animation_set_observes_compositor_animations(document: &NodeCell, observes: bool);
}

pub(super) fn schedule_wakeup(document: NodeRef, delay_ms: f64) {
    // SAFETY: The document is live.
    unsafe { web_animation_schedule_wakeup(document.cell(), delay_ms) };
}

/// Has `document` update its rendering now and then while the compositor runs an animation that changes what
/// intersection observers see.
pub(super) fn set_observes_compositor_animations(document: NodeRef, observes: bool) {
    // SAFETY: The document is live.
    unsafe { web_animation_set_observes_compositor_animations(document.cell(), observes) };
}

fn pump_animation_frame(document: NodeRef) {
    note_rendering_trace_event("animation frame pump request");
    request_rendering_update(document);
}

fn note_queued_events(count: usize, provisional: bool) {
    for _ in 0..count {
        note_rendering_trace_event(if provisional {
            "provisional animation events"
        } else {
            "animation events committed"
        });
    }
}

pub(super) fn append_pending_animation_event(document: NodeRef, event: PendingAnimationEvent) {
    let provisional = is_in_style_stabilization_epoch(document);
    // SAFETY: The document is live, and the borrow ends here.
    unsafe { &mut *animations_of(document) }
        .pending_events
        .append(event, provisional);
    note_queued_events(1, provisional);
}

/// Commits the events `document` queued during its outermost style stabilization epoch to its pending animation event
/// queue, as the epoch commits.
pub(crate) fn commit_provisional_animation_events(document: NodeRef) {
    // SAFETY: The document is live, and the borrow ends here.
    let committed = unsafe { &mut *animations_of(document) }.commit_provisional_events();
    note_queued_events(committed, false);
}

/// https://www.w3.org/TR/web-animations-1/#update-animations-and-send-events
fn update_animations_and_send_events(main_thread: &mut MainThread<'_>, document: NodeRef, timestamp: f64) {
    let animations = animations_of(document);
    // SAFETY: The document is live, and the borrow ends here.
    unsafe { &mut *animations }.last_frame_timestamp = Some(timestamp);

    // AD-HOC: Take the motion paths of animateMotion elements from the elements their mpath children refer to.
    update_animation_references(main_thread, document);

    with_temporary_execution_context(main_thread, document, |_| {
        // 1. Update the current time of all timelines associated with doc passing now as the timestamp.
        // NB: The animations the timelines update stay alive through it, which can run script.
        AnimationRoots::scope(|roots| {
            update_timelines_to(animations, timestamp, roots);
        });

        AnimationRoots::scope(|roots| {
            // NB: We dispatch events for all animations regardless of whether they have a timeline.
            let provisional = is_in_style_stabilization_epoch(document);
            // SAFETY: The document is live.
            let queued = unsafe { queue_animation_events(animations, provisional, roots) };
            note_queued_events(queued, provisional);

            // 2. Remove replaced animations for doc.
            remove_replaced_animations(document, roots);
        });

        // 3. Perform a microtask checkpoint.
        // NB: Leaving the temporary execution context performs it.
    });

    AnimationRoots::scope(|roots| {
        // 4. Let events to dispatch be a copy of doc's pending animation event queue.
        // 5. Clear doc's pending animation event queue.
        // 6. Perform a stable sort of the animation events in events to dispatch as follows:
        // SAFETY: The document is live, and the borrow ends before an event is dispatched.
        let events_to_dispatch = unsafe { &mut *animations }
            .pending_events
            .take_events_to_dispatch(&mut element_tree_order());
        // NB: Dispatching an event runs script, which can run the GC, which must not collect the animation of an event
        //     yet to be dispatched.
        for event in &events_to_dispatch {
            roots.keep_alive(&event.animation);
        }

        // 7. Dispatch each of the events in events to dispatch at their corresponding target using the order
        //    established in the previous step.
        for PendingAnimationEvent { animation, event } in events_to_dispatch {
            dispatch_pending_animation_event(main_thread, &AnimationRecordRef::from_handle(animation), &event);
        }
    });

    // AD-HOC: Nothing else re-requests a rendering update while time-driven animations are running, since
    //         set_needs_animated_style_update() only requests a frame when its flag flips from false to true, and the
    //         flag is both set and cleared within the same rendering update. Without this, animations only advance when
    //         unrelated tasks happen to schedule rendering updates. Keep the frame pump going as long as some animation
    //         attached to a monotonically increasing timeline needs main-thread painting or observable animation events.
    // SAFETY: The document is live.
    let pump = unsafe { frame_pump(animations) };
    if let Some(delay) = pump.wakeup_delay {
        schedule_wakeup(document, delay);
    }
    if pump.request_frame {
        pump_animation_frame(document);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn animations_document_update_animations_and_send_events(document: EntryNode<'_>, timestamp: f64) {
    let (mut main_thread, document) = document.enter();
    update_animations_and_send_events(&mut main_thread, document, timestamp);
}

#[unsafe(no_mangle)]
pub extern "C" fn animations_document_service_compositor_animation_wakeup(
    document: EntryNode<'_>,
    timestamp: f64,
    read: &BegunRead,
) {
    let (_, document) = document.enter();
    // SAFETY: The document is live.
    let outcome = unsafe { service_compositor_animation_wakeup(animations_of(document), timestamp) };
    if let Some(delay) = outcome.next_wakeup_delay {
        schedule_wakeup(document, delay);
    }
    if !outcome.reached_wakeup {
        return;
    }
    if outcome.reached_compositor_active_start
        && let Some(host) = document.document_core().style_engine_host()
    {
        render_state_republish_visual_animations(host, read);
    }
    pump_animation_frame(document);
}

#[cfg(test)]
mod ffi_test_stubs {
    use super::*;

    #[unsafe(no_mangle)]
    extern "C" fn web_animation_schedule_wakeup(_document: &NodeCell, _delay_ms: f64) {
        unreachable!("the tests update no document's animations")
    }

    #[unsafe(no_mangle)]
    extern "C" fn web_animation_set_observes_compositor_animations(_document: &NodeCell, _observes: bool) {
        unreachable!("the tests update no document's animations")
    }
}
