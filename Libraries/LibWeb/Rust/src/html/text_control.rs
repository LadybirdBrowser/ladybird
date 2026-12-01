/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The state that input and textarea elements keep as text controls,
//! https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#form-controls
//!
//! Both elements keep a TextControlCore, which C++ embeds in FormAssociatedTextControlElement, their second base after
//! HTMLElement, right after its table of virtual functions. It sits at the same offset in both, which lets the steps
//! here reach it without asking which of the two an element is.

use core::cell::Cell;
use core::ptr::NonNull;

use crate::dom::element_objects::HTML_ELEMENT_PAYLOAD_OFFSET;
use crate::dom::hooks;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::strings::StringField;
use crate::stage::MainThread;

/// The state of a text control that libweb_rust keeps, which C++ embeds in FormAssociatedTextControlElement.
#[repr(C)]
pub struct TextControlCore {
    /// The value of an input element, or the raw value of a textarea element.
    /// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-value
    /// https://html.spec.whatwg.org/multipage/form-elements.html#concept-textarea-raw-value
    pub value: StringField,
    /// The TEXT_CONTROL_*, INPUT_* and TEXT_AREA_* flags of the element.
    pub flags: Cell<u16>,
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-dirty
pub const TEXT_CONTROL_DIRTY_VALUE: u16 = 1 << 0;
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#user-validity
pub const TEXT_CONTROL_USER_VALIDITY: u16 = 1 << 1;
/// Whether a user edit, as opposed to a change made by a script, changed the value of the element last, which the
/// minlength and maxlength constraints apply to.
pub const TEXT_CONTROL_VALUE_WAS_LAST_CHANGED_BY_USER_EDIT: u16 = 1 << 2;
/// https://html.spec.whatwg.org/multipage/input.html#concept-input-checked
pub const INPUT_CHECKED: u16 = 1 << 3;
/// https://html.spec.whatwg.org/multipage/input.html#concept-input-checked-dirty-flag
pub const INPUT_DIRTY_CHECKEDNESS: u16 = 1 << 4;
/// https://html.spec.whatwg.org/multipage/input.html#concept-input-indeterminate
pub const INPUT_INDETERMINATE: u16 = 1 << 5;
/// Whether the API value of a textarea element differs from its raw value, which it does where the raw value holds a
/// CR.
pub const TEXT_AREA_API_VALUE_DIFFERS: u16 = 1 << 6;
/// Where the TextControlCore of an input or textarea element starts: after its HTMLElement base, and the pointer to the
/// table of virtual functions of its FormAssociatedTextControlElement base.
pub const TEXT_CONTROL_CORE_OFFSET: usize = HTML_ELEMENT_PAYLOAD_OFFSET + size_of::<usize>();

/// The core of `element`, an input or textarea element.
#[inline(always)]
pub(crate) fn text_control_core(element: &NodeRef) -> &TextControlCore {
    assert!(matches!(
        element.class_id(),
        NodeClassId::HTMLInputElement | NodeClassId::HTMLTextAreaElement
    ));
    // SAFETY: HTMLInputElement and HTMLTextAreaElement hold a TextControlCore at TEXT_CONTROL_CORE_OFFSET, which
    //         HTML/HTMLInputElement.cpp and HTML/HTMLTextAreaElement.cpp assert, and it lives for as long as the
    //         element does.
    unsafe {
        NonNull::from(element.cell())
            .cast::<u8>()
            .add(TEXT_CONTROL_CORE_OFFSET)
            .cast::<TextControlCore>()
            .as_ref()
    }
}

impl TextControlCore {
    #[inline(always)]
    pub(crate) fn has(&self, flag: u16) -> bool {
        self.flags.get() & flag != 0
    }

    #[inline(always)]
    pub(crate) fn set(&self, flag: u16, value: bool) {
        let flags = self.flags.get();
        self.flags.set(if value { flags | flag } else { flags & !flag });
    }

    /// The value, as a reference of its own to it.
    #[inline(always)]
    pub(crate) fn value(&self) -> ak::Utf16String {
        self.value.to_utf16_string()
    }

    /// Sets the value to `value`, and answers the value it replaced.
    #[inline(always)]
    pub(crate) fn replace_value(&self, value: ak::Utf16String) -> ak::Utf16String {
        // SAFETY: C++ holds a live AK::Utf16String in the field, and nothing borrows its code units across a call that
        //         sets the value.
        unsafe { self.value.replace(value) }
    }
}

/// Sets whether a user edit changed the value of `text_control` last to `value`, and restyles it where that changes,
/// as the minlength and maxlength constraints only apply to a value that a user edit changed last.
pub(crate) fn set_value_was_last_changed_by_user_edit(
    main_thread: &mut MainThread<'_>,
    text_control: NodeRef,
    value: bool,
) {
    let core = text_control_core(&text_control);
    if core.has(TEXT_CONTROL_VALUE_WAS_LAST_CHANGED_BY_USER_EDIT) == value {
        return;
    }
    core.set(TEXT_CONTROL_VALUE_WAS_LAST_CHANGED_BY_USER_EDIT, value);
    hooks::invalidate_style_after_validity_change(main_thread, text_control);
}
