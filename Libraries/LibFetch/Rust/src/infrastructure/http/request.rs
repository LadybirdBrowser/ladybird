/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Requests, https://fetch.spec.whatwg.org/#requests

use core::cell::RefCell;
use std::rc::Rc;

use ak::Utf16String;
use libhttp_rust::cache::CacheMode;
use libhttp_rust::header::Header;
use libhttp_rust::header_list::HeaderList;
use liburl_rust::Url;
use liburl_rust::origin::Origin;

use crate::Embedder;

// NB: The values of these enumerations are those of the enumerations of LibFetch's C++ request, which the C++ code
//     that converts requests checks.

/// https://fetch.spec.whatwg.org/#concept-request-credentials-mode
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CredentialsMode {
    Omit = 0,
    SameOrigin = 1,
    Include = 2,
}

/// https://fetch.spec.whatwg.org/#concept-request-destination
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Destination {
    Audio = 0,
    AudioWorklet = 1,
    Document = 2,
    Embed = 3,
    Font = 4,
    Frame = 5,
    IFrame = 6,
    Image = 7,
    Json = 8,
    Manifest = 9,
    Object = 10,
    PaintWorklet = 11,
    Report = 12,
    Script = 13,
    ServiceWorker = 14,
    SharedWorker = 15,
    Style = 16,
    Text = 17,
    Track = 18,
    Video = 19,
    WebIdentity = 20,
    Worker = 21,
    Xslt = 22,
}

/// https://fetch.spec.whatwg.org/#concept-request-initiator
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Initiator {
    Download = 0,
    ImageSet = 1,
    Manifest = 2,
    Prefetch = 3,
    Prerender = 4,
    Xslt = 5,
}

/// https://fetch.spec.whatwg.org/#request-initiator-type
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InitiatorType {
    Audio = 0,
    Beacon = 1,
    Body = 2,
    Css = 3,
    EarlyHint = 4,
    Embed = 5,
    Fetch = 6,
    Font = 7,
    Frame = 8,
    IFrame = 9,
    Image = 10,
    Img = 11,
    Input = 12,
    Link = 13,
    Object = 14,
    Ping = 15,
    Script = 16,
    Track = 17,
    Video = 18,
    XmlHttpRequest = 19,
    Other = 20,
}

/// https://fetch.spec.whatwg.org/#concept-request-mode
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
    SameOrigin = 0,
    Cors = 1,
    NoCors = 2,
    Navigate = 3,
    WebSocket = 4,
}

/// https://fetch.spec.whatwg.org/#concept-request-parser-metadata
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParserMetadata {
    ParserInserted = 0,
    NotParserInserted = 1,
}

/// https://fetch.spec.whatwg.org/#concept-request-redirect-mode
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RedirectMode {
    Follow = 0,
    Error = 1,
    Manual = 2,
}

/// https://fetch.spec.whatwg.org/#concept-request-response-tainting
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResponseTainting {
    Basic = 0,
    Cors = 1,
    Opaque = 2,
}

/// https://fetch.spec.whatwg.org/#request-service-workers-mode
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceWorkersMode {
    All = 0,
    None = 1,
}

/// https://fetch.spec.whatwg.org/#concept-request-window
/// NB: The C++ request can also hold the id of a traversable of another process, which a request of this record never
///     has: only navigation code of the UI process sets one.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TraversableForUserPrompts {
    NoTraversable = 0,
    Client = 1,
}

/// https://fetch.spec.whatwg.org/#request-priority
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    High = 0,
    Low = 1,
    Auto = 2,
}

/// https://w3c.github.io/webappsec-referrer-policy/#referrer-policy
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReferrerPolicy {
    EmptyString = 0,
    NoReferrer = 1,
    NoReferrerWhenDowngrade = 2,
    SameOrigin = 3,
    Origin = 4,
    StrictOrigin = 5,
    OriginWhenCrossOrigin = 6,
    StrictOriginWhenCrossOrigin = 7,
    UnsafeUrl = 8,
}

