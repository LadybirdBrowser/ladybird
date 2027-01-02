/*
 * Copyright (c) 2026, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>
#include <LibHTTP/Cache/Utilities.h>
#include <LibHTTP/Forward.h>

namespace HTTP {

struct DiskCacheSettings {
    u64 maximum_size { DEFAULT_MAXIMUM_DISK_CACHE_SIZE };
};

}

#include <LibHTTP/Cache/DiskCacheSettingsCodecs.h>
