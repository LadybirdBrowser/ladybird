/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! FragmentDirective, https://wicg.github.io/scroll-to-text-fragment/#feature-detectability

use libjs_rust::api::{Trace, Vm};

use crate::bindings::interface::{Ref, Wrappable, allocate};

// https://wicg.github.io/scroll-to-text-fragment/#feature-detectability
#[derive(Trace)]
pub(crate) struct FragmentDirective;

impl Wrappable for FragmentDirective {}

impl FragmentDirective {
    pub(crate) fn create(vm: &Vm) -> Ref<Self> {
        allocate(vm, |_| FragmentDirective)
    }
}
