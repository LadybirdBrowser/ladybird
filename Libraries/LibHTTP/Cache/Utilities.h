/*
 * Copyright (c) 2025-2026, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/StringView.h>
#include <AK/Time.h>
#include <AK/Types.h>
#include <LibHTTP/Cache/CacheKey.h>
#include <LibHTTP/Cache/CacheMode.h>
#include <LibHTTP/Forward.h>
#include <LibHTTP/HeaderList.h>
#include <LibURL/Forward.h>

namespace HTTP {

constexpr inline auto TEST_CACHE_ENABLED_HEADER = "X-Ladybird-Enable-Disk-Cache"sv;
constexpr inline auto TEST_CACHE_STATUS_HEADER = "X-Ladybird-Disk-Cache-Status"sv;
constexpr inline auto TEST_CACHE_REVALIDATION_STATUS_HEADER = "X-Ladybird-Revalidation-Status"sv;
constexpr inline auto TEST_CACHE_REQUEST_TIME_OFFSET = "X-Ladybird-Request-Time-Offset"sv;

constexpr inline u64 DEFAULT_MAXIMUM_DISK_CACHE_SIZE = 5 * GiB;

constexpr inline size_t MAXIMUM_VARY_FIELD_COUNT = 32;

i64 compute_maximum_disk_cache_size(u64 free_bytes, u64 limit_maximum_disk_cache_size = DEFAULT_MAXIMUM_DISK_CACHE_SIZE);

String serialize_url_for_cache_storage(URL::URL const&);
CacheKey create_cache_key(StringView url, StringView method);
Optional<Vector<ByteString>> vary_field_names(HeaderList const& response_headers);
Optional<CacheDigest> create_vary_key(HeaderList const& request_headers, HeaderList const& response_headers);

bool is_cacheable(StringView method, HeaderList const&);
bool has_preconditions(HeaderList const& request_headers);
bool request_permits_stale_responses(CacheMode, HeaderList const& request_headers);
bool is_cacheable(u32 status_code, HeaderList const&);
NonnullRefPtr<HeaderList> remove_connection_specific_fields(HeaderList const&);

AK::Duration calculate_freshness_lifetime(u32 status_code, HeaderList const&, AK::Duration current_time_offset_for_testing = {});
AK::Duration calculate_age(HeaderList const&, UnixDateTime request_time, UnixDateTime response_time, AK::Duration current_time_offset_for_testing = {});

enum class CacheLifetimeStatus {
    Fresh,
    Expired,
    MustRevalidate,
    StaleWhileRevalidate,
};
CacheLifetimeStatus cache_lifetime_status(HeaderList const& request_headers, HeaderList const& response_headers, AK::Duration freshness_lifetime, AK::Duration current_age);

void store_header_and_trailer_fields(HeaderList&, HeaderList const&);
bool can_freshen_stored_response(HeaderList const& stored_headers, HeaderList const& not_modified_headers);
void update_header_fields(HeaderList&, HeaderList const&);

bool contains_cache_control_directive(StringView cache_control, StringView directive);
Optional<StringView> extract_cache_control_directive(StringView cache_control, StringView directive);

}
