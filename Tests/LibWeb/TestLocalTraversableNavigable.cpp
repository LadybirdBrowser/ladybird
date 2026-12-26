/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "FetchTestDocument.h"
#include <LibCore/EventLoop.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/HistoryExecutor.h>

TEST_CASE(sandboxed_popup_takes_the_origin_its_owner_determined)
{
    install_font_plugin();
    auto opener = create_test_document();

    auto initial_history_entry = Web::HTML::create_initial_session_history_entry_descriptor({ 2, 1 }, { 2, 2 }, {}, {});
    auto origin = URL::Origin::create_opaque();
    initial_history_entry.document_state.origin = origin;

    auto& page = Web::Bindings::create_a_window_for_testing().relevant_settings_object().page();
    auto popup = Web::HTML::LocalTraversableNavigable::create_a_new_top_level_traversable(page, opener->browsing_context(), move(initial_history_entry), {}, {}, Web::HTML::SandboxingFlagSet::SandboxedOrigin);
    page.set_top_level_traversable(popup);

    EXPECT_EQ(popup->active_document()->origin(), origin);
}

TEST_CASE(document_activation_does_not_cancel_a_newer_navigation_during_beforeunload)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    auto document = create_test_document();
    auto& navigable = *document->navigable();
    auto& page = document->page();
    auto navigation_id = "next"_utf16;
    navigable.adopt_navigation_started_in_ui_process(navigation_id);

    using Result = Web::HTML::CheckIfUnloadingIsCanceledResult;
    struct UnloadCheck : RefCounted<UnloadCheck> {
        GC_HOLDS_NO_CELL_EDGES;
        Optional<Result> result;
    };
    auto check = make_ref_counted<UnloadCheck>();
    page.history_executor().run_ui_beforeunload_check(page.client().allocate_cross_process_id(), { document->id() }, navigation_id, {}, {}, Web::HTML::UnloadPromptShown::No,
        GC::create_function(document->heap(), GC::captures(check), [](auto& check, Result status, Web::HTML::UnloadPromptShown) {
            check->result = status;
        }));

    auto& window = *document->window();
    auto replacement = Web::DOM::Document::create(page, window);
    replacement->set_browsing_context(document->browsing_context());
    replacement->set_window(window);
    window.set_associated_document(replacement);
    navigable.set_active_document(replacement);

    Web::HTML::main_thread_event_loop().spin_until(GC::create_function(document->heap(), GC::captures(check), [](auto& check) { return check->result.has_value(); }));
    EXPECT_EQ(check->result.value(), Result::Continue);
}

TEST_CASE(javascript_url_for_a_previous_document_leaves_the_new_navigation_alone)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    auto document = create_test_document();
    auto& navigable = *document->navigable();

    auto& window = *document->window();
    auto replacement = Web::DOM::Document::create(document->page(), window);
    replacement->set_browsing_context(document->browsing_context());
    replacement->set_window(window);
    replacement->set_id(document->page().client().allocate_cross_process_id());
    replacement->set_origin(document->origin());
    window.set_associated_document(replacement);
    navigable.set_active_document(replacement);
    navigable.adopt_navigation_started_in_ui_process("next"_utf16);

    auto url = URL::Parser::basic_parse("javascript:void(0)"sv).release_value();
    navigable.navigate_to_a_javascript_url_from_ui_process({ document->id(), {} }, url, Web::HTML::HistoryHandlingBehavior::Replace, document->origin(), Web::HTML::create_navigation_source_snapshot_without_a_source_document(), Web::HTML::UserNavigationInvolvement::BrowserUI, Web::ContentSecurityPolicy::Directives::NavigationType::Other, "previous"_utf16);
    EXPECT(navigable.ongoing_navigation() == "next"_utf16);
}
