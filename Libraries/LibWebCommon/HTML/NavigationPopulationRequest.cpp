/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibWebCommon/HTML/BrowsingContext.h>
#include <LibWebCommon/HTML/NavigationPopulationRequest.h>

namespace Web::HTML {

// https://wicg.github.io/scroll-to-text-fragment/#extracting-the-fragment-directive
static Optional<String> remove_the_fragment_directive(URL::URL& url)
{
    // 1. Let raw fragment be equal to url's fragment.
    auto const& raw_fragment = url.fragment();

    // 2. Let fragment directive be null.
    Optional<String> fragment_directive;

    // 3. If raw fragment is non-null and contains the fragment directive delimiter as a substring:
    if (raw_fragment.has_value()) {
        // 1. Let position be the string position variable pointing to the first code point of the first instance,
        //    if one exists, of the fragment directive delimiter in raw fragment, or past the end of raw fragment
        //    otherwise.
        auto position = raw_fragment->find(":~:"sv);
        if (position.has_value()) {
            // 2. Let new fragment be the code point substring by positions of raw fragment from the start of raw
            //    fragment to position.
            auto new_fragment = raw_fragment->substring_view(0, *position);

            // 3. Advance position by the code point length of the fragment directive delimiter.
            *position += 3;

            // 4. If position does not point past the end of raw fragment:
            if (*position < raw_fragment->length()) {
                // 1. Set fragment directive to the code point substring to the end of the string raw fragment
                //    starting from position.
                fragment_directive = MUST(String::from_utf8(raw_fragment->substring_view(*position)));
            }

            // 5. Set url's fragment to new fragment.
            url.set_fragment(new_fragment);
        }
    }

    // 4. Return fragment directive.
    return fragment_directive;
}

NavigationPopulationRequest create_navigation_population_request(NavigationStartRequest start_request, CrossProcessId document_state_id)
{
    auto url = start_request.url;
    auto directive_state_id = start_request.directive_state_id;
    auto directive_state_value = start_request.directive_state_value;
    if (directive_state_id.namespace_id == 0 || directive_state_id.local_id == 0)
        directive_state_id = document_state_id;
    if (auto fragment_directive = remove_the_fragment_directive(url); fragment_directive.has_value())
        directive_state_value = move(fragment_directive);

    // 4. Let documentState be a new document state with
    //    request referrer policy: referrerPolicy
    //    initiator origin: initiatorOriginSnapshot
    //    resource: documentResource
    //    navigable target name: navigable's target name
    SessionHistoryDocumentStateDescriptor document_state {
        .id = document_state_id,
        .history_policy_container = DocumentStateClient::Tag,
        .request_referrer = move(start_request.request_referrer),
        .request_referrer_policy = start_request.request_referrer_policy,
        .initiator_origin = start_request.initiator_origin,
        .origin = {},
        .about_base_url = {},
        .resource = move(start_request.document_resource),
        .reload_pending = false,
        .reload_bypasses_cache = false,
        .ever_populated = false,
        // A navigation with no source document is one the user agent supplied the URL for — and only that one is
        // "browser UI" (steps 5 and 6 of navigate).
        .user_agent_initiated = start_request.user_involvement == UserNavigationInvolvement::BrowserUI ? UserAgentInitiated::Yes : UserAgentInitiated::No,
        .navigable_target_name = move(start_request.navigable_target_name),
        .nested_histories = {},
    };

    // 5. If url matches about:blank or is about:srcdoc, then:
    // FIXME: Is calling url_matches_about_srcdoc() correct? https://github.com/whatwg/html/issues/10900
    if (url_matches_about_blank(url) || url_matches_about_srcdoc(url)) {
        // 1. Set documentState's origin to initiatorOriginSnapshot.
        document_state.origin = document_state.initiator_origin;

        // 2. Set documentState's about base URL to initiatorBaseURLSnapshot.
        document_state.about_base_url = move(start_request.initiator_base_url);
    }

    // 6. Let historyEntry be a new session history entry, with its URL set to url and its document state set to documentState.
    PendingSessionHistoryEntryDescriptor history_entry {
        .url = move(url),
        .document_state = move(document_state),
        .classic_history_api_state = move(start_request.classic_history_api_state),
        .navigation_api_state = move(start_request.navigation_api_state),
        .navigation_api_key = move(start_request.navigation_api_key),
        .navigation_api_id = move(start_request.navigation_api_id),
        .scroll_restoration_mode = ScrollRestorationMode::Auto,
        .scroll_position_data = {},
        .directive_state_id = directive_state_id,
        .directive_state_value = move(directive_state_value),
    };

    return {
        .navigable_id = start_request.navigable_id,
        .history_entry = move(history_entry),
        .source_snapshot_params = move(start_request.source_snapshot_params),
        .target_snapshot_params = start_request.target_snapshot_params,
        .csp_navigation_type = start_request.csp_navigation_type,
        .history_handling = start_request.history_handling,
        .user_involvement = start_request.user_involvement,
        .navigation_id = move(start_request.navigation_id),
        .navigation_timing_type = Bindings::NavigationTimingType::Navigate,
    };
}

void apply_navigation_population_result(NavigationPopulationRequest& request, NavigationPopulationResult const& result)
{
    if (result.replacement_document_state.has_value())
        request.history_entry.document_state = *result.replacement_document_state;
    if (result.navigation_same_site_status.has_value())
        request.history_entry.document_state.navigation_same_site_status = *result.navigation_same_site_status;
    if (result.redirected_url.has_value()) {
        auto redirected_url = *result.redirected_url;
        auto fragment_directive = remove_the_fragment_directive(redirected_url);
        if (fragment_directive.has_value() || result.redirect_replaced_fragment)
            request.history_entry.directive_state_value = move(fragment_directive);
        request.history_entry.url = move(redirected_url);
    }
    if (result.classic_history_api_state.has_value())
        request.history_entry.classic_history_api_state = *result.classic_history_api_state;
    if (result.resource_cleared)
        request.history_entry.document_state.resource = Empty {};
}

}

