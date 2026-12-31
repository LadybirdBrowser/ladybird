/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonObject.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/CanonicalBrowsingContext.h>
#include <LibWebView/CanonicalBrowsingContextGroup.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalSessionHistoryEntry.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/NavigationLoader.h>

static WebView::NavigationParams navigation_params_for(URL::URL const& url, u16 status = 200)
{
    auto response = Web::Fetch::Infrastructure::Response::create();
    response->set_url_list({ url });
    response->set_status(status);
    WebView::NavigationParams params {
        .request = {},
        .response = move(response),
        .fetch_timing_info = {},
        .coop_enforcement_result = { .url = url, .origin = url.origin(), .opener_policy = {} },
        .reserved_environment = {},
        .origin = url.origin(),
        .policy_container = Web::HTML::PolicyContainer::create(),
        .opener_policy = {},
        .about_base_url = {},
    };
    return params;
}

static bool has_reserved_environment(Web::HTML::DocumentInitialization const& initialization)
{
    auto const* new_window = initialization.window.get_pointer<Web::HTML::NewWindow>();
    return new_window && new_window->has_reserved_environment;
}

static Web::HTML::NavigationDocumentContent html_document()
{
    return Web::HTML::NavigationResponseLoadsADocument { Web::HTML::DocumentLoadingAlgorithm::HTML, "text/html"_string };
}

static Web::HTML::NavigationPopulation populate_document(WebView::NavigationLoader& loader, WebView::CanonicalNavigable& navigable, Web::HTML::NavigationDocumentContent content = html_document(), WebView::NavigationLoader::IsNavigationFailure is_navigation_failure = WebView::NavigationLoader::IsNavigationFailure::No)
{
    auto const& params = loader.choose_the_document(move(content), is_navigation_failure, {}).navigation_params;
    auto [document, initialization] = navigable.create_and_initialize_a_document(params, { 1, 4 });
    loader.did_place_document(*document, move(initialization));
    auto population = loader.take_population();
    VERIFY(population.document.has_value());
    EXPECT_EQ(population.document->initialization.document_id, document->id());
    EXPECT_EQ(population.document->initialization.creation_url, document->creation_url());
    EXPECT(population.document->initialization.origin.is_same_origin(document->origin()));
    EXPECT_EQ(population.document->initialization.environment_id, document->relevant_global_object().relevant_settings_object().id());
    EXPECT(loader.history_entry_updates().ever_populated);
    return population;
}

static Web::HTML::NavigationPopulation populate_document(WebView::NavigationLoader& loader, Web::HTML::NavigationDocumentContent content = html_document(), NonnullRefPtr<WebView::CanonicalDocument> initial_document = WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({ 1, 1 }).document)
{
    auto initial_entry = WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create({ 1, 2 }, initial_document));
    WebView::CanonicalTraversable traversable { { 1, 3 }, initial_entry };
    traversable.set_active_session_history_entry(initial_entry);

    return populate_document(loader, traversable, move(content));
}

TEST_CASE(a_response_without_urls_has_no_response_url)
{
    Web::HTML::NavigationResponseDescriptor response {};
    EXPECT(!response.url().has_value());
}

TEST_CASE(response_document_uses_last_response_url_after_redirects)
{
    auto initial_url = URL::Parser::basic_parse("https://ladybird.org/"sv).release_value();
    auto final_url = URL::Parser::basic_parse("https://example.com/"sv).release_value();
    Web::HTML::NavigationPopulationRequest request {};
    request.history_entry.url = initial_url;
    auto loader = WebView::NavigationLoader::create(move(request));
    auto params = navigation_params_for(initial_url);
    auto response = Web::Fetch::Infrastructure::Response::create();
    response->set_url_list({ initial_url, final_url });
    params.response = move(response);
    WebView::NavigationPopulationResult population_result {
        .navigation_params = move(params),
    };
    loader->did_finish_navigation_params_creation(move(population_result), {});

    auto population = populate_document(*loader);
    EXPECT_EQ(population.document->initialization.creation_url, final_url);
}

