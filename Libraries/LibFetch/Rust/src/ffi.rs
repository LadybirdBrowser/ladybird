/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The records as LibWeb's C++ code builds the records of LibFetch's C++ fetch engine from them, and reads them back
//! from those records.

use core::cell::RefCell;
use std::rc::Rc;

use ak::{Span, Utf16String};
use libhttp_rust::cache::CacheMode;
use libhttp_rust::header::Header;
use libhttp_rust::header_list::HeaderList;
use liburl_rust::{FfiOrigin, RustUrl};
use libwebcommon_rust::referrer_policy::ReferrerPolicy;

use crate::Embedder;
use crate::infrastructure::http::request::{
    CredentialsMode, Destination, Initiator, InitiatorType, Mode, ParserMetadata, Priority, RedirectMode, Referrer,
    ReferrerKind, Request, RequestOrigin, RequestPolicyContainer, ResponseTainting, ServiceWorkersMode,
    TraversableForUserPrompts,
};
use crate::infrastructure::http::response::{CacheState, RedirectTaint, Response, ResponseType};

/// A header, whose name and value are lent.
#[repr(C)]
pub struct FfiHeader<'a> {
    pub name: Span<'a, u8>,
    pub value: Span<'a, u8>,
}

/// A request, whose fields are lent. A field that is null or an enumeration value has a flag that says whether it is
/// non-null. The client, the policy container and the body cross next to it.
#[repr(C)]
pub struct FfiRequest<'a> {
    pub method: Span<'a, u8>,
    pub local_urls_only: bool,
    pub header_list: Span<'a, FfiHeader<'a>>,
    pub unsafe_request: bool,
    pub traversable_for_user_prompts: TraversableForUserPrompts,
    pub keepalive: bool,
    pub has_initiator_type: bool,
    pub initiator_type: InitiatorType,
    pub service_workers_mode: ServiceWorkersMode,
    pub has_initiator: bool,
    pub initiator: Initiator,
    pub has_destination: bool,
    pub destination: Destination,
    pub has_original_destination: bool,
    pub original_destination: Destination,
    pub priority: Priority,
    /// Null for "client".
    pub origin: *const FfiOrigin,
    /// Null for null.
    pub top_level_navigation_initiator_origin: *const FfiOrigin,
    pub referrer: ReferrerKind,
    /// Null unless the referrer is a URL.
    pub referrer_url: *const RustUrl,
    pub referrer_policy: ReferrerPolicy,
    pub mode: Mode,
    pub use_cors_preflight: bool,
    pub credentials_mode: CredentialsMode,
    pub use_url_credentials: bool,
    pub prompts_for_credentials: bool,
    pub cache_mode: u8,
    pub redirect_mode: RedirectMode,
    /// A lent AK::Utf16String.
    pub integrity_metadata: usize,
    /// A lent AK::Utf16String.
    pub cryptographic_nonce_metadata: usize,
    pub has_parser_metadata: bool,
    pub parser_metadata: ParserMetadata,
    pub reload_navigation: bool,
    pub history_navigation: bool,
    pub user_activation: bool,
    pub render_blocking: bool,
    pub url_list: Span<'a, RustUrl>,
    pub redirect_chain: Span<'a, RustUrl>,
    pub redirect_count: u8,
    pub response_tainting: ResponseTainting,
    pub prevent_no_cache_cache_control_header_modification: bool,
    pub done: bool,
    pub timing_allow_failed: bool,
}

