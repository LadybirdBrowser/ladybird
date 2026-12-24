/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The submission value and the state of form-associated custom elements,
//! https://html.spec.whatwg.org/multipage/custom-elements.html#form-associated-custom-element

use core::cell::OnceCell;
use core::cell::RefCell;

use ak::Utf16String;
use libgc_api::Trace;

use crate::dom::bindings::main_thread_and_node;
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::dom::rare_extras::ensure_rare_extras;
use crate::dom::rare_extras::rare_extras;
use crate::dom::trace::InterfaceObjectRef;
use crate::dom::trace::WrappableMember;
use crate::stage::OnMainThread;

#[derive(Clone, Default)]
pub enum FormValue {
    #[default]
    Null,
    String(Utf16String),
    /// A File.
    File(InterfaceObjectRef),
    /// A FormData object that only the element references, whose entry list is the list of entries.
    Entries(InterfaceObjectRef),
}

#[derive(Default)]
enum FormValueMember {
    #[default]
    Null,
    String(Utf16String),
    File(WrappableMember),
    Entries(WrappableMember),
}

impl From<FormValue> for FormValueMember {
    fn from(value: FormValue) -> Self {
        let member = |object: InterfaceObjectRef| {
            let member = WrappableMember::null();
            member.set(object.cell());
            member
        };
        match value {
            FormValue::Null => Self::Null,
            FormValue::String(string) => Self::String(string),
            FormValue::File(file) => Self::File(member(file)),
            FormValue::Entries(form_data) => Self::Entries(member(form_data)),
        }
    }
}

impl FormValueMember {
    fn get(&self) -> FormValue {
        // SAFETY: The element traces the member, which From<FormValue> alone sets.
        let object =
            |member: &WrappableMember| unsafe { member.interface_object() }.expect("a form value holds its object");
        match self {
            Self::Null => FormValue::Null,
            Self::String(string) => FormValue::String(string.clone()),
            Self::File(file) => FormValue::File(object(file)),
            Self::Entries(form_data) => FormValue::Entries(object(form_data)),
        }
    }
}

#[derive(Default)]
struct FormValues {
    /// https://html.spec.whatwg.org/multipage/custom-elements.html#face-submission-value
    submission_value: RefCell<FormValueMember>,
    /// https://html.spec.whatwg.org/multipage/custom-elements.html#face-state
    state: RefCell<FormValueMember>,
}

#[derive(Default)]
pub(crate) struct FormValuesField(OnceCell<Box<FormValues>>);

// SAFETY: Visits the cells in place, in memory that the element owns, which only the setters below write while it
//         lives, never a finalizer or sweep callback, and never while a collection runs.
unsafe impl Trace for FormValuesField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        let Some(values) = self.0.get() else {
            return;
        };
        for value in [&values.submission_value, &values.state] {
            // SAFETY: See above.
            match unsafe { &*value.as_ptr() } {
                FormValueMember::Null | FormValueMember::String(_) => {}
                // SAFETY: See above.
                FormValueMember::File(cell) | FormValueMember::Entries(cell) => unsafe {
                    visitor.visit_owned_slots(cell);
                },
            }
        }
    }
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#face-submission-value
pub(crate) fn submission_value(element: NodeRef) -> FormValue {
    rare_extras(element)
        .and_then(|extras| extras.rarer()?.form_values.0.get())
        .map_or(FormValue::Null, |values| values.submission_value.borrow().get())
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#face-submission-value
pub fn set_face_submission_value(cx: impl OnMainThread, this: &NodeCell, value: FormValue) {
    ensure_form_values(cx, this).submission_value.replace(value.into());
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#face-state
pub fn set_face_state(cx: impl OnMainThread, this: &NodeCell, value: FormValue) {
    ensure_form_values(cx, this).state.replace(value.into());
}

fn ensure_form_values(cx: impl OnMainThread, this: &NodeCell) -> &FormValues {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    ensure_rare_extras(&mut main_thread, element)
        .ensure_rarer()
        .form_values
        .0
        .get_or_init(Box::default)
}
