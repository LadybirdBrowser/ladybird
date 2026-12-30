/*
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! IntersectionObserverEntry, https://w3c.github.io/IntersectionObserver/#intersectionobserverentry

use core::ptr::NonNull;

use libjs_rust::api::Trace;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::dom_node::wrap_wrappable;
use crate::bindings::interface::{Ref, Wrappable};
use crate::bindings::world::BrandedCallContext;
use crate::geometry::dom_rect_read_only::DOMRectReadOnly;

// https://w3c.github.io/IntersectionObserver/#intersectionobserverentry
#[derive(Trace)]
pub(crate) struct IntersectionObserverEntry {
    // https://www.w3.org/TR/intersection-observer/#dom-intersectionobserverentry-time
    #[gc(untraced)]
    time: f64,

    // https://www.w3.org/TR/intersection-observer/#dom-intersectionobserverentry-rootbounds
    root_bounds: Option<Ref<DOMRectReadOnly>>,

    // https://www.w3.org/TR/intersection-observer/#dom-intersectionobserverentry-boundingclientrect
    bounding_client_rect: Ref<DOMRectReadOnly>,

    // https://www.w3.org/TR/intersection-observer/#dom-intersectionobserverentry-intersectionrect
    intersection_rect: Ref<DOMRectReadOnly>,

    // https://www.w3.org/TR/intersection-observer/#dom-intersectionobserverentry-isintersecting
    #[gc(untraced)]
    pub(super) is_intersecting: bool,

    // https://www.w3.org/TR/intersection-observer/#dom-intersectionobserverentry-intersectionratio
    #[gc(untraced)]
    intersection_ratio: f64,

    // https://www.w3.org/TR/intersection-observer/#dom-intersectionobserverentry-target
    pub(super) target: CppCell,
}

impl Wrappable for IntersectionObserverEntry {}

impl IntersectionObserverEntry {
    pub(crate) fn new(
        time: f64,
        root_bounds: Option<Ref<DOMRectReadOnly>>,
        bounding_client_rect: Ref<DOMRectReadOnly>,
        intersection_rect: Ref<DOMRectReadOnly>,
        is_intersecting: bool,
        intersection_ratio: f64,
        target: CppCell,
    ) -> Self {
        Self {
            time,
            root_bounds,
            bounding_client_rect,
            intersection_rect,
            is_intersecting,
            intersection_ratio,
            target,
        }
    }

    pub(crate) fn time(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.time)
    }

    pub(crate) fn root_bounds(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<DOMRectReadOnly>>> {
        Ok(self.root_bounds)
    }

    pub(crate) fn bounding_client_rect(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMRectReadOnly>> {
        Ok(self.bounding_client_rect)
    }

    pub(crate) fn intersection_rect(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMRectReadOnly>> {
        Ok(self.intersection_rect)
    }

    pub(crate) fn is_intersecting(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.is_intersecting)
    }

    pub(crate) fn intersection_ratio(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.intersection_ratio)
    }

    pub(crate) fn target(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
        let target = NonNull::new(self.target.as_ptr()).expect("an entry has a target");
        // SAFETY: The entry keeps its target alive, an Element, which is a Bindings::GCAllocatedWrappable.
        Ok(unsafe { CppInterface::from_wrapper(wrap_wrappable(cx, target)) })
    }
}
