/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <LibTest/TestCase.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/WorkerAgentManager.h>

namespace {

Test::PageResponse respond_with_page(StringView path)
{
    if (path == "/worker.js"sv)
        return { .content_type = "text/javascript"sv, .body = "postMessage('running');"sv };
    return { .body = "<!DOCTYPE html><title>loaded</title>"sv };
}

Optional<bool> worker_has_cross_site_ancestor(StringView scheme)
{
    Optional<bool> has_cross_site_ancestor;
    WebView::WorkerAgentManager::the().for_each_agent_environment([&](auto&, WebView::CanonicalWorkerEnvironmentSettingsObject const& settings, auto const*, auto) {
        if (settings.creation_url().has_value() && settings.creation_url()->scheme() == scheme)
            has_cross_site_ancestor = settings.has_cross_site_ancestor();
    });
    return has_cross_site_ancestor;
}

}

TEST_CASE(data_url_worker_has_a_cross_site_ancestor)
{
    Test::HeadlessTestEnvironment environment { "TestWorkerSettings"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    Test::PageServer server { respond_with_page };

    auto view = Test::create_view();
    Utf16String title;
    view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };
    view->load_from_browser_ui(server.url("localhost"sv, "/"sv));
    VERIFY(Test::spin_until([&] { return title == "loaded"sv; }));

    view->run_javascript(R"js(
        let running = 0;
        for (const url of ["/worker.js", "data:text/javascript,postMessage('running');"]) {
            new Worker(url).onmessage = () => {
                if (++running === 2)
                    document.title = "running";
            };
        }
    )js"_string);
    EXPECT(Test::spin_until([&] { return title == "running"sv; }));
    view->on_title_change = nullptr;

    EXPECT_EQ(worker_has_cross_site_ancestor("http"sv), false);
    EXPECT_EQ(worker_has_cross_site_ancestor("data"sv), true);
}
