/*
 * Copyright (c) 2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2025-2026, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/Checked.h>
#include <AK/GenericShorthands.h>
#include <AK/HashMap.h>
#include <LibCore/File.h>
#include <LibCore/MimeData.h>
#include <LibCore/Notifier.h>
#include <LibCore/System.h>
#include <LibHTTP/Cache/DiskCache.h>
#include <LibHTTP/Cache/Utilities.h>
#include <LibHTTP/Cookie/ParsedCookie.h>
#include <LibHTTP/HSTS/ParsedHSTSPolicy.h>
#include <LibHTTP/Status.h>
#include <LibTextCodec/Decoder.h>
#include <RequestServer/AIA.h>
#include <RequestServer/CURL.h>
#include <RequestServer/CertificateExceptions.h>
#include <RequestServer/ConnectionFromClient.h>
#include <RequestServer/ControlConnectionFromClient.h>
#include <RequestServer/Request.h>
#include <RequestServer/Resolver.h>
#include <RequestServer/ResourceSubstitutionMap.h>
#include <string.h>

namespace RequestServer {

extern OwnPtr<ResourceSubstitutionMap> g_resource_substitution_map;

static long s_connect_timeout_seconds = 90L;
static constexpr long s_alternative_service_connect_timeout_seconds = 2L;

static constexpr size_t max_response_header_count = 1000;
static AK::Duration s_wait_for_cache_timeout = AK::Duration::from_seconds(10);
static AK::Duration s_maximum_wait_for_cache = AK::Duration::from_seconds(30);
static AK::Duration s_revalidation_stall_timeout = AK::Duration::from_seconds(30);

// Let Fetch authorize credentials; otherwise curl sends URL credentials itself.
static ByteString url_without_credentials(URL::URL url)
{
    url.set_username(""sv);
    url.set_password(""sv);
    return url.to_byte_string();
}

// https://everything.curl.dev/internals/content-encoding.html#supported-content-encodings
static bool curl_supports_content_encoding(StringView encoding)
{
    static auto const* version_info = curl_version_info(CURLVERSION_NOW);
    VERIFY(version_info);

    if (encoding.is_one_of_ignoring_ascii_case("identity"sv, "none"sv))
        return true;
    if ((version_info->features & CURL_VERSION_LIBZ) && encoding.is_one_of_ignoring_ascii_case("deflate"sv, "gzip"sv, "x-gzip"sv))
        return true;

#ifdef CURL_VERSION_BROTLI
    if ((version_info->features & CURL_VERSION_BROTLI) && encoding.equals_ignoring_ascii_case("br"sv))
        return true;
#endif
#ifdef CURL_VERSION_ZSTD
    if ((version_info->features & CURL_VERSION_ZSTD) && encoding.equals_ignoring_ascii_case("zstd"sv))
        return true;
#endif

    return false;
}

static bool response_has_unsupported_content_encoding(HTTP::HeaderList const& headers)
{
    auto content_encoding = headers.get("Content-Encoding"sv);
    if (!content_encoding.has_value())
        return false;

    for (auto encoding : content_encoding->view().split_view(',')) {
        encoding = HTTP::normalize_header_value(encoding);
        if (!encoding.is_empty() && !curl_supports_content_encoding(encoding))
            return true;
    }

    return false;
}

static void log_network_activity(URL::URL const& url, ByteString const& method, void* curl_easy_handle, int curl_result_code, bool is_revalidation, RequestType type)
{
    if constexpr (!REQUESTSERVER_WIRE_DEBUG)
        return;
    if (!curl_easy_handle)
        return;

    auto get_off = [&](auto option) {
        curl_off_t value = 0;
        (void)curl_easy_getinfo(curl_easy_handle, option, &value);
        return value;
    };
    auto get_long = [&](auto option) {
        long value = 0;
        (void)curl_easy_getinfo(curl_easy_handle, option, &value);
        return value;
    };

    long http_status = get_long(CURLINFO_RESPONSE_CODE);
    long http_version = get_long(CURLINFO_HTTP_VERSION);

    auto queue_us = get_off(CURLINFO_QUEUE_TIME_T);
    auto namelookup_us = get_off(CURLINFO_NAMELOOKUP_TIME_T);
    auto connect_us = get_off(CURLINFO_CONNECT_TIME_T);
    auto appconnect_us = get_off(CURLINFO_APPCONNECT_TIME_T);
    auto pretransfer_us = get_off(CURLINFO_PRETRANSFER_TIME_T);
    auto starttransfer_us = get_off(CURLINFO_STARTTRANSFER_TIME_T);
    auto total_us = get_off(CURLINFO_TOTAL_TIME_T);
    auto bytes_downloaded = get_off(CURLINFO_SIZE_DOWNLOAD_T);
    auto bytes_uploaded = get_off(CURLINFO_SIZE_UPLOAD_T);
    auto download_speed_bps = get_off(CURLINFO_SPEED_DOWNLOAD_T);

    // libcurl phase timings are cumulative from t=0, but skipped phases (e.g. DNS/TCP/TLS on a
    // reused connection) are reported as 0, breaking the monotonic ordering. Clamp each marker
    // to the previous one so skipped phases yield a 0-length delta instead of double-counting.
    auto clamp = [](curl_off_t marker, curl_off_t previous) { return marker > previous ? marker : previous; };
    auto m_queue = queue_us;
    auto m_namelookup = clamp(namelookup_us, m_queue);
    auto m_connect = clamp(connect_us, m_namelookup);
    auto m_appconnect = clamp(appconnect_us, m_connect);
    auto m_pretransfer = clamp(pretransfer_us, m_appconnect);
    auto m_starttransfer = clamp(starttransfer_us, m_pretransfer);
    auto m_total = clamp(total_us, m_starttransfer);

    auto us_to_ms = [](curl_off_t us) { return static_cast<double>(us) / 1000.0; };
    auto queue_ms = us_to_ms(m_queue);
    auto dns_ms = us_to_ms(m_namelookup - m_queue);
    auto tcp_ms = us_to_ms(m_connect - m_namelookup);
    auto tls_ms = us_to_ms(m_appconnect - m_connect);
    auto request_ms = us_to_ms(m_pretransfer - m_appconnect);
    auto wait_ms = us_to_ms(m_starttransfer - m_pretransfer);
    auto body_ms = us_to_ms(m_total - m_starttransfer);
    auto total_ms = us_to_ms(m_total);

    auto kib = [](curl_off_t bytes) { return static_cast<double>(bytes) / 1024.0; };

    StringView http_version_str = "HTTP/?"sv;
    switch (http_version) {
    case CURL_HTTP_VERSION_1_0:
        http_version_str = "HTTP/1.0"sv;
        break;
    case CURL_HTTP_VERSION_1_1:
        http_version_str = "HTTP/1.1"sv;
        break;
    case CURL_HTTP_VERSION_2_0:
        http_version_str = "HTTP/2"sv;
        break;
    case CURL_HTTP_VERSION_3:
        http_version_str = "HTTP/3"sv;
        break;
    default:
        break;
    }

    StringView kind;
    if (curl_result_code != CURLE_OK)
        kind = "FAIL"sv;
    else if (is_revalidation && http_status == 304)
        kind = "REVAL-304"sv;
    else if (is_revalidation)
        kind = "REVAL-FULL"sv;
    else
        kind = "DOWNLOAD"sv;

    StringView background = type == RequestType::BackgroundRevalidation ? " [bg]"sv : ""sv;

    if (curl_result_code != CURLE_OK) {
        char const* err = curl_easy_strerror(static_cast<CURLcode>(curl_result_code));
        dbgln_if(REQUESTSERVER_WIRE_DEBUG, "RequestServer wire: {}{} {} {} -> error: {} (after {:.1} ms, wire {:.1} KiB)",
            kind, background, method, url, err, total_ms, kib(bytes_downloaded));
        return;
    }

    auto wire_kibps_during_body = body_ms > 0.0
        ? kib(bytes_downloaded) / (body_ms / 1000.0)
        : 0.0;

    dbgln_if(REQUESTSERVER_WIRE_DEBUG, "RequestServer wire: {}{} {} {} {} -> {} | wire {:.1} KiB sent {:.1} KiB | total {:.1} ms = queue {:.1} + dns {:.1} + tcp {:.1} + tls {:.1} + req {:.1} + wait {:.1} + body {:.1} | wire {:.1} KiB/s avg, {:.1} KiB/s during body",
        kind, background, method, url, http_version_str, http_status,
        kib(bytes_downloaded), kib(bytes_uploaded),
        total_ms, queue_ms, dns_ms, tcp_ms, tls_ms, request_ms, wait_ms, body_ms,
        kib(download_speed_bps), wire_kibps_during_body);
}

struct WireStats {
    // Decoded-side (sampled in on_data_received, after curl decompresses)
    Optional<MonotonicTime> first_chunk_at;
    Optional<MonotonicTime> last_chunk_at;
    u64 chunk_count { 0 };
    u64 total_decoded_bytes { 0 };
    u64 min_chunk_bytes { NumericLimits<u64>::max() };
    u64 max_chunk_bytes { 0 };
    AK::Duration sum_inter_chunk_gaps;
    AK::Duration max_inter_chunk_gap;
    u64 stall_count_100ms { 0 };
    AK::Duration max_stall_started_at;
    u64 bytes_at_max_stall { 0 };

    // Wire-side (sampled in CURLOPT_XFERINFOFUNCTION, before decompression)
    Optional<MonotonicTime> first_wire_byte_at;
    Optional<MonotonicTime> last_wire_byte_at;
    curl_off_t last_wire_dlnow { 0 };
    AK::Duration max_wire_gap;
    AK::Duration max_wire_stall_started_at;
    curl_off_t wire_bytes_at_max_stall { 0 };
    u64 wire_stall_count_100ms { 0 };

    // Internal-pipeline lifecycle (set by state-machine handlers).
    // Lets us see how much wall time we burned in our own code paths
    // (cache lookup, our DNS resolver, cookie IPC, curl setup) before
    // libcurl ever saw the request.
    Optional<MonotonicTime> created_at;
    Optional<MonotonicTime> dns_started_at;
    Optional<MonotonicTime> dns_completed_at;
    Optional<MonotonicTime> cookie_started_at;
    Optional<MonotonicTime> cookie_completed_at;
    Optional<MonotonicTime> curl_added_at;
    Optional<MonotonicTime> complete_observed_at;

    // WebContent-side back-pressure on our outgoing pipe. Updated by
    // write_queued_bytes_without_blocking when the pipe returns EAGAIN
    // (WebContent isn't draining fast enough — typically because its main
    // thread is busy parsing, running JS, etc.). `current_window_started`
    // is set on entry to a back-pressure window and cleared when we resume
    // writing successfully.
    Optional<MonotonicTime> current_pressure_window_started;
    AK::Duration total_pipe_back_pressure;
    u64 pipe_back_pressure_events { 0 };
    u64 max_buffered_bytes { 0 };
};

static HashMap<Request const*, WireStats>& wire_stats()
{
    static HashMap<Request const*, WireStats> map;
    return map;
}

static void record_chunk(Request const* request, size_t bytes)
{
    if constexpr (!REQUESTSERVER_WIRE_DEBUG)
        return;
    auto now = MonotonicTime::now();
    auto& stats = wire_stats().ensure(request);

    if (stats.chunk_count == 0) {
        stats.first_chunk_at = now;
    } else {
        auto gap = now - *stats.last_chunk_at;
        stats.sum_inter_chunk_gaps = stats.sum_inter_chunk_gaps + gap;
        if (gap > stats.max_inter_chunk_gap) {
            stats.max_inter_chunk_gap = gap;
            stats.max_stall_started_at = *stats.last_chunk_at - *stats.first_chunk_at;
            stats.bytes_at_max_stall = stats.total_decoded_bytes;
        }
        if (gap > AK::Duration::from_milliseconds(100))
            stats.stall_count_100ms += 1;
    }

    stats.last_chunk_at = now;
    stats.chunk_count += 1;
    stats.total_decoded_bytes += bytes;
    if (bytes < stats.min_chunk_bytes)
        stats.min_chunk_bytes = bytes;
    if (bytes > stats.max_chunk_bytes)
        stats.max_chunk_bytes = bytes;
}

static int on_xferinfo(void* user_data, curl_off_t /*dltotal*/, curl_off_t dlnow, curl_off_t /*ultotal*/, curl_off_t ulnow)
{
    if (ulnow > 0)
        static_cast<Request*>(user_data)->did_send_request_body_bytes(static_cast<u64>(ulnow));

    if constexpr (!REQUESTSERVER_WIRE_DEBUG)
        return 0;
    auto* request = static_cast<Request const*>(user_data);
    if (dlnow <= 0)
        return 0;

    auto& stats = wire_stats().ensure(request);
    if (dlnow == stats.last_wire_dlnow)
        return 0;

    auto now = MonotonicTime::now();
    if (!stats.first_wire_byte_at.has_value())
        stats.first_wire_byte_at = now;
    if (stats.last_wire_byte_at.has_value()) {
        auto gap = now - *stats.last_wire_byte_at;
        if (gap > stats.max_wire_gap) {
            stats.max_wire_gap = gap;
            stats.max_wire_stall_started_at = *stats.last_wire_byte_at - *stats.first_wire_byte_at;
            stats.wire_bytes_at_max_stall = stats.last_wire_dlnow;
        }
        if (gap > AK::Duration::from_milliseconds(100))
            stats.wire_stall_count_100ms += 1;
    }
    stats.last_wire_byte_at = now;
    stats.last_wire_dlnow = dlnow;
    return 0;
}

