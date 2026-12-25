/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebCommon/Loader/ContentBlocking.h>

namespace Web {

Optional<String> content_blocking_site(URL::URL const& url)
{
    if (!url.scheme().is_one_of("http"sv, "https"sv) || !url.host().has_value())
        return {};

    auto host = url.serialized_host();
    if (host.ends_with('.'))
        host = host.substring_view(0, host.length() - 1);
    if (host.is_empty())
        return {};

    return host.to_ascii_lowercase_string();
}

}
