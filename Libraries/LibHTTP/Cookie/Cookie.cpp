/*
 * Copyright (c) 2022, Tobias Christiansen <tobyase@serenityos.org>
 * Copyright (c) 2023-2026, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibHTTP/Cookie/Cookie.h>
#include <LibHTTP/RustFFI.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibURL/PublicSuffixData.h>
#include <LibURL/URL.h>

namespace HTTP::Cookie {

static constexpr auto LAX_ALLOWING_UNSAFE_MAXIMUM_COOKIE_AGE = AK::Duration::from_seconds(120);

static String time_to_string(UnixDateTime const& time)
{
    return MUST(time.to_string("%Y-%m-%d %H:%M:%S %Z"sv));
}

String Cookie::creation_time_to_string() const
{
    return time_to_string(creation_time);
}

String Cookie::last_access_time_to_string() const
{
    return time_to_string(last_access_time);
}

String Cookie::expiry_time_to_string() const
{
    return time_to_string(expiry_time);
}

StringView same_site_to_string(SameSite same_site)
{
    switch (same_site) {
    case SameSite::Default:
        return "Default"sv;
    case SameSite::None:
        return "None"sv;
    case SameSite::Lax:
        return "Lax"sv;
    case SameSite::Strict:
        return "Strict"sv;
    }
    VERIFY_NOT_REACHED();
}

SameSite same_site_from_string(StringView same_site_mode)
{
    return FFI::http_same_site_from_string(same_site_mode.bytes());
}

// https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.1.2
Optional<String> canonicalize_domain(URL::URL const& url)
{
    if (!url.host().has_value())
        return {};

    // 1. Convert the host name to a sequence of individual domain name labels.
    // 2. All labels must be one of U-label, A-label, or Non-Reserved LDH (NR-LDH) label (see Section 2.3.1 of [RFC5890]).
    //    If any label is not one of these then abort this algorithm and fail to canonicalize the host name.
    // 3. Convert each U-label to an A-label (see Section 2.3.2.1 of [RFC5890]).
    // 4. If any label is a Fake A-label then abort this algorithm and fail to canonicalize the host name.
    // 5. Concatenate the resulting labels, separated by a %x2E (".") character.
    // FIXME: Implement the above conversions.

    return MUST(String::from_utf8(url.serialized_host())).to_ascii_lowercase();
}

// https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.1.3
bool domain_matches(StringView string, StringView domain_string)
{
    if (!FFI::http_cookie_domain_matches(string.bytes(), domain_string.bytes()))
        return false;

    // AD-HOC: The spec lets a host match every domain above it that isn't a public suffix. But if a public suffix that
    //         the host is under is itself below the domain, the two are different sites, so they share no cookies.
    if (string == domain_string)
        return true;
    auto public_suffix = URL::PublicSuffixData::find_matching_public_suffix(string, URL::PublicSuffixData::IncludeStarRule::Yes);
    return !public_suffix.has_value() || domain_string.length() >= public_suffix->bytes_as_string_view().length();
}

// https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.1.4-3
bool path_matches(StringView request_path, StringView cookie_path)
{
    return FFI::http_cookie_path_matches(request_path.bytes(), cookie_path.bytes());
}

// https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.1.4-1
String default_path(URL::URL const& url)
{
    auto uri_path = url.serialize_path();
    auto default_path_length = FFI::http_cookie_default_path_length(uri_path.bytes());
    if (default_path_length == 0)
        return "/"_string;
    return MUST(String::from_utf8(uri_path.substring_view(0, default_path_length)));
}

// https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.8.3
// A connection to the local machine counts as secure, as it does for a secure context, so that a site under development
// can use Secure cookies without a certificate.
bool denotes_secure_connection(URL::URL const& url)
{
    if (url.scheme().is_one_of("https"sv, "wss"sv))
        return true;
    return url.host().has_value() && url.host()->is_loopback_or_localhost();
}

static bool was_created_recently(Cookie const& cookie)
{
    auto age = UnixDateTime::now() - cookie.creation_time;
    return age >= AK::Duration::zero() && age <= LAX_ALLOWING_UNSAFE_MAXIMUM_COOKIE_AGE;
}

bool cookie_matches_url(Cookie const& cookie, URL::URL const& url, String const& retrieval_host_canonical, Source source, SameSiteContext same_site_context, LaxAllowingUnsafe lax_allowing_unsafe)
{
    // * Either:
    //     - The cookie's host-only-flag is true and retrieval-host-canonical is identical to the cookie's domain.
    bool is_host_only_and_has_identical_domain = cookie.host_only && (retrieval_host_canonical == cookie.domain);
    // Or:
    //     - The cookie's host-only-flag is false and retrieval-host-canonical domain-matches (see Section 5.1.3)
    //       the cookie's domain.
    //     - The cookie's domain is not a public suffix, for user agents configured to reject "public suffixes".
    bool is_not_host_only_and_domain_matches = (!cookie.host_only && domain_matches(retrieval_host_canonical, cookie.domain))
        && !URL::PublicSuffixData::is_matching_public_suffix(cookie.domain, URL::PublicSuffixData::IncludeStarRule::Yes);

    if (!is_host_only_and_has_identical_domain && !is_not_host_only_and_domain_matches)
        return false;

    // * The retrieval's URI's path path-matches the cookie's path.
    if (!path_matches(url.serialize_path(), cookie.path))
        return false;

    // * If the cookie's secure-only-flag is true, then the retrieval's URI must denote a "secure" connection (as
    //   defined by the user agent).
    if (cookie.secure && !denotes_secure_connection(url))
        return false;

    // * If the cookie's http-only-flag is true, then exclude the cookie if the retrieval's type is "non-HTTP".
    if (cookie.http_only && (source != Source::Http))
        return false;

    // * If the cookie's same-site-flag is not "None" and the retrieval's same-site status is "cross-site", then
    //   exclude the cookie unless all of the following conditions are met:
    if (cookie.same_site != SameSite::None && same_site_context.status == SameSiteStatus::CrossSite) {
        // * The retrieval's type is "HTTP".
        if (source != Source::Http)
            return false;

        // * The same-site-flag is "Lax" or "Default".
        if (cookie.same_site != SameSite::Lax && cookie.same_site != SameSite::Default)
            return false;

        // https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.6.7.2
        // * At least one of the following is true:
        //     1. The HTTP request associated with the retrieval uses a "safe" method.
        //     2. The cookie's same-site-flag is "Default" and the amount of time elapsed since the cookie's
        //        creation-time is at most a duration of the user agent's choosing.
        auto may_use_unsafe_method = lax_allowing_unsafe == LaxAllowingUnsafe::Yes && cookie.same_site == SameSite::Default && was_created_recently(cookie);
        if (!same_site_context.is_safe_method && !may_use_unsafe_method)
            return false;

        // * The target browsing context of the HTTP request associated with the retrieval is the active browsing
        //   context or a top-level traversable.
        if (!same_site_context.is_top_level_navigation)
            return false;
    }

    return true;
}

// https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.8.2
SameSiteContext non_http_same_site_context(PartitionContext const& context)
{
    // The retrieval's same-site status is "same-site" if the Document's "site for cookies" is same-site with the
    // top-level origin as defined in Section 5.2.1 (otherwise it is "cross-site").
    // NB: A context's site for cookies is the top-level origin exactly when it has no cross-site ancestor.
    return { .status = context.has_cross_site_ancestor ? SameSiteStatus::CrossSite : SameSiteStatus::SameSite };
}

}

template<>
ErrorOr<void> IPC::encode(Encoder& encoder, HTTP::Cookie::Cookie const& cookie)
{
    TRY(encoder.encode(cookie.name));
    TRY(encoder.encode(cookie.value));
    TRY(encoder.encode(cookie.domain));
    TRY(encoder.encode(cookie.path));
    TRY(encoder.encode(cookie.creation_time));
    TRY(encoder.encode(cookie.expiry_time));
    TRY(encoder.encode(cookie.host_only));
    TRY(encoder.encode(cookie.http_only));
    TRY(encoder.encode(cookie.last_access_time));
    TRY(encoder.encode(cookie.persistent));
    TRY(encoder.encode(cookie.secure));
    TRY(encoder.encode(cookie.same_site));
    TRY(encoder.encode(cookie.partition_key));

    return {};
}

template<>
ErrorOr<HTTP::Cookie::Cookie> IPC::decode(Decoder& decoder)
{
    auto name = TRY(decoder.decode<String>());
    auto value = TRY(decoder.decode<String>());
    auto domain = TRY(decoder.decode<String>());
    auto path = TRY(decoder.decode<String>());
    auto creation_time = TRY(decoder.decode<UnixDateTime>());
    auto expiry_time = TRY(decoder.decode<UnixDateTime>());
    auto host_only = TRY(decoder.decode<bool>());
    auto http_only = TRY(decoder.decode<bool>());
    auto last_access_time = TRY(decoder.decode<UnixDateTime>());
    auto persistent = TRY(decoder.decode<bool>());
    auto secure = TRY(decoder.decode<bool>());
    auto same_site = TRY(decoder.decode<HTTP::Cookie::SameSite>());
    auto partition_key = TRY(decoder.decode<Utf16String>());

    return HTTP::Cookie::Cookie { move(name), move(value), same_site, creation_time, last_access_time, expiry_time, move(domain), move(path), secure, http_only, host_only, persistent, move(partition_key) };
}

template<>
ErrorOr<void> IPC::encode(Encoder& encoder, HTTP::Cookie::SameSiteContext const& context)
{
    TRY(encoder.encode(context.status));
    TRY(encoder.encode(context.is_top_level_navigation));
    TRY(encoder.encode(context.is_safe_method));
    return {};
}

template<>
ErrorOr<HTTP::Cookie::SameSiteContext> IPC::decode(Decoder& decoder)
{
    return HTTP::Cookie::SameSiteContext {
        .status = TRY(decoder.decode<HTTP::Cookie::SameSiteStatus>()),
        .is_top_level_navigation = TRY(decoder.decode<bool>()),
        .is_safe_method = TRY(decoder.decode<bool>()),
    };
}

template<>
ErrorOr<void> IPC::encode(Encoder& encoder, HTTP::Cookie::PartitionContext const& context)
{
    TRY(encoder.encode(context.top_level_site));
    TRY(encoder.encode(context.has_cross_site_ancestor));
    return {};
}

template<>
ErrorOr<HTTP::Cookie::PartitionContext> IPC::decode(Decoder& decoder)
{
    auto top_level_site = TRY(decoder.decode<Utf16String>());
    auto has_cross_site_ancestor = TRY(decoder.decode<bool>());
    return HTTP::Cookie::PartitionContext { move(top_level_site), has_cross_site_ancestor };
}

template<>
ErrorOr<void> IPC::encode(Encoder& encoder, HTTP::Cookie::VersionedCookie const& cookie)
{
    TRY(encoder.encode(cookie.cookie_version));
    TRY(encoder.encode(cookie.cookie));

    return {};
}

template<>
ErrorOr<HTTP::Cookie::VersionedCookie> IPC::decode(Decoder& decoder)
{
    auto cookie_version = TRY(decoder.decode<Optional<Core::SharedVersion>>());
    auto cookie = TRY(decoder.decode<String>());

    return HTTP::Cookie::VersionedCookie { cookie_version, move(cookie) };
}
