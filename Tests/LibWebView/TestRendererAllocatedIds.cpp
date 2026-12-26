/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <AK/Random.h>
#include <LibCore/Promise.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/HTML/HistoryOperation.h>
#include <LibWebCommon/HTML/RendererSeed.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalBrowsingContext.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalNavigation.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

namespace {

using Id = Web::HTML::CrossProcessId;
using View = WebView::HeadlessWebView;

WebContentClientStub& stub_of(View& view)
{
    return static_cast<WebContentClientStub&>(view.page().client());
}

Id fresh_id(View& view)
{
    return Test::next_renderer_allocated_id(view.page().client());
}

Utf16String new_navigation_id()
{
    auto uuid = generate_random_uuid();
    return Utf16String::from_utf8_without_validation(uuid.bytes());
}

struct ChildFrameIds {
    Id frame_id;
    Id document_id;
    Id document_state_id;
    Id directive_state_id;
    Id operation_id;
};

ChildFrameIds fresh_child_frame_ids(View& view)
{
    return { fresh_id(view), fresh_id(view), fresh_id(view), fresh_id(view), fresh_id(view) };
}

bool report_child_frame(View& view, ChildFrameIds const& ids, Web::HTML::ReplicatedContainerState container = {})
{
    NonnullRefPtr client = view.page().client();
    auto& traversable = view.traversable();

    Web::HTML::PendingSessionHistoryEntryDescriptor initial_history_entry;
    initial_history_entry.url = URL::about_blank();
    initial_history_entry.document_state.id = ids.document_state_id;
    initial_history_entry.directive_state_id = ids.directive_state_id;
    stub_of(view).did_create_child_frame(view.page().id(), traversable.id(), traversable.active_document().id(), ids.frame_id, move(container), {}, move(initial_history_entry), ids.document_id, ids.operation_id);
    return client->is_open() && traversable.find(ids.frame_id).has_value();
}

bool holds_entry_with_key(WebView::CanonicalTraversable const& traversable, Utf16String const& key)
{
    auto has_key = [&](auto const& entry) { return entry->navigation_api_key == key; };
    if (has_key(traversable.active_session_history_entry()))
        return true;
    if (auto entries = traversable.session_history().get_session_history_entries(traversable); entries.has_value() && any_of(*entries, has_key))
        return true;
    return any_of(traversable.queued_same_document_session_history_entries(traversable), has_key);
}

bool replace_state(View& view, Id operation_id, Id directive_state_id)
{
    auto& traversable = view.traversable();
    auto active_entry = traversable.active_session_history_entry();
    VERIFY(active_entry);
    auto key = new_navigation_id();

    stub_of(view).request_history_operation(view.page().id(), operation_id,
        Web::FinalizeSameDocumentNavigationHistoryOperationParameters {
            .navigable_id = traversable.id(),
            .document_id = traversable.active_document().id(),
            .target_entry = {
                .url = traversable.active_document_url(),
                .document_state_id = active_entry->document_state->id,
                .classic_history_api_state = {},
                .navigation_api_state = {},
                .navigation_api_key = key,
                .navigation_api_id = new_navigation_id(),
                .scroll_restoration_mode = Web::HTML::ScrollRestorationMode::Auto,
                .scroll_position_data = {},
                .directive_state_id = directive_state_id,
                .directive_state_value = {},
            },
            .entry_to_replace = active_entry->identity(),
            .previous_entry_persisted_state = {},
            .history_handling = Web::HTML::HistoryHandlingBehavior::Replace,
            .user_involvement = Web::HTML::UserNavigationInvolvement::None,
            .kind = Web::SameDocumentNavigationKind::URLAndHistoryUpdate,
        });
    return view.page().client().is_open() && holds_entry_with_key(traversable, key);
}

struct JavaScriptURLIds {
    Id operation_id;
    Id document_id;
    Id document_state_id;
    Id directive_state_id;
};

JavaScriptURLIds fresh_javascript_url_ids(View& view)
{
    return { fresh_id(view), fresh_id(view), fresh_id(view), fresh_id(view) };
}

Utf16String start_javascript_url(View& view, WebView::CanonicalNavigable& navigable)
{
    auto navigation_id = new_navigation_id();
    stub_of(view).did_request_navigation_start(view.page().id(), navigable.id(), URL::Parser::basic_parse("javascript:'new document'"sv).release_value(), navigation_id, {});
    return navigation_id;
}

bool finish_javascript_url(View& view, WebView::CanonicalNavigable& navigable, Utf16String const& navigation_id, JavaScriptURLIds const& ids, Optional<Web::HTML::EnvironmentId> environment_id = {})
{
    auto navigation = navigable.navigation_with_id(navigation_id);

    stub_of(view).request_history_operation(view.page().id(), ids.operation_id,
        Web::FinalizeCrossDocumentNavigationHistoryOperationParameters {
            .navigable_id = navigable.id(),
            .javascript_url_history_entry = Web::JavaScriptURLHistoryEntry {
                .initiator_origin = navigable.active_document().origin(),
                .entry_to_replace = navigable.active_session_history_entry()->identity(),
                .document_state_id = ids.document_state_id,
                .navigation_api_key = new_navigation_id(),
                .navigation_api_id = new_navigation_id(),
                .directive_state_id = ids.directive_state_id,
            },
            .navigation_id = navigation_id,
            .user_involvement = Web::HTML::UserNavigationInvolvement::None,
            .environment_id = move(environment_id),
            .document_id = ids.document_id,
        });
    if (!view.page().client().is_open() || !navigation || !navigation->history_entry)
        return false;
    auto const& populated_document = navigation->history_entry->document_state->populated_document;
    return populated_document && populated_document->id() == ids.document_id;
}

bool run_javascript_url(View& view, JavaScriptURLIds const& ids, Optional<Web::HTML::EnvironmentId> environment_id = {})
{
    auto navigation_id = start_javascript_url(view, view.traversable());
    return finish_javascript_url(view, view.traversable(), navigation_id, ids, move(environment_id));
}

}

