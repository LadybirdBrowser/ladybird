/*
 * Copyright (c) 2025, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2025, Kenneth Myhra <kennethmyhra@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibURL/RustIntegration.h>
#include <LibURL/URL.h>
#include <LibWeb/ContentSecurityPolicy/BlockingAlgorithms.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/Fetch/Fetching/ClientContextSnapshots.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/Page/Page.h>
#include <LibWebCommon/ContentSecurityPolicy/PolicyList.h>
#include <LibWebCommon/HTML/PolicyContainers.h>

// NB: The algorithms run in Rust, in Libraries/LibWeb/Bindings/Rust/src/content_security_policy/. This lends them the
//     policies, which LibWebCommon keeps, and passes on the violations that fetches found.
namespace Web::ContentSecurityPolicy {

// NB: Laid out as Directive and Policy in Libraries/LibWeb/Bindings/Rust/src/content_security_policy/policy.rs.
struct LentDirective {
    Directives::Directive::Kind kind;
    ReadonlySpan<Utf16String> value;
};

struct LentPolicy {
    ReadonlySpan<LentDirective> directives;
    URL::FFI::FfiOrigin const* self_origin;
    ReadonlyBytes pre_parsed_policy_string;
    Policy::Disposition disposition;
    bool is_of_meta_element;
};

using OnPolicy = bool (*)(void* context, LentPolicy const&);

extern "C" {
// Defined in Bindings/Rust/src/content_security_policy/blocking_algorithms.rs.
bool web_rust_content_security_policy_base_is_blocked_for_document(URL::FFI::RustUrl const& base, HTML::EnvironmentSettingsObject&);
bool web_rust_content_security_policy_navigation_request_is_blocked(Fetch::Infrastructure::Request& navigation_request, URL::FFI::RustUrl const& url, bool type_is_form_submission, HTML::EnvironmentSettingsObject* client, Page&);
void web_rust_content_security_policy_report_a_violation(HTML::EnvironmentSettingsObject* global_settings_object, LentPolicy const&, Directives::Directive::Kind, URL::FFI::RustUrl const& resource, HTML::EnvironmentSettingsObject&);
void web_rust_content_security_policy_report_a_violation_found_in_another_process(HTML::EnvironmentSettingsObject&, u64 policy_index, Directives::Directive::Kind, URL::FFI::RustUrl const& resource);

// Called by Bindings/Rust/src/content_security_policy/policy.rs.
void web_content_security_policy_for_each_policy(HTML::EnvironmentSettingsObject&, void* context, OnPolicy);
void web_content_security_policy_for_each_policy_of_node_document(DOM::Node const&, void* context, OnPolicy);

// Called by Bindings/Rust/src/content_security_policy/blocking_algorithms.rs.
void web_content_security_policy_for_each_policy_of_request(Fetch::Infrastructure::Request const&, void* context, OnPolicy);
void web_content_security_policy_set_request_url(Fetch::Infrastructure::Request&, URL::FFI::RustUrl const&);
void web_content_security_policy_report_a_violation_of_a_remote_client(Page&, u64 policy_index, ReadonlyBytes directive, URL::FFI::RustUrl const& resource);
}

template<typename Callback>
static bool with_policy_lent(Policy const& policy, Callback const& callback)
{
    Vector<LentDirective, 16> directives;
    directives.ensure_capacity(policy.directives().size());
    for (auto const& directive : policy.directives())
        directives.unchecked_append({ directive.kind(), directive.value().span() });

    bool result = false;
    URL::RustIntegration::lend_origin_to_ffi(policy.self_origin(), [&](URL::FFI::FfiOrigin const& self_origin) {
        result = callback(LentPolicy { directives.span(), &self_origin, policy.pre_parsed_policy_string().bytes(), policy.disposition(), policy.source() == Policy::Source::Meta });
    });
    return result;
}

static void for_each_policy(PolicyList const& csp_list, void* context, OnPolicy on_policy)
{
    for (auto const& policy : csp_list.policies()) {
        if (!with_policy_lent(policy, [&](auto const& lent_policy) { return on_policy(context, lent_policy); }))
            return;
    }
}

void web_content_security_policy_for_each_policy(HTML::EnvironmentSettingsObject& settings_object, void* context, OnPolicy on_policy)
{
    for_each_policy(settings_object.policy_container()->csp_list, context, on_policy);
}

void web_content_security_policy_for_each_policy_of_node_document(DOM::Node const& node, void* context, OnPolicy on_policy)
{
    web_content_security_policy_for_each_policy(node.document().relevant_settings_object(), context, on_policy);
}

void web_content_security_policy_for_each_policy_of_request(Fetch::Infrastructure::Request const& request, void* context, OnPolicy on_policy)
{
    // NB: on_policy can run script, which can add a policy to a document. The policy container of a navigation request is
    //     a clone of the one of its source document, so the list stays as it is.
    auto policy_container = request.policy_container().get<NonnullRefPtr<HTML::PolicyContainer const>>();
    for_each_policy(policy_container->csp_list, context, on_policy);
}

void web_content_security_policy_set_request_url(Fetch::Infrastructure::Request& request, URL::FFI::RustUrl const& rust_url)
{
    URL::URL url;
    url.set_from_rust(rust_url);
    request.set_url(move(url));
}

void web_content_security_policy_report_a_violation_of_a_remote_client(Page& page, u64 policy_index, ReadonlyBytes directive, URL::FFI::RustUrl const& resource)
{
    URL::URL url;
    url.set_from_rust(resource);
    page.client().page_did_report_violation_of_remote_client(policy_index, MUST(String::from_utf8(directive)), move(url));
}

static void report_a_violation(HTML::EnvironmentSettingsObject* global_settings_object, Policy const& policy, Utf16FlyString const& directive, URL::URL const& resource, HTML::EnvironmentSettingsObject& settings_object)
{
    auto rust_resource = resource.to_rust();
    with_policy_lent(policy, [&](auto const& lent_policy) {
        web_rust_content_security_policy_report_a_violation(global_settings_object, lent_policy, Directives::Directive::kind_for_name(directive), rust_resource, settings_object);
        return true;
    });
}

void report_a_violation_of_a_request(HTML::EnvironmentSettingsObject& reporting_settings_object, RequestViolation const& violation)
{
    violation.reported_to.visit(
        [&](RequestViolation::LocalClient const& client) {
            // https://w3c.github.io/webappsec-csp/#create-violation-for-request
            // NB: violation_of_request() ran step 1. The RequestViolation holds its directive and the request's URL.

            // 2. Let violation be the result of executing § 2.4.1 Create a violation object for global, policy, and
            //    directive on request’s client’s global object, policy, and directive.
            // NB: A client that is gone by the time its violation is reported gets no report.
            auto settings_object = HTML::environment_settings_object_at(client.address);
            if (!settings_object)
                return;

            // 3. Set violation’s resource to request’s url.
            // Spec Note: We use request’s url, and not its current url, as the latter might contain information about redirect
            //            targets to which the page MUST NOT be given access.
            // 4. Return violation.
            // NB: The callers of this algorithm report the violation it returns.
            report_a_violation(settings_object.ptr(), violation.policy, violation.effective_directive, violation.resource, reporting_settings_object);
        },
        [&](RequestViolation::RemoteClient const& client) {
            // AD-HOC: A client another process hosts has its global object there, so its page reports the violation to
            //         that process, by the violated policy's index in the client's CSP list.
            reporting_settings_object.page().client().page_did_report_violation_of_remote_client(client.policy_index, violation.effective_directive.view().to_utf8_but_should_be_ported_to_utf16(), violation.resource);
        },
        [&](RequestViolation::ContainerDocument const&) {
            // NB: Only a navigation request's violation is reported to a container document, and the UI process
            //     fetches navigations.
            VERIFY_NOT_REACHED();
        });
}

ViolationReporter violation_reporter_for_request(HTML::EnvironmentSettingsObject& settings_object, NonnullRefPtr<Fetch::Infrastructure::Request> request)
{
    return [&settings_object, request](NonnullRefPtr<Policy const> policy) {
        report_a_violation_of_a_request(settings_object, violation_of_request(request, move(policy)));
    };
}

void report_a_violation_found_in_another_process(HTML::EnvironmentSettingsObject& settings, u64 policy_index, Utf16FlyString const& directive, URL::URL resource)
{
    web_rust_content_security_policy_report_a_violation_found_in_another_process(settings, policy_index, Directives::Directive::kind_for_name(directive), resource.to_rust());
}

void report_a_violation_found_in_another_process(HTML::EnvironmentSettingsObject& settings, u64 policy_index, RemoteViolationDirective directive, URL::URL resource)
{
    report_a_violation_found_in_another_process(settings, policy_index, remote_violation_directive_name(directive), move(resource));
}

// https://w3c.github.io/webappsec-csp/#should-block-navigation-response
void report_a_navigation_response_violation(HTML::EnvironmentSettingsObject& settings_object, SerializedPolicy const& serialized_policy, Utf16FlyString const& directive, URL::URL resource)
{
    // 2. For each policy of response CSP list:
    //    1. For each directive of policy:
    //       2. Otherwise, let violation be the result of executing § 2.4.1 Create a violation object for global,
    //          policy, and directive on null, policy, and directive’s name.
    // Spec Note: We use null for the global object, as no global exists: we haven’t processed the navigation to create a
    //            Document yet.
    //       3. Set violation’s resource to navigation response’s URL.
    //       4. Execute § 5.5 Report a violation on violation.
    auto policy = Policy::create_from_serialized_policy(serialized_policy);
    if (policy->contains_directive_with_name(directive))
        report_a_violation(nullptr, policy, directive, resource, settings_object);
}

bool navigation_request_is_blocked(NonnullRefPtr<Fetch::Infrastructure::Request> navigation_request, Directives::NavigationType navigation_type, Page& page)
{
    auto client = Fetch::Fetching::resolve_client(navigation_request);
    auto url = navigation_request->url();
    return web_rust_content_security_policy_navigation_request_is_blocked(navigation_request, url.to_rust(), navigation_type == Directives::NavigationType::FormSubmission, client.ptr(), page);
}

bool base_is_blocked_for_document(URL::URL const& base, DOM::Document const& document)
{
    return web_rust_content_security_policy_base_is_blocked_for_document(base.to_rust(), document.relevant_settings_object());
}

}
