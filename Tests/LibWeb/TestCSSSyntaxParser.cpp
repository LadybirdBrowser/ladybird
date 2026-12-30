/*
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/RefPtr.h>
#include <LibTest/TestCase.h>
#include <LibWeb/CSS/RustRule.h>
#include <LibWeb/CSS/StyleEngineBridge.h>
#include <LibWeb/CSS/StyleSheetImport.h>
#include <LibWeb/Layout/RenderDocument.h>
#include <LibWeb/ValueParserRustFFI.h>

namespace Web::CSS::Parser {

TEST_CASE(native_import_resource_owner_retains_rules_without_cssom)
{
    RefPtr<StyleSheetImport> import;
    {
        RustRuleList roots { StyleEngineFFI::rust_css_parse_style_sheet(nullptr, ffi_utf16_view(u"@import url('sheet.css') layer(外) screen;"sv), false) };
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
