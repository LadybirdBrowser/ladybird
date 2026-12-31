/*
 * Copyright (c) 2021-2026, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/String.h>
#include <AK/Time.h>
#include <AK/Utf16String.h>
#include <LibCore/SharedVersion.h>
#include <LibHTTP/Forward.h>
#include <LibIPC/Forward.h>
#include <LibURL/Forward.h>

namespace HTTP::Cookie {

enum class SameSite : u8 {
    Default,
    None,
    Strict,
    Lax,
};

enum class Source : u8 {
    NonHttp,
    Http,
};

enum class SameSiteStatus : u8 {
    CrossSite,
    SameSite,
};

// https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.6.7.2
// Whether a recently created cookie without a SameSite attribute is sent on a cross-site navigation with an unsafe method.
enum class LaxAllowingUnsafe : u8 {
    No,
    Yes,
};

struct SameSiteContext {
    SameSiteStatus status { SameSiteStatus::CrossSite };
    bool is_top_level_navigation { false };
    bool is_safe_method { false };

    static SameSiteContext same_site() { return { .status = SameSiteStatus::SameSite }; }
};

struct Cookie {
    String creation_time_to_string() const;
    String last_access_time_to_string() const;
    String expiry_time_to_string() const;

    String name;
    String value;
    SameSite same_site { SameSite::Default };
    UnixDateTime creation_time {};
    UnixDateTime last_access_time {};
    UnixDateTime expiry_time {};
    String domain {};
    String path {};
    bool secure { false };
    bool http_only { false };
    bool host_only { false };
    bool persistent { false };

    // AD-HOC: The serialized top-level site that a cookie set in a third-party context belongs to, or empty for a
    //         cookie set in a first-party context. Like Firefox's Total Cookie Protection, a third-party context only
    //         gets the cookies of its own top-level site.
    Utf16String partition_key {};
};

// AD-HOC: The context that a request or script uses cookies in. A context is third-party if its top-level site is not the
//         site of the URL whose cookies it uses, or if it has an ancestor of another site; it then only uses the cookies
//         of its top-level site's partition. See Cookie::partition_key.
struct PartitionContext {
    Utf16String top_level_site;
    bool has_cross_site_ancestor { false };
};

struct VersionedCookie {
    Optional<Core::SharedVersion> cookie_version;
    String cookie;
    Optional<UnixDateTime> earliest_expiry;
};

StringView same_site_to_string(SameSite same_site_mode);
SameSite same_site_from_string(StringView same_site_mode);

Optional<String> canonicalize_domain(URL::URL const& url);
bool domain_matches(StringView string, StringView domain_string);
bool path_matches(StringView request_path, StringView cookie_path);
bool denotes_secure_connection(URL::URL const&);
String default_path(URL::URL const&);

bool cookie_matches_url(Cookie const&, URL::URL const&, String const& retrieval_host_canonical, Source, SameSiteContext, LaxAllowingUnsafe);
SameSiteContext non_http_same_site_context(PartitionContext const&);

}

namespace IPC {

template<>
ErrorOr<void> encode(Encoder&, HTTP::Cookie::Cookie const&);

template<>
ErrorOr<HTTP::Cookie::Cookie> decode(Decoder&);

template<>
ErrorOr<void> encode(Encoder&, HTTP::Cookie::SameSiteContext const&);
template<>
ErrorOr<HTTP::Cookie::SameSiteContext> decode(Decoder&);

template<>
ErrorOr<void> encode(Encoder&, HTTP::Cookie::PartitionContext const&);

template<>
ErrorOr<HTTP::Cookie::PartitionContext> decode(Decoder&);

template<>
ErrorOr<void> encode(Encoder&, HTTP::Cookie::VersionedCookie const&);

template<>
ErrorOr<HTTP::Cookie::VersionedCookie> decode(Decoder&);

}

#include <LibHTTP/Cookie/CookieCodecs.h>