static void log_chunk_stats(Request const* request)
{
    if constexpr (!REQUESTSERVER_WIRE_DEBUG)
        return;
    auto it = wire_stats().find(request);
    if (it == wire_stats().end())
        return;
    auto const& s = it->value;
    if (s.chunk_count == 0)
        return;

    auto kib = [](u64 b) { return static_cast<double>(b) / 1024.0; };
    auto kib_off = [](curl_off_t b) { return static_cast<double>(b) / 1024.0; };
    auto decoded_span = (s.last_chunk_at.has_value() && s.first_chunk_at.has_value())
        ? *s.last_chunk_at - *s.first_chunk_at
        : AK::Duration {};
    auto decoded_span_ms = decoded_span.to_milliseconds();
    auto avg_gap_ms = s.chunk_count > 1
        ? static_cast<double>(s.sum_inter_chunk_gaps.to_microseconds()) / 1000.0 / static_cast<double>(s.chunk_count - 1)
        : 0.0;
    auto avg_chunk = s.total_decoded_bytes / s.chunk_count;
    auto decoded_kibps = decoded_span_ms > 0
        ? kib(s.total_decoded_bytes) / (static_cast<double>(decoded_span_ms) / 1000.0)
        : 0.0;

    dbgln_if(REQUESTSERVER_WIRE_DEBUG, "RequestServer wire+:  decoded chunks={} bytes={:.1} KiB span={} ms thru={:.1} KiB/s | gap avg={:.1} ms max={} ms stalls(>100ms)={} | worst gap began at +{} ms after {:.1} KiB decoded | chunk bytes avg={} min={} max={}",
        s.chunk_count, kib(s.total_decoded_bytes), decoded_span_ms, decoded_kibps,
        avg_gap_ms, s.max_inter_chunk_gap.to_milliseconds(), s.stall_count_100ms,
        s.max_stall_started_at.to_milliseconds(), kib(s.bytes_at_max_stall),
        avg_chunk, s.min_chunk_bytes, s.max_chunk_bytes);

    if (s.first_wire_byte_at.has_value() && s.last_wire_byte_at.has_value()) {
        auto wire_span = *s.last_wire_byte_at - *s.first_wire_byte_at;
        auto wire_span_ms = wire_span.to_milliseconds();
        auto wire_kibps = wire_span_ms > 0
            ? kib_off(s.last_wire_dlnow) / (static_cast<double>(wire_span_ms) / 1000.0)
            : 0.0;
        auto compression_ratio = s.last_wire_dlnow > 0
            ? static_cast<double>(s.total_decoded_bytes) / static_cast<double>(s.last_wire_dlnow)
            : 0.0;
        dbgln_if(REQUESTSERVER_WIRE_DEBUG, "RequestServer wire++: wire bytes={:.1} KiB span={} ms thru={:.1} KiB/s | wire max gap={} ms stalls(>100ms)={} | worst wire gap began at +{} ms after {:.1} KiB on the wire | compression={:.2}x",
            kib_off(s.last_wire_dlnow), wire_span_ms, wire_kibps,
            s.max_wire_gap.to_milliseconds(), s.wire_stall_count_100ms,
            s.max_wire_stall_started_at.to_milliseconds(), kib_off(s.wire_bytes_at_max_stall),
            compression_ratio);
    }

    // wire^: pre-network time spent inside RequestServer (cache + our DNS resolver + cookie IPC
    // + curl setup), and the gap between the wire going quiet and us actually emitting this log
    // entry. Useful to see if a long "total" was actually our pipeline rather than the network.
    if (s.created_at.has_value()) {
        auto delta_ms = [](Optional<MonotonicTime> const& a, Optional<MonotonicTime> const& b) -> i64 {
            if (!a.has_value() || !b.has_value())
                return -1;
            return (*b - *a).to_milliseconds();
        };

        // Cache + Init + WaitForCache: from creation to start of DNS lookup.
        auto pre_dns_ms = delta_ms(s.created_at, s.dns_started_at);
        // Our DNS resolver (note: distinct from libcurl's `dns` field, which is 0 because we
        // pre-resolve and pass via CURLOPT_RESOLVE).
        auto our_dns_ms = delta_ms(s.dns_started_at, s.dns_completed_at);
        // Cookie IPC round-trip to the UI process.
        auto cookie_ms = delta_ms(s.cookie_started_at, s.cookie_completed_at);
        // Time from the last completed pre-network step to curl_multi_add_handle.
        auto curl_setup_ms = [&]() -> i64 {
            Optional<MonotonicTime> last_pre_curl;
            if (s.cookie_completed_at.has_value())
                last_pre_curl = s.cookie_completed_at;
            else if (s.dns_completed_at.has_value())
                last_pre_curl = s.dns_completed_at;
            else
                last_pre_curl = s.created_at;
            return delta_ms(last_pre_curl, s.curl_added_at);
        }();
        auto pre_curl_total_ms = delta_ms(s.created_at, s.curl_added_at);

        // Drain delay: time between the last byte arriving and check_active_requests draining
        // the completion. Non-zero would mean we noticed completion later than curl did.
        Optional<MonotonicTime> last_activity;
        if (s.last_wire_byte_at.has_value())
            last_activity = s.last_wire_byte_at;
        else if (s.last_chunk_at.has_value())
            last_activity = s.last_chunk_at;
        auto drain_delay_ms = delta_ms(last_activity, s.complete_observed_at);

        auto fmt_ms = [](i64 ms) -> ByteString {
            return ms < 0 ? ByteString { "-" } : ByteString::formatted("{}", ms);
        };

        ByteString back_pressure_summary;
        if (s.pipe_back_pressure_events > 0) {
            back_pressure_summary = ByteString::formatted(
                " | pipe back-pressure events={} total={} ms peak-buffered={} bytes",
                s.pipe_back_pressure_events,
                s.total_pipe_back_pressure.to_milliseconds(),
                s.max_buffered_bytes);
        }

        dbgln_if(REQUESTSERVER_WIRE_DEBUG, "RequestServer wire^:  internal pre-curl={} ms = cache+init {} + our-dns {} + cookie {} + curl-setup {} | drain delay {} ms{}",
            fmt_ms(pre_curl_total_ms), fmt_ms(pre_dns_ms), fmt_ms(our_dns_ms),
            fmt_ms(cookie_ms), fmt_ms(curl_setup_ms), fmt_ms(drain_delay_ms),
            back_pressure_summary);
    }
}

static void mark_lifecycle_event(Request const* request, Optional<MonotonicTime> WireStats::* field)
{
    if constexpr (!REQUESTSERVER_WIRE_DEBUG)
        return;
    wire_stats().ensure(request).*field = MonotonicTime::now();
}

NonnullOwnPtr<Request> Request::fetch(
    u64 request_id,
    Optional<HTTP::DiskCache&> disk_cache,
    Optional<HTTP::NetworkIsolationKey> network_isolation_key,
    HTTP::CacheMode cache_mode,
    ConnectionFromClient& client,
    void* curl_multi,
    Resolver& resolver,
    URL::URL url,
    ByteString method,
    NonnullRefPtr<HTTP::HeaderList> request_headers,
    ByteBuffer request_body,
    HTTP::Cookie::IncludeCredentials include_credentials,
    HTTP::Cookie::SameSiteContext same_site_context,
    Optional<Requests::RequestTransferLeaseKey> transfer_lease,
    Optional<u32> address_selection_hint,
    bool notify_on_cache_miss)
{
    auto request = adopt_own(*new Request { request_id, RequestType::Fetch, disk_cache, move(network_isolation_key), cache_mode, client, curl_multi, resolver, move(url), move(method), move(request_headers), move(request_body), include_credentials, same_site_context, move(transfer_lease) });
    request->m_address_selection_hint = address_selection_hint;
    request->m_notify_on_cache_miss = notify_on_cache_miss;
    request->process();

    return request;
}

NonnullOwnPtr<Request> Request::connect(
    u64 request_id,
    ConnectionFromClient& client,
    void* curl_multi,
    Resolver& resolver,
    URL::URL url,
    CacheLevel cache_level)
{
    auto request = adopt_own(*new Request { request_id, client, curl_multi, resolver, move(url) });
    request->m_connect_cache_level = cache_level;
    request->transition_to_state(State::DNSLookup);
    return request;
}

NonnullOwnPtr<Request> Request::revalidate(
    u64 request_id,
    Optional<HTTP::DiskCache&> disk_cache,
    HTTP::NetworkIsolationKey network_isolation_key,
    ConnectionFromClient& client,
    void* curl_multi,
    Resolver& resolver,
    URL::URL url,
    ByteString method,
    NonnullRefPtr<HTTP::HeaderList> request_headers,
    ByteBuffer request_body,
    HTTP::Cookie::IncludeCredentials include_credentials,
    HTTP::Cookie::SameSiteContext same_site_context)
{
    // Revalidation headers must not leak into the initiating request.
    request_headers = HTTP::HeaderList::create(request_headers->headers());

    auto request = adopt_own(*new Request { request_id, RequestType::BackgroundRevalidation, disk_cache, move(network_isolation_key), HTTP::CacheMode::Default, client, curl_multi, resolver, move(url), move(method), move(request_headers), move(request_body), include_credentials, same_site_context });
    request->process();

    return request;
}

Request::Request(
    u64 request_id,
    RequestType type,
    Optional<HTTP::DiskCache&> disk_cache,
    Optional<HTTP::NetworkIsolationKey> network_isolation_key,
    HTTP::CacheMode cache_mode,
    ConnectionFromClient& client,
    void* curl_multi,
    Resolver& resolver,
    URL::URL url,
    ByteString method,
    NonnullRefPtr<HTTP::HeaderList> request_headers,
    ByteBuffer request_body,
    HTTP::Cookie::IncludeCredentials include_credentials,
    HTTP::Cookie::SameSiteContext same_site_context,
    Optional<Requests::RequestTransferLeaseKey> transfer_lease)
    : m_request_id(request_id)
    , m_type(type)
    , m_network_isolation_key(move(network_isolation_key))
    , m_disk_cache(m_network_isolation_key.has_value() && m_network_isolation_key->frame_site.has_value() ? disk_cache : OptionalNone {})
    , m_disk_cache_partition(m_network_isolation_key.has_value() ? m_network_isolation_key->disk_cache_partition() : OptionalNone {})
    , m_cache_mode(cache_mode)
    , m_client(&client)
    , m_curl_multi_handle(curl_multi)
    , m_resolver(resolver)
    , m_url(move(url))
    , m_method(move(method))
    , m_request_headers(move(request_headers))
    , m_request_body(move(request_body))
    , m_include_credentials(include_credentials)
    , m_same_site_context(same_site_context)
    , m_response_headers(HTTP::HeaderList::create())
    , m_transfer_lease(move(transfer_lease))
{
    // A response for another site is only passing through this RequestServer on its way to that site's.
    if (m_disk_cache.has_value() && !process_keeps_responses_under(m_network_isolation_key->top_level_site))
        m_disk_cache.clear();

    if constexpr (REQUESTSERVER_WIRE_DEBUG)
        wire_stats().ensure(this).created_at = MonotonicTime::now();
}

Request::Request(
    u64 request_id,
    ConnectionFromClient& client,
    void* curl_multi,
    Resolver& resolver,
    URL::URL url)
    : m_request_id(request_id)
    , m_type(RequestType::Connect)
    , m_client(&client)
    , m_curl_multi_handle(curl_multi)
    , m_resolver(resolver)
    , m_url(move(url))
    , m_request_headers(HTTP::HeaderList::create())
    , m_response_headers(HTTP::HeaderList::create())
{
    if constexpr (REQUESTSERVER_WIRE_DEBUG)
        wire_stats().ensure(this).created_at = MonotonicTime::now();
}

void Request::set_wait_for_cache_timeout(AK::Duration timeout)
{
    s_wait_for_cache_timeout = timeout;
}

void Request::set_maximum_wait_for_cache(AK::Duration maximum_wait)
{
    s_maximum_wait_for_cache = maximum_wait;
}

void Request::set_revalidation_stall_timeout(AK::Duration timeout)
{
    s_revalidation_stall_timeout = timeout;
}

NonnullOwnPtr<Request> Request::import(
    u64 request_id,
    Optional<HTTP::DiskCache&> disk_cache,
    ConnectionFromClient& client,
    Resolver& resolver,
    Requests::ExportedRequest exported,
    Optional<Requests::RequestTransferLeaseKey> transfer_lease)
{
    auto request = adopt_own(*new Request { request_id, RequestType::Imported, disk_cache, move(exported.network_isolation_key), HTTP::CacheMode::Default, client, nullptr, resolver, move(exported.url), move(exported.method), HTTP::HeaderList::create(move(exported.request_headers)), ByteBuffer {}, HTTP::Cookie::IncludeCredentials::No, {}, move(transfer_lease) });
    request->m_request_start_time = exported.request_start_time;
    request->m_status_code = exported.status_code;
    request->m_reason_phrase = move(exported.reason_phrase);
    request->m_response_headers = HTTP::HeaderList::create(move(exported.response_headers));
    request->m_import = Import {};
    request->m_import->body = exported.body.take_socket();
    request->m_import->status = exported.status.take_socket();
    request->m_import->may_rely_on_certificate_exception = exported.may_rely_on_certificate_exception;
    request->transition_to_state(State::ReadImported);
    return request;
}

Request::~Request()
{
    if constexpr (REQUESTSERVER_DEBUG) {
        if (!m_response_buffer.is_eof())
            dbgln("Warning: Request destroyed with buffered data (it's likely that the client disappeared or the request was cancelled)");
    }

    MUST(free_curl_structs());

    m_response_body_state = ResponseBodyState::Failed;
    finish_response_body_prefix_reads();

    // Held readers would block subsequent requests for the same URL.
    if (m_disk_cache.has_value())
        m_disk_cache->close_entries_read_by(*this);

    // A finished response has closed its entry by now.
    close_disk_cache_entry(DiskCacheEntryOutcome::Incomplete);

    if constexpr (REQUESTSERVER_WIRE_DEBUG)
        wire_stats().remove(this);
}

void Request::notify_request_unblocked(Badge<HTTP::DiskCache>)
{
    // The wait may already have timed out, in which case this request went on without the disk cache.
    if (m_state != State::WaitForCache)
        return;

    if (m_wait_for_cache_timer) {
        m_wait_for_cache_timer->stop();
        m_wait_for_cache_timer = nullptr;
    }
    transition_to_state(State::Init);
}

