/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Request, https://fetch.spec.whatwg.org/#request-class

use core::cell::RefCell;
use core::ffi::c_void;
use std::rc::Rc;

use ak::Utf16String;
use libfetch_rust::infrastructure::http::request::{
    CredentialsMode, Destination, InitiatorType, Mode, Priority, RedirectMode, Referrer,
    ReferrerPolicy as RequestReferrerPolicy, RequestOrigin, TraversableForUserPrompts,
};
use libhttp_rust::cache::CacheMode;
use libhttp_rust::http::{is_cors_safelisted_method, is_forbidden_method, is_method, normalize_method};
use libjs_rust::api::{Gc, Realm, Trace, Visitor, Vm};
use liburl_rust::Url;
use liburl_rust::origin::Origin;
use liburl_rust::url::ExcludeFragment;

use crate::bindings::conversions::{ByteString, UsvString};
use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::bindings::interface::{Ref, Wrappable, allocate, cell_from_abi, cell_into_abi};
use crate::bindings::promise::{WebIdlPromise, create_promise, reject_promise_with_exception};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::StoredPromise;
use crate::bindings::world::StoredValue;
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::abort_signal::AbortSignal;
use crate::fetch::body::{self, ConsumeBodyType};
use crate::fetch::body_init::{BodyInit, extract_body};
use crate::fetch::fetch_method;
use crate::fetch::headers::{Guard, Headers, HeadersHeaderList, HeadersInit, isomorphic_encode};
use crate::fetch::infrastructure::http::bodies::CppBody;
use crate::fetch::infrastructure::http::requests::{InfrastructureRequest, describe};
use crate::html::fetch_client::FetchClient;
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

// NB: Each conversion between an enumeration of Fetch/Request.idl and the field of a request lists every value.
impl RequestDestination {
    fn from_record(destination: Option<Destination>) -> Self {
        match destination {
            None => Self::Empty,
            Some(Destination::Audio) => Self::Audio,
            Some(Destination::AudioWorklet) => Self::Audioworklet,
            Some(Destination::Document) => Self::Document,
            Some(Destination::Embed) => Self::Embed,
            Some(Destination::Font) => Self::Font,
            Some(Destination::Frame) => Self::Frame,
            Some(Destination::IFrame) => Self::Iframe,
            Some(Destination::Image) => Self::Image,
            Some(Destination::Json) => Self::Json,
            Some(Destination::Manifest) => Self::Manifest,
            Some(Destination::Object) => Self::Object,
            Some(Destination::PaintWorklet) => Self::Paintworklet,
            Some(Destination::Report) => Self::Report,
            Some(Destination::Script) => Self::Script,
            Some(Destination::SharedWorker) => Self::Sharedworker,
            Some(Destination::Style) => Self::Style,
            Some(Destination::Text) => Self::Text,
            Some(Destination::Track) => Self::Track,
            Some(Destination::Video) => Self::Video,
            Some(Destination::Worker) => Self::Worker,
            Some(Destination::Xslt) => Self::Xslt,
            Some(Destination::ServiceWorker | Destination::WebIdentity) => {
                unreachable!("a Request object's request never has this destination")
            }
        }
    }
}

impl RequestMode {
    pub(crate) fn to_record(self) -> Mode {
        match self {
            Self::Navigate => Mode::Navigate,
            Self::SameOrigin => Mode::SameOrigin,
            Self::NoCors => Mode::NoCors,
            Self::Cors => Mode::Cors,
        }
    }

    fn from_record(mode: Mode) -> Self {
        match mode {
            Mode::Navigate => Self::Navigate,
            Mode::SameOrigin => Self::SameOrigin,
            Mode::NoCors => Self::NoCors,
            Mode::Cors => Self::Cors,
            Mode::WebSocket => unreachable!("a Request object's request never has the mode \"websocket\""),
        }
    }
}

