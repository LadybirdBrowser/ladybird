/*
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2024, Tim Ledbetter <timledbetter@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Random.h>
#include <LibGC/Heap.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/PrincipalHostDefined.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/DedicatedWorkerGlobalScope.h>
#include <LibWeb/HTML/Scripting/WorkerEnvironmentSettingsObject.h>
#include <LibWeb/HTML/WorkerGlobalScope.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWebCommon/HTML/PolicyContainers.h>

namespace Web::HTML {

GC_DEFINE_ALLOCATOR(WorkerEnvironmentSettingsObject);

// https://html.spec.whatwg.org/multipage/workers.html#set-up-a-worker-environment-settings-object
GC::Ref<WorkerEnvironmentSettingsObject> WorkerEnvironmentSettingsObject::setup(GC::Ref<Page> page, GC::Ref<GC::Cell> execution_context, SerializedEnvironmentSettingsObject const& outside_settings, HighResolutionTime::DOMHighResTimeStamp unsafe_worker_creation_time, URL::Origin origin, EnvironmentId id)
{
    // 1. Let realm be the value of execution context's Realm component.
    // 2. Let worker global scope be realm's global object.
    auto* worker = as_if<WorkerGlobalScope>(Bindings::global_of_realm_execution_context(execution_context));
    VERIFY(worker);

    // 3. Let origin be a unique opaque origin if worker global scope's url's scheme is "data"; otherwise outside settings's origin.
    // NB: The browser process determines it, as it holds the worker's environment too.

    // AD-HOC: A dedicated worker agent belongs to its owner's agent cluster, and a shared or service worker agent to a
    //         new one — which the spec settles while obtaining the agent, from outside settings' relevant agent. Here,
    //         the owner's cluster arrives with the serialized outside settings.
    auto agent_cluster_id = is<DedicatedWorkerGlobalScope>(*worker) ? outside_settings.agent_cluster_id : Optional<u64> { get_random<u64>() };
    auto agent_cluster_cross_origin_isolation_mode = is<DedicatedWorkerGlobalScope>(*worker) ? outside_settings.agent_cluster_cross_origin_isolation_mode : CrossOriginIsolationMode::None;

    // 4. Let settings object be a new environment settings object whose algorithms are defined as follows:
    // NOTE: See the functions defined for this class.
    // FIXME: Is it enough to cache the has_cross_site_ancestor of outside_settings, or do we need to check the live object somehow?
    auto settings_object = GC::Heap::the().allocate<WorkerEnvironmentSettingsObject>(execution_context, *worker, move(origin), outside_settings.has_cross_site_ancestor, outside_settings.is_part_of_the_browser, unsafe_worker_creation_time, agent_cluster_id, agent_cluster_cross_origin_isolation_mode);
    settings_object->target_browsing_context = nullptr;
    settings_object->m_outside_settings_prohibits_mixed_security_contexts = outside_settings.prohibits_mixed_security_contexts;

    // 5. Set settings object's id to a new unique opaque string, creation URL to worker global scope's url, top-level
    //    creation URL to null, target browsing context to null, and active service worker to null.
    // NB: The browser process generates the id, as it holds the worker's environment too. WorkerHost sets (ad-hoc) the
    //     global scope's url to be the worker URL before redirects, as the spec does not do so at that point. See
    //     https://github.com/whatwg/html/issues/11340.
    settings_object->id = move(id);
    settings_object->creation_url = worker->url();

    // 6. If worker global scope is a DedicatedWorkerGlobalScope object, then set settings object's top-level origin to
    //    outside settings's top-level origin.
    if (is<DedicatedWorkerGlobalScope>(*worker)) {
        settings_object->top_level_origin = outside_settings.environment.top_level_origin;
    }
    // 7. Otherwise, set settings object's top-level origin to an implementation-defined value.
    else {
        // FIXME: We set this to the same top-level origin as DedicatedWorkerGlobalScope objects for now, as this needs
        //        to be non-null for determining network partition keys. The spec notes:
        //
        //        See Client-Side Storage Partitioning for the latest on properly defining this.
        //        https://privacycg.github.io/storage-partitioning/
        settings_object->top_level_origin = outside_settings.environment.top_level_origin;
    }

    // 8. Set realm's [[HostDefined]] field to settings object.
    Bindings::set_host_defined_of_new_realm(execution_context, *Bindings::create_principal_host_defined(settings_object, page));

    // Non-Standard: We cannot fully initialize worker object until *after* the we set up
    //    the realm's [[HostDefined]] internal slot as the internal slot contains the web platform intrinsics
    Bindings::initialize_worker_web_interfaces(*worker);

    // 9. Return settings object.
    return settings_object;
}

GC::Ref<WorkerEnvironmentSettingsObject> WorkerEnvironmentSettingsObject::create_for_service_worker(GC::Ref<Page> page, GC::Ref<GC::Cell> execution_context, URL::Origin origin, bool has_cross_site_ancestor, Optional<URL::Origin> top_level_origin, HighResolutionTime::DOMHighResTimeStamp unsafe_creation_time, EnvironmentId id)
{
    auto* worker = as_if<WorkerGlobalScope>(Bindings::global_of_realm_execution_context(execution_context));
    VERIFY(worker);

    auto settings_object = GC::Heap::the().allocate<WorkerEnvironmentSettingsObject>(execution_context, *worker, move(origin), has_cross_site_ancestor, false, unsafe_creation_time, get_random<u64>(), CrossOriginIsolationMode::None);
    settings_object->id = move(id);
    settings_object->creation_url = worker->url();
    settings_object->top_level_creation_url = {};
    settings_object->top_level_origin = move(top_level_origin);
    settings_object->target_browsing_context = nullptr;

    Bindings::set_host_defined_of_new_realm(execution_context, *Bindings::create_principal_host_defined(settings_object, page));
    Bindings::initialize_worker_web_interfaces(*worker);

    return settings_object;
}

// https://html.spec.whatwg.org/multipage/workers.html#script-settings-for-workers:api-base-url
URL::URL WorkerEnvironmentSettingsObject::api_base_url() const
{
    // Return worker global scope's url.
    return m_global_scope->url();
}

// https://html.spec.whatwg.org/multipage/workers.html#script-settings-for-workers:concept-settings-object-origin-2
URL::Origin WorkerEnvironmentSettingsObject::origin() const
{
    // Return origin.
    return m_origin;
}

// https://html.spec.whatwg.org/multipage/workers.html#script-settings-for-workers:concept-settings-object-has-cross-site-ancestor
bool WorkerEnvironmentSettingsObject::has_cross_site_ancestor() const
{
    // 1. If outside settings's has cross-site ancestor is true, then return true.
    if (m_outside_settings_has_cross_site_ancestor)
        return true;

    // 2. If worker global scope's url's scheme is "data", then return true.
    if (m_global_scope->url().scheme() == "data"sv)
        return true;

    // 3. Return false.
    return false;
}

// https://html.spec.whatwg.org/multipage/workers.html#script-settings-for-workers:concept-settings-object-policy-container
NonnullRefPtr<PolicyContainer> WorkerEnvironmentSettingsObject::policy_container() const
{
    // Return worker global scope's policy container.
    return m_global_scope->policy_container();
}

// https://html.spec.whatwg.org/multipage/workers.html#script-settings-for-workers:concept-settings-object-cross-origin-isolated-capability
CanUseCrossOriginIsolatedAPIs WorkerEnvironmentSettingsObject::cross_origin_isolated_capability() const
{
    // Return worker global scope's cross-origin isolated capability.
    return m_global_scope->cross_origin_isolated_capability() ? CanUseCrossOriginIsolatedAPIs::Yes : CanUseCrossOriginIsolatedAPIs::No;
}

// https://html.spec.whatwg.org/multipage/workers.html#script-settings-for-workers:concept-settings-object-time-origin
double WorkerEnvironmentSettingsObject::time_origin() const
{
    // Return the result of coarsening unsafeWorkerCreationTime with worker global scope's cross-origin isolated capability.
    return HighResolutionTime::coarsen_time(m_unsafe_worker_creation_time, cross_origin_isolated_capability());
}

void WorkerEnvironmentSettingsObject::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_global_scope);
}

}
