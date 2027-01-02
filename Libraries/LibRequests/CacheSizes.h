/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Time.h>
#include <AK/Types.h>

namespace Requests {

struct CacheSizes {
    u64 since_requested_time { 0 };
    u64 total { 0 };
};

// Total bytes of entries last accessed in the time bucket starting at last_access_time.
struct CacheAccessBucket {
    UnixDateTime last_access_time;
    u64 size { 0 };
};

}

#include <LibRequests/CacheSizesCodecs.h>
