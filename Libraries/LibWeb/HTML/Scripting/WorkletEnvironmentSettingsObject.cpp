/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibURL/RustIntegration.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/PrincipalHostDefined.h>
#include <LibWeb/HTML/Scripting/WorkletEnvironmentSettingsObject.h>
#include <LibWeb/HTML/WorkletGlobalScope.h>
#include <LibWebCommon/HTML/PolicyContainers.h>

namespace Web::HTML {

GC_DEFINE_ALLOCATOR(WorkletEnvironmentSettingsObject);

// https://html.spec.whatwg.org/multipage/worklets.html#set-up-a-worklet-environment-settings-object
GC::Ref<WorkletEnvironmentSettingsObject> WorkletEnvironmentSettingsObject::setup(GC::Ref<Page> page, GC::Ref<GC::Cell> execution_context, GC::Ref<WorkletGlobalScope> global_scope, EnvironmentSettingsObject& outside_settings)
{
    // 1. Let inheritedAPIBaseURL be outsideSettings's API base URL.
    auto inherited_api_base_url = outside_settings.api_base_url();

    // 2. Let inheritedPolicyContainer be a clone of outsideSettings's policy container.
    auto inherited_policy_container = outside_settings.policy_container()->clone();

    // 3. Let realm be the value of realmExecutionContext's Realm component.

    // 4. Let workletGlobalScope be realm's global object.
    // NOTE: Passed in by the caller, which just created the realm around it.

    // 5. Let settings object be a new environment settings object whose algorithms are defined as follows:
    //    - The realm execution context: realmExecutionContext.
    //    - The module map: workletGlobalScope's module map. (Our module map lives on the settings object itself.)
    //    - The API base URL: inheritedAPIBaseURL.
    //    - The origin: outsideSettings's origin.
    //    - The policy container: inheritedPolicyContainer.
    //    - The cross-origin isolated capability: outsideSettings's cross-origin isolated capability.
    //    - The time origin: outsideSettings's time origin.
    auto settings_object = GC::Heap::the().allocate<WorkletEnvironmentSettingsObject>(execution_context, *global_scope,
        inherited_api_base_url, inherited_policy_container, outside_settings);

    // 6. Set settings object's id to a new unique opaque string, creation URL to inheritedAPIBaseURL, top-level
    //    creation URL to null, target browsing context to null, and active service worker to null.
    settings_object->set_creation_url(inherited_api_base_url);
    // FIXME: Setting top-level origin to the outside settings' value (rather than null) matches what
    //        WorkerEnvironmentSettingsObject does; it needs to be non-null for network partition keys.
    settings_object->set_top_level_origin(outside_settings.top_level_origin());

    // 7. Set realm's [[HostDefined]] field to settings object.
    Bindings::set_host_defined_of_new_realm(execution_context, *Bindings::create_principal_host_defined(settings_object, page));

    // AD-HOC: Worklet global scopes are execution-ready as soon as the realm exists; no script fetch
    //         precedes readiness (module fetching happens per addModule() call).
    settings_object->set_execution_ready(true);

    // 8. Return settings object.
    return settings_object;
}

static DOM::RustFFI::EnvironmentSettingsObjectState* create_state(URL::URL const& api_base_url, EnvironmentSettingsObject& outside_settings)
{
    DOM::RustFFI::EnvironmentSettingsObjectState* state = nullptr;
    auto rust_api_base_url = api_base_url.to_rust();
    URL::RustIntegration::lend_origin_to_ffi(outside_settings.origin(), [&](URL::FFI::FfiOrigin const& origin) {
        state = DOM::RustFFI::rust_html_create_worklet_environment_settings_object_state(&rust_api_base_url, &origin, outside_settings.has_cross_site_ancestor(), outside_settings.cross_origin_isolated_capability() == CanUseCrossOriginIsolatedAPIs::Yes, outside_settings.time_origin());
    });
    return state;
}

WorkletEnvironmentSettingsObject::WorkletEnvironmentSettingsObject(GC::Ref<GC::Cell> execution_context, WorkletGlobalScope& global_scope, URL::URL const& api_base_url, NonnullRefPtr<PolicyContainer> policy_container, EnvironmentSettingsObject& outside_settings)
    : EnvironmentSettingsObject(execution_context, global_scope, create_state(api_base_url, outside_settings), outside_settings.agent_cluster_id(), outside_settings.agent_cluster_cross_origin_isolation_mode())
    , m_policy_container(move(policy_container))
{
}

NonnullRefPtr<PolicyContainer> WorkletEnvironmentSettingsObject::policy_container() const
{
    return m_policy_container;
}

}
