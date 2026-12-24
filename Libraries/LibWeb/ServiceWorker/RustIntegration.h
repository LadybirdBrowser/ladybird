/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/String.h>
#include <LibWebCommon/ServiceWorker/ServiceWorkerTypes.h>

namespace Web::ServiceWorker {

struct FfiServiceWorkerDescriptor {
    bool exists { false };
    u64 id { 0 };
    ReadonlyBytes script_url;
    u8 state { 0 };
};

struct FfiServiceWorkerRegistrationSnapshot {
    u64 id { 0 };
    ReadonlyBytes scope_url;
    u8 update_via_cache { 0 };
    FfiServiceWorkerDescriptor installing_worker;
    FfiServiceWorkerDescriptor waiting_worker;
    FfiServiceWorkerDescriptor active_worker;
};

struct SerializedRegistrationSnapshotURLs {
    String scope_url;
    String installing_worker_script_url;
    String waiting_worker_script_url;
    String active_worker_script_url;
};

// The returned structs point into the strings, which hold the serialized URLs.
FfiServiceWorkerDescriptor descriptor_to_ffi(Optional<ServiceWorkerDescriptor> const&, String& script_url);
FfiServiceWorkerRegistrationSnapshot snapshot_to_ffi(ServiceWorkerRegistrationSnapshot const&, SerializedRegistrationSnapshotURLs&);

}
