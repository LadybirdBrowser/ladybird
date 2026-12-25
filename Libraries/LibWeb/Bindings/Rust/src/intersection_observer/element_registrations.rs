/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The intersection observers that observe an element, its [[RegisteredIntersectionObservers]], which the element keeps
//! alive.

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, Trace, Vm};
use libweb_rust::dom::bindings as dom_bindings;

use super::intersection_observer::IntersectionObserver;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::interface::Ref;
use crate::bindings::world::on_main_thread;
use crate::resize_observer::resize_observation::element_node_cell;

// https://www.w3.org/TR/intersection-observer/#dom-element-registeredintersectionobservers-slot
/// The observers of the registrations in an element's [[RegisteredIntersectionObservers]] slot. The element holds this
/// cell, and so keeps the observers alive.
#[derive(Trace)]
struct ElementIntersectionObserverRegistrations {
    observers: GcRefCell<Vec<Ref<IntersectionObserver>>>,
}

static ELEMENT_INTERSECTION_OBSERVER_REGISTRATIONS_CLASS: EmbedderClass<ElementIntersectionObserverRegistrations> =
    EmbedderClass::new("ElementIntersectionObserverRegistrations");

impl EmbedderValue for ElementIntersectionObserverRegistrations {
    const CLASS: &'static EmbedderClass<Self> = &ELEMENT_INTERSECTION_OBSERVER_REGISTRATIONS_CLASS;
}

fn registrations_of(vm: &Vm, element: &CppCell) -> Option<Gc<EmbedderCell<ElementIntersectionObserverRegistrations>>> {
    let registrations = dom_bindings::registered_intersection_observers(on_main_thread(vm), element_node_cell(element));
    // SAFETY: The element holds a live cell of the class, or none.
    registrations.map(|registrations| unsafe { Gc::from_non_null(registrations.cast()) })
}

/// Makes the element keep the observer alive.
pub(super) fn register_intersection_observer(vm: &Vm, element: &CppCell, observer: Ref<IntersectionObserver>) {
    let registrations = registrations_of(vm, element).unwrap_or_else(|| {
        let registrations = ELEMENT_INTERSECTION_OBSERVER_REGISTRATIONS_CLASS.allocate(vm, |_| {
            ElementIntersectionObserverRegistrations {
                observers: GcRefCell::default(),
            }
        });
        let cell = NonNull::new(registrations.as_ptr().cast()).expect("the registrations have a cell");
        dom_bindings::set_registered_intersection_observers(on_main_thread(vm), element_node_cell(element), cell);
        registrations
    });
    registrations.observers.borrow_mut(vm).push(observer);
}

/// Stops the element from keeping the observer alive.
pub(super) fn unregister_intersection_observer(vm: &Vm, element: &CppCell, observer: Ref<IntersectionObserver>) {
    let Some(registrations) = registrations_of(vm, element) else {
        return;
    };
    // NB: This only unlinks the observer, and runs from finalizers too (a video element stops being observed as it is
    //     collected), so it neither allocates nor defers collections, as a mutable borrow would. A minor
    //     collection need not hear of it either, as the list only gets shorter.
    // SAFETY: Nothing borrows the list while it is changed here, and as nothing allocates, no collection reads it.
    let observers = unsafe { &mut *registrations.observers.as_ptr() };
    if let Some(index) = observers.iter().position(|registered| *registered == observer) {
        observers.remove(index);
    }
}

/// Whether the element's registrations, which C++ lends, have no observer.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_element_intersection_observer_registrations_is_empty(registrations: *mut c_void) -> bool {
    // SAFETY: The element lends its live registrations.
    let registrations: Gc<EmbedderCell<ElementIntersectionObserverRegistrations>> =
        unsafe { Gc::from_non_null(NonNull::new(registrations.cast()).expect("C++ passes the registrations")) };
    registrations.observers.borrow().is_empty()
}