/// The kind of a referrer of a request, see [`Referrer`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReferrerKind {
    NoReferrer = 0,
    Client = 1,
    Url = 2,
}

/// https://fetch.spec.whatwg.org/#concept-request-referrer
/// A request has an associated referrer, which is "no-referrer", "client", or a URL.
#[derive(Clone, Debug)]
pub enum Referrer {
    NoReferrer,
    Client,
    Url(Url),
}

/// https://fetch.spec.whatwg.org/#concept-request-origin
/// A request has an associated origin, which is "client" or an origin.
#[derive(Clone, Debug)]
pub enum RequestOrigin {
    Client,
    Origin(Origin),
}

/// https://fetch.spec.whatwg.org/#concept-request-policy-container
/// A request has an associated policy container, which is "client" or a policy container.
pub enum RequestPolicyContainer<E: Embedder> {
    Client,
    PolicyContainer(E::PolicyContainer),
}

impl<E: Embedder> Clone for RequestPolicyContainer<E> {
    fn clone(&self) -> Self {
        match self {
            Self::Client => Self::Client,
            Self::PolicyContainer(policy_container) => Self::PolicyContainer(policy_container.clone()),
        }
    }
}

/// https://fetch.spec.whatwg.org/#concept-request
pub struct Request<E: Embedder> {
    /// https://fetch.spec.whatwg.org/#concept-request-method
    pub method: Vec<u8>,

    /// https://fetch.spec.whatwg.org/#local-urls-only-flag
    pub local_urls_only: bool,

    /// https://fetch.spec.whatwg.org/#concept-request-header-list
    /// NB: A Headers object of the request holds the same header list.
    pub header_list: Rc<RefCell<HeaderList>>,

    /// https://fetch.spec.whatwg.org/#unsafe-request-flag
    pub unsafe_request: bool,

    /// https://fetch.spec.whatwg.org/#concept-request-body
    pub body: Option<E::Body>,

    /// https://fetch.spec.whatwg.org/#concept-request-client
    pub client: Option<E::Client>,

    /// https://fetch.spec.whatwg.org/#concept-request-window
    pub traversable_for_user_prompts: TraversableForUserPrompts,

    /// https://fetch.spec.whatwg.org/#request-keepalive-flag
    pub keepalive: bool,

    /// https://fetch.spec.whatwg.org/#request-initiator-type
    pub initiator_type: Option<InitiatorType>,

    /// https://fetch.spec.whatwg.org/#request-service-workers-mode
    pub service_workers_mode: ServiceWorkersMode,

    /// https://fetch.spec.whatwg.org/#concept-request-initiator
    pub initiator: Option<Initiator>,

    /// https://fetch.spec.whatwg.org/#concept-request-destination
    pub destination: Option<Destination>,

    /// AD-HOC: The destination of the request that a service worker fetched this request for, so that a navigation
    ///         request that a service worker fetches again still gets the cookies of one.
    pub original_destination: Option<Destination>,

    /// https://fetch.spec.whatwg.org/#request-priority
    pub priority: Priority,

    /// https://fetch.spec.whatwg.org/#concept-request-origin
    pub origin: RequestOrigin,

    /// https://fetch.spec.whatwg.org/#request-top-level-navigation-initiator-origin
    pub top_level_navigation_initiator_origin: Option<Origin>,

    /// https://fetch.spec.whatwg.org/#concept-request-policy-container
    pub policy_container: RequestPolicyContainer<E>,

    /// https://fetch.spec.whatwg.org/#concept-request-referrer
    pub referrer: Referrer,

    /// https://fetch.spec.whatwg.org/#concept-request-referrer-policy
    pub referrer_policy: ReferrerPolicy,

    /// https://fetch.spec.whatwg.org/#concept-request-mode
    pub mode: Mode,

    /// https://fetch.spec.whatwg.org/#use-cors-preflight-flag
    pub use_cors_preflight: bool,

    /// https://fetch.spec.whatwg.org/#concept-request-credentials-mode
    pub credentials_mode: CredentialsMode,

