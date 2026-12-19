/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The interface of the crate to LibFetch's C++ code, which only LibFetch's copy of the crate has.

use core::cell::RefCell;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::rc::Rc;

use ak::time::{Duration, UnixDateTime};
use ak::{Span, SpanMut, Utf16String, Utf16StringUnits};
use libhttp_rust::cache::CacheMode;
use libhttp_rust::header_list::HeaderListView;
use liburl_rust::{FfiOrigin, RustUrl};

use crate::content_security_policy::directives::{self, DirectiveKind};
use crate::ffi::FfiHeader;
use crate::infrastructure::http::request::{Destination, Initiator, ParserMetadata};
use crate::memory_cache::{CachedBody, HttpCache, MemoryCache, StoredResponse};
use crate::preflight_cache::{PreflightCache, PreflightRequest};
use crate::rust_panic::abort_on_panic;
use crate::sri;

/// The code units of a lent AK::Utf16String.
fn lent_code_units<R>(string: usize, f: impl FnOnce(&[u16]) -> R) -> R {
    // SAFETY: The caller lends a live AK::Utf16String for the duration of the call.
    let string = unsafe { Utf16String::from_raw_borrowed(string) };
    f(&string.to_utf16())
}

/// Whether parsing the integrity metadata, a lent AK::Utf16String, gives any metadata.
#[unsafe(no_mangle)]
pub extern "C" fn fetch_sri_has_metadata(metadata: usize) -> bool {
    abort_on_panic(|| lent_code_units(metadata, |metadata| !sri::parse_metadata(metadata).is_empty()))
}

/// Whether the bytes match the metadata list, a lent AK::Utf16String.
#[unsafe(no_mangle)]
pub extern "C" fn fetch_sri_do_bytes_match_metadata_list(bytes: Span<'_, u8>, metadata_list: usize) -> bool {
    abort_on_panic(|| {
        lent_code_units(metadata_list, |metadata_list| {
            sri::do_bytes_match_metadata_list(bytes.as_slice(), metadata_list)
        })
    })
}

/// A header list, whose headers are lent.
struct LentHeaders<'a>(&'a [FfiHeader<'a>]);

impl HeaderListView for LentHeaders<'_> {
    fn header_pairs(&self) -> impl Iterator<Item = (&[u8], &[u8])> {
        self.0
            .iter()
            .map(|header| (header.name.as_slice(), header.value.as_slice()))
    }
}

unsafe extern "C" {
    fn fetch_immutable_bytes_destroy(bytes: *mut c_void);
}

/// A Core::ImmutableBytes that C++ handed over.
struct CppBytes {
    bytes: NonNull<c_void>,
    size: usize,
    is_mapped: bool,
}

impl CachedBody for CppBytes {
    fn size(&self) -> usize {
        self.size
    }

    fn is_mapped(&self) -> bool {
        self.is_mapped
    }
}

impl Drop for CppBytes {
    fn drop(&mut self) {
        // SAFETY: The bytes were handed over to this owner.
        unsafe { fetch_immutable_bytes_destroy(self.bytes.as_ptr()) };
    }
}

thread_local! {
    // NB: Each agent has one, as a cache entry can only be used on one thread.
    static HTTP_CACHE: RefCell<HttpCache<CppBytes>> = RefCell::new(HttpCache::default());
}

/// The memory cache of an HTTP cache partition, which a fetch holds from storing the response until the end of its
/// body. Only the thread that stored the response may use or release it.
pub struct HttpCachePartition(Rc<RefCell<MemoryCache<CppBytes>>>);

/// A stored response, whose reason phrase and body are lent until the next call into the cache.
#[repr(C)]
pub struct FfiStoredResponse<'a> {
    pub status_code: u32,
    pub reason_phrase: Span<'a, u8>,
    /// A lent Core::ImmutableBytes.
    pub body: *const c_void,
}

pub type AppendHeader = extern "C" fn(header_list: *mut c_void, name: Span<'_, u8>, value: Span<'_, u8>);

fn with_http_cache<R>(f: impl FnOnce(&mut HttpCache<CppBytes>) -> R) -> Option<R> {
    // NB: The cache is gone once its thread has started to exit.
    HTTP_CACHE.try_with(|cache| f(&mut cache.borrow_mut())).ok()
}

