/*
 * Copyright (c) 2022, Ben Abraham <ben.d.abraham@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibURL/URL.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/MixedContent/ProhibitsMixedSecurityContexts.h>

namespace Web::HTML {

class WEB_API WorkerEnvironmentSettingsObject final
    : public EnvironmentSettingsObject {
    GC_CELL(WorkerEnvironmentSettingsObject, EnvironmentSettingsObject);
    GC_DECLARE_ALLOCATOR(WorkerEnvironmentSettingsObject);

public:
    WorkerEnvironmentSettingsObject(GC::Ref<GC::Cell> execution_context, GC::Ref<WorkerGlobalScope> global_scope, URL::Origin origin, bool outside_settings_has_cross_site_ancestor, bool outside_settings_is_part_of_the_browser, HighResolutionTime::DOMHighResTimeStamp unsafe_worker_creation_time, Optional<u64> agent_cluster_id, CrossOriginIsolationMode agent_cluster_cross_origin_isolation_mode)
        : EnvironmentSettingsObject(execution_context)
        , m_origin(move(origin))
        , m_outside_settings_has_cross_site_ancestor(outside_settings_has_cross_site_ancestor)
        , m_outside_settings_is_part_of_the_browser(outside_settings_is_part_of_the_browser)
        , m_global_scope(global_scope)
        , m_unsafe_worker_creation_time(unsafe_worker_creation_time)
        , m_agent_cluster_id(agent_cluster_id)
        , m_agent_cluster_cross_origin_isolation_mode(agent_cluster_cross_origin_isolation_mode)
    {
    }

    static GC::Ref<WorkerEnvironmentSettingsObject> setup(GC::Ref<Page> page, GC::Ref<GC::Cell> execution_context, SerializedEnvironmentSettingsObject const& outside_settings, HighResolutionTime::DOMHighResTimeStamp unsafe_worker_creation_time, URL::Origin origin, EnvironmentId id);
    static GC::Ref<WorkerEnvironmentSettingsObject> create_for_service_worker(GC::Ref<Page> page, GC::Ref<GC::Cell> execution_context, URL::Origin origin, bool has_cross_site_ancestor, Optional<URL::Origin> top_level_origin, HighResolutionTime::DOMHighResTimeStamp unsafe_creation_time, EnvironmentId id);

    virtual ~WorkerEnvironmentSettingsObject() override = default;

    virtual GC::Ptr<DOM::Document> responsible_document() override { return nullptr; }
    virtual URL::URL api_base_url() const override;
    virtual URL::Origin origin() const override;
    virtual bool has_cross_site_ancestor() const override;
    virtual NonnullRefPtr<PolicyContainer> policy_container() const override;
    virtual CanUseCrossOriginIsolatedAPIs cross_origin_isolated_capability() const override;
    virtual Optional<u64> agent_cluster_id() const override { return m_agent_cluster_id; }
    virtual CrossOriginIsolationMode agent_cluster_cross_origin_isolation_mode() const override { return m_agent_cluster_cross_origin_isolation_mode; }
    void set_agent_cluster_cross_origin_isolation_mode(CrossOriginIsolationMode mode) { m_agent_cluster_cross_origin_isolation_mode = mode; }
    virtual double time_origin() const override;

    bool outside_settings_is_part_of_the_browser() const { return m_outside_settings_is_part_of_the_browser; }

    // Whether the outside settings prohibited mixed security contexts as the worker was set up. A service worker has
    // no outside settings, and none that prohibit.
    MixedContent::ProhibitsMixedSecurityContexts outside_settings_prohibits_mixed_security_contexts() const { return m_outside_settings_prohibits_mixed_security_contexts; }

private:
    virtual void visit_edges(GC::Cell::Visitor&) override;

    URL::Origin m_origin;
    bool m_outside_settings_has_cross_site_ancestor;
    bool m_outside_settings_is_part_of_the_browser;
    MixedContent::ProhibitsMixedSecurityContexts m_outside_settings_prohibits_mixed_security_contexts { MixedContent::ProhibitsMixedSecurityContexts::DoesNotRestrictMixedSecurityContexts };

    GC::Ref<WorkerGlobalScope> m_global_scope;

    HighResolutionTime::DOMHighResTimeStamp m_unsafe_worker_creation_time { 0 };
    Optional<u64> m_agent_cluster_id;
    CrossOriginIsolationMode m_agent_cluster_cross_origin_isolation_mode { CrossOriginIsolationMode::None };
};

}
