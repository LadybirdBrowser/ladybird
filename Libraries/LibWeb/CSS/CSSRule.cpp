/*
 * Copyright (c) 2021, the SerenityOS developers.
 * Copyright (c) 2022-2025, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/CSS/CSSRule.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/Selector.h>
#include <LibWeb/CSS/Serialize.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/CSS/StyleScope.h>
#include <LibWeb/CSS/StyleSheetImport.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/StyleEngineRustFFI.h>

namespace Web::CSS {

using Parser::ValueParserFFI::NativeRule;
using Parser::ValueParserFFI::NativeRuleList;

// NB: Implemented in Libraries/LibWeb/Bindings/Rust/src/css/exports.rs.
extern "C" {
NativeRule const* web_css_rule_native(void* rule);
void* web_css_rule_parent_rule(void* rule);
void const* web_css_rule_parent_style_sheet(void* rule);
FlatPtr web_css_rule_serialized(void* rule);
}

CSSRule::Type CSSRule::type() const
{
    return Parser::ValueParserFFI::rust_rule_type(native_handle());
}

NativeRule const* CSSRule::native_handle() const
{
    return web_css_rule_native(const_cast<CSSRule*>(this));
}

CSSRule* CSSRule::parent_rule() const
{
    return static_cast<CSSRule*>(web_css_rule_parent_rule(const_cast<CSSRule*>(this)));
}

StyleSheetState* CSSRule::parent_style_sheet() const
{
    return static_cast<StyleSheetState*>(const_cast<void*>(web_css_rule_parent_style_sheet(const_cast<CSSRule*>(this))));
}

// NB: Read from the native rule when asked, as only DevTools asks.
Optional<SourcePosition> CSSRule::source_location() const
{
    auto payload = native_rule().payload();
    if (!payload.has_source_position)
        return {};
    VERIFY(payload.start_line <= NumericLimits<u32>::max());
    VERIFY(payload.start_column <= NumericLimits<u32>::max());
    return SourcePosition { static_cast<u32>(payload.start_line), static_cast<u32>(payload.start_column) };
}

Utf16String CSSRule::serialized() const
{
    return Utf16String::adopt_raw(web_css_rule_serialized(const_cast<CSSRule*>(this)));
}

}
