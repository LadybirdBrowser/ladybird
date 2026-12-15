/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/DrmRenderNode.h>
#include <LibTest/TestCase.h>

TEST_CASE(egl_device_paths_are_compared_by_device_number)
{
    auto node = Gfx::DrmRenderNode::from_device_path("/dev/null");
    VERIFY(node.has_value());
    EXPECT(Gfx::DrmRenderNode::from_device_path("/dev/../dev/null") == node);
    EXPECT(Gfx::DrmRenderNode::from_device_path("/dev/zero") != node);
    EXPECT(!Gfx::DrmRenderNode::from_device_path("/dev").has_value());
    EXPECT(!Gfx::DrmRenderNode::from_device_path("").has_value());
    EXPECT(!Gfx::DrmRenderNode::from_device_path(nullptr).has_value());
}