    /// https://fetch.spec.whatwg.org/#concept-request-use-url-credentials-flag
    pub use_url_credentials: bool,

    /// AD-HOC: Whether the end user may be prompted for the credentials that a response to the request asks for.
    pub prompts_for_credentials: bool,

    /// https://fetch.spec.whatwg.org/#concept-request-cache-mode
    pub cache_mode: CacheMode,

    /// https://fetch.spec.whatwg.org/#concept-request-redirect-mode
    pub redirect_mode: RedirectMode,

    /// https://fetch.spec.whatwg.org/#concept-request-integrity-metadata
    pub integrity_metadata: Utf16String,

    /// https://fetch.spec.whatwg.org/#concept-request-nonce-metadata
    pub cryptographic_nonce_metadata: Utf16String,

    /// https://fetch.spec.whatwg.org/#concept-request-parser-metadata
    pub parser_metadata: Option<ParserMetadata>,

    /// https://fetch.spec.whatwg.org/#concept-request-reload-navigation-flag
    pub reload_navigation: bool,

    /// https://fetch.spec.whatwg.org/#concept-request-history-navigation-flag
    pub history_navigation: bool,

    /// https://fetch.spec.whatwg.org/#request-user-activation
    pub user_activation: bool,

    /// https://fetch.spec.whatwg.org/#request-render-blocking
    pub render_blocking: bool,

    /// https://fetch.spec.whatwg.org/#concept-request-url-list
    pub url_list: Vec<Url>,

    /// AD-HOC: The URLs of the redirects that led to a navigation request before it was fetched again, which the
    ///         request's URL list does not have.
    pub redirect_chain: Vec<Url>,

    /// https://fetch.spec.whatwg.org/#concept-request-redirect-count
    pub redirect_count: u8,

    /// https://fetch.spec.whatwg.org/#concept-request-response-tainting
    pub response_tainting: ResponseTainting,

    /// https://fetch.spec.whatwg.org/#no-cache-prevent-cache-control
    pub prevent_no_cache_cache_control_header_modification: bool,

    /// https://fetch.spec.whatwg.org/#done-flag
    pub done: bool,

    /// https://fetch.spec.whatwg.org/#timing-allow-failed
    pub timing_allow_failed: bool,
}

impl<E: Embedder> Request<E> {
    /// A new request whose URL is the URL, and whose other fields have their initial values.
    pub fn new(url: Url) -> Self {
        Self {
            method: b"GET".to_vec(),
            local_urls_only: false,
            header_list: Rc::new(RefCell::new(HeaderList::new())),
            unsafe_request: false,
            body: None,
            client: None,
            traversable_for_user_prompts: TraversableForUserPrompts::Client,
            keepalive: false,
            initiator_type: None,
            service_workers_mode: ServiceWorkersMode::All,
            initiator: None,
            destination: None,
            original_destination: None,
            priority: Priority::Auto,
            origin: RequestOrigin::Client,
            top_level_navigation_initiator_origin: None,
            policy_container: RequestPolicyContainer::Client,
            referrer: Referrer::Client,
            referrer_policy: ReferrerPolicy::EmptyString,
            mode: Mode::NoCors,
            use_cors_preflight: false,
            credentials_mode: CredentialsMode::SameOrigin,
            use_url_credentials: false,
            prompts_for_credentials: true,
            cache_mode: CacheMode::Default,
            redirect_mode: RedirectMode::Follow,
            integrity_metadata: Utf16String::default(),
            cryptographic_nonce_metadata: Utf16String::default(),
            parser_metadata: None,
            reload_navigation: false,
            history_navigation: false,
            user_activation: false,
            render_blocking: false,
            url_list: vec![url],
            redirect_chain: Vec::new(),
            redirect_count: 0,
            response_tainting: ResponseTainting::Basic,
            prevent_no_cache_cache_control_header_modification: false,
            done: false,
            timing_allow_failed: false,
        }
    }

