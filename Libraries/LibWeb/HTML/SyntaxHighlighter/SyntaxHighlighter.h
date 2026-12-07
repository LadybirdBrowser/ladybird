/*
 * Copyright (c) 2021, Ali Mohammad Pur <mpfard@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibSyntax/Highlighter.h>
#include <LibWeb/Export.h>

namespace Web::HTML {

enum class AugmentedTokenKind : u32 {
    AttributeName,
    AttributeValue,
    OpenTag,
    CloseTag,
    Comment,
    Doctype,
    __Count,
};

// The category of a token of JavaScript, which the spans of JavaScriptSyntaxHighlighter hold as their data. Mirrors
// JavaScriptTokenCategory of Libraries/LibWeb/Bindings/Rust/src/html/javascript_tokens.rs.
enum class JavaScriptTokenCategory : u8 {
    Invalid,
    Trivia,
    Number,
    String,
    Punctuation,
    Operator,
    Keyword,
    ControlKeyword,
    Identifier,
    __Count,
};

// The highlighter of JavaScript, whose tokens come from the lexer of LibJS through the Rust bindings.
class WEB_API JavaScriptSyntaxHighlighter : public Syntax::Highlighter {
public:
    JavaScriptSyntaxHighlighter() = default;
    virtual ~JavaScriptSyntaxHighlighter() override = default;

    virtual Syntax::Language language() const override { return Syntax::Language::JavaScript; }
    virtual void rehighlight(Palette const&) override;
};

class WEB_API SyntaxHighlighter : public Syntax::Highlighter {
public:
    SyntaxHighlighter() = default;
    virtual ~SyntaxHighlighter() override = default;

    virtual Syntax::Language language() const override { return Syntax::Language::HTML; }
    virtual void rehighlight(Palette const&) override;

    static constexpr u64 JS_TOKEN_START_VALUE = 1000;
    static constexpr u64 CSS_TOKEN_START_VALUE = 2000;
};

}