impl RequestCredentials {
    fn to_record(self) -> CredentialsMode {
        match self {
            Self::Omit => CredentialsMode::Omit,
            Self::SameOrigin => CredentialsMode::SameOrigin,
            Self::Include => CredentialsMode::Include,
        }
    }

    fn from_record(credentials_mode: CredentialsMode) -> Self {
        match credentials_mode {
            CredentialsMode::Omit => Self::Omit,
            CredentialsMode::SameOrigin => Self::SameOrigin,
            CredentialsMode::Include => Self::Include,
        }
    }
}

impl RequestCache {
    fn to_record(self) -> CacheMode {
        match self {
            Self::Default => CacheMode::Default,
            Self::NoStore => CacheMode::NoStore,
            Self::Reload => CacheMode::Reload,
            Self::NoCache => CacheMode::NoCache,
            Self::ForceCache => CacheMode::ForceCache,
            Self::OnlyIfCached => CacheMode::OnlyIfCached,
        }
    }

    fn from_record(cache_mode: CacheMode) -> Self {
        match cache_mode {
            CacheMode::Default => Self::Default,
            CacheMode::NoStore => Self::NoStore,
            CacheMode::Reload => Self::Reload,
            CacheMode::NoCache => Self::NoCache,
            CacheMode::ForceCache => Self::ForceCache,
            CacheMode::OnlyIfCached => Self::OnlyIfCached,
        }
    }
}

impl RequestRedirect {
    fn to_record(self) -> RedirectMode {
        match self {
            Self::Follow => RedirectMode::Follow,
            Self::Error => RedirectMode::Error,
            Self::Manual => RedirectMode::Manual,
        }
    }

    fn from_record(redirect_mode: RedirectMode) -> Self {
        match redirect_mode {
            RedirectMode::Follow => Self::Follow,
            RedirectMode::Error => Self::Error,
            RedirectMode::Manual => Self::Manual,
        }
    }
}

impl RequestPriority {
    fn to_record(self) -> Priority {
        match self {
            Self::High => Priority::High,
            Self::Low => Priority::Low,
            Self::Auto => Priority::Auto,
        }
    }
}

impl ReferrerPolicy {
    fn to_record(self) -> RequestReferrerPolicy {
        match self {
            Self::Empty => RequestReferrerPolicy::EmptyString,
            Self::NoReferrer => RequestReferrerPolicy::NoReferrer,
            Self::NoReferrerWhenDowngrade => RequestReferrerPolicy::NoReferrerWhenDowngrade,
            Self::SameOrigin => RequestReferrerPolicy::SameOrigin,
            Self::Origin => RequestReferrerPolicy::Origin,
            Self::StrictOrigin => RequestReferrerPolicy::StrictOrigin,
            Self::OriginWhenCrossOrigin => RequestReferrerPolicy::OriginWhenCrossOrigin,
            Self::StrictOriginWhenCrossOrigin => RequestReferrerPolicy::StrictOriginWhenCrossOrigin,
            Self::UnsafeUrl => RequestReferrerPolicy::UnsafeUrl,
        }
    }

    fn from_record(referrer_policy: RequestReferrerPolicy) -> Self {
        match referrer_policy {
            RequestReferrerPolicy::EmptyString => Self::Empty,
            RequestReferrerPolicy::NoReferrer => Self::NoReferrer,
            RequestReferrerPolicy::NoReferrerWhenDowngrade => Self::NoReferrerWhenDowngrade,
            RequestReferrerPolicy::SameOrigin => Self::SameOrigin,
            RequestReferrerPolicy::Origin => Self::Origin,
            RequestReferrerPolicy::StrictOrigin => Self::StrictOrigin,
            RequestReferrerPolicy::OriginWhenCrossOrigin => Self::OriginWhenCrossOrigin,
            RequestReferrerPolicy::StrictOriginWhenCrossOrigin => Self::StrictOriginWhenCrossOrigin,
            RequestReferrerPolicy::UnsafeUrl => Self::UnsafeUrl,
        }
    }
}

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
pub(crate) struct Request {
    // https://fetch.spec.whatwg.org/#concept-request-request
    // A Request object has an associated request (a request).
    // NB: The body of the request is the body of the object, with its stream.
    request: InfrastructureRequest,

