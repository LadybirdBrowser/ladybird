/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/CanonicalBrowsingContext.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalSessionHistoryEntry.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/NavigationLoader.h>

static Web::HTML::NavigationParamsDescriptor navigation_params_for(URL::URL const& url)
{
    return {
        .id = {},
        .navigable_id = {},
        .request = {},
        .response = {},
        .fetch_timing_info = {},
        .coop_enforcement_result = { .url = url, .origin = url.origin(), .opener_policy = {} },
        .reserved_environment = {},
        .origin = url.origin(),
        .policy_container = {},
        .opener_policy = {},
        .about_base_url = {},
        .agent_cluster_id = {},
        .new_browsing_context_group_id = {},
    };
}

static Web::HTML::NavigationPopulation populate_document(WebView::NavigationLoader& loader, WebView::NavigationLoader::ResponseDocument placement)
{
    auto initial_document = WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({ 1, 1 }).document;
    auto initial_entry = WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create({ 1, 2 }, initial_document));
    WebView::CanonicalTraversable traversable { { 1, 3 }, initial_entry };
    traversable.set_active_session_history_entry(initial_entry);

    placement.document_id = { 1, 4 };
    auto document = traversable.create_and_initialize_a_document(placement);
    loader.set_document(*document, traversable);
    auto population = loader.take_population();
    VERIFY(population.document.has_value());
    EXPECT_EQ(population.document->document_id, document->id());
    EXPECT(population.document->params.origin.is_same_origin(document->origin()));
    EXPECT(population.history_entry.document_state.ever_populated);
    return population;
}

TEST_CASE(response_document_uses_history_entry_url_when_response_url_list_is_empty)
{
    auto url = URL::Parser::basic_parse("https://ladybird.org/"sv).release_value();
    Web::HTML::NavigationPopulationRequest request {};
    request.history_entry.url = url;
    auto loader = WebView::NavigationLoader::create(move(request));
    Web::HTML::NavigationPopulationResult population_result {
        .navigation_params = navigation_params_for(url),
        .redirected_url = {},
        .classic_history_api_state = {},
        .replacement_document_state = {},
        .response_handling = Web::HTML::NavigationResponseLoadsADocument { Web::HTML::DocumentLoadingAlgorithm::HTML, "text/html"_string },
    };
    loader->did_finish_navigation_params_creation(move(population_result), {});

    auto document = loader->response_document();
    EXPECT(document.has_value());
    if (document.has_value())
        EXPECT_EQ(document->response_url, url);
}

TEST_CASE(response_document_uses_last_response_url_after_redirects)
{
    auto initial_url = URL::Parser::basic_parse("https://ladybird.org/"sv).release_value();
    auto final_url = URL::Parser::basic_parse("https://example.com/"sv).release_value();
    Web::HTML::NavigationPopulationRequest request {};
    request.history_entry.url = initial_url;
    auto loader = WebView::NavigationLoader::create(move(request));
    auto params = navigation_params_for(initial_url);
    params.response.url_list = { initial_url, final_url };
    Web::HTML::NavigationPopulationResult population_result {
        .navigation_params = move(params),
        .redirected_url = {},
        .classic_history_api_state = {},
        .replacement_document_state = {},
        .response_handling = Web::HTML::NavigationResponseLoadsADocument { Web::HTML::DocumentLoadingAlgorithm::HTML, "text/html"_string },
    };
    loader->did_finish_navigation_params_creation(move(population_result), {});

    auto document = loader->response_document();
    EXPECT(document.has_value());
    if (document.has_value())
        EXPECT_EQ(document->response_url, final_url);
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
    Web::HTML::NavigationPopulationResult population_result {
        .navigation_params = move(params),
        .redirected_url = {},
        .classic_history_api_state = {},
        .replacement_document_state = {},
        .response_handling = Web::HTML::NavigationResponseLoadsADocument { Web::HTML::DocumentLoadingAlgorithm::HTML, "text/html"_string },
    };
    loader->did_finish_navigation_params_creation(move(population_result), {});

    auto document = loader->response_document();
    EXPECT(document.has_value());
    if (document.has_value())
        EXPECT(document->origin.is_same_origin(origin));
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
    params.response.url_list = { url };
    params.response.headers.append({ "Origin-Agent-Cluster"sv, "?1"sv });
    params.coop_enforcement_result.needs_a_browsing_context_group_switch = true;
    params.opener_policy.value = OpenerPolicyValue::SameOrigin;
    params.policy_container.embedder_policy.value = EmbedderPolicyValue::RequireCorp;
    params.final_sandboxing_flag_set = SandboxingFlagSet::SandboxedOrigin | SandboxingFlagSet::SandboxedDownloads;
    loader->did_finish_navigation_params_creation({
                                                      .navigation_params = move(params),
                                                      .redirected_url = {},
                                                      .classic_history_api_state = {},
                                                      .replacement_document_state = {},
                                                      .response_handling = NavigationResponseLoadsADocument { DocumentLoadingAlgorithm::PDF, "application/pdf"_string },
                                                  },
        {});

    auto document = loader->response_document();
    VERIFY(document.has_value());
    EXPECT(document->origin.is_opaque());
    EXPECT_EQ(document->response_url, url);
    EXPECT_EQ(document->final_sandboxing_flag_set, SandboxingFlagSet::SandboxedDownloads);
    EXPECT_EQ(document->opener_policy.value, OpenerPolicyValue::UnsafeNone);
    EXPECT_EQ(document->embedder_policy.value, EmbedderPolicyValue::UnsafeNone);
    EXPECT(!document->coop_enforcement_result.needs_a_browsing_context_group_switch);
    EXPECT(!document->requests_oac);
    auto placement = loader->response_document();
    VERIFY(placement.has_value());
    EXPECT(placement->origin.is_same_origin(document->origin));

    auto population = populate_document(*loader, document.release_value());
    auto const& viewer = *population.document;
    EXPECT_EQ(viewer.params.response.url_list.last(), url);
    EXPECT(viewer.params.response.headers.is_empty());
    EXPECT(!viewer.params.request.has_value());
    EXPECT(!viewer.params.reserved_environment.has_value());
    EXPECT(viewer.params.environment_id.has_value());
    VERIFY(viewer.content.has<NavigationPDFViewer>());
    EXPECT_EQ(viewer.content.get<NavigationPDFViewer>().response.url_list.last(), url);
    EXPECT(!viewer.content.get<NavigationPDFViewer>().response.headers.is_empty());
    VERIFY(population.history_entry.document_state.origin.has_value());
    EXPECT(population.history_entry.document_state.origin->is_same_origin(viewer.params.origin));
}