bool Request::notify_retrieved_http_cookie(Badge<ControlConnectionFromClient>, u64 cookie_request_id, StringView cookie)
{
    if (m_cookie_request_id != cookie_request_id)
        return true;

    if (m_state != State::RetrieveCookie)
        return false;

    mark_lifecycle_event(this, &WireStats::cookie_completed_at);

    // The cookie string goes out as UTF-8, like it does in other browsers. Isomorphic encoding would narrow non-Latin-1
    // characters to unrelated bytes, CR and LF among them.
    if (!cookie.is_empty()) {
        m_request_headers->append({ "Cookie"sv, cookie });
        m_appended_cookie_header = true;
    }

    transition_to_state(State::Fetch);
    return true;
}

bool Request::defer_until_response_cookies_and_hsts_policy_are_stored(Function<void()> continuation)
{
    // Background responses still affect cookies and HSTS.
    if (!first_is_one_of(m_type, RequestType::Fetch, RequestType::BackgroundRevalidation))
        return false;

    switch (m_response_storage_state) {
    case ResponseStorageState::NotStarted:
        break;
    case ResponseStorageState::Pending:
        return true;
    case ResponseStorageState::Done:
        return false;
    }

    m_response_storage_state = ResponseStorageState::Done;

    // https://fetch.spec.whatwg.org/#concept-http-network-fetch
    // 15. If includeCredentials is true, then the user agent should parse and store response `Set-Cookie` headers
    //     given request and response.
    Vector<HTTP::Cookie::ParsedCookie> cookies;
    if (m_include_credentials == HTTP::Cookie::IncludeCredentials::Yes) {
        for (auto const& [name, value] : *m_response_headers) {
            if (!name.equals_ignoring_ascii_case("Set-Cookie"sv))
                continue;
            auto cookie_string = String::from_utf8(value.view());
            if (cookie_string.is_error())
                continue;
            if (auto cookie = HTTP::Cookie::parse_cookie(m_url, cookie_string.value()); cookie.has_value())
                cookies.append(cookie.release_value());
        }
    }

    // https://www.rfc-editor.org/rfc/rfc6797#section-8.1
    // If an HTTP response, received over a secure transport, includes an STS header field, conforming to the grammar
    // specified in Section 6.1, and there are no underlying secure transport errors or warnings, the UA MUST either
    // note the host as a Known HSTS Host or update the UA's cached information for the Known HSTS Host.
    Optional<HTTP::HSTS::ParsedHSTSPolicy> hsts_policy;
    if (m_url.scheme() == "https"sv && m_url.host().has_value() && m_url.host()->is_domain()) {
        // If a UA receives more than one STS header field in an HTTP response message over secure transport, then the
        // UA MUST process only the first such header field.
        for (auto const& [name, value] : *m_response_headers) {
            if (name.equals_ignoring_ascii_case("Strict-Transport-Security"sv)) {
                hsts_policy = HTTP::HSTS::parse_header(value);
                break;
            }
        }
    }

    if (cookies.is_empty() && !hsts_policy.has_value())
        return false;

    auto connection = ControlConnectionFromClient::the();
    if (!connection.has_value())
        return false;

    m_response_storage_state = ResponseStorageState::Pending;
    m_response_storage_continuation = move(continuation);
    m_pending_response_storage = PendingResponseStorage { .cookies = move(cookies), .hsts_policy = move(hsts_policy) };
    request_response_storage(*connection);
    return true;
}

void Request::request_response_storage(ControlConnectionFromClient& connection)
{
    VERIFY(m_response_storage_state == ResponseStorageState::Pending);
    VERIFY(m_pending_response_storage.has_value());

    static u64 s_next_response_storage_request_id = 0;
    m_response_storage_request_id = s_next_response_storage_request_id++;

    connection.async_store_response_cookies_and_hsts_policy(m_client->client_id(), m_request_id, *m_response_storage_request_id, m_url, cookie_partition_context(), m_same_site_context, m_pending_response_storage->cookies, m_pending_response_storage->hsts_policy);
}

bool Request::notify_stored_response_cookies_and_hsts_policy(Badge<ControlConnectionFromClient>, u64 store_request_id)
{
    if (m_response_storage_request_id != store_request_id)
        return true;

    if (m_response_storage_state != ResponseStorageState::Pending)
        return false;

    m_response_storage_state = ResponseStorageState::Done;
    m_pending_response_storage.clear();
    auto continuation = move(m_response_storage_continuation);
    continuation();
    return true;
}

static constexpr size_t max_aia_fetches_per_request = 5;

void Request::notify_fetch_complete(Badge<ConnectionFromClient>, int result_code)
{
    mark_lifecycle_event(this, &WireStats::complete_observed_at);
    handle_fetch_complete(result_code);
}

void Request::handle_fetch_complete(int result_code)
{
    if (result_code == CURLE_OK && defer_until_response_cookies_and_hsts_policy_are_stored([this, result_code] { handle_fetch_complete(result_code); }))
        return;

    if (m_type == RequestType::Fetch || m_type == RequestType::BackgroundRevalidation) {
        log_network_activity(m_url, m_method, m_curl_easy_handle, result_code, is_revalidation_request(), m_type);
        log_chunk_stats(this);
    }

    if (result_code == CURLE_OK)
        update_alternative_services();

    // https://www.rfc-editor.org/rfc/rfc7838#section-2.4
    // Furthermore, if the connection to the alternative service fails or is unresponsive, the client MAY fall back to
    // using the origin or another alternative service.
    if (should_retry_without_alternative_service(result_code)) {
        AlternativeServiceCache::the().mark_broken(m_client->is_private(), m_url, *m_alternative_service, UnixDateTime::now());
        m_alternative_services_disabled = true;
        m_alternative_service.clear();
        m_dns_result = nullptr;
        // The origin may present another certificate than the alternative service did.
        if (m_aia_collector) {
            m_aia_collector->rejected_certificate.clear();
            m_aia_collector->chain_for_system_verifier.clear();
        }

        MUST(free_curl_structs());
        reset_for_retry();
        transition_to_state(State::DNSLookup);
        return;
    }

    // Fetch requires unsupported content codings to be treated as identity:
    // https://fetch.spec.whatwg.org/#handle-content-codings
    //
    // libcurl instead reports CURLE_BAD_CONTENT_ENCODING whenever automatic content decoding encounters an unknown
    // coding. Retry safe requests with decoding disabled so that libcurl passes the response body through unchanged.
    // Restricting this to responses that actually contain an unsupported coding ensures malformed data using a
    // supported coding still produces a network error. Unsafe methods cannot be retried without potentially repeating
    // their side effects, so they continue to fail until content decoding moves out of libcurl.
    // https://github.com/curl/curl/discussions/21293
    if (result_code == CURLE_BAD_CONTENT_ENCODING
        && m_method.is_one_of("GET"sv, "HEAD"sv, "OPTIONS"sv)
        && !m_content_decoding_disabled
        && !m_sent_response_headers_to_client
        && m_bytes_transferred_to_client == 0
        && response_has_unsupported_content_encoding(*m_response_headers)) {
        // The response itself arrived intact, so its cookies and HSTS policy take effect before it is fetched again.
        if (defer_until_response_cookies_and_hsts_policy_are_stored([this, result_code] { handle_fetch_complete(result_code); }))
            return;

        MUST(free_curl_structs());

        m_content_decoding_disabled = true;
        reset_for_retry();
        transition_to_state(State::RetrieveCookie);
        return;
    }

    if (should_retry_after_fetching_aia_intermediate(result_code)) {
        m_curl_result_code = result_code;
        transition_to_state(State::Complete);
        return;
    }

    if (is_revalidation_request()) {
        auto is_not_modified = result_code == CURLE_OK && acquire_status_code() == 304;
        // As with storing a response, a 304 that may rely on a certificate exception must not extend a stored one.
        if (is_not_modified && !may_rely_on_certificate_exception() && HTTP::can_freshen_stored_response(m_cache_entry_reader->response_headers(), *m_response_headers)) {
            if (m_type == RequestType::BackgroundRevalidation && m_disk_cache->mode() == HTTP::DiskCache::Mode::Testing)
                m_response_headers->set({ HTTP::TEST_CACHE_REVALIDATION_STATUS_HEADER, "fresh"sv });

            auto current_time_offset_for_testing = HTTP::compute_current_time_offset_for_testing(m_disk_cache, *m_request_headers);
            m_cache_entry_reader->revalidation_succeeded(m_response_headers, m_request_start_time + current_time_offset_for_testing, UnixDateTime::now() + current_time_offset_for_testing);
            m_cache_entry_was_revalidated = true;
            transition_to_state(m_type == RequestType::Fetch ? State::ReadCache : State::Complete);
            return;
        }

        if (revalidation_failed().is_error())
            return;

        // The client did not request this unmatched 304. Retry without the cache's validators and replace the entry.
        if (is_not_modified && m_type == RequestType::Fetch) {
            MUST(free_curl_structs());
            m_request_headers->delete_all_matching([](auto const& header) { return header.name.is_one_of_ignoring_ascii_case("If-None-Match"sv, "If-Modified-Since"sv); });
            reset_for_retry();
            transition_to_state(State::Init);
            return;
        }

        // Only forward the response to the client if the network request actually produced one. If the request failed
        // at the transport level (e.g. connection refused), there's no response; fall through so the request completes
        // with a network error — exactly like a non-revalidation request whose connection failed. Otherwise, the client
        // would receive an empty response with HTTP status 0 — and then wait forever for a body that will never arrive.
        if (result_code == CURLE_OK)
            transfer_headers_to_client_if_needed();
    }

    // https://fetch.spec.whatwg.org/#concept-http-network-fetch
    // 11. If bytes is failure, then terminate fetchParams’s controller.
    // NB: A decoding failure is a body error after the response headers arrived. Expose that response even if libcurl
    //     could not produce a single decoded byte, after storing its cookies and HSTS policy.
    if (result_code == CURLE_BAD_CONTENT_ENCODING) {
        if (defer_until_response_cookies_and_hsts_policy_are_stored([this, result_code] { handle_fetch_complete(result_code); }))
            return;
        transfer_headers_to_client_if_needed();
    }

    m_curl_result_code = result_code;

    if (m_response_buffer.is_eof()) {
        transition_to_state(State::Complete);
        return;
    }

    // The client hasn't taken the whole response yet, and it may never do so. Requests waiting on the cache entry
    // shouldn't have to wait for it.
    close_disk_cache_entry(result_code == CURLE_OK ? DiskCacheEntryOutcome::Complete : DiskCacheEntryOutcome::Incomplete);
}

void Request::reset_for_retry()
{
    m_response_headers->clear();
    m_reason_phrase.clear();
    m_status_code.clear();
    m_response_storage_state = ResponseStorageState::NotStarted;

    if constexpr (REQUESTSERVER_WIRE_DEBUG) {
        wire_stats().remove(this);
        wire_stats().ensure(this).created_at = MonotonicTime::now();
    }

    // Refresh cookies on retry, replacing only our own Cookie field. Client fields precede it; validators may follow.
    if (exchange(m_appended_cookie_header, false)) {
        auto const& headers = m_request_headers->headers();
        auto cookie_index = headers.size();
        for (size_t i = headers.size(); i > 0; --i) {
            if (headers[i - 1].name.equals_ignoring_ascii_case("Cookie"sv)) {
                cookie_index = i - 1;
                break;
            }
        }
        VERIFY(cookie_index < headers.size());
        size_t index = 0;
        m_request_headers->delete_all_matching([&](auto const&) { return index++ == cookie_index; });
    }
}

void Request::update_alternative_services()
{
    if (m_proxy.has_value() || m_url.scheme() != "https"sv || !m_url.host().has_value())
        return;

    auto alt_svc = m_response_headers->get("Alt-Svc"sv);
    if (!alt_svc.has_value())
        return;

    AK::Duration age;
    if (auto value = m_response_headers->get("Age"sv); value.has_value()) {
        if (auto seconds = value->to_number<u32>(); seconds.has_value())
            age = AK::Duration::from_seconds(*seconds);
    }

    AlternativeServiceCache::the().update(m_client->is_private(), m_url, *alt_svc, UnixDateTime::now(), age);
}

bool Request::should_retry_without_alternative_service(int curl_result_code) const
{
    if (!m_alternative_service.has_value() || curl_result_code == CURLE_OK)
        return false;
    if (m_sent_response_headers_to_client || m_bytes_transferred_to_client > 0 || !m_response_headers->is_empty())
        return false;

    // Retrying before the handshake completes cannot repeat server-side effects.
    if (!m_method.is_one_of("GET"sv, "HEAD"sv, "OPTIONS"sv)) {
        curl_off_t handshake_time = 0;
        if (curl_easy_getinfo(m_curl_easy_handle, CURLINFO_APPCONNECT_TIME_T, &handshake_time) != CURLE_OK || handshake_time != 0)
            return false;
    }

    return true;
}

bool Request::should_retry_after_fetching_aia_intermediate(int curl_result_code) const
{
    return m_type == RequestType::Fetch
        && curl_result_code == CURLE_PEER_FAILED_VERIFICATION
        && m_aia_collector
        && !m_aia_collector->pending_urls.is_empty()
        && m_aia_fetch_count < max_aia_fetches_per_request;
}

void Request::start_aia_fetch_and_retry()
{
    ++m_aia_fetch_count;
    auto url = m_aia_collector->pending_urls.take_first();
    m_aia_collector->attempted_urls.set(url);
    dbgln_if(REQUESTSERVER_DEBUG, "AIA: fetching missing intermediate from {} (attempt {})", url, m_aia_fetch_count);
    // The fetch can finish sync; a curl_easy_init fail immediately retries this request, and retry_after_aia ignores a
    // not-already-waiting request. So enter the state first, or that retry is dropped with nothing to wake the request.
    transition_to_state(State::WaitForAIA);
    m_client->fetch_aia_intermediate({}, url, m_request_id);
}

