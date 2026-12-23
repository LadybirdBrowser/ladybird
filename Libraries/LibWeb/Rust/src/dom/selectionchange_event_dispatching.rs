/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The selectionchange event, https://w3c.github.io/selection-api/#selectionchange-event

use core::cell::Cell;

use crate::dom::dispatch::{EVENT_INIT_BUBBLES, SELECTIONCHANGE, fire_an_event};
use crate::dom::entry_node::EntryNode;
use crate::dom::hooks;
use crate::dom::node_core::DOCUMENT_HIGHLIGHT_SELECTION_STYLE_NEEDS_UPDATE;
use crate::dom::node_ref::NodeRef;
use crate::html::event_loop::task::{TaskSource, queue_a_global_task};
use crate::html::text_control::text_control_core;
use crate::stage::MainThread;

/// https://w3c.github.io/selection-api/#dfn-has-scheduled-selectionchange-event
fn has_scheduled_selectionchange_event(target: &NodeRef) -> &Cell<bool> {
    if target.is_document() {
        &target.document_core().has_scheduled_selectionchange_event
    } else {
        &text_control_core(target).has_scheduled_selectionchange_event
    }
}

/// https://w3c.github.io/selection-api/#scheduling-selectionchange-event
pub(crate) fn schedule_a_selectionchange_event(main_thread: &mut MainThread<'_>, target: NodeRef) {
    // NB: Style must observe every change of the selection, even when the event is already queued.
    target
        .document()
        .document_core()
        .add_highlight_flags(DOCUMENT_HIGHLIGHT_SELECTION_STYLE_NEEDS_UPDATE);

    // 1. If target's has scheduled selectionchange event is true, abort these steps.
    if has_scheduled_selectionchange_event(&target).get() {
        return;
    }

    // AD-HOC: See https://github.com/w3c/selection-api/issues/338
    // Set target's has scheduled selectionchange event to true
    has_scheduled_selectionchange_event(&target).set(true);

    // 2. Queue a task on the user interaction task source to fire a selectionchange event on target.
    queue_a_global_task(
        main_thread,
        target,
        TaskSource::UserInteraction,
        fire_a_selectionchange_event,
    );
}

/// https://w3c.github.io/selection-api/#firing-selectionchange-event
fn fire_a_selectionchange_event(main_thread: &mut MainThread<'_>, target: NodeRef) {
    // 1. Set target's has scheduled selectionchange event to false.
    has_scheduled_selectionchange_event(&target).set(false);

    // 2. If target is an element, fire an event named selectionchange, which bubbles and not cancelable, at target.
    if target.is_element() {
        fire_an_event(main_thread, target, SELECTIONCHANGE, EVENT_INIT_BUBBLES);
    }
    // 3. Otherwise, if target is a document, fire an event named selectionchange, which does not bubble and not
    //    cancelable, at target.
    else if target.is_document() {
        fire_an_event(main_thread, target, SELECTIONCHANGE, 0);
    }

    // AD-HOC: When the selection changes, inform the UI to update the primary pasteboard.
    hooks::update_primary_selection(main_thread, target.document());
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_schedule_a_selectionchange_event(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter();
    schedule_a_selectionchange_event(&mut main_thread, document);
}
