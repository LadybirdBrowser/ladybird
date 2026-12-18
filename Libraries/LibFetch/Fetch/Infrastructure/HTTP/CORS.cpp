/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2022, Kenneth Myhra <kennethmyhra@serenityos.org>
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Infrastructure/HTTP/CORS.h>

namespace Web::Fetch::Infrastructure {

// https://fetch.spec.whatwg.org/#cors-non-wildcard-request-header-name
bool is_cors_non_wildcard_request_header_name(StringView header_name)
{
    // A CORS non-wildcard request-header name is a header name that is a byte-case-insensitive match for `Authorization`.
    //
    // AD-HOC: Enforcing this is not yet web-compatible. See:
    //         https://github.com/whatwg/fetch/issues/1278
    //         https://github.com/whatwg/fetch/issues/1919
    //
    //         On the contrary, the use of Authorization with a wildcarded Access-Control-Allow-Headers is rising:
    //         https://chromestatus.com/metrics/feature/timeline/popularity/3873
    (void)header_name;
    return false;
}

}
