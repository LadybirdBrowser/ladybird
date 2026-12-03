/*
 * Copyright (c) 2025-2026, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16View.h>
#include <LibHTTP/Cache/DiskCache.h>
#include <LibHTTP/Cache/Utilities.h>
#include <LibHTTP/RustInterop.h>
#include <LibURL/URL.h>

namespace HTTP {

static Vector<FFI::FfiHeader, 32> lend_to_ffi(HeaderList const& headers)
{
    return lend_to_ffi(headers.headers());
}

static FFI::FfiDuration duration_to_ffi(AK::Duration duration)
{
    auto time = duration.to_timespec();
    return { .seconds = time.tv_sec, .nanoseconds = static_cast<u32>(time.tv_nsec) };
}

static AK::Duration duration_from_ffi(FFI::FfiDuration const& duration)
{
    return AK::Duration::maybe_from_seconds_and_nanoseconds(duration.seconds, duration.nanoseconds).release_value();
}

static FFI::FfiCacheDigest digest_to_ffi(CacheDigest const& digest)
{
    FFI::FfiCacheDigest ffi_digest;
    digest.bytes.span().copy_to({ ffi_digest.bytes, sizeof(ffi_digest.bytes) });
    return ffi_digest;
}

static CacheDigest digest_from_ffi(FFI::FfiCacheDigest const& digest)
{
    return CacheDigest::from_bytes({ digest.bytes, sizeof(digest.bytes) }).release_value();
}

static void append_byte_string_from_ffi(void* ctx, ReadonlyBytes bytes)
{
    static_cast<Vector<ByteString>*>(ctx)->append(ByteString { bytes });
}

static void append_header_from_ffi(void* ctx, ReadonlyBytes name, ReadonlyBytes value)
{
    static_cast<HeaderList*>(ctx)->append({ ByteString { name }, ByteString { value } });
}

i64 compute_maximum_disk_cache_size(u64 free_bytes, u64 limit_maximum_disk_cache_size)
{
    return FFI::http_compute_maximum_disk_cache_size(free_bytes, limit_maximum_disk_cache_size);
}

i64 compute_maximum_disk_cache_entry_size(i64 maximum_disk_cache_size)
{
    return FFI::http_compute_maximum_disk_cache_entry_size(maximum_disk_cache_size);
}

String serialize_url_for_cache_storage(URL::URL const& url)
{
    return url.serialize(URL::ExcludeFragment::Yes);
}

CacheDigest create_cache_key(Utf16View const& partition, StringView url, StringView method)
{
    // NB: Hash the code units rather than the string's storage, so the same text always gives the same key.
    Vector<u16, 256> code_units;
    code_units.ensure_capacity(partition.length_in_code_units());
    for (size_t i = 0; i < partition.length_in_code_units(); ++i)
        code_units.unchecked_append(partition.code_unit_at(i));

    return digest_from_ffi(FFI::http_create_cache_key(code_units.span(), url.bytes(), method.bytes()));
}

CacheKey create_cache_key(StringView url, StringView method)
{
    return { MUST(String::from_utf8(url)), MUST(String::from_utf8(method)) };
}

// https://httpwg.org/specs/rfc9111.html#caching.negotiated.responses
Optional<Vector<ByteString>> vary_field_names(HeaderList const& response_headers)
{
    Vector<ByteString> field_names;
    if (!FFI::http_vary_field_names(lend_to_ffi(response_headers).span(), &field_names, append_byte_string_from_ffi))
        return {};
    return field_names;
}

Optional<CacheDigest> create_vary_key(HeaderList const& request_headers, HeaderList const& response_headers)
{
    FFI::FfiCacheDigest vary_key {};
    if (!FFI::http_create_vary_key(lend_to_ffi(request_headers).span(), lend_to_ffi(response_headers).span(), &vary_key))
        return {};
    return digest_from_ffi(vary_key);
}

LexicalPath path_for_cache_entry(LexicalPath const& cache_directory, CacheDigest const& cache_key, CacheDigest const& vary_key)
{
    auto ffi_cache_key = digest_to_ffi(cache_key);
    auto ffi_vary_key = digest_to_ffi(vary_key);

    ByteString name;
    FFI::http_cache_entry_file_name(&ffi_cache_key, &ffi_vary_key, &name, [](void* ctx, ReadonlyBytes bytes) {
        *static_cast<ByteString*>(ctx) = ByteString { bytes };
    });
    return cache_directory.append(name);
}

// https://httpwg.org/specs/rfc9111.html#response.cacheability
bool is_cacheable(StringView method, HTTP::HeaderList const& request_headers)
{
    return FFI::http_is_cacheable_request(method.bytes(), lend_to_ffi(request_headers).span());
}

// https://httpwg.org/specs/rfc9110.html#preconditions
bool has_preconditions(HeaderList const& request_headers)
{
    return FFI::http_has_preconditions(lend_to_ffi(request_headers).span());
}

bool request_permits_stale_responses(CacheMode cache_mode, HeaderList const& request_headers)
{
    return FFI::http_request_permits_stale_responses(to_underlying(cache_mode), lend_to_ffi(request_headers).span());
}

// https://httpwg.org/specs/rfc9111.html#response.cacheability
bool is_cacheable(u32 status_code, HeaderList const& headers)
{
    return FFI::http_is_cacheable_response(status_code, lend_to_ffi(headers).span());
}

// https://httpwg.org/specs/rfc9111.html#storing.fields
bool is_header_exempted_from_storage(StringView name)
{
    return FFI::http_is_header_exempted_from_storage(name.bytes());
}

// https://httpwg.org/specs/rfc9111.html#storing.fields
NonnullRefPtr<HeaderList> remove_connection_specific_fields(HeaderList const& headers)
{
    auto result = HeaderList::create();
    FFI::http_remove_connection_specific_fields(lend_to_ffi(headers).span(), result.ptr(), append_header_from_ffi);
    return result;
}

// https://httpwg.org/specs/rfc9111.html#calculating.freshness.lifetime
AK::Duration calculate_freshness_lifetime(u32 status_code, HeaderList const& headers, AK::Duration current_time_offset_for_testing)
{
    return duration_from_ffi(FFI::http_calculate_freshness_lifetime(status_code, lend_to_ffi(headers).span(), duration_to_ffi(current_time_offset_for_testing)));
}

// https://httpwg.org/specs/rfc9111.html#age.calculations
AK::Duration calculate_age(HeaderList const& headers, UnixDateTime request_time, UnixDateTime response_time, AK::Duration current_time_offset_for_testing)
{
    return duration_from_ffi(FFI::http_calculate_age(
        lend_to_ffi(headers).span(),
        duration_to_ffi(request_time.offset_to_epoch()),
        duration_to_ffi(response_time.offset_to_epoch()),
        duration_to_ffi(current_time_offset_for_testing)));
}

// https://httpwg.org/specs/rfc5861.html#n-the-stale-while-revalidate-cache-control-extension
AK::Duration calculate_stale_while_revalidate_lifetime(HeaderList const& headers, AK::Duration freshness_lifetime)
{
    return duration_from_ffi(FFI::http_calculate_stale_while_revalidate_lifetime(lend_to_ffi(headers).span(), duration_to_ffi(freshness_lifetime)));
}

CacheLifetimeStatus cache_lifetime_status(HeaderList const& request_headers, HeaderList const& response_headers, AK::Duration freshness_lifetime, AK::Duration current_age)
{
    switch (FFI::http_cache_lifetime_status(lend_to_ffi(request_headers).span(), lend_to_ffi(response_headers).span(), duration_to_ffi(freshness_lifetime), duration_to_ffi(current_age))) {
    case FFI::FfiCacheLifetimeStatus::Fresh:
        return CacheLifetimeStatus::Fresh;
    case FFI::FfiCacheLifetimeStatus::Expired:
        return CacheLifetimeStatus::Expired;
    case FFI::FfiCacheLifetimeStatus::MustRevalidate:
        return CacheLifetimeStatus::MustRevalidate;
    case FFI::FfiCacheLifetimeStatus::StaleWhileRevalidate:
        return CacheLifetimeStatus::StaleWhileRevalidate;
    }
    VERIFY_NOT_REACHED();
}

// https://httpwg.org/specs/rfc9111.html#validation.sent
RevalidationAttributes RevalidationAttributes::create(HeaderList const& headers)
{
    RevalidationAttributes attributes;
    attributes.etag = headers.get("ETag"sv);
    attributes.last_modified = headers.get("Last-Modified"sv);

    return attributes;
}

// https://httpwg.org/specs/rfc9111.html#storing.fields
void store_header_and_trailer_fields(HeaderList& stored_headers, HeaderList const& response_headers)
{
    for (auto const& header : response_headers) {
        if (!is_header_exempted_from_storage(header.name))
            stored_headers.append(header);
    }
}

// https://httpwg.org/specs/rfc9111.html#freshening.responses
bool can_freshen_stored_response(HeaderList const& stored_headers, HeaderList const& not_modified_headers)
{
    return FFI::http_can_freshen_stored_response(lend_to_ffi(stored_headers).span(), lend_to_ffi(not_modified_headers).span());
}

// https://httpwg.org/specs/rfc9111.html#update
void update_header_fields(HeaderList& stored_headers, HeaderList const& received_updated_headers)
{
    // NB: The crate reads the stored headers while it reports the updated ones, so collect those before replacing them.
    auto updated_headers = HeaderList::create();
    FFI::http_update_header_fields(lend_to_ffi(stored_headers).span(), lend_to_ffi(received_updated_headers).span(), updated_headers.ptr(), append_header_from_ffi);

    stored_headers.clear();
    for (auto& header : *updated_headers)
        stored_headers.append(move(header));
}

bool contains_cache_control_directive(StringView cache_control, StringView directive)
{
    return FFI::http_contains_cache_control_directive(cache_control.bytes(), directive.bytes());
}

Optional<StringView> extract_cache_control_directive(StringView cache_control, StringView directive)
{
    auto value = FFI::http_extract_cache_control_directive(cache_control.bytes(), directive.bytes());
    if (!value.has_value)
        return {};
    return cache_control.substring_view(value.subrange.offset, value.subrange.length);
}

Optional<AK::Duration> extract_cache_control_duration_directive(StringView cache_control, StringView directive, Optional<AK::Duration> valueless_fallback)
{
    FFI::FfiOptionalDuration ffi_valueless_fallback {
        .has_value = valueless_fallback.has_value(),
        .duration = duration_to_ffi(valueless_fallback.value_or({})),
    };

    auto duration = FFI::http_extract_cache_control_duration_directive(cache_control.bytes(), directive.bytes(), ffi_valueless_fallback);
    if (!duration.has_value)
        return {};
    return duration_from_ffi(duration.duration);
}

// https://httpwg.org/specs/rfc9111.html#caching.negotiated.responses
Optional<Vector<ByteString>> normalize_request_vary_header_values(StringView header, HeaderList const& request_headers)
{
    Vector<ByteString> values;
    if (!FFI::http_normalize_request_vary_header_values(header.bytes(), lend_to_ffi(request_headers).span(), &values, append_byte_string_from_ffi))
        return {};
    return values;
}

AK::Duration compute_current_time_offset_for_testing(Optional<DiskCache&> disk_cache, HeaderList const& request_headers)
{
    auto is_testing_cache = disk_cache.has_value() && disk_cache->mode() == DiskCache::Mode::Testing;
    return duration_from_ffi(FFI::http_compute_current_time_offset_for_testing(is_testing_cache, lend_to_ffi(request_headers).span()));
}

}
