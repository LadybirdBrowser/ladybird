/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <AK/Atomic.h>
#include <AK/AtomicRefCounted.h>
#include <AK/Base64.h>
#include <LibCore/Directory.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibCore/System.h>
#include <LibGfx/Bitmap.h>
#include <LibTest/TestCase.h>
#include <LibThreading/ThreadPool.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/ExtensionToolbarIcons.h>
#include <LibWebView/ProcessManager.h>
#include <LibWebView/Utilities.h>
#include <sched.h>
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

    Optional<Gfx::ShareableBitmap> icon_of(WebView::Extension const& extension, bool sidebar = false)
    {
        return icons.icon_of(extension, app->interface_color_scheme(), sidebar ? WebView::ExtensionButton::Sidebar : WebView::ExtensionButton::Action);
    }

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

    // Waits for the thread pool to have read the file of every icon asked for: Once all of its workers run one of these
    // functions at the same time, none is still busy with a read.
    static void wait_for_file_reads()
    {
        struct Arrivals : AtomicRefCounted<Arrivals> {
            Atomic<size_t> count { 0 };
            bool results_arrived { false };
        };
        auto arrivals = make_ref_counted<Arrivals>();
        auto& pool = Threading::ThreadPool::the();
        auto worker_count = pool.worker_count();
        for (size_t i = 0; i < worker_count; ++i) {
            pool.submit([arrivals, worker_count] {
                ++arrivals->count;
                while (arrivals->count < worker_count)
                    sched_yield();
            });
        }
        VERIFY(Test::spin_until([&] { return arrivals->count == worker_count; }));
        Core::deferred_invoke([arrivals] { arrivals->results_arrived = true; });
        VERIFY(Test::spin_until([&] { return arrivals->results_arrived; }));
    }

    static pid_t renderer()
    {
        pid_t pid = 0;
        WebView::Application::process_manager().for_each_process([&](auto& process) {
            if (process.type() == WebView::ProcessType::WebContent)
                pid = process.pid();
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

TEST_CASE(extension_svg_icons_share_a_process_without_a_tab)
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
        <image href="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 1 1'%3E%3Crect width='1' height='1' fill='blue'/%3E%3C/svg%3E" x="16" width="16" height="16"/>
    </svg>)",
        server.url("127.0.0.1"sv, "/pixel"sv));
    auto first = test.load("first"sv, svg);
    auto second = test.load("second"sv, R"(<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect width="32" height="32" fill="green"/></svg>)"sv);
    EXPECT(!test.icon_of(*first).has_value());
    EXPECT(!test.icon_of(*first, true).has_value());
    EXPECT(!test.icon_of(*second).has_value());
    VERIFY(Test::spin_until([&] { return test.renderer() > 0 || test.finished; }));
    auto pid = test.renderer();
    VERIFY(pid > 0);
    MUST(Core::System::kill(pid, SIGSTOP));
    test.wait_for_file_reads();
    MUST(Core::System::kill(pid, SIGCONT));
    WebView::ViewImplementation::for_each_view([](auto&) {
        FAIL("Rendering an icon created a view");
        return IterationDecision::Break;
    });
    EXPECT(Test::spin_until([&] {
        EXPECT(WebView::ExtensionTabs::tab_ids_of(*first).is_empty());
        if (auto current = test.renderer())
            EXPECT_EQ(current, pid);
        return test.finished == 3;
    }));
    EXPECT(WebView::ExtensionTabs::tab_ids_of(*first).is_empty());
    auto icon = test.icon_of(*first);
    EXPECT(icon.has_value());
    if (!icon.has_value())
        return;
    EXPECT_EQ(icon->bitmap()->size(), Gfx::IntSize(32, 32));
    EXPECT_EQ(icon->bitmap()->get_pixel(15, 16), Gfx::Color::Red);
    EXPECT_EQ(icon->bitmap()->get_pixel(8, 16), Gfx::Color::Red);
    EXPECT_EQ(icon->bitmap()->get_pixel(24, 16), Gfx::Color::Blue);
    EXPECT_EQ(icon->bitmap()->get_pixel(16, 1).alpha(), 0);
    EXPECT_EQ(test.icon_of(*first, true)->bitmap()->get_pixel(16, 16), Gfx::Color::Blue);
    EXPECT_EQ(test.icon_of(*second)->bitmap()->get_pixel(16, 16), Gfx::Color(0, 128, 0));
    EXPECT(!contacted);
    EXPECT(Test::spin_until([&] { return !test.renderer() && test.exited(pid); }));
}

TEST_CASE(extension_svg_icon_keeps_its_intrinsic_aspect_ratio)
{
    IconTest test;
    auto extension = test.load("wide"sv, R"(<svg xmlns="http://www.w3.org/2000/svg" width="64" height="16">
        <rect width="100%" height="100%" fill="red"/>
    </svg>)"sv);
    EXPECT(!test.icon_of(*extension).has_value());
    VERIFY(Test::spin_until([&] { return test.finished == 1; }));
    auto icon = test.icon_of(*extension);
    VERIFY(icon.has_value());
    EXPECT_EQ(icon->bitmap()->size(), Gfx::IntSize(32, 32));
    EXPECT_EQ(icon->bitmap()->get_pixel(0, 12), Gfx::Color::Red);
    EXPECT_EQ(icon->bitmap()->get_pixel(31, 19), Gfx::Color::Red);
    EXPECT_EQ(icon->bitmap()->get_pixel(16, 11).alpha(), 0);
    EXPECT_EQ(icon->bitmap()->get_pixel(16, 20).alpha(), 0);
}

