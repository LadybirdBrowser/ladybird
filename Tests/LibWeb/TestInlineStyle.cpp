/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "TestPageClient.h"
#include <LibFetch/Loader/ContentBlocker.h>
#include <LibGfx/Font/FontDatabase.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/CSS/CSSStyleProperties.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/CSS/StyleValues/LengthStyleValue.h>
#include <LibWeb/CSS/StyleValues/StyleValue.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/HTML/AttributeNames.h>
#include <LibWeb/HTML/HTMLDocument.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Page/Page.h>

static GC::Ref<Web::DOM::Document> create_document()
{
    install_font_plugin();
    (void)Web::Bindings::create_a_window_for_testing();
    auto client = GC::Heap::the().allocate<TestPageClient>();
    auto page = Web::Page::create(client);
    client->m_page = page.ptr();
    auto traversable = Web::HTML::LocalTraversableNavigable::create_a_new_top_level_traversable(page, nullptr, {});
    page->set_top_level_traversable(traversable);
    auto document = GC::Ref { *traversable->active_document() };
    if (!document->body())
        document->populate_with_html_head_and_body();
    return document;
}

TEST_CASE(replacing_custom_property_only_inline_blocks_updates_dependent_style)
{
    auto document = create_document();
    auto parent = MUST(Web::DOM::create_element(*document, "div"_utf16_fly_string, Web::Namespace::HTML));
    auto child = MUST(Web::DOM::create_element(*document, "div"_utf16_fly_string, Web::Namespace::HTML));
    MUST(document->body()->append_child(parent));
    MUST(parent->append_child(child));
    child->style()->set_property(Web::CSS::PropertyID::Color, "var(--paint, black)"_utf16);
    document->update_style();

    auto replace_block = [&](Utf16View declarations, Utf16View expected_color) {
        auto block = Web::CSS::CSSStyleProperties::create(*parent);
        block->set_declarations_from_text(declarations);
        parent->set_inline_style(block);
        document->update_style();
        auto color = child->computed_style()->computed_style_value(Web::CSS::PropertyID::Color);
        EXPECT_EQ(color->to_utf16_string(Web::CSS::SerializationMode::ResolvedValue), expected_color);
    };
    replace_block("--paint: red"_utf16, "rgb(255, 0, 0)"_utf16);
    replace_block("--paint: blue"_utf16, "rgb(0, 0, 255)"_utf16);
    replace_block(""_utf16, "rgb(0, 0, 0)"_utf16);
}

TEST_CASE(views_of_a_declaration_block_keep_the_wrappers_of_unchanged_values)
{
    using namespace Web::CSS;
    StyleProperty margin { Important::No, PropertyID::MarginLeft, LengthStyleValue::create(Length::make_px(2.5)) };
    StyleProperty width { Important::No, PropertyID::Width, LengthStyleValue::create(Length::make_px(3.5)) };
    StyleProperty height { Important::No, PropertyID::Height, LengthStyleValue::create(Length::make_px(4.5)) };

    RustDeclarationBlock block { { margin, width }, {} };
    auto const view = block.retain();
    EXPECT_EQ(view.properties().size(), 2u);
    auto margin_value = view.properties()[0].value;

    block.replace(RustDeclarationBlock { { margin, width, height }, {} });
    EXPECT_EQ(view.properties().size(), 3u);
    EXPECT_EQ(view.properties()[0].value.ptr(), margin_value.ptr());
    block.replace(RustDeclarationBlock { { margin, height }, {} });
    EXPECT_EQ(view.properties().size(), 2u);
    EXPECT_EQ(view.properties()[0].value.ptr(), margin_value.ptr());
}

TEST_CASE(content_blocking_policy_isolated_between_pages)
{
    install_font_plugin();
    (void)Web::Bindings::create_a_window_for_testing();
    auto make_page = [&] {
        auto client = GC::Heap::the().allocate<TestPageClient>();
        auto page = Web::Page::create(client);
        client->m_page = page.ptr();
        auto traversable = Web::HTML::LocalTraversableNavigable::create_a_new_top_level_traversable(page, nullptr, {});
        page->set_top_level_traversable(traversable);
        auto& document = *traversable->active_document();
        if (!document.body())
            document.populate_with_html_head_and_body();
        auto element = MUST(Web::DOM::create_element(document, "div"_utf16_fly_string, Web::Namespace::HTML));
        element->set_attribute_value(Web::HTML::AttributeNames::class_, "advertisement"_utf16);
        MUST(document.body()->append_child(element));
        return page;
    };
    auto first_page = make_page();
    auto second_page = make_page();
    auto& blocker = Web::ContentBlocker::the();
    Vector<String> rules { "##.advertisement"_string, "||ads.example.com^"_string };
    MUST(blocker.set_patterns(rules));
    auto& first_document = *static_cast<Web::HTML::LocalNavigable&>(*first_page->top_level_traversable()).active_document();
    auto& second_document = *static_cast<Web::HTML::LocalNavigable&>(*second_page->top_level_traversable()).active_document();
    EXPECT(!first_document.content_blocker_style_sheet().is_empty());
    EXPECT(!second_document.content_blocker_style_sheet().is_empty());
    first_page->set_content_blocking_policy(false, {});
    EXPECT(!first_document.content_blocking_enabled());
    EXPECT(second_document.content_blocking_enabled());
    EXPECT(first_document.content_blocker_style_sheet().is_empty());
    EXPECT(!second_document.content_blocker_style_sheet().is_empty());
    EXPECT(blocker.has_rules());
    first_page->set_content_blocking_policy(true, {});
    EXPECT(!first_document.content_blocker_style_sheet().is_empty());
    EXPECT(!second_document.content_blocker_style_sheet().is_empty());
    auto site = URL::Parser::basic_parse("https://example.com:8443/"sv).value();
    first_document.relevant_settings_object().top_level_creation_url = site;
    second_document.relevant_settings_object().top_level_creation_url = site;
    first_page->set_content_blocking_policy(true, { { "EXAMPLE.COM."_string } });
    EXPECT(!first_page->content_blocking_enabled_for_url(site));
    EXPECT(second_page->content_blocking_enabled_for_url(site));
    EXPECT(first_document.content_blocker_style_sheet().is_empty());
    EXPECT(!second_document.content_blocker_style_sheet().is_empty());
    EXPECT(first_page->content_blocking_enabled_for_url(URL::Parser::basic_parse("https://shop.example.com/"sv).value()));
    first_page->set_content_blocking_policy(true, {});
    EXPECT(!first_document.content_blocker_style_sheet().is_empty());
    MUST(blocker.set_patterns({}));
}

