/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Vector.h>
#include <LibFetch/RustFFI.h>
#include <LibHTTP/HeaderList.h>

namespace Web::Fetch {

// The headers as the crate borrows them, which are only valid while the headers are not changed.
inline Vector<RustFFI::FfiHeader, 32> lend_to_ffi(HTTP::HeaderList const& headers)
{
    Vector<RustFFI::FfiHeader, 32> lent_headers;
    lent_headers.ensure_capacity(headers.headers().size());
    for (auto const& header : headers.headers())
        lent_headers.unchecked_append({ header.name.bytes(), header.value.bytes() });
    return lent_headers;
}

}
