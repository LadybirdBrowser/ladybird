/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>

namespace Web::StorageAPI {

// The most that the caches and service worker scripts of a partition may take: of a storage key under one top-level
// site, with or without a cross-site ancestor. navigator.storage.estimate() reports it as the quota beyond the usage.
constexpr u64 QUOTA_OF_PARTITION = 1 * GiB;

}
