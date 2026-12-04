/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/LexicalPath.h>
#include <AK/Utf16String.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibGfx/ImageFormats/ImageDecoder.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>

static Optional<i64> node_id_of(JsonObject const& node, StringView name)
{
    if (node.get_string("name"sv) == name)
        return node.get_i64("id"sv);
    auto children = node.get_array("children"sv);
    if (!children.has_value())
        return {};
    for (auto const& child : children->values()) {
        if (!child.is_object())
            continue;
        if (auto id = node_id_of(child.as_object(), name); id.has_value())
            return id;
    }
    return {};
}

static NonnullRefPtr<Gfx::Bitmap> decode_screenshot(NonnullRefPtr<Core::Promise<LexicalPath>> promise)
{
    Optional<ErrorOr<LexicalPath>> result;
    promise->when_resolved([&](auto const& path) { result = path; })
        .when_rejected([&](auto& error) { result = move(error); });
    Core::EventLoop::current().spin_until([&]() { return result.has_value(); });
    auto path = MUST(result.release_value());
    auto file = MUST(Core::File::open(path.string(), Core::File::OpenMode::Read));
    auto bytes = MUST(file->read_until_eof());
    auto decoder = MUST(Gfx::ImageDecoder::try_create_for_raw_bytes(bytes, "image/png"sv));
    VERIFY(decoder);
    return MUST(decoder->frame(0)).image;
}

TEST_CASE(element_screenshots_on_a_scrolled_page_start_where_the_elements_show)
{
    Test::HeadlessTestEnvironment environment { "TestFullPageScreenshot"sv };
    auto screenshot_path = LexicalPath::join(environment.directory(), "screenshot.png"sv).string();
    Array arguments { "--temporary-profile"sv, "--screenshot-path"sv, screenshot_path.view() };
    auto app = TRY_OR_FAIL(environment.create_application(arguments));

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto view = WebView::HeadlessWebView::create(move(theme), { 800, 600 });

    size_t loads_finished = 0;
    view->on_load_finish = [&](auto const&) { ++loads_finished; };
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 1; });

    Optional<Utf16String> title;
    view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };

    view->load_html(R"html(<!DOCTYPE html>
<style>
    body { margin: 0; height: 3000px; background: rgb(255, 0, 0); }
    aside { position: fixed; left: 100px; top: 100px; width: 50px; height: 50px; background: rgb(0, 255, 0); }
    article { position: absolute; left: 300px; top: 1000px; width: 50px; height: 50px; background: rgb(0, 0, 255); }
    main { position: absolute; left: 500px; top: 1000px; width: 100px; height: 100px; overflow: hidden; }
    figure { margin: 200px 0 0 0; width: 50px; height: 50px; background: rgb(255, 255, 0); }
</style>
<aside></aside>
<article></article>
<main><figure></figure><div style="height: 500px"></div></main>
<script>
    scrollTo(0, 900);
    document.querySelector("main").scrollTop = 200;
    requestAnimationFrame(() => requestAnimationFrame(() => document.title = `scrolled ${scrollY}`));
</script>)html"sv);
    Core::EventLoop::current().spin_until([&]() { return title == "scrolled 900"sv; });

    Optional<JsonObject> tree;
    view->on_received_dom_tree = [&](JsonObject received_tree) { tree = move(received_tree); };
    view->inspect_dom_tree();
    Core::EventLoop::current().spin_until([&]() { return tree.has_value(); });

    auto take = [&](StringView name) {
        auto id = node_id_of(*tree, name);
        VERIFY(id.has_value());
        return decode_screenshot(view->take_dom_node_screenshot(Web::UniqueNodeID { *id }));
    };

    auto fixed = take("ASIDE"sv);
    EXPECT_EQ(fixed->size(), Gfx::IntSize(50, 50));
    EXPECT_EQ(fixed->get_pixel(25, 25), Gfx::Color(0, 255, 0));

    auto scrolled = take("ARTICLE"sv);
    EXPECT_EQ(scrolled->get_pixel(25, 25), Gfx::Color(0, 0, 255));

    auto in_a_scrolled_box = take("FIGURE"sv);
    EXPECT_EQ(in_a_scrolled_box->get_pixel(25, 25), Gfx::Color(255, 255, 0));
}

TEST_CASE(full_page_screenshot_of_a_scrolled_page_starts_at_the_top)
{
    Test::HeadlessTestEnvironment environment { "TestFullPageScreenshot"sv };
    auto screenshot_path = LexicalPath::join(environment.directory(), "screenshot.png"sv).string();
    Array arguments { "--temporary-profile"sv, "--screenshot-path"sv, screenshot_path.view() };
    auto app = TRY_OR_FAIL(environment.create_application(arguments));

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto view = WebView::HeadlessWebView::create(move(theme), { 800, 600 });

    size_t loads_finished = 0;
    view->on_load_finish = [&](auto const&) { ++loads_finished; };
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 1; });

    Optional<Utf16String> title;
    view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };

    view->load_html(R"html(<!DOCTYPE html>
<style>
    body { margin: 0; }
    div { height: 500px; }
</style>
<div style="background: rgb(255, 0, 0)"></div>
<div style="background: rgb(0, 255, 0)"></div>
<div style="background: rgb(0, 0, 255)"></div>
<div style="background: rgb(255, 255, 0)"></div>
<script>
    scrollTo(0, 900);
    requestAnimationFrame(() => requestAnimationFrame(() => document.title = `scrolled ${scrollY}`));
</script>)html"sv);
    Core::EventLoop::current().spin_until([&]() { return title == "scrolled 900"sv; });

    Optional<ErrorOr<LexicalPath>> result;
    view->take_screenshot(WebView::ViewImplementation::ScreenshotType::Full)
        ->when_resolved([&](auto const& path) { result = path; })
        .when_rejected([&](auto& error) { result = move(error); });
    Core::EventLoop::current().spin_until([&]() { return result.has_value(); });
    auto path = TRY_OR_FAIL(result.release_value());

    auto file = TRY_OR_FAIL(Core::File::open(path.string(), Core::File::OpenMode::Read));
    auto bytes = TRY_OR_FAIL(file->read_until_eof());
    auto decoder = TRY_OR_FAIL(Gfx::ImageDecoder::try_create_for_raw_bytes(bytes, "image/png"sv));
    VERIFY(decoder);
    auto bitmap = TRY_OR_FAIL(decoder->frame(0)).image;

    EXPECT_EQ(bitmap->size(), Gfx::IntSize(800, 2000));
    EXPECT_EQ(bitmap->get_pixel(400, 10), Gfx::Color(255, 0, 0));
    EXPECT_EQ(bitmap->get_pixel(400, 1990), Gfx::Color(255, 255, 0));
}