void Request::retry_after_aia(Badge<ConnectionFromClient>)
{
    if (m_state != State::WaitForAIA)
        return;

    // Frees curl_slist allocations from the previous attempt too: handle_fetch_state() builds a fresh header, resolve
    // and connect-to list every time, so keeping only the easy handle would strand them until the request is destroyed.
    MUST(free_curl_structs());

    m_curl_result_code = {};
    if (m_aia_collector) {
        m_aia_collector->pending_urls.clear();
        m_aia_collector->rejected_certificate.clear();
        m_aia_collector->chain_for_system_verifier.clear();
    }
    transition_to_state(State::Fetch);
}

void Request::transition_to_state(State state)
{
    // Let clients stop waiting for a cache-only result before DNS or a stalled cache writer can delay the response.
    if (m_notify_on_cache_miss && !m_informed_client_requires_network
        && (state == State::DNSLookup || state == State::WaitForCache)) {
        m_informed_client_requires_network = true;
        m_client->async_request_requires_network(m_request_id);
    }
    dbgln_if(REQUESTSERVER_DEBUG, "Request::Transition[{}]: {} -> {} ({} {})", m_request_id, state_name(m_state), state_name(state), m_method, m_url);
    m_state = state;
    mark_activity();
    process();
}

void Request::process()
{
    switch (m_state) {
    case State::Init:
        handle_initial_state();
        break;
    case State::ReadCache:
        handle_read_cache_state();
        break;
    case State::WaitForCache:
        handle_wait_for_cache_state();
        break;
    case State::WaitForAIA:
        // Do nothing; we are waiting for the AIA intermediate-certificate fetch to notify us to proceed.
        break;
    case State::ReadImported:
        handle_read_imported_state();
        break;
    case State::FailedCacheOnly:
        handle_failed_cache_only_state();
        break;
    case State::ServeSubstitution:
        handle_serve_substitution_state();
        break;
    case State::DNSLookup:
        handle_dns_lookup_state();
        break;
    case State::RetrieveCookie:
        handle_retrieve_cookie_state();
        break;
    case State::Connect:
        handle_connect_state();
        break;
    case State::Fetch:
        handle_fetch_state();
        break;
    case State::Complete:
        handle_complete_state();
        break;
    case State::Error:
        handle_error_state();
        break;
    }
}

void Request::handle_initial_state()
{
    // Check for resource substitution before anything else.
    if (g_resource_substitution_map) {
        if (g_resource_substitution_map->lookup(m_url).has_value()) {
            transition_to_state(State::ServeSubstitution);
            return;
        }
    }

    if (m_cache_mode == HTTP::CacheMode::NoStore) {
        m_cache_status = HTTP::CacheRequest::CacheStatus::NotCached;
    } else if (m_disk_cache.has_value()) {
        auto open_mode = m_type == RequestType::BackgroundRevalidation
            ? HTTP::DiskCache::OpenMode::Revalidate
            : HTTP::DiskCache::OpenMode::Read;

        m_disk_cache->open_entry(*this, *m_disk_cache_partition, m_url, m_method, m_request_headers, m_cache_mode, open_mode)
            .visit(
                [&](Optional<HTTP::CacheEntryReader&> cache_entry_reader) {
                    m_cache_entry_reader = cache_entry_reader;

                    if (m_cache_entry_reader.has_value()) {
                        if (m_cache_entry_reader->revalidation_type() == HTTP::CacheEntryReader::RevalidationType::StaleWhileRevalidate)
                            m_client->start_revalidation_request({}, *m_network_isolation_key, m_method, m_url, m_request_headers, m_request_body, m_include_credentials, m_same_site_context);

                        if (is_revalidation_request())
                            transition_to_state(State::DNSLookup);
                        else
                            transition_to_state(State::ReadCache);
                    } else if (m_type == RequestType::BackgroundRevalidation) {
                        // If we were not able to open a cache entry reader for revalidation requests, there's no point
                        // in issuing a request over the network.
                        transition_to_state(State::Complete);
                    }
                },
                [&](HTTP::DiskCache::CacheHasOpenEntry) {
                    // If an existing entry is open for writing, we must wait for it to complete.
                    transition_to_state(State::WaitForCache);
                });

        if (m_state != State::Init)
            return;

        if (is_cache_only_request()) {
            transition_to_state(State::FailedCacheOnly);
            return;
        }

        m_disk_cache->create_entry(*this, *m_disk_cache_partition, m_url, m_method, m_request_headers, m_request_start_time)
            .visit(
                [&](Optional<HTTP::CacheEntryWriter&> cache_entry_writer) {
                    m_cache_entry_writer = cache_entry_writer;

                    if (!m_cache_entry_writer.has_value())
                        m_cache_status = CacheStatus::NotCached;
                },
                [&](HTTP::DiskCache::CacheHasOpenEntry) {
                    // If an existing entry is open for reading or writing, we must wait for it to complete. An entry being
                    // open for reading is a rare case, but may occur if a cached response expired between the existing
                    // entry's cache validation and the attempted reader validation when this request was created.
                    transition_to_state(State::WaitForCache);
                });

        if (m_state != State::Init)
            return;
    }

    transition_to_state(State::DNSLookup);
}

void Request::handle_wait_for_cache_state()
{
    // The disk cache notifies us once the request holding our cache entry open completes. If that request has stalled,
    // it never will: a connection that silently died keeps a transfer alive indefinitely, and the entry it holds would
    // otherwise block every later request for the same URL for the lifetime of this process. So, check on it once a
    // wait limit has passed.
    if (m_wait_for_cache_timer)
        return;

    if (!m_started_waiting_for_cache_at.has_value())
        m_started_waiting_for_cache_at = MonotonicTime::now();

    m_wait_for_cache_timer = Core::Timer::create_single_shot(s_wait_for_cache_timeout, [this] {
        wait_for_cache_timed_out();
    });
    m_wait_for_cache_timer->start();
}

void Request::wait_for_cache_timed_out()
{
    if (m_state != State::WaitForCache)
        return;

    // Progress resets the stall timeout, but must not extend the total wait indefinitely.
    auto time_waited = MonotonicTime::now() - *m_started_waiting_for_cache_at;

    if (auto last_activity_time = m_disk_cache->last_activity_time_of_open_entries(*m_disk_cache_partition, m_url, m_method); last_activity_time.has_value() && time_waited < s_maximum_wait_for_cache) {
        auto idle_time = MonotonicTime::now() - *last_activity_time;
        if (idle_time < s_wait_for_cache_timeout) {
            auto time_until_stalled = min(s_wait_for_cache_timeout - idle_time, s_maximum_wait_for_cache - time_waited);
            m_wait_for_cache_timer->start(time_until_stalled);
            return;
        }
    }

    dbgln_if(REQUESTSERVER_DEBUG, "RequestServer: Request {} gave up waiting for the cache entry of {} after {}ms; continuing without the disk cache", m_request_id, m_url, time_waited.to_milliseconds());

    // A background revalidation exists only to refresh the entry it could not open, so there's nothing left for it
    // to do.
    if (m_type == RequestType::BackgroundRevalidation) {
        transition_to_state(State::Complete);
        return;
    }

    if (is_cache_only_request()) {
        transition_to_state(State::FailedCacheOnly);
        return;
    }

    // Fetch over the network without reading from or writing to the disk cache. We remain in the cache's list of
    // waiting requests, and notify_request_unblocked() ignores the notification when it eventually arrives.
    m_cache_status = CacheStatus::NotCached;
    transition_to_state(State::DNSLookup);
}

void Request::handle_read_cache_state()
{
    m_status_code = m_cache_entry_reader->status_code();
    m_reason_phrase = m_cache_entry_reader->reason_phrase();
    m_response_headers = m_cache_entry_reader->response_headers();
    m_cache_status = CacheStatus::ReadFromCache;

    transfer_headers_to_client_if_needed();

    if (m_transfer_lease.has_value()) {
        auto prefix = m_cache_entry_reader->read_body_prefix(maximum_response_body_prefix_size);
        if (prefix.is_error()) {
            m_network_error = Requests::NetworkError::CacheReadFailed;
            transition_to_state(State::Error);
            return;
        }
        keep_response_body_prefix(prefix.value());
    }

    if (m_cache_entry_reader->body_size() < static_cast<u64>(PAGE_SIZE)) {
        if (inform_client_request_started().is_error())
            return;

        m_cache_entry_reader->send_to(
            m_client_request_pipe->writer().native(),
            weak_callback(*this, [](auto& self, auto bytes_sent) {
                self.m_bytes_transferred_to_client = bytes_sent;
                self.m_curl_result_code = CURLE_OK;

                self.transition_to_state(State::Complete);
            }),
            weak_callback(*this, [](auto& self, auto bytes_sent) {
                self.m_bytes_transferred_to_client = bytes_sent;
                self.m_network_error = Requests::NetworkError::CacheReadFailed;

                self.transition_to_state(State::Error);
            }));
        return;
    }

    auto body_file = m_cache_entry_reader->take_body_file();
    if (body_file.is_error()) {
        m_network_error = Requests::NetworkError::CacheReadFailed;
        transition_to_state(State::Error);
        return;
    }

    auto file = body_file.release_value();
    m_transferred_body_file.emplace();
    m_transferred_body_file->handle = move(file.handle);
    m_transferred_body_file->offset = file.offset;
    m_transferred_body_file->size = file.size;

    m_bytes_transferred_to_client = file.size;
    m_curl_result_code = CURLE_OK;

    if (send_transferred_body_file_to_client().is_error()) {
        m_network_error = Requests::NetworkError::CacheReadFailed;
        transition_to_state(State::Error);
        return;
    }

    m_cache_entry_reader.clear();

    transition_to_state(State::Complete);
}

void Request::handle_failed_cache_only_state()
{
    if (m_cache_mode == HTTP::CacheMode::OnlyIfCached) {
        // NB: Contrary to the HTTP Caching RFC, the Fetch API expects a network error. See:
        // https://github.com/web-platform-tests/wpt/issues/8032
        transition_to_state(State::Error);
        return;
    }

    // https://httpwg.org/specs/rfc9111.html#cache-request-directive.only-if-cached
    // The only-if-cached request directive indicates that the client only wishes to obtain a stored response. Caches
    // that honor this request directive SHOULD, upon receiving it, respond with either a stored response consistent
    // with the other constraints of the request or a 504 (Gateway Timeout) status code.
    m_status_code = 504;
    m_reason_phrase = MUST(String::from_utf8(HTTP::reason_phrase_for_code(*m_status_code)));

    // NB: There is a privacy concern around allowing any origin to determine the cache state of other origins using
    //     this Cache-Control directive. The Fetch API will prevent { cache: "only-if-cached" } requests that do not
    //     pass a same-origin test. We mimic this here with the Access-Control-Allow-Origin response header.
    m_response_headers->set({ "Access-Control-Allow-Origin"sv, m_url.origin().serialize().to_byte_string() });

    if (inform_client_request_started().is_error())
        return;
    transfer_headers_to_client_if_needed();

    m_curl_result_code = CURLE_OK;
    transition_to_state(State::Complete);
}

void Request::handle_serve_substitution_state()
{
    auto substitution = g_resource_substitution_map->lookup(m_url);
    VERIFY(substitution.has_value());

    dbgln("Request: Substituting '{}' with local file '{}'", m_url.serialize(), substitution->file_path);

    auto file = Core::File::open(substitution->file_path, Core::File::OpenMode::Read);
    if (file.is_error()) {
        dbgln("Request::handle_serve_substitution_state: Failed to open file '{}': {}", substitution->file_path, file.error());
        m_network_error = Requests::NetworkError::Unknown;
        transition_to_state(State::Error);
        return;
    }

    auto content = file.value()->read_until_eof();
    if (content.is_error()) {
        dbgln("Request::handle_serve_substitution_state: Failed to read file '{}': {}", substitution->file_path, content.error());
        m_network_error = Requests::NetworkError::Unknown;
        transition_to_state(State::Error);
        return;
    }

    m_status_code = substitution->status_code;
    m_reason_phrase = MUST(String::from_utf8(HTTP::reason_phrase_for_code(*m_status_code)));

    // Determine content type: use override if provided, otherwise guess from filename.
    StringView content_type;
    if (substitution->content_type.has_value())
        content_type = *substitution->content_type;
    else
        content_type = Core::guess_mime_type_based_on_filename(substitution->file_path);

    m_response_headers->append({ "Content-Type"sv, ByteString { content_type } });
    m_response_headers->append({ "Content-Length"sv, ByteString::number(content.value().size()) });
    m_response_headers->append({ "Access-Control-Allow-Origin"sv, "*"sv });

    if (inform_client_request_started().is_error())
        return;
    transfer_headers_to_client_if_needed();

    keep_response_body_prefix(content.value());
    auto write_result = m_response_buffer.write_some(content.value());
    if (write_result.is_error()) {
        dbgln("Request::handle_serve_substitution_state: Failed to write content to response buffer: {}", write_result.error());
        m_network_error = Requests::NetworkError::Unknown;
        transition_to_state(State::Error);
        return;
    }

    m_curl_result_code = CURLE_OK;

    if (write_queued_bytes_without_blocking().is_error())
        transition_to_state(State::Error);
}