/// Selects a stored response of the HTTP cache partition, a lent AK::Utf16String, for the request. The response
/// headers go to `append_header`.
///
/// # Safety
///
/// `stored_response` must be valid for writes.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn fetch_http_cache_open_entry(
    http_cache: usize,
    url: Span<'_, u8>,
    method: Span<'_, u8>,
    request_headers: Span<'_, FfiHeader<'_>>,
    cache_mode: u8,
    stored_response: *mut FfiStoredResponse<'_>,
    header_list: *mut c_void,
    append_header: AppendHeader,
) -> bool {
    abort_on_panic(|| {
        lent_code_units(http_cache, |http_cache| {
            with_http_cache(|cache| {
                let memory_cache = cache.find(http_cache)?.clone();
                let mut memory_cache = memory_cache.borrow_mut();
                let entry = memory_cache.open_entry(
                    url.as_slice(),
                    method.as_slice(),
                    &LentHeaders(request_headers.as_slice()),
                    CacheMode::from_u8(cache_mode),
                )?;
                let body = entry.response_body.as_ref()?;
                for header in entry.response_headers.headers() {
                    append_header(header_list, Span::new(&header.name), Span::new(&header.value));
                }
                // SAFETY: The caller passes a response to write to. The reason phrase and the body stay with the
                //         entry, which only another call into the cache can drop.
                unsafe {
                    stored_response.write(FfiStoredResponse {
                        status_code: entry.status_code,
                        reason_phrase: Span::new(core::slice::from_raw_parts(
                            entry.reason_phrase.as_ptr(),
                            entry.reason_phrase.len(),
                        )),
                        body: body.bytes.as_ptr(),
                    })
                };
                Some(())
            })
            .flatten()
            .is_some()
        })
    })
}

/// Stores the response to the request in the HTTP cache partition, a lent AK::Utf16String, until its body is finalized
/// or abandoned, and returns the partition's memory cache, or null if the response is not stored.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn fetch_http_cache_create_entry(
    http_cache: usize,
    url: Span<'_, u8>,
    method: Span<'_, u8>,
    request_headers: Span<'_, FfiHeader<'_>>,
    request_time_in_nanoseconds: i64,
    status_code: u32,
    reason_phrase: Span<'_, u8>,
    response_headers: Span<'_, FfiHeader<'_>>,
) -> *mut HttpCachePartition {
    abort_on_panic(|| {
        lent_code_units(http_cache, |http_cache| {
            with_http_cache(|cache| {
                cache.create_entry(
                    http_cache,
                    url.as_slice(),
                    method.as_slice(),
                    &LentHeaders(request_headers.as_slice()),
                    UnixDateTime::from_nanoseconds_since_epoch(request_time_in_nanoseconds),
                    status_code,
                    reason_phrase.as_slice(),
                    &LentHeaders(response_headers.as_slice()),
                )
            })
            .flatten()
            .map_or(core::ptr::null_mut(), |memory_cache| {
                Box::into_raw(Box::new(HttpCachePartition(memory_cache)))
            })
        })
    })
}

/// Completes the stored response with its body, a Core::ImmutableBytes that is handed over, and releases the partition.
///
/// # Safety
///
/// `partition` must come from fetch_http_cache_create_entry() on this thread and not be released.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn fetch_http_cache_finalize_entry(
    partition: *mut HttpCachePartition,
    url: Span<'_, u8>,
    method: Span<'_, u8>,
    request_headers: Span<'_, FfiHeader<'_>>,
    status_code: u32,
    response_headers: Span<'_, FfiHeader<'_>>,
    body: *mut c_void,
    body_size: usize,
    body_is_mapped: bool,
) {
    abort_on_panic(|| {
        // SAFETY: The caller hands the partition over.
        let partition = unsafe { Box::from_raw(partition) };
        let body = CppBytes {
            bytes: NonNull::new(body).expect("the body is not null"),
            size: body_size,
            is_mapped: body_is_mapped,
        };
        partition.0.borrow_mut().finalize_entry(
            url.as_slice(),
            method.as_slice(),
            &LentHeaders(request_headers.as_slice()),
            status_code,
            &LentHeaders(response_headers.as_slice()),
            body,
        );
    })
}

