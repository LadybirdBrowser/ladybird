/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/HTML/NavigationPopulationRequest.h>
#include <LibWebCommon/HTML/SerializationRecords.h>
#include <LibWebView/CanonicalBrowsingContext.h>
#include <LibWebView/CanonicalBrowsingContextGroup.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalNavigation.h>
#include <LibWebView/CanonicalSessionHistoryEntry.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CanonicalWindow.h>

static NonnullRefPtr<WebView::CanonicalSessionHistoryEntry> initial_history_entry()
{
    return MUST(WebView::CanonicalSessionHistoryEntry::create_from_descriptor(Web::HTML::create_initial_session_history_entry_descriptor({}, {}, {}, {})));
}

static Web::HTML::NavigationStartRequest start_request_for_testing()
{
    return {
        .document_resource = {},
        .request_referrer_policy = Web::ReferrerPolicy::ReferrerPolicy::EmptyString,
        .initiator_origin = URL::Origin::create_opaque(),
        .initiator_base_url = {},
        .source_snapshot_params = Web::HTML::create_navigation_source_snapshot_without_a_source_document(),
        .target_snapshot_params = {},
        .csp_navigation_type = Web::ContentSecurityPolicy::Directives::NavigationType::Other,
        .history_handling = Web::HTML::HistoryHandlingBehavior::Push,
        .user_involvement = Web::HTML::UserNavigationInvolvement::None,
    };
}

// A navigation whose steps are checking if unloading is canceled, in no page.
static WebView::CanonicalNavigation::Start navigation_for_testing(Utf16String navigation_id, u64 sequence_number = 0, RefPtr<WebView::CanonicalSessionHistoryEntry> history_entry = {})
{
    return {
        .url = URL::about_blank(),
        .navigation_id = navigation_id,
        .sequence_number = sequence_number,
        .state = WebView::CanonicalNavigation::CheckingIfUnloadingIsCanceled { start_request_for_testing() },
        .history_entry = move(history_entry),
    };
}

static URL::Origin origin_for(StringView url)
{
    return URL::Parser::basic_parse(url).value().origin();
}

TEST_CASE(a_navigations_history_entry_starts_with_default_state_and_its_own_key_and_id)
{
    Web::HTML::CrossProcessId navigable_id { 1, 3 };
    auto url = URL::Parser::basic_parse("https://example.com/page"sv).release_value();
    auto first = Web::HTML::create_navigation_population_request(navigable_id, url, "navigation"_utf16, start_request_for_testing(), { 1, 1 }, {});
    auto second = Web::HTML::create_navigation_population_request(navigable_id, url, "navigation"_utf16, start_request_for_testing(), { 1, 2 }, {});
    for (auto const* request : { &first, &second }) {
        EXPECT(request->navigable_id == navigable_id);
        EXPECT(request->navigation_id == "navigation"_utf16);
        auto const& entry = request->history_entry;
        EXPECT(entry.url == url);
        EXPECT(entry.document_state.request_referrer == Web::Fetch::Infrastructure::RequestReferrer::Client);
        EXPECT(entry.classic_history_api_state == Web::HTML::storage_serialization_record_for_null());
        EXPECT(entry.navigation_api_state == Web::HTML::storage_serialization_record_for_undefined());
        EXPECT(entry.directive_state_id == entry.document_state.id);
        EXPECT(!entry.navigation_api_key.is_empty());
        EXPECT_NE(entry.navigation_api_key, entry.navigation_api_id);
    }
    EXPECT_NE(first.history_entry.navigation_api_key, second.history_entry.navigation_api_key);
    EXPECT_NE(first.history_entry.navigation_api_id, second.history_entry.navigation_api_id);
}

TEST_CASE(top_level_browsing_context_is_alone_in_a_new_group)
{
    auto browsing_context = WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({}).browsing_context;
    auto group = browsing_context->group();
    VERIFY(group);

    EXPECT_EQ(group->browsing_context_set().size(), 1u);
    EXPECT(group->browsing_context_set().contains(browsing_context.ptr()));
}

