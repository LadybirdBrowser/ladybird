/*
 * Copyright (c) 2026, Tim Ledbetter <tim.ledbetter@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Optional.h>
#include <AK/String.h>
#include <LibHTTP/Forward.h>
#include <LibURL/Forward.h>
#include <LibWebCommon/Export.h>

namespace Web {

inline constexpr size_t maximum_filename_byte_length = 255;

WEBCOMMON_API ByteString truncate_filename_to_byte_length(ByteString, size_t maximum_byte_length);
WEBCOMMON_API String sanitize_suggested_download_filename(StringView);
// The filename with " (index)" before its extension, shortened to fit the maximum filename length.
WEBCOMMON_API ByteString numbered_download_filename(ByteString const& filename, u64 index);

// https://html.spec.whatwg.org/multipage/links.html#getting-the-suggested-filename
WEBCOMMON_API ByteString suggested_download_filename(URL::URL const&, HTTP::HeaderList const&, Optional<ByteString> const& proposed_filename, Optional<URL::Origin> const& interface_origin);

WEBCOMMON_API Optional<u64> response_content_length(HTTP::HeaderList const&);

}