TEST_CASE(response_document_keeps_the_opaque_origin_its_navigation_params_were_created_with)
{
    auto url = URL::Parser::basic_parse("https://ladybird.org/"sv).release_value();
    Web::HTML::NavigationPopulationRequest request {};
    request.history_entry.url = url;
    request.target_snapshot_params.sandboxing_flags = Web::HTML::SandboxingFlagSet::SandboxedOrigin;
    auto loader = WebView::NavigationLoader::create(move(request));
    auto origin = URL::Origin::create_opaque();
    auto params = navigation_params_for(url);
    params.origin = origin;
    params.final_sandboxing_flag_set = Web::HTML::SandboxingFlagSet::SandboxedOrigin;
    WebView::NavigationPopulationResult population_result {
        .navigation_params = move(params),
    };
    loader->did_finish_navigation_params_creation(move(population_result), {});

    auto population = populate_document(*loader);
    EXPECT(population.document->initialization.origin.is_same_origin(origin));
}

TEST_CASE(document_initialization_carries_the_reused_window_and_request_values)
{
    using namespace Web::HTML;
    auto initial_document = WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({ 1, 1 }).document;
    auto response_url = URL::Parser::basic_parse("https://ladybird.org/response"sv).release_value();
    auto request_url = URL::Parser::basic_parse("https://ladybird.org/request"sv).release_value();
    NavigationPopulationRequest request {};
    request.history_entry.url = response_url;
    auto loader = WebView::NavigationLoader::create(move(request));

    auto params = navigation_params_for(response_url);
    params.origin = initial_document->origin();
    auto fetch_request = Web::Fetch::Infrastructure::Request::create();
    fetch_request->set_url_list({ request_url });
    fetch_request->set_referrer(response_url);
    fetch_request->set_redirect_count(2);
    fetch_request->set_text_directive_user_activation(true);
    fetch_request->set_browsing_context_group_has_multiple_contexts(true);
    fetch_request->set_cache_mode(HTTP::CacheMode::Reload);
    params.request = move(fetch_request);
    auto reserved_id = EnvironmentId::generate();
    params.reserved_environment = NavigationEnvironmentDescriptor { .id = reserved_id, .creation_url = request_url, .top_level_creation_url = {}, .top_level_origin = {}, .is_secure_context = true };
    loader->did_finish_navigation_params_creation({
                                                      .navigation_params = move(params),
                                                  },
        {});

    auto population = populate_document(*loader, html_document(), initial_document);
    auto const& initialization = population.document->initialization;
    VERIFY(initialization.window.has<ReusedWindow>());
    EXPECT_EQ(initialization.window.get<ReusedWindow>().document_id, initial_document->id());
    EXPECT_EQ(initialization.environment_id, initial_document->relevant_global_object().relevant_settings_object().id());
    EXPECT_NE(initialization.environment_id, reserved_id);
    EXPECT_EQ(initialization.creation_url, request_url);
    EXPECT_EQ(initialization.referrer, Optional<URL::URL> { response_url });
    EXPECT_EQ(initialization.redirect_count, 2u);
    EXPECT(initialization.navigation_cache_mode == HTTP::CacheMode::Reload);
    EXPECT(initialization.text_directive_user_activation);
    EXPECT(initialization.browsing_context_group_has_multiple_contexts);
}

TEST_CASE(origin_agent_cluster_uses_the_reserved_environments_secure_context_flag)
{
    using namespace Web::HTML;
    auto url = URL::Parser::basic_parse("https://example.com/"sv).release_value();

    for (auto is_secure_context : { false, true }) {
        NavigationPopulationRequest request {};
        request.history_entry.url = url;
        auto loader = WebView::NavigationLoader::create(move(request));

        auto params = navigation_params_for(url);
        params.response->header_list()->append({ "Origin-Agent-Cluster"sv, "?1"sv });
        params.reserved_environment = NavigationEnvironmentDescriptor {
            .id = EnvironmentId::generate(),
            .creation_url = url,
            .top_level_creation_url = url,
            .top_level_origin = url.origin(),
            .is_secure_context = is_secure_context,
        };
        loader->did_finish_navigation_params_creation({
                                                          .navigation_params = move(params),
                                                      },
            {});

        auto population = populate_document(*loader);
        EXPECT_EQ(population.document->initialization.agent_cluster_is_origin_keyed, is_secure_context);
    }
}

