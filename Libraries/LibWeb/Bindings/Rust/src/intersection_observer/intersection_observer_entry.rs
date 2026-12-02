/*
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! IntersectionObserverEntry, https://w3c.github.io/IntersectionObserver/#intersectionobserverentry

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{Gc, Object, Trace};

use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::dom_node::wrap_wrappable;
use crate::bindings::interface::{Ref, Wrappable, implementation_if_wrapper};
use crate::bindings::{CallContext, WebIdlResult};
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
    is_intersecting: bool,

    // https://www.w3.org/TR/intersection-observer/#dom-intersectionobserverentry-intersectionratio
    #[gc(untraced)]
    intersection_ratio: f64,

    // https://www.w3.org/TR/intersection-observer/#dom-intersectionobserverentry-target
    target: CppCell,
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

    pub(crate) fn time(&self, _: &mut CallContext) -> WebIdlResult<f64> {
        Ok(self.time)
    }

    pub(crate) fn root_bounds(&self, _: &mut CallContext) -> WebIdlResult<Option<Ref<DOMRectReadOnly>>> {
        Ok(self.root_bounds)
    }

    pub(crate) fn bounding_client_rect(&self, _: &mut CallContext) -> WebIdlResult<Ref<DOMRectReadOnly>> {
        Ok(self.bounding_client_rect)
    }

    pub(crate) fn intersection_rect(&self, _: &mut CallContext) -> WebIdlResult<Ref<DOMRectReadOnly>> {
        Ok(self.intersection_rect)
    }

    pub(crate) fn is_intersecting(&self, _: &mut CallContext) -> WebIdlResult<bool> {
        Ok(self.is_intersecting)
    }

    pub(crate) fn intersection_ratio(&self, _: &mut CallContext) -> WebIdlResult<f64> {
        Ok(self.intersection_ratio)
    }

    pub(crate) fn target(&self, cx: &mut CallContext) -> WebIdlResult<CppInterface> {
        let target = NonNull::new(self.target.as_ptr()).expect("an entry has a target");
        // SAFETY: The entry keeps its target alive, an Element, which is a Bindings::GCAllocatedWrappable.
        Ok(unsafe { CppInterface::from_wrapper(wrap_wrappable(cx, target)) })
    }
}

/// The target of the entry that the object wraps, and whether the entry is intersecting, for the callback of the lazy
/// load intersection observer, which C++ implements.
#[unsafe(no_mangle)]
pub extern "C" fn web_intersection_observer_entry_of_wrapper(
    object: *mut c_void,
    is_intersecting: &mut bool,
) -> *mut c_void {
    // SAFETY: C++ passes a live object.
    let object = unsafe { Gc::<Object>::from_non_null(NonNull::new(object.cast()).expect("C++ passes an object")) };
    let entry = implementation_if_wrapper::<IntersectionObserverEntry>(object)
        .expect("the callback is invoked with IntersectionObserverEntry objects");
    *is_intersecting = entry.is_intersecting;
    entry.target.as_ptr()
}
