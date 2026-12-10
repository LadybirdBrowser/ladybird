/*
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! ResizeObserverSize, https://drafts.csswg.org/resize-observer-1/#resizeobserversize

use libjs_rust::api::{Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use libweb_rust::dom::observer_geometry::BoxSize;

// https://drafts.csswg.org/resize-observer-1/#resizeobserversize
#[derive(Trace)]
pub(crate) struct ResizeObserverSize {
    #[gc(untraced)]
    size: BoxSize,
}

impl Wrappable for ResizeObserverSize {}

impl ResizeObserverSize {
    pub(crate) fn create(vm: &Vm, size: BoxSize) -> Ref<Self> {
        allocate(vm, |_| Self { size })
    }

    pub(crate) fn size(&self) -> BoxSize {
        self.size
    }

    // https://drafts.csswg.org/resize-observer-1/#dom-resizeobserversize-inlinesize
    pub(crate) fn inline_size(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.size.inline_size)
    }

    // https://drafts.csswg.org/resize-observer-1/#dom-resizeobserversize-blocksize
    pub(crate) fn block_size(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.size.block_size)
    }
}
