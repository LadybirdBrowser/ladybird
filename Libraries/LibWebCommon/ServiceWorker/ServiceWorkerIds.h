/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>

namespace Web::ServiceWorker {

// What the Hub names a registration, a service worker and a request it answers by.
using ServiceWorkerRegistrationId = u64;
using ServiceWorkerId = u64;
using ServiceWorkerRequestId = u64;

}