/// Calls `f` with the request lent, except for its client, policy container and body.
pub fn lend_request<E: Embedder, R>(request: &Request<E>, f: impl FnOnce(&FfiRequest<'_>) -> R) -> R {
    let header_list = request.header_list.borrow();
    let headers = lend_header_list(&header_list);
    let url_list: Vec<RustUrl> = request.url_list.iter().map(RustUrl::from_url).collect();
    let redirect_chain: Vec<RustUrl> = request.redirect_chain.iter().map(RustUrl::from_url).collect();
    let origin = match &request.origin {
        RequestOrigin::Client => None,
        RequestOrigin::Origin(origin) => Some(FfiOrigin::with_origin(origin, |origin| *origin)),
    };
    let top_level_navigation_initiator_origin = request
        .top_level_navigation_initiator_origin
        .as_ref()
        .map(|origin| FfiOrigin::with_origin(origin, |origin| *origin));
    let (referrer, referrer_url) = match &request.referrer {
        Referrer::NoReferrer => (ReferrerKind::NoReferrer, None),
        Referrer::Client => (ReferrerKind::Client, None),
        Referrer::Url(url) => (ReferrerKind::Url, Some(RustUrl::from_url(url))),
    };

    f(&FfiRequest {
        method: Span::new(&request.method),
        local_urls_only: request.local_urls_only,
        header_list: Span::new(&headers),
        unsafe_request: request.unsafe_request,
        traversable_for_user_prompts: request.traversable_for_user_prompts,
        keepalive: request.keepalive,
        has_initiator_type: request.initiator_type.is_some(),
        initiator_type: request.initiator_type.unwrap_or(InitiatorType::Other),
        service_workers_mode: request.service_workers_mode,
        has_initiator: request.initiator.is_some(),
        initiator: request.initiator.unwrap_or(Initiator::Download),
        has_destination: request.destination.is_some(),
        destination: request.destination.unwrap_or(Destination::Audio),
        has_original_destination: request.original_destination.is_some(),
        original_destination: request.original_destination.unwrap_or(Destination::Audio),
        priority: request.priority,
        origin: origin.as_ref().map_or(core::ptr::null(), core::ptr::from_ref),
        top_level_navigation_initiator_origin: top_level_navigation_initiator_origin
            .as_ref()
            .map_or(core::ptr::null(), core::ptr::from_ref),
        referrer,
        referrer_url: referrer_url.as_ref().map_or(core::ptr::null(), core::ptr::from_ref),
        referrer_policy: request.referrer_policy,
        mode: request.mode,
        use_cors_preflight: request.use_cors_preflight,
        credentials_mode: request.credentials_mode,
        use_url_credentials: request.use_url_credentials,
        prompts_for_credentials: request.prompts_for_credentials,
        cache_mode: request.cache_mode as u8,
        redirect_mode: request.redirect_mode,
        integrity_metadata: request.integrity_metadata.raw_identity(),
        cryptographic_nonce_metadata: request.cryptographic_nonce_metadata.raw_identity(),
        has_parser_metadata: request.parser_metadata.is_some(),
        parser_metadata: request.parser_metadata.unwrap_or(ParserMetadata::ParserInserted),
        reload_navigation: request.reload_navigation,
        history_navigation: request.history_navigation,
        user_activation: request.user_activation,
        render_blocking: request.render_blocking,
        url_list: Span::new(&url_list),
        redirect_chain: Span::new(&redirect_chain),
        redirect_count: request.redirect_count,
        response_tainting: request.response_tainting,
        prevent_no_cache_cache_control_header_modification: request.prevent_no_cache_cache_control_header_modification,
        done: request.done,
        timing_allow_failed: request.timing_allow_failed,
    })
}

/// A request whose fields are copies of those of the lent request, with the client, the policy container and the body.
///
/// # Safety
///
/// What `request` lends must be live for the call: its spans and strings, and the URLs and origins it points at.
pub unsafe fn request_from_ffi<E: Embedder>(
    request: &FfiRequest<'_>,
    client: Option<E::Client>,
    policy_container: RequestPolicyContainer<E>,
    body: Option<E::Body>,
) -> Request<E> {
    // SAFETY: Guaranteed by the caller.
    let url = |url: &RustUrl| unsafe { url.to_url() };
    // SAFETY: Guaranteed by the caller.
    let origin = |origin: *const FfiOrigin| unsafe { origin.as_ref() }.map(|origin| unsafe { origin.to_origin() });
    Request {
        method: request.method.as_slice().to_vec(),
        local_urls_only: request.local_urls_only,
        header_list: header_list_from_ffi(&request.header_list),
        unsafe_request: request.unsafe_request,
        body,
        client,
        traversable_for_user_prompts: request.traversable_for_user_prompts,
        keepalive: request.keepalive,
        initiator_type: request.has_initiator_type.then_some(request.initiator_type),
        service_workers_mode: request.service_workers_mode,
        initiator: request.has_initiator.then_some(request.initiator),
        destination: request.has_destination.then_some(request.destination),
        original_destination: request.has_original_destination.then_some(request.original_destination),
        priority: request.priority,
        origin: origin(request.origin).map_or(RequestOrigin::Client, RequestOrigin::Origin),
        top_level_navigation_initiator_origin: origin(request.top_level_navigation_initiator_origin),
        policy_container,
        referrer: match request.referrer {
            ReferrerKind::NoReferrer => Referrer::NoReferrer,
            ReferrerKind::Client => Referrer::Client,
            // SAFETY: Guaranteed by the caller.
            ReferrerKind::Url => Referrer::Url(url(unsafe { &*request.referrer_url })),
        },
        referrer_policy: request.referrer_policy,
        mode: request.mode,
        use_cors_preflight: request.use_cors_preflight,
        credentials_mode: request.credentials_mode,
        use_url_credentials: request.use_url_credentials,
        prompts_for_credentials: request.prompts_for_credentials,
        cache_mode: CacheMode::from_u8(request.cache_mode),
        redirect_mode: request.redirect_mode,
        // SAFETY: Guaranteed by the caller.
        integrity_metadata: unsafe { Utf16String::from_raw_borrowed(request.integrity_metadata) },
        // SAFETY: Guaranteed by the caller.
        cryptographic_nonce_metadata: unsafe { Utf16String::from_raw_borrowed(request.cryptographic_nonce_metadata) },
        parser_metadata: request.has_parser_metadata.then_some(request.parser_metadata),
        reload_navigation: request.reload_navigation,
        history_navigation: request.history_navigation,
        user_activation: request.user_activation,
        render_blocking: request.render_blocking,
        url_list: request.url_list.as_slice().iter().map(url).collect(),
        redirect_chain: request.redirect_chain.as_slice().iter().map(url).collect(),
        redirect_count: request.redirect_count,
        response_tainting: request.response_tainting,
        prevent_no_cache_cache_control_header_modification: request.prevent_no_cache_cache_control_header_modification,
        done: request.done,
        timing_allow_failed: request.timing_allow_failed,
    }
}

/// A response, whose fields are lent. A field that is null or an enumeration value has a flag that says whether it is
/// non-null. The body of its unsafe response crosses next to it, and it says whether it has that body.
#[repr(C)]
pub struct FfiResponse<'a> {
    pub r#type: ResponseType,
    pub aborted: bool,
    pub url_list: Span<'a, RustUrl>,
    pub status: u16,
    pub status_message: Span<'a, u8>,
    pub header_list: Span<'a, FfiHeader<'a>>,
    pub has_body: bool,
    pub has_cache_state: bool,
    pub cache_state: CacheState,
    pub cors_exposed_header_name_list: Span<'a, Span<'a, u8>>,
    pub range_requested: bool,
    pub request_includes_credentials: bool,
    pub timing_allow_passed: bool,
    pub redirect_taint: RedirectTaint,
    pub has_padding: bool,
    pub padding: u32,
    pub url_list_is_from_request: bool,
    pub has_network_error_message: bool,
    /// UTF-8.
    pub network_error_message: Span<'a, u8>,
    /// Null unless the response is a filtered response.
    pub internal_response: *const FfiResponse<'a>,
}