TEST_CASE(auxiliary_browsing_context_joins_the_openers_group)
{
    WebView::CanonicalTraversable opener { {}, initial_history_entry() };
    opener.set_active_session_history_entry(WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create({}, WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({}).document)));

    auto popup_browsing_context = WebView::CanonicalBrowsingContext::create_a_new_auxiliary_browsing_context_and_document(opener, {}, {}).browsing_context;

    EXPECT_EQ(popup_browsing_context->group(), opener.active_browsing_context().group());
    EXPECT_EQ(popup_browsing_context->group()->id(), opener.active_browsing_context().group()->id());
    EXPECT_NE(WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({}).browsing_context->group()->id(), opener.active_browsing_context().group()->id());
    EXPECT_EQ(popup_browsing_context->group()->browsing_context_set().size(), 2u);
    EXPECT(popup_browsing_context->is_auxiliary());
    EXPECT_EQ(popup_browsing_context->opener_browsing_context().ptr(), &opener.active_browsing_context());
}

TEST_CASE(initial_document_of_a_popup_takes_the_popup_sandboxing_flags)
{
    auto opener_origin = URL::Origin::create_opaque();
    WebView::CanonicalTraversable opener { {}, initial_history_entry() };
    opener.set_active_session_history_entry(WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create({}, WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({}, opener_origin).document)));
    EXPECT_EQ(opener.active_document().origin(), opener_origin);

    auto flags = Web::HTML::SandboxingFlagSet::SandboxedScripts | Web::HTML::SandboxingFlagSet::SandboxPropagatesToAuxiliaryBrowsingContexts;
    auto popup = WebView::CanonicalBrowsingContext::create_a_new_auxiliary_browsing_context_and_document(opener, {}, flags);
    EXPECT(popup.browsing_context->popup_sandboxing_flag_set() == flags);
    EXPECT(popup.document->active_sandboxing_flag_set() == flags);
    EXPECT_EQ(popup.document->origin(), opener_origin);

    auto flags_with_origin = flags | Web::HTML::SandboxingFlagSet::SandboxedOrigin;
    auto popup_with_sandboxed_origin = WebView::CanonicalBrowsingContext::create_a_new_auxiliary_browsing_context_and_document(opener, {}, flags_with_origin);
    EXPECT(popup_with_sandboxed_origin.document->active_sandboxing_flag_set() == flags_with_origin);
    EXPECT(popup_with_sandboxed_origin.document->origin().is_opaque());
    EXPECT_NE(popup_with_sandboxed_origin.document->origin(), opener_origin);

    auto noopener_popup = WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({}, {}, {}, flags);
    EXPECT(noopener_popup.document->active_sandboxing_flag_set() == flags);
}

TEST_CASE(child_browsing_context_is_not_in_the_group)
{
    auto top_level = WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({});
    auto top_level_browsing_context = top_level.browsing_context;
    auto group = top_level_browsing_context->group();
    VERIFY(group);

    WebView::CanonicalNavigableContainer embedder { .node_document = top_level.document, .element = {}, .reported_node_document_policy_container = {} };
    auto child_browsing_context = WebView::CanonicalBrowsingContext::create_a_new_browsing_context_and_document(top_level.document.ptr(), embedder, *group, {}, {}).browsing_context;

    EXPECT_EQ(child_browsing_context->group(), nullptr);
    EXPECT_EQ(&child_browsing_context->top_level_browsing_context(), top_level_browsing_context.ptr());
    EXPECT_EQ(group->browsing_context_set().size(), 1u);
}

TEST_CASE(replacing_a_traversables_browsing_context_leaves_its_group)
{
    WebView::CanonicalTraversable traversable { {}, initial_history_entry() };
    traversable.set_active_session_history_entry(WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create({}, WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({}).document)));
    auto* initial_browsing_context = &traversable.active_browsing_context();
    VERIFY(initial_browsing_context->group());
    NonnullRefPtr initial_group = *initial_browsing_context->group();

    auto replacement = WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({});
    traversable.set_active_session_history_entry(WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create({}, replacement.document)));

    EXPECT_EQ(&traversable.active_browsing_context(), replacement.browsing_context.ptr());
    EXPECT(initial_group->browsing_context_set().is_empty());
}

TEST_CASE(removing_a_browsing_context_clears_its_group)
{
    auto browsing_context = WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({}).browsing_context;
    VERIFY(browsing_context->group());
    NonnullRefPtr group = *browsing_context->group();

    group->remove(*browsing_context);

    EXPECT_EQ(browsing_context->group(), nullptr);
    EXPECT(!group->browsing_context_set().contains(browsing_context.ptr()));
}

