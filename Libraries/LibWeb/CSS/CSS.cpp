/*
 * Copyright (c) 2021-2025, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/Parser/SyntaxParsing.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineBridge.h>
#include <LibWeb/DOM/Document.h>

// What the Rust implementation of the CSS namespace (Libraries/LibWeb/Bindings/Rust/src/css/css.rs) asks of the
// document it works on.

namespace Web::CSS {

using StyleValueData = StyleValueFFI::StyleValueData;

extern "C" {

// Declared in Bindings/Rust/src/css/css.rs.
StyleValueData const* web_css_namespace_parse_initial_value_descriptor(void* document, FlatPtr value);
StyleValueData const* web_css_namespace_parse_with_a_syntax(void* document, FlatPtr value, void const* syntax);
}

static DOM::Document& document_from_abi(void* document)
{
    return *static_cast<DOM::Document*>(static_cast<GC::Cell*>(document));
}

static StyleValueData const* into_rust(RefPtr<StyleValue const> const& value)
{
    return value ? StyleValueFFI::rust_style_value_retain(value->rust_style_value_data()) : nullptr;
}

StyleValueData const* web_css_namespace_parse_initial_value_descriptor(void* document, FlatPtr value)
{
    Parser::ParsingParams parsing_params { document_from_abi(document) };
    return into_rust(parse_css_descriptor(parsing_params, AtRuleID::Property, DescriptorID::InitialValue, Utf16String::adopt_raw(value)));
}

StyleValueData const* web_css_namespace_parse_with_a_syntax(void* document, FlatPtr value, void const* syntax)
{
    Parser::ParsingParams parsing_params { document_from_abi(document) };
    Parser::RustSyntaxHandle handle { Parser::ValueParserFFI::rust_syntax_retain(syntax) };
    return into_rust(Parser::parse_with_a_syntax(parsing_params, Utf16String::adopt_raw(value), handle));
}

}
