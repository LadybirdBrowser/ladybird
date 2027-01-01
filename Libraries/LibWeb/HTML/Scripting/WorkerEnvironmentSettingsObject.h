/*
 * Copyright (c) 2022, Ben Abraham <ben.d.abraham@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibURL/URL.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWebCommon/MixedContent/ProhibitsMixedSecurityContexts.h>

namespace Web::HTML {

class WEB_API WorkerEnvironmentSettingsObject final
    : public EnvironmentSettingsObject {
    GC_CELL(WorkerEnvironmentSettingsObject, EnvironmentSettingsObject);
    GC_DECLARE_ALLOCATOR(WorkerEnvironmentSettingsObject);

public:
    WorkerEnvironmentSettingsObject(GC::Ref<Page>, GC::Ref<GC::Cell> execution_context, WorkerGlobalScope&, URL::Origin const& origin, bool outside_settings_has_cross_site_ancestor, bool outside_settings_is_part_of_the_browser, HighResolutionTime::DOMHighResTimeStamp unsafe_worker_creation_time, Optional<u64> agent_cluster_id, CrossOriginIsolationMode agent_cluster_cross_origin_isolation_mode);

    static GC::Ref<WorkerEnvironmentSettingsObject> setup(GC::Ref<Page> page, GC::Ref<GC::Cell> execution_context, SerializedEnvironmentSettingsObject const& outside_settings, HighResolutionTime::DOMHighResTimeStamp unsafe_worker_creation_time, URL::Origin const& origin, EnvironmentId const& id);
    static GC::Ref<WorkerEnvironmentSettingsObject> create_for_service_worker(GC::Ref<Page> page, GC::Ref<GC::Cell> execution_context, URL::Origin const& origin, bool has_cross_site_ancestor, Optional<URL::Origin> const& top_level_origin, HighResolutionTime::DOMHighResTimeStamp unsafe_creation_time, EnvironmentId const& id);

    virtual ~WorkerEnvironmentSettingsObject() override = default;

    virtual GC::Ptr<DOM::Document> responsible_document() override { return nullptr; }
    virtual NonnullRefPtr<PolicyContainer> policy_container() const override;

    void set_agent_cluster_cross_origin_isolation_mode(CrossOriginIsolationMode mode) { m_core.agent_cluster_cross_origin_isolation_mode = mode; }

    bool outside_settings_is_part_of_the_browser() const { return m_outside_settings_is_part_of_the_browser; }

    // Whether the outside settings prohibited mixed security contexts as the worker was set up. A service worker has
    // no outside settings, and none that prohibit.
    MixedContent::ProhibitsMixedSecurityContexts outside_settings_prohibits_mixed_security_contexts() const { return m_outside_settings_prohibits_mixed_security_contexts; }

private:
    bool m_outside_settings_is_part_of_the_browser;
    MixedContent::ProhibitsMixedSecurityContexts m_outside_settings_prohibits_mixed_security_contexts { MixedContent::ProhibitsMixedSecurityContexts::DoesNotRestrictMixedSecurityContexts };
};

}