TEST_CASE(target_snapshot_params_take_the_popup_or_container_sandboxing_flags)
{
    WebView::CanonicalTraversable traversable { {}, initial_history_entry() };
    auto top_level = WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({}, {}, {}, Web::HTML::SandboxingFlagSet::SandboxedPlugins);
    traversable.set_active_session_history_entry(WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create({}, top_level.document)));
    auto popup_flags = Web::HTML::SandboxingFlagSet::SandboxedNavigation | Web::HTML::SandboxingFlagSet::SandboxPropagatesToAuxiliaryBrowsingContexts;
    top_level.browsing_context->set_popup_sandboxing_flag_set(popup_flags);
    EXPECT(traversable.snapshot_target_snapshot_params().sandboxing_flags == popup_flags);

    WebView::CanonicalNavigableContainer embedder {
        .node_document = top_level.document,
        .element = {
            .is_in_document_tree = true,
            .iframe_sandboxing_flag_set = Web::HTML::SandboxingFlagSet::SandboxedForms,
            .local_name = "iframe"_utf16_fly_string,
            .iframe_referrer_policy = Web::ReferrerPolicy::ReferrerPolicy::NoReferrer,
        },
        .reported_node_document_policy_container = {},
    };
    auto frame_document = WebView::CanonicalBrowsingContext::create_a_new_browsing_context_and_document(top_level.document.ptr(), embedder, *top_level.browsing_context->group(), {}, {}).document;
    auto& frame = traversable.append_child(make<WebView::CanonicalNavigable>(Web::HTML::CrossProcessId { 2, 1 }, embedder));
    frame.set_active_session_history_entry(WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create({}, frame_document)));
    frame.set_hosted_state({
        .active_document_is_fully_active = true,
        .is_closing = false,
        .delays_the_load_event_of_its_container = false,
        .compositor_context_id = {},
    });

    auto frame_params = frame.snapshot_target_snapshot_params();
    EXPECT(frame_params.sandboxing_flags == (Web::HTML::SandboxingFlagSet::SandboxedForms | Web::HTML::SandboxingFlagSet::SandboxedPlugins));
    EXPECT(frame_params.iframe_element_referrer_policy == Web::ReferrerPolicy::ReferrerPolicy::NoReferrer);

    // The flags that the page reports of the container's node document are not taken from it.
    auto reported_state = embedder.replicated_state();
    reported_state.element.iframe_sandboxing_flag_set = {};
    reported_state.element.iframe_referrer_policy = Web::ReferrerPolicy::ReferrerPolicy::Origin;
    reported_state.document.active_sandboxing_flag_set = {};
    frame.update_container_state(move(reported_state));
    frame.update_hosted_state({ .active_document_is_fully_active = true, .compositor_context_id = {} });

    frame_params = frame.snapshot_target_snapshot_params();
    EXPECT(frame_params.sandboxing_flags == Web::HTML::SandboxingFlagSet::SandboxedPlugins);
    EXPECT(frame_params.iframe_element_referrer_policy == Web::ReferrerPolicy::ReferrerPolicy::Origin);
    EXPECT(frame.replicated_state()->container.element.iframe_referrer_policy == Web::ReferrerPolicy::ReferrerPolicy::Origin);
}

TEST_CASE(initial_documents_take_the_container_policy_that_the_container_holder_reports)
{
    auto top_level = WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({});
    auto top_level_origin = origin_for("https://top.example/"sv);
    top_level.document->set_origin_for_testing(top_level_origin);

    WebView::CanonicalNavigableContainer embedder {
        .node_document = top_level.document,
        .element = {
            .is_in_document_tree = true,
            .local_name = "iframe"_utf16_fly_string,
            .container_policy = Web::PermissionsPolicy::parse_policy_directive("microphone 'none'"sv, top_level_origin, top_level_origin),
        },
        .reported_node_document_policy_container = {},
    };
    auto frame_document = WebView::CanonicalBrowsingContext::create_a_new_browsing_context_and_document(top_level.document.ptr(), embedder, *top_level.browsing_context->group(), {}, {}).document;

    auto is_enabled = [&](Web::PermissionsPolicy::PolicyControlledFeature feature) {
        return Web::PermissionsPolicy::check_permissions_policy(frame_document->permissions_policy(), feature, frame_document->origin(), frame_document->origin()) == Web::PermissionsPolicy::FeatureValue::Enabled;
    };
    EXPECT(frame_document->origin().is_same_origin(top_level_origin));
    EXPECT(!is_enabled(Web::PermissionsPolicy::PolicyControlledFeature::Microphone));
    EXPECT(is_enabled(Web::PermissionsPolicy::PolicyControlledFeature::Camera));
}

