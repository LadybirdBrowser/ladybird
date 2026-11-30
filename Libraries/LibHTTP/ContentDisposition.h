/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Optional.h>
#include <LibHTTP/Forward.h>

namespace HTTP {

// What a response's `Content-Disposition` header says: whether it specifies the attachment disposition type, and the
// filename information it includes.
struct ContentDisposition {
    bool is_attachment { false };
    Optional<ByteString> filename;
};

ContentDisposition parse_content_disposition(HeaderList const&);

}