fn lend_header_list(header_list: &HeaderList) -> Vec<FfiHeader<'_>> {
    header_list
        .headers()
        .iter()
        .map(|header| FfiHeader {
            name: Span::new(&header.name),
            value: Span::new(&header.value),
        })
        .collect()
}

/// A new header list with the headers that are lent.
pub fn header_list_from_ffi(header_list: &Span<'_, FfiHeader<'_>>) -> Rc<RefCell<HeaderList>> {
    Rc::new(RefCell::new(HeaderList::from(
        header_list
            .as_slice()
            .iter()
            .map(|header| Header::new(header.name.as_slice(), header.value.as_slice()))
            .collect::<Vec<_>>(),
    )))
}

/// Whether the lent headers are those of the header list.
fn is_header_list(headers: &Span<'_, FfiHeader<'_>>, header_list: &HeaderList) -> bool {
    headers.as_slice().len() == header_list.headers().len()
        && headers
            .as_slice()
            .iter()
            .zip(header_list.headers())
            .all(|(lent, header)| lent.name.as_slice() == header.name && lent.value.as_slice() == header.value)
}

/// Calls `f` with the response lent, except for its body.
pub fn lend_response<E: Embedder, R>(response: &Response<E>, f: impl FnOnce(&FfiResponse<'_>) -> R) -> R {
    match &response.internal_response {
        // NB: The internal response of a filtered response is never a filtered response itself.
        Some(internal_response) => {
            lend_response_with_internal_response(internal_response, core::ptr::null(), |internal_response| {
                lend_response_with_internal_response(response, internal_response, f)
            })
        }
        None => lend_response_with_internal_response(response, core::ptr::null(), f),
    }
}

fn lend_response_with_internal_response<E: Embedder, R>(
    response: &Response<E>,
    internal_response: *const FfiResponse<'_>,
    f: impl FnOnce(&FfiResponse<'_>) -> R,
) -> R {
    let header_list = response.header_list.borrow();
    let headers = lend_header_list(&header_list);
    let url_list: Vec<RustUrl> = response.url_list.iter().map(RustUrl::from_url).collect();
    let cors_exposed_header_name_list: Vec<Span<'_, u8>> = response
        .cors_exposed_header_name_list
        .iter()
        .map(|name| Span::new(name))
        .collect();

    f(&FfiResponse {
        r#type: response.r#type,
        aborted: response.aborted,
        url_list: Span::new(&url_list),
        status: response.status,
        status_message: Span::new(&response.status_message),
        header_list: Span::new(&headers),
        has_body: response.body.is_some(),
        has_cache_state: response.cache_state.is_some(),
        cache_state: response.cache_state.unwrap_or(CacheState::Local),
        cors_exposed_header_name_list: Span::new(&cors_exposed_header_name_list),
        range_requested: response.range_requested,
        request_includes_credentials: response.request_includes_credentials,
        timing_allow_passed: response.timing_allow_passed,
        redirect_taint: response.redirect_taint,
        has_padding: response.padding.is_some(),
        padding: response.padding.unwrap_or(0),
        url_list_is_from_request: response.url_list_is_from_request,
        has_network_error_message: response.network_error_message.is_some(),
        network_error_message: Span::new(response.network_error_message.as_deref().unwrap_or("").as_bytes()),
        internal_response,
    })
}

/// A response whose fields are copies of those of the lent response, with the body of its unsafe response.
///
/// # Safety
///
/// What `response` lends must be live for the call: its spans, the URLs they hold, and its internal response.
pub unsafe fn response_from_ffi<E: Embedder>(response: &FfiResponse<'_>, body: Option<E::Body>) -> Response<E> {
    // SAFETY: Guaranteed by the caller.
    let internal_response = unsafe { response.internal_response.as_ref() }
        .map(|internal_response| Box::new(unsafe { response_from_ffi(internal_response, body.clone()) }));
    Response {
        r#type: response.r#type,
        aborted: response.aborted,
        // SAFETY: Guaranteed by the caller.
        url_list: response
            .url_list
            .as_slice()
            .iter()
            .map(|url| unsafe { url.to_url() })
            .collect(),
        status: response.status,
        status_message: response.status_message.as_slice().to_vec(),
        header_list: match &internal_response {
            // NB: A filtered response that hides no header shares the header list of its internal response.
            Some(internal_response)
                if is_header_list(&response.header_list, &internal_response.header_list.borrow()) =>
            {
                internal_response.header_list.clone()
            }
            _ => header_list_from_ffi(&response.header_list),
        },
        body: body.filter(|_| response.has_body),
        cache_state: response.has_cache_state.then_some(response.cache_state),
        cors_exposed_header_name_list: response
            .cors_exposed_header_name_list
            .as_slice()
            .iter()
            .map(|name| name.as_slice().to_vec())
            .collect(),
        range_requested: response.range_requested,
        request_includes_credentials: response.request_includes_credentials,
        timing_allow_passed: response.timing_allow_passed,
        redirect_taint: response.redirect_taint,
        padding: response.has_padding.then_some(response.padding),
        url_list_is_from_request: response.url_list_is_from_request,
        network_error_message: response.has_network_error_message.then(|| {
            String::from_utf8(response.network_error_message.as_slice().to_vec()).expect("the message is UTF-8")
        }),
        internal_response,
    }
}