    // https://fetch.spec.whatwg.org/#request-headers
    // A Request object also has an associated headers (null or a Headers object), initially null.
    headers: Ref<Headers>,

    // https://fetch.spec.whatwg.org/#request-signal
    // A Request object has an associated signal (null or an AbortSignal object), initially null.
    signal: Ref<AbortSignal>,
}

// SAFETY: This visits every cell that the object refers to: those of the request, its headers and its signal.
unsafe impl Trace for Request {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.request.body.trace(visitor);
        self.request.client.trace(visitor);
        self.headers.trace(visitor);
        self.signal.trace(visitor);
    }
}

impl Wrappable for Request {}

/// https://url.spec.whatwg.org/#concept-url-origin
fn origin_of_url(url: &Url) -> Origin {
    // -> "blob"
    //     1. If url’s blob URL entry is non-null, then return url’s blob URL entry’s environment’s origin.
    if url.scheme() == "blob"
        && let Some(blob_url_entry) = url.blob_url_entry()
    {
        return blob_url_entry.environment_origin();
    }
    url.origin()
}

impl Request {
    // https://fetch.spec.whatwg.org/#request-create
    pub(crate) fn create(vm: &Vm, request: InfrastructureRequest, guard: Guard, signal: Ref<AbortSignal>) -> Ref<Self> {
        // 1. Let requestObject be a new Request object with realm.
        // 2. Set requestObject’s request to request.
        // 3. Set requestObject’s headers to a new Headers object with realm, whose headers list is request’s headers
        //    list and guard is guard.
        // 4. Set requestObject’s signal to signal.
        // 5. Return requestObject.
        let headers = Headers::create(vm, HeadersHeaderList::Rust(request.header_list.clone()), guard);
        allocate(vm, |_| Self {
            request,
            headers,
            signal,
        })
    }

    /// https://fetch.spec.whatwg.org/#concept-request-request
    pub(crate) fn request(&self) -> &InfrastructureRequest {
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
        let relevant_settings_object = settings_object_of_realm(vm, realm);

        // 1. Let request be null.
        // 2. Let fallbackMode be null.
        let mut fallback_mode = None;

        // 3. Let baseURL be this’s relevant settings object’s API base URL.
        // NB: Parsing a URL with this's relevant settings object parses it with baseURL.

        // 4. Let signal be null.
        let mut input_signal = None;

        let string_request;
        let input_request = match input {
            // 5. If input is a string, then:
            RequestInfo::USVString(input) => {
                // 1. Let parsedURL be the result of parsing input with baseURL.
                // 2. If parsedURL is failure, then throw a TypeError.
                let Some(parsed_url) = relevant_settings_object.parse_url(input.as_utf16_string()) else {
                    return Err(Exception::type_error("Input URL is not valid"));
                };

                // 3. If parsedURL includes credentials, then throw a TypeError.
                if parsed_url.includes_credentials() {
                    return Err(Exception::type_error("Input URL must not include credentials"));
                }

                // 4. Set request to a new request whose URL is parsedURL.
                string_request = InfrastructureRequest::new(parsed_url);

                // 5. Set fallbackMode to "cors".
                fallback_mode = Some(RequestMode::Cors);
                &string_request
            }
            // 6. Otherwise:
            RequestInfo::Request(input) => {
                // 1. Assert: input is a Request object.
                // 2. Set request to input’s request.
                // 3. Set signal to input’s signal.
                input_signal = Some(input.signal);
                &input.request
            }
        };

        // 7. Let origin be this’s relevant settings object’s origin.
        let origin = relevant_settings_object.origin();

        // 8. Let traversableForUserPrompts be "client".
        let mut traversable_for_user_prompts = TraversableForUserPrompts::Client;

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
            traversable_for_user_prompts = TraversableForUserPrompts::NoTraversable;
        }

