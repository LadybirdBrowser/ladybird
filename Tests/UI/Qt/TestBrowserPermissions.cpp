/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "../../LibWebView/PageServer.h"
#include "BrowserTest.h"
#include <LibCore/GeolocationProvider.h>
#include <UI/Qt/BrowserWindow.h>
#include <UI/Qt/HubConnection.h>
#include <UI/Qt/PermissionPromptPopover.h>
#include <UI/Qt/WebContentView.h>

#include <QKeyEvent>
#include <QPointer>
#include <QtCore/qtestsupport_core.h>

using namespace Ladybird;

class TestLocationSource final : public Core::GeolocationProvider {
public:
    AK_ALLOC_WITH_KMALLOC;

    // The site must never get as far as asking for a position without a grant.
    virtual ErrorOr<RequestId, Core::GeolocationError> request_current_position(SuccessCallback, ErrorCallback) override { VERIFY_NOT_REACHED(); }
    virtual void cancel_current_position_request(RequestId) override { VERIFY_NOT_REACHED(); }
    virtual ErrorOr<WatchId, Core::GeolocationError> start_watching_position(SuccessCallback, ErrorCallback) override { VERIFY_NOT_REACHED(); }
    virtual void stop_watching_position(WatchId) override { VERIFY_NOT_REACHED(); }
};

ErrorOr<int> ladybird_main(Main::Arguments arguments)
{
    Core::GeolocationProvider::set_provider_functions(
        []() -> ErrorOr<NonnullOwnPtr<Core::GeolocationProvider>> { return make<TestLocationSource>(); },
        [] { return !qEnvironmentVariableIsSet("LADYBIRD_TEST_NO_LOCATION_SOURCE"); });

    // Test mode and WebDriver both let sites ask for an emulated position even without a location source.
    Array argument_strings { arguments.strings[0], "--temporary-profile"sv, "--force-cpu-painting"sv, "--disable-content-blocker"sv, "about:blank"sv };
    return Test::run_browser_tests(arguments, argument_strings);
}

TEST_CASE(initial_geolocation_permission)
{
    Test::PageServer server { [](StringView) {
        return Test::PageResponse { .body = R"HTML(<!doctype html><link rel="icon" href="data:,"><script>
            navigator.permissions.query({ name: "geolocation" }).then(permission => document.title = "Geolocation " + permission.state);
        </script>)HTML"sv };
    } };
    auto& window = Application::the().new_window({ server.url("127.0.0.1"sv, "/"sv) });
    HubConnection::the().async_ui_did_start();
    auto& view = window.view();
    VERIFY(QTest::qWaitFor([&] { return view.title().utf16_view().starts_with("Geolocation "_utf16); }));
    EXPECT_EQ(view.title(), Core::GeolocationProvider::is_available() ? "Geolocation prompt"_utf16 : "Geolocation denied"_utf16);
    window.close();
}

