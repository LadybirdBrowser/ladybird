/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <AK/Array.h>
#include <AK/LexicalPath.h>
#include <LibCore/Timer.h>
#include <LibFileSystem/FileSystem.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibWebView/Extension.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>

static NonnullOwnPtr<WebView::HeadlessWebView> open_options(WebView::Extension const& extension)
{
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = MUST(Gfx::load_system_theme(theme_path.string()));
    auto view = WebView::HeadlessWebView::create(move(theme), { 800, 600 });
    size_t loads = 0;
    view->on_load_finish = [&](auto const&) { ++loads; };
    Core::EventLoop::current().spin_until([&] { return loads == 1; });
    view->load_from_browser_ui(extension.options_url().value());
    Core::EventLoop::current().spin_until([&] { return loads == 2; });

    view->on_load_finish = nullptr;
    return view;
}

namespace {

class PrivateTabApplication final : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(PrivateTabApplication)

public:
    using Test::HeadlessApplication::HeadlessApplication;

    virtual Optional<WebView::ViewImplementation&> open_blank_new_tab(Web::HTML::ActivateTab, WebView::ViewImplementation const*, MayBePrivate) const override
    {
        return *private_tab;
    }

    OwnPtr<WebView::HeadlessWebView> private_tab;
};

}

TEST_CASE(interactive_sign_in_rejects_a_private_tab)
{
    Test::HeadlessTestEnvironment environment { "TestExtensionIdentity"sv };
    auto app = TRY_OR_FAIL(environment.create_application<PrivateTabApplication>());
    auto directory = TRY_OR_FAIL(FileSystem::real_path("../LibWeb/Extensions/identity"sv));
    auto extension = TRY_OR_FAIL(app->load_extension(directory));
    auto view = open_options(*extension);
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    app->private_tab = WebView::HeadlessWebView::create(move(theme), { 800, 600 }, WebView::IsPrivate::Yes);

    bool contacted = false;
    Test::PageServer server { [&](StringView) {
        contacted = true;
        return Test::PageResponse {};
    } };
    String result;
    view->on_title_change = [&](auto const& title) { result = title.to_utf8(); };
    view->run_javascript(MUST(String::formatted(R"js(
        browser.identity.launchWebAuthFlow({{ url: "{}", interactive: true }}).catch(error => document.title = error.message);
    )js",
        server.url("127.0.0.1"sv, "/sign-in"sv))));
    Core::EventLoop::current().spin_until([&] { return contacted || !result.is_empty(); });
    EXPECT_EQ(result, "Couldn't open a sign-in tab"sv);
    EXPECT(!contacted);
}

TEST_CASE(silent_sign_in_with_a_proxy_autoconfig_never_contacts_the_provider)
{
    Test::HeadlessTestEnvironment environment { "TestExtensionIdentity"sv };
    Array arguments { "--proxy-autoconfig-url=http://127.0.0.1/proxy.pac"sv };
    auto app = TRY_OR_FAIL(environment.create_application(arguments));
    auto directory = TRY_OR_FAIL(FileSystem::real_path("../LibWeb/Extensions/identity"sv));
    auto extension = TRY_OR_FAIL(app->load_extension(directory));

    bool contacted = false;
    Test::PageServer server { [&](StringView) {
        contacted = true;
        return Test::PageResponse {};
    } };

    auto view = open_options(*extension);
    String result;
    view->on_title_change = [&](auto const& title) { result = title.to_utf8(); };
    view->run_javascript(MUST(String::formatted(R"js(
        const trySilent = () => browser.identity.launchWebAuthFlow({{ url: "{}" }}).catch(error => error.message);
        Promise.all([trySilent(), trySilent()]).then(results => document.title = results.join(", "));
    )js",
        server.url("127.0.0.1"sv, "/sign-in"sv))));
    Core::EventLoop::current().spin_until([&] { return !result.is_empty(); });
    EXPECT_EQ(result, "Invalid request, Invalid request"sv);
    EXPECT(!contacted);
}

TEST_CASE(silent_sign_in_cancels_pending_requests_on_caller_close_and_extension_unload)
{
    Test::HeadlessTestEnvironment environment { "TestExtensionIdentity"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto directory = TRY_OR_FAIL(FileSystem::real_path("../LibWeb/Extensions/identity"sv));
    auto extension = TRY_OR_FAIL(app->load_extension(directory));

    size_t requests = 0;
    Test::PageServer server { [&](StringView) {
        ++requests;
        return Test::PageResponse { .hold = true };
    } };
    auto start = [&] {
        auto view = open_options(*extension);
        auto expected = requests + 2;
        view->run_javascript(MUST(String::formatted(R"js(
            for (const path of ["first", "second"])
                browser.identity.launchWebAuthFlow({{ url: "{}" + path }}).catch(() => {{}});
        )js",
            server.url("127.0.0.1"sv, "/"sv))));
        Core::EventLoop::current().spin_until([&] { return requests == expected; });
        return view;
    };

    {
        auto caller = start();
    }
    Core::EventLoop::current().spin_until([&] { return server.held_requests_were_cancelled(); });

    auto caller = start();
    TRY_OR_FAIL(app->unload_extension(extension->id()));
    Core::EventLoop::current().spin_until([&] { return server.held_requests_were_cancelled(); });
    EXPECT_EQ(requests, 4u);
}

TEST_CASE(closing_a_sign_in_tab_rejects_the_request_while_the_parent_still_owns_the_view)
{
    Test::HeadlessTestEnvironment environment { "TestExtensionIdentity"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto directory = TRY_OR_FAIL(FileSystem::real_path("../LibWeb/Extensions/identity"sv));
    auto extension = TRY_OR_FAIL(app->load_extension(directory));
    auto view = open_options(*extension);
    Test::PageServer server { [](StringView) { return Test::PageResponse { .body = "<title>ready</title>"sv }; } };
    auto url = server.url("127.0.0.1"sv, "/sign-in"sv);
    view->run_javascript(MUST(String::formatted(R"js(
        browser.identity.launchWebAuthFlow({{ url: "{}", interactive: true }}).catch(error => document.title = error.message);
    )js",
        url)));

    WeakPtr<WebView::ViewImplementation> tab;
    Core::EventLoop::current().spin_until([&] {
        WebView::ViewImplementation::for_each_view([&](auto& candidate) {
            if (candidate.url() == url && candidate.title() == "ready"sv)
                tab = candidate.make_weak_ptr();
            return IterationDecision::Continue;
        });
        return !!tab;
    });
    auto id = tab->view_id();
    tab->on_close = nullptr;
    tab->prepare_for_close_without_prompting()();
    Core::EventLoop::current().spin_until([&] { return !WebView::ViewImplementation::find_view_by_id(id).has_value(); });
    auto deadline = Core::Timer::create_single_shot(AK::Duration::from_seconds(5), [] { });
    deadline->start();
    Core::EventLoop::current().spin_until([&] { return view->title() == "User cancelled or denied access."sv || !deadline->is_active(); });
    EXPECT_EQ(view->title().to_utf8(), "User cancelled or denied access."sv);
    EXPECT(tab);
}