    /// https://fetch.spec.whatwg.org/#concept-request-url
    pub fn url(&self) -> &Url {
        // A request’s URL is the first URL in request’s URL list.
        self.url_list.first().expect("a request has a URL")
    }

    /// https://fetch.spec.whatwg.org/#concept-request-current-url
    pub fn current_url(&self) -> &Url {
        // A request’s current URL is the last URL in request’s URL list.
        self.url_list.last().expect("a request has a URL")
    }

    /// Sets the URL of the request, which leaves it as the one URL of its URL list.
    pub fn set_url(&mut self, url: Url) {
        self.url_list = vec![url];
    }

    /// https://fetch.spec.whatwg.org/#concept-request-add-range-header
    pub fn add_range_header(&mut self, first: u64, last: Option<u64>) {
        // To add a range header to a request request, with an integer first, and an optional integer last, run these
        // steps:

        // 1. Assert: last is not given, or first is less than or equal to last.
        assert!(last.is_none_or(|last| first <= last));

        // 2. Let rangeValue be `bytes=`.
        // 3. Serialize and isomorphic encode first, and append the result to rangeValue.
        // 4. Append 0x2D (-) to rangeValue.
        // 5. If last is given, then serialize and isomorphic encode it, and append the result to rangeValue.
        let range_value = match last {
            Some(last) => format!("bytes={first}-{last}"),
            None => format!("bytes={first}-"),
        };

        // 6. Append (`Range`, rangeValue) to request’s header list.
        self.header_list
            .borrow_mut()
            .append(Header::new(b"Range".as_slice(), range_value.as_bytes()));
    }

    /// https://fetch.spec.whatwg.org/#concept-request-clone
    /// NB: Cloning a body needs the realm of its stream, which the caller clones it in.
    pub fn clone_with_body(&self, clone_body: impl FnOnce(&E::Body) -> E::Body) -> Self {
        // 1. Let newRequest be a copy of request, except for its body.
        // 2. If request’s body is non-null, set newRequest’s body to the result of cloning request’s body.
        // 3. Return newRequest.
        Self {
            method: self.method.clone(),
            local_urls_only: self.local_urls_only,
            header_list: Rc::new(RefCell::new(self.header_list.borrow().clone())),
            unsafe_request: self.unsafe_request,
            body: self.body.as_ref().map(clone_body),
            client: self.client.clone(),
            traversable_for_user_prompts: self.traversable_for_user_prompts,
            keepalive: self.keepalive,
            initiator_type: self.initiator_type,
            service_workers_mode: self.service_workers_mode,
            initiator: self.initiator,
            destination: self.destination,
            original_destination: self.original_destination,
            priority: self.priority,
            origin: self.origin.clone(),
            top_level_navigation_initiator_origin: self.top_level_navigation_initiator_origin.clone(),
            policy_container: self.policy_container.clone(),
            referrer: self.referrer.clone(),
            referrer_policy: self.referrer_policy,
            mode: self.mode,
            use_cors_preflight: self.use_cors_preflight,
            credentials_mode: self.credentials_mode,
            use_url_credentials: self.use_url_credentials,
            prompts_for_credentials: self.prompts_for_credentials,
            cache_mode: self.cache_mode,
            redirect_mode: self.redirect_mode,
            integrity_metadata: self.integrity_metadata.clone(),
            cryptographic_nonce_metadata: self.cryptographic_nonce_metadata.clone(),
            parser_metadata: self.parser_metadata,
            reload_navigation: self.reload_navigation,
            history_navigation: self.history_navigation,
            user_activation: self.user_activation,
            render_blocking: self.render_blocking,
            url_list: self.url_list.clone(),
            redirect_chain: self.redirect_chain.clone(),
            redirect_count: self.redirect_count,
            response_tainting: self.response_tainting,
            prevent_no_cache_cache_control_header_modification: self.prevent_no_cache_cache_control_header_modification,
            done: self.done,
            timing_allow_failed: self.timing_allow_failed,
        }
    }
}
