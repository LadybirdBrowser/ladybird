/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Request, https://fetch.spec.whatwg.org/#request-class

use core::ffi::c_void;

use ak::Utf16String;
use libhttp_rust::http::{is_forbidden_method, is_method, normalize_method};
use libjs_rust::api::{Gc, Realm, Trace, Vm};

use crate::bindings::conversions::{ByteString, UsvString};
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_from_abi, cell_into_abi};
use crate::bindings::promise::{WebIdlPromise, create_promise, reject_promise_with_exception};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::StoredPromise;
use crate::bindings::world::StoredValue;
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::abort_signal::AbortSignal;
use crate::fetch::body::{self, ConsumeBodyType};
use crate::fetch::body_init::{BodyInit, extract_body};
use crate::fetch::fetch_method;
use crate::fetch::headers::{Guard, Headers, HeadersInit, isomorphic_encode};
use crate::fetch::infrastructure::http::bodies::CppBody;
use crate::fetch::infrastructure::http::requests::{CppRequest, ParseUrlError};
use crate::streams::readable_stream::ReadableStream;

/// Declares an enumeration of Fetch/Request.idl, whose values cross to LibWeb as their index.
macro_rules! request_enumeration {
    ($(#[$attribute:meta])* $name:ident { $($variant:ident),+ $(,)? }) => {
        $(#[$attribute])*
        #[derive(Clone, Copy, PartialEq, Eq)]
        #[repr(u8)]
        pub(crate) enum $name {
            $($variant),+
        }

        #[allow(dead_code, reason = "LibWeb does not hand every enumeration back")]
        impl $name {
            const VALUES: &[Self] = &[$(Self::$variant),+];

            pub(crate) fn from_index(index: u8) -> Self {
                Self::VALUES.get(usize::from(index)).copied().unwrap_or(Self::VALUES[0])
            }
        }
    };
}

request_enumeration!(
    /// https://fetch.spec.whatwg.org/#requestdestination
    RequestDestination {
        Empty,
        Audio,
        Audioworklet,
        Document,
        Embed,
        Font,
        Frame,
        Iframe,
        Image,
        Json,
        Manifest,
        Object,
        Paintworklet,
        Report,
        Script,
        Sharedworker,
        Style,
        Text,
        Track,
        Video,
        Worker,
        Xslt,
    }
);

request_enumeration!(
    /// https://fetch.spec.whatwg.org/#requestmode
    RequestMode { Navigate, SameOrigin, NoCors, Cors }
);

request_enumeration!(
    /// https://fetch.spec.whatwg.org/#requestcredentials
    RequestCredentials { Omit, SameOrigin, Include }
);

request_enumeration!(
    /// https://fetch.spec.whatwg.org/#requestcache
    RequestCache { Default, NoStore, Reload, NoCache, ForceCache, OnlyIfCached }
);

request_enumeration!(
    /// https://fetch.spec.whatwg.org/#requestredirect
    RequestRedirect { Follow, Error, Manual }
);

request_enumeration!(
    /// https://fetch.spec.whatwg.org/#requestduplex
    RequestDuplex { Half }
);

request_enumeration!(
    /// https://fetch.spec.whatwg.org/#requestpriority
    RequestPriority { High, Low, Auto }
);

request_enumeration!(
    /// https://w3c.github.io/webappsec-referrer-policy/#enumdef-referrerpolicy
    ReferrerPolicy {
        Empty,
        NoReferrer,
        NoReferrerWhenDowngrade,
        SameOrigin,
        Origin,
        StrictOrigin,
        OriginWhenCrossOrigin,
        StrictOriginWhenCrossOrigin,
        UnsafeUrl,
    }
);

// https://fetch.spec.whatwg.org/#requestinfo
#[derive(Clone, Trace)]
pub(crate) enum RequestInfo {
    Request(Ref<Request>),
    USVString(UsvString),
}

// https://fetch.spec.whatwg.org/#requestinit
#[derive(Default)]
pub(crate) struct RequestInit {
    pub(crate) method: Option<ByteString>,
    pub(crate) headers: Option<HeadersInit>,
    pub(crate) body: Option<Option<BodyInit>>,
    pub(crate) referrer: Option<UsvString>,
    pub(crate) referrer_policy: Option<ReferrerPolicy>,
    pub(crate) mode: Option<RequestMode>,
    pub(crate) credentials: Option<RequestCredentials>,
    pub(crate) cache: Option<RequestCache>,
    pub(crate) redirect: Option<RequestRedirect>,
    pub(crate) integrity: Option<Utf16String>,
    pub(crate) keepalive: Option<bool>,
    pub(crate) signal: Option<Option<Ref<AbortSignal>>>,
    pub(crate) duplex: Option<RequestDuplex>,
    pub(crate) priority: Option<RequestPriority>,
    pub(crate) window: Option<StoredValue>,
}

impl RequestInit {
    fn is_empty(&self) -> bool {
        self.method.is_none()
            && self.headers.is_none()
            && self.body.is_none()
            && self.referrer.is_none()
            && self.referrer_policy.is_none()
            && self.mode.is_none()
            && self.credentials.is_none()
            && self.cache.is_none()
            && self.redirect.is_none()
            && self.integrity.is_none()
            && self.keepalive.is_none()
            && self.signal.is_none()
            && self.duplex.is_none()
            && self.priority.is_none()
            && self.window.is_none()
    }
}

// https://fetch.spec.whatwg.org/#request-class
#[derive(Trace)]
pub(crate) struct Request {
    // https://fetch.spec.whatwg.org/#concept-request-request
    // A Request object has an associated request (a request).
    #[gc(untraced)]
    request: CppRequest,

    // The body this object was created with, with its stream.
    body: Option<CppBody>,

    // https://fetch.spec.whatwg.org/#request-headers
    // A Request object also has an associated headers (null or a Headers object), initially null.
    headers: Ref<Headers>,

    // https://fetch.spec.whatwg.org/#request-signal
    // A Request object has an associated signal (null or an AbortSignal object), initially null.
    signal: Ref<AbortSignal>,
}

impl Wrappable for Request {}

impl Request {
    // https://fetch.spec.whatwg.org/#request-create
    pub(crate) fn create(vm: &Vm, request: CppRequest, guard: Guard, signal: Ref<AbortSignal>) -> Ref<Self> {
        Self::create_with_body(vm, request, guard, signal, None)
    }

    // https://fetch.spec.whatwg.org/#request-create
    pub(crate) fn create_with_body(
        vm: &Vm,
        request: CppRequest,
        guard: Guard,
        signal: Ref<AbortSignal>,
        body: Option<CppBody>,
    ) -> Ref<Self> {
        // 1. Let requestObject be a new Request object with realm.
        // 2. Set requestObject’s request to request.
        // 3. Set requestObject’s headers to a new Headers object with realm, whose headers list is request’s headers
        //    list and guard is guard.
        // 4. Set requestObject’s signal to signal.
        // 5. Return requestObject.
        let headers = Headers::create(vm, request.header_list(), guard);
        allocate(vm, |_| Self {
            request,
            body,
            headers,
            signal,
        })
    }

    /// https://fetch.spec.whatwg.org/#concept-request-request
    pub(crate) fn request(&self) -> &CppRequest {
        &self.request
    }

    // https://fetch.spec.whatwg.org/#dom-request
    pub(crate) fn construct(cx: &BrandedCallContext<'_>, input: RequestInfo, init: RequestInit) -> WebIdlResult<Self> {
        Self::new_object(cx.vm(), cx.realm(), &input, init)
    }

    /// The new Request(input, init) constructor steps, for a Request object whose relevant realm is the realm.
    // https://fetch.spec.whatwg.org/#dom-request
    pub(crate) fn new_object(vm: &Vm, realm: Gc<Realm>, input: &RequestInfo, init: RequestInit) -> WebIdlResult<Self> {
        let init_is_empty = init.is_empty();
        let RequestInit {
            method: init_method,
            headers: init_headers,
            body: init_body_init,
            referrer: init_referrer,
            referrer_policy: init_referrer_policy,
            mode: init_mode,
            credentials: init_credentials,
            cache: init_cache,
            redirect: init_redirect,
            integrity: init_integrity,
            keepalive: init_keepalive,
            signal: init_signal,
            duplex: init_duplex,
            priority: init_priority,
            window: init_window,
        } = init;

        // 1. Let request be null.
        // 2. Let fallbackMode be null.
        let mut fallback_mode = None;

        // 3. Let baseURL be this’s relevant settings object’s API base URL.
        // NB: LibWeb parses URLs with it.

        // 4. Let signal be null.
        let mut input_signal = None;

        let input_request = match input {
            // 5. If input is a string, then:
            RequestInfo::USVString(input) => {
                // 1. Let parsedURL be the result of parsing input with baseURL.
                // 2. If parsedURL is failure, then throw a TypeError.
                // 3. If parsedURL includes credentials, then throw a TypeError.
                // 4. Set request to a new request whose URL is parsedURL.
                let request = match CppRequest::create_with_parsed_url(realm, input.as_utf16_string()) {
                    Ok(request) => request,
                    Err(ParseUrlError::Failure) => return Err(Exception::type_error("Input URL is not valid")),
                    Err(ParseUrlError::IncludesCredentials) => {
                        return Err(Exception::type_error("Input URL must not include credentials"));
                    }
                };

                // 5. Set fallbackMode to "cors".
                fallback_mode = Some(RequestMode::Cors);
                request
            }
            // 6. Otherwise:
            RequestInfo::Request(input) => {
                // 1. Assert: input is a Request object.
                // 2. Set request to input’s request.
                // 3. Set signal to input’s signal.
                input_signal = Some(input.signal);
                input.request.clone()
            }
        };

        // 7. Let origin be this’s relevant settings object’s origin.
        // NB: LibWeb compares the origin of the referrer with it.

        // 8. Let traversableForUserPrompts be "client".
        let mut no_traversable = false;

        // 9. If request’s traversable for user prompts is an environment settings object and its origin is same origin
        //    with origin, then set traversableForUserPrompts to request’s traversable for user prompts.
        // NB: A request's traversable for user prompts is never an environment settings object.

        // 11. If init["window"] exists, then set traversableForUserPrompts to "no-traversable".
        if let Some(window) = init_window {
            // https://fetch.spec.whatwg.org/#dom-request
            // If init["window"] exists and is non-null, then throw a TypeError.
            if !window.is_null() {
                return Err(Exception::type_error("The 'window' property must be omitted or null"));
            }
            no_traversable = true;
        }

        // 12. Set request to a new request with the following properties:
        let request = CppRequest::create();
        request.initialize_from(&input_request, realm, no_traversable);

        // 13. If init is not empty, then:
        if !init_is_empty {
            request.reset_for_non_empty_init();
        }

        // 14. If init["referrer"] exists, then:
        if let Some(referrer) = &init_referrer {
            // 1. Let referrer be init["referrer"].
            // 2. If referrer is the empty string, then set request’s referrer to "no-referrer".
            // 3. Otherwise:
            //     1. Let parsedReferrer be the result of parsing referrer with baseURL.
            //     2. If parsedReferrer is failure, then throw a TypeError.
            if !request.set_referrer_from_init(realm, referrer.as_utf16_string()) {
                return Err(Exception::type_error("Referrer must be a valid URL"));
            }
        }

        // 15. If init["referrerPolicy"] exists, then set request’s referrer policy to it.
        if let Some(referrer_policy) = init_referrer_policy {
            request.set_referrer_policy(referrer_policy as u8);
        }

        // 16. Let mode be init["mode"] if it exists, and fallbackMode otherwise.
        let mode = init_mode.or(fallback_mode);

        // 17. If mode is "navigate", then throw a TypeError.
        if mode == Some(RequestMode::Navigate) {
            return Err(Exception::type_error("Mode must not be 'navigate'"));
        }

        // 18. If mode is non-null, set request’s mode to mode.
        if let Some(mode) = mode {
            request.set_mode(mode as u8);
        }

        // 19. If init["credentials"] exists, then set request’s credentials mode to it.
        if let Some(credentials) = init_credentials {
            request.set_credentials_mode(credentials as u8);
        }

        // 20. If init["cache"] exists, then set request’s cache mode to it.
        if let Some(cache) = init_cache {
            request.set_cache_mode(cache as u8);
        }

        // 21. If request’s cache mode is "only-if-cached" and request’s mode is not "same-origin", then throw a
        //     TypeError.
        if RequestCache::from_index(request.cache_mode()) == RequestCache::OnlyIfCached
            && RequestMode::from_index(request.mode()) != RequestMode::SameOrigin
        {
            return Err(Exception::type_error(
                "Mode must be 'same-origin' when cache mode is 'only-if-cached'",
            ));
        }

        // 22. If init["redirect"] exists, then set request’s redirect mode to it.
        if let Some(redirect) = init_redirect {
            request.set_redirect_mode(redirect as u8);
        }

        // 23. If init["integrity"] exists, then set request’s integrity metadata to it.
        if let Some(integrity) = &init_integrity {
            request.set_integrity_metadata(integrity);
        }

        // 24. If init["keepalive"] exists, then set request’s keepalive to it.
        if let Some(keepalive) = init_keepalive {
            request.set_keepalive(keepalive);
        }

        // 25. If init["method"] exists, then:
        if let Some(method) = &init_method {
            // 1. Let method be init["method"].
            let method = method.as_bytes();

            // 2. If method is not a method or method is a forbidden method, then throw a TypeError.
            if !is_method(method) {
                return Err(Exception::type_error("Method has invalid value"));
            }
            if is_forbidden_method(method) {
                return Err(Exception::type_error(
                    "Method must not be one of CONNECT, TRACE, or TRACK",
                ));
            }

            // 3. Normalize method.
            // 4. Set request’s method to method.
            request.set_method(normalize_method(method));
        }

        // 26. If init["signal"] exists, then set signal to it.
        if let Some(signal) = init_signal {
            input_signal = signal;
        }

        // 27. If init["priority"] exists, then:
        if let Some(priority) = init_priority {
            request.set_priority(priority as u8);
        }

        // 28. Set this’s request to request.
        // NB: This object is created at the end of these steps, with request.

        // 29. Let signals be « signal » if signal is non-null; otherwise « ».
        // 30. Set this’s signal to the result of creating a dependent abort signal from signals, using AbortSignal and
        //     this’s relevant realm.
        let signal = match input_signal {
            Some(input_signal) => AbortSignal::create_dependent_abort_signal(vm, &[input_signal]),
            None => AbortSignal::create_dependent_abort_signal(vm, &[]),
        };

        // 31. Set this’s headers to a new Headers object with this’s relevant Realm, whose header list is request’s
        //     header list and guard is "request".
        let headers = Headers::create(vm, request.header_list(), Guard::Request);

        // 32. If this’s request’s mode is "no-cors", then:
        if RequestMode::from_index(request.mode()) == RequestMode::NoCors {
            // 1. If this’s request’s method is not a CORS-safelisted method, then throw a TypeError.
            if !request.method_is_cors_safelisted() {
                return Err(Exception::type_error("Method must be one of GET, HEAD, or POST"));
            }

            // 2. Set this’s headers’s guard to "request-no-cors".
            headers.set_guard(Guard::RequestNoCors);
        }

        // 33. If init is not empty, then:
        if !init_is_empty {
            // 1. Let headers be a copy of this’s headers and its associated header list.
            // 2. If init["headers"] exists, then set headers to init["headers"].
            match init_headers {
                Some(init_headers) => {
                    // 3. Empty this’s headers’s header list.
                    headers.header_list().clear();

                    // 5. Otherwise, fill this’s headers with headers.
                    headers.fill(init_headers)?;
                }
                None => {
                    // 3. Empty this’s headers’s header list.
                    // NB: This takes the headers out of the header list, which is the copy without copying them.
                    let copy = headers.header_list().take();

                    // 4. If headers is a Headers object, then for each header of its header list, append header to
                    //    this’s headers.
                    let mut result = Ok(());
                    copy.for_each(|name, value| {
                        result = headers.append_header(name, value);
                        result.is_ok()
                    });
                    result?;
                }
            }
        }

        // 34. Let inputBody be input’s request’s body if input is a Request object; otherwise null.
        let input_body = match input {
            RequestInfo::Request(input) => input.associated_body().cloned(),
            RequestInfo::USVString(_) => None,
        };

        // 35. If either init["body"] exists and is non-null or inputBody is non-null, and request’s method is `GET` or
        //     `HEAD`, then throw a TypeError.
        let init_body_init = init_body_init.flatten();
        if (init_body_init.is_some() || input_body.is_some()) && request.method_is_get_or_head() {
            return Err(Exception::type_error(
                "Method must not be GET or HEAD when body is provided",
            ));
        }

        // 36. Let initBody be null.
        let mut init_body = None;

        // 37. If init["body"] exists and is non-null, then:
        if let Some(init_body_init) = &init_body_init {
            // 1. Let bodyWithType be the result of extracting init["body"], with keepalive set to request's keepalive.
            let body_with_type = extract_body(realm, init_body_init, request.keepalive())?;

            // 2. Set initBody to bodyWithType’s body.
            init_body = Some(body_with_type.body);

            // 3. Let type be bodyWithType’s type.
            // 4. If type is non-null and this’s headers’s header list does not contain `Content-Type`, then append
            //    (`Content-Type`, type) to this’s headers.
            if let Some(r#type) = body_with_type.r#type
                && !headers.header_list().contains(b"Content-Type")
            {
                headers.append_header(b"Content-Type", &isomorphic_encode(&r#type))?;
            }
        }

        // 38. Let inputOrInitBody be initBody if it is non-null; otherwise inputBody.
        let input_or_init_body = init_body.as_ref().or(input_body.as_ref());

        // 39. If inputOrInitBody is non-null and inputOrInitBody’s source is null, then:
        if let Some(input_or_init_body) = input_or_init_body
            && !input_or_init_body.has_source()
        {
            // 1. If initBody is non-null and init["duplex"] does not exist, then throw a TypeError.
            if init_body.is_some() && init_duplex.is_none() {
                return Err(Exception::type_error(
                    "Body without source requires 'duplex' value to be set",
                ));
            }

            // 2. If this’s request’s mode is neither "same-origin" nor "cors", then throw a TypeError.
            let mode = RequestMode::from_index(request.mode());
            if mode != RequestMode::SameOrigin && mode != RequestMode::Cors {
                return Err(Exception::type_error("Request mode must be 'same-origin' or 'cors'"));
            }

            // 3. Set this’s request’s use-CORS-preflight flag.
            request.set_use_cors_preflight();
        }

        // 40. Let finalBody be inputOrInitBody.
        let mut final_body = init_body.or(input_body);

        // 41. If initBody is null and inputBody is non-null, then:
        if let (None, RequestInfo::Request(input)) = (&init_body_init, input)
            && let Some(input_body) = input.associated_body()
        {
            // 1. If inputBody is unusable, then throw a TypeError.
            if body::is_unusable(Some(input_body)) {
                return Err(Exception::type_error("Request is unusable"));
            }

            // 2. Set finalBody to the result of creating a proxy for inputBody.
            // NB: The proxy is a new body whose stream is the proxy of inputBody's stream. It keeps inputBody's source
            //     and length, so that it can still be transmitted and recreated like inputBody.
            final_body = Some(input_body.create_proxy(vm, realm));
        }

        // 42. Set this’s request’s body to finalBody.
        if let Some(final_body) = &final_body {
            request.set_body(final_body);
        }

        Ok(Self {
            request,
            body: final_body,
            headers,
            signal,
        })
    }

    /// The signal of the Request object, https://fetch.spec.whatwg.org/#request-signal
    pub(crate) fn abort_signal(&self) -> Ref<AbortSignal> {
        self.signal
    }

    // https://fetch.spec.whatwg.org/#concept-body-body
    pub(crate) fn associated_body(&self) -> Option<&CppBody> {
        // Objects including the Body interface mixin have an associated body (null or a body).
        // A Request object’s body is its request’s body.
        // NB: A body that fetching extracts again from the same source keeps this object's stream.
        if !self.request.has_body() {
            return None;
        }
        self.body.as_ref()
    }

    // https://fetch.spec.whatwg.org/#dom-request-method
    pub(crate) fn method(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<ByteString> {
        // The method getter steps are to return this’s request’s method.
        Ok(ByteString::from_bytes(self.request.method()))
    }

    // https://fetch.spec.whatwg.org/#dom-request-url
    pub(crate) fn url(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        // The url getter steps are to return this’s request’s URL, serialized.
        Ok(UsvString::from_ascii_string(self.request.url()))
    }

    // https://fetch.spec.whatwg.org/#dom-request-headers
    pub(crate) fn headers(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<Headers>> {
        // The headers getter steps are to return this’s headers.
        Ok(self.headers)
    }

    // https://fetch.spec.whatwg.org/#dom-request-destination
    pub(crate) fn destination(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<RequestDestination> {
        // The destination getter steps are to return this’s request’s destination.
        Ok(RequestDestination::from_index(self.request.destination()))
    }

    // https://fetch.spec.whatwg.org/#dom-request-referrer
    pub(crate) fn referrer(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        Ok(UsvString::from_ascii_string(self.request.referrer()))
    }

    // https://fetch.spec.whatwg.org/#dom-request-referrerpolicy
    pub(crate) fn referrer_policy(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<ReferrerPolicy> {
        // The referrerPolicy getter steps are to return this’s request’s referrer policy.
        Ok(ReferrerPolicy::from_index(self.request.referrer_policy()))
    }

    // https://fetch.spec.whatwg.org/#dom-request-mode
    pub(crate) fn mode(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<RequestMode> {
        // The mode getter steps are to return this’s request’s mode.
        Ok(RequestMode::from_index(self.request.mode()))
    }

    // https://fetch.spec.whatwg.org/#dom-request-credentials
    pub(crate) fn credentials(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<RequestCredentials> {
        // The credentials getter steps are to return this’s request’s credentials mode.
        Ok(RequestCredentials::from_index(self.request.credentials_mode()))
    }

    // https://fetch.spec.whatwg.org/#dom-request-cache
    pub(crate) fn cache(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<RequestCache> {
        // The cache getter steps are to return this’s request’s cache mode.
        Ok(RequestCache::from_index(self.request.cache_mode()))
    }

    // https://fetch.spec.whatwg.org/#dom-request-redirect
    pub(crate) fn redirect(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<RequestRedirect> {
        // The redirect getter steps are to return this’s request’s redirect mode.
        Ok(RequestRedirect::from_index(self.request.redirect_mode()))
    }

    // https://fetch.spec.whatwg.org/#dom-request-integrity
    pub(crate) fn integrity(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // The integrity getter steps are to return this’s request’s integrity metadata.
        Ok(self.request.integrity_metadata())
    }

    // https://fetch.spec.whatwg.org/#dom-request-keepalive
    pub(crate) fn keepalive(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // The keepalive getter steps are to return this’s request’s keepalive.
        Ok(self.request.keepalive())
    }

    // https://fetch.spec.whatwg.org/#dom-request-isreloadnavigation
    pub(crate) fn is_reload_navigation(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // The isReloadNavigation getter steps are to return true if this’s request’s reload-navigation flag is set;
        // otherwise false.
        Ok(self.request.reload_navigation())
    }

    // https://fetch.spec.whatwg.org/#dom-request-ishistorynavigation
    pub(crate) fn is_history_navigation(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // The isHistoryNavigation getter steps are to return true if this’s request’s history-navigation flag is set;
        // otherwise false.
        Ok(self.request.history_navigation())
    }

    // https://fetch.spec.whatwg.org/#dom-request-signal
    pub(crate) fn signal(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<AbortSignal>> {
        // The signal getter steps are to return this’s signal.
        Ok(self.signal)
    }

    // https://fetch.spec.whatwg.org/#dom-request-duplex
    pub(crate) fn duplex(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<RequestDuplex> {
        // The duplex getter steps are to return "half".
        Ok(RequestDuplex::Half)
    }

    // https://fetch.spec.whatwg.org/#dom-request-clone
    pub(crate) fn clone(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<Self>> {
        let vm = cx.vm();

        // 1. If this is unusable, then throw a TypeError.
        if body::is_unusable(self.associated_body()) {
            return Err(Exception::type_error("Request is unusable"));
        }

        // 2. Let clonedRequest be the result of cloning this’s request.
        // NB: Cloning the body tees the stream held here.
        let cloned_request = self.request.clone_request();
        let cloned_body = self.associated_body().map(|body| body.clone_body(cx.realm()));

        // 3. Assert: this’s signal is non-null.
        // 4. Let clonedSignal be the result of creating a dependent abort signal from « this’s signal », using
        //    AbortSignal and this’s relevant realm.
        let cloned_signal = AbortSignal::create_dependent_abort_signal(vm, &[self.signal]);

        // 5. Let clonedRequestObject be the result of creating a Request object, given clonedRequest, this’s
        //    headers’s guard, clonedSignal and this’s relevant realm.
        let headers = Headers::create(vm, cloned_request.header_list(), self.headers.guard());

        // 6. Return clonedRequestObject.
        Ok(allocate(vm, |_| Self {
            request: cloned_request,
            body: cloned_body,
            headers,
            signal: cloned_signal,
        }))
    }

    // https://fetch.spec.whatwg.org/#dom-body-body
    pub(crate) fn body(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<ReadableStream>>> {
        Ok(body::body(self.associated_body()))
    }

    // https://fetch.spec.whatwg.org/#dom-body-bodyused
    pub(crate) fn body_used(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(body::body_used(self.associated_body()))
    }

    fn consume_body(&self, vm: &Vm, promise: StoredPromise, r#type: ConsumeBodyType) -> WebIdlResult<()> {
        body::consume_body(vm, promise, self.associated_body(), r#type, Some(&self.request), None);
        Ok(())
    }

    // https://fetch.spec.whatwg.org/#dom-body-arraybuffer
    pub(crate) fn array_buffer(&self, cx: &BrandedCallContext<'_>, promise: StoredPromise) -> WebIdlResult<()> {
        self.consume_body(cx.vm(), promise, ConsumeBodyType::ArrayBuffer)
    }

    // https://fetch.spec.whatwg.org/#dom-body-blob
    pub(crate) fn blob(&self, cx: &BrandedCallContext<'_>, promise: StoredPromise) -> WebIdlResult<()> {
        self.consume_body(cx.vm(), promise, ConsumeBodyType::Blob)
    }

    // https://fetch.spec.whatwg.org/#dom-body-bytes
    pub(crate) fn bytes(&self, cx: &BrandedCallContext<'_>, promise: StoredPromise) -> WebIdlResult<()> {
        self.consume_body(cx.vm(), promise, ConsumeBodyType::Bytes)
    }

    // https://fetch.spec.whatwg.org/#dom-body-formdata
    pub(crate) fn form_data(&self, cx: &BrandedCallContext<'_>, promise: StoredPromise) -> WebIdlResult<()> {
        self.consume_body(cx.vm(), promise, ConsumeBodyType::FormData)
    }

    // https://fetch.spec.whatwg.org/#dom-body-json
    pub(crate) fn json(&self, cx: &BrandedCallContext<'_>, promise: StoredPromise) -> WebIdlResult<()> {
        self.consume_body(cx.vm(), promise, ConsumeBodyType::Json)
    }

    // https://fetch.spec.whatwg.org/#dom-body-text
    pub(crate) fn text(&self, cx: &BrandedCallContext<'_>, promise: StoredPromise) -> WebIdlResult<()> {
        self.consume_body(cx.vm(), promise, ConsumeBodyType::Text)
    }

    // https://fetch.spec.whatwg.org/#dom-body-textstream
    pub(crate) fn text_stream(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<ReadableStream>> {
        body::text_stream(cx, self.associated_body())
    }
}

/// The steps of fetch(input, init) on a global whose relevant realm is the realm,
/// https://fetch.spec.whatwg.org/#dom-global-fetch
pub(crate) fn fetch_steps(vm: &Vm, realm: Gc<Realm>, input: &RequestInfo, init: RequestInit) -> WebIdlPromise {
    // INTEROP: The spec creates p and requestObject in the current realm. We create them in this's relevant realm, so
    //          that the request gets this's relevant settings object as its client. When fetch() comes from a removed
    //          iframe, the global of the current realm runs no more tasks, so the fetch would never finish. Other
    //          engines finish it.

    // 1. Let p be a new promise.
    let promise = create_promise(vm, realm);

    // 2. Let requestObject be the result of invoking the initial value of Request as constructor with input and init
    //    as arguments. If this throws an exception, reject p with it and return p.
    let request_object = match Request::new_object(vm, realm, input, init) {
        Ok(request_object) => allocate(vm, |_| request_object),
        Err(exception) => {
            reject_promise_with_exception(vm, promise, exception);
            return promise;
        }
    };

    fetch_method::fetch(vm, realm, promise.into(), request_object);
    promise
}

/// A new Request object for the request, with the body unless it is null.
///
/// # Safety
///
/// `request` must be a reference to a request that the caller hands over, `signal` a live AbortSignal object, and
/// `body` a live body or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_fetch_request_create(
    request: *mut c_void,
    guard: u8,
    signal: *mut c_void,
    body: *mut c_void,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller hands over a reference to the request, and passes a live signal and a live body or null.
    let (request, signal, body) = unsafe {
        (
            CppRequest::adopt(request),
            cell_from_abi::<AbortSignal>(signal),
            (!body.is_null()).then(|| CppBody::from_raw(body)),
        )
    };
    cell_into_abi(Request::create_with_body(
        vm,
        request,
        Guard::from_abi(guard),
        signal,
        body,
    ))
}

/// The request of the Request object, which C++ takes a reference to.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_fetch_request_request(request: &InterfaceCell) -> *mut c_void {
    request.implementation::<Request>().request.as_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_fetch_request_signal(request: &InterfaceCell) -> *mut c_void {
    cell_into_abi(request.implementation::<Request>().signal)
}

/// The body of the Request object, or null.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_fetch_request_body(request: &InterfaceCell) -> *mut c_void {
    request
        .implementation::<Request>()
        .associated_body()
        .map_or(core::ptr::null_mut(), CppBody::as_ptr)
}
