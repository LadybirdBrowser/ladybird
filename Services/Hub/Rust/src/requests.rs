/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The UI can request search suggestions or submit a report. LibWebView resolves the engine and checks
//! report destinations. Each operation has a fixed HTTP policy and exposes just one response header.

use crate::connection::Service;
use crate::ipc_types::{HTTP_Header, Hub_RequestResponse};
use crate::rust_panic::abort_on_panic;
use ak::Span;
use libcore_rust::core_event_loop::CoreEventLoop;
use libipc_rust::wire::ByteString;
use libipc_rust::{EndpointMessage, Reply};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr::NonNull;
use std::rc::Rc;

/// cbindgen:ignore
#[repr(C)]
pub struct CppRequest {
    _private: [u8; 0],
}

unsafe extern "C" {
    pub fn hub_stop_request(request: *mut CppRequest);
    pub fn hub_release_request(request: *mut CppRequest);
}

#[repr(C)]
pub struct RequestOptions {
    method: Span<'static, u8>,
    include_credentials: bool,
    no_store: bool,
    response_header: Span<'static, u8>,
}

impl RequestOptions {
    pub(crate) fn suggestions() -> Self {
        Self {
            method: Span::new(b"GET"),
            include_credentials: true,
            // Caching the response would keep what was typed into the address bar on the disk.
            no_store: true,
            response_header: Span::new(b"Content-Type"),
        }
    }

    pub(crate) fn report() -> Self {
        Self {
            method: Span::new(b"POST"),
            include_credentials: false,
            no_store: true,
            response_header: Span::new(b"Retry-After"),
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn hub_is_report_header(name: Span<'_, u8>) -> bool {
    [b"Content-Type".as_slice(), b"X-Ladybird-Challenge", b"X-Ladybird-Nonce"]
        .iter()
        .any(|allowed| name.as_slice().eq_ignore_ascii_case(allowed))
}

struct Request {
    native: NonNull<CppRequest>,
    response_header: &'static [u8],
    reply: Option<Box<dyn FnOnce(Hub_RequestResponse)>>,
}

impl Drop for Request {
    fn drop(&mut self) {
        // SAFETY: Each successful start transfers one reference to the request.
        unsafe { hub_release_request(self.native.as_ptr()) };
    }
}

#[derive(Default)]
pub(crate) struct Requests(RefCell<HashMap<*mut CppRequest, Request>>);

impl Requests {
    fn take(&self, native: *mut CppRequest) -> Option<Request> {
        self.0.borrow_mut().remove(&native)
    }

    fn stop(&self, native: *mut CppRequest) {
        if let Some(request) = self.take(native) {
            // SAFETY: No callback can find this request anymore. Keep it alive until stop returns.
            unsafe { hub_stop_request(request.native.as_ptr()) };
        }
    }
}

impl Service {
    pub(crate) fn start_request<Response: EndpointMessage + 'static>(
        self: &Rc<Self>,
        options: RequestOptions,
        start: impl FnOnce(RequestOptions) -> *mut CppRequest,
        reply: Reply<Response>,
        respond: impl FnOnce(Hub_RequestResponse) -> Response + 'static,
    ) {
        let response_header = options.response_header.as_slice();
        let Some(native) = NonNull::new(start(options)) else {
            return;
        };
        let service = Rc::downgrade(self);
        reply.on_cancelled_local(move || {
            if let Some(service) = service.upgrade() {
                service.requests.stop(native.as_ptr());
            }
        });
        let request = Request {
            native,
            response_header,
            reply: Some(Box::new(move |response| reply.send(respond(response)))),
        };
        self.requests.0.borrow_mut().insert(native.as_ptr(), request);
    }
}

#[repr(C)]
pub struct Response<'a> {
    had_network_error: bool,
    has_code: bool,
    code: u32,
    has_header: bool,
    header: Span<'a, u8>,
    body: Span<'a, u8>,
}

#[unsafe(no_mangle)]
pub extern "C" fn hub_request_finished(service: &Service, native: *mut CppRequest, response: Response<'_>) {
    abort_on_panic(|| {
        let Some(mut request) = service.requests.take(native) else {
            return;
        };
        let mut response_headers = Vec::new();
        if response.has_header {
            response_headers.push(HTTP_Header {
                name: ByteString(request.response_header.to_vec()),
                value: ByteString(response.header.as_slice().to_vec()),
            });
        }
        request.reply.take().unwrap()(Hub_RequestResponse {
            had_network_error: response.had_network_error,
            response_code: response.has_code.then_some(response.code),
            headers: response_headers,
            body: ByteString(response.body.as_slice().to_vec()),
        });
        // The last reference must outlive the buffered request's own callback.
        CoreEventLoop::current().deferred_invoke_local(move || drop(request));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_report_headers_are_forwarded() {
        let allows = |name| hub_is_report_header(Span::new(name));
        assert!(allows(b"Content-Type"));
        assert!(allows(b"x-ladybird-challenge"));
        assert!(allows(b"X-LADYBIRD-NONCE"));
        assert!(!allows(b"X-Ladybird-Nonce-Extra"));
        assert!(!allows(b"Authorization"));
        assert!(!allows(b"Cookie"));
    }

    #[test]
    fn reports_and_suggestions_have_separate_http_policies() {
        let report = RequestOptions::report();
        assert_eq!(report.method.as_slice(), b"POST");
        assert!(report.no_store);
        assert!(!report.include_credentials);
        assert_eq!(report.response_header.as_slice(), b"Retry-After");

        let suggestions = RequestOptions::suggestions();
        assert_eq!(suggestions.method.as_slice(), b"GET");
        assert!(suggestions.no_store);
        assert!(suggestions.include_credentials);
        assert_eq!(suggestions.response_header.as_slice(), b"Content-Type");
    }
}
