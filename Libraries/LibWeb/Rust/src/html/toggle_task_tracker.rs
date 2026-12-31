/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Toggle task trackers, https://html.spec.whatwg.org/multipage/interaction.html#toggle-task-tracker

use core::cell::Cell;

use super::event_loop::task::{TaskSource, queue_an_element_task_with_another_node};
use crate::dom::dispatch::fire_toggle_event;
use crate::dom::hooks;
use crate::dom::node_ref::NodeRef;
use crate::stage::MainThread;

/// A toggle task tracker or null, initially null.
#[derive(Default)]
pub(crate) struct ToggleTaskTracker {
    /// The task, as the id of the task in its task queue, or 0 where the tracker is null.
    /// https://html.spec.whatwg.org/multipage/interaction.html#toggle-task-task
    task_id: Cell<u64>,
    /// Whether the old state is "open", rather than "closed".
    /// https://html.spec.whatwg.org/multipage/interaction.html#toggle-task-old-state
    old_state_is_open: Cell<bool>,
}

/// Queues a details, dialog or popover toggle event task for `element`, whose toggle task tracker for that is the one
/// that `tracker_of` answers. A details toggle event task has no source.
/// https://html.spec.whatwg.org/multipage/interactive-elements.html#queue-a-details-toggle-event-task
/// https://html.spec.whatwg.org/multipage/interactive-elements.html#queue-a-dialog-toggle-event-task
/// https://html.spec.whatwg.org/multipage/popover.html#queue-a-popover-toggle-event-task
pub(super) fn queue_a_toggle_event_task(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    mut old_state_is_open: bool,
    new_state_is_open: bool,
    source: Option<NodeRef>,
    tracker_of: fn(&NodeRef) -> &ToggleTaskTracker,
) {
    let tracker = tracker_of(&element);

    // 1. If element's popover toggle task tracker is not null, then:
    let task_id = tracker.task_id.get();
    if task_id != 0 {
        // 1. Set oldState to element's popover toggle task tracker's old state.
        old_state_is_open = tracker.old_state_is_open.get();

        // 2. Remove element's popover toggle task tracker's task from its task queue.
        hooks::remove_task(main_thread, task_id);

        // 3. Set element's popover toggle task tracker to null.
        tracker.task_id.set(0);
    }

    // 2. Queue an element task given the DOM manipulation task source and element to run the following steps:
    let task_id = queue_an_element_task_with_another_node(
        main_thread,
        element,
        source,
        TaskSource::DOMManipulation,
        move |main_thread, element, source| {
            // INTEROP: The specification only sets the tracker to null after firing the event. Other engines do so
            //          before, so that a change that a listener makes is a transition of its own, from the state that the
            //          event reported, and so that its task stays tracked afterwards.
            tracker_of(&element).task_id.set(0);

            // 1. Fire an event named toggle at element, using ToggleEvent, with the oldState attribute initialized to
            //    oldState, the newState attribute initialized to newState, and the source attribute initialized to
            //    source.
            fire_toggle_event(
                main_thread,
                element,
                ak::fly_string!("toggle"),
                false,
                old_state_is_open,
                new_state_is_open,
                source,
            );

            // 2. Set element's popover toggle task tracker to null.
            // NB: This happened above.
        },
    );

    // 3. Set element's popover toggle task tracker to a struct with task set to the just-queued task and old state set
    //    to oldState.
    tracker.task_id.set(task_id);
    tracker.old_state_is_open.set(old_state_is_open);
}