#ifdef AK_OS_MACOS
TEST_CASE(generic_font_families_follow_the_content_language)
{
    auto document = create_document();
    auto parent = GC::Ref { *document->body() };
    auto child = MUST(Web::DOM::create_element(*document, "span"_utf16_fly_string, Web::Namespace::HTML));
    auto grandchild = MUST(Web::DOM::create_element(*document, "span"_utf16_fly_string, Web::Namespace::HTML));
    MUST(parent->append_child(child));
    MUST(child->append_child(grandchild));
    auto check = [&](Utf16View language, Utf16FlyString const& expected) {
        child->set_attribute_value(Web::HTML::AttributeNames::lang, language);
        document->update_style();
        bool installed = Gfx::FontDatabase::has_typeface_with_family_name(expected);
        auto const& actual = grandchild->computed_style()->font_list().first_available_font().family();
        EXPECT_EQ(actual, installed ? expected : parent->computed_style()->font_list().first_available_font().family());
    };

    parent->style()->set_property(Web::CSS::PropertyID::FontFamily, "sans-serif, 'Songti SC'"_utf16);
    check("zh"_utf16, "PingFang SC"_utf16_fly_string);
    check("zh-Hant-CN"_utf16, "PingFang TC"_utf16_fly_string);
    check("JA-jp"_utf16, "Hiragino Sans"_utf16_fly_string);
    check("ko"_utf16, "Apple SD Gothic Neo"_utf16_fly_string);
    parent->style()->set_property(Web::CSS::PropertyID::FontFamily, "serif, 'Heiti SC'"_utf16);
    check("zh-Hans-TW"_utf16, "Songti SC"_utf16_fly_string);
    check("zh-TW"_utf16, "Songti TC"_utf16_fly_string);
    check("zh-HK"_utf16, "Songti TC"_utf16_fly_string);
    check("ja"_utf16, "Hiragino Mincho ProN"_utf16_fly_string);
    check("ko"_utf16, "AppleMyungjo"_utf16_fly_string);
}

TEST_CASE(generic_fonts_follow_font_feature_values_changes)
{
    auto document = create_document();
    auto target = MUST(Web::DOM::create_element(*document, "span"_utf16_fly_string, Web::Namespace::HTML));
    MUST(document->body()->append_child(target));
    target->style()->set_property(Web::CSS::PropertyID::FontVariantAlternates, "styleset(foo)"_utf16);
    auto has_styleset = [&] {
        document->update_style();
        auto const& font = target->computed_style()->font_list().first_available_font();
        return font.features().contains_slow(Gfx::ShapeFeature { { 's', 's', '0', '1' }, 1 });
    };
    auto check = [&](Utf16View language, Utf16View generic, Utf16FlyString const& family) {
        bool installed = Gfx::FontDatabase::has_typeface_with_family_name(family);
        if (!installed)
            return;
        target->set_attribute_value(Web::HTML::AttributeNames::lang, language);
        target->style()->set_property(Web::CSS::PropertyID::FontFamily, generic);
        auto style = MUST(Web::DOM::create_element(*document, "style"_utf16_fly_string, Web::Namespace::HTML));
        MUST(style->set_text_content(Utf16String::formatted("@font-feature-values '{}' {{ @styleset {{ foo: 1; }} }}", family)));
        MUST(document->body()->append_child(style));
        EXPECT(has_styleset());
        style->remove();
        EXPECT(!has_styleset());
        MUST(document->body()->append_child(style));
        EXPECT(has_styleset());
        style->remove();
    };
    check("ja"_utf16, "serif"_utf16, "Hiragino Mincho ProN"_utf16_fly_string);
    check("ja"_utf16, "sans-serif"_utf16, "Hiragino Sans"_utf16_fly_string);
    check("zh"_utf16, "serif"_utf16, "Songti SC"_utf16_fly_string);
    check("zh"_utf16, "sans-serif"_utf16, "PingFang SC"_utf16_fly_string);
    check("zh-Hant"_utf16, "serif"_utf16, "Songti TC"_utf16_fly_string);
    check("zh-Hant"_utf16, "sans-serif"_utf16, "PingFang TC"_utf16_fly_string);
    check("ko"_utf16, "serif"_utf16, "AppleMyungjo"_utf16_fly_string);
    check("ko"_utf16, "sans-serif"_utf16, "Apple SD Gothic Neo"_utf16_fly_string);
}
#endif
