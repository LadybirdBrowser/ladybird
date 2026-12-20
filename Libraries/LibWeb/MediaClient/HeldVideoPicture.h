/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <LibMediaCodecs/VideoFrame.h>
#include <LibWeb/MediaClient/RustFFI.h>

namespace MediaClient {

struct HeldVideoPicture {
    AK_ALLOC_WITH_KMALLOC;

    static bool can_lend(Media::VideoFrame const&);
    RustFFI::FfiVideoPicture to_ffi() const;
    static void release(void*);

    Media::VideoFrame picture;
    Function<void()> on_released;
};

}
