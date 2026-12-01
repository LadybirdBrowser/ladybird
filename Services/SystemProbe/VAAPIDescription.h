/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <LibGfx/DrmRenderNode.h>
#include <LibPlatformFeatures/SystemFacts.h>

// Only builds that decode video through VA-API define this.
Optional<PlatformFeatures::VAAPIFacts> describe_vaapi(Gfx::DrmRenderNode);
