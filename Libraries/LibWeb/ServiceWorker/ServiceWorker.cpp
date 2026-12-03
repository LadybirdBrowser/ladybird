/*
 * Copyright (c) 2024, Andrew Kaster <andrew@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/ServiceWorker/ServiceWorker.h>
#include <LibWeb/ServiceWorker/ServiceWorkerRecord.h>

namespace Web::ServiceWorker {

extern "C" {
// Declared in Bindings/Rust/src/service_worker/service_worker.rs.
ServiceWorker* web_rust_service_worker_create(JSVM*, void* realm, ServiceWorkerRecord*, Bindings::ServiceWorkerState);

FlatPtr web_service_worker_record_script_url(ServiceWorkerRecord*);
}

GC::Ref<ServiceWorker> ServiceWorker::create(HTML::EnvironmentSettingsObject& environment, ServiceWorkerRecord& service_worker)
{
    return *web_rust_service_worker_create(JS::HostABI::vm_to_abi(environment.realm().vm()), &environment.realm(), &service_worker, service_worker.state);
}

FlatPtr web_service_worker_record_script_url(ServiceWorkerRecord* service_worker)
{
    return Utf16String::from_ascii_without_validation(service_worker->script_url.serialize().bytes()).into_raw();
}

}
