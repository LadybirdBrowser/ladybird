/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16String.h>
#include <AK/Variant.h>
#include <LibWebCommon/HTML/CrossProcessId.h>

namespace WebView {

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#ongoing-navigation
// NB: "traversal" names the history operation that set it, so that another operation leaves it alone.
struct OngoingTraversal {
    Web::HTML::CrossProcessId operation_id;

    bool operator==(OngoingTraversal const&) const = default;
};

using OngoingNavigation = Variant<Empty, OngoingTraversal, Utf16String>;

}
