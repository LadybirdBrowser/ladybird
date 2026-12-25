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

use super::intersection_observer::IntersectionObserver;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::interface::Ref;

unsafe extern "C" {
    /// The registrations of the element, see below, or null.
    fn web_dom_element_intersection_observer_registrations(element: *mut c_void) -> *mut c_void;
    /// Makes the element hold the registrations, a cell of the class below.
    fn web_dom_element_set_intersection_observer_registrations(element: *mut c_void, registrations: *mut c_void);
}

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

fn registrations_of(element: &CppCell) -> Option<Gc<EmbedderCell<ElementIntersectionObserverRegistrations>>> {
    // SAFETY: The cell is a live Element.
    let registrations = unsafe { web_dom_element_intersection_observer_registrations(element.as_ptr()) };
    // SAFETY: The element holds a live cell of the class, or none.
    NonNull::new(registrations.cast()).map(|registrations| unsafe { Gc::from_non_null(registrations) })
}

/// Makes the element keep the observer alive.
pub(super) fn register_intersection_observer(vm: &Vm, element: &CppCell, observer: Ref<IntersectionObserver>) {
    let registrations = registrations_of(element).unwrap_or_else(|| {
        let registrations = ELEMENT_INTERSECTION_OBSERVER_REGISTRATIONS_CLASS.allocate(vm, |_| {
            ElementIntersectionObserverRegistrations {
                observers: GcRefCell::default(),
            }
        });
        // SAFETY: The cell is a live Element, and the registrations a live cell of the class.
        unsafe {
            web_dom_element_set_intersection_observer_registrations(element.as_ptr(), registrations.as_ptr().cast());
        }
        registrations
    });
    registrations.observers.borrow_mut(vm).push(observer);
}

/// Stops the element from keeping the observer alive.
pub(super) fn unregister_intersection_observer(element: &CppCell, observer: Ref<IntersectionObserver>) {
    let Some(registrations) = registrations_of(element) else {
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
