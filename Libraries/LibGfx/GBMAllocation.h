/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Span.h>
#include <LibGfx/DrmRenderNode.h>
#include <LibGfx/LinuxDmaBufHandle.h>
#include <LibGfx/Size.h>

namespace Gfx {

struct GBMDevice;
ErrorOr<GBMDevice*> gbm_device_for_render_node(DrmRenderNode);

// Allocates a single-plane dma-buf through the system's GBM on the render node, in one of the layouts. Unlike Vulkan,
// GBM can tell the driver that a display may scan the memory out.
ErrorOr<LinuxDmaBufHandle> allocate_scanout_capable_linux_dmabuf(DrmRenderNode, IntSize, u32 drm_format, ReadonlySpan<u64> modifiers);

}
