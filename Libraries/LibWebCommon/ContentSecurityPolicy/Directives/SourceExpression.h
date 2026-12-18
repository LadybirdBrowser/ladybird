/*
 * Copyright (c) 2025, Luke Wilde <luke@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Utf16View.h>
#include <LibWebCommon/Export.h>

namespace Web::ContentSecurityPolicy::Directives {

struct SourceExpressionParseResult {
    Optional<Utf16View> scheme_part;
    Optional<Utf16View> host_part;
    Optional<Utf16View> port_part;
    Optional<Utf16View> path_part;
    Optional<Utf16View> base64_value;
    Optional<Utf16View> hash_algorithm;
};

// NB: The values are those of Production in libfetch_rust.
enum class Production : u8 {
    SchemeSource,
    HostSource,
    NonceSource,
    HashSource,
};

WEBCOMMON_API Optional<SourceExpressionParseResult> parse_source_expression(Production, Utf16View);

}