        // 12. Set request to a new request with the following properties:
        // URL
        //     request’s URL.
        let mut request = InfrastructureRequest::new(input_request.url().clone());

        // method
        //     request’s method.
        request.method.clone_from(&input_request.method);

        // header list
        //     A copy of request’s header list.
        request.header_list = Rc::new(RefCell::new(input_request.header_list.borrow().clone()));

        // unsafe-request flag
        //     Set.
        request.unsafe_request = true;

        // client
        //     This’s relevant settings object.
        request.client = Some(FetchClient::SettingsObject(relevant_settings_object.clone()));

        // traversable for user prompts
        //     traversableForUserPrompts.
        request.traversable_for_user_prompts = traversable_for_user_prompts;

        // priority
        //     request’s priority.
        request.priority = input_request.priority;

        // origin
        //     request’s origin. The propagation of the origin is only significant for navigation requests being handled by a service worker. In this scenario a request can have an origin that is different from the current client.
        request.origin = input_request.origin.clone();

        // AD-HOC: Remember the destination of the request, so that a navigation request that a service worker fetches again
        //         still gets the cookies of one.
        request.original_destination = input_request.destination.or(input_request.original_destination);

        // referrer
        //     request’s referrer.
        request.referrer = input_request.referrer.clone();

        // referrer policy
        //     request’s referrer policy.
        request.referrer_policy = input_request.referrer_policy;

        // mode
        //     request’s mode.
        request.mode = input_request.mode;

        // credentials mode
        //     request’s credentials mode.
        request.credentials_mode = input_request.credentials_mode;

        // cache mode
        //     request’s cache mode.
        request.cache_mode = input_request.cache_mode;

        // redirect mode
        //     request’s redirect mode.
        request.redirect_mode = input_request.redirect_mode;

        // integrity metadata
        //     request’s integrity metadata.
        request.integrity_metadata = input_request.integrity_metadata.clone();

        // keepalive
        //     request’s keepalive.
        request.keepalive = input_request.keepalive;

        // reload-navigation flag
        //     request’s reload-navigation flag.
        request.reload_navigation = input_request.reload_navigation;

        // history-navigation flag
        //     request’s history-navigation flag.
        request.history_navigation = input_request.history_navigation;

        // URL list
        //     A clone of request’s URL list.
        request.url_list.clone_from(&input_request.url_list);
        request.redirect_chain.clone_from(&input_request.redirect_chain);

        // initiator type
        //     "fetch".
        request.initiator_type = Some(InitiatorType::Fetch);

        // 13. If init is not empty, then:
        if !init_is_empty {
            // 1. If request’s mode is "navigate", then set it to "same-origin".
            if request.mode == Mode::Navigate {
                request.mode = Mode::SameOrigin;
            }

            // 2. Unset request’s reload-navigation flag.
            request.reload_navigation = false;

            // 3. Unset request’s history-navigation flag.
            request.history_navigation = false;

            // 4. Set request’s origin to "client".
            request.origin = RequestOrigin::Client;

            // 5. Set request’s referrer to "client".
            request.referrer = Referrer::Client;

            // 6. Set request’s referrer policy to the empty string.
            request.referrer_policy = RequestReferrerPolicy::EmptyString;

            // 7. Set request’s URL to request’s current URL.
            // 8. Set request’s URL list to « request’s URL ».
            let current_url = request.current_url().clone();
            request.set_url(current_url);
            request.redirect_chain.clear();
        }

