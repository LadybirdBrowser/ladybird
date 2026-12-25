/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Origin, https://html.spec.whatwg.org/multipage/browsers.html#the-origin-interface

use ak::Utf16String;
use core::ptr::NonNull;

use libjs_rust::api::{Trace, Value, is_host_instance_of, wrappable_of};
use liburl_rust::origin::{OpaqueOriginKind, Origin as OriginValue};
use liburl_rust::{BasicParseOptions, basic_parse};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::node_class::NodeClassId;

use super::url::URL;
use crate::bindings::conversions::{to_dom_string, window_proxy_cell, window_proxy_from_object};
use crate::bindings::dom_event_target::{DomEventTarget, web_bindings_window_of_window_proxy};
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Interface, Ref, Wrappable, allocate, implementation_of};
use crate::bindings::world::{self, BrandedCallContext};
use crate::bindings::{Exception, WebIdlResult};
use crate::html::message_event::MessageEvent;
use crate::html::window_or_worker_global_scope;
use crate::service_worker::extendable_message_event::ExtendableMessageEvent;

#[derive(Trace)]
pub(crate) struct Origin {
    // https://html.spec.whatwg.org/multipage/browsers.html#concept-origin-origin
    // Origin objects have an associated origin, which holds an origin.
    #[gc(untraced)]
    origin: OriginValue,
}

impl Wrappable for Origin {}

impl Origin {
    // https://html.spec.whatwg.org/multipage/browsers.html#dom-origin-constructor
    pub(crate) fn construct(_: &BrandedCallContext<'_>) -> WebIdlResult<Self> {
        // The new Origin() constructor steps are to set this's origin to a unique opaque origin.
        Ok(Self {
            origin: OriginValue::new_opaque(OpaqueOriginKind::Standard),
        })
    }

    // https://html.spec.whatwg.org/multipage/browsers.html#dom-origin-from
    pub(crate) fn from<'w>(cx: &mut BrandedCallContext<'w>, value: world::Value<'w>) -> WebIdlResult<Ref<Self>> {
        let value = value.raw();
        // 1. If value is a platform object:
        //     1. Let origin be the result of executing value's extract an origin operation.
        //     2. If origin is not null, then return a new Origin object whose origin is origin.
        if let Some(origin) = extract_an_origin(cx, value) {
            return Ok(allocate(cx.vm(), |_| Self { origin }));
        }

        // 2. If value is a string:
        if value.is_string() {
            // 1. Let parsedURL be the result of basic URL parsing value.
            let string = to_dom_string(cx.vm(), value)?;
            let parsed_url = basic_parse(string.as_units(), BasicParseOptions::new());

            // 2. If parsedURL is not failure, then return a new Origin object whose origin is set to parsedURL's
            //    origin.
            if let Some(parsed_url) = parsed_url {
                let origin = parsed_url.origin();
                return Ok(allocate(cx.vm(), |_| Self { origin }));
            }
        }

        // 3. Throw a TypeError.
        Err(Exception::TypeError(Utf16String::from_utf8(
            "Value is not a valid Origin",
        )))
    }

    // https://html.spec.whatwg.org/multipage/browsers.html#dom-origin-opaque
    pub(crate) fn opaque(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // The opaque getter steps are to return true if this's origin is an opaque origin; otherwise false.
        Ok(self.origin.is_opaque())
    }

    // https://html.spec.whatwg.org/multipage/browsers.html#dom-origin-issameorigin
    pub(crate) fn is_same_origin(&self, _: &BrandedCallContext<'_>, other: Ref<Self>) -> WebIdlResult<bool> {
        // The isSameOrigin(other) method steps are to return true if this's origin is same origin with other's
        // origin; otherwise false.
        Ok(self.origin.is_same_origin(&other.origin))
    }

    // https://html.spec.whatwg.org/multipage/browsers.html#dom-origin-issamesite
    pub(crate) fn is_same_site(&self, _: &BrandedCallContext<'_>, other: Ref<Self>) -> WebIdlResult<bool> {
        // The isSameSite(other) method steps are to return true if this's origin is same site with other's origin;
        // otherwise false.
        Ok(self.origin.is_same_site(&other.origin))
    }
}

// https://html.spec.whatwg.org/multipage/browsers.html#extract-an-origin
fn extract_an_origin(cx: &BrandedCallContext<'_>, value: Value) -> Option<OriginValue> {
    if !value.is_object() {
        return None;
    }
    let object = value.as_object();

    // Objects implementing the Origin interface's extract an origin steps are to return this's origin.
    if is_host_instance_of(&object, Origin::wrapper_class()) {
        return Some(implementation_of::<Origin>(object).origin.clone());
    }
    if is_host_instance_of(&object, URL::wrapper_class()) {
        return Some(implementation_of::<URL>(object).extract_an_origin());
    }
    if is_host_instance_of(&object, MessageEvent::wrapper_class()) {
        return implementation_of::<MessageEvent>(object).extract_an_origin();
    }
    if is_host_instance_of(&object, ExtendableMessageEvent::wrapper_class()) {
        return implementation_of::<ExtendableMessageEvent>(object).extract_an_origin();
    }

    if let Some(element) = DomNode::of_wrapper(&object, NodeClassId::Element) {
        return dom_bindings::element_extract_an_origin(cx, element.cell());
    }

    // NB: IDL only ever sees a WindowProxy, but its Window extracts the origin.
    let wrappable = match window_proxy_from_object(object) {
        Some(window_proxy) => {
            // SAFETY: The WindowProxy is live.
            NonNull::new(unsafe { web_bindings_window_of_window_proxy(window_proxy_cell(window_proxy)) })
                .map(NonNull::cast)
        }
        None => wrappable_of(&object),
    }?;

    // SAFETY: The object that the wrappable is the implementation of keeps it alive.
    let global_scope = unsafe { DomEventTarget::global_scope_of_wrappable(cx.vm(), wrappable) }?;
    window_or_worker_global_scope::extract_an_origin(&global_scope, cx.vm())
}
