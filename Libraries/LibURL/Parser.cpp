/*
 * Copyright (c) 2021, Max Wipfli <mail@maxwipfli.ch>
 * Copyright (c) 2023-2026, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibURL/Parser.h>
#include <LibURL/RustIntegration.h>

namespace URL {

// https://url.spec.whatwg.org/#concept-host-parser
Optional<Host> Parser::parse_host(StringView input, bool is_opaque)
{
    return RustIntegration::parse_host(input, is_opaque);
}

Optional<Host> Parser::parse_host(Utf16View input, bool is_opaque)
{
    return RustIntegration::parse_host(input, is_opaque);
}

static FFI::RustUrlByteSlice rust_encoding(Optional<StringView> encoding)
{
    if (!encoding.has_value())
        return { nullptr, 0 };
    return { reinterpret_cast<u8 const*>(encoding->characters_without_null_termination()), encoding->length() };
}

static Optional<URL> basic_parse_impl(FFI::RustUrlInput input, Optional<URL const&> base_url, Optional<StringView> encoding)
{
    Optional<FFI::RustUrl> rust_base_url;
    if (base_url.has_value())
        rust_base_url = base_url->to_rust();

    Optional<URL> result;
    auto on_complete = [](void* context, FFI::RustUrl const* rust_url) {
        if (!rust_url)
            return;
        auto& result = *static_cast<Optional<URL>*>(context);
        result.emplace();
        result->set_from_rust(*rust_url);
    };
    FFI::rust_url_basic_parse(input, rust_base_url.has_value() ? &*rust_base_url : nullptr, rust_encoding(encoding), &result, on_complete);
    return result;
}

Optional<URL> Parser::basic_parse(StringView raw_input, Optional<URL const&> base_url, Optional<StringView> encoding)
{
    auto input = String::from_wtf8_with_replacement_character(raw_input);
    return basic_parse_impl({ input.bytes().data(), nullptr, nullptr, input.bytes().size() }, base_url, encoding);
}

Optional<URL> Parser::basic_parse(Utf16View raw_input, Optional<URL const&> base_url, Optional<StringView> encoding)
{
    return basic_parse_impl(RustIntegration::rust_url_input(raw_input), base_url, encoding);
}

}
