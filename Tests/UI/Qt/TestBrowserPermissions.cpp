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
#include <UI/Qt/WebContentView.h>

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
