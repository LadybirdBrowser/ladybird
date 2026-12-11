/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/ByteString.h>
#include <AK/Optional.h>
#include <AK/Types.h>
#include <AK/Variant.h>
#include <AK/Vector.h>
#include <LibGC/Forward.h>
#include <LibHTTP/Header.h>
#include <LibURL/Origin.h>
#include <LibURL/URL.h>
#include <LibWebCommon/Bindings/Client.h>
#include <LibWebCommon/Bindings/Clients.h>
#include <LibWebCommon/Bindings/Document.h>
#include <LibWebCommon/Bindings/ServiceWorker.h>
#include <LibWebCommon/Bindings/ServiceWorkerRegistration.h>
#include <LibWebCommon/Export.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/HTML/Scripting/EnvironmentId.h>
#include <LibWebCommon/HTML/Scripting/SerializedEnvironmentSettingsObject.h>
#include <LibWebCommon/HTML/WorkerTypes.h>
#include <LibWebCommon/ServiceWorker/ServiceWorkerDescriptor.h>
#include <LibWebCommon/ServiceWorker/ServiceWorkerIds.h>

namespace Web::ServiceWorker {

using ServiceWorkerUpdateViaCache = Bindings::ServiceWorkerUpdateViaCache;

// The largest body of a script that a service worker can have.
constexpr u64 MAX_SCRIPT_SIZE = 16 * MiB;

// https://w3c.github.io/ServiceWorker/#dfn-job-type
enum class ServiceWorkerJobType : u8 {
    Register,
    Update,
    Unregister,
};

enum class ServiceWorkerJobError : u8 {
    TypeError,
    SecurityError,
};

// https://w3c.github.io/ServiceWorker/#update-registration-state-algorithm
enum class ServiceWorkerRegistrationSlot : u8 {
    Installing,
    Waiting,
    Active,
};

enum class ServiceWorkerLifecycleEvent : u8 {
    Install,
    Activate,
};

// https://w3c.github.io/ServiceWorker/#run-service-worker-algorithm
enum class RunServiceWorkerResult : u8 {
    Failure,
    AbruptCompletion,
    NormalCompletion,
};

// https://w3c.github.io/ServiceWorker/#dfn-service-worker-client
struct ServiceWorkerClientSnapshot {
    HTML::EnvironmentId id;
    URL::URL url;
    Bindings::ClientType type { Bindings::ClientType::Window };
    Bindings::FrameType frame_type { Bindings::FrameType::None };
    Bindings::DocumentVisibilityState visibility_state { Bindings::DocumentVisibilityState::Hidden };
    bool focused { false };
    Vector<String> ancestor_origins;
};

using ServiceWorkerMessageSource = Variant<ServiceWorkerClientSnapshot, ServiceWorkerDescriptor>;

struct ServiceWorkerRegistrationSnapshot {
    ServiceWorkerRegistrationId id { 0 };
    URL::URL scope_url;
    ServiceWorkerUpdateViaCache update_via_cache { ServiceWorkerUpdateViaCache::Imports };
    Optional<ServiceWorkerDescriptor> installing_worker;
    Optional<ServiceWorkerDescriptor> waiting_worker;
    Optional<ServiceWorkerDescriptor> active_worker;
};

// https://w3c.github.io/ServiceWorker/#dfn-job
struct ServiceWorkerJobRequest {
    ServiceWorkerRequestId request_id { 0 };
    ServiceWorkerJobType job_type { ServiceWorkerJobType::Register };
    HTML::SerializedEnvironmentSettingsObject client;
    URL::URL scope_url;
    Optional<URL::URL> script_url;
    HTML::WorkerType worker_type { HTML::WorkerType::Classic };
    ServiceWorkerUpdateViaCache update_via_cache { ServiceWorkerUpdateViaCache::Imports };
    bool client_has_dispatched_dom_content_loaded { false };

    // The registration of the ServiceWorkerRegistration object that update() was called on.
    Optional<ServiceWorkerRegistrationId> registration_id;
};

using ServiceWorkerJobResult = Variant<ServiceWorkerRegistrationSnapshot, bool, ServiceWorkerJobError>;

struct ServiceWorkerControllerMatch {
    ServiceWorkerDescriptor active_worker;
    ServiceWorkerRegistrationSnapshot registration;
};

// https://w3c.github.io/ServiceWorker/#navigationpreloadmanager
enum class ServiceWorkerNavigationPreloadOperation : u8 {
    Enable,
    Disable,
    SetHeaderValue,
    GetState,
};

// The longest navigation preload header value that a registration can have, once normalized.
constexpr size_t MAX_NAVIGATION_PRELOAD_HEADER_VALUE_LENGTH = 8 * KiB;

// https://w3c.github.io/ServiceWorker/#dictdef-navigationpreloadstate
struct ServiceWorkerNavigationPreloadState {
    bool enabled { false };
    ByteString header_value;
};

// https://w3c.github.io/ServiceWorker/#dfn-script-resource-map
struct ServiceWorkerScriptResource {
    URL::URL url;
    Optional<URL::URL> response_url;
    u16 status { 200 };
    Vector<HTTP::Header> header_list;
    ByteBuffer body;
    bool is_cors_cross_origin { false };
};

// https://w3c.github.io/ServiceWorker/#run-service-worker-algorithm
struct ServiceWorkerStartRequest {
    ServiceWorkerDescriptor worker;
    HTML::WorkerType worker_type { HTML::WorkerType::Classic };
    ServiceWorkerRegistrationSnapshot registration;

    // https://w3c.github.io/ServiceWorker/#setup-serviceworkerglobalscope
    HTML::EnvironmentId environment_id;
    URL::Origin origin;
    bool has_cross_site_ancestor { false };
    Optional<URL::Origin> top_level_origin;

    // https://w3c.github.io/ServiceWorker/#dfn-script-resource-map
    Vector<ServiceWorkerScriptResource> script_resources;

    u64 extendable_event_timeout_ms { 0 };

    // https://w3c.github.io/ServiceWorker/#dfn-force-bypass-cache-for-import-scripts-flag
    bool force_bypass_cache_for_import_scripts { false };

    // https://w3c.github.io/ServiceWorker/#service-worker-registration-stale
    bool registration_is_stale { false };
};

}

GC_UNTRACED_CAPTURE(Web::ServiceWorker::ServiceWorkerClientSnapshot);
GC_UNTRACED_CAPTURE(Web::ServiceWorker::ServiceWorkerDescriptor);
GC_UNTRACED_CAPTURE(Web::ServiceWorker::ServiceWorkerRegistrationSnapshot);

#include <LibWebCommon/ServiceWorker/ServiceWorkerTypesCodecs.h>
