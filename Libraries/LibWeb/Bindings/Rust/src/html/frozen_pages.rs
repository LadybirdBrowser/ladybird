/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The microtasks of frozen pages.
//!
//! A frozen page stands still while the other pages of its process go on, see Page::freeze(). Its tasks wait in the
//! task queue, but the microtask queue is that of all pages of the agent, and another page can settle a promise of the
//! frozen page or change its DOM. What this queues for the frozen page is set aside as a microtask checkpoint reaches
//! it, and goes back to the front of the queue once the page goes on.

use core::cell::Cell;
use std::collections::VecDeque;

use libjs_rust::api::{Gc, GcRefCell, Realm, Trace, Vm};

use crate::bindings::global_object::window_from_global_object;
use crate::dom::document::CppDocument;
use crate::html::environments::agent_data;
use crate::html::microtask_queue::{Microtask, queue_held_microtasks};

/// What an agent keeps for its frozen pages.
#[derive(Default, Trace)]
pub(crate) struct FrozenPagesOfAgent {
    /// How many pages hold their microtasks. Without one, no microtask is asked for its page.
    pages_holding_microtasks: Cell<u32>,
    pub(super) held_microtasks: GcRefCell<VecDeque<Microtask>>,
}

impl FrozenPagesOfAgent {
    pub(super) fn hold(&self, vm: &Vm, microtask: Microtask) {
        self.held_microtasks.borrow_mut(vm).push_back(microtask);
    }

    /// Has the mutation observers and slots that notify_mutation_observers() passed over be looked at again once a page
    /// goes on.
    pub(crate) fn hold_mutation_observer_microtask(&self, vm: &Vm) {
        let is_held = self
            .held_microtasks
            .borrow()
            .iter()
            .any(|microtask| matches!(microtask, Microtask::NotifyMutationObservers));
        if !is_held {
            self.hold(vm, Microtask::NotifyMutationObservers);
        }
    }
}

/// Whether the microtasks of the document wait, as its page is frozen.
pub(crate) fn document_holds_microtasks(vm: &Vm, document: &CppDocument) -> bool {
    agent_data(vm).frozen_pages.pages_holding_microtasks.get() > 0 && document.page().stands_still()
}

/// Whether the realm is that of a Window whose document holds its microtasks.
pub(crate) fn realm_holds_microtasks(vm: &Vm, realm: Gc<Realm>) -> bool {
    // OPTIMIZATION: Every microtask comes here, and mostly no page is frozen.
    if agent_data(vm).frozen_pages.pages_holding_microtasks.get() == 0 {
        return false;
    }
    window_from_global_object(realm.global_object())
        .and_then(|window| window.associated_document_if_any())
        .is_some_and(|document| document_holds_microtasks(vm, &document))
}

/// Whether a microtask waits for a page that stands still.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_any_microtask_is_held() -> bool {
    !agent_data(Vm::of_this_thread())
        .frozen_pages
        .held_microtasks
        .borrow()
        .is_empty()
}

/// Notes that one more page stands still.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_page_began_to_hold_microtasks() {
    let count = &agent_data(Vm::of_this_thread()).frozen_pages.pages_holding_microtasks;
    count.set(count.get() + 1);
}

/// Notes that a page does not stand still anymore, and queues the microtasks that waited for it.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_page_ceased_to_hold_microtasks() {
    let vm = Vm::of_this_thread();
    let count = &agent_data(vm).frozen_pages.pages_holding_microtasks;
    count.set(count.get().checked_sub(1).expect("the page held its microtasks"));
    // NB: Those of a page that is still frozen are set aside again, in the same order.
    queue_held_microtasks(vm);
}