/// Drops the stored response whose body will not be finalized, and releases the partition.
///
/// # Safety
///
/// `partition` must come from fetch_http_cache_create_entry() on this thread and not be released.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fetch_http_cache_abandon_entry(
    partition: *mut HttpCachePartition,
    url: Span<'_, u8>,
    method: Span<'_, u8>,
    request_headers: Span<'_, FfiHeader<'_>>,
    response_headers: Span<'_, FfiHeader<'_>>,
    stored_response: StoredResponse,
) {
    abort_on_panic(|| {
        // SAFETY: The caller hands the partition over.
        let partition = unsafe { Box::from_raw(partition) };
        partition.0.borrow_mut().abandon_entry(
            url.as_slice(),
            method.as_slice(),
            &LentHeaders(request_headers.as_slice()),
            &LentHeaders(response_headers.as_slice()),
            stored_response,
        );
    })
}

/// Releases the partition and leaves its stored response pending.
///
/// # Safety
///
/// `partition` must come from fetch_http_cache_create_entry() on this thread and not be released.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fetch_http_cache_release_partition(partition: *mut HttpCachePartition) {
    abort_on_panic(|| {
        // SAFETY: The caller hands the partition over.
        drop(unsafe { Box::from_raw(partition) });
    })
}

/// Invalidates the stored responses for the URL in the HTTP cache partition, a lent AK::Utf16String.
#[unsafe(no_mangle)]
pub extern "C" fn fetch_http_cache_invalidate(http_cache: usize, url: Span<'_, u8>) {
    abort_on_panic(|| {
        lent_code_units(http_cache, |http_cache| {
            with_http_cache(|cache| {
                if let Some(memory_cache) = cache.find(http_cache) {
                    memory_cache.borrow_mut().invalidate(url.as_slice());
                }
            });
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn fetch_http_cache_evict_until_within_limits() {
    abort_on_panic(|| {
        with_http_cache(HttpCache::evict_until_within_limits);
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn fetch_http_cache_clear() {
    abort_on_panic(|| {
        with_http_cache(HttpCache::clear_cache);
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn fetch_http_cache_partition_count() -> usize {
    abort_on_panic(|| with_http_cache(|cache| cache.partition_count()).unwrap_or(0))
}

#[unsafe(no_mangle)]
pub extern "C" fn fetch_http_cache_can_hold_body_in_memory(size: usize) -> bool {
    abort_on_panic(|| HttpCache::<CppBytes>::can_hold_body_in_memory(size))
}

/// The network partition key of a request, which is an HTTP::NetworkIsolationKey.
#[derive(PartialEq)]
pub struct NetworkPartitionKey {
    top_level_site: Vec<u16>,
    frame_site: Option<Vec<u16>>,
    is_subframe_document: bool,
    is_cross_site_main_frame_navigation: bool,
    has_cross_site_ancestor: bool,
}

/// What the CORS-preflight cache reads of a request, whose strings are lent.
#[repr(C)]
pub struct FfiPreflightRequest<'a> {
    pub has_key: bool,
    /// A lent AK::Utf16String.
    pub top_level_site: usize,
    pub has_frame_site: bool,
    /// A lent AK::Utf16String.
    pub frame_site: usize,
    pub is_subframe_document: bool,
    pub is_cross_site_main_frame_navigation: bool,
    pub has_cross_site_ancestor: bool,
    pub byte_serialized_origin: Span<'a, u8>,
    pub url: Span<'a, u8>,
    pub credentials_mode_is_include: bool,
}

fn lent_code_unit_vector(string: usize) -> Vec<u16> {
    lent_code_units(string, <[u16]>::to_vec)
}

/// # Safety
///
/// `request` must point to a valid request, whose strings are lent for the call.
unsafe fn preflight_request<'a>(request: *const FfiPreflightRequest<'a>) -> PreflightRequest<'a, NetworkPartitionKey> {
    // SAFETY: The caller lends a valid request.
    let request = unsafe { &*request };
    PreflightRequest {
        key: request.has_key.then(|| NetworkPartitionKey {
            top_level_site: lent_code_unit_vector(request.top_level_site),
            frame_site: request
                .has_frame_site
                .then(|| lent_code_unit_vector(request.frame_site)),
            is_subframe_document: request.is_subframe_document,
            is_cross_site_main_frame_navigation: request.is_cross_site_main_frame_navigation,
            has_cross_site_ancestor: request.has_cross_site_ancestor,
        }),
        byte_serialized_origin: request.byte_serialized_origin.as_slice(),
        url: request.url.as_slice(),
        credentials_mode_is_include: request.credentials_mode_is_include,
    }
}

/// A CORS-preflight cache, which C++ owns and may use from any thread.
pub struct FetchPreflightCache(PreflightCache<NetworkPartitionKey>);

#[unsafe(no_mangle)]
pub extern "C" fn fetch_preflight_cache_create() -> *mut FetchPreflightCache {
    abort_on_panic(|| Box::into_raw(Box::new(FetchPreflightCache(PreflightCache::default()))))
}

/// # Safety
///
/// `cache` must come from fetch_preflight_cache_create() and not be destroyed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fetch_preflight_cache_destroy(cache: *mut FetchPreflightCache) {
    abort_on_panic(|| {
        // SAFETY: The caller hands the cache over.
        drop(unsafe { Box::from_raw(cache) });
    })
}

/// Updates or creates a method cache entry for each of the methods.
///
/// # Safety
///
/// `cache` must be a live cache and `request` a valid request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fetch_preflight_cache_cache_methods(
    cache: *const FetchPreflightCache,
    request: *const FfiPreflightRequest<'_>,
    methods: Span<'_, Span<'_, u8>>,
    max_age_in_nanoseconds: i64,
) {
    abort_on_panic(|| {
        // SAFETY: The caller passes a live cache and a valid request.
        let cache = unsafe { &*cache };
        for method in methods.as_slice() {
            // SAFETY: The caller passes a valid request.
            let request = unsafe { preflight_request(request) };
            cache.0.cache_method(
                request,
                method.as_slice(),
                Duration::from_nanoseconds(max_age_in_nanoseconds),
            );
        }
    })
}

/// Updates or creates a header-name cache entry for each of the header names, each of which has a flag that says
/// whether it is a CORS non-wildcard request-header name.
///
/// # Safety
///
/// `cache` must be a live cache and `request` a valid request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fetch_preflight_cache_cache_header_names(
    cache: *const FetchPreflightCache,
    request: *const FfiPreflightRequest<'_>,
    header_names: Span<'_, Span<'_, u8>>,
    header_names_are_cors_non_wildcard_request_header_names: Span<'_, bool>,
    max_age_in_nanoseconds: i64,
) {
    abort_on_panic(|| {
        // SAFETY: The caller passes a live cache and a valid request.
        let cache = unsafe { &*cache };
        for (header_name, is_cors_non_wildcard_request_header_name) in header_names
            .as_slice()
            .iter()
            .zip(header_names_are_cors_non_wildcard_request_header_names.as_slice())
        {
            // SAFETY: The caller passes a valid request.
            let request = unsafe { preflight_request(request) };
            cache.0.cache_header_name(
                request,
                header_name.as_slice(),
                *is_cors_non_wildcard_request_header_name,
                Duration::from_nanoseconds(max_age_in_nanoseconds),
            );
        }
    })
}

/// # Safety
///
/// `cache` must be a live cache and `request` a valid request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fetch_preflight_cache_is_a_method_cache_entry_match(
    cache: *const FetchPreflightCache,
    request: *const FfiPreflightRequest<'_>,
    method: Span<'_, u8>,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller passes a live cache and a valid request.
        let (cache, request) = unsafe { (&*cache, preflight_request(request)) };
        cache.0.is_a_method_cache_entry_match(&request, method.as_slice())
    })
}

/// Whether there is a header-name cache entry match for each of the header names, each of which has a flag that says
/// whether it is a CORS non-wildcard request-header name.
///
/// # Safety
///
/// `cache` must be a live cache and `request` a valid request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fetch_preflight_cache_is_a_header_name_cache_entry_match_for_each(
    cache: *const FetchPreflightCache,
    request: *const FfiPreflightRequest<'_>,
    header_names: Span<'_, Span<'_, u8>>,
    header_names_are_cors_non_wildcard_request_header_names: Span<'_, bool>,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller passes a live cache and a valid request.
        let (cache, request) = unsafe { (&*cache, preflight_request(request)) };
        header_names
            .as_slice()
            .iter()
            .zip(header_names_are_cors_non_wildcard_request_header_names.as_slice())
            .all(|(header_name, is_cors_non_wildcard_request_header_name)| {
                cache.0.is_a_header_name_cache_entry_match(
                    &request,
                    header_name.as_slice(),
                    *is_cors_non_wildcard_request_header_name,
                )
            })
    })
}