TEST_CASE(a_sandboxed_blob_does_not_inherit_local_file_access)
{
    using namespace Web::HTML;
    auto url = URL::Parser::basic_parse("blob:null/abc"sv).release_value();
    auto file_origin = URL::Origin::create_an_opaque_origin({}, URL::Origin::OpaqueData::Type::File);
    NavigationPopulationRequest request {};
    request.history_entry.url = url;
    auto loader = WebView::NavigationLoader::create(move(request));
    auto params = navigation_params_for(url);
    params.origin = URL::Origin::create_an_opaque_origin(file_origin);
    loader->did_finish_navigation_params_creation({
                                                      .navigation_params = move(params),
                                                      .blob_url_source = WebView::BlobURLSource { .creator = { file_origin }, .is_local_file_content = true },
                                                  },
        {});
    auto placement = loader->choose_the_document(html_document(), WebView::NavigationLoader::IsNavigationFailure::No, {});
    EXPECT(!placement.is_local_file_blob);
}

TEST_CASE(a_network_error_uses_the_failed_urls_origin_as_its_precursor)
{
    using namespace Web::HTML;
    auto requested = URL::Parser::basic_parse("https://a.example/start"sv).release_value();
    auto failed = URL::Parser::basic_parse("https://b.example/missing"sv).release_value();
    NavigationPopulationRequest request {};
    request.history_entry.url = requested;
    auto loader = WebView::NavigationLoader::create(move(request));
    loader->did_finish_navigation_params_creation({ .navigation_params = NavigationParamsNullOrError { "HTTP error"_utf16 } }, {});

    WebView::DocumentCreator initiator { requested.origin(), WebView::IsolationKey { requested.origin() } };
    auto placement = loader->choose_the_document(NavigationErrorPage { .failed_url = failed, .message = "HTTP error"_utf16 }, WebView::NavigationLoader::IsNavigationFailure::No, initiator);
    EXPECT(!placement.creator.has_value());
    EXPECT(placement.navigation_params.origin.precursor_origin() == failed.origin());
}

TEST_CASE(only_a_blob_pdf_has_a_creator_for_placement)
{
    using namespace Web::HTML;
    auto initiator_origin = URL::Parser::basic_parse("https://initiator.example/"sv)->origin();
    WebView::DocumentCreator initiator { initiator_origin, WebView::IsolationKey { initiator_origin } };
    auto blob_origin = URL::Origin::create_an_opaque_origin({}, URL::Origin::OpaqueData::Type::File);
    WebView::DocumentCreator blob_creator { blob_origin, WebView::IsolationKey { WebView::IsolationKey::LocalFiles {} } };
    for (auto is_blob : { false, true }) {
        auto url = URL::Parser::basic_parse(is_blob ? "blob:null/abc"sv : "https://example.com/file.pdf"sv).release_value();
        NavigationPopulationRequest request {};
        request.history_entry.url = url;
        auto loader = WebView::NavigationLoader::create(move(request));
        WebView::NavigationPopulationResult result { .navigation_params = navigation_params_for(url) };
        if (is_blob) {
            result.navigation_params.get<WebView::NavigationParams>().origin = blob_origin;
            result.blob_url_source = WebView::BlobURLSource { .creator = blob_creator, .is_local_file_content = true };
        }
        loader->did_finish_navigation_params_creation(move(result), {});
        auto placement = loader->choose_the_document(NavigationResponseLoadsADocument { DocumentLoadingAlgorithm::PDF, "application/pdf"_string }, WebView::NavigationLoader::IsNavigationFailure::No, initiator);
        if (is_blob) {
            VERIFY(placement.creator.has_value());
            EXPECT(placement.creator->origin.is_same_origin(blob_origin));
            EXPECT(placement.creator->isolation_key == blob_creator.isolation_key);
            EXPECT(placement.is_local_file_blob);
        } else {
            EXPECT(!placement.is_local_file_blob);
            EXPECT(!placement.creator.has_value());
            EXPECT(placement.navigation_params.origin.precursor_origin() == url.origin());
        }
    }
}

