/*
 * Copyright (c) 2021-2026, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Time.h>
#include <LibHTTP/Cookie/ParsedCookie.h>
#include <LibHTTP/RustFFI.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibURL/URL.h>

namespace HTTP::Cookie {

static Optional<UnixDateTime> time_from_ffi(FFI::FfiOptionalUnixDateTime const& time)
{
    if (!time.has_value)
        return {};
    return UnixDateTime::from_seconds_since_epoch(time.seconds) + AK::Duration::from_nanoseconds(time.nanoseconds);
}

static Optional<String> optional_string_from_ffi(bool has_value, ReadonlyBytes bytes)
{
    if (!has_value)
        return {};
    return String::from_utf8_without_validation(bytes);
}

static ParsedCookie parsed_cookie_from_ffi(FFI::FfiParsedCookie const& cookie)
{
    return {
        .name = String::from_utf8_without_validation(cookie.name),
        .value = String::from_utf8_without_validation(cookie.value),
        .same_site_attribute = cookie.same_site_attribute,
        .expiry_time_from_expires_attribute = time_from_ffi(cookie.expiry_time_from_expires_attribute),
        .expiry_time_from_max_age_attribute = time_from_ffi(cookie.expiry_time_from_max_age_attribute),
        .domain = optional_string_from_ffi(cookie.has_domain, cookie.domain),
        .path = optional_string_from_ffi(cookie.has_path, cookie.path),
        .secure_attribute_present = cookie.secure_attribute_present,
        .http_only_attribute_present = cookie.http_only_attribute_present,
    };
}

bool cookie_contains_invalid_control_character(StringView cookie_string)
{
    return FFI::http_cookie_contains_invalid_control_character(cookie_string.bytes());
}

// https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.6-6
Optional<ParsedCookie> parse_cookie(URL::URL const& url, StringView cookie_string)
{
    // NB: The path of the URL is what the default-path of a cookie comes from.
    auto uri_path = url.serialize_path();

    Optional<ParsedCookie> parsed_cookie;
    FFI::http_parse_cookie(uri_path.bytes(), cookie_string.bytes(), &parsed_cookie, [](void* ctx, FFI::FfiParsedCookie const* cookie) {
        *static_cast<Optional<ParsedCookie>*>(ctx) = parsed_cookie_from_ffi(*cookie);
    });
    return parsed_cookie;
}

ErrorOr<ParsedCookie> parse_cookie(Cookie const& cookie)
{
    auto expiry_time = cookie.expiry_time.to_timespec();
    FFI::FfiCookieToValidate cookie_to_validate {
        .name = cookie.name.bytes(),
        .value = cookie.value.bytes(),
        .same_site = cookie.same_site,
        .expiry_time_seconds = expiry_time.tv_sec,
        .expiry_time_nanoseconds = static_cast<u32>(expiry_time.tv_nsec),
        .domain = cookie.domain.bytes(),
        .path = cookie.path.bytes(),
        .secure = cookie.secure,
        .http_only = cookie.http_only,
        .host_only = cookie.host_only,
        .persistent = cookie.persistent,
    };

    Optional<ErrorOr<ParsedCookie>> result;
    FFI::http_parsed_cookie_from_cookie(
        &cookie_to_validate, &result,
        [](void* ctx, FFI::FfiParsedCookie const* parsed_cookie) {
            *static_cast<Optional<ErrorOr<ParsedCookie>>*>(ctx) = parsed_cookie_from_ffi(*parsed_cookie);
        },
        [](void* ctx, ReadonlyBytes error) {
            // NB: The crate keeps the string alive for as long as the process lives.
            *static_cast<Optional<ErrorOr<ParsedCookie>>*>(ctx) = Error::from_string_view(StringView { error });
        });
    return result.release_value();
}

// https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.6.2
void on_max_age_attribute(ParsedCookie& parsed_cookie, StringView attribute_value)
{
    if (auto expiry_time = time_from_ffi(FFI::http_cookie_expiry_time_from_max_age_attribute(attribute_value.bytes())); expiry_time.has_value())
        parsed_cookie.expiry_time_from_max_age_attribute = expiry_time;
}

// https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.1.1
Optional<UnixDateTime> parse_cookie_date(StringView date_string)
{
    return time_from_ffi(FFI::http_parse_cookie_date(date_string.bytes()));
}

}

template<>
ErrorOr<void> IPC::encode(Encoder& encoder, HTTP::Cookie::ParsedCookie const& cookie)
{
    TRY(encoder.encode(cookie.name));
    TRY(encoder.encode(cookie.value));
    TRY(encoder.encode(cookie.expiry_time_from_expires_attribute));
    TRY(encoder.encode(cookie.expiry_time_from_max_age_attribute));
    TRY(encoder.encode(cookie.domain));
    TRY(encoder.encode(cookie.path));
    TRY(encoder.encode(cookie.secure_attribute_present));
    TRY(encoder.encode(cookie.http_only_attribute_present));
    TRY(encoder.encode(cookie.same_site_attribute));

    return {};
}

template<>
ErrorOr<HTTP::Cookie::ParsedCookie> IPC::decode(Decoder& decoder)
{
    auto name = TRY(decoder.decode<String>());
    auto value = TRY(decoder.decode<String>());
    auto expiry_time_from_expires_attribute = TRY(decoder.decode<Optional<UnixDateTime>>());
    auto expiry_time_from_max_age_attribute = TRY(decoder.decode<Optional<UnixDateTime>>());
    auto domain = TRY(decoder.decode<Optional<String>>());
    auto path = TRY(decoder.decode<Optional<String>>());
    auto secure_attribute_present = TRY(decoder.decode<bool>());
    auto http_only_attribute_present = TRY(decoder.decode<bool>());
    auto same_site_attribute = TRY(decoder.decode<HTTP::Cookie::SameSite>());

    return HTTP::Cookie::ParsedCookie { move(name), move(value), same_site_attribute, move(expiry_time_from_expires_attribute), move(expiry_time_from_max_age_attribute), move(domain), move(path), secure_attribute_present, http_only_attribute_present };
}
