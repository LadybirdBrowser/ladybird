/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! FragmentDirective, https://wicg.github.io/scroll-to-text-fragment/#feature-detectability

use core::ffi::c_void;

use libjs_rust::api::{Trace, Vm};

use crate::bindings::interface::{Wrappable, allocate, cell_into_abi};

// https://wicg.github.io/scroll-to-text-fragment/#feature-detectability
#[derive(Trace)]
pub(crate) struct FragmentDirective;

impl Wrappable for FragmentDirective {}

/// A new FragmentDirective.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_fragment_directive_create() -> *mut c_void {
    let vm = Vm::of_this_thread();
    cell_into_abi(allocate(vm, |_| FragmentDirective))
}
