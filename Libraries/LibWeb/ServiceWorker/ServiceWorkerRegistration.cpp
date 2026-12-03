/*
 * Copyright (c) 2024, Tim Ledbetter <tim.ledbetter@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/ServiceWorker/Registration.h>
#include <LibWeb/ServiceWorker/ServiceWorker.h>
#include <LibWeb/ServiceWorker/ServiceWorkerRegistration.h>

namespace Web::ServiceWorker {

extern "C" {
// Declared in Bindings/Rust/src/service_worker/service_worker_registration.rs.
ServiceWorkerRegistration* web_rust_service_worker_registration_create(JSVM*, void* realm, Registration const*, ServiceWorker* installing, ServiceWorker* waiting, ServiceWorker* active);

void web_service_worker_registration_unref(Registration const*);
FlatPtr web_service_worker_registration_scope_url(Registration const*);
Bindings::ServiceWorkerUpdateViaCache web_service_worker_registration_update_via_cache(Registration const*);
}

GC::Ref<ServiceWorkerRegistration> ServiceWorkerRegistration::create(HTML::EnvironmentSettingsObject& environment, Registration const& registration, GC::Ptr<ServiceWorker> installing, GC::Ptr<ServiceWorker> waiting, GC::Ptr<ServiceWorker> active)
{
    registration.ref();
    return *web_rust_service_worker_registration_create(JS::HostABI::vm_to_abi(environment.realm().vm()), &environment.realm(), &registration, installing.ptr(), waiting.ptr(), active.ptr());
}

void web_service_worker_registration_unref(Registration const* registration)
{
    registration->unref();
}

FlatPtr web_service_worker_registration_scope_url(Registration const* registration)
{
    return Utf16String::from_ascii_without_validation(registration->scope_url().serialize().bytes()).into_raw();
}

Bindings::ServiceWorkerUpdateViaCache web_service_worker_registration_update_via_cache(Registration const* registration)
{
    return registration->update_via_cache();
}

}
