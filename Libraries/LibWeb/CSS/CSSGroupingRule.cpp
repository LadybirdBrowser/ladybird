/*
 * Copyright (c) 2021-2024, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/CSSGroupingRule.h>
#include <LibWeb/CSS/CSSRuleList.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/CSS/StyleSheetState.h>

namespace Web::CSS {

using Parser::ValueParserFFI::NativeRule;

// NB: Implemented in Libraries/LibWeb/Bindings/Rust/src/css/exports.rs.
extern "C" void* web_css_rule_child_rules(void* rule);

// NB: What the implementation of CSSGroupingRule in Rust asks of the C++ code of LibWeb.
extern "C" {
void web_css_grouping_rule_inserted(void* rule, NativeRule const* inserted);
void web_css_grouping_rule_removed(void* rule, NativeRule const* removed);
}

CSSRuleList& CSSGroupingRule::css_rules() const
{
    return *static_cast<CSSRuleList*>(web_css_rule_child_rules(const_cast<CSSGroupingRule*>(this)));
}

static CSSRule& rule_from_cell(void* cell)
{
    return *static_cast<CSSRule*>(cell);
}

void web_css_grouping_rule_inserted(void* cell, NativeRule const* inserted)
{
    auto& rule = rule_from_cell(cell);
    auto* sheet = rule.parent_style_sheet();
    if (!sheet)
        return;
    if (auto* function = Parser::ValueParserFFI::rust_rule_containing_function(rule.native_rule().handle()))
        record_style_rule_declarations_changed(RustRule { function }, *sheet);
    else
        record_style_rule_inserted(RustRule { inserted }, *sheet);
    sheet->invalidate_owners();
    sheet->synchronize_fonts_after_rule_change();
}

void web_css_grouping_rule_removed(void* cell, NativeRule const* removed)
{
    auto& rule = rule_from_cell(cell);
    auto* sheet = rule.parent_style_sheet();
    if (!sheet)
        return;
    if (auto* function = Parser::ValueParserFFI::rust_rule_containing_function(rule.native_rule().handle()))
        record_style_rule_declarations_changed(RustRule { function }, *sheet);
    else
        record_style_rule_removed(*sheet, RustRule { removed });
    sheet->invalidate_owners();
    sheet->synchronize_fonts_after_rule_change();
}

}