TEST_CASE(a_pdf_viewer_uses_its_own_origin_and_policy_for_placement)
{
    using namespace Web::HTML;
    auto url = URL::Parser::basic_parse("https://example.com/file.pdf"sv).release_value();
    NavigationPopulationRequest request {};
    request.history_entry.url = url;
    request.target_snapshot_params.sandboxing_flags = SandboxingFlagSet::SandboxedDownloads;
    auto loader = WebView::NavigationLoader::create(move(request));

    auto params = navigation_params_for(url);
    params.response->header_list()->append({ "Origin-Agent-Cluster"sv, "?1"sv });
    params.coop_enforcement_result.needs_a_browsing_context_group_switch = true;
    params.opener_policy.value = OpenerPolicyValue::SameOrigin;
    auto policy_container = PolicyContainer::create();
    policy_container->embedder_policy.value = EmbedderPolicyValue::RequireCorp;
    params.policy_container = move(policy_container);
    params.final_sandboxing_flag_set = SandboxingFlagSet::SandboxedOrigin | SandboxingFlagSet::SandboxedDownloads;
    loader->did_finish_navigation_params_creation({
                                                      .navigation_params = move(params),
                                                  },
        {});

    auto population = populate_document(*loader, NavigationResponseLoadsADocument { DocumentLoadingAlgorithm::PDF, "application/pdf"_string });
    auto const& viewer = *population.document;
    EXPECT(viewer.initialization.origin.is_opaque());
    EXPECT_EQ(viewer.policy_container.embedder_policy.value, EmbedderPolicyValue::UnsafeNone);
    EXPECT_EQ(viewer.initialization.creation_url, url);
    EXPECT_EQ(viewer.initialization.sandboxing_flags, SandboxingFlagSet::SandboxedDownloads);
    EXPECT_EQ(viewer.initialization.opener_policy.value, OpenerPolicyValue::UnsafeNone);
    EXPECT(!viewer.initialization.new_browsing_context_group_id.has_value());
    EXPECT(!has_reserved_environment(viewer.initialization));
    EXPECT(viewer.response.headers.is_empty());
    VERIFY(viewer.content.has<NavigationPDFViewer>());
    EXPECT_EQ(viewer.content.get<NavigationPDFViewer>().response.url().value(), url);
    EXPECT(!viewer.content.get<NavigationPDFViewer>().response.headers.is_empty());
    VERIFY(loader->history_entry_updates().origin.has_value());
    EXPECT(loader->history_entry_updates().origin->is_same_origin(viewer.initialization.origin));
}

TEST_CASE(an_unresolved_blob_error_uses_the_initiator_only_for_the_requested_url)
{
    using namespace Web::HTML;
    auto origin = URL::Parser::basic_parse("https://a.example.test/"sv)->origin();
    WebView::DocumentCreator initiator { origin, WebView::IsolationKey { origin } };
    auto failed_url = URL::Parser::basic_parse("blob:https://b.example.test/missing"sv).release_value();
    for (auto redirected : { false, true }) {
        NavigationPopulationRequest request {};
        request.history_entry.url = redirected ? URL::Parser::basic_parse("https://a.example.test/start"sv).release_value() : failed_url;
        auto loader = WebView::NavigationLoader::create(move(request));
        WebView::NavigationPopulationResult result { .navigation_params = NavigationParamsNullOrError { "Missing blob"_utf16 } };
        loader->did_finish_navigation_params_creation(move(result), {});
        auto placement = loader->choose_the_document(NavigationErrorPage { .failed_url = failed_url, .message = "Missing blob"_utf16 }, WebView::NavigationLoader::IsNavigationFailure::No, initiator);
        if (redirected) {
            EXPECT(!placement.creator.has_value());
            EXPECT(!placement.navigation_params.origin.precursor_origin().has_value());
        } else {
            VERIFY(placement.creator.has_value());
            EXPECT(placement.creator->isolation_key == initiator.isolation_key);
            EXPECT(placement.navigation_params.origin.precursor_origin() == origin);
        }
    }
}

