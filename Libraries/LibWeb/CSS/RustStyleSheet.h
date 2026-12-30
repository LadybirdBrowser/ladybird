/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/CSS/RustMediaList.h>
#include <LibWeb/CSS/RustRule.h>

namespace Web::DOM::RustFFI {

struct SheetEngineState;

}

namespace Web::CSS {

class RustStyleSheet {
    AK_MAKE_NONCOPYABLE(RustStyleSheet);
    AK_MAKE_NONMOVABLE(RustStyleSheet);

public:
    // Adopts an owned reference to the sheet, whose state is `companion`.
    RustStyleSheet(Parser::ValueParserFFI::NativeStyleSheet const* sheet, void const* companion)
        : m_sheet(sheet)
        , m_rules(Parser::ValueParserFFI::rust_style_sheet_rules(m_sheet), RustRuleList::Ownership::Borrow)
        , m_media(Parser::ValueParserFFI::rust_style_sheet_media(m_sheet), RustMediaList::Ownership::Borrow)
    {
        Parser::ValueParserFFI::rust_style_sheet_set_companion(m_sheet, companion);
    }
    ~RustStyleSheet() { Parser::ValueParserFFI::rust_style_sheet_release(m_sheet); }

    RustRuleList const& rules() const { return m_rules; }
    u64 identity() const { return Parser::ValueParserFFI::rust_style_sheet_identity(m_sheet); }
    RustRuleList& rules() { return m_rules; }
    RustMediaList const& media() const { return m_media; }
    void set_import(u64 rule_identity, Parser::ValueParserFFI::NativeStyleSheet const* imported) const
    {
        Parser::ValueParserFFI::rust_style_sheet_set_import(m_sheet, rule_identity, imported);
    }
    Parser::ValueParserFFI::NativeStyleSheet const* handle() const { return m_sheet; }
    // NB: The engine state starts the native sheet.
    DOM::RustFFI::SheetEngineState& engine() const { return *reinterpret_cast<DOM::RustFFI::SheetEngineState*>(const_cast<Parser::ValueParserFFI::NativeStyleSheet*>(m_sheet)); }

private:
    // These are non-owning views into the Rust sheet. NativeStyleSheet owns the lists.
    Parser::ValueParserFFI::NativeStyleSheet const* m_sheet;
    RustRuleList m_rules;
    RustMediaList m_media;
};

}
