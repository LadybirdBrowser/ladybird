/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! TouchList, https://w3c.github.io/touch-events/#touchlist-interface

use libjs_rust::api::{Trace, Vm};

use super::touch::Touch;
use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;

// https://w3c.github.io/touch-events/#touchlist-interface
#[derive(Trace)]
pub(crate) struct TouchList {
    touches: Vec<Ref<Touch>>,
}

impl Wrappable for TouchList {}

impl TouchList {
    pub(crate) fn create(vm: &Vm, touches: &[Ref<Touch>]) -> Ref<Self> {
        allocate(vm, |_| Self {
            touches: touches.to_vec(),
        })
    }

    pub(crate) fn touches(&self) -> &[Ref<Touch>] {
        &self.touches
    }

    pub(crate) fn length(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(u32::try_from(self.touches.len()).unwrap_or(u32::MAX))
    }

    pub(crate) fn item(&self, _: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<Option<Ref<Touch>>> {
        Ok(usize::try_from(index)
            .ok()
            .and_then(|index| self.touches.get(index))
            .copied())
    }
}
