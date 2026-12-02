/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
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
}
