/*
 * Copyright (c) 2021-2025, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2024, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16String.h>
#include <LibFetch/Fetch/Infrastructure/KeepaliveQuotaAccountant.h>
#include <LibFetch/HTML/Scripting/EnvironmentSettingsObjectAddress.h>
#include <LibGC/Cell.h>
#include <LibURL/Origin.h>
#include <LibURL/URL.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Export.h>
#include <LibWeb/Fetch/Infrastructure/FetchRecord.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWebCommon/HTML/Scripting/EnvironmentId.h>
#include <LibWebCommon/HTML/Scripting/SerializedEnvironment.h>
#include <LibWebCommon/HTML/Scripting/SerializedEnvironmentSettingsObject.h>
#include <LibWebCommon/ServiceWorker/ServiceWorkerTypes.h>

namespace Web::Bindings {

class PrincipalHostDefined;

}

namespace Web::HTML {

enum class RunScriptDecision {
    Run,
    DoNotRun,
};

// https://html.spec.whatwg.org/multipage/webappapis.html#environment-settings-object
// NB: Every environment of an agent is an environment settings object. The Hub holds those that a navigation reserves.
struct WEB_API EnvironmentSettingsObject : public GC::Cell {
    GC_CELL(EnvironmentSettingsObject, GC::Cell);

protected:
    // NB: The state that Rust reads, see Rust/src/html/environments.rs, which must come first.
    DOM::RustFFI::EnvironmentSettingsObjectCore m_core;

public:
    virtual ~EnvironmentSettingsObject() override;

    virtual void finalize() override;

    // https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-id
    EnvironmentId id() const;
    void set_id(EnvironmentId const&);

    // https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-creation-url
    URL::URL creation_url() const;
    void set_creation_url(URL::URL const&);

    // https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-top-level-creation-url
    Optional<URL::URL> top_level_creation_url() const;
    void set_top_level_creation_url(Optional<URL::URL> const&);

    // https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-top-level-origin
    Optional<URL::Origin> top_level_origin() const;
    void set_top_level_origin(Optional<URL::Origin> const&);

    // https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-active-service-worker
    Optional<ServiceWorker::ServiceWorkerDescriptor> active_service_worker;

    // https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-execution-ready-flag
    bool execution_ready() const { return m_core.execution_ready; }
    void set_execution_ready(bool execution_ready) { m_core.execution_ready = execution_ready; }

    [[nodiscard]] SerializedEnvironment serialized_environment() const;

    EnvironmentSettingsObjectAddress address() const { return m_address; }

    // https://html.spec.whatwg.org/multipage/webappapis.html#responsible-document
    virtual GC::Ptr<DOM::Document> responsible_document() = 0;

    // https://html.spec.whatwg.org/multipage/webappapis.html#api-base-url
    URL::URL api_base_url() const;

    // https://html.spec.whatwg.org/multipage/webappapis.html#concept-settings-object-origin
    virtual URL::Origin origin() const;

    // https://html.spec.whatwg.org/multipage/webappapis.html#concept-settings-object-has-cross-site-ancestor
    bool has_cross_site_ancestor() const;

    // A policy container https://html.spec.whatwg.org/multipage/webappapis.html#concept-settings-object-policy-container
    virtual NonnullRefPtr<PolicyContainer> policy_container() const = 0;

    // https://html.spec.whatwg.org/multipage/webappapis.html#concept-settings-object-cross-origin-isolated-capability
    CanUseCrossOriginIsolatedAPIs cross_origin_isolated_capability() const;

    // https://tc39.es/ecma262/#sec-agent-clusters
    Optional<u64> agent_cluster_id() const { return m_core.has_agent_cluster_id ? m_core.agent_cluster_id : Optional<u64> {}; }

    // https://html.spec.whatwg.org/multipage/webappapis.html#agent-cluster-cross-origin-isolation
    CrossOriginIsolationMode agent_cluster_cross_origin_isolation_mode() const { return m_core.agent_cluster_cross_origin_isolation_mode; }

    // https://html.spec.whatwg.org/multipage/webappapis.html#concept-settings-object-time-origin
    double time_origin() const;

    Page& page();
    // NB: The [[HostDefined]] field of the principal realm, which every realm of a wrapper world for the global names.
    Bindings::PrincipalHostDefined& principal_host_defined();
    // The object that the global object wraps, which is the same in every world.
    Bindings::Wrappable& global_object_impl();
    Bindings::Wrappable const& global_object_impl() const;
    EventLoop& responsible_event_loop();

    // https://fetch.spec.whatwg.org/#concept-fetch-group
    auto& fetch_group() { return m_fetch_group; }
    Fetch::Infrastructure::KeepaliveQuotaAccountant& keepalive_quota_accountant() { return m_keepalive_quota_accountant; }

    SerializedEnvironmentSettingsObject serialize();
    HostedEnvironmentSettings settings_for_the_hub();

    // https://html.spec.whatwg.org/multipage/webappapis.html#environment-discarding-steps
    void discard_environment();

    void add_owned_worker_agent(WorkerAgentParent&);
    void remove_owned_worker_agent(WorkerAgentParent&);
    void release_owned_worker_agents();

protected:
    // NB: The settings object takes ownership of the state.
    EnvironmentSettingsObject(GC::Ref<GC::Cell> realm_execution_context, GC::Ref<DOM::EventTarget> global_scope, DOM::RustFFI::EnvironmentSettingsObjectState*, Optional<u64> agent_cluster_id, CrossOriginIsolationMode agent_cluster_cross_origin_isolation_mode);

    virtual void visit_edges(Cell::Visitor&) override;

private:
    EnvironmentSettingsObjectAddress m_address;

    GC::Ptr<EventLoop> m_responsible_event_loop;

    // https://fetch.spec.whatwg.org/#concept-fetch-record
    // A fetch group holds an ordered list of fetch records
    Fetch::Infrastructure::FetchRecord::List m_fetch_group;
    NonnullRefPtr<Fetch::Infrastructure::KeepaliveQuotaAccountant> m_keepalive_quota_accountant;

    Vector<GC::Ref<WorkerAgentParent>> m_owned_worker_agents;
};

// NB: Script of a wrapper world other than the main one bypasses disabled scripting, see can_run_script().
enum class BypassDisabledScripting {
    No,
    Yes,
};
RunScriptDecision can_run_script(EnvironmentSettingsObject const&, BypassDisabledScripting = BypassDisabledScripting::No);
bool is_scripting_enabled(EnvironmentSettingsObject const&);
bool is_scripting_disabled(EnvironmentSettingsObject const&);
void prepare_to_run_script(EnvironmentSettingsObject&);
void clean_up_after_running_script(EnvironmentSettingsObject const&);
WEB_API void prepare_to_run_callback(EnvironmentSettingsObject&);
WEB_API void clean_up_after_running_callback(EnvironmentSettingsObject const&);

WEB_API GC::Ptr<EnvironmentSettingsObject> environment_settings_object_at(EnvironmentSettingsObjectAddress);
WEB_API GC::Ptr<EnvironmentSettingsObject> environment_settings_object_with_id(EnvironmentId const&);

WEB_API EnvironmentSettingsObject& incumbent_settings_object();
WEB_API Window& incumbent_window();

EnvironmentSettingsObject& current_settings_object();

WEB_API EnvironmentSettingsObject& relevant_settings_object(DOM::Node const&);
WEB_API EnvironmentSettingsObject& relevant_settings_object(Window const&);
WEB_API EnvironmentSettingsObject& relevant_settings_object(WorkerGlobalScope const&);
WEB_API EnvironmentSettingsObject& relevant_settings_object_of_global_scope(DOM::EventTarget const&);

WEB_API Window& relevant_window(DOM::Node const&);

EnvironmentSettingsObject& entry_settings_object();
[[nodiscard]] WEB_API bool is_secure_context(EnvironmentSettingsObject const&);
[[nodiscard]] bool is_non_secure_context(EnvironmentSettingsObject const&);

}