TEST_CASE(an_empty_http_error_is_placed_as_an_opaque_about_error_document)
{
    using namespace Web::HTML;
    auto url = URL::Parser::basic_parse("https://example.com/missing"sv).release_value();
    NavigationPopulationRequest request {};
    request.history_entry.url = url;
    request.navigation_id = "navigation"_utf16;
    auto loader = WebView::NavigationLoader::create(move(request));
    loader->did_finish_navigation_params_creation({
                                                      .navigation_params = NavigationParamsNullOrError { "HTTP error: 404 Not Found"_utf16 },
                                                  },
        {});

    auto population = populate_document(*loader, NavigationErrorPage { .failed_url = url, .message = "HTTP error: 404 Not Found"_utf16 });
    auto const& error_document = *population.document;
    EXPECT_EQ(population.navigation_id, Optional<Utf16String> { "navigation"_utf16 });
    EXPECT_EQ(error_document.navigation_id, Optional<Utf16String> { "navigation"_utf16 });
    EXPECT_EQ(error_document.initialization.creation_url, URL::about_error());
    EXPECT(error_document.initialization.origin.is_opaque());
    EXPECT(!has_reserved_environment(error_document.initialization));
    EXPECT(error_document.response.headers.is_empty());
    VERIFY(error_document.content.has<NavigationErrorPage>());
    auto const& error = error_document.content.get<NavigationErrorPage>();
    EXPECT_EQ(error.failed_url, url);
    EXPECT_EQ(loader->request().history_entry.url, url);
}

TEST_CASE(a_handoff_refused_before_adopting_the_response_body_leaves_the_response_end_to_the_loader)
{
    using namespace Web::HTML;
    auto url = URL::Parser::basic_parse("https://example.com/"sv).release_value();
    for (auto refused : { false, true }) {
        NavigationPopulationRequest request {};
        request.history_entry.url = url;
        request.navigation_id = "navigation"_utf16;
        auto loader = WebView::NavigationLoader::create(move(request));
        auto params = navigation_params_for(url);
        params.webdriver_bidi_network_response = JsonObject {};
        loader->did_finish_navigation_params_creation({
                                                          .navigation_params = move(params),
                                                      },
            "context"_string);

        (void)populate_document(*loader);
        if (refused)
            loader->did_refuse_handoff_before_adopting_response_body();
        auto end = loader->take_webdriver_bidi_response_end();
        EXPECT_EQ(end.has_value(), refused);
        if (end.has_value())
            EXPECT_EQ(end->context, "context"sv);
    }
}

TEST_CASE(a_policy_blocked_response_saves_the_request_referrer_and_keeps_the_history_origin)
{
    using namespace Web::HTML;
    auto container = WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({ 1, 1 });
    auto initial_entry = WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create({ 1, 2 }, container.document));
    WebView::CanonicalTraversable traversable { { 1, 3 }, initial_entry };
    traversable.set_active_session_history_entry(initial_entry);
    WebView::CanonicalNavigableContainer embedder {
        .node_document = container.document,
        .element = { .is_in_document_tree = true, .local_name = "iframe"_utf16_fly_string },
        .reported_node_document_policy_container = {},
    };
    auto frame_document = WebView::CanonicalBrowsingContext::create_a_new_browsing_context_and_document(container.document.ptr(), embedder, *container.browsing_context->group(), {}, {}).document;
    auto& frame = traversable.append_child(make<WebView::CanonicalNavigable>(CrossProcessId { 1, 5 }, move(embedder)));
    frame.set_active_session_history_entry(WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create({ 1, 6 }, frame_document)));

    auto url = URL::Parser::basic_parse("https://example.com/"sv).release_value();
    auto referrer = URL::Parser::basic_parse("https://ladybird.org/"sv).release_value();
    auto history_origin = frame_document->origin();
    NavigationPopulationRequest request {};
    request.history_entry.url = url;
    request.history_entry.document_state.origin = history_origin;
    request.navigation_id = "navigation"_utf16;
    auto loader = WebView::NavigationLoader::create(move(request));

    auto params = navigation_params_for(url);
    auto fetch_request = Web::Fetch::Infrastructure::Request::create();
    fetch_request->set_url_list({ url });
    fetch_request->set_referrer(referrer);
    params.request = move(fetch_request);
    params.response->header_list()->append({ "X-Frame-Options"sv, "DENY"sv });
    loader->did_finish_navigation_params_creation({
                                                      .navigation_params = move(params),
                                                  },
        {});

    auto blocked = loader->check_whether_the_response_creates_its_document(frame, [](auto const&, auto const&, auto const&) { });
    VERIFY(blocked.has_value());
    EXPECT(loader->result().navigation_params.has<WebView::NavigationParams>());
    auto population = populate_document(*loader, frame, blocked.release_value(), WebView::NavigationLoader::IsNavigationFailure::Yes);
    EXPECT(population.document->content.has<NavigationErrorPage>());
    EXPECT(!population.document->navigation_id.has_value());
    EXPECT_EQ(population.navigation_id, Optional<Utf16String> { "navigation"_utf16 });

    auto const& updates = loader->history_entry_updates();
    EXPECT(!updates.origin.has_value());
    VERIFY(updates.request_referrer.has_value());
    EXPECT_EQ(updates.request_referrer->get<URL::URL>(), referrer);
}

