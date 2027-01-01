/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Responses, https://fetch.spec.whatwg.org/#responses

use core::cell::RefCell;
use std::rc::Rc;

use libhttp_rust::header_list::HeaderList;
use liburl_rust::Url;

use crate::Embedder;

// NB: The values of these enumerations are those of the enumerations of LibFetch's C++ response, which the C++ code
//     that converts responses checks.

/// https://fetch.spec.whatwg.org/#concept-response-type
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResponseType {
    Basic = 0,
    Cors = 1,
    Default = 2,
    Error = 3,
    Opaque = 4,
    OpaqueRedirect = 5,
}

/// https://fetch.spec.whatwg.org/#concept-response-cache-state
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheState {
    Local = 0,
    Validated = 1,
}

/// https://fetch.spec.whatwg.org/#response-redirect-taint
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RedirectTaint {
    SameOrigin = 0,
    SameSite = 1,
    CrossSite = 2,
}

/// https://fetch.spec.whatwg.org/#concept-response
///
/// NB: The body info, the service worker timing info and the navigation timing allow values list of a response are
///     not part of the record. Only LibFetch's C++ fetch engine reads them, from its own responses: the engine sets the
///     body sizes once the body has been delivered, which is after a record of the response has been made.
pub struct Response<E: Embedder> {
    /// https://fetch.spec.whatwg.org/#concept-response-type
    pub r#type: ResponseType,

    /// https://fetch.spec.whatwg.org/#concept-response-aborted
    pub aborted: bool,

    /// https://fetch.spec.whatwg.org/#concept-response-url-list
    pub url_list: Vec<Url>,

    /// https://fetch.spec.whatwg.org/#concept-response-status
    pub status: u16,

    /// https://fetch.spec.whatwg.org/#concept-response-status-message
    pub status_message: Vec<u8>,

    /// https://fetch.spec.whatwg.org/#concept-response-header-list
    /// NB: The Headers object of a Response object shares it. A filtered response that hides no header of its internal
    ///     response shares the header list of its internal response, which nothing changes while they share it.
    pub header_list: Rc<RefCell<HeaderList>>,

    /// https://fetch.spec.whatwg.org/#concept-response-body
    pub body: Option<E::Body>,

    /// https://fetch.spec.whatwg.org/#concept-response-cache-state
    pub cache_state: Option<CacheState>,

    /// https://fetch.spec.whatwg.org/#concept-response-cors-exposed-header-name-list
    pub cors_exposed_header_name_list: Vec<Vec<u8>>,

    /// https://fetch.spec.whatwg.org/#concept-response-range-requested-flag
    pub range_requested: bool,

    /// https://fetch.spec.whatwg.org/#response-request-includes-credentials
    pub request_includes_credentials: bool,

    /// https://fetch.spec.whatwg.org/#concept-response-timing-allow-passed
    pub timing_allow_passed: bool,

    /// https://fetch.spec.whatwg.org/#response-redirect-taint
    pub redirect_taint: RedirectTaint,

    /// AD-HOC: What a cache charges for the response beyond its size. See the padding of LibFetch's C++ response.
    pub padding: Option<u32>,

    /// AD-HOC: Whether the URL list is that of the request. See LibFetch's C++ response.
    pub url_list_is_from_request: bool,

    /// AD-HOC: The message of a network error.
    pub network_error_message: Option<String>,

    /// https://fetch.spec.whatwg.org/#concept-internal-response
    /// NB: A filtered response has one. Its other fields are those of the filtered view of the internal response.
    pub internal_response: Option<Box<Response<E>>>,
}

impl<E: Embedder> Default for Response<E> {
    fn default() -> Self {
        Self::new()
    }
}

impl<E: Embedder> Response<E> {
    /// A new response, whose fields have their initial values.
    pub fn new() -> Self {
        Self {
            r#type: ResponseType::Default,
            aborted: false,
            url_list: Vec::new(),
            status: 200,
            status_message: Vec::new(),
            header_list: Rc::new(RefCell::new(HeaderList::new())),
            body: None,
            cache_state: None,
            cors_exposed_header_name_list: Vec::new(),
            range_requested: false,
            request_includes_credentials: true,
            timing_allow_passed: false,
            redirect_taint: RedirectTaint::SameOrigin,
            padding: None,
            url_list_is_from_request: false,
            network_error_message: None,
            internal_response: None,
        }
    }

