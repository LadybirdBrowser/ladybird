/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/DistinctNumeric.h>
#include <AK/Types.h>

namespace Web::Fetch::Engine {

// Never reused within a process.
AK_TYPEDEF_DISTINCT_ORDERED_ID(u64, FetchId);
AK_TYPEDEF_DISTINCT_ORDERED_ID(u64, DeliveryId);
AK_TYPEDEF_DISTINCT_ORDERED_ID(u64, ContinuationId);
AK_TYPEDEF_DISTINCT_ORDERED_ID(u64, CorsPreflightId);
AK_TYPEDEF_DISTINCT_ORDERED_ID(u64, TransmissionId);
AK_TYPEDEF_DISTINCT_ORDERED_ID(u64, TransmissionGeneration);

// Identifies one wait for a body's bytes, and travels with the wake that ends it.
AK_TYPEDEF_DISTINCT_ORDERED_ID(u64, WakeTicket);

// Identifies a network transport handle, and is never reused within a process.
AK_TYPEDEF_DISTINCT_ORDERED_ID(u64, TransportId);

// The RequestServer request id is local to the client that issued it.
AK_TYPEDEF_DISTINCT_ORDERED_ID(u64, RequestId);

}
