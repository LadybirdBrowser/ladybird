/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleScope.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/HTML/HTMLDocument.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Platform/FontPlugin.h>

static GC::Ref<Web::DOM::Document> create_document()
{
    static Web::Platform::FontPlugin font_plugin { false };
    static bool font_plugin_installed = false;
    if (!font_plugin_installed) {
        Web::Platform::FontPlugin::install(font_plugin);
        font_plugin_installed = true;
    }
    auto* window = &Web::Bindings::create_a_window_for_testing();
    auto document = Web::HTML::HTMLDocument::create(window->relevant_settings_object().page(), *window);
    document->set_document_type(Web::DOM::Document::Type::HTML);
    document->set_window(*window);
    window->set_associated_document(document);
    auto root = MUST(Web::DOM::create_element(*document, "html"_utf16_fly_string, Web::Namespace::HTML));
    MUST(document->append_child(root));
    return document;
}

static GC::Ref<Web::DOM::Element> append_style(Web::DOM::Document& document, Utf16String text, Web::DOM::Node* parent = nullptr)
{
    auto style = MUST(Web::DOM::create_element(document, "style"_utf16_fly_string, Web::Namespace::HTML));
    MUST(style->set_text_content(move(text)));
    MUST((parent ? parent : document.document_element())->append_child(style));
    return style;
}

// How many shared compiled sheets a document keeps after no tree scope holds them.
static constexpr size_t max_detached_shared_compiled_style_sheets = 8;

// Detaches enough other sheets that every sheet detached before them is released.
static void push_out_detached_sheets(Web::DOM::Document& document)
{
    for (size_t index = 0; index < max_detached_shared_compiled_style_sheets; ++index)
        append_style(document, Utf16String::formatted("/* filler {} */", index))->remove();
}

static Vector<NonnullRefPtr<Web::CSS::StyleSheetState>> sheets_of(Web::CSS::StyleScope const& scope)
{
    Vector<NonnullRefPtr<Web::CSS::StyleSheetState>> sheets;
    scope.for_each_css_style_sheet([&](auto& sheet) { sheets.append(sheet); });
    return sheets;
}

static Web::CSS::StyleSheetState& last_sheet(Web::CSS::StyleScope const& scope)
{
    return *sheets_of(scope).last();
}

// The sheet number a style element with the text takes, attached and removed again.
static Web::CSS::SheetID sheet_id_of_text(Web::DOM::Document& document, Utf16String text)
{
    auto style = append_style(document, move(text));
    auto sheet_id = last_sheet(document.style_scope()).style_engine_sheet_id();
    style->remove();
    return sheet_id;
}

TEST_CASE(unique_style_text_is_retained_only_up_to_the_detached_sheet_limit)
{
    auto document = create_document();
    Vector<Web::CSS::SheetID> sheet_ids;
    for (size_t index = 0; index < 128; ++index)
        sheet_ids.append(sheet_id_of_text(document, Utf16String::formatted("/* {} */", index)));
    // The most recently detached sheets are kept, so their text attaches them again.
    for (size_t index = 128 - max_detached_shared_compiled_style_sheets; index < 128; ++index)
        EXPECT_EQ(sheet_id_of_text(document, Utf16String::formatted("/* {} */", index)), sheet_ids[index]);
    // An older one was released, so its text compiles anew.
    EXPECT_NE(sheet_id_of_text(document, "/* 0 */"_utf16), sheet_ids[0]);
}

TEST_CASE(shared_sheet_contents_are_released_after_the_last_detachment)
{
    auto document = create_document();
    auto second = append_style(document, "div { color: red; }"_utf16);
    auto sheet_id = last_sheet(document->style_scope()).style_engine_sheet_id();
    auto host = MUST(Web::DOM::create_element(*document, "div"_utf16_fly_string, Web::Namespace::HTML));
    MUST(document->document_element()->append_child(host));
    auto shadow = MUST(host->attach_shadow({ .mode = Web::Bindings::ShadowRootMode::Open }));
    auto third = append_style(document, "div { color: red; }"_utf16, shadow.ptr());
    EXPECT(last_sheet(shadow->style_scope()).shares_compiled_style_sheet());
    EXPECT_EQ(last_sheet(shadow->style_scope()).style_engine_sheet_id(), sheet_id);
    second->remove();
    third->remove();
    // The detached sheet is kept, so the same text arriving again attaches it instead of compiling it anew.
    auto replacement = append_style(document, "div { color: red; }"_utf16);
    EXPECT_EQ(last_sheet(document->style_scope()).style_engine_sheet_id(), sheet_id);
    replacement->remove();
    push_out_detached_sheets(document);
    EXPECT_NE(sheet_id_of_text(document, "div { color: red; }"_utf16), sheet_id);
}

