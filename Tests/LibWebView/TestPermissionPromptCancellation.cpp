/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/LexicalPath.h>
#include <LibCore/EventLoop.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>

using Web::Permissions::PermissionName;
using Web::Permissions::PromptOutcome;

TEST_CASE(navigation_withdraws_all_permission_prompts_before_notifying_waiters)
{
    Test::HeadlessTestEnvironment environment { "TestPermissionPromptCancellation"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    size_t loads_finished = 0;
    size_t ignored = 0;
    Vector<PermissionName> withdrawn;
    Optional<PromptOutcome> new_answer;
    auto view = WebView::HeadlessWebView::create(move(theme), { 800, 600 });
    view->on_load_finish = [&](auto const&) { ++loads_finished; };
    Core::EventLoop::current().spin_until([&] { return loads_finished == 1; });

    auto origin = URL::Parser::basic_parse("https://example.com"sv)->origin();
    WebView::PermissionPromptRequest notifications { PermissionName::Notifications, origin };
    WebView::PermissionPromptRequest location { PermissionName::Geolocation, origin };
    view->on_cancel_permission_prompts = [&](ReadonlySpan<WebView::PermissionPromptRequest> requests) {
        EXPECT_EQ(ignored, 0u);
        for (auto const& request : requests)
            withdrawn.append(request.name);
    };

    auto ask = [&](WebView::PermissionPromptRequest const& request) {
        view->request_permission_prompt(request, [&](PromptOutcome outcome) {
            EXPECT_EQ(outcome, PromptOutcome::Ignored);
            EXPECT_EQ(withdrawn.size(), 2u);
            if (++ignored == 1) {
                // A waiter may synchronously request the same permission for the new document.
                view->set_next_permission_prompt_outcome_for_testing(notifications.name, PromptOutcome::Dismissed, true);
                view->request_permission_prompt(notifications, [&](PromptOutcome answer) { new_answer = answer; });
            }
        });
    };
    view->set_next_permission_prompt_outcome_for_testing(notifications.name, PromptOutcome::Block, true);
    ask(notifications);
    ask(notifications);
    view->set_next_permission_prompt_outcome_for_testing(location.name, PromptOutcome::Block, true);
    ask(location);

    view->load_html("<title>Next</title>"sv);
    Core::EventLoop::current().spin_until([&] { return loads_finished == 2; });
    EXPECT_EQ(ignored, 3u);
    EXPECT_EQ(withdrawn, (Vector<PermissionName> { location.name, notifications.name }));
    EXPECT(!new_answer.has_value());
    view->release_held_permission_prompt_for_testing(1);
    EXPECT(new_answer == PromptOutcome::Dismissed);
}