TEST_CASE(browsing_context_group_switch_keeps_the_popup_sandboxing_flags)
{
    auto popup_flags = Web::HTML::SandboxingFlagSet::SandboxedNavigation | Web::HTML::SandboxingFlagSet::SandboxPropagatesToAuxiliaryBrowsingContexts;
    auto flags_of_the_response = Web::HTML::SandboxingFlagSet::SandboxedForms;

    for (auto flags : { popup_flags, Web::HTML::SandboxingFlagSet {} }) {
        WebView::CanonicalTraversable traversable { {}, initial_history_entry() };
        traversable.set_active_session_history_entry(WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create({}, WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({}, {}, {}, flags).document)));

        auto url = URL::Parser::basic_parse("https://ladybird.org/"sv).release_value();
        auto response = Web::Fetch::Infrastructure::Response::create();
        response->set_url_list({ url });
        WebView::NavigationParams navigation_params {
            .request = {},
            .response = move(response),
            .fetch_timing_info = {},
            .coop_enforcement_result = {
                .needs_a_browsing_context_group_switch = true,
                .url = url,
                .origin = url.origin(),
                .opener_policy = {},
            },
            .reserved_environment = {},
            .origin = url.origin(),
            .policy_container = Web::HTML::PolicyContainer::create(),
            .final_sandboxing_flag_set = flags | flags_of_the_response,
            .opener_policy = {},
            .about_base_url = {},
        };
        auto [document, initialization] = traversable.create_and_initialize_a_document(navigation_params, {});

        EXPECT_NE(&document->browsing_context(), &traversable.active_browsing_context());
        EXPECT(document->active_sandboxing_flag_set() == (flags | flags_of_the_response));
        EXPECT(document->browsing_context().popup_sandboxing_flag_set() == flags);
        EXPECT(initialization.popup_sandboxing_flags == flags);
    }
}

TEST_CASE(response_browsing_context_is_activated_only_at_commit)
{
    WebView::CanonicalTraversable traversable { {}, initial_history_entry() };
    traversable.set_active_session_history_entry(WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create({}, WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({}).document)));
    auto* initial_context = &traversable.active_browsing_context();
    auto initial_group = initial_context->group();
    auto destination_url = URL::Parser::basic_parse("https://ladybird.org/"sv).release_value();
    auto response = Web::Fetch::Infrastructure::Response::create();
    response->set_url_list({ destination_url });
    auto destination_document = traversable.create_and_initialize_a_document({
                                                                                 .request = {},
                                                                                 .response = move(response),
                                                                                 .fetch_timing_info = {},
                                                                                 .coop_enforcement_result = {
                                                                                     .needs_a_browsing_context_group_switch = true,
                                                                                     .url = destination_url,
                                                                                     .origin = destination_url.origin(),
                                                                                     .opener_policy = {},
                                                                                 },
                                                                                 .reserved_environment = {},
                                                                                 .origin = destination_url.origin(),
                                                                                 .policy_container = Web::HTML::PolicyContainer::create(),
                                                                                 .opener_policy = {},
                                                                                 .about_base_url = {},
                                                                             },
                                               {})
                                    .document;
    auto* destination_context = &destination_document->browsing_context();
    auto navigation_id = Utf16String::from_utf8("navigation"sv);
    auto abandoned_document_state = WebView::CanonicalDocumentState::create({});
    traversable.set_ongoing_navigation(navigation_for_testing(navigation_id, 0, WebView::CanonicalSessionHistoryEntry::create(abandoned_document_state)));
    traversable.populate_document(traversable.uncommitted_navigation()->history_entry->document_state, destination_document);

    EXPECT_EQ(&traversable.active_browsing_context(), initial_context);
    EXPECT(initial_group->browsing_context_set().contains(initial_context));

    traversable.clear_ongoing_navigation();
    EXPECT(!abandoned_document_state->populated_document);
    EXPECT_EQ(&traversable.active_browsing_context(), initial_context);
    EXPECT(initial_group->browsing_context_set().contains(initial_context));

    auto destination_document_state = WebView::CanonicalDocumentState::create({});
    auto committed_entry = WebView::CanonicalSessionHistoryEntry::create(destination_document_state);
    traversable.set_ongoing_navigation(navigation_for_testing(navigation_id, 0, committed_entry));
    traversable.populate_document(traversable.uncommitted_navigation()->history_entry->document_state, destination_document);
    Web::HTML::HostedNavigableState committed_state {
        .active_document_is_fully_active = true,
        .is_closing = false,
        .delays_the_load_event_of_its_container = false,
        .compositor_context_id = {},
    };
    traversable.did_commit_navigation(*committed_entry, {}, move(committed_state), 1, navigation_id, {});
    EXPECT_EQ(&traversable.active_browsing_context(), destination_context);
    EXPECT(initial_group->browsing_context_set().is_empty());
    EXPECT(!traversable.ongoing_navigation_id().has_value());
}