/// # Safety
///
/// `cache` must be a live cache and `request` a valid request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fetch_preflight_cache_clear_cache_entries(
    cache: *const FetchPreflightCache,
    request: *const FfiPreflightRequest<'_>,
) {
    abort_on_panic(|| {
        // SAFETY: The caller passes a live cache and a valid request.
        let (cache, request) = unsafe { (&*cache, preflight_request(request)) };
        cache.0.clear_cache_entries(&request);
    })
}

/// A directive of a policy of LibWebCommon, whose value is lent.
#[repr(C)]
pub struct FfiCspDirective<'a> {
    pub kind: DirectiveKind,
    /// The lent AK::Utf16String of each source expression.
    pub value: Span<'a, usize>,
}

/// A policy of LibWebCommon, whose self-origin and directives are lent.
#[repr(C)]
pub struct FfiCspPolicy<'a> {
    pub self_origin: *const FfiOrigin,
    pub directives: Span<'a, FfiCspDirective<'a>>,
}

/// What the checks of Content Security Policy read of a request, lent. A field that is null has a flag that says
/// whether it is non-null.
#[repr(C)]
pub struct FfiCspRequest {
    pub current_url: *const RustUrl,
    pub redirect_count: u8,
    pub has_initiator: bool,
    pub initiator: Initiator,
    pub has_destination: bool,
    pub destination: Destination,
    pub has_parser_metadata: bool,
    pub parser_metadata: ParserMetadata,
    /// A lent AK::Utf16String.
    pub cryptographic_nonce_metadata: usize,
    /// A lent AK::Utf16String.
    pub integrity_metadata: usize,
}

