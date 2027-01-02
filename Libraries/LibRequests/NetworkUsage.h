/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>

namespace Requests {

struct NetworkUsage {
    int client_id { 0 };
    u64 page_id { 0 };
    u64 download_bytes { 0 };
    u64 upload_bytes { 0 };
};

}

#include <LibRequests/NetworkUsageCodecs.h>
