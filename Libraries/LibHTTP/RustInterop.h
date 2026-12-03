/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Vector.h>
#include <LibHTTP/Header.h>
#include <LibHTTP/RustFFI.h>

namespace HTTP {

// The headers as the crate borrows them, which are only valid while the headers are not changed.
inline Vector<FFI::FfiHeader, 32> lend_to_ffi(Vector<Header> const& headers)
{
    Vector<FFI::FfiHeader, 32> lent_headers;
    lent_headers.ensure_capacity(headers.size());
    for (auto const& header : headers)
        lent_headers.unchecked_append({ header.name.bytes(), header.value.bytes() });
    return lent_headers;
}

}
