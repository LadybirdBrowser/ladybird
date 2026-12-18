/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! UserActivation, https://html.spec.whatwg.org/multipage/interaction.html#the-useractivation-interface

use libjs_rust::api::{Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::global_object::CppWindow;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;

// https://html.spec.whatwg.org/multipage/interaction.html#useractivation
#[derive(Trace)]
pub(crate) struct UserActivation {
    window: CppWindow,
}

impl Wrappable for UserActivation {}

impl UserActivation {
    // https://html.spec.whatwg.org/multipage/interaction.html#dom-useractivation-hasbeenactive
    pub(crate) fn has_been_active(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // The hasBeenActive getter steps are to return true if this's relevant global object has sticky activation, and false otherwise.
        Ok(self.window.has_sticky_activation())
    }

    // https://html.spec.whatwg.org/multipage/interaction.html#dom-useractivation-isactive
    pub(crate) fn is_active(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // The isActive getter steps are to return true if this's relevant global object has transient activation, and false otherwise.
        Ok(self.window.has_transient_activation())
    }
}

impl UserActivation {
    /// A new UserActivation of the Window.
    pub(crate) fn create(vm: &Vm, window: CppWindow) -> Ref<Self> {
        allocate(vm, |_| UserActivation { window })
    }
}