TEST_CASE(child_navigation_under_a_document_that_switched_groups_uses_its_group)
{
    WebView::CanonicalTraversable traversable { {}, initial_history_entry() };
    traversable.set_active_session_history_entry(WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create({}, WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({}).document)));
    auto displayed_group = traversable.active_browsing_context().group();

    auto destination_url = URL::Parser::basic_parse("https://ladybird.org/"sv).release_value();
    auto response = Web::Fetch::Infrastructure::Response::create();
    response->set_url_list({ destination_url });
    auto destination_document = traversable.create_and_initialize_a_document({
                                                                                 .request = {},
                                                                                 .response = move(response),
                                                                                 .fetch_timing_info = {},
                                                                                 .coop_enforcement_result = {
                                                                                     .needs_a_browsing_context_group_switch = true,
                                                                                     .url = destination_url,
                                                                                     .origin = destination_url.origin(),
                                                                                     .opener_policy = {},
                                                                                 },
                                                                                 .reserved_environment = {},
                                                                                 .origin = destination_url.origin(),
                                                                                 .policy_container = Web::HTML::PolicyContainer::create(),
                                                                                 .opener_policy = {},
                                                                                 .about_base_url = {},
                                                                             },
                                               {})
                                    .document;
    auto destination_group = destination_document->browsing_context().group();
    VERIFY(destination_group && destination_group != displayed_group);

    // The destination document's frames are created once it is activated.
    auto navigation_id = Utf16String::from_utf8("navigation"sv);
    auto destination_document_state = WebView::CanonicalDocumentState::create({});
    traversable.set_ongoing_navigation(navigation_for_testing(navigation_id, 0, WebView::CanonicalSessionHistoryEntry::create(destination_document_state)));
    traversable.populate_document(traversable.uncommitted_navigation()->history_entry->document_state, destination_document);
    Web::HTML::HostedNavigableState committed_state {
        .active_document_is_fully_active = true,
        .is_closing = false,
        .delays_the_load_event_of_its_container = false,
        .compositor_context_id = {},
    };
    traversable.did_commit_navigation(*WebView::CanonicalSessionHistoryEntry::create(destination_document_state), {}, move(committed_state), 1, navigation_id, {});

    WebView::CanonicalNavigableContainer embedder { .node_document = destination_document, .element = {}, .reported_node_document_policy_container = {} };
    auto frame_document = WebView::CanonicalBrowsingContext::create_a_new_browsing_context_and_document(destination_document.ptr(), embedder, *destination_group, {}, {}).document;
    auto& frame = traversable.append_child(make<WebView::CanonicalNavigable>(Web::HTML::CrossProcessId { 2, 1 }, move(embedder)));
    frame.set_active_session_history_entry(WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create({}, frame_document)));

    auto frame_url = URL::Parser::basic_parse("https://example.org/"sv).release_value();
    auto frame_response = Web::Fetch::Infrastructure::Response::create();
    frame_response->set_url_list({ frame_url });
    auto document = frame.create_and_initialize_a_document({
                                                               .request = {},
                                                               .response = move(frame_response),
                                                               .fetch_timing_info = {},
                                                               .coop_enforcement_result = {
                                                                   .needs_a_browsing_context_group_switch = false,
                                                                   .url = frame_url,
                                                                   .origin = frame_url.origin(),
                                                                   .opener_policy = {},
                                                               },
                                                               .reserved_environment = {},
                                                               .origin = frame_url.origin(),
                                                               .policy_container = Web::HTML::PolicyContainer::create(),
                                                               .opener_policy = {},
                                                               .about_base_url = {},
                                                           },
                             {})
                        .document;

    EXPECT_EQ(&document->relevant_global_object().agent(), destination_group->obtain_similar_origin_window_agent(frame_url.origin(), false).ptr());
}

