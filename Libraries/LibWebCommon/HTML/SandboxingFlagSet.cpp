/*
 * Copyright (c) 2024, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebCommon/HTML/SandboxingFlagSet.h>
#include <LibWebCommon/RustFFI.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/browsers.html#parse-a-sandboxing-directive
SandboxingFlagSet parse_a_sandboxing_directive(Utf16String input)
{
    return static_cast<SandboxingFlagSet>(FFI::html_parse_a_sandboxing_directive(move(input).into_raw()));
}

SandboxingFlagSet parse_a_sandboxing_directive(ReadonlySpan<Utf16String const> pre_parsed_tokens)
{
    Vector<size_t> tokens;
    tokens.ensure_capacity(pre_parsed_tokens.size());
    for (auto token : pre_parsed_tokens)
        tokens.unchecked_append(move(token).into_raw());
    return static_cast<SandboxingFlagSet>(FFI::html_parse_a_sandboxing_directive_from_tokens(tokens.span()));
}

}
