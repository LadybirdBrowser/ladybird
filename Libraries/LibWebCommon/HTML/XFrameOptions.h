/*
 * Copyright (c) 2024, Glenn Skrzypczak <glenn.skrzypczak@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Span.h>
#include <LibHTTP/Forward.h>
#include <LibURL/Origin.h>
#include <LibWebCommon/ContentSecurityPolicy/PolicyList.h>
#include <LibWebCommon/Export.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/document-lifecycle.html#check-a-navigation-response's-adherence-to-x-frame-options
// NB: The navigable is given as the origins of its container documents, nearest first.
[[nodiscard]] WEBCOMMON_API bool check_a_navigation_responses_adherence_to_x_frame_options(HTTP::HeaderList const& response_header_list, ReadonlySpan<URL::Origin> container_document_origins, ContentSecurityPolicy::PolicyList const& csp_list, URL::Origin const& destination_origin);

}