TEST_CASE(clearing_a_navigation_abandons_only_the_document_populated_for_it)
{
    WebView::CanonicalTraversable traversable { {}, initial_history_entry() };
    auto make_document = [] { return WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({}).document; };
    traversable.set_active_session_history_entry(WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create({}, make_document())));

    // A document a history job populated outlives a navigation admitted and cleared meanwhile.
    auto job_document = make_document();
    auto job_document_state = WebView::CanonicalDocumentState::create({});
    traversable.populate_document(job_document_state, job_document);
    traversable.set_ongoing_navigation(navigation_for_testing(Utf16String::from_utf8("navigation"sv)));
    traversable.clear_ongoing_navigation();
    EXPECT_EQ(job_document_state->populated_document.ptr(), job_document.ptr());

    // A document populated for a navigation goes with it.
    auto navigation_id = Utf16String::from_utf8("navigation"sv);
    auto navigation_document_state = WebView::CanonicalDocumentState::create({});
    traversable.set_ongoing_navigation(navigation_for_testing(navigation_id, 0, WebView::CanonicalSessionHistoryEntry::create(navigation_document_state)));
    auto navigation_document = make_document();
    traversable.populate_document(traversable.uncommitted_navigation()->history_entry->document_state, navigation_document);
    EXPECT_EQ(navigation_document_state->populated_document.ptr(), navigation_document.ptr());
    traversable.clear_ongoing_navigation();
    EXPECT(!navigation_document_state->populated_document);
    EXPECT_EQ(job_document_state->populated_document.ptr(), job_document.ptr());
}

TEST_CASE(document_claimed_by_a_history_job_outlives_a_newer_navigation)
{
    WebView::CanonicalTraversable traversable { {}, initial_history_entry() };
    auto make_document = [] { return WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({}).document; };
    traversable.set_active_session_history_entry(WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create({}, make_document())));

    // A history job populated a document for its entry.
    auto claimed_navigation_id = Utf16String::from_utf8("claimed"sv);
    auto claimed_document_state = WebView::CanonicalDocumentState::create({});
    auto claimed_document = make_document();
    traversable.populate_document(claimed_document_state, claimed_document);

    // A newer navigation starts before the claimed document is activated, and populates its own.
    auto newer_document_state = WebView::CanonicalDocumentState::create({});
    traversable.set_ongoing_navigation(navigation_for_testing(Utf16String::from_utf8("newer"sv), 0, WebView::CanonicalSessionHistoryEntry::create(newer_document_state)));
    auto newer_document = make_document();
    traversable.populate_document(traversable.uncommitted_navigation()->history_entry->document_state, newer_document);
    EXPECT_EQ(claimed_document_state->populated_document.ptr(), claimed_document.ptr());

    Web::HTML::HostedNavigableState committed_state {
        .active_document_is_fully_active = true,
        .is_closing = false,
        .delays_the_load_event_of_its_container = false,
        .compositor_context_id = {},
    };
    traversable.did_commit_navigation(*WebView::CanonicalSessionHistoryEntry::create(claimed_document_state), {}, move(committed_state), 1, claimed_navigation_id, {});
    EXPECT_EQ(&traversable.active_document(), claimed_document.ptr());
    EXPECT(!claimed_document_state->populated_document);
    EXPECT_EQ(newer_document_state->populated_document.ptr(), newer_document.ptr());
    EXPECT(traversable.ongoing_navigation_id().has_value());
}

TEST_CASE(populated_document_replaces_tracked_load_when_document_state_is_reused)
{
    WebView::CanonicalTraversable traversable { {}, initial_history_entry() };
    auto entry = WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create(Web::HTML::CrossProcessId { 1, 1 }, WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({}).document));
    entry->navigation_api_id = Utf16String::from_utf8("entry"sv);
    traversable.set_active_session_history_entry(entry);
    auto navigation_id = Utf16String::from_utf8("reload"sv);
    traversable.set_ongoing_navigation(navigation_for_testing(navigation_id));
    traversable.populate_document(entry->document_state, WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({}).document);
    auto destination_url = URL::Parser::basic_parse("https://ladybird.org/redirected"sv).release_value();

    Web::HTML::HostedNavigableState committed_state {
        .active_document_is_fully_active = true,
        .is_closing = false,
        .delays_the_load_event_of_its_container = false,
        .compositor_context_id = {},
    };
    traversable.did_commit_navigation(*entry, {}, move(committed_state), 1, navigation_id, {});

    EXPECT_EQ(traversable.active_document_load().navigation_id, navigation_id);
}

