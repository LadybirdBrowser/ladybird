/*
 * Copyright (c) 2024, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! ValidityState, https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#validitystate
//!
//! A ValidityState object is live: each getter asks libweb_rust what its element is suffering from right then, see
//! Rust/src/html/constraint_validation.rs.

use core::ffi::c_void;

use libjs_rust::api::{Trace, Vm};
use libweb_rust::dom::bindings::{
    self as dom_bindings, VALIDITY_ALL, VALIDITY_BAD_INPUT, VALIDITY_CUSTOM_ERROR, VALIDITY_PATTERN_MISMATCH,
    VALIDITY_RANGE_OVERFLOW, VALIDITY_RANGE_UNDERFLOW, VALIDITY_STEP_MISMATCH, VALIDITY_STOP_AT_FIRST,
    VALIDITY_TOO_LONG, VALIDITY_TOO_SHORT, VALIDITY_TYPE_MISMATCH, VALIDITY_VALUE_MISSING,
};
use libweb_rust::dom::node::NodeCell;

use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::{CallContext, WebIdlResult};

#[derive(Trace)]
pub(crate) struct ValidityState {
    /// The form-associated element whose validity states the object represents.
    element: DomNode,
}

impl Wrappable for ValidityState {}

impl ValidityState {
    pub(crate) fn create(vm: &Vm, element: DomNode) -> Ref<Self> {
        allocate(vm, |_| Self { element })
    }

    fn has_flag(&self, flag: u16) -> bool {
        // SAFETY: The object keeps its form-associated element alive, and the bindings run on the main thread.
        unsafe { dom_bindings::constraint_validation_validity_flags(self.element.cell(), flag) != 0 }
    }

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-validitystate-valuemissing
    pub(crate) fn value_missing(&self, _: &mut CallContext) -> WebIdlResult<bool> {
        Ok(self.has_flag(VALIDITY_VALUE_MISSING))
    }

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-validitystate-typemismatch
    pub(crate) fn type_mismatch(&self, _: &mut CallContext) -> WebIdlResult<bool> {
        Ok(self.has_flag(VALIDITY_TYPE_MISMATCH))
    }

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-validitystate-patternmismatch
    pub(crate) fn pattern_mismatch(&self, _: &mut CallContext) -> WebIdlResult<bool> {
        Ok(self.has_flag(VALIDITY_PATTERN_MISMATCH))
    }

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-validitystate-toolong
    pub(crate) fn too_long(&self, _: &mut CallContext) -> WebIdlResult<bool> {
        Ok(self.has_flag(VALIDITY_TOO_LONG))
    }

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-validitystate-tooshort
    pub(crate) fn too_short(&self, _: &mut CallContext) -> WebIdlResult<bool> {
        Ok(self.has_flag(VALIDITY_TOO_SHORT))
    }

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-validitystate-rangeunderflow
    pub(crate) fn range_underflow(&self, _: &mut CallContext) -> WebIdlResult<bool> {
        Ok(self.has_flag(VALIDITY_RANGE_UNDERFLOW))
    }

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-validitystate-rangeoverflow
    pub(crate) fn range_overflow(&self, _: &mut CallContext) -> WebIdlResult<bool> {
        Ok(self.has_flag(VALIDITY_RANGE_OVERFLOW))
    }

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-validitystate-stepmismatch
    pub(crate) fn step_mismatch(&self, _: &mut CallContext) -> WebIdlResult<bool> {
        Ok(self.has_flag(VALIDITY_STEP_MISMATCH))
    }

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-validitystate-badinput
    pub(crate) fn bad_input(&self, _: &mut CallContext) -> WebIdlResult<bool> {
        Ok(self.has_flag(VALIDITY_BAD_INPUT))
    }

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-validitystate-customerror
    pub(crate) fn custom_error(&self, _: &mut CallContext) -> WebIdlResult<bool> {
        Ok(self.has_flag(VALIDITY_CUSTOM_ERROR))
    }

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-validitystate-valid
    pub(crate) fn valid(&self, _: &mut CallContext) -> WebIdlResult<bool> {
        // SAFETY: The object keeps its form-associated element alive, and the bindings run on the main thread.
        Ok(unsafe {
            dom_bindings::constraint_validation_validity_flags(
                self.element.cell(),
                VALIDITY_ALL | VALIDITY_STOP_AT_FIRST,
            )
        } == 0)
    }
}

/// A new ValidityState object that represents the validity states of `element`, a form-associated element, for the
/// validity attribute of ElementInternals.
///
/// # Safety
///
/// The caller passes the live VM and a live form-associated element.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_validity_state_create(vm: &Vm, element: &NodeCell) -> *mut c_void {
    // SAFETY: Guaranteed by the caller.
    cell_into_abi(ValidityState::create(vm, unsafe { DomNode::from_cell(element) }))
}
