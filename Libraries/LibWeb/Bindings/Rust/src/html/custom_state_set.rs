/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CustomStateSet, https://html.spec.whatwg.org/multipage/custom-elements.html#customstateset

use core::ffi::c_void;

use ak::Utf16FlyString;
use libjs_rust::api::{Gc, PrimitiveString, Set, Trace, Value, Vm};
use libweb_rust::dom::bindings::OnMainThreadByContract;
use libweb_rust::html::custom_states;

use crate::bindings::cpp_cell::vm_of_cell;
use crate::bindings::interface::{Wrappable, allocate, cell_into_abi};
use crate::bindings::setlike::{Setlike, WorldEntries, WritableSetlike};
use crate::bindings::world::BrandedCallContext;
use crate::dom::element::CppElement;

/// The state of a value of the set, a JS string that the bindings converted the value to.
fn state_of_value(value: Value) -> Utf16FlyString {
    Utf16FlyString::from_utf16_string(value.as_string().utf16_string_in_place())
}

fn state_value(vm: &Vm, state: &Utf16FlyString) -> Value {
    Value::from_string(PrimitiveString::create_from_fly_string(vm, state))
}

// https://html.spec.whatwg.org/multipage/custom-elements.html#customstateset
// NB: The element keeps the set entries, see libweb_rust's html/custom_states.rs.
#[derive(Trace)]
pub(crate) struct CustomStateSet {
    element: CppElement,
    set_entries: WorldEntries<Set>,
}

impl Wrappable for CustomStateSet {}

impl CustomStateSet {
    /// The proof that the set's steps run on the main thread.
    fn on_main_thread(&self) -> OnMainThreadByContract {
        // SAFETY: This runs on the main thread.
        unsafe { OnMainThreadByContract::new() }
    }

    /// Publishes the states of the element, which script changed, to the style engine.
    fn invalidate_style(&self) {
        custom_states::custom_states_changed(self.on_main_thread(), self.element.cell());
    }
}

impl Setlike for CustomStateSet {
    fn set_entries(&self, cx: &BrandedCallContext<'_>) -> Gc<Set> {
        self.set_entries.get_or_create(cx, || {
            let set = Set::create(cx.vm(), cx.realm());
            for state in custom_states::custom_states(cx, self.element.cell()) {
                set.set_add(cx.vm(), state_value(cx.vm(), &state));
            }
            set
        })
    }

    fn set_entries_size(&self) -> usize {
        custom_states::custom_state_count(self.on_main_thread(), self.element.cell())
    }

    fn set_entries_contain(&self, value: Value) -> bool {
        custom_states::contains_custom_state(self.on_main_thread(), self.element.cell(), &state_of_value(value))
    }
}

impl WritableSetlike for CustomStateSet {
    fn set_add(&self, cx: &BrandedCallContext<'_>, value: Value) {
        if custom_states::add_custom_state(cx, self.element.cell(), state_of_value(value)) {
            self.set_entries
                .for_each_live(cx.vm(), |set| set.set_add(cx.vm(), value));
        }
        self.invalidate_style();
    }

    fn set_remove(&self, cx: &BrandedCallContext<'_>, value: Value) -> bool {
        let removed = custom_states::remove_custom_state(cx, self.element.cell(), &state_of_value(value));
        if removed {
            self.set_entries.for_each_live(cx.vm(), |set| {
                set.set_remove(cx.vm(), value);
            });
        }
        self.invalidate_style();
        removed
    }

    fn set_clear(&self, cx: &BrandedCallContext<'_>) {
        custom_states::clear_custom_states(cx, self.element.cell());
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
        element,
        set_entries: WorldEntries::default(),
    }))
}