/// The code units of each lent AK::Utf16String.
fn lent_source_list(source_list: &[usize]) -> impl Iterator<Item = Utf16StringUnits<'_>> {
    // SAFETY: The caller lends live strings, which the slice keeps at a stable address, for the duration of the call.
    source_list
        .iter()
        .map(|string| unsafe { ak::utf16_string_units(string) })
}

/// Calls `f` with the lent request.
///
/// # Safety
///
/// The URL of the request must be valid for the duration of the call.
unsafe fn with_csp_request<R>(request: &FfiCspRequest, f: impl FnOnce(&directives::Request<'_>) -> R) -> R {
    // SAFETY: The caller lends a valid URL.
    let current_url = unsafe { (*request.current_url).to_url() };
    f(&directives::Request {
        current_url: &current_url,
        redirect_count: request.redirect_count,
        initiator: request.has_initiator.then_some(request.initiator),
        destination: request.has_destination.then_some(request.destination),
        parser_metadata: request.has_parser_metadata.then_some(request.parser_metadata),
        // SAFETY: The strings are lent at a stable address for the duration of the call.
        cryptographic_nonce_metadata: unsafe { ak::utf16_string_units(&request.cryptographic_nonce_metadata) },
        // SAFETY: As above.
        integrity_metadata: unsafe { ak::utf16_string_units(&request.integrity_metadata) },
    })
}

/// Calls `f` with the lent policy.
///
/// # Safety
///
/// The self-origin of the policy must be valid for the duration of the call.
unsafe fn with_csp_policy<R>(policy: &FfiCspPolicy<'_>, f: impl FnOnce(&directives::Policy<'_>) -> R) -> R {
    let directives = policy.directives.as_slice();
    let expressions: Vec<_> = directives
        .iter()
        .flat_map(|directive| lent_source_list(directive.value.as_slice()))
        .collect();
    let mut remaining_expressions = expressions.as_slice();
    let directives: Vec<_> = directives
        .iter()
        .map(|directive| {
            let (value, rest) = remaining_expressions.split_at(directive.value.as_slice().len());
            remaining_expressions = rest;
            directives::Directive {
                kind: directive.kind,
                value,
            }
        })
        .collect();
    // SAFETY: The caller lends a valid origin.
    let self_origin = unsafe { (*policy.self_origin).to_origin() };
    f(&directives::Policy {
        directives: &directives,
        self_origin: &self_origin,
    })
}

