/*
 * Copyright (c) 2026, Reimar Pihl Browa <mail@reim.ar>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! External, https://html.spec.whatwg.org/multipage/obsolete.html#external

use core::ffi::c_void;

use libjs_rust::api::{Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Wrappable, allocate, cell_into_abi};
use crate::bindings::world::BrandedCallContext;

// https://html.spec.whatwg.org/multipage/obsolete.html#external
#[derive(Trace)]
pub(crate) struct External;

impl Wrappable for External {}

impl External {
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

/// A new External.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_external_create() -> *mut c_void {
    let vm = Vm::of_this_thread();
    cell_into_abi(allocate(vm, |_| External))
}
