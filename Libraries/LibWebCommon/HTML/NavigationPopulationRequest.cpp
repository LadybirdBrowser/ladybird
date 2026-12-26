/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Random.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibWebCommon/HTML/BrowsingContext.h>
#include <LibWebCommon/HTML/NavigationPopulationRequest.h>
#include <LibWebCommon/HTML/SerializationRecords.h>
#include <LibWebCommon/RustFFI.h>

namespace Web::HTML {

// https://wicg.github.io/scroll-to-text-fragment/#extracting-the-fragment-directive
Optional<String> remove_the_fragment_directive(URL::URL& url)
{
    struct Result {
        URL::URL& url;
        Optional<String> fragment_directive;
    } result { url, {} };
    auto rust_url = url.to_rust();
    FFI::html_remove_the_fragment_directive(&rust_url, &result, [](void* context, URL::FFI::RustUrl const* url, ReadonlyBytes const* fragment_directive) {
        auto& result = *static_cast<Result*>(context);
        result.url.set_from_rust(*url);
        if (fragment_directive)
            result.fragment_directive = MUST(String::from_utf8(StringView { *fragment_directive }));
    });
    return move(result.fragment_directive);
}

static Utf16String generate_a_random_uuid()
{
    auto uuid = generate_random_uuid();
    return Utf16String::from_ascii_without_validation(uuid.bytes());
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate
NavigationPopulationRequest create_navigation_population_request(CrossProcessId navigable_id, URL::URL url, Utf16String navigation_id, NavigationStartRequest start_request, CrossProcessId document_state_id, Utf16String navigable_target_name)
{
    auto directive_state_value = remove_the_fragment_directive(url);

    // 25.4. Let documentState be a new document state with
    //       request referrer policy: referrerPolicy
    //       initiator origin: initiatorOriginSnapshot
    //       resource: documentResource
    //       navigable target name: navigable's target name
    SessionHistoryDocumentStateDescriptor document_state {
        .id = document_state_id,
        .history_policy_container = DocumentStateClient::Tag,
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
        .navigable_target_name = move(navigable_target_name),
        .nested_histories = {},
    };

    // 25.5. If url matches about:blank or is about:srcdoc:
    // FIXME: Is calling url_matches_about_srcdoc() correct? https://github.com/whatwg/html/issues/10900
    if (url_matches_about_blank(url) || url_matches_about_srcdoc(url)) {
        // 1. Set documentState's origin to initiatorOriginSnapshot.
        document_state.origin = document_state.initiator_origin;

        // 2. Set documentState's about base URL to initiatorBaseURLSnapshot.
        document_state.about_base_url = move(start_request.initiator_base_url);
    }

    // 25.6. Let historyEntry be a new session history entry, with its URL set to url and its document state set to
    //       documentState.
    PendingSessionHistoryEntryDescriptor history_entry {
        .url = move(url),
        .document_state = move(document_state),
        .classic_history_api_state = storage_serialization_record_for_null(),
        .navigation_api_state = storage_serialization_record_for_undefined(),
        .navigation_api_key = generate_a_random_uuid(),
        .navigation_api_id = generate_a_random_uuid(),
        .scroll_restoration_mode = ScrollRestorationMode::Auto,
        .scroll_position_data = {},
        .directive_state_id = document_state_id,
        .directive_state_value = move(directive_state_value),
    };

    return {
        .navigable_id = navigable_id,
        .history_entry = move(history_entry),
        .source_snapshot_params = move(start_request.source_snapshot_params),
        .target_snapshot_params = start_request.target_snapshot_params,
        .csp_navigation_type = start_request.csp_navigation_type,
        .history_handling = start_request.history_handling,
        .user_involvement = start_request.user_involvement,
        .navigation_id = move(navigation_id),
        .navigation_timing_type = Bindings::NavigationTimingType::Navigate,
    };
}

}

namespace IPC {

template<>
ErrorOr<void> encode(Encoder& encoder, Web::HTML::JavaScriptURLTarget const& target)
{
    TRY(encoder.encode(target.document_id));
    TRY(encoder.encode(target.target_snapshot_params.sandboxing_flags));
    TRY(encoder.encode(target.target_snapshot_params.iframe_element_referrer_policy));
    return {};
}

template<>
ErrorOr<Web::HTML::JavaScriptURLTarget> decode(Decoder& decoder)
{
    return Web::HTML::JavaScriptURLTarget {
        .document_id = TRY(decoder.decode<Web::HTML::CrossProcessId>()),
        .target_snapshot_params = {
            .sandboxing_flags = TRY(decoder.decode<Web::HTML::SandboxingFlagSet>()),
            .iframe_element_referrer_policy = TRY(decoder.decode<Web::ReferrerPolicy::ReferrerPolicy>()),
        },
    };
}

template<>
ErrorOr<void> encode(Encoder& encoder, Web::HTML::NavigationStartRequest const& request)
{
    TRY(encoder.encode(request.document_resource));
    TRY(encoder.encode(request.request_referrer_policy));
    // NB: The initiator origin is not sent, as the Hub takes it from its record of the source document.
    TRY(encoder.encode(request.initiator_base_url));
    TRY(encoder.encode(request.source_snapshot_params));
    TRY(encoder.encode(request.target_snapshot_params.sandboxing_flags));
    TRY(encoder.encode(request.target_snapshot_params.iframe_element_referrer_policy));
    TRY(encoder.encode(request.csp_navigation_type));
    TRY(encoder.encode(request.history_handling));
    TRY(encoder.encode(request.user_involvement));
    TRY(encoder.encode(request.checked_if_unloading_is_canceled));
    return {};
}

template<>
ErrorOr<Web::HTML::NavigationStartRequest> decode(Decoder& decoder)
{
    return Web::HTML::NavigationStartRequest {
        .document_resource = TRY(decoder.decode<Web::HTML::DocumentResource>()),
        .request_referrer_policy = TRY(decoder.decode<Web::ReferrerPolicy::ReferrerPolicy>()),
        .initiator_origin = URL::Origin::create_opaque(),
        .initiator_base_url = TRY(decoder.decode<Optional<URL::URL>>()),
        .source_snapshot_params = TRY(decoder.decode<Web::HTML::NavigationSourceSnapshot>()),
        .target_snapshot_params = {
            .sandboxing_flags = TRY(decoder.decode<Web::HTML::SandboxingFlagSet>()),
            .iframe_element_referrer_policy = TRY(decoder.decode<Web::ReferrerPolicy::ReferrerPolicy>()),
        },
        .csp_navigation_type = TRY(decoder.decode<Web::ContentSecurityPolicy::Directives::NavigationType>()),
        .history_handling = TRY(decoder.decode<Web::HTML::HistoryHandlingBehavior>()),
        .user_involvement = TRY(decoder.decode<Web::HTML::UserNavigationInvolvement>()),
        .checked_if_unloading_is_canceled = TRY(decoder.decode<bool>()),
    };
}

}
