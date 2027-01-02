/*
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2025, Luke Wilde <luke@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/ContentSecurityPolicy/FetchIntegration.h>
#include <LibFetch/HTML/PolicyContainerFromFetchResponse.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/FileAPI/BlobURLStore.h>
#include <LibWeb/HTML/PolicyContainerFromFetchResponse.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWebCommon/HTML/PolicyContainers.h>

namespace Web::HTML {

extern "C" {
// Called by Bindings/Rust/src/html/policy_container.rs.
PolicyContainer* web_html_create_a_policy_container_from_a_fetch_response(Fetch::Infrastructure::ResponseView const&, EnvironmentSettingsObject&);
EmbedderPolicyValue web_html_policy_container_embedder_policy_value(PolicyContainer const&);
ReferrerPolicy::ReferrerPolicy web_html_policy_container_referrer_policy(PolicyContainer const&);
void web_html_policy_container_inherit_insecure_requests_policy(PolicyContainer&, PolicyContainer const& context);
}

// https://html.spec.whatwg.org/multipage/browsers.html#creating-a-policy-container-from-a-fetch-response
NonnullRefPtr<PolicyContainer> create_a_policy_container_from_a_fetch_response(GC::Ref<Fetch::Infrastructure::ResponseView const> response, GC::Ptr<EnvironmentSettingsObject> environment)
{
    // NB: The entry is in this process's store if this process added it, and otherwise in the user agent's, which has
    //     the environment's policy container serialized. An entry that is gone has no policy container to clone.
    RefPtr<PolicyContainer const> blob_url_entry_environment_policy_container;
    if (auto const& response_url = response->url(); response_url.has_value() && response_url->scheme() == "blob"sv) {
        if (auto entry = FileAPI::local_blob_url_entry(*response_url); entry.has_value()) {
            blob_url_entry_environment_policy_container = entry->environment->policy_container();
        } else if (auto* settings = as_if<EnvironmentSettingsObject>(environment.ptr())) {
            if (auto entry = FileAPI::blob_url_entry_in_the_user_agent_store(settings->page(), *response_url); entry.has_value())
                blob_url_entry_environment_policy_container = create_a_policy_container_from_serialized_policy_container(entry->environment_policy_container);
        }
    }

    Optional<bool> environment_is_a_non_secure_context;
    if (environment)
        environment_is_a_non_secure_context = is_non_secure_context(*environment);
    return create_a_policy_container_from_a_fetch_response(*response->record(), move(blob_url_entry_environment_policy_container), environment_is_a_non_secure_context);
}

PolicyContainer* web_html_create_a_policy_container_from_a_fetch_response(Fetch::Infrastructure::ResponseView const& response, EnvironmentSettingsObject& environment)
{
    return &create_a_policy_container_from_a_fetch_response(response, environment).leak_ref();
}

EmbedderPolicyValue web_html_policy_container_embedder_policy_value(PolicyContainer const& policy_container)
{
    return policy_container.embedder_policy.value;
}

ReferrerPolicy::ReferrerPolicy web_html_policy_container_referrer_policy(PolicyContainer const& policy_container)
{
    return policy_container.referrer_policy;
}

void web_html_policy_container_inherit_insecure_requests_policy(PolicyContainer& policy_container, PolicyContainer const& context)
{
    policy_container.inherit_insecure_requests_policy(context.insecure_requests_policy(), context.upgrade_insecure_navigations_set());
}

}