TEST_CASE(a_page_leaves_fullscreen_for_a_permission_prompt_and_stays_out_of_it)
{
    Test::PageServer server { [](StringView) {
        return Test::PageResponse { .body = R"HTML(<!doctype html><link rel="icon" href="data:,"><title>window</title><script>
            addEventListener("fullscreenchange", () => document.title = document.fullscreenElement ? "fullscreen" : "window");
            addEventListener("keydown", () => {
                if (document.fullscreenElement)
                    navigator.geolocation.getCurrentPosition(() => {});
                else
                    document.documentElement.requestFullscreen().catch(() => document.title = "refused");
            });
        </script>)HTML"sv };
    } };
    auto& window = Application::the().new_window({ server.url("127.0.0.1"sv, "/"sv) });
    HubConnection::the().async_ui_did_start();
    auto& view = window.view();
    auto wait_for_title = [&](Utf16String const& title) {
        return QTest::qWaitFor([&] { return view.title() == title; });
    };
    auto press_key = [&] {
        QKeyEvent press(QEvent::KeyPress, Qt::Key_A, Qt::NoModifier, "a");
        QApplication::sendEvent(&view, &press);
    };
    // NB: Offscreen Qt on macOS does not register prompts as the active popup.
    auto current_prompt = [&] {
        PermissionPromptPopover* prompt = nullptr;
        for (auto* widget : window.findChildren<QWidget*>()) {
            if (auto* candidate = as_if<PermissionPromptPopover>(widget))
                prompt = candidate;
        }
        return prompt;
    };

    VERIFY(wait_for_title("window"_utf16));
    press_key();
    VERIFY(wait_for_title("fullscreen"_utf16));
    EXPECT(window.isFullScreen());

    press_key();
    VERIFY(QTest::qWaitFor([&] { return current_prompt(); }));
    EXPECT(!window.isFullScreen());
    VERIFY(wait_for_title("window"_utf16));

    press_key();
    EXPECT(wait_for_title("refused"_utf16));
    EXPECT(!window.isFullScreen());

    VERIFY(current_prompt());
    current_prompt()->ignore();
    VERIFY(QTest::qWaitFor([&] { return !current_prompt(); }));
    press_key();
    EXPECT(wait_for_title("fullscreen"_utf16));
    window.close();
}

TEST_CASE(late_permission_answer_after_same_origin_navigation)
{
    Test::PageServer server { [](StringView path) {
        if (path == "/first"sv)
            return Test::PageResponse { .body = R"HTML(<!doctype html><link rel="icon" href="data:,"><script>
                navigator.geolocation.getCurrentPosition(() => {});
            </script>)HTML"sv };
        return Test::PageResponse { .body = R"HTML(<!doctype html><link rel="icon" href="data:,"><script>
            navigator.geolocation.getCurrentPosition(
                () => document.title = "Result: unexpected position",
                async () => {
                    const permission = await navigator.permissions.query({ name: "geolocation" });
                    document.title = "Result: " + permission.state;
                });
        </script>)HTML"sv };
    } };
    auto& window = Application::the().new_window({ URL::about_blank() });
    HubConnection::the().async_ui_did_start();
    auto& view = window.view();
    // NB: Offscreen Qt on macOS does not register prompts as the active popup.
    auto current_prompt = [&] {
        PermissionPromptPopover* prompt = nullptr;
        for (auto* widget : window.findChildren<QWidget*>()) {
            if (auto* candidate = as_if<PermissionPromptPopover>(widget))
                prompt = candidate;
        }
        return prompt;
    };

    // Keep the first answer as if it were already on its way to the Hub when the page navigated.
    WebView::PermissionPromptCallback answer_first_prompt;
    auto show_prompt = AK::move(view.on_request_permission);
    view.on_request_permission = [&](WebView::PermissionPromptRequest const& request, WebView::PermissionPromptCallback answer) {
        answer_first_prompt = AK::move(answer);
        show_prompt(request, [](auto) { FAIL("Withdrawing the prompt should not answer it"); });
    };
    view.load(server.url("127.0.0.1"sv, "/first"sv));
    VERIFY(QTest::qWaitFor([&] { return answer_first_prompt && current_prompt(); }));
    view.on_request_permission = AK::move(show_prompt);
    QPointer first_prompt = current_prompt();

    view.load(server.url("127.0.0.1"sv, "/second"sv));
    VERIFY(QTest::qWaitFor([&] { return !first_prompt && current_prompt(); }));

    // Blocking the first request must not turn a dismissal of the second into a persistent denial.
    answer_first_prompt(Web::Permissions::PromptOutcome::Block);
    QKeyEvent escape(QEvent::KeyPress, Qt::Key_Escape, Qt::NoModifier);
    QApplication::sendEvent(current_prompt(), &escape);
    VERIFY(QTest::qWaitFor([&] { return view.title().utf16_view().starts_with("Result: "_utf16); }));
    EXPECT_EQ(view.title(), "Result: prompt"_utf16);
    window.close();
}
