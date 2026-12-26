/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::rc::Rc;

use libwebcommon_rust::html::cross_process_id::CrossProcessId;

use crate::dom::node_core::{OptionalBytesField, OptionalField, RefPtrField, lend_until_set};

pub type DirectiveStateField = RefPtrField<DirectiveState>;
pub type OptionalCrossProcessIdField = OptionalField<CrossProcessId>;

/// https://wicg.github.io/scroll-to-text-fragment/#the-fragment-directive
// Directive state holds the value of the fragment directive at the time the session history entry
// was created and is used to invoke directives, such as text highlighting, whenever the entry is
// traversed.
#[repr(C)]
pub struct DirectiveState {
    // value, the fragment directive ASCII string or null, initially null.
    value: OptionalBytesField,

    // AD-HOC: Preserve object identity when entries cross process boundaries.
    // NB: A same-document navigation's new directive state has none until the Hub is told of it.
    cross_process_id: OptionalCrossProcessIdField,
}

const _: () = assert!(size_of::<DirectiveState>() == 32);

impl DirectiveState {
    pub fn create(cross_process_id: Option<CrossProcessId>, value: Option<Vec<u8>>) -> Rc<Self> {
        let directive_state = Self {
            value: OptionalBytesField::default(),
            cross_process_id: OptionalCrossProcessIdField::none(),
        };
        directive_state.value.set(value.map(Rc::new));
        directive_state.cross_process_id.set(cross_process_id);
        Rc::new(directive_state)
    }

    /// https://wicg.github.io/scroll-to-text-fragment/#directive-state-value
    pub fn value(&self) -> Option<Rc<Vec<u8>>> {
        self.value.get()
    }
}

/// The caller takes the reference.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_directive_state_create() -> *const DirectiveState {
    Rc::into_raw(DirectiveState::create(None, None))
}

/// # Safety
///
/// `directive_state` must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_directive_state_ref(directive_state: *const DirectiveState) {
    // SAFETY: Guaranteed by the caller.
    unsafe { Rc::increment_strong_count(directive_state) };
}

/// # Safety
///
/// As for [`rust_html_directive_state_ref`], and the caller gives up a reference.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_directive_state_unref(directive_state: *const DirectiveState) {
    // SAFETY: Guaranteed by the caller.
    unsafe { Rc::decrement_strong_count(directive_state) };
}

/// Lends the value until it is set, and answers whether it is non-null.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_directive_state_value(
    directive_state: &DirectiveState,
    out_value: &mut ak::Span<'static, u8>,
) -> bool {
    let Some(value) = directive_state.value.get() else {
        return false;
    };
    // SAFETY: The directive state holds the value until it is set.
    *out_value = unsafe { lend_until_set(&value) };
    true
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_directive_state_set_value(
    directive_state: &DirectiveState,
    value: Option<&ak::Span<'_, u8>>,
) {
    directive_state
        .value
        .set(value.map(|value| Rc::new(value.as_slice().to_vec())));
}
