/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! NavigationPreloadManager, https://w3c.github.io/ServiceWorker/#navigationpreloadmanager

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, Must, PropertyKey, Realm, Trace, Value, Vm};

use crate::bindings::conversions::{ByteString, ToJs};
use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::bindings::interface::{
    Ref, Wrappable, allocate, create_dictionary_object, set_dictionary_member,
    with_temporary_execution_context_and_callbacks,
};
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::bindings::world::with_call_context;
use crate::bindings::world::{self, BrandedCallContext, StoredPromise};
use crate::bindings::{Exception, WebIdlResult};
use crate::service_worker::service_worker_container::{
    ServiceWorkerRequestKind, add_pending_request, take_pending_request,
};

unsafe extern "C" {
    /// Asks the Hub to run the operation on the registration's navigation preload state.
    fn web_service_worker_request_navigation_preload(
        settings_object: *mut c_void,
        request_id: u64,
        registration_id: u64,
        operation: u8,
        header_value: ak::Span<'_, u8>,
    );

    /// The longest navigation preload header value that a registration can have, once normalized.
    fn web_service_worker_max_navigation_preload_header_value_length() -> usize;
}

/// In the order of Web::ServiceWorker::ServiceWorkerNavigationPreloadOperation, whose underlying value C++ takes.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum NavigationPreloadOperation {
    Enable,
    Disable,
    SetHeaderValue,
    GetState,
}

/// The dictionary NavigationPreloadState of ServiceWorker/NavigationPreloadManager.idl, whose members the bindings
/// convert.
pub(crate) struct NavigationPreloadState {
    pub(crate) enabled: bool,
    pub(crate) header_value: Option<ByteString>,
}

// https://w3c.github.io/ServiceWorker/#navigationpreloadmanager
#[derive(Trace)]
pub(crate) struct NavigationPreloadManager {
    realm: Gc<Realm>,
    #[gc(untraced)]
    registration_id: u64,
}

impl Wrappable for NavigationPreloadManager {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.realm)
    }
}

// https://fetch.spec.whatwg.org/#http-whitespace-byte
fn is_http_whitespace_byte(byte: u8) -> bool {
    matches!(byte, b'\t' | b'\n' | b'\r' | b' ')
}

impl NavigationPreloadManager {
    pub(crate) fn create(vm: &Vm, realm: Gc<Realm>, registration_id: u64) -> Ref<Self> {
        allocate(vm, |_| Self { realm, registration_id })
    }

    fn request(&self, vm: &Vm, operation: NavigationPreloadOperation, header_value: &[u8]) -> StoredPromise {
        // 1. Let promise be a new promise.
        let promise = StoredPromise::create(vm, self.realm);

        // 2. Run the following steps in parallel:
        // NB: The Hub holds the registration, and runs the steps.
        let kind = if operation == NavigationPreloadOperation::GetState {
            ServiceWorkerRequestKind::NavigationPreloadState
        } else {
            ServiceWorkerRequestKind::NavigationPreloadUpdate
        };
        let request_id = add_pending_request(vm, promise, kind);
        // SAFETY: The realm is live, and the header value is lent for the call.
        unsafe {
            web_service_worker_request_navigation_preload(
                settings_object_of_realm(Vm::of_this_thread(), self.realm).as_ptr(),
                request_id,
                self.registration_id,
                operation as u8,
                ak::Span::new(header_value),
            );
        }

        // 3. Return promise.
        promise
    }