TEST_CASE(same_document_traversal_commits_only_navigations_admitted_before_it)
{
    WebView::CanonicalTraversable traversable { {}, initial_history_entry() };
    auto entry = WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create(Web::HTML::CrossProcessId { 1, 1 }, WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({}).document));
    traversable.set_active_session_history_entry(entry);
    auto committed_state = [] {
        return Web::HTML::HostedNavigableState {
            .active_document_is_fully_active = true,
            .is_closing = false,
            .delays_the_load_event_of_its_container = false,
            .compositor_context_id = {},
        };
    };

    // A navigation admitted after the traversal was requested goes on past the traversal's activation.
    traversable.set_ongoing_navigation(navigation_for_testing(Utf16String::from_utf8("newer"sv), 2));
    traversable.did_commit_navigation(*entry, {}, committed_state(), 1, {}, {});
    EXPECT(traversable.ongoing_navigation_id().has_value());

    // One admitted before it does not.
    traversable.did_commit_navigation(*entry, {}, committed_state(), 3, {}, {});
    EXPECT(!traversable.ongoing_navigation_id().has_value());
}

TEST_CASE(site_keyed_agent_clusters)
{
    auto group = WebView::CanonicalBrowsingContextGroup::create();
    auto first_origin = origin_for("https://a.ladybird.org"sv);
    auto second_origin = origin_for("https://b.ladybird.org"sv);

    auto first_agent = group->obtain_similar_origin_window_agent(first_origin, false);
    auto second_agent = group->obtain_similar_origin_window_agent(second_origin, false);

    EXPECT_EQ(first_agent.ptr(), second_agent.ptr());
}

TEST_CASE(origin_keyed_agent_clusters)
{
    auto group = WebView::CanonicalBrowsingContextGroup::create();
    auto first_origin = origin_for("https://a.ladybird.org"sv);
    auto second_origin = origin_for("https://b.ladybird.org"sv);

    auto origin_keyed_agent = group->obtain_similar_origin_window_agent(first_origin, true);
    auto site_keyed_agent = group->obtain_similar_origin_window_agent(second_origin, false);

    EXPECT_NE(origin_keyed_agent.ptr(), site_keyed_agent.ptr());

    // The first decision for an origin is permanent within a browsing context group.
    auto first_origin_again = group->obtain_similar_origin_window_agent(first_origin, false);
    EXPECT_EQ(origin_keyed_agent.ptr(), first_origin_again.ptr());
}

TEST_CASE(an_extension_gets_a_new_agent_when_it_loads_again)
{
    auto origin = origin_for("moz-extension://c0ffee00-0000-4000-8000-000000000001/"sv);
    auto other_origin = origin_for("https://example.com/"sv);
    for (auto requests_oac : { false, true }) {
        auto top_level = WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({});
        auto group = top_level.browsing_context->group();
        auto previous = group->obtain_similar_origin_window_agent(origin, requests_oac);
        auto other = group->obtain_similar_origin_window_agent(other_origin, false);

        WebView::CanonicalBrowsingContextGroup::extension_did_unload(origin);
        EXPECT(!group->similar_origin_window_agent_for(origin));
        EXPECT_EQ(group->similar_origin_window_agent_for(other_origin).ptr(), other.ptr());
        auto next = group->obtain_similar_origin_window_agent(origin, requests_oac);
        EXPECT_NE(next.ptr(), previous.ptr());
    }
}

TEST_CASE(cross_origin_isolated_group_keys_agent_clusters_by_origin)
{
    auto group = WebView::CanonicalBrowsingContextGroup::create();
    group->set_cross_origin_isolation_mode(Web::HTML::CrossOriginIsolationMode::Concrete);
    auto first_origin = origin_for("https://a.ladybird.org"sv);
    auto second_origin = origin_for("https://b.ladybird.org"sv);

    auto first_agent = group->obtain_similar_origin_window_agent(first_origin, false);
    auto second_agent = group->obtain_similar_origin_window_agent(second_origin, false);

    EXPECT_NE(first_agent.ptr(), second_agent.ptr());
    EXPECT_EQ(group->similar_origin_window_agent_for(first_origin).ptr(), first_agent.ptr());
}

