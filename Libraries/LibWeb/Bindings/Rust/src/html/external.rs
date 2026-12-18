/*
 * Copyright (c) 2026, Reimar Pihl Browa <mail@reim.ar>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! External, https://html.spec.whatwg.org/multipage/obsolete.html#external

use libjs_rust::api::{Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;

// https://html.spec.whatwg.org/multipage/obsolete.html#external
#[derive(Trace)]
pub(crate) struct External;

impl Wrappable for External {}

impl External {
    pub(crate) fn create(vm: &Vm) -> Ref<Self> {
        allocate(vm, |_| External)
    }

    // https://html.spec.whatwg.org/multipage/obsolete.html#dom-external-addsearchprovider
    pub(crate) fn add_search_provider(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // Do nothing
        Ok(())
    }

    // https://html.spec.whatwg.org/multipage/obsolete.html#dom-external-issearchproviderinstalled
    pub(crate) fn is_search_provider_installed(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // Do nothing
        Ok(())
    }
}