namespace IPC {

template<>
ErrorOr<void> encode(Encoder& encoder, Web::HTML::NavigationStartRequest const& request)
{
    TRY(encoder.encode(request.navigable_id));
    TRY(encoder.encode(request.url));
    TRY(encoder.encode(request.document_resource));
    TRY(encoder.encode(request.request_referrer));
    TRY(encoder.encode(request.request_referrer_policy));
    TRY(encoder.encode(request.initiator_origin));
    TRY(encoder.encode(request.initiator_base_url));
    TRY(encoder.encode(request.navigable_target_name));
    TRY(encoder.encode(request.source_snapshot_params));
    TRY(encoder.encode(request.target_snapshot_params.sandboxing_flags));
    TRY(encoder.encode(request.target_snapshot_params.iframe_element_referrer_policy));
    TRY(encoder.encode(request.csp_navigation_type));
    TRY(encoder.encode(request.history_handling));
    TRY(encoder.encode(request.user_involvement));
    TRY(encoder.encode(request.navigation_id));
    TRY(encoder.encode(request.classic_history_api_state));
    TRY(encoder.encode(request.navigation_api_state));
    TRY(encoder.encode(request.navigation_api_key));
    TRY(encoder.encode(request.navigation_api_id));
    TRY(encoder.encode(request.directive_state_id));
    TRY(encoder.encode(request.directive_state_value));
    return {};
}

template<>
ErrorOr<Web::HTML::NavigationStartRequest> decode(Decoder& decoder)
{
    return Web::HTML::NavigationStartRequest {
        .navigable_id = TRY(decoder.decode<Web::HTML::CrossProcessId>()),
        .url = TRY(decoder.decode<URL::URL>()),
        .document_resource = TRY(decoder.decode<Web::HTML::DocumentResource>()),
        .request_referrer = TRY(decoder.decode<Web::Fetch::Infrastructure::RequestReferrerType>()),
        .request_referrer_policy = TRY(decoder.decode<Web::ReferrerPolicy::ReferrerPolicy>()),
        .initiator_origin = TRY(decoder.decode<URL::Origin>()),
        .initiator_base_url = TRY(decoder.decode<Optional<URL::URL>>()),
        .navigable_target_name = TRY(decoder.decode<Utf16String>()),
        .source_snapshot_params = TRY(decoder.decode<Web::HTML::NavigationSourceSnapshot>()),
        .target_snapshot_params = {
            .sandboxing_flags = TRY(decoder.decode<Web::HTML::SandboxingFlagSet>()),
            .iframe_element_referrer_policy = TRY(decoder.decode<Web::ReferrerPolicy::ReferrerPolicy>()),
        },
        .csp_navigation_type = TRY(decoder.decode<Web::ContentSecurityPolicy::Directives::NavigationType>()),
        .history_handling = TRY(decoder.decode<Web::Bindings::NavigationHistoryBehavior>()),
        .user_involvement = TRY(decoder.decode<Web::HTML::UserNavigationInvolvement>()),
        .navigation_id = TRY(decoder.decode<Utf16String>()),
        .classic_history_api_state = TRY(decoder.decode<Web::HTML::StorageSerializationRecord>()),
        .navigation_api_state = TRY(decoder.decode<Web::HTML::StorageSerializationRecord>()),
        .navigation_api_key = TRY(decoder.decode<Utf16String>()),
        .navigation_api_id = TRY(decoder.decode<Utf16String>()),
        .directive_state_id = TRY(decoder.decode<Web::HTML::CrossProcessId>()),
        .directive_state_value = TRY(decoder.decode<Optional<String>>()),
    };
}

template<>
ErrorOr<void> encode(Encoder& encoder, Web::HTML::NavigationPopulationRequest const& request)
{
    TRY(encoder.encode(request.navigable_id));
    TRY(encoder.encode(request.history_entry));
    TRY(encoder.encode(request.source_snapshot_params));
    TRY(encoder.encode(request.target_snapshot_params.sandboxing_flags));
    TRY(encoder.encode(request.target_snapshot_params.iframe_element_referrer_policy));
    TRY(encoder.encode(request.csp_navigation_type));
    TRY(encoder.encode(request.history_handling));
    TRY(encoder.encode(request.user_involvement));
    TRY(encoder.encode(request.navigation_id));
    TRY(encoder.encode(request.navigation_timing_type));
    return {};
}

template<>
ErrorOr<Web::HTML::NavigationPopulationRequest> decode(Decoder& decoder)
{
    return Web::HTML::NavigationPopulationRequest {
        .navigable_id = TRY(decoder.decode<Web::HTML::CrossProcessId>()),
        .history_entry = TRY(decoder.decode<Web::HTML::PendingSessionHistoryEntryDescriptor>()),
        .source_snapshot_params = TRY(decoder.decode<Web::HTML::NavigationSourceSnapshot>()),
        .target_snapshot_params = {
            .sandboxing_flags = TRY(decoder.decode<Web::HTML::SandboxingFlagSet>()),
            .iframe_element_referrer_policy = TRY(decoder.decode<Web::ReferrerPolicy::ReferrerPolicy>()),
        },
        .csp_navigation_type = TRY(decoder.decode<Web::ContentSecurityPolicy::Directives::NavigationType>()),
        .history_handling = TRY(decoder.decode<Web::Bindings::NavigationHistoryBehavior>()),
        .user_involvement = TRY(decoder.decode<Web::HTML::UserNavigationInvolvement>()),
        .navigation_id = TRY(decoder.decode<Utf16String>()),
        .navigation_timing_type = TRY(decoder.decode<Web::Bindings::NavigationTimingType>()),
    };
}

template<>
ErrorOr<void> encode(Encoder& encoder, Web::HTML::NavigationResponseLoadsADocument const& handling)
{
    TRY(encoder.encode(handling.algorithm));
    TRY(encoder.encode(handling.type));
    return {};
}

template<>
ErrorOr<Web::HTML::NavigationResponseLoadsADocument> decode(Decoder& decoder)
{
    return Web::HTML::NavigationResponseLoadsADocument {
        .algorithm = TRY(decoder.decode<Web::HTML::DocumentLoadingAlgorithm>()),
        .type = TRY(decoder.decode<String>()),
    };
}

template<>
ErrorOr<void> encode(Encoder&, Web::HTML::NavigationResponseHandledAsADownload const&)
{
    return {};
}

template<>
ErrorOr<Web::HTML::NavigationResponseHandledAsADownload> decode(Decoder&)
{
    return Web::HTML::NavigationResponseHandledAsADownload {};
}

template<>
ErrorOr<void> encode(Encoder&, Web::HTML::NavigationHandedOffToExternalSoftware const&)
{
    return {};
}

template<>
ErrorOr<Web::HTML::NavigationHandedOffToExternalSoftware> decode(Decoder&)
{
    return Web::HTML::NavigationHandedOffToExternalSoftware {};
}

template<>
ErrorOr<void> encode(Encoder&, Web::HTML::NavigationResponseCreatesAnHTTPErrorPage const&)
{
    return {};
}

template<>
ErrorOr<Web::HTML::NavigationResponseCreatesAnHTTPErrorPage> decode(Decoder&)
{
    return Web::HTML::NavigationResponseCreatesAnHTTPErrorPage {};
}

template<>
ErrorOr<void> encode(Encoder& encoder, Web::HTML::NavigationPopulationResult const& result)
{
    TRY(encoder.encode(result.navigation_params));
    TRY(encoder.encode(result.redirected_url));
    TRY(encoder.encode(result.redirect_replaced_fragment));
    TRY(encoder.encode(result.classic_history_api_state));
    TRY(encoder.encode(result.replacement_document_state));
    TRY(encoder.encode(result.resource_cleared));
    TRY(encoder.encode(result.navigation_same_site_status));
    TRY(encoder.encode(result.inline_content_origin));
    TRY(encoder.encode(result.inline_content_environment_id));
    TRY(encoder.encode(result.pdf_viewer_origin));
    TRY(encoder.encode(result.document_id));
    TRY(encoder.encode(result.response_handling));
    return {};
}

template<>
ErrorOr<Web::HTML::NavigationPopulationResult> decode(Decoder& decoder)
{
    return Web::HTML::NavigationPopulationResult {
        .navigation_params = TRY(decoder.decode<Web::HTML::NavigationParamsVariantDescriptor>()),
        .redirected_url = TRY(decoder.decode<Optional<URL::URL>>()),
        .redirect_replaced_fragment = TRY(decoder.decode<bool>()),
        .classic_history_api_state = TRY(decoder.decode<Optional<Web::HTML::StorageSerializationRecord>>()),
        .replacement_document_state = TRY(decoder.decode<Optional<Web::HTML::SessionHistoryDocumentStateDescriptor>>()),
        .resource_cleared = TRY(decoder.decode<bool>()),
        .navigation_same_site_status = TRY(decoder.decode<Optional<HTTP::Cookie::SameSiteStatus>>()),
        .inline_content_origin = TRY(decoder.decode<Optional<URL::Origin>>()),
        .inline_content_environment_id = TRY(decoder.decode<Optional<Web::HTML::EnvironmentId>>()),
        .pdf_viewer_origin = TRY(decoder.decode<Optional<URL::Origin>>()),
        .document_id = TRY(decoder.decode<Optional<Web::HTML::CrossProcessId>>()),
        .response_handling = TRY(decoder.decode<Web::HTML::NavigationResponseHandling>()),
    };
}

template<>
ErrorOr<void> encode(Encoder& encoder, Web::HTML::HistoryNavigationPopulation const& population)
{
    TRY(encoder.encode(population.request));
    TRY(encoder.encode(population.result));
    return {};
}

template<>
ErrorOr<Web::HTML::HistoryNavigationPopulation> decode(Decoder& decoder)
{
    return Web::HTML::HistoryNavigationPopulation {
        .request = TRY(decoder.decode<Web::HTML::NavigationPopulationRequest>()),
        .result = TRY(decoder.decode<Web::HTML::NavigationPopulationResult>()),
    };
}

}
