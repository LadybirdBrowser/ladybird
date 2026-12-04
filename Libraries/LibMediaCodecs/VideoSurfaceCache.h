/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/NonnullRefPtr.h>
#include <LibMediaCodecs/DecoderError.h>
#include <LibMediaCodecs/VideoSurface.h>

namespace Media {

// Keeps the surface exported for each buffer of a pool that a decoder recycles, so that each buffer is exported once and
// its surface is handed out again whenever a frame is decoded into it. A key names a buffer, so the cache is cleared
// before any buffer it names can be freed and another take its key.
class VideoSurfaceCache {
public:
    DecoderErrorOr<NonnullRefPtr<VideoSurface>> surface_for(u64 key, Function<DecoderErrorOr<NonnullRefPtr<VideoSurface>>()> const& export_surface)
    {
        if (auto surface = m_surfaces.get(key); surface.has_value())
            return NonnullRefPtr { *surface.value() };
        auto surface = TRY(export_surface());
        m_surfaces.set(key, surface);
        return surface;
    }

    void clear() { m_surfaces.clear(); }

private:
    HashMap<u64, NonnullRefPtr<VideoSurface>> m_surfaces;
};

}