static NonnullRefPtr<WebView::CanonicalDocument> navigate_to_a_new_group(WebView::CanonicalTraversable& traversable, Web::HTML::OpenerPolicyValue coop_value)
{
    auto destination_url = URL::Parser::basic_parse("https://a.ladybird.org/"sv).release_value();
    Web::HTML::OpenerPolicy opener_policy;
    opener_policy.value = coop_value;
    auto response = Web::Fetch::Infrastructure::Response::create();
    response->set_url_list({ destination_url });
    auto document = traversable.create_and_initialize_a_document({
                                                                     .request = {},
                                                                     .response = move(response),
                                                                     .fetch_timing_info = {},
                                                                     .coop_enforcement_result = {
                                                                         .needs_a_browsing_context_group_switch = true,
                                                                         .url = destination_url,
                                                                         .origin = destination_url.origin(),
                                                                         .opener_policy = opener_policy,
                                                                     },
                                                                     .reserved_environment = {},
                                                                     .origin = destination_url.origin(),
                                                                     .policy_container = Web::HTML::PolicyContainer::create(),
                                                                     .opener_policy = opener_policy,
                                                                     .about_base_url = {},
                                                                 },
                                   {})
                        .document;
    return document;
}

TEST_CASE(same_origin_plus_coep_response_isolates_its_new_group)
{
    WebView::CanonicalTraversable traversable { {}, initial_history_entry() };
    traversable.set_active_session_history_entry(WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create({}, WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({}).document)));
    auto document = navigate_to_a_new_group(traversable, Web::HTML::OpenerPolicyValue::SameOriginPlusCOEP);
    auto group = document->browsing_context().group();

    EXPECT_NE(group.ptr(), traversable.active_browsing_context().group().ptr());
    EXPECT(group->cross_origin_isolation_mode() == Web::HTML::CrossOriginIsolationMode::Concrete);
    EXPECT_EQ(group->obtain_similar_origin_window_agent(document->origin(), false).ptr(), &document->relevant_global_object().agent());
    EXPECT_NE(group->obtain_similar_origin_window_agent(origin_for("https://b.ladybird.org"sv), false).ptr(), &document->relevant_global_object().agent());
}

TEST_CASE(same_origin_response_leaves_its_new_group_unisolated)
{
    WebView::CanonicalTraversable traversable { {}, initial_history_entry() };
    traversable.set_active_session_history_entry(WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create({}, WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({}).document)));
    auto document = navigate_to_a_new_group(traversable, Web::HTML::OpenerPolicyValue::SameOrigin);
    auto group = document->browsing_context().group();

    EXPECT_NE(group.ptr(), traversable.active_browsing_context().group().ptr());
    EXPECT(group->cross_origin_isolation_mode() == Web::HTML::CrossOriginIsolationMode::None);
    EXPECT_EQ(group->obtain_similar_origin_window_agent(origin_for("https://b.ladybird.org"sv), false).ptr(), &document->relevant_global_object().agent());
}

TEST_CASE(historical_site_key_cannot_be_changed_by_a_later_oac_request)
{
    auto group = WebView::CanonicalBrowsingContextGroup::create();
    auto origin = origin_for("https://a.ladybird.org"sv);

    auto site_keyed_agent = group->obtain_similar_origin_window_agent(origin, false);
    auto agent_after_oac_request = group->obtain_similar_origin_window_agent(origin, true);

    EXPECT_EQ(site_keyed_agent.ptr(), agent_after_oac_request.ptr());
}

TEST_CASE(opaque_origins_have_distinct_agent_clusters)
{
    auto group = WebView::CanonicalBrowsingContextGroup::create();
    auto first_origin = URL::Origin::create_opaque();
    auto second_origin = URL::Origin::create_opaque();

    auto first_agent = group->obtain_similar_origin_window_agent(first_origin, false);
    auto first_agent_again = group->obtain_similar_origin_window_agent(first_origin, false);
    auto second_agent = group->obtain_similar_origin_window_agent(second_origin, false);

    EXPECT_EQ(first_agent.ptr(), first_agent_again.ptr());
    EXPECT_NE(first_agent.ptr(), second_agent.ptr());
}
