/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/HTML/Scripting/Environments.h>

namespace Web::HTML {

class WindowEnvironmentSettingsObject final : public EnvironmentSettingsObject {
    GC_CELL(WindowEnvironmentSettingsObject, EnvironmentSettingsObject);
    GC_DECLARE_ALLOCATOR(WindowEnvironmentSettingsObject);

public:
    static WEB_API void setup(Page&, URL::URL const& creation_url, GC::Ref<GC::Cell>, URL::URL const& top_level_creation_url, URL::Origin const& top_level_origin, Optional<u64> agent_cluster_id, CrossOriginIsolationMode agent_cluster_cross_origin_isolation_mode, Optional<EnvironmentId> environment_id = {});

    virtual ~WindowEnvironmentSettingsObject() override;

    virtual GC::Ptr<DOM::Document> responsible_document() override;
    virtual URL::Origin origin() const override;
    virtual NonnullRefPtr<PolicyContainer> policy_container() const override;

    // https://html.spec.whatwg.org/multipage/webappapis.html#is-origin-keyed
    bool agent_cluster_is_origin_keyed() const { return m_core.agent_cluster_is_origin_keyed; }
    void set_agent_cluster_is_origin_keyed(bool value) { m_core.agent_cluster_is_origin_keyed = value; }

private:
    WindowEnvironmentSettingsObject(GC::Ref<Page>, Window&, GC::Ref<GC::Cell>, Optional<u64> agent_cluster_id, CrossOriginIsolationMode agent_cluster_cross_origin_isolation_mode);

    Window& window() const;
};

}
