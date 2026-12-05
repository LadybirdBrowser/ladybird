/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibURL/URL.h>
#include <LibWebCommon/Bindings/ServiceWorker.h>
#include <LibWebCommon/ServiceWorker/ServiceWorkerIds.h>

namespace Web::ServiceWorker {

using ServiceWorkerState = Bindings::ServiceWorkerState;

// https://w3c.github.io/ServiceWorker/#dfn-service-worker
struct ServiceWorkerDescriptor {
    ServiceWorkerId id { 0 };
    URL::URL script_url;
    ServiceWorkerState state { ServiceWorkerState::Parsed };
};

}
