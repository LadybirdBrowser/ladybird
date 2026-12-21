/*
 * Copyright (c) 2018-2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebCommon/HTML/BrowsingContext.h>
#include <LibWebCommon/SecureContexts/AbstractOperations.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#matches-about:blank
bool url_matches_about_blank(URL::URL const& url)
{
    // A URL matches about:blank if its scheme is "about", its path contains a single string "blank", its username and password are the empty string, and its host is null.
    return url.scheme() == "about"sv
        && url.path_segment_count() == 1 && url.path_segments().first() == "blank"sv
        && url.username().is_empty()
        && url.password().is_empty()
        && !url.host().has_value();
}

// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#matches-about:srcdoc
bool url_matches_about_srcdoc(URL::URL const& url)
{
    // A URL matches about:srcdoc if its scheme is "about", its path contains a single string "srcdoc", its query is null, its username and password are the empty string, and its host is null.
    return url.scheme() == "about"sv
        && url.path_segment_count() == 1 && url.path_segments().first() == "srcdoc"sv
        && !url.query().has_value()
        && url.username().is_empty()
        && url.password().is_empty()
        && !url.host().has_value();
}

bool is_url_of_an_about_page_of_the_browser(URL::URL const& url)
{
    return url.scheme() == "about"sv && !url_matches_about_blank(url) && !url_matches_about_srcdoc(url);
}

// https://whatpr.org/html/13110/document-sequences.html#determining-the-origin
URL::Origin determine_the_origin(Optional<URL::URL const&> url, SandboxingFlagSet sandbox_flags, Optional<URL::Origin> source_origin, Optional<URL::Origin::OpaqueData::Nonce> sandboxed_origin_nonce)
{
    // 1. Let origin be the result of running these steps:
    auto origin = [&] {
        // 1. If url is null, then return a new opaque origin.
        if (!url.has_value())
            return URL::Origin::create_opaque();

        // 2. If url is about:srcdoc:
        if (url == URL::about_srcdoc()) {
            // 1. Assert: sourceOrigin is non-null.
            VERIFY(source_origin.has_value());

            // 2. Return sourceOrigin.
            return source_origin.release_value();
        }

        // 3. If url matches about:blank and sourceOrigin is non-null, then return sourceOrigin.
        if (url_matches_about_blank(*url) && source_origin.has_value())
            return source_origin.release_value();

        // 4. If url's scheme is "data", then return the result of creating an opaque origin given sourceOrigin.
        if (url->scheme() == "data"sv)
            return URL::Origin::create_an_opaque_origin(source_origin);

        // 5. Return url's origin.
        return url->origin();
    }();

    // 2. If sandboxFlags has its sandboxed origin browsing context flag set, then set origin to the result of creating an opaque origin given origin.
    if (has_flag(sandbox_flags, SandboxingFlagSet::SandboxedOrigin)) {
        // AD-HOC: A file: URL's origin is opaque, tagged as such so that a document from the local file system stays
        //         apart from every other opaque origin. Mark the origin sandboxing hands out when the document would
        //         otherwise have had one, so that sandboxing a local document does not also cost it the files sitting
        //         next to it.
        auto type = origin.is_file_origin()
            ? URL::Origin::OpaqueData::Type::SandboxedFile
            : URL::Origin::OpaqueData::Type::Standard;
        origin = URL::Origin::create_an_opaque_origin(origin, type, sandboxed_origin_nonce);
    }

    // 3. Return origin.
    return origin;
}

// https://whatpr.org/html/13110/webappapis.html#secure-context
bool is_secure_context(URL::URL const& top_level_creation_url, Optional<URL::Origin> const& top_level_origin)
{
    // 2. If environment's top-level creation URL's scheme is "data", then return false.
    if (top_level_creation_url.scheme() == "data"sv)
        return false;

    // 3. If environment's top-level creation URL matches about:blank and environment's top-level origin is non-null:
    if (url_matches_about_blank(top_level_creation_url) && top_level_origin.has_value()) {
        // 1. Let origin be environment's top-level origin.
        auto origin = *top_level_origin;

        // 2. If origin is an opaque origin whose precursor origin is non-null, then set origin to origin's precursor origin.
        if (origin.is_opaque()) {
            if (auto precursor = origin.precursor_origin(); precursor.has_value())
                origin = precursor.release_value();
        }

        // 3. Return true if the result of Is origin potentially trustworthy? given origin is "Potentially Trustworthy"; otherwise false.
        return SecureContexts::is_origin_potentially_trustworthy(origin) == SecureContexts::Trustworthiness::PotentiallyTrustworthy;
    }

    // 4. If the result of Is url potentially trustworthy? given environment's top-level creation URL is "Potentially Trustworthy", then return true.
    if (SecureContexts::is_url_potentially_trustworthy(top_level_creation_url) == SecureContexts::Trustworthiness::PotentiallyTrustworthy)
        return true;

    // 5. Return false.
    return false;
}

}