/// Whether the request violates the policy, https://w3c.github.io/webappsec-csp/#does-request-violate-policy
///
/// # Safety
///
/// The URL of the request and the self-origin of the policy must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fetch_csp_does_request_violate_policy(
    request: &FfiCspRequest,
    policy: &FfiCspPolicy<'_>,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends a valid request and policy.
        unsafe {
            with_csp_request(request, |request| {
                with_csp_policy(policy, |policy| {
                    directives::does_request_violate_policy(request, policy)
                })
            })
        }
    })
}

/// The number of directives of the policy whose post-request check blocks the response to the request. The URL of the
/// response is lent, or null if it has none.
///
/// # Safety
///
/// The URLs and the self-origin of the policy must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fetch_csp_count_directives_blocking_response(
    request: &FfiCspRequest,
    response_url: *const RustUrl,
    policy: &FfiCspPolicy<'_>,
) -> usize {
    abort_on_panic(|| {
        // SAFETY: The caller lends a valid URL or null.
        let response_url = unsafe { response_url.as_ref() }.map(|url| unsafe { url.to_url() });
        // SAFETY: The caller lends a valid request and policy.
        unsafe {
            with_csp_request(request, |request| {
                with_csp_policy(policy, |policy| {
                    directives::count_directives_blocking_response(request, response_url.as_ref(), policy)
                })
            })
        }
    })
}

/// https://w3c.github.io/webappsec-csp/#match-url-to-source-list, with the source list as lent AK::Utf16Strings.
///
/// # Safety
///
/// The URL and the origin must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fetch_csp_does_url_match_source_list_in_origin_with_redirect_count(
    url: &RustUrl,
    source_list: Span<'_, usize>,
    origin: &FfiOrigin,
    redirect_count: u8,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends a valid URL and origin.
        let (url, origin) = unsafe { (url.to_url(), origin.to_origin()) };
        let source_list: Vec<_> = lent_source_list(source_list.as_slice()).collect();
        directives::does_url_match_source_list_in_origin_with_redirect_count(
            &url,
            &source_list,
            &origin,
            redirect_count,
        ) == directives::MatchResult::Matches
    })
}

/// https://w3c.github.io/webappsec-csp/#should-directive-execute, for a policy with the given directive names.
#[unsafe(no_mangle)]
pub extern "C" fn fetch_csp_should_fetch_directive_execute(
    has_effective_directive_name: bool,
    effective_directive_name: DirectiveKind,
    directive_name: DirectiveKind,
    policy_directive_names: Span<'_, DirectiveKind>,
) -> bool {
    abort_on_panic(|| {
        directives::should_fetch_directive_execute(
            has_effective_directive_name.then_some(effective_directive_name),
            directive_name,
            policy_directive_names.as_slice().iter().copied(),
        ) == directives::ShouldExecute::Yes
    })
}

/// Writes the fetch directive fallback list of the directive to the start of `fallback_list`, which has room for
/// any, and gives its size, https://w3c.github.io/webappsec-csp/#directive-fallback-list
#[unsafe(no_mangle)]
pub extern "C" fn fetch_csp_get_fetch_directive_fallback_list(
    directive_name: DirectiveKind,
    fallback_list: SpanMut<'_, DirectiveKind>,
) -> usize {
    abort_on_panic(|| {
        let list = directives::get_fetch_directive_fallback_list(Some(directive_name));
        fallback_list.into_slice()[..list.len()].copy_from_slice(list);
        list.len()
    })
}

/// Writes the effective directive of a request with the initiator and destination to `effective_directive_name`
/// and gives true, or gives false for null, https://w3c.github.io/webappsec-csp/#effective-directive-for-a-request
#[unsafe(no_mangle)]
pub extern "C" fn fetch_csp_get_the_effective_directive_for_request(
    has_initiator: bool,
    initiator: Initiator,
    has_destination: bool,
    destination: Destination,
    effective_directive_name: &mut DirectiveKind,
) -> bool {
    abort_on_panic(|| {
        let Some(name) = directives::get_the_effective_directive_for_request(
            has_initiator.then_some(initiator),
            has_destination.then_some(destination),
        ) else {
            return false;
        };
        *effective_directive_name = name;
        true
    })
}
