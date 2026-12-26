/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <AK/Base64.h>
#include <LibCore/Directory.h>
#include <LibCore/File.h>
#include <LibCore/System.h>
#include <LibGfx/Bitmap.h>
#include <LibTest/TestCase.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/ExtensionToolbarIcons.h>
#include <LibWebView/ProcessManager.h>
#include <signal.h>

namespace {

struct IconTest {
    Test::HeadlessTestEnvironment environment { "TestExtensionToolbarIcons"sv };
    NonnullOwnPtr<Test::HeadlessApplication> app;

    IconTest()
        : app(MUST(environment.create_application()))
    {
    }

    size_t finished { 0 };
    WebView::ExtensionToolbarIcons icons { [this] { ++finished; } };

    static void write(StringView directory, StringView file_name, StringView data)
    {
        auto file = MUST(Core::File::open(ByteString::formatted("{}/{}", directory, file_name), Core::File::OpenMode::Write));
        MUST(file->write_until_depleted(data.bytes()));
    }

    NonnullRefPtr<WebView::Extension> load(StringView name, StringView contents, StringView filename = "icon.svg"sv)
    {
        auto directory = ByteString::formatted("{}/{}", environment.directory(), name);
        MUST(Core::Directory::create(directory, Core::Directory::CreateDirectories::Yes));
        write(directory, "manifest.json"sv, ByteString::formatted(R"({{
            "manifest_version": 3, "name": "{}", "version": "1.0",
            "action": {{ "default_icon": "{}" }},
            "sidebar_action": {{ "default_panel": "panel.html", "default_icon": "sidebar.svg" }}
        }})",
                                                name, filename));
        write(directory, filename, contents);
        write(directory, "panel.html"sv, "<title>Panel</title>"sv);
        write(directory, "sidebar.svg"sv, R"(<svg xmlns="http://www.w3.org/2000/svg"><rect width="100%" height="100%" fill="blue"/></svg>)"sv);
        return MUST(app->load_extension(directory));
    }

    static pid_t renderer()
    {
        pid_t pid = 0;
        WebView::ViewImplementation::for_each_view([&](auto& view) {
            EXPECT_EQ(pid, 0);
            EXPECT(!view.is_exposed_to_webdriver());
            pid = view.web_content_pid();
            return IterationDecision::Continue;
        });
        return pid;
    }

    static bool exited(pid_t pid)
    {
        bool found = false;
        WebView::Application::process_manager().for_each_process([&](auto& process) {
            if (process.pid() == pid)
                found = true;
        });
        return !found;
    }
};

}

TEST_CASE(extension_svg_icons_share_a_hidden_renderer)
{
    IconTest test;
    bool contacted = false;
    Test::PageServer server { [&](StringView) {
        contacted = true;
        return Test::PageResponse {};
    } };
    auto svg = ByteString::formatted(R"(<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 16">
        <rect id="box" width="32" height="16" fill="red"/>
        <script>document.getElementById('box').setAttribute('fill', 'blue')</script>
        <image href="{}" width="16" height="16"/>
    </svg>)",
        server.url("127.0.0.1"sv, "/pixel"sv));
    auto first = test.load("first"sv, svg);
    auto second = test.load("second"sv, R"(<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect width="32" height="32" fill="green"/></svg>)"sv);
    EXPECT(!test.icons.icon_of(*first).has_value());
    EXPECT(!test.icons.icon_of(*first, true).has_value());
    EXPECT(!test.icons.icon_of(*second).has_value());
    EXPECT(Test::spin_until([&] { return test.renderer() > 0 || test.finished == 3; }));
    auto pid = test.renderer();
    EXPECT(pid > 0);
    EXPECT(Test::spin_until([&] {
        EXPECT(WebView::ExtensionTabs::tab_ids_of(*first).is_empty());
        if (auto current = test.renderer())
            EXPECT_EQ(current, pid);
        return test.finished == 3;
    }));
    EXPECT(WebView::ExtensionTabs::tab_ids_of(*first).is_empty());
    auto icon = test.icons.icon_of(*first);
    EXPECT(icon.has_value());
    if (!icon.has_value())
        return;
    EXPECT_EQ(icon->bitmap()->size(), Gfx::IntSize(32, 32));
    EXPECT_EQ(icon->bitmap()->get_pixel(16, 16), Gfx::Color::Red);
    EXPECT_EQ(icon->bitmap()->get_pixel(16, 1).alpha(), 0);
    EXPECT_EQ(test.icons.icon_of(*first, true)->bitmap()->get_pixel(16, 16), Gfx::Color::Blue);
    EXPECT_EQ(test.icons.icon_of(*second)->bitmap()->get_pixel(16, 16), Gfx::Color(0, 128, 0));
    EXPECT(!contacted);
    EXPECT(Test::spin_until([&] { return !test.renderer() && test.exited(pid); }));
}

