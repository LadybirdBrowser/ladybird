/*
 * Copyright (c) 2024-2025, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <LibCore/ImmutableBytes.h>
#include <LibWeb/Export.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/HTML/WorkerGlobalScope.h>
#include <LibWebCommon/ServiceWorker/ServiceWorkerTypes.h>

namespace Web::ServiceWorker {

WEB_API ServiceWorkerScriptResource script_resource_from_response(URL::URL, Fetch::Infrastructure::ResponseView const&, ReadonlyBytes body);
WEB_API GC::Ref<Fetch::Infrastructure::ResponseView> response_from_script_resource(ServiceWorkerScriptResource const&);

// https://w3c.github.io/ServiceWorker/#serviceworkerglobalscope
class WEB_API ServiceWorkerGlobalScope : public HTML::WorkerGlobalScope {
    WEB_WRAPPABLE(ServiceWorkerGlobalScope, HTML::WorkerGlobalScope);
    GC_DECLARE_ALLOCATOR(ServiceWorkerGlobalScope);

public:
    virtual ~ServiceWorkerGlobalScope() override;

    [[nodiscard]] GC::Ref<CookieStore::CookieStore> cookie_store();

    GC::Ref<WebIDL::Promise> skip_waiting();
    void skip_waiting_finished(ServiceWorkerRequestId);

    GC::Ref<Clients> clients();
    GC::Ref<ServiceWorkerRegistration> registration();
    GC::Ref<ServiceWorker> service_worker();

    void set_service_worker(ServiceWorkerDescriptor service_worker) { m_service_worker = move(service_worker); }
    void set_registration(ServiceWorkerRegistrationSnapshot registration) { m_registration = move(registration); }
    bool is_active_worker() const { return m_registration.active_worker.has_value() && m_registration.active_worker->id == m_service_worker.id; }
    void service_worker_state_changed(ServiceWorkerDescriptor const&);
    void registration_state_changed(ServiceWorkerRegistrationSlot, Optional<ServiceWorkerDescriptor>);
    void prune_script_resource_map();
    void set_imported_script_resources(Vector<ServiceWorkerScriptResource>);

    virtual HTML::PerformTheFetchHook import_scripts_perform_the_fetch_hook() override;

protected:
    explicit ServiceWorkerGlobalScope(GC::Ref<Web::Page>);

private:
    virtual void initialize_web_interfaces_impl() override;
    virtual void visit_edges(Cell::Visitor&) override;

    GC::Ptr<CookieStore::CookieStore> m_cookie_store;
    GC::Ptr<Clients> m_clients;

    // https://w3c.github.io/ServiceWorker/#serviceworkerglobalscope-service-worker
    ServiceWorkerDescriptor m_service_worker;
    ServiceWorkerRegistrationSnapshot m_registration;

    struct ScriptResource {
        GC::Ref<Fetch::Infrastructure::ResponseView> response;
        Core::ImmutableBytes body;
    };

    void fetch_imported_script(NonnullRefPtr<Fetch::Infrastructure::Request>, HTML::ProcessCustomFetchResponse);

    // https://w3c.github.io/ServiceWorker/#dfn-script-resource-map
    OrderedHashMap<URL::URL, ScriptResource> m_script_resource_map;

    // https://w3c.github.io/ServiceWorker/#dfn-set-of-used-scripts
    Vector<URL::URL> m_set_of_used_scripts;

    HashMap<ServiceWorkerRequestId, GC::Ref<WebIDL::Promise>> m_skip_waiting_promises;
    ServiceWorkerRequestId m_next_skip_waiting_request_id { 0 };
};

}
