/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFileSystem/FileSystem.h>
#include <LibTest/TestCase.h>
#include <LibURL/Origin.h>
#include <LibURL/Parser.h>
#include <LibURL/URL.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/Settings.h>

namespace {

using WebView::IsPrivate;

TEST_CASE(new_tab_override_keeps_private_and_custom_pages)
{
    WebView::ExtensionRegistry registry({}, "en-US"sv);
    auto directory = TRY_OR_FAIL(FileSystem::real_path("../LibWeb/Extensions/new-tab"sv));
    auto extension = MUST(registry.load_with_new_id_for_testing(directory));
    auto const& builtin = WebView::Settings::default_new_tab_page_url();
    auto custom = URL::Parser::basic_parse("https://example.org/"sv).release_value();
    EXPECT_EQ(registry.resolve_new_tab_page_url(IsPrivate::Yes, builtin), builtin);
    EXPECT_EQ(registry.resolve_new_tab_page_url(IsPrivate::No, custom), custom);
    EXPECT_EQ(registry.resolve_new_tab_page_url(IsPrivate::No, builtin).serialize(), MUST(String::formatted("{}tab.html?source=new#start", extension->base_url().serialize())));
}

TEST_CASE(new_windows_use_the_provider_until_it_unloads)
{
    WebView::ExtensionRegistry registry({}, "en-US"sv);
    auto const& builtin = WebView::Settings::default_new_tab_page_url();
    auto directory = TRY_OR_FAIL(FileSystem::real_path("../LibWeb/Extensions/new-tab"sv));
    auto provider = MUST(registry.load_with_new_id_for_testing(directory));
    auto other_directory = TRY_OR_FAIL(FileSystem::real_path("../LibWeb/Extensions/action"sv));
    auto other = MUST(registry.load_with_new_id_for_testing(other_directory));
    EXPECT(registry.resolve_new_tab_page_url(IsPrivate::No, builtin).origin().is_same_origin(provider->base_url().origin()));
    EXPECT_EQ(registry.resolve_new_tab_page_url(IsPrivate::Yes, builtin), builtin);
    registry.unload(*provider);
    EXPECT(registry.find_by_id(other->id()));
    EXPECT_EQ(registry.resolve_new_tab_page_url(IsPrivate::No, builtin), builtin);
}

TEST_CASE(new_tab_override_follows_install_order_across_reloads_and_unloads)
{
    WebView::ExtensionRegistry registry({}, "en-US"sv);
    auto directory = TRY_OR_FAIL(FileSystem::real_path("../LibWeb/Extensions/new-tab"sv));
    auto const& builtin = WebView::Settings::default_new_tab_page_url();
    auto destination = [&] { return registry.resolve_new_tab_page_url(IsPrivate::No, builtin); };
    EXPECT_EQ(destination(), builtin);
    auto first = MUST(registry.load_with_new_id_for_testing(directory));
    auto first_url = destination();
    EXPECT(first_url.origin().is_same_origin(first->base_url().origin()));
    auto second = MUST(registry.load_with_new_id_for_testing(directory));
    auto second_url = destination();
    EXPECT(second_url.origin().is_same_origin(second->base_url().origin()));
    registry.unload(*first);
    first = MUST(registry.load_again(first->id()));
    EXPECT_EQ(destination(), second_url);
    registry.unload(*second);
    EXPECT_EQ(destination(), first_url);
    second = MUST(registry.load_again(second->id()));
    EXPECT_EQ(destination(), second_url);
    registry.unload(*second);
    registry.unload(*first);
    EXPECT_EQ(destination(), builtin);
}

}
