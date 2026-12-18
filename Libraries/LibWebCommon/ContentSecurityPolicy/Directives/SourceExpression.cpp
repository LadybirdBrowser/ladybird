/*
 * Copyright (c) 2025, Luke Wilde <luke@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebCommon/ContentSecurityPolicy/Directives/SourceExpression.h>
#include <LibWebCommon/RustFFI.h>

namespace Web::ContentSecurityPolicy::Directives {

// https://w3c.github.io/webappsec-csp/#source-expression
// NB: libfetch_rust parses source expressions, see LibFetch/Rust/src/content_security_policy/source_expression.rs.
Optional<SourceExpressionParseResult> parse_source_expression(Production production, Utf16View input)
{
    FFI::FfiSourceExpression parts {};
    auto matches = input.has_latin1_storage()
        ? FFI::webcommon_csp_parse_source_expression(to_underlying(production), input.latin1_span(), {}, &parts)
        : FFI::webcommon_csp_parse_source_expression(to_underlying(production), {}, { reinterpret_cast<u16 const*>(input.utf16_span().data()), input.length_in_code_units() }, &parts);
    if (!matches)
        return {};

    auto view_of = [&](FFI::FfiSourceExpressionPart const& part) -> Optional<Utf16View> {
        if (!part.has_value)
            return {};
        return input.substring_view(part.start, part.end - part.start);
    };
    return SourceExpressionParseResult {
        .scheme_part = view_of(parts.scheme_part),
        .host_part = view_of(parts.host_part),
        .port_part = view_of(parts.port_part),
        .path_part = view_of(parts.path_part),
        .base64_value = view_of(parts.base64_value),
        .hash_algorithm = view_of(parts.hash_algorithm),
    };
}

}
