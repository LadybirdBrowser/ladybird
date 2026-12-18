/*
 * Copyright (c) 2026, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Infrastructure/HTTP/CORS.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/Fetch/Infrastructure/NetworkPartitionKey.h>
#include <LibFetch/Fetch/Infrastructure/PreflightCache.h>
#include <LibFetch/RustFFI.h>

namespace Web::Fetch::Infrastructure {

PreflightCache::PreflightCache()
    : m_cache(RustFFI::fetch_preflight_cache_create())
{
}

PreflightCache::~PreflightCache()
{
    RustFFI::fetch_preflight_cache_destroy(m_cache);
}

// Calls the callback with what the cache reads of the request, which is lent for the call.
template<typename Callback>
static decltype(auto) lend_request(Request const& request, Callback callback)
{
    auto key = determine_the_network_partition_key(request);
    auto byte_serialized_origin = request.byte_serialize_origin();
    auto url = request.current_url().serialize();
    RustFFI::FfiPreflightRequest lent_request {
        .has_key = key.has_value(),
        .top_level_site = key.has_value() ? key->top_level_site.raw_identity() : 0,
        .has_frame_site = key.has_value() && key->frame_site.has_value(),
        .frame_site = key.has_value() && key->frame_site.has_value() ? key->frame_site->raw_identity() : 0,
        .is_subframe_document = key.has_value() && key->is_subframe_document,
        .is_cross_site_main_frame_navigation = key.has_value() && key->is_cross_site_main_frame_navigation,
        .has_cross_site_ancestor = key.has_value() && key->has_cross_site_ancestor,
        .byte_serialized_origin = byte_serialized_origin.bytes(),
        .url = url.bytes(),
        .credentials_mode_is_include = request.credentials_mode() == Request::CredentialsMode::Include,
    };
    return callback(&lent_request);
}

static Vector<ReadonlyBytes> lend_names(Vector<ByteString> const& names)
{
    Vector<ReadonlyBytes> lent_names;
    lent_names.ensure_capacity(names.size());
    for (auto const& name : names)
        lent_names.unchecked_append(name.bytes());
    return lent_names;
}

static Vector<bool> are_cors_non_wildcard_request_header_names(Vector<ByteString> const& header_names)
{
    Vector<bool> flags;
    flags.ensure_capacity(header_names.size());
    for (auto const& header_name : header_names)
        flags.unchecked_append(is_cors_non_wildcard_request_header_name(header_name));
    return flags;
}

void PreflightCache::cache_methods(Request const& request, Vector<ByteString> const& methods, AK::Duration max_age)
{
    lend_request(request, [&](auto const* lent_request) {
        RustFFI::fetch_preflight_cache_cache_methods(m_cache, lent_request, lend_names(methods), max_age.to_nanoseconds());
    });
}

void PreflightCache::cache_header_names(Request const& request, Vector<ByteString> const& header_names, AK::Duration max_age)
{
    lend_request(request, [&](auto const* lent_request) {
        RustFFI::fetch_preflight_cache_cache_header_names(m_cache, lent_request, lend_names(header_names), are_cors_non_wildcard_request_header_names(header_names), max_age.to_nanoseconds());
    });
}

bool PreflightCache::is_a_method_cache_entry_match(Request const& request, ByteString const& method)
{
    return lend_request(request, [&](auto const* lent_request) {
        return RustFFI::fetch_preflight_cache_is_a_method_cache_entry_match(m_cache, lent_request, method.bytes());
    });
}

bool PreflightCache::is_a_header_name_cache_entry_match_for_each(Request const& request, Vector<ByteString> const& header_names)
{
    return lend_request(request, [&](auto const* lent_request) {
        return RustFFI::fetch_preflight_cache_is_a_header_name_cache_entry_match_for_each(m_cache, lent_request, lend_names(header_names), are_cors_non_wildcard_request_header_names(header_names));
    });
}

void PreflightCache::clear_cache_entries(Request const& request)
{
    lend_request(request, [&](auto const* lent_request) {
        RustFFI::fetch_preflight_cache_clear_cache_entries(m_cache, lent_request);
    });
}

}
