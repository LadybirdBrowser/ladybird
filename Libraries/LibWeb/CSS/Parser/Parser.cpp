/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2020-2021, the SerenityOS developers.
 * Copyright (c) 2021-2026, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2021, Tobias Christiansen <tobyase@serenityos.org>
 * Copyright (c) 2022, MacDue <macdue@dueutil.tech>
 * Copyright (c) 2024, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2024, Tommy van der Vorst <tommy@pixelspark.nl>
 * Copyright (c) 2024, Matthew Olsson <mattco@serenityos.org>
 * Copyright (c) 2024, Glenn Skrzypczak <glenn.skrzypczak@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/ValueParserRustFFI.h>

namespace Web::CSS::Parser {

ParsingParams::ParsingParams(ParsingMode mode)
    : mode(mode)
{
}

ParsingParams::ParsingParams(DOM::Document const& document, ParsingMode mode)
    : document(&document)
    , mode(mode)
{
}

Parser::Parser(ParsingParams context)
    : m_document(context.document)
    , m_parsing_mode(context.mode)
    , m_rule_context(move(context.rule_context))
    , m_declared_namespaces(move(context.declared_namespaces))
{
}

RustRuleList Parser::parse_as_stylesheet_contents(Utf16View source)
{
    auto parse = parse_stylesheet(source);
    return parse.native_rules();
}

// https://drafts.csswg.org/css-syntax/#parse-a-css-stylesheet
NonnullRefPtr<CSS::StyleSheetState> Parser::parse_as_css_stylesheet(Utf16View source, Optional<::URL::URL> location, RustMediaList media_list)
{
    // To parse a CSS stylesheet, first parse a stylesheet.
    auto parse = parse_stylesheet(source);
    return create_css_stylesheet(parse, move(location), move(media_list));
}

NonnullRefPtr<StyleSheetState> Parser::create_css_stylesheet(RustStyleSheetParse const& parse, Optional<::URL::URL> location, RustMediaList media_list)
{
    auto rules = parse.native_rules();
    return StyleSheetState::create(move(rules), const_cast<DOM::Document*>(m_document.ptr()), move(media_list), move(location));
}

}
