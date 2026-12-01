/*
 * Copyright (c) 2024, Glenn Skrzypczak <glenn.skrzypczak@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibHTTP/HeaderList.h>
#include <LibWebCommon/ContentSecurityPolicy/Directives/Directive.h>
#include <LibWebCommon/ContentSecurityPolicy/Policy.h>
#include <LibWebCommon/ContentSecurityPolicy/PolicyList.h>
#include <LibWebCommon/HTML/XFrameOptions.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/document-lifecycle.html#check-a-navigation-response's-adherence-to-x-frame-options
bool check_a_navigation_responses_adherence_to_x_frame_options(HTTP::HeaderList const& response_header_list, ReadonlySpan<URL::Origin> container_document_origins, ContentSecurityPolicy::PolicyList const& csp_list, URL::Origin const& destination_origin)
{
    // 1. If navigable is not a child navigable, then return true.
    if (container_document_origins.is_empty())
        return true;

    // 2. For each policy of cspList:
    for (auto const& policy : csp_list.policies()) {
        // 1. If policy's disposition is not "enforce", then continue.
        if (policy->disposition() != ContentSecurityPolicy::Policy::Disposition::Enforce)
            continue;

        // 2. If policy's directive set contains a frame-ancestors directive, then return true.
        auto maybe_frame_ancestors = policy->directives().find_if([](auto const& directive) {
            return directive.kind() == ContentSecurityPolicy::Directives::Directive::Kind::FrameAncestors;
        });

        if (!maybe_frame_ancestors.is_end())
            return true;
    }

    // 3. Let rawXFrameOptions be the result of getting, decoding, and splitting `X-Frame-Options` from response's header list.
    auto raw_x_frame_options = response_header_list.get_decode_and_split("X-Frame-Options"sv);

    // 4. Let xFrameOptions be a new set.
    Vector<StringView> x_frame_options;

    // 5. For each value of rawXFrameOptions, append value, converted to ASCII lowercase, to xFrameOptions.
    if (raw_x_frame_options.has_value()) {
        for (auto const& value : raw_x_frame_options.value()) {
            auto value_view = value.bytes_as_string_view();
            if (!x_frame_options.contains([&](auto const& option) { return option.equals_ignoring_ascii_case(value_view); }))
                x_frame_options.append(value_view);
        }
    }

    auto is_recognized_x_frame_option = [](StringView option) {
        return option.equals_ignoring_ascii_case("deny"sv)
            || option.equals_ignoring_ascii_case("allowall"sv)
            || option.equals_ignoring_ascii_case("sameorigin"sv);
    };

    // 6. If xFrameOptions's size is greater than 1, and xFrameOptions contains any of "deny", "allowall", or "sameorigin", then return false.
    if (x_frame_options.size() > 1 && x_frame_options.contains(is_recognized_x_frame_option)) {
        return false;
    }

    // 7. If xFrameOptions's size is greater than 1, then return true.
    if (x_frame_options.size() > 1) {
        return true;
    }

    // 8. If xFrameOptions[0] is "deny", then return false.
    auto first_x_frame_option = x_frame_options.begin();
    if (!x_frame_options.is_empty() && first_x_frame_option->equals_ignoring_ascii_case("deny"sv)) {
        return false;
    }

    // 9. If xFrameOptions[0] is "sameorigin", then:
    if (!x_frame_options.is_empty() && first_x_frame_option->equals_ignoring_ascii_case("sameorigin"sv)) {
        // 1. Let containerDocument be navigable's container document.
        // 2. While containerDocument is not null:
        //     1. If containerDocument's origin is not same origin with destinationOrigin, then return false.
        //     2. Set containerDocument to containerDocument's container document.
        for (auto const& container_document_origin : container_document_origins) {
            if (!container_document_origin.is_same_origin(destination_origin))
                return false;
        }
    }

    // 10. Return true.
    return true;
}

}