void Request::handle_dns_lookup_state()
{
    if (!m_url.host().has_value() || !can_pin_host_in_curl_resolve_list(m_url.serialized_host())) {
        m_network_error = Requests::NetworkError::UnableToResolveHost;
        transition_to_state(State::Error);
        return;
    }

    m_proxy = proxy_configuration().proxy_for(m_url).copy();
    // The proxy configuration can change while a lookup is pending, so resolve again for a different proxy.
    if (!m_proxy_host_resolved || m_resolved_proxy != m_proxy) {
        resolve_proxy_host(m_proxy, weak_callback(*this, [proxy = m_proxy](auto& self, ErrorOr<void> result) {
            if (result.is_error()) {
                dbgln("Request::handle_dns_lookup_state: Proxy lookup failed: {}", result.error());
                self.m_network_error = Requests::NetworkError::UnableToResolveProxy;
                self.transition_to_state(State::Error);
                return;
            }
            self.m_proxy_host_resolved = true;
            self.m_resolved_proxy = proxy;
            self.handle_dns_lookup_state();
        }));
        return;
    }

    // Avoid leaking hostnames resolved by the proxy.
    if (m_proxy.has_value() && m_proxy->resolves_hostnames()) {
        m_dns_result = nullptr;
        continue_after_dns_lookup();
        return;
    }

    // https://www.rfc-editor.org/rfc/rfc7838#section-2.4
    // A client configured to use a proxy for a given request SHOULD NOT directly connect to an alternative service for
    // this request, but instead route it through that proxy.
    m_alternative_service.clear();
    if (!m_proxy.has_value() && !m_alternative_services_disabled && m_type != RequestType::Connect && m_url.scheme() == "https"sv) {
        m_alternative_service = AlternativeServiceCache::the().find(m_client->is_private(), m_url, UnixDateTime::now());
        if (m_alternative_service.has_value() && !can_pin_host_in_curl_resolve_list(connect_host()))
            m_alternative_service.clear();
    }

    // Use our resolver so alternatives receive the same DNSSEC validation as the origin.
    auto host = connect_host().to_byte_string();
    auto const& dns_info = DNSInfo::the();

    mark_lifecycle_event(this, &WireStats::dns_started_at);

    m_resolver->dns.lookup(host, DNS::Messages::Class::IN, { DNS::Messages::ResourceType::A, DNS::Messages::ResourceType::AAAA }, { .validate_dnssec_locally = dns_info.validate_dnssec_locally })
        ->when_rejected(weak_callback(*this, [host](auto& self, auto const& error) {
            mark_lifecycle_event(&self, &WireStats::dns_completed_at);
            dbgln("Request::handle_dns_lookup_state: DNS lookup failed for '{}': {}", host, error);
            self.m_network_error = Requests::NetworkError::UnableToResolveHost;
            self.transition_to_state(State::Error);
        }))
        .when_resolved(weak_callback(*this, [host](auto& self, NonnullRefPtr<DNS::LookupResult const> dns_result) {
            mark_lifecycle_event(&self, &WireStats::dns_completed_at);
            if (dns_result->is_empty() || !dns_result->has_cached_addresses()) {
                dbgln("Request::handle_dns_lookup_state: DNS lookup failed for '{}'", host);
                self.m_network_error = Requests::NetworkError::UnableToResolveHost;
                self.transition_to_state(State::Error);
                return;
            }
            self.m_dns_result = move(dns_result);
            self.continue_after_dns_lookup();
        }));
}

// Pins the request's host, if it was resolved, and its proxy's host, if that's given by name, so that curl resolves
// neither itself.
void Request::set_curl_resolve_list(Optional<ByteString> host_entry)
{
    curl_slist* resolve_list = nullptr;
    if (host_entry.has_value())
        resolve_list = curl_slist_append(resolve_list, host_entry->characters());
    if (auto proxy_entry = curl_resolve_entry_for_proxy(m_proxy); proxy_entry.has_value())
        resolve_list = curl_slist_append(resolve_list, proxy_entry->characters());
    if (!resolve_list)
        return;

    auto result = curl_easy_setopt(m_curl_easy_handle, CURLOPT_RESOLVE, resolve_list);
    VERIFY(result == CURLE_OK);
    m_curl_string_lists.append(resolve_list);
}

StringView Request::connect_host() const
{
    if (m_alternative_service.has_value() && !m_alternative_service->host.is_empty())
        return m_alternative_service->host;
    return m_url.serialized_host();
}

u16 Request::connect_port() const
{
    if (m_alternative_service.has_value())
        return m_alternative_service->port;
    return m_url.port_or_default();
}

void Request::continue_after_dns_lookup()
{
    if (first_is_one_of(m_type, RequestType::Fetch, RequestType::BackgroundRevalidation))
        transition_to_state(State::RetrieveCookie);
    else if (m_type == RequestType::Connect && m_connect_cache_level == CacheLevel::CreateConnection)
        transition_to_state(State::Connect);
    else
        transition_to_state(State::Complete);
}

void Request::handle_retrieve_cookie_state()
{
    if (m_include_credentials == HTTP::Cookie::IncludeCredentials::No) {
        transition_to_state(State::Fetch);
        return;
    }

    if (auto connection = ControlConnectionFromClient::the(); connection.has_value()) {
        static u64 s_next_cookie_request_id = 0;
        m_cookie_request_id = s_next_cookie_request_id++;
        mark_lifecycle_event(this, &WireStats::cookie_started_at);
        connection->async_retrieve_http_cookie(m_client->client_id(), m_request_id, m_type, *m_cookie_request_id, m_url, cookie_partition_context(), m_same_site_context);
    } else {
        m_network_error = Requests::NetworkError::RequestServerDied;
        transition_to_state(State::Error);
    }
}

// Imported responses rely on the exporter to report certificate exceptions this RequestServer cannot see.
bool Request::may_rely_on_certificate_exception() const
{
    if (m_import.has_value())
        return m_import->may_rely_on_certificate_exception;
    return m_aia_collector && has_any_certificate_exception(m_aia_collector->host, m_aia_collector->port);
}

bool Request::configure_certificate_verification()
{
    if (!m_aia_collector) {
        m_aia_collector = make_ref_counted<AIACollector>(m_client->is_private());
        m_aia_collector->host = m_url.serialized_host().to_byte_string();
        m_aia_collector->port = m_url.port_or_default();
    }
    if (auto result = RequestServer::configure_certificate_verification(m_curl_easy_handle, *m_aia_collector); result != CURLE_OK) {
        m_curl_result_code = result;
        transition_to_state(State::Error);
        return false;
    }
    return true;
}

void Request::handle_connect_state()
{
    m_curl_easy_handle = curl_easy_init();
    if (!m_curl_easy_handle) {
        dbgln("Request::handle_connect_state: Failed to initialize curl easy handle");
        return;
    }

    auto set_option = [&](auto option, auto value) {
        if (auto result = curl_easy_setopt(m_curl_easy_handle, option, value); result != CURLE_OK)
            dbgln("Request::handle_connect_state: Failed to set curl option: {}", curl_easy_strerror(result));
    };

    set_option(CURLOPT_PRIVATE, this);

    set_option(CURLOPT_NOSIGNAL, 1L);

    if (!configure_certificate_verification())
        return;

    set_option(CURLOPT_URL, url_without_credentials(m_url).characters());
    set_option(CURLOPT_DISALLOW_USERNAME_IN_URL, 1L);
    set_option(CURLOPT_PORT, m_url.port_or_default());
    set_option(CURLOPT_PROTOCOLS_STR, "http,https");
    set_option(CURLOPT_REDIR_PROTOCOLS_STR, "http,https");
    set_option(CURLOPT_CONNECTTIMEOUT, s_connect_timeout_seconds);
    set_option(CURLOPT_CONNECT_ONLY, 1L);
    set_option(CURLOPT_PROXY, m_proxy.has_value() ? m_proxy->to_curl_url().characters() : "");

    // Pre-populate the multi's hostcache so libcurl skips its threaded resolver entirely.
    set_curl_resolve_list(m_dns_result ? build_curl_resolve_list(*m_dns_result, m_url.serialized_host(), m_url.port_or_default()) : Optional<ByteString> {});

    mark_lifecycle_event(this, &WireStats::curl_added_at);
    auto result = curl_multi_add_handle(m_curl_multi_handle, m_curl_easy_handle);
    VERIFY(result == CURLM_OK);
    m_curl_easy_handle_is_in_multi = true;
}

void Request::handle_fetch_state()
{
    dbgln_if(REQUESTSERVER_DEBUG, "RequestServer: DNS lookup successful");

    m_curl_easy_handle = curl_easy_init();
    if (!m_curl_easy_handle) {
        dbgln("Request::handle_start_fetch_state: Failed to initialize curl easy handle");
        transition_to_state(State::Error);
        return;
    }

    auto is_revalidation_request = this->is_revalidation_request();

    if (!is_revalidation_request && !m_informed_client_request_started) {
        if (inform_client_request_started().is_error())
            return;
    }

    auto set_option = [&](auto option, auto value) {
        if (auto result = curl_easy_setopt(m_curl_easy_handle, option, value); result != CURLE_OK)
            dbgln("Request::handle_start_fetch_state: Failed to set curl option: {}", curl_easy_strerror(result));
    };

    set_option(CURLOPT_PRIVATE, this);

    set_option(CURLOPT_NOSIGNAL, 1L);

    if (auto const& path = default_certificate_path(); !path.is_empty())
        set_option(CURLOPT_CAINFO, path.characters());

    if (!configure_certificate_verification())
        return;

    if (m_content_decoding_disabled) {
        set_option(CURLOPT_ACCEPT_ENCODING, "identity");
        set_option(CURLOPT_HTTP_CONTENT_DECODING, 0L);
    } else {
        set_option(CURLOPT_ACCEPT_ENCODING, ""); // Empty string lets curl define the accepted encodings.
    }

    set_option(CURLOPT_URL, url_without_credentials(m_url).characters());
    set_option(CURLOPT_DISALLOW_USERNAME_IN_URL, 1L);
    set_option(CURLOPT_PORT, m_url.port_or_default());
    set_option(CURLOPT_PROTOCOLS_STR, "http,https");
    set_option(CURLOPT_REDIR_PROTOCOLS_STR, "http,https");
    set_option(CURLOPT_CONNECTTIMEOUT, s_connect_timeout_seconds);

#ifdef LIBCURL_WAKES_ALL_PENDING_TRANSFERS
    // A burst of requests to a new origin would otherwise each open a connection, even if they could all multiplex over
    // one. The TLS handshake tells curl if a connection can multiplex. A plain HTTP connection only tells curl through
    // the response, and that response may be waiting for this very request. An unpatched curl leaves the requests
    // waiting in the same way over TLS, so builds with a system curl go without this.
    if (m_url.scheme() == "https"sv)
        set_option(CURLOPT_PIPEWAIT, 1L);
#endif

    if (m_alternative_service.has_value()) {
        // https://www.rfc-editor.org/rfc/rfc7838#section-2.4
        // If the connection to the alternative service does not negotiate the expected protocol (for example, ALPN
        // fails to negotiate h2, or an Upgrade request to h2c is not accepted), the connection to the alternative
        // service MUST be considered to have failed.
        set_option(CURLOPT_HTTP_VERSION, CURL_HTTP_VERSION_3ONLY);

        // NB: Advertised HTTP/3 is often unreachable (e.g. UDP blocked along the path). Give up on the alternative
        //     quickly so the request falls back to the origin instead of waiting out the full connect timeout.
        set_option(CURLOPT_CONNECTTIMEOUT, s_alternative_service_connect_timeout_seconds);
    }

    // Nobody waits on a background revalidation, so nothing else would ever notice one whose connection silently died.
    // While it lives, it holds its cache entry open and every request for the same URL waits on it, so give up on it
    // once it has stopped receiving data.
    if (m_type == RequestType::BackgroundRevalidation) {
        set_option(CURLOPT_LOW_SPEED_LIMIT, 1L);
        set_option(CURLOPT_LOW_SPEED_TIME, static_cast<long>(s_revalidation_stall_timeout.to_seconds()));
    }

    set_option(CURLOPT_CUSTOMREQUEST, m_method.characters());
    set_option(CURLOPT_FOLLOWLOCATION, 0);
    if constexpr (CURL_DEBUG) {
        set_option(CURLOPT_VERBOSE, 1);
    }

#if defined(AK_OS_WINDOWS)
    // Without explicitly using the OS Native CA cert store on Windows, https requests timeout with CURLE_PEER_FAILED_VERIFICATION
    set_option(CURLOPT_SSL_OPTIONS, CURLSSLOPT_NATIVE_CA);
#endif

    curl_slist* curl_headers = nullptr;

    // Any method can carry a body (WebDAV's PROPFIND and REPORT, e.g.), and the request's headers already announce
    // its length, so hand curl the body whatever the method.
    if (m_method.is_one_of("POST"sv, "PUT"sv, "PATCH"sv, "DELETE"sv) || (!m_request_body.is_empty() && m_method != "HEAD"sv)) {
        set_option(CURLOPT_POSTFIELDSIZE, m_request_body.size());
        set_option(CURLOPT_POSTFIELDS, m_request_body.data());

        // CURLOPT_POSTFIELDS automatically sets the Content-Type header. Tell curl to remove it by setting a blank
        // value if the headers passed in don't contain a content type.
        if (!m_request_headers->contains("Content-Type"sv))
            curl_headers = curl_slist_append(curl_headers, "Content-Type:");
    } else if (m_method == "HEAD"sv) {
        set_option(CURLOPT_NOBODY, 1L);
    }

    // Persist revalidation validators so Vary can match them.
    if (is_revalidation_request) {
        auto revalidation_attributes = HTTP::RevalidationAttributes::create(m_cache_entry_reader->response_headers());
        VERIFY(revalidation_attributes.etag.has_value() || revalidation_attributes.last_modified.has_value());

        if (revalidation_attributes.etag.has_value())
            m_request_headers->set({ "If-None-Match"sv, *revalidation_attributes.etag });
        if (revalidation_attributes.last_modified.has_value())
            m_request_headers->set({ "If-Modified-Since"sv, *revalidation_attributes.last_modified });
    }

    // INTEROP: Like other engines, ask HTTP/1.x servers to keep the connection alive. curl leaves this header out of
    //          HTTP/2 and HTTP/3 requests, which have no Connection header.
    if (!m_request_headers->contains("Connection"sv))
        curl_headers = curl_slist_append(curl_headers, "Connection: keep-alive");

    // NB: Send each header name once, with the combined value of all headers of that name, as other engines do.
    Vector<StringView> sent_header_names;
    for (auto const& header : *m_request_headers) {
        if (any_of(sent_header_names, [&](auto name) { return name.equals_ignoring_ascii_case(header.name); }))
            continue;
        sent_header_names.append(header.name);

        auto value = m_request_headers->get(header.name).release_value();
        if (value.is_empty()) {
            // curl will discard the header unless we pass the header name followed by a semicolon (i.e. we need to pass
            // "Content-Type;" instead of "Content-Type: ").
            //
            // See: https://curl.se/libcurl/c/httpcustomheader.html
            auto header_string = ByteString::formatted("{};", header.name);
            curl_headers = curl_slist_append(curl_headers, header_string.characters());
        } else {
            auto header_string = ByteString::formatted("{}: {}", header.name, value);
            curl_headers = curl_slist_append(curl_headers, header_string.characters());
        }
    }

    if (curl_headers) {
        set_option(CURLOPT_HTTPHEADER, curl_headers);
        m_curl_string_lists.append(curl_headers);
    }

    // Exclude proxy CONNECT responses from origin headers.
    set_option(CURLOPT_SUPPRESS_CONNECT_HEADERS, 1L);
    set_option(CURLOPT_HEADERFUNCTION, &on_header_received);
    set_option(CURLOPT_HEADERDATA, this);

    set_option(CURLOPT_WRITEFUNCTION, &on_data_received);
    set_option(CURLOPT_WRITEDATA, this);

    // Progress callbacks report how much of a request body curl has sent.
    if (REQUESTSERVER_WIRE_DEBUG || (m_type == RequestType::Fetch && !m_request_body.is_empty())) {
        set_option(CURLOPT_NOPROGRESS, 0L);
        set_option(CURLOPT_XFERINFOFUNCTION, &on_xferinfo);
        set_option(CURLOPT_XFERINFODATA, this);
    }

    set_option(CURLOPT_PROXY, m_proxy.has_value() ? m_proxy->to_curl_url().characters() : "");

    set_curl_resolve_list(m_dns_result ? build_curl_resolve_list(*m_dns_result, connect_host(), connect_port()) : Optional<ByteString> {});

    // libcurl authenticates the alternative as the origin.
    if (m_alternative_service.has_value() && (connect_host() != m_url.serialized_host() || connect_port() != m_url.port_or_default())) {
        auto host = connect_host().contains(':') ? ByteString::formatted("[{}]", connect_host()) : connect_host().to_byte_string();
        auto connect_to = ByteString::formatted("{}:{}:{}:{}", m_url.serialized_host(), m_url.port_or_default(), host, connect_port());

        if (curl_slist* connect_to_list = curl_slist_append(nullptr, connect_to.characters())) {
            set_option(CURLOPT_CONNECT_TO, connect_to_list);
            m_curl_string_lists.append(connect_to_list);
        } else {
            VERIFY_NOT_REACHED();
        }
    }

    // CURLOPT_CONNECT_TO pins this handle without poisoning the shared CURLOPT_RESOLVE host cache.
    if (m_dns_result && !m_proxy.has_value() && !m_alternative_service.has_value() && m_address_selection_hint.has_value() && DNSInfo::the().uses_configured_dns_server()) {
        auto connect_to = build_curl_connect_to_entry(*m_dns_result, m_url.serialized_host(), m_url.port_or_default(), *m_address_selection_hint);

        if (connect_to.has_value()) {
            if (curl_slist* connect_to_list = curl_slist_append(nullptr, connect_to->characters())) {
                set_option(CURLOPT_CONNECT_TO, connect_to_list);
                m_curl_string_lists.append(connect_to_list);
            } else {
                VERIFY_NOT_REACHED();
            }
        }
    }

    mark_lifecycle_event(this, &WireStats::curl_added_at);
    auto result = curl_multi_add_handle(m_curl_multi_handle, m_curl_easy_handle);
    VERIFY(result == CURLM_OK);
    m_curl_easy_handle_is_in_multi = true;
}

