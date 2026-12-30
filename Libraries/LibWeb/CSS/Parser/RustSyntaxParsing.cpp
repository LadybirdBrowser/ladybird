/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/EventLoop.h>
#include <LibGC/Root.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/Parser/RustSyntaxParsing.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Platform/ThreadPoolWork.h>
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
        .declared_namespaces = parser.m_declared_namespaces.handle(),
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

void Parser::parse_stylesheet_off_thread(ParsingParams const& params, Utf16String source, Function<void(RustStyleSheetParse)> on_complete)
{
    auto parser = adopt_own(*new Parser(params));
    auto context = make<ParseContextStorage>(*parser);
    // NB: A short string keeps its code units inside the string object, so the worker reads them from a string that
    //     stays where it is rather than from this frame's copy, which is moved away below.
    auto source_storage = make<Utf16String>(move(source));
    auto input = ffi_utf16_view(*source_storage);
    // NB: The document URL can change while the worker parses.
    ByteString document_url { context->document_url };
    context->context.document_url = document_url.bytes();
    auto const* parse_context = &context->context;

    // NB: Retain all borrowed input storage and GC roots on the main thread. The worker only
    //     accesses the immutable source and context snapshots, plus this private parser's counter.
    auto parse = [input, parse_context] {
        return RustStyleSheetParse { rust_parse_css_stylesheet_syntax(input, parse_context) };
    };
    Platform::run_on_thread_pool<RustStyleSheetParse>(move(parse),
        [source = move(source_storage), parser = move(parser), context = move(context), document_url = move(document_url), document = GC::Root<DOM::Document const>::create(params.document.ptr()), on_complete = move(on_complete)](RustStyleSheetParse result) mutable {
            on_complete(move(result));
        });
}

RustRuleList RustStyleSheetParse::native_rules() const
{
    rust_css_report_parse_errors(m_parse);
    return RustRuleList { rust_css_syntax_native_rules(handle()) };
}

Optional<RustRule> Parser::parse_as_css_rule(Utf16View source)
{
    ParseContextStorage context { *this };
    RustStyleSheetParse parse { rust_parse_css_rule_syntax(ffi_utf16_view(source), rule_context_bytes(), false, &context.context) };
    rust_css_report_parse_errors(parse.handle());
    if (rust_css_syntax_root_count(parse.handle()) != 1)
        return {};
    auto rules = RustRuleList { rust_css_syntax_native_rules(parse.handle()) };
    if (rules.size() != 1)
        return {};
    return rules.at(0);
}

}
