/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CustomStateSet, https://html.spec.whatwg.org/multipage/custom-elements.html#customstateset

use core::cell::RefCell;
use core::ffi::c_void;

use ak::Utf16FlyString;
use libjs_rust::api::{Gc, PrimitiveString, Set, Trace, Value, Vm};

use crate::bindings::cpp_cell::vm_of_cell;
use crate::bindings::interface::{InterfaceCell, Wrappable, allocate, cell_into_abi};
use crate::bindings::lent_string::LentUtf16FlyString;
use crate::bindings::setlike::{Setlike, WorldEntries, WritableSetlike};
use crate::bindings::world::BrandedCallContext;
use crate::dom::element::CppElement;

unsafe extern "C" {
    fn web_custom_state_set_invalidate_style(element: *mut c_void);
}

/// The state of a value of the set, a JS string that the bindings converted the value to.
fn state_of_value(value: Value) -> Utf16FlyString {
    Utf16FlyString::from_utf16_string(value.as_string().utf16_string_in_place())
}

fn state_value(vm: &Vm, state: &Utf16FlyString) -> Value {
    Value::from_string(PrimitiveString::create_from_fly_string(vm, state))
}

// https://html.spec.whatwg.org/multipage/custom-elements.html#customstateset
#[derive(Trace)]
pub(crate) struct CustomStateSet {
    /// The set entries of this setlike object, in insertion order.
    #[gc(untraced)]
    states: RefCell<Vec<Utf16FlyString>>,
    element: CppElement,
    set_entries: WorldEntries<Set>,
}

impl Wrappable for CustomStateSet {}

impl CustomStateSet {
    fn has_state(&self, state: &Utf16FlyString) -> bool {
        self.states.borrow().contains(state)
    }

    /// Invalidates the style of the element, whose custom states changed from script.
    fn invalidate_style(&self) {
        // SAFETY: The element is live.
        unsafe { web_custom_state_set_invalidate_style(self.element.as_ptr()) };
    }
}

impl Setlike for CustomStateSet {
    fn set_entries(&self, cx: &BrandedCallContext<'_>) -> Gc<Set> {
        self.set_entries.get_or_create(cx, || {
            let set = Set::create(cx.vm(), cx.realm());
            for state in self.states.borrow().iter() {
                set.set_add(cx.vm(), state_value(cx.vm(), state));
            }
            set
        })
    }

    fn set_entries_size(&self) -> usize {
        self.states.borrow().len()
    }

    fn set_entries_contain(&self, value: Value) -> bool {
        self.has_state(&state_of_value(value))
    }
}

impl WritableSetlike for CustomStateSet {
    fn set_add(&self, cx: &BrandedCallContext<'_>, value: Value) {
        let state = state_of_value(value);
        if !self.has_state(&state) {
            self.states.borrow_mut().push(state);
            self.set_entries
                .for_each_live(cx.vm(), |set| set.set_add(cx.vm(), value));
        }
        self.invalidate_style();
    }

    fn set_remove(&self, cx: &BrandedCallContext<'_>, value: Value) -> bool {
        let state = state_of_value(value);
        let position = self.states.borrow().iter().position(|existing| *existing == state);
        if let Some(position) = position {
            self.states.borrow_mut().remove(position);
            self.set_entries.for_each_live(cx.vm(), |set| {
                set.set_remove(cx.vm(), value);
            });
        }
        self.invalidate_style();
        position.is_some()
    }

    fn set_clear(&self, cx: &BrandedCallContext<'_>) {
        self.states.borrow_mut().clear();
        self.set_entries.for_each_live(cx.vm(), |set| set.set_clear(cx.vm()));
        self.invalidate_style();
    }
}

/// A new, empty CustomStateSet of the element.
///
/// # Safety
///
/// `element` must be a live Element.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_custom_state_set_create(element: *mut c_void) -> *mut c_void {
    // SAFETY: The caller passes a live element.
    let vm = unsafe { vm_of_cell(element) };
    // SAFETY: The caller passes a live element.
    let element = unsafe { CppElement::from_raw(element) };
    cell_into_abi(allocate(vm, |_| CustomStateSet {
        states: RefCell::new(Vec::new()),
        element,
        set_entries: WorldEntries::default(),
    }))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_custom_state_set_has_state(set: &InterfaceCell, state: LentUtf16FlyString<'_>) -> bool {
    // NB: Selector matching asks this for every element with custom states, so the fly string is compared by its
    //     identity, without taking a reference to it.
    let state = state.raw_identity();
    set.implementation::<CustomStateSet>()
        .states
        .borrow()
        .iter()
        .any(|existing| existing.raw_identity() == state)
}

/// Calls `callback` with each state of the set, in insertion order, as a raw AK::Utf16FlyString that it lends.
///
/// # Safety
///
/// `context` must be valid for `callback`, which must not change the set.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_custom_state_set_for_each_state(
    set: &InterfaceCell,
    context: *mut c_void,
    callback: unsafe extern "C" fn(*mut c_void, usize),
) {
    for state in set.implementation::<CustomStateSet>().states.borrow().iter() {
        // SAFETY: The caller passes a context that is valid for the callback, and the state outlives the call.
        unsafe { callback(context, state.raw_identity()) };
    }
}
