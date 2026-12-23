/*
 * Copyright (c) 2021-2026, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/TypeCasts.h>
#include <LibWeb/CSS/CSSGroupingRule.h>
#include <LibWeb/CSS/CSSRule.h>
#include <LibWeb/CSS/CSSRuleList.h>

namespace Web::CSS {

using Parser::ValueParserFFI::NativeRuleList;

// NB: Implemented in Libraries/LibWeb/Bindings/Rust/src/css/exports.rs.
extern "C" {
NativeRuleList const* web_css_rule_list_native_rules(void* list);
size_t web_css_rule_list_length(void* list);
void* web_css_rule_list_item(void* list, size_t index);
}

CSSRule* CSSRuleList::item(size_t index) const
{
    if (index >= length())
        return nullptr;
    return static_cast<CSSRule*>(web_css_rule_list_item(const_cast<CSSRuleList*>(this), index));
}

size_t CSSRuleList::length() const
{
    return web_css_rule_list_length(const_cast<CSSRuleList*>(this));
}

RustRuleList CSSRuleList::native_rules() const
{
    return RustRuleList { Parser::ValueParserFFI::rust_rule_list_retain(web_css_rule_list_native_rules(const_cast<CSSRuleList*>(this))) };
}

CSSRule* CSSRuleList::rule_for_identity(u64 identity) const
{
    auto path = native_rules().path_to_rule(identity);
    auto const* list = this;
    CSSRule* rule = nullptr;
    for (size_t depth = 0; depth < path.size(); ++depth) {
        rule = list->item(path[depth]);
        VERIFY(rule);
        if (depth + 1 < path.size())
            list = &as<CSSGroupingRule>(*rule).css_rules();
    }
    return rule;
}

// https://drafts.csswg.org/cssom/#insert-a-css-rule
WebIDL::ExceptionOr<unsigned> CSSRuleList::insert_a_css_rule(RustRuleList& rules, RustRule const& rule, u32 index, Nested nested)
{
    using Result = Parser::ValueParserFFI::RuleInsertionResult;
    switch (Parser::ValueParserFFI::rust_rule_list_insert_css_rule(rules.handle(), index, rule.handle(), nested == Nested::Yes)) {
    case Result::Success:
        return index;
    case Result::IndexSizeError:
        return WebIDL::IndexSizeError::create("CSS rule index out of bounds."_utf16);
    case Result::HierarchyRequestError:
        return WebIDL::HierarchyRequestError::create("Cannot insert rule at specified index."_utf16);
    case Result::InvalidStateError:
        return WebIDL::InvalidStateError::create("Cannot insert @namespace rule into a stylesheet with non-namespace/import rules"_utf16);
    }
    VERIFY_NOT_REACHED();
}

}
