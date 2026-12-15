/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/LexicalPath.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibWebView/Application.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>

namespace {

class TestApplication : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(TestApplication)

public:
    explicit TestApplication(Optional<ByteString> ladybird_binary_path)
        : Test::HeadlessApplication(move(ladybird_binary_path))
    {
    }
};

}

TEST_CASE(a_tab_whose_process_cannot_be_launched_fails_to_open)
{
    Test::HeadlessTestEnvironment environment { "TestTabOpenFailure"sv };

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    // A private tab always launches a process of its own, rather than taking the spare one.
    app->clear_helper_executables_for_testing();
    WebView::set_helper_process_directory_for_testing("/nonexistent"sv);
    auto failed_view = WebView::HeadlessWebView::try_create(theme, { 800, 600 }, WebView::IsPrivate::Yes);
    WebView::set_helper_process_directory_for_testing({});
    EXPECT(failed_view.is_error());

    auto view = TRY_OR_FAIL(WebView::HeadlessWebView::try_create(theme, { 800, 600 }, WebView::IsPrivate::Yes));
    EXPECT(view->page().is_open());

    outln("PASS: a tab whose WebContent process cannot be launched fails to open, and the browser keeps running");
}