    // https://w3c.github.io/ServiceWorker/#dom-navigationpreloadmanager-enable
    pub(crate) fn enable<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Promise<'w>> {
        Ok(self.request(cx.vm(), NavigationPreloadOperation::Enable, &[]).load(cx))
    }

    // https://w3c.github.io/ServiceWorker/#dom-navigationpreloadmanager-disable
    pub(crate) fn disable<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Promise<'w>> {
        Ok(self.request(cx.vm(), NavigationPreloadOperation::Disable, &[]).load(cx))
    }

    // https://w3c.github.io/ServiceWorker/#dom-navigationpreloadmanager-setheadervalue
    pub(crate) fn set_header_value<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        value: ByteString,
    ) -> WebIdlResult<world::Promise<'w>> {
        // AD-HOC: Step 2 runs before step 1, matching other engines. A value is then rejected for an HTTP newline byte
        //         that normalizing would remove.
        // 2. If value is not a header value, return a promise rejected with a TypeError.
        // https://fetch.spec.whatwg.org/#header-value
        // A header value is a byte sequence that matches the following conditions:
        // - Has no leading or trailing HTTP tab or space bytes.
        // - Contains no 0x00 (NUL) or HTTP newline bytes.
        // NB: Step 1 removes the leading and trailing HTTP tab or space bytes.
        let bytes = value.as_bytes();
        if bytes.iter().any(|byte| matches!(byte, 0x00 | b'\n' | b'\r')) {
            return Ok(StoredPromise::create_rejected_with_exception(
                cx.vm(),
                self.realm,
                Exception::TypeError(Utf16String::from_utf8("The value is not a header value")),
            )
            .load(cx));
        }

        // 1. Let value be the result of normalizing value.
        // https://fetch.spec.whatwg.org/#concept-header-value-normalize
        // To normalize a byte sequence potentialValue, remove any leading and trailing HTTP whitespace bytes from
        // potentialValue.
        let start = bytes.iter().position(|byte| !is_http_whitespace_byte(*byte));
        let end = bytes.iter().rposition(|byte| !is_http_whitespace_byte(*byte));
        let value = match (start, end) {
            (Some(start), Some(end)) => &bytes[start..=end],
            _ => &[],
        };

        // AD-HOC: A value longer than a registration can have is rejected with a TypeError, before the Hub is asked.
        // SAFETY: The function returns a constant.
        if value.len() > unsafe { web_service_worker_max_navigation_preload_header_value_length() } {
            return Ok(StoredPromise::create_rejected_with_exception(
                cx.vm(),
                self.realm,
                Exception::TypeError(Utf16String::from_utf8(
                    "The value is longer than a navigation preload header value can be",
                )),
            )
            .load(cx));
        }

        Ok(self
            .request(cx.vm(), NavigationPreloadOperation::SetHeaderValue, value)
            .load(cx))
    }

    // https://w3c.github.io/ServiceWorker/#dom-navigationpreloadmanager-getstate
    pub(crate) fn get_state<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Promise<'w>> {
        Ok(self
            .request(cx.vm(), NavigationPreloadOperation::GetState, &[])
            .load(cx))
    }
}

#[derive(Trace)]
struct NavigationPreloadAnswer {
    promise: StoredPromise,
    #[gc(untraced)]
    is_state_request: bool,
    #[gc(untraced)]
    state: Option<(bool, Vec<u8>)>,
}

static NAVIGATION_PRELOAD_ANSWER_CLASS: EmbedderClass<NavigationPreloadAnswer> =
    EmbedderClass::new("NavigationPreloadAnswer");

impl EmbedderValue for NavigationPreloadAnswer {
    const CLASS: &'static EmbedderClass<Self> = &NAVIGATION_PRELOAD_ANSWER_CLASS;
}

pub(crate) fn navigation_preload_settled(vm: &Vm, request_id: u64, state: Option<(bool, Vec<u8>)>) {
    let (request, is_state_request) = if let Some((request, _)) =
        take_pending_request(vm, request_id, ServiceWorkerRequestKind::NavigationPreloadUpdate)
    {
        (request, false)
    } else if let Some((request, _)) =
        take_pending_request(vm, request_id, ServiceWorkerRequestKind::NavigationPreloadState)
    {
        (request, true)
    } else {
        return;
    };
    let promise = request.promise;
    let answer = NAVIGATION_PRELOAD_ANSWER_CLASS.allocate(vm, |_| NavigationPreloadAnswer {
        promise,
        is_state_request,
        state,
    });

    queue_a_global_task(
        vm,
        promise.realm().global_object(),
        TaskSource::DOMManipulation,
        answer,
        |vm, answer: Gc<EmbedderCell<NavigationPreloadAnswer>>| {
            let realm = answer.promise.realm();
            with_temporary_execution_context_and_callbacks(realm, || {
                let Some((enabled, header_value)) = answer.state.clone() else {
                    answer.promise.reject_with_exception(
                        vm,
                        Exception::Dom(
                            "InvalidStateError",
                            Utf16String::from_utf8("The registration has no active worker or was unregistered"),
                        ),
                    );
                    return;
                };
                if !answer.is_state_request {
                    answer.promise.resolve(vm, world::Value::UNDEFINED);
                    return;
                }

                with_call_context(vm, realm, |cx| {
                    let state = create_dictionary_object(cx);
                    let members = [
                        ("enabled", Value::from_bool(enabled)),
                        ("headerValue", Utf16String::from_latin1(&header_value).to_js(cx).must()),
                    ];
                    for (name, value) in members {
                        set_dictionary_member(cx, state, &PropertyKey::from_utf8(name), value).must();
                    }
                    answer.promise.resolve(vm, Value::from_object(state));
                });
            });
        },
    );
}
