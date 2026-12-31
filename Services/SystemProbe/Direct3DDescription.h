/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <LibGfx/GpuDeviceIdentity.h>
#include <LibPlatformFeatures/SystemFacts.h>

// Only builds that paint through Direct3D define this.
Optional<PlatformFeatures::Direct3DFacts> describe_gpu_through_direct3d(Optional<Gfx::GpuDeviceIdentity> const& preferred_device);