TEST_CASE(a_no_content_response_keeps_the_entry_and_has_no_document)
{
    using namespace Web::HTML;
    auto url = URL::Parser::basic_parse("https://example.com/no-content"sv).release_value();

    for (auto status : { u16 { 204 }, u16 { 205 } }) {
        NavigationPopulationRequest request {};
        request.history_entry.url = url;
        auto loader = WebView::NavigationLoader::create(move(request));

        auto params = navigation_params_for(url, status);
        loader->did_finish_navigation_params_creation({
                                                          .navigation_params = move(params),
                                                      },
            {});

        auto population = loader->take_population();
        EXPECT(!population.document.has_value());
        EXPECT(!loader->history_entry_updates().ever_populated);
        EXPECT_EQ(loader->request().history_entry.url, url);
    }
}

TEST_CASE(a_redirect_preserves_the_initiators_isolation_key)
{
    auto origin = URL::Parser::basic_parse("https://a.example.test/"sv)->origin();
    auto original = WebView::CanonicalDocumentState::create({ 1, 2 });
    original->initiator = WebView::DocumentCreator { origin, WebView::IsolationKey { origin } };
    auto entry = WebView::CanonicalSessionHistoryEntry::create(original);
    WebView::CanonicalTraversable navigable { { 1, 3 }, entry };

    Web::HTML::HistoryEntryUpdates updates {};
    updates.replacement_document_state = original->descriptor();
    updates.replacement_document_state->id = { 1, 4 };
    updates.replacement_document_state->initiator_origin.clear();
    navigable.apply_history_entry_updates(*entry, updates);

    EXPECT_NE(entry->document_state.ptr(), original.ptr());
    auto const& initiator = entry->document_state->initiator;
    VERIFY(initiator.has_value());
    EXPECT(initiator->origin.is_same_origin(origin));
    EXPECT(initiator->isolation_key == original->initiator->isolation_key);
}

TEST_CASE(reload_activation_preserves_history_fields_population_did_not_change)
{
    auto url = URL::Parser::basic_parse("https://example.test/initial"sv).release_value();
    auto replacement_url = URL::Parser::basic_parse("https://example.test/replaced"sv).release_value();
    auto entry = WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create({ 1, 2 }));
    WebView::CanonicalTraversable navigable { { 1, 3 }, entry };
    Web::HTML::NavigationPopulationRequest request {};
    request.history_entry.url = url;
    auto loader = WebView::NavigationLoader::create(move(request));
    loader->did_finish_navigation_params_creation({
                                                      .navigation_params = navigation_params_for(url),
                                                  },
        {});
    (void)populate_document(*loader);

    // A synchronous history replacement occupied the target slot while the reload was being populated.
    entry->url = replacement_url;
    entry->classic_history_api_state = Web::HTML::storage_serialization_record_for_undefined();
    entry->directive_state_value = "text=replaced"_string;
    navigable.apply_history_entry_updates(*entry, loader->history_entry_updates());
    EXPECT_EQ(entry->url, replacement_url);
    EXPECT_EQ(entry->classic_history_api_state, Web::HTML::storage_serialization_record_for_undefined());
    EXPECT_EQ(entry->directive_state_value, Optional<String> { "text=replaced"_string });
    EXPECT(entry->document_state->ever_populated);
}
