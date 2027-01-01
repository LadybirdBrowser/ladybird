/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NumericLimits.h>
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

TEST_CASE(webgl_context_with_a_drawing_buffer_too_large_for_gl_is_lost)
{
    auto context = Compositor::OpenGLContext::create(nullptr, Compositor::OpenGLContext::WebGLVersion::WebGL1, { .depth = false, .stencil = false, .antialias = false, .premultiplied_alpha = true });
    if (!context) {
        warnln("Skipping test: no OpenGL context is available");
        return;
    }

    context->set_size({ NumericLimits<u16>::max(), 1 });
    context->make_current();
    EXPECT(context->loss().is_lost);
    EXPECT(!context->loss().is_gpu_reset);

    context->present_drawing_buffer(false);
    EXPECT(!context->presented_surface());
}
