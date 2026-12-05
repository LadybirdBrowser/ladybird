/*
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! IntersectionObserverEntry, https://w3c.github.io/IntersectionObserver/#intersectionobserverentry

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{Must, NativeFunction, PropertyKey, Trace, Value, length_of_array_like};

use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::dom_node::wrap_wrappable;
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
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

unsafe extern "C" {
    /// Processes the entry of the lazy load intersection observer of the DOM::Document for the DOM::Element.
    fn web_dom_document_process_lazy_load_intersection_observer_entry(
        document: *mut c_void,
        target: *mut c_void,
        is_intersecting: bool,
    );

    /// A new WebIDL::CallbackType of the object, whose callback context is the settings object.
    fn web_bindings_create_callback_with_context(callable: *mut c_void, callback_context: *mut c_void) -> *mut c_void;
}

/// The callback of the lazy load intersection observer of the document, for C++: a WebIDL::CallbackType of a built-in
/// function in the realm of the document's relevant settings object, which is its callback context.
/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#lazy-load-intersection-observer
#[unsafe(no_mangle)]
pub extern "C" fn web_intersection_observer_create_lazy_load_callback(
    document: &LentCppCell<cpp_class::Document>,
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
) -> *mut c_void {
    let vm = settings_object.vm();
    let settings_object = CppEnvironmentSettingsObject::from_lent(settings_object);
    // The callback is these steps, with arguments entries and observer:
    let function = NativeFunction::create_with_name(
        vm,
        settings_object.realm(),
        &Default::default(),
        CppCell::from_lent(document),
        |vm, document| {
            let entries = vm.argument(0).as_object();
            let length = u32::try_from(length_of_array_like(vm, &entries).must()).expect("the entries fit an array");

            // 1. For each entry in entries:
            for index in 0..length {
                let entry = entries
                    .get_without_side_effects(vm, &PropertyKey::from(index))
                    .as_object();
                let entry = implementation_if_wrapper::<IntersectionObserverEntry>(entry)
                    .expect("the callback is invoked with IntersectionObserverEntry objects");
                // SAFETY: The function keeps the document alive, and the entry keeps its target alive.
                unsafe {
                    web_dom_document_process_lazy_load_intersection_observer_entry(
                        document.as_ptr(),
                        entry.target.as_ptr(),
                        entry.is_intersecting,
                    );
                }
            }
            Ok(Value::UNDEFINED)
        },
    );
    // SAFETY: The function and the settings object are live, and LibWeb returns a live callback.
    unsafe { web_bindings_create_callback_with_context(function.as_ptr().cast(), settings_object.as_ptr()) }
}
