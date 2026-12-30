/*
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/RefPtr.h>
#include <LibTest/TestCase.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/Parser/RustSyntaxParsing.h>
#include <LibWeb/CSS/RustRule.h>
#include <LibWeb/CSS/StyleEngineBridge.h>
#include <LibWeb/CSS/StyleSheetImport.h>
#include <LibWeb/Layout/RenderDocument.h>
#include <LibWeb/ValueParserRustFFI.h>

namespace Web::CSS::Parser {

TEST_CASE(native_import_resource_owner_retains_rules_without_cssom)
{
    ValueParserFFI::ParseContext context {};
    auto* parse = ValueParserFFI::rust_parse_css_stylesheet_syntax(ffi_utf16_view(u"@import url('sheet.css') layer(外) screen;"sv), &context);
    RefPtr<StyleSheetImport> import;
    {
        RustRuleList roots { ValueParserFFI::rust_css_syntax_native_rules(parse) };
        ValueParserFFI::rust_css_syntax_parse_free(parse);
        roots.for_each_rule([&](RustRuleView const& rule) {
            import = StyleSheetImport::create(rule, nullptr);
            return true;
        });
    }

    EXPECT_EQ(import->href(), "sheet.css"sv);
    EXPECT(!import->loaded_style_sheet());
    EXPECT(!import->parent_style_sheet());
    EXPECT_EQ(import->loading_state(), StyleSheetState::LoadingState::Unloaded);
}

}