void Request::handle_complete_state()
{
    if (delivers_response_to_client()) {
        VERIFY(m_curl_result_code.has_value());

        if (should_retry_after_fetching_aia_intermediate(*m_curl_result_code)) {
            start_aia_fetch_and_retry();
            return;
        }

        if (m_import.has_value() && m_import->network_error.has_value()) {
            m_network_error = m_import->network_error;
            transition_to_state(State::Error);
            return;
        }

        if (m_curl_result_code != CURLE_OK) {
            m_network_error = curl_code_to_network_error(*m_curl_result_code);

            if (m_network_error == Requests::NetworkError::SSLVerificationFailed && m_aia_collector)
                explain_system_verifier_refusal(*m_aia_collector);

            if (m_network_error == Requests::NetworkError::SSLVerificationFailed && m_aia_collector && m_aia_collector->rejected_certificate.has_value()) {
                auto const& rejected = *m_aia_collector->rejected_certificate;
                m_network_error = Requests::network_error_for_certificate_errors(rejected.errors);

                if (auto control_connection = ControlConnectionFromClient::the(); control_connection.has_value())
                    control_connection->async_rejected_certificate(m_aia_collector->host, m_aia_collector->port, rejected.fingerprint, rejected.errors, rejected.details);
            }

            if (m_network_error == Requests::NetworkError::Unknown) {
                char const* curl_error_message = curl_easy_strerror(static_cast<CURLcode>(*m_curl_result_code));
                dbgln("Request::handle_complete_state: Unable to map error ({}): \"\033[31;1m{}\033[0m\"", *m_curl_result_code, curl_error_message);
            }

            transition_to_state(State::Error);
            return;
        }

        auto timing_info = acquire_timing_info();
        transfer_headers_to_client_if_needed();

        m_response_body_state = ResponseBodyState::Ended;
        finish_response_body_prefix_reads();

        // Finalize the disk cache entry before notifying WebContent that the request is complete, so that a large body
        // can be handed over as a file from the cache.
        close_disk_cache_entry(DiskCacheEntryOutcome::Complete);

        if (m_export.has_value()) {
            write_export_result();
        } else {
            m_client->async_request_finished(m_request_id, m_bytes_transferred_to_client, timing_info, m_network_error);
        }
    }

    close_disk_cache_entry(m_curl_result_code == CURLE_OK ? DiskCacheEntryOutcome::Complete : DiskCacheEntryOutcome::Incomplete);

    m_client->request_complete({}, *this);
}

void Request::handle_error_state()
{
    // A transfer lease can keep this request alive long after it has failed.
    close_disk_cache_entry(DiskCacheEntryOutcome::Incomplete);

    m_response_body_state = ResponseBodyState::Failed;
    finish_response_body_prefix_reads();

    if (m_export.has_value()) {
        write_export_result();
    } else if (delivers_response_to_client()) {
        // FIXME: Implement timing info for failed requests.
        m_client->async_request_finished(m_request_id, m_bytes_transferred_to_client, {}, m_network_error.value_or(Requests::NetworkError::Unknown));
    }

    m_client->request_complete({}, *this);
}

void Request::release_transfer_lease()
{
    m_transfer_lease.clear();
    m_response_body_prefix.clear();
    auto reads = move(m_response_body_prefix_reads);
    for (auto& read : reads)
        read.on_read({});
}

void Request::read_response_body_prefix(size_t byte_count, Function<void(Optional<ReadonlyBytes>)> on_read)
{
    if (!m_transfer_lease.has_value()) {
        on_read({});
        return;
    }
    m_response_body_prefix_reads.append({ min(byte_count, maximum_response_body_prefix_size), move(on_read) });
    finish_response_body_prefix_reads();
}

void Request::keep_response_body_prefix(ReadonlyBytes bytes)
{
    if (!m_transfer_lease.has_value() || m_response_body_prefix.size() >= maximum_response_body_prefix_size)
        return;
    auto byte_count = min(bytes.size(), maximum_response_body_prefix_size - m_response_body_prefix.size());
    m_response_body_prefix.append(bytes.trim(byte_count));
    finish_response_body_prefix_reads();
}

void Request::finish_response_body_prefix_reads()
{
    m_response_body_prefix_reads.remove_all_matching([&](auto& read) {
        auto has_bytes_to_read = m_response_body_prefix.size() >= read.byte_count;
        if (!has_bytes_to_read && m_response_body_state == ResponseBodyState::Arriving)
            return false;
        if (!has_bytes_to_read && m_response_body_state == ResponseBodyState::Failed) {
            read.on_read({});
            return true;
        }
        read.on_read(m_response_body_prefix.bytes().trim(read.byte_count));
        return true;
    });
}

// The outcome of an exported transfer, as written to its status socket.
struct ExportedRequestResult {
    Requests::RequestTimingInfo timing_info;
    u64 total_size { 0 };
    bool has_network_error { false };
    Requests::NetworkError network_error { Requests::NetworkError::Unknown };
};

Request::Export::Export(Export&& other)
    : status(move(other.status))
    , notifier(move(other.notifier))
{
}

Request::Export& Request::Export::operator=(Export&& other)
{
    if (this != &other) {
        close();
        status = move(other.status);
        notifier = move(other.notifier);
    }
    return *this;
}

Request::Export::~Export()
{
    close();
}

void Request::Export::close()
{
    if (notifier) {
        notifier->close();
        notifier = nullptr;
    }
    status.close();
}

Request::Import::Import(Import&& other)
    : body(move(other.body))
    , status(move(other.status))
    , body_notifier(move(other.body_notifier))
    , status_notifier(move(other.status_notifier))
    , body_ended(other.body_ended)
    , may_rely_on_certificate_exception(other.may_rely_on_certificate_exception)
    , status_bytes(move(other.status_bytes))
    , timing_info(move(other.timing_info))
    , network_error(move(other.network_error))
{
}

Request::Import& Request::Import::operator=(Import&& other)
{
    if (this != &other) {
        this->~Import();
        new (this) Import(move(other));
    }
    return *this;
}

Request::Import::~Import()
{
    if (body_notifier)
        body_notifier->close();
    if (status_notifier)
        status_notifier->close();
}

ErrorOr<Requests::ExportedRequest> Request::export_response()
{
    if (m_type != RequestType::Fetch || m_export.has_value())
        return Error::from_string_literal("Only a fetched response can be exported");
    if (!m_client_request_pipe.has_value() || !m_sent_response_headers_to_client)
        return Error::from_string_literal("The response head has not arrived yet");

    auto status_sockets = TRY(Core::System::socketpair(AF_LOCAL, SOCK_STREAM, 0));
    TRY(Core::System::set_socket_blocking(status_sockets[0].native(), false));
    TRY(Core::System::set_socket_blocking(status_sockets[1].native(), false));
    auto status = IPC::File::adopt_socket(move(status_sockets[1]));
    auto body = IPC::File::adopt_socket(TRY(m_client_request_pipe->reader().duplicate()));

    m_export = Export {};
    m_export->status = move(status_sockets[0]);
    m_export->notifier = Core::Notifier::construct(m_export->status, Core::NotificationType::Read);
    m_export->notifier->on_activation = weak_callback(*this, [](auto& self) { self.importer_went_away(); });

    Requests::ExportedRequest exported {
        .network_isolation_key = m_network_isolation_key,
        .url = m_url,
        .method = m_method,
        .request_headers = m_request_headers->headers(),
        .request_start_time = m_request_start_time,
        .status_code = m_status_code,
        .reason_phrase = m_reason_phrase,
        .response_headers = m_response_headers->headers(),
        .may_rely_on_certificate_exception = may_rely_on_certificate_exception(),
        .body = move(body),
        .status = move(status),
    };

    release_transfer_lease();
    m_client->async_request_transferred(m_request_id);

    // A transfer that is already over has its whole body in the pipe.
    if (is_complete())
        write_export_result();

    return exported;
}

void Request::write_export_result()
{
    if (!m_export.has_value() || !m_export->status.is_valid())
        return;

    ExportedRequestResult result {
        .timing_info = acquire_timing_info(),
        .total_size = m_bytes_transferred_to_client,
        .has_network_error = m_network_error.has_value(),
        .network_error = m_network_error.value_or(Requests::NetworkError::Unknown),
    };
    (void)Core::System::send(m_export->status.native(), { &result, sizeof(result) }, MSG_NOSIGNAL);
    m_export->close();
}

// The importing RequestServer closes its end of the status socket when it has no more use for the response.
void Request::importer_went_away()
{
    u8 byte;
    auto result = Core::System::recv(m_export->status.native(), { &byte, 1 }, 0);
    if (!result.is_error() && result.value() != 0)
        return;
    if (result.is_error() && first_is_one_of(result.error().code(), EAGAIN, EWOULDBLOCK))
        return;

    m_export->close();
    if (is_complete())
        return;

    MUST(free_curl_structs());
    m_network_error = Requests::NetworkError::Unknown;
    transition_to_state(State::Error);
}

void Request::handle_read_imported_state()
{
    if (inform_client_request_started().is_error())
        return;

    if (m_disk_cache.has_value()) {
        m_disk_cache->create_entry(*this, *m_disk_cache_partition, m_url, m_method, m_request_headers, m_request_start_time)
            .visit(
                [&](Optional<HTTP::CacheEntryWriter&> cache_entry_writer) {
                    m_cache_entry_writer = cache_entry_writer;
                    if (!m_cache_entry_writer.has_value())
                        m_cache_status = CacheStatus::NotCached;
                },
                [&](HTTP::DiskCache::CacheHasOpenEntry) {
                    m_cache_status = CacheStatus::NotCached;
                });
    } else {
        m_cache_status = CacheStatus::NotCached;
    }

    transfer_headers_to_client_if_needed();

    (void)Core::System::set_socket_blocking(m_import->body.native(), false);
    (void)Core::System::set_socket_blocking(m_import->status.native(), false);

    m_import->body_notifier = Core::Notifier::construct(m_import->body, Core::NotificationType::Read);
    m_import->body_notifier->on_activation = weak_callback(*this, [](auto& self) { self.read_imported_body(); });
    m_import->status_notifier = Core::Notifier::construct(m_import->status, Core::NotificationType::Read);
    m_import->status_notifier->on_activation = weak_callback(*this, [](auto& self) { self.read_imported_status(); });
}

