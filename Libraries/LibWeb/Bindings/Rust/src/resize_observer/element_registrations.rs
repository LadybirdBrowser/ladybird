/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The resize observers that observe an element, which the element keeps alive.

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, Trace, Vm};

use super::resize_observer::ResizeObserver;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::interface::Ref;

unsafe extern "C" {
    /// The registrations of the element, see below, or null.
    fn web_dom_element_resize_observer_registrations(element: *mut c_void) -> *mut c_void;
    /// Makes the element hold the registrations, a cell of the class below.
    fn web_dom_element_set_resize_observer_registrations(element: *mut c_void, registrations: *mut c_void);
}

/// The resize observers that observe an element, once for each of their observations of it. The element holds this cell,
/// and so keeps the observers alive.
#[derive(Trace)]
struct ElementResizeObserverRegistrations {
    observers: GcRefCell<Vec<Ref<ResizeObserver>>>,
}

static ELEMENT_RESIZE_OBSERVER_REGISTRATIONS_CLASS: EmbedderClass<ElementResizeObserverRegistrations> =
    EmbedderClass::new("ElementResizeObserverRegistrations");

impl EmbedderValue for ElementResizeObserverRegistrations {
    const CLASS: &'static EmbedderClass<Self> = &ELEMENT_RESIZE_OBSERVER_REGISTRATIONS_CLASS;
}

fn registrations_of(element: &CppCell) -> Option<Gc<EmbedderCell<ElementResizeObserverRegistrations>>> {
    // SAFETY: The cell is a live Element.
    let registrations = unsafe { web_dom_element_resize_observer_registrations(element.as_ptr()) };
    // SAFETY: The element holds a live cell of the class, or none.
    NonNull::new(registrations.cast()).map(|registrations| unsafe { Gc::from_non_null(registrations) })
}

/// Makes the element keep the observer alive.
pub(super) fn register_resize_observer(vm: &Vm, element: &CppCell, observer: Ref<ResizeObserver>) {
    let registrations = registrations_of(element).unwrap_or_else(|| {
        let registrations =
            ELEMENT_RESIZE_OBSERVER_REGISTRATIONS_CLASS.allocate(vm, |_| ElementResizeObserverRegistrations {
                observers: GcRefCell::default(),
            });
        // SAFETY: The cell is a live Element, and the registrations a live cell of the class.
        unsafe { web_dom_element_set_resize_observer_registrations(element.as_ptr(), registrations.as_ptr().cast()) };
        registrations
    });
    registrations.observers.borrow_mut(vm).push(observer);
}

/// Stops the element from keeping the observer alive for one of its observations.
pub(super) fn unregister_resize_observer(vm: &Vm, element: &CppCell, observer: Ref<ResizeObserver>) {
    let Some(registrations) = registrations_of(element) else {
        return;
    };
    let mut observers = registrations.observers.borrow_mut(vm);
    if let Some(index) = observers.iter().position(|registered| *registered == observer) {
        observers.remove(index);
    }
}