        // 14. If init["referrer"] exists, then:
        if let Some(referrer) = &init_referrer {
            // 1. Let referrer be init["referrer"].
            let referrer = referrer.as_utf16_string();

            // 2. If referrer is the empty string, then set request’s referrer to "no-referrer".
            if referrer.is_empty() {
                request.referrer = Referrer::NoReferrer;
            }
            // 3. Otherwise:
            else {
                // 1. Let parsedReferrer be the result of parsing referrer with baseURL.
                // 2. If parsedReferrer is failure, then throw a TypeError.
                let Some(parsed_referrer) = relevant_settings_object.parse_url(referrer) else {
                    return Err(Exception::type_error("Referrer must be a valid URL"));
                };

                // 3. If one of the following is true
                // - parsedReferrer’s scheme is "about" and path is the string "client"
                // - parsedReferrer’s origin is not same origin with origin
                // then set request’s referrer to "client".
                if (parsed_referrer.scheme() == "about"
                    && parsed_referrer.path_segment_count() == 1
                    && parsed_referrer.path_segments().next() == Some("client"))
                    || !origin_of_url(&parsed_referrer).is_same_origin(&origin)
                {
                    request.referrer = Referrer::Client;
                }
                // 4. Otherwise, set request’s referrer to parsedReferrer.
                else {
                    request.referrer = Referrer::Url(parsed_referrer);
                }
            }
        }

        // 15. If init["referrerPolicy"] exists, then set request’s referrer policy to it.
        if let Some(referrer_policy) = init_referrer_policy {
            request.referrer_policy = referrer_policy.to_record();
        }

        // 16. Let mode be init["mode"] if it exists, and fallbackMode otherwise.
        let mode = init_mode.or(fallback_mode);

        // 17. If mode is "navigate", then throw a TypeError.
        if mode == Some(RequestMode::Navigate) {
            return Err(Exception::type_error("Mode must not be 'navigate'"));
        }

        // 18. If mode is non-null, set request’s mode to mode.
        if let Some(mode) = mode {
            request.mode = mode.to_record();
        }

        // 19. If init["credentials"] exists, then set request’s credentials mode to it.
        if let Some(credentials) = init_credentials {
            request.credentials_mode = credentials.to_record();
        }

        // 20. If init["cache"] exists, then set request’s cache mode to it.
        if let Some(cache) = init_cache {
            request.cache_mode = cache.to_record();
        }

        // 21. If request’s cache mode is "only-if-cached" and request’s mode is not "same-origin", then throw a
        //     TypeError.
        if request.cache_mode == CacheMode::OnlyIfCached && request.mode != Mode::SameOrigin {
            return Err(Exception::type_error(
                "Mode must be 'same-origin' when cache mode is 'only-if-cached'",
            ));
        }

        // 22. If init["redirect"] exists, then set request’s redirect mode to it.
        if let Some(redirect) = init_redirect {
            request.redirect_mode = redirect.to_record();
        }

        // 23. If init["integrity"] exists, then set request’s integrity metadata to it.
        if let Some(integrity) = init_integrity {
            request.integrity_metadata = integrity;
        }

        // 24. If init["keepalive"] exists, then set request’s keepalive to it.
        if let Some(keepalive) = init_keepalive {
            request.keepalive = keepalive;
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
            request.method = normalize_method(method).to_vec();
        }

        // 26. If init["signal"] exists, then set signal to it.
        if let Some(signal) = init_signal {
            input_signal = signal;
        }

        // 27. If init["priority"] exists, then:
        if let Some(priority) = init_priority {
            // 1. If request’s internal priority is not null, then update request’s internal priority in an
            //    implementation-defined manner.
            // NB: A request has no internal priority.

            // 2. Otherwise, set request’s priority to init["priority"].
            request.priority = priority.to_record();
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
        let headers = Headers::create(vm, HeadersHeaderList::Rust(request.header_list.clone()), Guard::Request);

        // 32. If this’s request’s mode is "no-cors", then:
        if request.mode == Mode::NoCors {
            // 1. If this’s request’s method is not a CORS-safelisted method, then throw a TypeError.
            if !is_cors_safelisted_method(&request.method) {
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
                    request.header_list.borrow_mut().clear();

                    // 5. Otherwise, fill this’s headers with headers.
                    headers.fill(init_headers)?;
                }
                None => {
                    // 3. Empty this’s headers’s header list.
                    // NB: This takes the headers out of the header list, which is the copy without copying them.
                    let copy = core::mem::take(&mut *request.header_list.borrow_mut());

                    // 4. If headers is a Headers object, then for each header of its header list, append header to
                    //    this’s headers.
                    for header in copy.headers() {
                        headers.append_header(&header.name, &header.value)?;
                    }
                }
            }
        }

