/*
 * Copyright (c) 2021-2024, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/CSSGroupingRule.h>
#include <LibWeb/CSS/CSSRuleList.h>

namespace Web::CSS {

// NB: Implemented in Libraries/LibWeb/Bindings/Rust/src/css/exports.rs.
extern "C" void* web_css_rule_child_rules(void* rule);

CSSRuleList& CSSGroupingRule::css_rules() const
{
    return *static_cast<CSSRuleList*>(web_css_rule_child_rules(const_cast<CSSGroupingRule*>(this)));
}

}