TEST_CASE(extension_svg_icons_reject_invalid_files_and_continue)
{
    IconTest test;
    auto broken = test.load("broken"sv, "<svg"sv);
    auto empty = test.load("empty"sv, ""sv);
    auto contents = R"(<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16"/></svg>)"sv;
    auto wrong_type = test.load("wrong"sv, contents, "icon.png"sv);
    auto oversized = test.load("large"sv, ByteString::formatted("{}{}", contents, ByteString::repeated(' ', 4 * MiB)));
    for (auto* extension : { broken.ptr(), empty.ptr(), wrong_type.ptr(), oversized.ptr() })
        EXPECT(!test.icons.icon_of(*extension).has_value());
    EXPECT(Test::spin_until([&] { return test.finished == 4; }, AK::Duration::from_seconds(20)));
    for (auto* extension : { broken.ptr(), empty.ptr(), wrong_type.ptr(), oversized.ptr() })
        EXPECT(!test.icons.icon_of(*extension).has_value());
    EXPECT(!test.renderer());
    EXPECT(!test.icons.icon_of(*broken, true).has_value());
    EXPECT(Test::spin_until([&] { return test.finished == 5; }));
    EXPECT(test.icons.icon_of(*broken, true).has_value());
}

TEST_CASE(extension_svg_icon_renderer_failure)
{
    IconTest test;
    for (auto signal : { SIGKILL, SIGSTOP }) {
        auto extension = test.load(signal == SIGKILL ? "crash"sv : "timeout"sv, "<svg"sv);
        EXPECT(!test.icons.icon_of(*extension).has_value());
        VERIFY(Test::spin_until([&] { return test.renderer() > 0 || test.finished; }));
        auto pid = test.renderer();
        EXPECT(pid > 0);
        if (pid <= 0)
            return;
        MUST(Core::System::kill(pid, signal));
        EXPECT(Test::spin_until([&] { return test.finished == 1 && test.exited(pid); }, AK::Duration::from_seconds(20)));
        EXPECT(!test.icons.icon_of(*extension).has_value());
        EXPECT(!test.renderer());
        test.finished = 0;
    }
}

TEST_CASE(extension_svg_icon_unload_during_decode)
{
    IconTest test;
    auto extension = test.load("reload"sv, "<svg"sv);
    EXPECT(!test.icons.icon_of(*extension).has_value());
    VERIFY(Test::spin_until([&] { return test.renderer() > 0 || test.finished; }));
    auto pid = test.renderer();
    EXPECT(pid > 0);
    if (pid <= 0)
        return;
    MUST(test.app->unload_extension(extension->id()));
    test.icons.keep_only({});
    EXPECT(Test::spin_until([&] { return test.exited(pid); }));
    EXPECT_EQ(test.finished, 0u);
    auto replacement = test.load("reload"sv, R"(<svg xmlns="http://www.w3.org/2000/svg"><rect width="32" height="32" fill="red"/></svg>)"sv);
    EXPECT(!test.icons.icon_of(*replacement).has_value());
    EXPECT(Test::spin_until([&] { return test.finished == 1; }));
    EXPECT_EQ(test.icons.icon_of(*replacement)->bitmap()->get_pixel(16, 16), Gfx::Color::Red);
}

TEST_CASE(extension_svg_icon_requests_are_private)
{
    IconTest test;
    auto directory = ByteString::formatted("{}/observer", test.environment.directory());
    MUST(Core::Directory::create(directory, Core::Directory::CreateDirectories::Yes));
    test.write(directory, "manifest.json"sv, R"({
        "manifest_version": 2, "name": "Observer", "version": "1",
        "permissions": ["webRequest", "<all_urls>"],
        "background": { "scripts": ["observe.js"] },
        "content_scripts": [{
            "matches": ["<all_urls>"], "js": ["content.js"], "all_frames": true, "run_at": "document_start",
            "match_about_blank": true, "match_origin_as_fallback": true
        }]
    })"sv);
    test.write(directory, "observe.js"sv, R"(
        window.observed = [];
        browser.webRequest.onBeforeRequest.addListener(details => observed.push(details.url), {urls: ["<all_urls>"]});
        browser.runtime.onMessage.addListener(message => {
            observed.push(message);
            document.title = message;
        });
        browser.tabs.query({}).then(() => document.title = "ready");
    )"sv);
    test.write(directory, "content.js"sv, R"(browser.runtime.sendMessage("script in " + location.pathname))"sv);
    auto observer = MUST(test.app->load_extension(directory));
    WebView::ViewImplementation* background = nullptr;
    VERIFY(Test::spin_until([&] {
        WebView::ViewImplementation::for_each_view([&](auto& view) {
            if (view.is_extension_background_page() && view.title() == "ready"_utf16)
                background = &view;
            return IterationDecision::Continue;
        });
        return background != nullptr;
    }));
    auto png = MUST(decode_base64("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII="sv));
    auto extension = test.load("mixed"sv, StringView(png.bytes()), "icon.png"sv);
    EXPECT(!test.icons.icon_of(*extension).has_value());
    EXPECT(!test.icons.icon_of(*extension, true).has_value());
    EXPECT(Test::spin_until([&] { return test.finished == 2; }));
    background->run_javascript("browser.tabs.query({}).then(tabs => document.title = JSON.stringify([observed,tabs.length]))"_string);
    EXPECT(Test::spin_until([&] { return background->title() != "ready"_utf16; }));
    EXPECT_EQ(background->title(), "[[],0]"_utf16);

    Test::PageServer server { [](StringView) { return Test::PageResponse {}; } };
    auto page = Test::create_view();
    page->load_from_browser_ui(server.url("127.0.0.1"sv, "/page"sv));
    EXPECT(Test::spin_until([&] { return background->title() == "script in /page"_utf16; }));

    EXPECT(test.icons.icon_of(*extension).has_value());
    EXPECT(test.icons.icon_of(*extension, true).has_value());
}
