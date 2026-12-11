/*
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibURL/ExtensionScheme.h>
#include <LibURL/InternalURLs.h>
#include <LibURL/Origin.h>
#include <LibURL/URL.h>
#include <LibWebCommon/SecureContexts/AbstractOperations.h>

namespace Web::SecureContexts {

// https://w3c.github.io/webappsec-secure-contexts/#is-origin-trustworthy
Trustworthiness is_origin_potentially_trustworthy(URL::Origin const& origin)
{
    // 1. If origin is an opaque origin, return "Not Trustworthy".
    if (origin.is_opaque()) {
        // AD-HOC: The secure context spec assumes file scheme origins are tuple origins.
        //         Therefore, we need to special case file scheme origins here. See spec issue:
        //         https://github.com/w3c/webappsec-secure-contexts/issues/66
        return origin.is_opaque_file_origin() ? Trustworthiness::PotentiallyTrustworthy : Trustworthiness::NotTrustworthy;
    }

    // 2. Assert: origin is a tuple origin.

    // 3. If origin’s scheme is either "https" or "wss", return "Potentially Trustworthy".
    // Note: This is meant to be analog to the a priori authenticated URL concept in [MIX].
    if (auto& scheme = origin.scheme(); scheme.has_value() && scheme->is_one_of("https"sv, "wss"sv))
        return Trustworthiness::PotentiallyTrustworthy;

    // 4. If origin’s host matches one of the CIDR notations 127.0.0.0/8 or ::1/128 [RFC4632], return "Potentially Trustworthy".
    // 5. If the user agent conforms to the name resolution rules in [let-localhost-be-localhost] and one of the following is true:
    // - origin’s host is "localhost" or "localhost."
    // - origin’s host ends with ".localhost" or ".localhost."
    // then return "Potentially Trustworthy".
    // Note: See § 5.2 localhost for details on the requirements here.
    if (origin.host().is_loopback_or_localhost())
        return Trustworthiness::PotentiallyTrustworthy;

    // 6. If origin’s scheme is "file", return "Potentially Trustworthy".
    // AD-HOC: Our resource:// is basically an alias to file://
    if (origin.scheme() == "file"sv || origin.scheme() == "resource"sv)
        return Trustworthiness::PotentiallyTrustworthy;

    // 7. If origin’s scheme component is one which the user agent considers to be authenticated, return "Potentially Trustworthy".
    // Note: See § 7.1 Packaged Applications for detail here.
    // NB: The user agent serves the files of a WebExtension from the extension's own directory.
    if (URL::is_extension_scheme(origin.scheme().value_or({})))
        return Trustworthiness::PotentiallyTrustworthy;

    // 8. If origin has been configured as a trustworthy origin, return "Potentially Trustworthy".
    // Note: See § 7.2 Development Environments for detail here.

    // 9. Return "Not Trustworthy".
    return Trustworthiness::NotTrustworthy;
}

// https://w3c.github.io/webappsec-secure-contexts/#is-url-trustworthy
Trustworthiness is_url_potentially_trustworthy(URL::URL const& url)
{
    // 1. If url is "about:blank" or "about:srcdoc", return "Potentially Trustworthy".
    if (url == URL::about_blank() || url == URL::about_srcdoc())
        return Trustworthiness::PotentiallyTrustworthy;

    // AD-HOC: Browser-internal about: pages (WebUI) are served directly by the user agent.
    if (URL::is_webui_url(url))
        return Trustworthiness::PotentiallyTrustworthy;

    // 2. If url's scheme is "data", return "Potentially Trustworthy".
    if (url.scheme() == "data"sv)
        return Trustworthiness::PotentiallyTrustworthy;

    // 3. Return the result of executing § 3.1 Is origin potentially trustworthy? on url’s origin.
    return is_origin_potentially_trustworthy(url.origin());
}

}
