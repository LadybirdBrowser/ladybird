/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "TestPageClient.h"
#include <LibFetch/Loader/ContentBlocker.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/CSS/CSSStyleProperties.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/HTML/AttributeNames.h>
#include <LibWeb/HTML/HTMLDocument.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Page/Page.h>

TEST_CASE(replacing_custom_property_only_inline_blocks_updates_dependent_style)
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
    auto parent = MUST(Web::DOM::create_element(*document, "div"_utf16_fly_string, Web::Namespace::HTML));
    auto child = MUST(Web::DOM::create_element(*document, "div"_utf16_fly_string, Web::Namespace::HTML));
    MUST(document->body()->append_child(parent));
    MUST(parent->append_child(child));
    MUST(child->style()->set_property(Web::CSS::PropertyID::Color, "var(--paint, black)"_utf16));
    document->update_style();

    auto replace_block = [&](Utf16View declarations, Utf16View expected_color) {
        auto block = Web::CSS::CSSStyleProperties::create({}, {});
        block->set_declarations_from_text(declarations);
        parent->set_inline_style(block);
        document->update_style();
        auto resolved = Web::CSS::CSSStyleProperties::create_resolved_style(Web::DOM::AbstractElement { *child });
        EXPECT_EQ(resolved->get_property_value("color"_utf16_fly_string), expected_color);
    };
    replace_block("--paint: red"_utf16, "rgb(255, 0, 0)"_utf16);
    replace_block("--paint: blue"_utf16, "rgb(0, 0, 255)"_utf16);
    replace_block(""_utf16, "rgb(0, 0, 0)"_utf16);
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
