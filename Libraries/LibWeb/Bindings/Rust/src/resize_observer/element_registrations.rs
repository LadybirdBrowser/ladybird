/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The resize observers that observe an element, which the element keeps alive.

use core::ptr::NonNull;

use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, Trace, Vm};
use libweb_rust::dom::bindings as dom_bindings;

use super::resize_observation::element_node_cell;
use super::resize_observer::ResizeObserver;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::interface::Ref;
use crate::bindings::world::on_main_thread;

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

fn registrations_of(vm: &Vm, element: &CppCell) -> Option<Gc<EmbedderCell<ElementResizeObserverRegistrations>>> {
    let registrations = dom_bindings::registered_resize_observers(on_main_thread(vm), element_node_cell(element));
    // SAFETY: The element holds a live cell of the class, or none.
    registrations.map(|registrations| unsafe { Gc::from_non_null(registrations.cast()) })
}

/// Makes the element keep the observer alive.
pub(super) fn register_resize_observer(vm: &Vm, element: &CppCell, observer: Ref<ResizeObserver>) {
    let registrations = registrations_of(vm, element).unwrap_or_else(|| {
        let registrations =
            ELEMENT_RESIZE_OBSERVER_REGISTRATIONS_CLASS.allocate(vm, |_| ElementResizeObserverRegistrations {
                observers: GcRefCell::default(),
            });
        let cell = NonNull::new(registrations.as_ptr().cast()).expect("the registrations have a cell");
        dom_bindings::set_registered_resize_observers(on_main_thread(vm), element_node_cell(element), cell);
        registrations
    });
    registrations.observers.borrow_mut(vm).push(observer);
}

/// Stops the element from keeping the observer alive for one of its observations.
pub(super) fn unregister_resize_observer(vm: &Vm, element: &CppCell, observer: Ref<ResizeObserver>) {
    let Some(registrations) = registrations_of(vm, element) else {
        return;
    };
    let mut observers = registrations.observers.borrow_mut(vm);
    if let Some(index) = observers.iter().position(|registered| *registered == observer) {
        observers.remove(index);
    }
}
