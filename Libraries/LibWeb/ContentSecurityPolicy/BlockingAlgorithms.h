/*
 * Copyright (c) 2025, Luke Wilde <luke@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16View.h>
#include <LibFetch/ContentSecurityPolicy/FetchIntegration.h>
#include <LibFetch/ContentSecurityPolicy/RequestViolation.h>
#include <LibURL/Forward.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/ContentSecurityPolicy/Directives/Directive.h>
#include <LibWebCommon/ContentSecurityPolicy/RemoteViolationDirective.h>
#include <LibWebCommon/ContentSecurityPolicy/SerializedPolicy.h>

namespace Web::ContentSecurityPolicy {

void report_a_violation_of_a_request(HTML::EnvironmentSettingsObject&, RequestViolation const&);
[[nodiscard]] ViolationReporter violation_reporter_for_request(HTML::EnvironmentSettingsObject&, NonnullRefPtr<Fetch::Infrastructure::Request>);
void report_a_violation_found_in_another_process(HTML::EnvironmentSettingsObject&, u64 policy_index, Utf16FlyString const& directive, URL::URL resource);
WEB_API void report_a_violation_found_in_another_process(HTML::EnvironmentSettingsObject&, u64 policy_index, RemoteViolationDirective, URL::URL resource);
WEB_API void report_a_navigation_response_violation(HTML::EnvironmentSettingsObject&, SerializedPolicy const&, Utf16FlyString const& directive, URL::URL resource);

Directives::Directive::Result should_navigation_request_of_type_be_blocked_by_content_security_policy(NonnullRefPtr<Fetch::Infrastructure::Request> navigation_request, Directives::Directive::NavigationType navigation_type, Page&);

Directives::Directive::Result should_elements_inline_type_behavior_be_blocked_by_content_security_policy(GC::Ref<DOM::Element> element, Directives::Directive::InlineType type, Utf16View source);
enum class StringCompilationResult : u8 {
    Allowed,
    Blocked,
    TrustedTypesRequired,
};

// NB: Libraries/LibWeb/Bindings/Rust/src/content_security_policy/blocking_algorithms.rs calls these, and runs the
//     steps that check Trusted Types and throw. The source string is lent for the call.
extern "C" {
StringCompilationResult web_content_security_policy_ensure_does_not_block_string_compilation(HTML::EnvironmentSettingsObject&, FlatPtr source_string, bool check_trusted_types);
bool web_content_security_policy_ensure_does_not_block_wasm_byte_compilation(HTML::EnvironmentSettingsObject&);
}

[[nodiscard]] Directives::Directive::Result is_base_allowed_for_document(URL::URL const& base, GC::Ref<DOM::Document const> document);

}