TEST_CASE(shared_sheet_contents_are_released_after_copy_on_write)
{
    auto document = create_document();
    auto second = append_style(document, "div { color: blue; }"_utf16);
    auto& sheet = last_sheet(document->style_scope());
    auto sheet_id = sheet.style_engine_sheet_id();
    MUST(sheet.insert_rule("span { color: red; }"_utf16, 0));
    // The edited sheet no longer shares, and the shared sheet of the original text is kept like any detached one.
    EXPECT(!sheet.shares_compiled_style_sheet());
    EXPECT_NE(sheet.style_engine_sheet_id(), sheet_id);
    EXPECT_EQ(sheet_id_of_text(document, "div { color: blue; }"_utf16), sheet_id);
    second->remove();
    push_out_detached_sheets(document);
    EXPECT_NE(sheet_id_of_text(document, "div { color: blue; }"_utf16), sheet_id);
}

TEST_CASE(first_instance_uses_shared_compiled_contents)
{
    auto document = create_document();
    auto first = append_style(document, "div { color: green; }"_utf16);
    auto& first_sheet = *sheets_of(document->style_scope()).first();
    EXPECT(first_sheet.shares_compiled_style_sheet());
    auto sheet_id = first_sheet.style_engine_sheet_id();

    auto host = MUST(Web::DOM::create_element(*document, "div"_utf16_fly_string, Web::Namespace::HTML));
    MUST(document->document_element()->append_child(host));
    auto shadow = MUST(host->attach_shadow({ .mode = Web::Bindings::ShadowRootMode::Open }));
    auto second = append_style(document, "div { color: green; }"_utf16, shadow.ptr());
    auto& second_sheet = *sheets_of(shadow->style_scope()).first();
    EXPECT(second_sheet.shares_compiled_style_sheet());
    EXPECT_EQ(second_sheet.style_engine_sheet_id(), sheet_id);
    first->remove();
    EXPECT(second_sheet.shares_compiled_style_sheet());
    EXPECT_EQ(second_sheet.style_engine_sheet_id(), sheet_id);
    second->remove();
    push_out_detached_sheets(document);
    EXPECT_NE(sheet_id_of_text(document, "div { color: green; }"_utf16), sheet_id);
}

TEST_CASE(occurrences_share_across_media_and_disabled_changes)
{
    auto document = create_document();
    auto first = append_style(document, "div { color: purple; }"_utf16);
    auto second = append_style(document, "div { color: purple; }"_utf16);
    auto& first_sheet = *sheets_of(document->style_scope())[0];
    auto& second_sheet = *sheets_of(document->style_scope())[1];
    EXPECT(first_sheet.shares_compiled_style_sheet());
    EXPECT(second_sheet.shares_compiled_style_sheet());
    auto sheet_id = first_sheet.style_engine_sheet_id();
    EXPECT_EQ(second_sheet.style_engine_sheet_id(), sheet_id);
    first_sheet.set_disabled(true);
    second_sheet.set_media("print"_utf16);
    EXPECT(first_sheet.shares_compiled_style_sheet());
    EXPECT(second_sheet.shares_compiled_style_sheet());
    EXPECT_EQ(first_sheet.style_engine_sheet_id(), sheet_id);
    EXPECT_EQ(second_sheet.style_engine_sheet_id(), sheet_id);
    first_sheet.set_disabled(false);
    second_sheet.set_media("screen"_utf16);
    EXPECT_EQ(first_sheet.style_engine_sheet_id(), sheet_id);
    EXPECT_EQ(second_sheet.style_engine_sheet_id(), sheet_id);
    MUST(first_sheet.insert_rule("span { color: red; }"_utf16, 0));
    EXPECT(!first_sheet.shares_compiled_style_sheet());
    EXPECT(second_sheet.shares_compiled_style_sheet());
    EXPECT_EQ(second_sheet.style_engine_sheet_id(), sheet_id);
    first->remove();
    second->remove();
    push_out_detached_sheets(document);
    EXPECT_NE(sheet_id_of_text(document, "div { color: purple; }"_utf16), sheet_id);
}

TEST_CASE(anonymous_layers_keep_distinct_identities_in_the_same_scope)
{
    auto document = create_document();
    (void)append_style(document, "@layer { div { color: green; } }"_utf16);
    (void)append_style(document, "@layer { div { color: green; } }"_utf16);
    auto& first_sheet = *sheets_of(document->style_scope())[0];
    auto& second_sheet = *sheets_of(document->style_scope())[1];
    EXPECT(first_sheet.shares_compiled_style_sheet());
    EXPECT(!second_sheet.shares_compiled_style_sheet());
    EXPECT_NE(first_sheet.style_engine_sheet_id(), second_sheet.style_engine_sheet_id());
}