void Request::read_imported_body()
{
    u8 buffer[64 * KiB];
    while (true) {
        auto result = Core::System::recv(m_import->body.native(), { buffer, sizeof(buffer) }, 0);
        if (result.is_error()) {
            if (first_is_one_of(result.error().code(), EAGAIN, EWOULDBLOCK))
                return;
        }
        if (result.is_error() || result.value() == 0) {
            m_import->body_ended = true;
            m_import->body_notifier->close();
            m_import->body_notifier = nullptr;
            complete_import_if_finished();
            return;
        }

        mark_activity();
        ReadonlyBytes bytes { buffer, static_cast<size_t>(result.value()) };
        write_to_disk_cache(bytes);
        keep_response_body_prefix(bytes);
        if (auto write_result = m_response_buffer.write_some(bytes); write_result.is_error()) {
            m_network_error = Requests::NetworkError::Unknown;
            transition_to_state(State::Error);
            return;
        }
        if (auto write_result = write_queued_bytes_without_blocking(); write_result.is_error()) {
            dbgln("Request::read_imported_body: Aborting request because error occurred whilst writing data to the client: {}", write_result.error());
            m_network_error = Requests::NetworkError::Unknown;
            transition_to_state(State::Error);
            return;
        }
    }
}

void Request::read_imported_status()
{
    u8 buffer[sizeof(ExportedRequestResult)];
    auto result = Core::System::recv(m_import->status.native(), { buffer, sizeof(buffer) }, 0);
    if (result.is_error() && first_is_one_of(result.error().code(), EAGAIN, EWOULDBLOCK))
        return;

    if (!result.is_error() && result.value() != 0) {
        (void)m_import->status_bytes.try_append(buffer, result.value());
        if (m_import->status_bytes.size() < sizeof(ExportedRequestResult))
            return;
    }

    m_import->status_notifier->close();
    m_import->status_notifier = nullptr;

    if (m_import->status_bytes.size() >= sizeof(ExportedRequestResult)) {
        ExportedRequestResult exported_result;
        memcpy(&exported_result, m_import->status_bytes.data(), sizeof(exported_result));
        m_import->timing_info = exported_result.timing_info;
        if (exported_result.has_network_error)
            m_import->network_error = exported_result.network_error;
    } else {
        // The exporting RequestServer went away before the transfer was over.
        m_import->timing_info = Requests::RequestTimingInfo {};
        m_import->network_error = Requests::NetworkError::Unknown;
    }

    complete_import_if_finished();
}

void Request::complete_import_if_finished()
{
    if (!m_import->body_ended || !m_import->timing_info.has_value())
        return;
    if (m_curl_result_code.has_value())
        return;

    m_curl_result_code = CURLE_OK;
    close_disk_cache_entry(m_import->network_error.has_value() ? DiskCacheEntryOutcome::Incomplete : DiskCacheEntryOutcome::Complete);
    if (auto result = write_queued_bytes_without_blocking(); result.is_error()) {
        m_network_error = Requests::NetworkError::Unknown;
        transition_to_state(State::Error);
    }
}

size_t Request::on_header_received(void* buffer, size_t size, size_t nmemb, void* user_data)
{
    auto& request = *static_cast<Request*>(user_data);
    request.mark_activity();

    auto total_size = size * nmemb;
    auto header_line = StringView { static_cast<char const*>(buffer), total_size };

    // libcurl reports interim responses too; retain only the final header block.
    if (header_line.starts_with("HTTP/"sv)) {
        request.m_response_headers->clear();
        request.m_received_response_header_names.clear();
        request.m_reason_phrase.clear();

        // We need to extract the HTTP reason phrase since it can be a custom value. Fetching infrastructure needs this
        // value for setting the status message.
        auto space_index = header_line.find(' ');
        if (space_index.has_value()) {
            // NB: Observers need the HTTP version before the response body finishes.
            request.m_http_version = ByteString(header_line.substring_view(0, *space_index)).to_lowercase();
            space_index = header_line.find(' ', *space_index + 1);
        }

        if (space_index.has_value()) {
            if (auto reason_phrase = HTTP::normalize_header_value(header_line.substring_view(*space_index + 1)); !reason_phrase.is_empty()) {
                request.m_reason_phrase = TextCodec::isomorphic_decode(reason_phrase);
            }
        }

        return total_size;
    }

    if (auto colon_index = header_line.find(':'); colon_index.has_value()) {
        if (request.m_response_headers->headers().size() >= max_response_header_count) {
            dbgln("Request::on_header_received: Aborting request with more than {} response headers", max_response_header_count);
            return CURL_WRITEFUNC_ERROR;
        }

        ByteString name = HTTP::normalize_header_value(header_line.substring_view(0, *colon_index));
        auto value = HTTP::normalize_header_value(header_line.substring_view(*colon_index + 1));

        // https://fetch.spec.whatwg.org/#concept-header-list-append
        // 1. If list contains name, then set name to the first such header’s name.
        if (auto existing_name = request.m_received_response_header_names.find(name); existing_name != request.m_received_response_header_names.end())
            name = *existing_name;
        else
            request.m_received_response_header_names.set(name);

        // 2. Append (name, value) to list.
        request.m_response_headers->append_with_normalized_name({ move(name), value });
    }

    return total_size;
}

size_t Request::on_data_received(void* buffer, size_t size, size_t nmemb, void* user_data)
{
    auto& request = *static_cast<Request*>(user_data);
    request.mark_activity();

    // libcurl delivers the same data again once the transfer is unpaused.
    if (request.defer_until_response_cookies_and_hsts_policy_are_stored([&request] { curl_easy_pause(request.m_curl_easy_handle, CURLPAUSE_CONT); }))
        return CURL_WRITEFUNC_PAUSE;

    if (request.m_type == RequestType::Fetch || request.m_type == RequestType::BackgroundRevalidation)
        record_chunk(&request, size * nmemb);

    if (request.is_revalidation_request()) {
        // If we arrive here, we did not receive an HTTP 304 response code. We must remove the cache entry and inform
        // the client of the new response headers and data.
        if (request.revalidation_failed().is_error())
            return CURL_WRITEFUNC_ERROR;

        request.m_disk_cache->create_entry(request, *request.m_disk_cache_partition, request.m_url, request.m_method, request.m_request_headers, request.m_request_start_time)
            .visit(
                [&](Optional<HTTP::CacheEntryWriter&> cache_entry_writer) {
                    request.m_cache_entry_writer = cache_entry_writer;
                },
                [&](HTTP::DiskCache::CacheHasOpenEntry) {
                    // This should not be reachable, as cache revalidation holds an exclusive lock on the cache entry.
                    VERIFY_NOT_REACHED();
                });
    }

    request.transfer_headers_to_client_if_needed();

    auto total_size = size * nmemb;
    ReadonlyBytes bytes { static_cast<u8 const*>(buffer), total_size };

    request.write_to_disk_cache(bytes);

    if (request.m_type == RequestType::BackgroundRevalidation)
        return total_size;

    request.keep_response_body_prefix(bytes);
    auto result = [&] -> ErrorOr<void> {
        TRY(request.m_response_buffer.write_some(bytes));
        return request.write_queued_bytes_without_blocking();
    }();

    if (result.is_error()) {
        dbgln("Request::on_data_received: Aborting request because error occurred whilst writing data to the client: {}", result.error());
        return CURL_WRITEFUNC_ERROR;
    }

    return total_size;
}

ErrorOr<void> Request::detach_curl_handle_from_multi()
{
    if (!m_curl_easy_handle)
        return {};

    if (!m_curl_easy_handle_is_in_multi)
        return {};

    auto remove_result = curl_multi_remove_handle(m_curl_multi_handle, m_curl_easy_handle);
    if (remove_result != CURLM_OK)
        return Error::from_string_literal("Failed to remove curl easy handle from multi handle");

    m_curl_easy_handle_is_in_multi = false;
    return {};
}

ErrorOr<void> Request::free_curl_structs()
{
    TRY(detach_curl_handle_from_multi());

    if (m_curl_easy_handle) {
        sample_network_usage();
        m_sampled_download_bytes = 0;
        m_sampled_upload_bytes = 0;
        curl_easy_cleanup(m_curl_easy_handle);
        m_curl_easy_handle = nullptr;
    }

    for (auto* string_list : m_curl_string_lists)
        curl_slist_free_all(string_list);
    m_curl_string_lists.clear();

    return {};
}

ErrorOr<void> Request::transfer_to_client(ConnectionFromClient& client, u64 request_id, Optional<Requests::RequestTransferLeaseKey> transfer_lease)
{
    if (m_type == RequestType::BackgroundRevalidation)
        return Error::from_string_literal("Cannot transfer background revalidation requests");

    auto was_complete = is_complete();
    auto& previous_client = *m_client;
    auto previous_request_id = m_request_id;

    if (was_complete) {
        TRY(detach_curl_handle_from_multi());
        m_network_connection_keep_alive = nullptr;
    } else if (m_network_connection_keep_alive.ptr() == &client) {
        m_network_connection_keep_alive = nullptr;
    } else if (!m_network_connection_keep_alive && &previous_client != &client) {
        m_network_connection_keep_alive = &previous_client;
    }

    m_client = &client;
    m_request_id = request_id;
    if (transfer_lease.has_value())
        m_transfer_lease = move(transfer_lease);
    else
        release_transfer_lease();

    if (m_client_request_pipe.has_value())
        TRY(send_request_pipe_to_client());

    if (m_sent_response_headers_to_client)
        send_headers_to_client();

    if (m_transferred_body_file.has_value())
        TRY(send_transferred_body_file_to_client());

    if (was_complete) {
        if (m_state == State::Complete)
            m_client->async_request_finished(m_request_id, m_bytes_transferred_to_client, acquire_timing_info(), m_network_error);
        else
            m_client->async_request_finished(m_request_id, m_bytes_transferred_to_client, {}, m_network_error.value_or(Requests::NetworkError::Unknown));
    }
    previous_client.async_request_transferred(previous_request_id);

    // NB: A pending cookie lookup names the previous client and request IDs, so its response will be ignored after the
    //     transfer. Start a new lookup for the request's new owner instead of leaving it stuck in RetrieveCookie.
    if (m_state == State::RetrieveCookie)
        handle_retrieve_cookie_state();

    // NB: Likewise, a pending storage of the response's cookies and HSTS policy names the previous client and request
    //     IDs, so its acknowledgement would never reach the request, which stays paused until it does. Ask the UI
    //     process again on behalf of the new owner. Storing the same cookies twice changes nothing.
    if (m_response_storage_state == ResponseStorageState::Pending) {
        if (auto connection = ControlConnectionFromClient::the(); connection.has_value())
            request_response_storage(*connection);
    }

    // An in-flight AIA fetch is registered with the client that started it, keyed by that client's request id.
    // The transfer above moved this request out of that client's table, so the fetch can no longer find it when it
    // completes and nothing would ever leave WaitForAIA. AIA is best-effort, so drop the retry and let the
    // verification failure that triggered it surface to the new client. Clearing the pending URLs is what keeps
    // handle_complete_state() from simply starting the same fetch again.
    if (m_state == State::WaitForAIA) {
        if (m_aia_collector)
            m_aia_collector->pending_urls.clear();
        transition_to_state(State::Complete);
    }

    return {};
}

ErrorOr<void> Request::send_transferred_body_file_to_client()
{
    VERIFY(m_transferred_body_file.has_value());
    auto handle = TRY(m_transferred_body_file->handle.duplicate());
    m_client->async_request_body_file_available(m_request_id, IPC::File::adopt_handle(move(handle)), m_transferred_body_file->offset, m_transferred_body_file->size);
    return {};
}

ErrorOr<void> Request::inform_client_request_started()
{
    if (m_type == RequestType::BackgroundRevalidation)
        return {};
    if (m_client_request_pipe.has_value())
        return {};

    auto request_pipe = RequestPipe::create();
    if (request_pipe.is_error()) {
        dbgln("Request::handle_read_from_cache_state: Failed to create pipe: {}", request_pipe.error());
        transition_to_state(State::Error);
        return request_pipe.release_error();
    }

    m_client_request_pipe = request_pipe.release_value();
    if (auto result = send_request_pipe_to_client(); result.is_error()) {
        transition_to_state(State::Error);
        return result.release_error();
    }
    m_informed_client_request_started = true;

    return {};
}

ErrorOr<void> Request::send_request_pipe_to_client()
{
    VERIFY(m_client_request_pipe.has_value());
    auto reader = TRY(m_client_request_pipe->reader().duplicate());
    m_client->async_request_started(m_request_id, IPC::File::adopt_socket(move(reader)));
    return {};
}

void Request::transfer_headers_to_client_if_needed()
{
    if (exchange(m_sent_response_headers_to_client, true))
        return;

    // m_status_code may already be set (e.g. from a resource substitution).
    if (!m_status_code.has_value())
        m_status_code = acquire_status_code();

    // https://httpwg.org/specs/rfc9111.html#invalidation
    // A cache MUST invalidate the target URI (Section 7.1 of [HTTP]) when it receives a non-error status code in
    // response to an unsafe request method (including methods whose safety is unknown).
    if (m_disk_cache.has_value() && m_disk_cache_partition.has_value() && !m_method.is_one_of("GET"sv, "HEAD"sv, "OPTIONS"sv, "TRACE"sv) && *m_status_code >= 200 && *m_status_code < 400)
        m_disk_cache->invalidate(*m_disk_cache_partition, m_url);

    // Cached responses could outlive a certificate exception and be served without the server presenting a certificate.
    if (m_cache_entry_writer.has_value() && may_rely_on_certificate_exception()) {
        close_disk_cache_entry(DiskCacheEntryOutcome::Incomplete);
        m_cache_status = CacheStatus::NotCached;
    }

    if (m_cache_entry_writer.has_value()) {
        if (m_cache_entry_writer->write_status_and_reason(*m_status_code, m_reason_phrase, m_request_headers, m_response_headers).is_error()) {
            m_cache_status = CacheStatus::NotCached;
            m_cache_entry_writer.clear();
        } else {
            m_cache_status = CacheStatus::WrittenToCache;
        }
    }

    if (m_type == RequestType::BackgroundRevalidation)
        return;

    if (m_disk_cache.has_value() && m_disk_cache->mode() == HTTP::DiskCache::Mode::Testing) {
        switch (m_cache_status) {
        case CacheStatus::Unknown:
            break;
        case CacheStatus::NotCached:
            m_response_headers->set({ HTTP::TEST_CACHE_STATUS_HEADER, "not-cached"sv });
            break;
        case CacheStatus::WrittenToCache:
            m_response_headers->set({ HTTP::TEST_CACHE_STATUS_HEADER, "written-to-cache"sv });
            break;
        case CacheStatus::ReadFromCache:
            m_response_headers->set({ HTTP::TEST_CACHE_STATUS_HEADER, "read-from-cache"sv });
            break;
        }
    }

    send_headers_to_client();
}

