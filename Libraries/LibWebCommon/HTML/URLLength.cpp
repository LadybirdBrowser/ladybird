/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebCommon/HTML/URLLength.h>
#include <LibWebCommon/RustFFI.h>

namespace Web::HTML {

bool is_url_too_long_to_navigate_to(URL::URL const& url)
{
    auto rust_url = url.to_rust();
    return FFI::html_is_url_too_long_to_navigate_to(&rust_url);
}

}