TEST_CASE(an_empty_http_error_is_placed_as_an_opaque_about_error_document)
{
    using namespace Web::HTML;
    auto url = URL::Parser::basic_parse("https://example.com/missing"sv).release_value();
    NavigationPopulationRequest request {};
    request.history_entry.url = url;
    auto loader = WebView::NavigationLoader::create(move(request));
    loader->did_finish_navigation_params_creation({
                                                      .navigation_params = NavigationParamsNullOrError { "HTTP error: 404 Not Found"_utf16 },
                                                      .redirected_url = {},
                                                      .classic_history_api_state = {},
                                                      .replacement_document_state = {},
                                                      .response_handling = NavigationResponseCreatesAnHTTPErrorPage {},
                                                  },
        {});

    auto document = loader->response_document();
    VERIFY(document.has_value());
    EXPECT_EQ(document->kind, WebView::NavigationLoader::ResponseDocument::Kind::NavigationError);
    EXPECT_EQ(document->response_url, URL::about_error());
    EXPECT(document->origin.is_opaque());
    EXPECT(!document->environment_id.has_value());
    EXPECT_EQ(loader->request().history_entry.url, url);

    auto population = populate_document(*loader, document.release_value());
    auto const& error_document = *population.document;
    EXPECT_EQ(error_document.params.response.url_list.last(), URL::about_error());
    EXPECT(error_document.params.response.headers.is_empty());
    EXPECT(!error_document.params.request.has_value());
    EXPECT(error_document.params.environment_id.has_value());
    VERIFY(error_document.content.has<NavigationErrorPage>());
    auto const& error = error_document.content.get<NavigationErrorPage>();
    EXPECT_EQ(error.failed_url, url);
    EXPECT(!error.report_navigation_failed);
    EXPECT_EQ(population.history_entry.url, url);
}

TEST_CASE(a_no_content_response_keeps_the_entry_and_has_no_document)
{
    using namespace Web::HTML;
    auto url = URL::Parser::basic_parse("https://example.com/no-content"sv).release_value();

    for (auto status : { u16 { 204 }, u16 { 205 } }) {
        NavigationPopulationRequest request {};
        request.history_entry.url = url;
        auto loader = WebView::NavigationLoader::create(move(request));

        auto params = navigation_params_for(url);
        params.response.status = status;
        loader->did_finish_navigation_params_creation({
                                                          .navigation_params = move(params),
                                                          .redirected_url = {},
                                                          .classic_history_api_state = {},
                                                          .replacement_document_state = {},
                                                      },
            {});

        EXPECT(!loader->response_document().has_value());
        auto population = loader->take_population();
        EXPECT(!population.document.has_value());
        EXPECT(!population.history_entry.document_state.ever_populated);
        EXPECT_EQ(population.history_entry.url, url);
    }
}