TEST_CASE(extension_svg_icon_shows_an_embedded_png)
{
    IconTest test;
    auto extension = test.load("embedded"sv, R"(<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16">
        <image width="16" height="16" href="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNgYPgPAAEDAQAIicLsAAAAAElFTkSuQmCC"/>
    </svg>)"sv);
    EXPECT(!test.icon_of(*extension).has_value());
    VERIFY(Test::spin_until([&] { return test.finished == 1; }));
    auto icon = test.icon_of(*extension);
    VERIFY(icon.has_value());
    EXPECT_EQ(icon->bitmap()->get_pixel(16, 16), Gfx::Color::Blue);
}

TEST_CASE(extension_svg_icon_can_have_any_intrinsic_size)
{
    IconTest test;
    size_t count = 0;
    for (auto size : { 550, 1'000'000 }) {
        auto extension = test.load(ByteString::number(size), ByteString::formatted(R"(<svg xmlns="http://www.w3.org/2000/svg" width="{0}" height="{0}">
            <rect width="100%" height="100%" fill="red"/>
        </svg>)",
                                                                 size));
        EXPECT(!test.icon_of(*extension).has_value());
        VERIFY(Test::spin_until([&] { return test.finished == count + 1; }));
        ++count;
        auto icon = test.icon_of(*extension);
        VERIFY(icon.has_value());
        EXPECT_EQ(icon->bitmap()->size(), Gfx::IntSize(32, 32));
        EXPECT_EQ(icon->bitmap()->get_pixel(0, 0), Gfx::Color::Red);
        EXPECT_EQ(icon->bitmap()->get_pixel(31, 31), Gfx::Color::Red);
    }
}

TEST_CASE(extension_svg_icons_reject_invalid_files_and_continue)
{
    IconTest test;
    auto broken = test.load("broken"sv, "<svg"sv);
    auto empty = test.load("empty"sv, ""sv);
    auto contents = R"(<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16"/></svg>)"sv;
    auto wrong_type = test.load("wrong"sv, contents, "icon.png"sv);
    auto oversized = test.load("large"sv, ByteString::formatted("{}{}", contents, ByteString::repeated(' ', 4 * MiB)));
    auto no_root = test.load("xml"sv, "<other/>"sv);
    auto zero = test.load("zero"sv, R"(<svg xmlns="http://www.w3.org/2000/svg" height="0"/>)"sv);
    auto invalid = { broken.ptr(), empty.ptr(), wrong_type.ptr(), oversized.ptr(), no_root.ptr(), zero.ptr() };
    for (auto* extension : invalid)
        EXPECT(!test.icon_of(*extension).has_value());
    VERIFY(Test::spin_until([&] { return test.finished == invalid.size(); }));
    for (auto* extension : invalid)
        EXPECT(!test.icon_of(*extension).has_value());
    EXPECT(!test.icon_of(*broken, true).has_value());
    VERIFY(Test::spin_until([&] { return test.finished == invalid.size() + 1; }));
    EXPECT(test.icon_of(*broken, true).has_value());
}

