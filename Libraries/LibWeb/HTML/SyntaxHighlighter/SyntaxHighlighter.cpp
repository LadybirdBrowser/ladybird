/*
 * Copyright (c) 2021, Ali Mohammad Pur <mpfard@serenityos.org>
 * Copyright (c) 2021, Max Wipfli <mail@maxwipfli.ch>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Debug.h>
#include <AK/UnicodeUtils.h>
#include <AK/Utf16String.h>
#include <LibGfx/Palette.h>
#include <LibWeb/CSS/SyntaxHighlighter/SyntaxHighlighter.h>
#include <LibWeb/HTML/Parser/RustUtf16View.h>
#include <LibWeb/HTML/SyntaxHighlighter/SyntaxHighlighter.h>

namespace Web::HTML {

namespace {

// A token of JavaScript, with the trivia (whitespace and comments) before it, whose offsets and lengths count UTF-16
// code units. Mirrors JavaScriptToken of Libraries/LibWeb/Bindings/Rust/src/html/javascript_tokens.rs.
struct JavaScriptToken {
    JavaScriptTokenCategory category;
    u32 offset;
    u32 length;
    u32 trivia_offset;
    u32 trivia_length;
};

}

// Defined in Libraries/LibWeb/Bindings/Rust/src/html/javascript_tokens.rs.
extern "C" void web_html_tokenize_javascript(FlatPtr source, void* context, void (*append)(void* context, JavaScriptToken const*));

static Gfx::TextAttributes style_for_javascript_token_category(Gfx::Palette const& palette, JavaScriptTokenCategory category)
{
    switch (category) {
    case JavaScriptTokenCategory::Invalid:
        return { palette.syntax_comment() };
    case JavaScriptTokenCategory::Number:
        return { palette.syntax_number() };
    case JavaScriptTokenCategory::String:
        return { palette.syntax_string() };
    case JavaScriptTokenCategory::Punctuation:
        return { palette.syntax_punctuation() };
    case JavaScriptTokenCategory::Operator:
        return { palette.syntax_operator() };
    case JavaScriptTokenCategory::Keyword:
        return { palette.syntax_keyword(), {}, true };
    case JavaScriptTokenCategory::ControlKeyword:
        return { palette.syntax_control_keyword(), {}, true };
    case JavaScriptTokenCategory::Identifier:
        return { palette.syntax_identifier() };
    default:
        return { palette.base_text() };
    }
}

struct JavaScriptHighlightState {
    Gfx::Palette const& palette;
    Vector<Syntax::TextDocumentSpan>& spans;
    Utf16View source;
    Syntax::TextPosition position { 0, 0 };
};

// Moves the position past the code units, counting a surrogate pair as one column.
static void advance_position(Syntax::TextPosition& position, Utf16View const& source, u32 start, u32 length)
{
    for (u32 i = 0; i < length; ++i) {
        if (auto code_unit = source.code_unit_at(start + i); code_unit == '\n') {
            position.set_line(position.line() + 1);
            position.set_column(0);
        } else {
            position.set_column(position.column() + 1);

            if (AK::UnicodeUtils::is_utf16_high_surrogate(code_unit)
                && i + 1 < length
                && AK::UnicodeUtils::is_utf16_low_surrogate(source.code_unit_at(start + i + 1))) {
                ++i;
            }
        }
    }
}

static void append_javascript_token(void* context, JavaScriptToken const* token)
{
    auto& state = *static_cast<JavaScriptHighlightState*>(context);

    if (token->trivia_length > 0) {
        auto trivia_start = state.position;
        advance_position(state.position, state.source, token->trivia_offset, token->trivia_length);
        Syntax::TextDocumentSpan span;
        span.range.set_start(trivia_start);
        span.range.set_end({ state.position.line(), state.position.column() });
        span.attributes = style_for_javascript_token_category(state.palette, JavaScriptTokenCategory::Trivia);
        span.is_skippable = true;
        span.data = to_underlying(JavaScriptTokenCategory::Trivia);
        state.spans.append(span);
    }

    if (token->length > 0) {
        auto token_start = state.position;
        advance_position(state.position, state.source, token->offset, token->length);
        Syntax::TextDocumentSpan span;
        span.range.set_start(token_start);
        span.range.set_end({ state.position.line(), state.position.column() });
        span.attributes = style_for_javascript_token_category(state.palette, token->category);
        span.is_skippable = false;
        span.data = to_underlying(token->category);
        state.spans.append(span);
    }
}

void JavaScriptSyntaxHighlighter::rehighlight(Palette const& palette)
{
    auto source = Utf16String::from_utf8_with_replacement_character(m_client->get_text());

    Vector<Syntax::TextDocumentSpan> spans;
    JavaScriptHighlightState state {
        .palette = palette,
        .spans = spans,
        .source = source.utf16_view(),
    };
    web_html_tokenize_javascript(source.raw_identity(), &state, append_javascript_token);

    m_client->do_set_spans(move(spans));
}

struct MarkupHighlightState {
    Gfx::Palette const& palette;
    Vector<Syntax::TextDocumentSpan>& spans;
};

template<typename Highlighter>
static void highlight_embedded_text(MarkupHighlightState& state, RustFfiHtmlHighlightRegion const& region, u64 token_start_value)
{
    Syntax::ProxyHighlighterClient proxy_client {
        { region.start_line, region.start_column },
        token_start_value,
        StringView { region.text, region.text_length }
    };
    {
        Highlighter highlighter;
        highlighter.attach(proxy_client);
        highlighter.rehighlight(state.palette);
        highlighter.detach();
    }

    state.spans.extend(proxy_client.corrected_spans());
}

static void append_markup_region(void* context, RustFfiHtmlHighlightRegion const* region)
{
    auto& state = *static_cast<MarkupHighlightState*>(context);
    auto const& palette = state.palette;

    auto highlight = [&](Gfx::TextAttributes attributes, AugmentedTokenKind kind) {
        auto start_line = region->start_line;
        auto start_column = region->start_column;
        auto end_line = region->end_line;
        auto end_column = region->end_column;
        if (start_line > end_line || (start_line == end_line && start_column >= end_column)) {
            dbgln_if(SYNTAX_HIGHLIGHTING_DEBUG, "(HTML::SyntaxHighlighter) discarding ({}-{}) to ({}-{}) because it has zero or negative length", start_line, start_column, end_line, end_column);
            return;
        }
        dbgln_if(SYNTAX_HIGHLIGHTING_DEBUG, "(HTML::SyntaxHighlighter) highlighting ({}-{}) to ({}-{}) with color {}", start_line, start_column, end_line, end_column, attributes.color);
        state.spans.empend(
            Syntax::TextRange {
                { start_line, start_column },
                { end_line, end_column },
            },
            move(attributes),
            static_cast<u64>(kind),
            false);
    };

    switch (region->kind) {
    case RustFfiHtmlHighlightKind::Script:
        VERIFY(static_cast<u64>(AugmentedTokenKind::__Count) < SyntaxHighlighter::JS_TOKEN_START_VALUE);
        highlight_embedded_text<JavaScriptSyntaxHighlighter>(state, *region, SyntaxHighlighter::JS_TOKEN_START_VALUE);
        break;
    case RustFfiHtmlHighlightKind::Style:
        VERIFY(static_cast<u64>(AugmentedTokenKind::__Count) + static_cast<u64>(JavaScriptTokenCategory::__Count) < SyntaxHighlighter::CSS_TOKEN_START_VALUE);
        highlight_embedded_text<CSS::SyntaxHighlighter>(state, *region, SyntaxHighlighter::CSS_TOKEN_START_VALUE);
        break;
    case RustFfiHtmlHighlightKind::Comment:
        highlight({ palette.syntax_comment(), {} }, AugmentedTokenKind::Comment);
        break;
    case RustFfiHtmlHighlightKind::OpenTag:
        highlight({ palette.syntax_keyword(), {}, true }, AugmentedTokenKind::OpenTag);
        break;
    case RustFfiHtmlHighlightKind::CloseTag:
        highlight({ palette.syntax_keyword(), {}, true }, AugmentedTokenKind::CloseTag);
        break;
    case RustFfiHtmlHighlightKind::AttributeName:
        highlight({ palette.syntax_identifier(), {} }, AugmentedTokenKind::AttributeName);
        break;
    case RustFfiHtmlHighlightKind::AttributeValue:
        highlight({ palette.syntax_string(), {} }, AugmentedTokenKind::AttributeValue);
        break;
    case RustFfiHtmlHighlightKind::Doctype:
        highlight({ palette.syntax_preprocessor_statement(), {} }, AugmentedTokenKind::Doctype);
        break;
    }
}

void SyntaxHighlighter::rehighlight(Palette const& palette)
{
    dbgln_if(SYNTAX_HIGHLIGHTING_DEBUG, "(HTML::SyntaxHighlighter) starting rehighlight");
    auto text = Utf16String::from_utf8_without_validation(m_client->get_text());

    Vector<Syntax::TextDocumentSpan> spans;
    MarkupHighlightState state {
        .palette = palette,
        .spans = spans,
    };
    rust_html_highlight_markup(utf16_view_to_ffi(text), &state, append_markup_region);

    if constexpr (SYNTAX_HIGHLIGHTING_DEBUG) {
        dbgln("(HTML::SyntaxHighlighter) list of all spans:");
        for (auto& span : spans)
            dbgln("{}, {} - {}", span.range, span.attributes.color, span.data);
        dbgln("(HTML::SyntaxHighlighter) end of list");
    }

    m_client->do_set_spans(move(spans));
}

}
