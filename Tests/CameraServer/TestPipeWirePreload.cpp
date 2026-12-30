/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <CameraServer/CameraBackend.h>
#include <LibCore/EventLoop.h>
#include <LibTest/TestCase.h>
#include <errno.h>
#include <pipewire/context.h>

static unsigned s_contexts;

extern "C" decltype(pw_context_new) __wrap_pw_context_new;

extern "C" pw_context* __wrap_pw_context_new(pw_loop*, pw_properties* properties, size_t)
{
    ++s_contexts;
    EXPECT(properties);
    if (properties) {
        EXPECT_EQ(ByteString(pw_properties_get(properties, "module.rt")), "false");
        EXPECT_EQ(ByteString(pw_properties_get(properties, "mem.allow-mlock")), "false");
        pw_properties_free(properties);
    }
    errno = ENOENT;
    return nullptr;
}

TEST_CASE(preloading_asks_for_no_real_time_thread)
{
    Core::EventLoop loop;
    s_contexts = 0;
    auto backend = CameraServer::create_platform_camera_backend();
    EXPECT_EQ(s_contexts, 1u);
}
