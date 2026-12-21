/*
 * Copyright (c) 2018-2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <LibURL/Origin.h>
#include <LibURL/URL.h>
#include <LibWebCommon/Export.h>
#include <LibWebCommon/HTML/SandboxingFlagSet.h>

namespace Web::HTML {

// NB: The opaque origin that sandboxing gives has the sandboxed origin nonce if one is given.
WEBCOMMON_API URL::Origin determine_the_origin(Optional<URL::URL const&>, SandboxingFlagSet, Optional<URL::Origin> source_origin, Optional<URL::Origin::OpaqueData::Nonce> sandboxed_origin_nonce = {});

WEBCOMMON_API bool url_matches_about_blank(URL::URL const& url);
WEBCOMMON_API bool url_matches_about_srcdoc(URL::URL const& url);
WEBCOMMON_API bool is_url_of_an_about_page_of_the_browser(URL::URL const& url);

// NB: The steps of https://whatpr.org/html/13110/webappapis.html#secure-context after those for workers and worklets,
//     given environment's top-level creation URL and top-level origin.
[[nodiscard]] WEBCOMMON_API bool is_secure_context(URL::URL const& top_level_creation_url, Optional<URL::Origin> const& top_level_origin);

}
