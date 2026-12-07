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
#include <LibWeb/HTML/Parser/HTMLTokenizer.h>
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

void SyntaxHighlighter::rehighlight(Palette const& palette)
{
    dbgln_if(SYNTAX_HIGHLIGHTING_DEBUG, "(HTML::SyntaxHighlighter) starting rehighlight");
    auto text = m_client->get_text();

    Vector<Syntax::TextDocumentSpan> spans;
    auto highlight = [&](auto start_line, auto start_column, auto end_line, auto end_column, Gfx::TextAttributes attributes, AugmentedTokenKind kind) {
        if (start_line > end_line || (start_line == end_line && start_column >= end_column)) {
            dbgln_if(SYNTAX_HIGHLIGHTING_DEBUG, "(HTML::SyntaxHighlighter) discarding ({}-{}) to ({}-{}) because it has zero or negative length", start_line, start_column, end_line, end_column);
            return;
        }
        dbgln_if(SYNTAX_HIGHLIGHTING_DEBUG, "(HTML::SyntaxHighlighter) highlighting ({}-{}) to ({}-{}) with color {}", start_line, start_column, end_line, end_column, attributes.color);
        spans.empend(
            Syntax::TextRange {
                { start_line, start_column },
                { end_line, end_column },
            },
            move(attributes),
            static_cast<u64>(kind),
            false);
    };

    HTMLTokenizer tokenizer { Utf16String::from_utf8_without_validation(text) };
    [[maybe_unused]] enum class State {
        HTML,
        Javascript,
        CSS,
    } state { State::HTML };
    StringBuilder substring_builder;
    Syntax::TextPosition substring_start_position;

    for (;;) {
        auto token = tokenizer.next_token();
        if (!token.has_value() || token.value().is_end_of_file())
            break;
        dbgln_if(SYNTAX_HIGHLIGHTING_DEBUG, "(HTML::SyntaxHighlighter) got token of type {}", token->to_string());

        if (token->is_start_tag()) {
            if (token->tag_name() == u"script"sv) {
                tokenizer.switch_to(HTMLTokenizer::State::ScriptData);
                state = State::Javascript;
                // The end position points to the '>' character, but we need the position after it
                substring_start_position = { token->end_position().line, token->end_position().column + 1 };
            } else if (token->tag_name() == u"style"sv) {
                tokenizer.switch_to(HTMLTokenizer::State::RAWTEXT);
                state = State::CSS;
                // The end position points to the '>' character, but we need the position after it
                substring_start_position = { token->end_position().line, token->end_position().column + 1 };
            } else if (token->tag_name().is_one_of(u"textarea"sv, u"title"sv)) {
                // NB: Like the tree builder, treat the contents of these elements as text, not markup.
                tokenizer.switch_to(HTMLTokenizer::State::RCDATA);
            } else if (token->tag_name().is_one_of(u"iframe"sv, u"noembed"sv, u"noframes"sv, u"xmp"sv)) {
                tokenizer.switch_to(HTMLTokenizer::State::RAWTEXT);
            } else if (token->tag_name() == u"plaintext"sv) {
                tokenizer.switch_to(HTMLTokenizer::State::PLAINTEXT);
            }
        } else if (token->is_end_tag()) {
            if (token->tag_name().is_one_of(u"script"sv, u"style"sv)) {
                if (state == State::Javascript) {
                    VERIFY(static_cast<u64>(AugmentedTokenKind::__Count) < JS_TOKEN_START_VALUE);
                    Syntax::ProxyHighlighterClient proxy_client {
                        substring_start_position,
                        JS_TOKEN_START_VALUE,
                        substring_builder.string_view()
                    };
                    {
                        JavaScriptSyntaxHighlighter highlighter;
                        highlighter.attach(proxy_client);
                        highlighter.rehighlight(palette);
                        highlighter.detach();
                    }

                    spans.extend(proxy_client.corrected_spans());
                    substring_builder.clear();
                } else if (state == State::CSS) {
                    VERIFY(static_cast<u64>(AugmentedTokenKind::__Count) + static_cast<u64>(JavaScriptTokenCategory::__Count) < CSS_TOKEN_START_VALUE);
                    Syntax::ProxyHighlighterClient proxy_client {
                        substring_start_position,
                        CSS_TOKEN_START_VALUE,
                        substring_builder.string_view()
                    };
                    {
                        CSS::SyntaxHighlighter highlighter;
                        highlighter.attach(proxy_client);
                        highlighter.rehighlight(palette);
                        highlighter.detach();
                    }

                    spans.extend(proxy_client.corrected_spans());
                    substring_builder.clear();
                }
                state = State::HTML;
            }
        } else if (state != State::HTML) {
            VERIFY(token->is_character());
            substring_builder.append_code_point(token->code_point());
            continue;
        }

        if (token->is_comment()) {
            highlight(
                token->start_position().line,
                token->start_position().column,
                token->end_position().line,
                token->end_position().column,
                { palette.syntax_comment(), {} },
                AugmentedTokenKind::Comment);
        } else if (token->is_start_tag() || token->is_end_tag()) {
            highlight(
                token->start_position().line,
                token->start_position().column,
                token->start_position().line,
                token->start_position().column + token->tag_name().length_in_code_units(),
                { palette.syntax_keyword(), {}, true },
                token->is_start_tag() ? AugmentedTokenKind::OpenTag : AugmentedTokenKind::CloseTag);

            token->for_each_attribute([&](auto& attribute) {
                highlight(
                    attribute.name_start_position.line,
                    attribute.name_start_position.column,
                    attribute.name_end_position.line,
                    attribute.name_end_position.column,
                    { palette.syntax_identifier(), {} },
                    AugmentedTokenKind::AttributeName);
                highlight(
                    attribute.value_start_position.line,
                    attribute.value_start_position.column,
                    attribute.value_end_position.line,
                    attribute.value_end_position.column,
                    { palette.syntax_string(), {} },
                    AugmentedTokenKind::AttributeValue);
                return IterationDecision::Continue;
            });
        } else if (token->is_doctype()) {
            highlight(
                token->start_position().line,
                token->start_position().column,
                token->start_position().line,
                token->start_position().column,
                { palette.syntax_preprocessor_statement(), {} },
                AugmentedTokenKind::Doctype);
        }
    }

    if constexpr (SYNTAX_HIGHLIGHTING_DEBUG) {
        dbgln("(HTML::SyntaxHighlighter) list of all spans:");
        for (auto& span : spans)
            dbgln("{}, {} - {}", span.range, span.attributes.color, span.data);
        dbgln("(HTML::SyntaxHighlighter) end of list");
    }

    m_client->do_set_spans(move(spans));
}

}