TEST_CASE(child_frame_ids_are_introduced_in_order)
{
    Test::HeadlessTestEnvironment environment { "TestChildFrameIdsAreIntroducedInOrder"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    auto view = Test::create_view();
    auto earlier = fresh_child_frame_ids(*view);
    auto later = fresh_child_frame_ids(*view);
    EXPECT(report_child_frame(*view, later));
    EXPECT(!report_child_frame(*view, earlier));
    EXPECT(!view->page().client().is_open());

    view = Test::create_view();
    auto ids = fresh_child_frame_ids(*view);
    EXPECT(report_child_frame(*view, ids));
    auto replayed = fresh_child_frame_ids(*view);
    replayed.document_id = ids.document_id;
    EXPECT(!report_child_frame(*view, replayed));
    EXPECT(!view->page().client().is_open());
}

// Script that runs between a same-document navigation's start and its report creates frames, which the process
// introduces first.
TEST_CASE(reentrant_script_introduces_ids_in_order)
{
    Test::HeadlessTestEnvironment environment { "TestReentrantScriptIntroducesIdsInOrder"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    // NB: The navigation API fires no events in a document with an opaque origin.
    Test::PageServer server { [](StringView) { return Test::PageResponse { .body = "<!DOCTYPE html><title>loaded</title>"sv }; } };
    auto view = Test::create_view();
    Utf16String title;
    view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };
    view->load_from_browser_ui(server.url("localhost"sv, "/"sv));
    VERIFY(Test::spin_until([&] { return title == "loaded"sv; }));

    view->run_javascript(R"js(
        const append_frame = () => document.body.append(document.createElement("iframe"));
        navigation.addEventListener("currententrychange", append_frame, { once: true });
        history.pushState(null, "", "#:~:text=pushed");
        navigation.addEventListener("navigate", append_frame, { once: true });
        location.hash = ":~:text=navigated";
        document.title = "done";
    )js"_string);
    EXPECT(Test::spin_until([&] { return title == "done"sv && view->traversable().children().size() == 2; }));
    EXPECT(view->page().client().is_open());
    view->on_title_change = nullptr;
}

TEST_CASE(ids_outside_the_process_namespace_are_misbehavior)
{
    Test::HeadlessTestEnvironment environment { "TestIdsOutsideTheProcessNamespaceAreMisbehavior"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    auto other_process_view = Test::create_view();
    auto expect_misbehavior = [&](Id document_id) {
        auto view = Test::create_view();
        auto ids = fresh_child_frame_ids(*view);
        ids.document_id = document_id;
        EXPECT(!report_child_frame(*view, ids));
        EXPECT(!view->page().client().is_open());
    };
    expect_misbehavior(fresh_id(*other_process_view));
    expect_misbehavior(app->allocate_ui_process_cross_process_id());

    auto view = Test::create_view();
    auto ids = fresh_child_frame_ids(*view);
    ids.document_id = ids.frame_id;
    EXPECT(!report_child_frame(*view, ids));
    EXPECT(!view->page().client().is_open());

    view = Test::create_view();
    EXPECT(!replace_state(*view, app->allocate_ui_process_cross_process_id(), view->traversable().active_session_history_entry()->directive_state_id));
    EXPECT(!view->page().client().is_open());
}

TEST_CASE(javascript_url_ids_are_taken_once)
{
    Test::HeadlessTestEnvironment environment { "TestJavaScriptURLIdsAreTakenOnce"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    auto view = Test::create_view();
    auto ids = fresh_javascript_url_ids(*view);
    EXPECT(run_javascript_url(*view, ids));

    auto replayed = fresh_javascript_url_ids(*view);
    replayed.directive_state_id = ids.document_state_id;
    EXPECT(!run_javascript_url(*view, replayed));
    EXPECT(!view->page().client().is_open());
}

TEST_CASE(same_document_directive_states_are_held_or_new)
{
    Test::HeadlessTestEnvironment environment { "TestSameDocumentDirectiveStatesAreHeldOrNew"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    auto view = Test::create_view();
    EXPECT(replace_state(*view, fresh_id(*view), view->traversable().active_session_history_entry()->directive_state_id));
    EXPECT(replace_state(*view, fresh_id(*view), fresh_id(*view)));

    auto frame_ids = fresh_child_frame_ids(*view);
    EXPECT(report_child_frame(*view, frame_ids));
    EXPECT(!replace_state(*view, fresh_id(*view), frame_ids.directive_state_id));
    EXPECT(view->page().client().is_open());
}

TEST_CASE(initial_about_blank_directive_state_is_held_after_later_ids)
{
    Test::HeadlessTestEnvironment environment { "TestInitialAboutBlankDirectiveStateIsHeldAfterLaterIds"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    auto view = Test::create_view();
    auto& traversable = view->traversable();
    view->run_javascript(R"js(
        document.body.append(document.createElement("iframe"));
        history.pushState(null, "", "#pushed");
    )js"_string);
    EXPECT(Test::spin_until([&] { return traversable.active_session_history_entry()->url.serialize() == "about:blank#pushed"sv; }));
    EXPECT_EQ(traversable.children().size(), 1u);
    EXPECT(view->page().client().is_open());
}

TEST_CASE(child_frames_have_derived_origins_and_environments)
{
    Test::HeadlessTestEnvironment environment { "TestChildFramesHaveDerivedOriginsAndEnvironments"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    auto view = Test::create_view();
    auto const& seed = *view->page().client().renderer_seed();
    auto& traversable = view->traversable();
    auto environment_of = [](WebView::CanonicalDocument const& document) { return document.relevant_global_object().relevant_settings_object().id(); };

    auto ids = fresh_child_frame_ids(*view);
    VERIFY(report_child_frame(*view, ids));
    auto const& document = traversable.find(ids.frame_id)->active_document();
    EXPECT(document.origin().is_same_origin(traversable.active_document().origin()));
    EXPECT(environment_of(document) == Web::HTML::derive_environment_id(seed, ids.document_id));

    auto sandboxed_ids = fresh_child_frame_ids(*view);
    Web::HTML::ReplicatedContainerState container;
    container.element.iframe_sandboxing_flag_set = Web::HTML::SandboxingFlagSet::SandboxedOrigin;
    VERIFY(report_child_frame(*view, sandboxed_ids, move(container)));
    auto const& sandboxed_document = traversable.find(sandboxed_ids.frame_id)->active_document();
    EXPECT(sandboxed_document.origin().is_opaque());
    EXPECT(sandboxed_document.origin().opaque_data().nonce == Web::HTML::derive_sandboxed_origin_nonce(seed, sandboxed_ids.document_id));
    EXPECT(environment_of(sandboxed_document) == Web::HTML::derive_environment_id(seed, sandboxed_ids.document_id));
}

TEST_CASE(javascript_url_other_environment_ids_are_dropped)
{
    Test::HeadlessTestEnvironment environment { "TestJavaScriptURLOtherEnvironmentIdsAreDropped"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    auto view = Test::create_view();
    EXPECT(!run_javascript_url(*view, fresh_javascript_url_ids(*view), Web::HTML::EnvironmentId::generate()));
    EXPECT(view->page().client().is_open());
    EXPECT(!view->traversable().ongoing_navigation_id().has_value());
}

TEST_CASE(javascript_url_in_popup_sandboxed_from_its_origin_is_refused)
{
    Test::HeadlessTestEnvironment environment { "TestJavaScriptURLInSandboxedPopup"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    auto view = Test::create_view();
    auto& traversable = view->traversable();
    traversable.active_browsing_context().set_popup_sandboxing_flag_set(Web::HTML::SandboxingFlagSet::SandboxedOrigin);
    EXPECT(!run_javascript_url(*view, fresh_javascript_url_ids(*view)));
    EXPECT(!traversable.ongoing_navigation_id().has_value());
    EXPECT(view->page().client().is_open());
}

TEST_CASE(javascript_url_in_iframe_sandboxed_from_its_origin_is_refused)
{
    Test::HeadlessTestEnvironment environment { "TestJavaScriptURLInIframeSandboxedFromItsOriginIsRefused"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    auto view = Test::create_view();
    auto& traversable = view->traversable();
    auto accepts_result_with = [&](Web::HTML::SandboxingFlagSet flags) {
        auto ids = fresh_child_frame_ids(*view);
        VERIFY(report_child_frame(*view, ids));
        auto& frame = *traversable.find(ids.frame_id);
        Web::HTML::ReplicatedContainerState container;
        container.element.iframe_sandboxing_flag_set = flags;
        stub_of(*view).did_change_navigable_container_state(view->page().id(), frame.id(), move(container));
        auto navigation_id = start_javascript_url(*view, frame);
        auto navigation = frame.navigation_with_id(navigation_id);
        VERIFY(navigation);
        stub_of(*view).did_change_navigable_container_state(view->page().id(), frame.id(), {});
        VERIFY(!has_flag(frame.container()->element.iframe_sandboxing_flag_set, Web::HTML::SandboxingFlagSet::SandboxedOrigin));
        auto accepted = finish_javascript_url(*view, frame, navigation_id, fresh_javascript_url_ids(*view));
        if (accepted)
            EXPECT_EQ(navigation->history_entry->document_state->populated_document->active_sandboxing_flag_set(), flags);
        return accepted;
    };

    EXPECT(accepts_result_with({}));
    EXPECT(accepts_result_with(Web::HTML::SandboxingFlagSet::SandboxedPointerLock));
    EXPECT(!accepts_result_with(Web::HTML::SandboxingFlagSet::SandboxedOrigin));
    EXPECT(view->page().client().is_open());
}

TEST_CASE(javascript_url_navigation_does_not_replace_a_later_document)
{
    Test::HeadlessTestEnvironment environment { "TestJavaScriptURLNavigationDoesNotReplaceALaterDocument"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    Test::PageServer server { [](StringView path) { return Test::PageResponse { .body = path == "/"sv ? "<!DOCTYPE html><iframe src='/first'></iframe>"sv : "<!DOCTYPE html>"sv }; } };
    auto view = Test::create_view();
    auto& traversable = view->traversable();
    view->load_from_browser_ui(server.url("localhost"sv, "/"sv));
    auto has_loaded = [&](StringView path) {
        return traversable.children().size() == 1 && traversable.children().first()->active_document_url() == server.url("localhost"sv, path);
    };
    VERIFY(Test::spin_until([&] { return has_loaded("/first"sv); }));

    auto& frame = *traversable.children().first();
    auto first = start_javascript_url(*view, frame);
    auto second = start_javascript_url(*view, frame);
    VERIFY(frame.navigation_with_id(first));
    VERIFY(frame.navigation_with_id(second));
    view->run_javascript("const frame = document.querySelector('iframe'); frame.sandbox = 'allow-same-origin'; frame.src = '/second';"_string);
    VERIFY(Test::spin_until([&] { return has_loaded("/second"sv); }));

    // The displaced document's tasks are discarded without reporting a result.
    EXPECT(!frame.navigation_with_id(first));
    EXPECT(!frame.navigation_with_id(second));
    EXPECT(!finish_javascript_url(*view, frame, second, fresh_javascript_url_ids(*view)));
    EXPECT(has_flag(frame.active_document().active_sandboxing_flag_set(), Web::HTML::SandboxingFlagSet::SandboxedNavigation));
    EXPECT(view->page().client().is_open());
}

TEST_CASE(discarding_a_javascript_url_does_not_finish_the_next_load)
{
    Test::HeadlessTestEnvironment environment { "TestDiscardedJavaScriptURLDuringCommit"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    Test::PageServer server { [](StringView path) {
        return Test::PageResponse {
            .body = path == "/second"sv ? "<!DOCTYPE html><img src='/held'>"sv : "<!DOCTYPE html>"sv,
            .hold = path == "/held"sv,
        };
    } };
    auto first = server.url("127.0.0.1"sv, "/first"sv);
    auto second = server.url("127.0.0.1"sv, "/second"sv);
    auto view = Test::create_view();
    auto& traversable = view->traversable();
    bool loaded_first = false;
    view->on_load_finish = [&](auto const& url) { loaded_first |= url == first; };
    view->load_from_browser_ui(first);
    VERIFY(Test::spin_until([&] { return loaded_first; }));

    RefPtr<Core::Promise<Empty>> resume_history;
    traversable.append_history_queue_steps([&](auto done) { resume_history = move(done); });
    VERIFY(Test::spin_until([&] { return !!resume_history; }));

    size_t loads_finished = 0;
    view->on_load_finish = [&](auto const&) { ++loads_finished; };
    view->load_from_browser_ui(second);
    VERIFY(Test::spin_until([&] { return !!traversable.navigation_being_finalized(); }));
    auto navigation_id = start_javascript_url(*view, traversable);
    VERIFY(traversable.navigation_with_id(navigation_id));
    resume_history->resolve({});

    VERIFY(Test::spin_until([&] { return traversable.active_document_url() == second && !server.held_requests_were_cancelled(); }));
    EXPECT(!traversable.navigation_with_id(navigation_id));
    EXPECT(view->is_loading());
    EXPECT_EQ(loads_finished, 0u);

    server.send_held_responses();
    VERIFY(Test::spin_until([&] { return loads_finished > 0; }));
    EXPECT_EQ(loads_finished, 1u);
    EXPECT(!view->is_loading());
    view->on_load_finish = nullptr;
}

// Only a javascript: URL's document that replaces the initial about:blank document reuses its window.
TEST_CASE(javascript_url_window_environment)
{
    Test::HeadlessTestEnvironment environment { "TestJavaScriptURLWindowEnvironment"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    auto view = Test::create_view();
    auto& traversable = view->traversable();
    auto environment_of_active_document = [&] { return traversable.active_document().relevant_global_object().relevant_settings_object().id(); };
    auto run_javascript_url_and_wait = [&](StringView title) {
        auto previous_document_id = traversable.active_document().id();
        view->run_javascript(MUST(String::formatted("location.href = \"javascript:'<title>{}</title>'\"", title)));
        EXPECT(Test::spin_until([&] { return traversable.active_document().id() != previous_document_id; }));
    };

    auto initial_environment_id = environment_of_active_document();
    run_javascript_url_and_wait("reused"sv);
    EXPECT(environment_of_active_document() == initial_environment_id);

    bool loaded = false;
    view->on_load_finish = [&](auto const&) { loaded = true; };
    view->load_from_browser_ui(URL::Parser::basic_parse("data:text/html,<title>loaded</title>"sv).release_value());
    EXPECT(Test::spin_until([&] { return loaded; }));
    view->on_load_finish = {};

    auto loaded_environment_id = environment_of_active_document();
    run_javascript_url_and_wait("new"sv);
    EXPECT(environment_of_active_document() != loaded_environment_id);
    auto const& seed = *view->page().client().renderer_seed();
    EXPECT(environment_of_active_document() == Web::HTML::derive_environment_id(seed, traversable.active_document().id()));
}
