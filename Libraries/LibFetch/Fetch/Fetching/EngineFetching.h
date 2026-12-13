/*
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AtomicRefCounted.h>
#include <AK/Forward.h>
#include <AK/RefPtr.h>
#include <AK/Variant.h>
#include <LibCore/ImmutableBytes.h>
#include <LibFetch/ContentSecurityPolicy/FetchIntegration.h>
#include <LibFetch/Export.h>
#include <LibFetch/Fetch/Engine/FetchEngineRecord.h>
#include <LibFetch/Fetch/Infrastructure/NetworkPartitionKey.h>
#include <LibHTTP/Cookie/IncludeCredentials.h>
#include <LibHTTP/Forward.h>
#include <LibRequests/RequestTransferLease.h>
#include <LibURL/Forward.h>
#include <LibWebCommon/Fetch/Engine/Ids.h>

namespace Web::Fetch::Engine {

class FetchLoad;
class WholeBodyTransport;

}

namespace Web::Fetch::Fetching {

class PendingResponse;

// https://fetch.spec.whatwg.org/#http-network-or-cache-fetch
// If the sum of contentLength and inflightKeepaliveBytes is greater than 64 kibibytes, then return a network error.
constexpr auto keepalive_maximum_size = 64 * KiB;

#define ENUMERATE_BOOL_PARAMS                     \
    __ENUMERATE_BOOL_PARAM(IsAuthenticationFetch) \
    __ENUMERATE_BOOL_PARAM(IsNewConnectionFetch)  \
    __ENUMERATE_BOOL_PARAM(MakeCORSPreflight)     \
    __ENUMERATE_BOOL_PARAM(Recursive)

#define __ENUMERATE_BOOL_PARAM(Name) \
    enum class Name {                \
        Yes,                         \
        No,                          \
    };
ENUMERATE_BOOL_PARAMS
#undef __ENUMERATE_BOOL_PARAM

// What preparing main fetch's request leaves: the response it set, and the host still to look up for its HSTS upgrade.
struct MainFetchPreparation {
    RefPtr<Infrastructure::Response> response;
    Optional<String> host_to_look_up;
};
[[nodiscard]] FETCH_API MainFetchPreparation prepare_main_fetch(Infrastructure::FetchParams const&, ContentSecurityPolicy::ViolationReporter const&, Engine::KnownHSTSHostProvider&);
NonnullRefPtr<PendingResponse> recursive_main_fetch(Infrastructure::FetchParams const&, ContentSecurityPolicy::ViolationReporter const&, Engine::KnownHSTSHostProvider&);
// Whether main fetch sets the body of the request's response with the status to null.
[[nodiscard]] FETCH_API bool main_fetch_sets_the_body_to_null(Infrastructure::Request const&, u16 status);
[[nodiscard]] FETCH_API Optional<String> host_to_match_against_known_hsts_hosts(Infrastructure::Request const&);
FETCH_API void upgrade_request_to_https(Infrastructure::Request&);
void run_main_fetch_parallel_steps(Engine::MainFetchInput, NonnullRefPtr<Engine::FetchEngineRecord>);
void fetch_response_handover(Infrastructure::FetchParams const&, Infrastructure::Response&);
NonnullRefPtr<PendingResponse> scheme_fetch(Infrastructure::FetchParams const&);
NonnullRefPtr<PendingResponse> http_fetch(Infrastructure::FetchParams const&, MakeCORSPreflight make_cors_preflight = MakeCORSPreflight::No);
using RedirectHopPreparation = Variant<NonnullRefPtr<Infrastructure::Response>, Recursive>;
[[nodiscard]] FETCH_API RedirectHopPreparation prepare_redirect_hop(Infrastructure::FetchParams const&, Infrastructure::Response&);
FETCH_API NonnullRefPtr<PendingResponse> http_redirect_fetch(Infrastructure::FetchParams const&, Infrastructure::Response&);
NonnullRefPtr<PendingResponse> http_network_or_cache_fetch(Infrastructure::FetchParams const&, IsAuthenticationFetch is_authentication_fetch = IsAuthenticationFetch::No, IsNewConnectionFetch is_new_connection_fetch = IsNewConnectionFetch::No);
NonnullRefPtr<PendingResponse> nonstandard_resource_loader_file_or_http_network_fetch(Infrastructure::FetchParams const&, HTTP::Cookie::IncludeCredentials include_credentials = HTTP::Cookie::IncludeCredentials::No, IsNewConnectionFetch is_new_connection_fetch = IsNewConnectionFetch::No, Optional<Utf16String> http_cache = {});
NonnullRefPtr<PendingResponse> cors_preflight_fetch(Infrastructure::FetchParams const&);
// Stopping the transport ends the load, and cancels the channel if it is open or still holds unread bytes.
FETCH_API NonnullRefPtr<Engine::WholeBodyTransport> create_whole_body_transport(Engine::FetchBodyDeliveryGate&, Engine::FetchByteChannel&, NonnullRefPtr<Engine::FetchLoad>);
void set_sec_fetch_dest_header(Infrastructure::Request&);
void set_sec_fetch_mode_header(Infrastructure::Request&);
void set_sec_fetch_site_header(Infrastructure::Request&);
void set_sec_fetch_user_header(Infrastructure::Request&);
void append_fetch_metadata_headers_for_request(Infrastructure::Request&);
void append_user_agent_client_hints_for_request(Infrastructure::Request&);

FETCH_API Utf16String network_request_failed_error_message(Optional<StringView> error_message);

FETCH_API void set_http_memory_cache_enabled(bool enabled);
// URLs that the embedder names, which any thread may ask about.
class FETCH_API URLSet : public AtomicRefCounted<URLSet> {
public:
    virtual ~URLSet() = default;
    virtual bool contains(URL::URL const&) const = 0;
};
// Sets the URLs whose responses the HTTP memory cache neither serves nor stores, so that each of their requests goes to
// the network, or no such URLs.
FETCH_API void set_urls_that_bypass_http_memory_cache(RefPtr<URLSet const>);
// Sets the URLs whose responses a CORS request of the origin reads as if they were of its own origin, or no such URLs.
FETCH_API void set_urls_readable_by_origin(URL::Origin const&, RefPtr<URLSet const>);
FETCH_API bool http_memory_cache_enabled();
FETCH_API void clear_http_memory_cache_entries();
FETCH_API size_t http_memory_cache_partition_count_for_testing();
bool http_memory_cache_can_hold_body_in_memory(size_t);
void evict_http_memory_cache_entries_over_limits();
FETCH_API Optional<Utf16String> determine_the_http_cache_partition(Infrastructure::Request const&);
FETCH_API void set_disk_cache_enabled_for_navigations_for_testing(bool enabled);
FETCH_API bool disk_cache_enabled_for_navigations_for_testing();

}
