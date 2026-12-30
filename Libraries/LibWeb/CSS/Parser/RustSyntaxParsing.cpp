/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/Parser/RustSyntaxParsing.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/StyleValueRustFFI.h>
#include <LibWeb/ValueParserRustFFI.h>

namespace Web::CSS::Parser {

using namespace ValueParserFFI;

Parser::ParseContextStorage::ParseContextStorage(Parser& parser)
{
    if (parser.m_document) {
        document_url = parser.m_document->serialized_url();
        auto viewport_rect = parser.m_document->viewport_rect();
        viewport_size = { .width = viewport_rect.width().to_double(), .height = viewport_rect.height().to_double() };
    }

    context = {
        .in_quirks_mode = parser.m_document && parser.m_document->in_quirks_mode(),
        .is_svg_presentation_attribute = false,
        .is_substituted_value = false,
        .contains_attr_tainted_values = false,
        // NB: The user agent style sheets are parsed as LibWeb is built, and never here.
        .is_ua_style_sheet = false,
        .is_content_blocker = parser.m_parsing_mode == ParsingMode::ContentBlocker,
        .value_contexts = {},
        .declared_namespaces = nullptr,
        .document_url = document_url.bytes(),
        .viewport_size = viewport_size.has_value() ? &*viewport_size : nullptr,
        .random_function_index = &parser.m_random_function_index,
    };
}

RustStyleSheetParse Parser::parse_stylesheet(Utf16View source)
{
    ParseContextStorage context { *this };
    return RustStyleSheetParse { rust_parse_css_stylesheet_syntax(ffi_utf16_view(source), &context.context) };
}

RustRuleList RustStyleSheetParse::native_rules() const
{
    rust_css_report_parse_errors(m_parse);
    return RustRuleList { rust_css_syntax_native_rules(handle()) };
}

}
