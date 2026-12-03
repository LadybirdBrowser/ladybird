/*
 * Copyright (c) 2024, Tim Ledbetter <tim.ledbetter@ladybird.org>
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibURL/RustIntegration.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/ServiceWorker/Job.h>
#include <LibWeb/ServiceWorker/Registration.h>
#include <LibWeb/ServiceWorker/ServiceWorkerContainer.h>
#include <LibWeb/ServiceWorker/ServiceWorkerRegistration.h>
#include <LibWeb/WebIDL/Promise.h>

namespace Web::ServiceWorker {

extern "C" {
// Declared in Bindings/Rust/src/service_worker/service_worker_container.rs.
ServiceWorkerContainer* web_rust_service_worker_container_create(JSVM*, HTML::EnvironmentSettingsObject*);

ServiceWorkerRegistration* web_service_worker_match_registration_object(URL::FFI::FfiOrigin const*, URL::FFI::RustUrl const*, WebIDL::Promise*, bool require_active_worker);
void web_service_worker_for_each_registration_object(URL::FFI::FfiOrigin const*, WebIDL::Promise*, void* registration_objects, void (*on_registration_object)(void*, ServiceWorkerRegistration*));
void web_service_worker_schedule_register_job(URL::FFI::FfiOrigin const*, URL::FFI::RustUrl const* scope_url, URL::FFI::RustUrl const* script_url, WebIDL::Promise*, HTML::EnvironmentSettingsObject* client, URL::FFI::RustUrl const* referrer, Bindings::WorkerType, Bindings::ServiceWorkerUpdateViaCache);
}

GC::Ref<ServiceWorkerContainer> ServiceWorkerContainer::create(HTML::EnvironmentSettingsObject& service_worker_client)
{
    return *web_rust_service_worker_container_create(JS::HostABI::vm_to_abi(service_worker_client.realm().vm()), &service_worker_client);
}

static URL::URL url_from_rust(URL::FFI::RustUrl const& rust_url)
{
    URL::URL url;
    url.set_from_rust(rust_url);
    return url;
}

ServiceWorkerRegistration* web_service_worker_match_registration_object(URL::FFI::FfiOrigin const* storage_key_origin, URL::FFI::RustUrl const* url, WebIDL::Promise* promise, bool require_active_worker)
{
    StorageAPI::StorageKey const storage_key { URL::RustIntegration::origin_from_ffi(*storage_key_origin) };
    auto registration = Registration::match(storage_key, url_from_rust(*url));
    if (!registration.has_value() || (require_active_worker && !registration->active_worker()))
        return nullptr;
    return HTML::relevant_settings_object(promise->promise()).get_service_worker_registration_object(*registration).ptr();
}

void web_service_worker_for_each_registration_object(URL::FFI::FfiOrigin const* storage_key_origin, WebIDL::Promise* promise, void* registration_objects, void (*on_registration_object)(void*, ServiceWorkerRegistration*))
{
    StorageAPI::StorageKey const storage_key { URL::RustIntegration::origin_from_ffi(*storage_key_origin) };
    for (auto const* registration : Registration::for_storage_key(storage_key))
        on_registration_object(registration_objects, HTML::relevant_settings_object(promise->promise()).get_service_worker_registration_object(*registration).ptr());
}

void web_service_worker_schedule_register_job(URL::FFI::FfiOrigin const* storage_key_origin, URL::FFI::RustUrl const* scope_url, URL::FFI::RustUrl const* script_url, WebIDL::Promise* promise, HTML::EnvironmentSettingsObject* client, URL::FFI::RustUrl const* referrer, Bindings::WorkerType worker_type, Bindings::ServiceWorkerUpdateViaCache update_via_cache)
{
    StorageAPI::StorageKey const storage_key { URL::RustIntegration::origin_from_ffi(*storage_key_origin) };
    auto job = Job::create(Job::Type::Register, storage_key, url_from_rust(*scope_url), url_from_rust(*script_url), promise, client);
    job->worker_type = worker_type;
    job->update_via_cache = update_via_cache;
    job->referrer = url_from_rust(*referrer);
    schedule_job(client->realm().vm(), job);
}

}