    /// https://fetch.spec.whatwg.org/#concept-network-error
    pub fn network_error(message: String) -> Self {
        // A network error is a response whose type is "error", status is 0, status message is the empty byte sequence,
        // header list is « », body is null, and body info is a new response body info.
        Self {
            r#type: ResponseType::Error,
            status: 0,
            network_error_message: Some(message),
            ..Self::new()
        }
    }

    /// https://fetch.spec.whatwg.org/#concept-network-error
    /// NB: The body info of a response stays with the engine, which only sets the body sizes of a response with a body,
    ///     so a response whose other fields are those of a network error has the body info of one.
    pub fn is_network_error(&self) -> bool {
        // A network error is a response whose type is "error", status is 0, status message is the empty byte sequence,
        // header list is « », body is null, and body info is a new response body info.
        self.r#type == ResponseType::Error
            && self.status == 0
            && self.status_message.is_empty()
            && self.header_list.borrow().is_empty()
            && self.body.is_none()
    }

    /// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#cors-same-origin
    pub fn is_cors_same_origin(&self) -> bool {
        // A response whose type is "basic", "cors", or "default" is CORS-same-origin.
        matches!(
            self.r#type,
            ResponseType::Basic | ResponseType::Cors | ResponseType::Default
        )
    }

    /// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#cors-cross-origin
    pub fn is_cors_cross_origin(&self) -> bool {
        // A response whose type is "opaque" or "opaqueredirect" is CORS-cross-origin.
        matches!(self.r#type, ResponseType::Opaque | ResponseType::OpaqueRedirect)
    }

    /// https://fetch.spec.whatwg.org/#concept-response-url
    pub fn url(&self) -> Option<&Url> {
        // A response has an associated URL. It is a pointer to the last URL in response’s URL list and null if
        // response’s URL list is empty.
        self.url_list.last()
    }

    /// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#unsafe-response
    pub fn unsafe_response(&self) -> &Self {
        // The unsafe response of a response is its internal response if it has one, and the response itself otherwise.
        self.internal_response.as_deref().unwrap_or(self)
    }

    /// https://fetch.spec.whatwg.org/#concept-response-clone
    /// NB: Cloning a body needs the realm of its stream, which the caller clones it in.
    pub fn clone_with_body(&self, clone_body: impl FnOnce(&E::Body) -> E::Body) -> Self {
        // 1. If response is a filtered response, then return a new identical filtered response whose internal
        //    response is a clone of response’s internal response.
        if let Some(internal_response) = &self.internal_response {
            let shares_header_list = Rc::ptr_eq(&self.header_list, &internal_response.header_list);
            let internal_response = internal_response.clone_with_body(clone_body);
            let header_list = shares_header_list.then(|| internal_response.header_list.clone());
            // NB: The body of a filtered response is that of its internal response, or null.
            let body = self.body.as_ref().and(internal_response.body.clone());
            return self.copy_with(header_list, body, Some(Box::new(internal_response)));
        }

        // 2. Let newResponse be a copy of response, except for its body.
        // 3. If response’s body is non-null, then set newResponse’s body to the result of cloning response’s body.
        // 4. Return newResponse.
        self.copy_with(None, self.body.as_ref().map(clone_body), None)
    }

    /// Gives the response a header list of its own, if it shares that of its internal response.
    pub fn unshare_header_list(&mut self) {
        if self
            .internal_response
            .as_ref()
            .is_some_and(|internal_response| Rc::ptr_eq(&self.header_list, &internal_response.header_list))
        {
            let header_list = self.header_list.borrow().clone();
            self.header_list = Rc::new(RefCell::new(header_list));
        }
    }

    /// A copy of the response, with the body and the internal response, and with the header list if one is given.
    fn copy_with(
        &self,
        header_list: Option<Rc<RefCell<HeaderList>>>,
        body: Option<E::Body>,
        internal_response: Option<Box<Self>>,
    ) -> Self {
        Self {
            r#type: self.r#type,
            aborted: self.aborted,
            url_list: self.url_list.clone(),
            status: self.status,
            status_message: self.status_message.clone(),
            header_list: header_list.unwrap_or_else(|| Rc::new(RefCell::new(self.header_list.borrow().clone()))),
            body,
            cache_state: self.cache_state,
            cors_exposed_header_name_list: self.cors_exposed_header_name_list.clone(),
            range_requested: self.range_requested,
            request_includes_credentials: self.request_includes_credentials,
            timing_allow_passed: self.timing_allow_passed,
            redirect_taint: self.redirect_taint,
            padding: self.padding,
            url_list_is_from_request: self.url_list_is_from_request,
            network_error_message: self.network_error_message.clone(),
            internal_response,
        }
    }
}