        // 34. Let inputBody be input’s request’s body if input is a Request object; otherwise null.
        let input_body = match input {
            RequestInfo::Request(input) => input.associated_body(),
            RequestInfo::USVString(_) => None,
        };

        // 35. If either init["body"] exists and is non-null or inputBody is non-null, and request’s method is `GET` or
        //     `HEAD`, then throw a TypeError.
        let init_body_init = init_body_init.flatten();
        if (init_body_init.is_some() || input_body.is_some()) && matches!(request.method.as_slice(), b"GET" | b"HEAD") {
            return Err(Exception::type_error(
                "Method must not be GET or HEAD when body is provided",
            ));
        }

        // 36. Let initBody be null.
        let mut init_body = None;

        // 37. If init["body"] exists and is non-null, then:
        if let Some(init_body_init) = &init_body_init {
            // 1. Let bodyWithType be the result of extracting init["body"], with keepalive set to request's keepalive.
            let body_with_type = extract_body(realm, init_body_init, request.keepalive)?;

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
        let input_or_init_body = init_body.as_ref().or(input_body);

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
            if request.mode != Mode::SameOrigin && request.mode != Mode::Cors {
                return Err(Exception::type_error("Request mode must be 'same-origin' or 'cors'"));
            }

            // 3. Set this’s request’s use-CORS-preflight flag.
            request.use_cors_preflight = true;
        }

        // 40. Let finalBody be inputOrInitBody.
        let mut final_body = init_body.or_else(|| input_body.cloned());

        // 41. If initBody is null and inputBody is non-null, then:
        if init_body_init.is_none()
            && let Some(input_body) = input_body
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
        request.body = final_body;

