/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/WorkerGlobalScope.h>
#include <LibWeb/HTML/WorkerNavigator.h>
#include <LibWeb/MediaCapabilitiesAPI/MediaCapabilities.h>
#include <LibWeb/ServiceWorker/ServiceWorkerContainer.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/worker_navigator.rs.
void* web_rust_worker_navigator_create(JSVM*, WorkerGlobalScope*);

// Called by Bindings/Rust/src/html/worker_navigator.rs.
MediaCapabilitiesAPI::MediaCapabilities* web_html_create_media_capabilities();
ServiceWorker::ServiceWorkerContainer* web_html_create_service_worker_container(EnvironmentSettingsObject*);
}

GC::Ref<WorkerNavigator> WorkerNavigator::create(WorkerGlobalScope& global_scope)
{
    return *static_cast<WorkerNavigator*>(web_rust_worker_navigator_create(JS::HostABI::vm_to_abi(JS::VM::the()), &global_scope));
}

MediaCapabilitiesAPI::MediaCapabilities* web_html_create_media_capabilities()
{
    return MediaCapabilitiesAPI::MediaCapabilities::create().ptr();
}

ServiceWorker::ServiceWorkerContainer* web_html_create_service_worker_container(EnvironmentSettingsObject* settings)
{
    return ServiceWorker::ServiceWorkerContainer::create(*settings).ptr();
}

}