TEST_CASE(extension_svg_icon_renderer_cannot_start)
{
    IconTest test;
    auto extension = test.load("launch"sv, R"(<svg xmlns="http://www.w3.org/2000/svg"/>)"sv);
    test.app->clear_helper_executables_for_testing();
    WebView::set_helper_process_directory_for_testing("/nonexistent"sv);
    EXPECT(!test.icon_of(*extension).has_value());
    auto completed = Test::spin_until([&] { return test.finished == 1; });
    WebView::set_helper_process_directory_for_testing({});
    VERIFY(completed);
    EXPECT(!test.icon_of(*extension).has_value());
    VERIFY(Test::spin_until([&] { return test.finished == 2; }));
    EXPECT(test.icon_of(*extension).has_value());
}

TEST_CASE(extension_svg_icon_renderer_failure)
{
    IconTest test;
    for (auto signal : { SIGKILL, SIGSTOP }) {
        auto extension = test.load(signal == SIGKILL ? "crash"sv : "timeout"sv, R"(<svg xmlns="http://www.w3.org/2000/svg"><rect width="32" height="32" fill="red"/></svg>)"sv);
        EXPECT(!test.icon_of(*extension).has_value());
        VERIFY(Test::spin_until([&] { return test.renderer() > 0 || test.finished; }));
        auto pid = test.renderer();
        VERIFY(pid > 0);
        MUST(Core::System::kill(pid, signal));
        EXPECT(!test.icon_of(*extension, true).has_value());
        VERIFY(Test::spin_until([&] { return test.finished == 2 && test.exited(pid); }, AK::Duration::from_seconds(signal == SIGKILL ? 10 : 45)));
        EXPECT(test.icon_of(*extension, true).has_value());
        EXPECT(!test.icon_of(*extension).has_value());
        VERIFY(Test::spin_until([&] { return test.finished == 3 && !test.renderer(); }));
        auto icon = test.icon_of(*extension);
        VERIFY(icon.has_value());
        EXPECT_EQ(icon->bitmap()->get_pixel(16, 16), Gfx::Color::Red);
        test.finished = 0;
    }
}

TEST_CASE(extension_svg_icon_unload_during_decode)
{
    IconTest test;
    auto extension = test.load("reload"sv, "<svg"sv);
    EXPECT(!test.icon_of(*extension).has_value());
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
    EXPECT(!test.icon_of(*replacement).has_value());
    EXPECT(Test::spin_until([&] { return test.finished == 1; }));
    EXPECT_EQ(test.icon_of(*replacement)->bitmap()->get_pixel(16, 16), Gfx::Color::Red);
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
    EXPECT(!test.icon_of(*extension).has_value());
    EXPECT(!test.icon_of(*extension, true).has_value());
    EXPECT(Test::spin_until([&] { return test.finished == 2; }));
    background->run_javascript("browser.tabs.query({}).then(tabs => document.title = JSON.stringify([observed,tabs.length]))"_string);
    EXPECT(Test::spin_until([&] { return background->title() != "ready"_utf16; }));
    EXPECT_EQ(background->title(), "[[],0]"_utf16);

    Test::PageServer server { [](StringView) { return Test::PageResponse {}; } };
    auto page = Test::create_view();
    page->load_from_browser_ui(server.url("127.0.0.1"sv, "/page"sv));
    EXPECT(Test::spin_until([&] { return background->title() == "script in /page"_utf16; }));

    EXPECT(test.icon_of(*extension).has_value());
    EXPECT(test.icon_of(*extension, true).has_value());
}

TEST_CASE(extension_svg_icon_parse_error_does_not_delay_the_next_icon)
{
    IconTest test;
    auto extension = test.load("broken"sv, "<svg"sv);
    EXPECT(!test.icon_of(*extension).has_value());
    VERIFY(Test::spin_until([&] { return test.renderer() || test.finished; }));
    EXPECT(!test.icon_of(*extension, true).has_value());
    EXPECT(Test::spin_until([&] { return test.finished == 2; }, AK::Duration::from_seconds(4)));
    EXPECT(!test.icon_of(*extension).has_value());
    EXPECT(test.icon_of(*extension, true).has_value());
}

TEST_CASE(extension_svg_icon_uses_the_interface_color_scheme)
{
    IconTest test;
    auto extension = test.load("adaptive"sv, R"(<svg xmlns="http://www.w3.org/2000/svg">
        <style>rect { fill: red } @media (prefers-color-scheme: dark) { rect { fill: blue } }</style>
        <rect width="100%" height="100%"/>
    </svg>)"sv);
    auto appearance = test.app->settings().appearance();
    appearance.website_color_scheme = WebView::ThemePreference::Light;
    for (auto theme : { WebView::ThemePreference::Light, WebView::ThemePreference::Dark }) {
        appearance.interface_theme = theme;
        test.app->settings().set_appearance(appearance);
        auto count = test.finished;
        if (!test.icon_of(*extension).has_value())
            VERIFY(Test::spin_until([&] { return test.finished > count; }));
        auto icon = test.icon_of(*extension);
        VERIFY(icon.has_value());
        EXPECT_EQ(icon->bitmap()->get_pixel(16, 16), theme == WebView::ThemePreference::Dark ? Gfx::Color::Blue : Gfx::Color::Red);
    }
    appearance.interface_theme = WebView::ThemePreference::Light;
    test.app->settings().set_appearance(appearance);
    auto cached = test.icon_of(*extension);
    VERIFY(cached.has_value());
    EXPECT_EQ(cached->bitmap()->get_pixel(16, 16), Gfx::Color::Red);
    EXPECT_EQ(test.finished, 2u);
}

TEST_CASE(extension_svg_icon_for_dark_chrome_in_a_light_interface)
{
    using enum Web::CSS::PreferredColorScheme;
    IconTest test;
    auto extension = test.load("both"sv, R"(<svg xmlns="http://www.w3.org/2000/svg">
        <style>rect { fill: red } @media (prefers-color-scheme: dark) { rect { fill: blue } }</style>
        <rect width="100%" height="100%"/>
    </svg>)"sv);
    EXPECT(!test.icons.icon_of(*extension, Light).has_value());
    EXPECT(!test.icons.icon_of(*extension, Dark).has_value());
    VERIFY(Test::spin_until([&] { return test.finished == 2; }));
    auto light = test.icons.icon_of(*extension, Light);
    auto dark = test.icons.icon_of(*extension, Dark);
    VERIFY(light.has_value() && dark.has_value());
    EXPECT_EQ(light->bitmap()->get_pixel(16, 16), Gfx::Color::Red);
    EXPECT_EQ(dark->bitmap()->get_pixel(16, 16), Gfx::Color::Blue);
}