        Ok(Self {
            request,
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
        self.request.body.as_ref()
    }

    // https://fetch.spec.whatwg.org/#dom-request-method
    pub(crate) fn method(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<ByteString> {
        // The method getter steps are to return this’s request’s method.
        Ok(ByteString::from_bytes(self.request.method.clone()))
    }

    // https://fetch.spec.whatwg.org/#dom-request-url
    pub(crate) fn url(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        // The url getter steps are to return this’s request’s URL, serialized.
        Ok(UsvString::from_ascii(
            self.request.url().serialize(ExcludeFragment::No).as_bytes(),
        ))
    }

    // https://fetch.spec.whatwg.org/#dom-request-headers
    pub(crate) fn headers(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<Headers>> {
        // The headers getter steps are to return this’s headers.
        Ok(self.headers)
    }

    // https://fetch.spec.whatwg.org/#dom-request-destination
    pub(crate) fn destination(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<RequestDestination> {
        // The destination getter steps are to return this’s request’s destination.
        Ok(RequestDestination::from_record(self.request.destination))
    }

    // https://fetch.spec.whatwg.org/#dom-request-referrer
    pub(crate) fn referrer(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        // The referrer getter steps are:
        match &self.request.referrer {
            // 1. If this’s request’s referrer is "no-referrer", then return the empty string.
            Referrer::NoReferrer => Ok(UsvString::from_ascii(b"")),
            // 2. If this’s request’s referrer is "client", then return "about:client".
            Referrer::Client => Ok(UsvString::from_ascii(b"about:client")),
            // 3. Return this’s request’s referrer, serialized.
            Referrer::Url(url) => Ok(UsvString::from_ascii(url.serialize(ExcludeFragment::No).as_bytes())),
        }
    }

    // https://fetch.spec.whatwg.org/#dom-request-referrerpolicy
    pub(crate) fn referrer_policy(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<ReferrerPolicy> {
        // The referrerPolicy getter steps are to return this’s request’s referrer policy.
        Ok(ReferrerPolicy::from_record(self.request.referrer_policy))
    }

    // https://fetch.spec.whatwg.org/#dom-request-mode
    pub(crate) fn mode(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<RequestMode> {
        // The mode getter steps are to return this’s request’s mode.
        Ok(RequestMode::from_record(self.request.mode))
    }

    // https://fetch.spec.whatwg.org/#dom-request-credentials
    pub(crate) fn credentials(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<RequestCredentials> {
        // The credentials getter steps are to return this’s request’s credentials mode.
        Ok(RequestCredentials::from_record(self.request.credentials_mode))
    }

    // https://fetch.spec.whatwg.org/#dom-request-cache
    pub(crate) fn cache(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<RequestCache> {
        // The cache getter steps are to return this’s request’s cache mode.
        Ok(RequestCache::from_record(self.request.cache_mode))
    }

    // https://fetch.spec.whatwg.org/#dom-request-redirect
    pub(crate) fn redirect(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<RequestRedirect> {
        // The redirect getter steps are to return this’s request’s redirect mode.
        Ok(RequestRedirect::from_record(self.request.redirect_mode))
    }

    // https://fetch.spec.whatwg.org/#dom-request-integrity
    pub(crate) fn integrity(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // The integrity getter steps are to return this’s request’s integrity metadata.
        Ok(self.request.integrity_metadata.clone())
    }

    // https://fetch.spec.whatwg.org/#dom-request-keepalive
    pub(crate) fn keepalive(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // The keepalive getter steps are to return this’s request’s keepalive.
        Ok(self.request.keepalive)
    }

    // https://fetch.spec.whatwg.org/#dom-request-isreloadnavigation
    pub(crate) fn is_reload_navigation(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // The isReloadNavigation getter steps are to return true if this’s request’s reload-navigation flag is set;
        // otherwise false.
        Ok(self.request.reload_navigation)
    }

    // https://fetch.spec.whatwg.org/#dom-request-ishistorynavigation
    pub(crate) fn is_history_navigation(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // The isHistoryNavigation getter steps are to return true if this’s request’s history-navigation flag is set;
        // otherwise false.
        Ok(self.request.history_navigation)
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
        let cloned_request = self.request.clone_with_body(|body| body.clone_body(cx.realm()));

        // 3. Assert: this’s signal is non-null.
        // 4. Let clonedSignal be the result of creating a dependent abort signal from « this’s signal », using
        //    AbortSignal and this’s relevant realm.
        let cloned_signal = AbortSignal::create_dependent_abort_signal(vm, &[self.signal]);

        // 5. Let clonedRequestObject be the result of creating a Request object, given clonedRequest, this’s
        //    headers’s guard, clonedSignal and this’s relevant realm.
        // 6. Return clonedRequestObject.
        Ok(Self::create(vm, cloned_request, self.headers.guard(), cloned_signal))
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
        body::consume_body(
            vm,
            promise,
            self.associated_body(),
            r#type,
            Some(&self.request.header_list),
            None,
        );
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

/// A new Request object for a request of LibFetch's C++ fetch engine, with the body unless it is null.
///
/// # Safety
///
/// `request` must be a live request, `signal` a live AbortSignal object, and `body` a live body or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_fetch_request_create(
    request: *mut c_void,
    guard: u8,
    signal: *mut c_void,
    body: *mut c_void,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes a live request, a live signal and a live body or null. The request is only lent.
    let (request, signal) = unsafe {
        (
            describe(request, (!body.is_null()).then(|| CppBody::from_raw(body))),
            cell_from_abi::<AbortSignal>(signal),
        )
    };
    cell_into_abi(Request::create(vm, request, Guard::from_abi(guard), signal))
}
