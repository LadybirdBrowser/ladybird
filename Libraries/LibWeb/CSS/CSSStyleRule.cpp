/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2026, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/CSSStyleRule.h>
#include <LibWeb/CSS/Serialize.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/CSS/StyleSheetState.h>

namespace Web::CSS {

SelectorList CSSStyleRule::selectors() const
{
    return selector_list_from_rust(static_cast<SelectorFFI::RustParsedSelectorList const*>(Parser::ValueParserFFI::rust_rule_selectors(native_rule().handle())));
}

SelectorList CSSStyleRule::absolutized_selectors() const
{
    return matching_selectors_for_rule(native_rule());
}

RustDeclarationBlock CSSStyleRule::declaration() const
{
    return RustDeclarationBlock { Parser::ValueParserFFI::rust_rule_declarations(native_rule().handle()) };
}

// https://drafts.csswg.org/cssom-1/#dom-cssstylerule-selectortext
Utf16String CSSStyleRule::selector_text() const
{
    // The selectorText attribute, on getting, must return the result of serializing the associated group of selectors.
    return serialize_a_group_of_selectors(selectors(), parent_style_sheet());
}

}
