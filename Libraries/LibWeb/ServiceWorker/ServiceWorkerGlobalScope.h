/*
 * Copyright (c) 2024-2025, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibCore/ImmutableBytes.h>
#include <LibWeb/Export.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/HTML/Scripting/Fetching.h>
#include <LibWeb/HTML/WorkerGlobalScope.h>
#include <LibWebCommon/ServiceWorker/ServiceWorkerTypes.h>

namespace Web::ServiceWorker {

WEB_API ServiceWorkerScriptResource script_resource_from_response(URL::URL, Fetch::Infrastructure::ResponseView const&, ReadonlyBytes body);
WEB_API GC::Ref<Fetch::Infrastructure::ResponseView> response_from_script_resource(ServiceWorkerScriptResource const&);

// https://w3c.github.io/ServiceWorker/#serviceworkerglobalscope
class WEB_API ServiceWorkerGlobalScope : public HTML::WorkerGlobalScope {
    GC_CELL(ServiceWorkerGlobalScope, HTML::WorkerGlobalScope);
    GC_DECLARE_ALLOCATOR(ServiceWorkerGlobalScope);

public:
    static constexpr u8 event_target_core_flag = DOM::RustFFI::EVENT_TARGET_IS_SERVICE_WORKER_GLOBAL_SCOPE;

    virtual ~ServiceWorkerGlobalScope() override;

    void set_service_worker(ServiceWorkerDescriptor const&);
    void set_registration(ServiceWorkerRegistrationSnapshot const&);
    void service_worker_state_changed(ServiceWorkerDescriptor const&);
    void registration_state_changed(ServiceWorkerRegistrationSlot, Optional<ServiceWorkerDescriptor> const&);
    void registration_update_via_cache_changed(ServiceWorkerUpdateViaCache);
    void prune_script_resource_map();
    void set_force_bypass_cache_for_import_scripts(bool);
    void set_registration_is_stale(bool);
    void set_imported_script_resources(Vector<ServiceWorkerScriptResource>);

    HTML::PerformTheFetchHook module_scripts_perform_the_fetch_hook(GC::Ref<Fetch::Infrastructure::ResponseView> script_response, Core::ImmutableBytes const& script_body);
    bool is_async_module(HTML::ModuleScript&) const;

protected:
    explicit ServiceWorkerGlobalScope(GC::Ref<Web::Page>);

private:
    virtual void visit_edges(Cell::Visitor&) override;

    GC::Ref<GC::ForeignCell> service_worker_state() const { return m_core.state.as_nonnull(); }

    alignas(HTML::WorkerGlobalScope) DOM::RustFFI::ServiceWorkerGlobalScopeCore m_core {};
};

}
