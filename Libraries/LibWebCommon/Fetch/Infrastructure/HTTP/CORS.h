/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/StringView.h>
#include <AK/Vector.h>
#include <LibHTTP/Forward.h>
#include <LibWebCommon/Export.h>

namespace Web::Fetch::Infrastructure {

[[nodiscard]] WEBCOMMON_API Vector<ByteString> get_cors_unsafe_header_names(HTTP::HeaderList const&);
[[nodiscard]] WEBCOMMON_API bool is_cors_safelisted_response_header_name(StringView, ReadonlySpan<ReadonlyBytes>);

}
