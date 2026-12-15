/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <Compositor/OpenGLContext.h>
#include <LibTest/TestCase.h>

TEST_CASE(webgl_render_node_selection)
{
    using Compositor::webgl_display_policy;
    using Compositor::WebGLDisplayPolicy;

    Gfx::DrmRenderNode const intended { 226, 128 };
    Gfx::DrmRenderNode const other { 226, 129 };
    EXPECT(webgl_display_policy(intended, intended) == WebGLDisplayPolicy::AllowDmaBuf);
    EXPECT(webgl_display_policy(intended, {}) == WebGLDisplayPolicy::UseCPUSurfaces);
    EXPECT(webgl_display_policy(intended, other) == WebGLDisplayPolicy::Reject);
    EXPECT(webgl_display_policy({}, other) == WebGLDisplayPolicy::AllowDmaBuf);
    EXPECT(webgl_display_policy({}, {}) == WebGLDisplayPolicy::AllowDmaBuf);
}
