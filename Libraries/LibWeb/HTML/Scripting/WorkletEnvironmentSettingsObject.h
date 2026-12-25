/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibURL/URL.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/Scripting/Environments.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/worklets.html#set-up-a-worklet-environment-settings-object
class WEB_API WorkletEnvironmentSettingsObject final
    : public EnvironmentSettingsObject {
    GC_CELL(WorkletEnvironmentSettingsObject, EnvironmentSettingsObject);
    GC_DECLARE_ALLOCATOR(WorkletEnvironmentSettingsObject);

public:
    static GC::Ref<WorkletEnvironmentSettingsObject> setup(GC::Ref<Page>, GC::Ref<GC::Cell>, GC::Ref<WorkletGlobalScope>, EnvironmentSettingsObject& outside_settings);

    virtual ~WorkletEnvironmentSettingsObject() override = default;

    virtual GC::Ptr<DOM::Document> responsible_document() override { return nullptr; }
    virtual NonnullRefPtr<PolicyContainer> policy_container() const override;

private:
    WorkletEnvironmentSettingsObject(GC::Ref<Page>, GC::Ref<GC::Cell>, WorkletGlobalScope&, URL::URL const& api_base_url, NonnullRefPtr<PolicyContainer>, EnvironmentSettingsObject& outside_settings);

    NonnullRefPtr<PolicyContainer> m_policy_container;
};

}