void Request::did_send_request_body_bytes(u64 bytes_sent)
{
    if (m_type != RequestType::Fetch)
        return;

    bytes_sent = min(bytes_sent, m_request_body.size());
    if (bytes_sent <= m_reported_request_body_bytes)
        return;

    // Curl calls back far more often than a client could use, so report at most every 50ms, which is how often XHR
    // fires its upload progress events, and always report the whole body once it's sent.
    auto now = MonotonicTime::now();
    if (bytes_sent < m_request_body.size() && m_last_request_body_report_time.has_value()
        && now - *m_last_request_body_report_time < AK::Duration::from_milliseconds(50))
        return;

    m_last_request_body_report_time = now;
    m_reported_request_body_bytes = bytes_sent;
    m_client->async_request_upload_progress(m_request_id, bytes_sent);
}

void Request::send_headers_to_client()
{
    // A response means the request body has been sent, including one that a cache or a substitution answered, and
    // which never went out at all.
    did_send_request_body_bytes(m_request_body.size());

    auto cache_state = Requests::CacheState::NotCached;
    if (m_cache_status == CacheStatus::ReadFromCache)
        cache_state = m_cache_entry_was_revalidated ? Requests::CacheState::Validated : Requests::CacheState::Local;
    m_client->async_headers_became_available(m_request_id, m_url, m_response_headers->headers(), m_status_code, m_reason_phrase, cache_state, m_http_version);
}

void Request::write_to_disk_cache(ReadonlyBytes bytes)
{
    if (!m_cache_entry_writer.has_value())
        return;

    if (m_cache_entry_writer->write_data(bytes).is_error())
        m_cache_entry_writer.clear();
}

void Request::close_disk_cache_entry(DiskCacheEntryOutcome outcome)
{
    if (!m_cache_entry_writer.has_value())
        return;

    if (outcome == DiskCacheEntryOutcome::Incomplete) {
        m_cache_entry_writer->remove_incomplete_entry();
    } else if (delivers_response_to_client() && !m_export.has_value() && m_cache_entry_writer->body_size() >= static_cast<u64>(PAGE_SIZE)) {
        // The client may still be reading the response through its pipe, which this file doesn't replace.
        if (auto body_file = m_cache_entry_writer->flush_and_take_body_file(m_request_headers); !body_file.is_error())
            m_client->async_request_cached_body_file_available(m_request_id, IPC::File::adopt_handle(move(body_file.value().handle)), body_file.value().offset, body_file.value().size);
    } else {
        (void)m_cache_entry_writer->flush(m_request_headers);
    }

    m_cache_entry_writer.clear();
}

ErrorOr<void> Request::write_queued_bytes_without_blocking()
{
    if (!m_client_writer_notifier) {
        m_client_writer_notifier = Core::Notifier::construct(m_client_request_pipe->writer(), Core::NotificationType::Write);
        m_client_writer_notifier->set_enabled(false);

        m_client_writer_notifier->on_activation = weak_callback(*this, [](auto& self) {
            if (auto result = self.write_queued_bytes_without_blocking(); result.is_error()) {
                self.m_client_writer_notifier->set_enabled(false);
                dbgln_if(REQUESTSERVER_DEBUG, "Warning: Failed to write buffered request data (it's likely the client disappeared): {}", result.error());
            }
        });
    }

    if constexpr (REQUESTSERVER_WIRE_DEBUG) {
        auto& stats = wire_stats().ensure(this);
        if (stats.current_pressure_window_started.has_value()) {
            auto window = MonotonicTime::now() - *stats.current_pressure_window_started;
            stats.total_pipe_back_pressure = stats.total_pipe_back_pressure + window;
            stats.current_pressure_window_started = {};
            if (window.to_milliseconds() > 50) {
                dbgln("RequestServer wire-pipe-pressure: {} {} unblocked after {} ms (peak buffered={} bytes); WebContent likely behind",
                    m_method, m_url, window.to_milliseconds(), stats.max_buffered_bytes);
            }
        }
    }

    while (!m_response_buffer.is_eof()) {
        auto bytes = m_response_buffer.peek_some_contiguous();

        auto result = m_client_request_pipe->write(bytes);
        if (result.is_error()) {
            if (!first_is_one_of(result.error().code(), EAGAIN, EWOULDBLOCK))
                return result.release_error();

            if constexpr (REQUESTSERVER_WIRE_DEBUG) {
                auto& stats = wire_stats().ensure(this);
                if (!stats.current_pressure_window_started.has_value()) {
                    stats.current_pressure_window_started = MonotonicTime::now();
                    stats.pipe_back_pressure_events += 1;
                    dbgln("RequestServer wire-pipe-pressure: {} {} pipe full, buffering={} bytes",
                        m_method, m_url, m_response_buffer.used_buffer_size());
                }
                if (m_response_buffer.used_buffer_size() > stats.max_buffered_bytes)
                    stats.max_buffered_bytes = m_response_buffer.used_buffer_size();
            }

            m_client_writer_notifier->set_enabled(true);
            return {};
        }

        auto written = result.value();
        MUST(m_response_buffer.discard(written));

        m_bytes_transferred_to_client += written;

        if (written < bytes.size()) {
            m_client_writer_notifier->set_enabled(true);
            return {};
        }
    }

    m_client_writer_notifier->set_enabled(false);
    if (m_curl_result_code.has_value())
        transition_to_state(State::Complete);

    return {};
}

bool Request::is_revalidation_request() const
{
    switch (m_type) {
    case RequestType::Fetch:
        return m_cache_entry_reader.has_value() && m_cache_entry_reader->revalidation_type() == HTTP::CacheEntryReader::RevalidationType::MustRevalidate;
    case RequestType::Connect:
    case RequestType::WebSocket:
    case RequestType::Imported:
        return false;
    case RequestType::BackgroundRevalidation:
        return m_cache_entry_reader.has_value();
    }
    VERIFY_NOT_REACHED();
}

ErrorOr<void> Request::revalidation_failed()
{
    if (m_type == RequestType::BackgroundRevalidation && m_disk_cache->mode() == HTTP::DiskCache::Mode::Testing)
        m_response_headers->set({ HTTP::TEST_CACHE_REVALIDATION_STATUS_HEADER, "expired"sv });

    m_cache_entry_reader->revalidation_failed();
    m_cache_entry_reader.clear();

    TRY(inform_client_request_started());
    return {};
}

bool Request::is_cache_only_request() const
{
    if (m_cache_mode == HTTP::CacheMode::OnlyIfCached)
        return true;

    auto cache_control = m_request_headers->get("Cache-Control"sv);
    return cache_control.has_value() && cache_control->contains("only-if-cached"sv, CaseSensitivity::CaseInsensitive);
}

u32 Request::acquire_status_code() const
{
    if (!m_curl_easy_handle)
        return 0;

    long http_status_code = 0;
    auto result = curl_easy_getinfo(m_curl_easy_handle, CURLINFO_RESPONSE_CODE, &http_status_code);
    VERIFY(result == CURLE_OK);

    return static_cast<u32>(http_status_code);
}

Requests::RequestTimingInfo Request::acquire_timing_info() const
{
    // curl_easy_perform()
    // |
    // |--QUEUE
    // |--|--NAMELOOKUP
    // |--|--|--CONNECT
    // |--|--|--|--APPCONNECT
    // |--|--|--|--|--PRETRANSFER
    // |--|--|--|--|--|--POSTTRANSFER
    // |--|--|--|--|--|--|--STARTTRANSFER
    // |--|--|--|--|--|--|--|--TOTAL
    // |--|--|--|--|--|--|--|--REDIRECT

    if (m_import.has_value())
        return m_import->timing_info.value_or({});

    // FIXME: Implement timing info for cache hits.
    if (m_cache_entry_reader.has_value())
        return {};

    // No timing info available for resource substitutions (no curl handle).
    if (!m_curl_easy_handle)
        return {};

    auto get_timing_info = [&](auto option) {
        curl_off_t time_value = 0;
        auto result = curl_easy_getinfo(m_curl_easy_handle, option, &time_value);
        VERIFY(result == CURLE_OK);
        return time_value;
    };

    // Every value is measured from the start of this transfer, so they are offsets along one timeline rather than
    // durations to add up.
    auto queue_end_time = get_timing_info(CURLINFO_QUEUE_TIME_T);
    auto domain_lookup_end_time = get_timing_info(CURLINFO_NAMELOOKUP_TIME_T);
    auto connect_end_time = get_timing_info(CURLINFO_CONNECT_TIME_T);
    auto secure_connect_end_time = get_timing_info(CURLINFO_APPCONNECT_TIME_T);
    auto request_start_time = get_timing_info(CURLINFO_PRETRANSFER_TIME_T);
    auto response_start_time = get_timing_info(CURLINFO_STARTTRANSFER_TIME_T);
    auto response_end_time = get_timing_info(CURLINFO_TOTAL_TIME_T);
    auto encoded_body_size = get_timing_info(CURLINFO_SIZE_DOWNLOAD_T);

    long http_version = 0;
    auto get_version_result = curl_easy_getinfo(m_curl_easy_handle, CURLINFO_HTTP_VERSION, &http_version);
    VERIFY(get_version_result == CURLE_OK);

    auto http_version_alpn = Requests::ALPNHttpVersion::None;
    switch (http_version) {
    case CURL_HTTP_VERSION_1_0:
        http_version_alpn = Requests::ALPNHttpVersion::Http1_0;
        break;
    case CURL_HTTP_VERSION_1_1:
        http_version_alpn = Requests::ALPNHttpVersion::Http1_1;
        break;
    case CURL_HTTP_VERSION_2_0:
        http_version_alpn = Requests::ALPNHttpVersion::Http2_TLS;
        break;
    case CURL_HTTP_VERSION_3:
        http_version_alpn = Requests::ALPNHttpVersion::Http3;
        break;
    default:
        http_version_alpn = Requests::ALPNHttpVersion::None;
        break;
    }

    // APPCONNECT is 0 without a TLS handshake, in which case the connection is established once TCP connects.
    bool used_tls = secure_connect_end_time != 0;

    return Requests::RequestTimingInfo {
        .domain_lookup_start_microseconds = queue_end_time,
        .domain_lookup_end_microseconds = domain_lookup_end_time,
        .connect_start_microseconds = domain_lookup_end_time,
        .connect_end_microseconds = used_tls ? secure_connect_end_time : connect_end_time,
        .secure_connect_start_microseconds = used_tls ? connect_end_time : 0,
        .request_start_microseconds = request_start_time,
        .response_start_microseconds = response_start_time,
        .response_end_microseconds = response_end_time,
        .encoded_body_size = encoded_body_size,
        .http_version_alpn_identifier = http_version_alpn,
    };
}

static u64 saturating_add(u64 left, u64 right)
{
    Checked<u64> sum = left;
    sum += right;
    return sum.has_overflow() ? NumericLimits<u64>::max() : sum.value();
}

static bool s_performance_monitor_enabled;
static u64 s_performance_generation;
static HashMap<int, HashMap<u64, Requests::NetworkUsage>> s_network_usage;

void Request::set_performance_monitor_enabled(bool enabled)
{
    if (s_performance_monitor_enabled == enabled)
        return;
    s_performance_monitor_enabled = enabled;
    ++s_performance_generation;
    s_network_usage.clear();
}

Vector<Requests::NetworkUsage> Request::take_network_usage()
{
    Vector<Requests::NetworkUsage> result;
    for (auto const& client : s_network_usage) {
        for (auto const& page : client.value)
            result.append(page.value);
    }
    s_network_usage.clear();
    return result;
}

void Request::add_network_usage(Requests::NetworkUsage const& usage)
{
    if (!s_performance_monitor_enabled || usage.client_id == 0 || (usage.download_bytes == 0 && usage.upload_bytes == 0))
        return;
    auto& total = s_network_usage.ensure(usage.client_id).ensure(usage.page_id, [&] {
        return Requests::NetworkUsage { usage.client_id, usage.page_id, 0, 0 };
    });
    total.download_bytes = saturating_add(total.download_bytes, usage.download_bytes);
    total.upload_bytes = saturating_add(total.upload_bytes, usage.upload_bytes);
}

void Request::set_performance_origin(int client_id, u64 page_id)
{
    m_performance_origin = { client_id, page_id, 0, 0 };
    m_performance_generation = s_performance_generation;
}

void Request::sample_network_usage()
{
    if (!s_performance_monitor_enabled || m_performance_origin.client_id == 0)
        return;
    if (!m_curl_easy_handle) {
        m_sampled_download_bytes = 0;
        m_sampled_upload_bytes = 0;
        m_performance_generation = s_performance_generation;
        return;
    }
    curl_off_t downloaded = 0;
    curl_off_t uploaded = 0;
    if (curl_easy_getinfo(m_curl_easy_handle, CURLINFO_SIZE_DOWNLOAD_T, &downloaded) != CURLE_OK
        || curl_easy_getinfo(m_curl_easy_handle, CURLINFO_SIZE_UPLOAD_T, &uploaded) != CURLE_OK
        || downloaded < 0 || uploaded < 0)
        return;
    auto download_bytes = static_cast<u64>(downloaded);
    auto upload_bytes = static_cast<u64>(uploaded);
    if (m_performance_generation == s_performance_generation) {
        auto delta = m_performance_origin;
        delta.download_bytes = download_bytes >= m_sampled_download_bytes ? download_bytes - m_sampled_download_bytes : download_bytes;
        delta.upload_bytes = upload_bytes >= m_sampled_upload_bytes ? upload_bytes - m_sampled_upload_bytes : upload_bytes;
        add_network_usage(delta);
    }
    m_sampled_download_bytes = download_bytes;
    m_sampled_upload_bytes = upload_bytes;
    m_performance_generation = s_performance_generation;
}

}
