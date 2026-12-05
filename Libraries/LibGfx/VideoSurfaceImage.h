/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Platform.h>

#ifdef AK_OS_MACOS

#    include <AK/Optional.h>
#    include <AK/Vector.h>
#    include <LibCore/IOSurface.h>
#    include <LibGfx/Color.h>
#    include <LibGfx/Forward.h>
#    include <LibMediaCodecs/Color/CodingIndependentCodePoints.h>
#    include <LibMediaCodecs/Subsampling.h>

namespace Gfx {

// The formats a platform decoder hands back hold luma alone in the first plane and the two chroma components
// interleaved in the second. An RGB picture is held in the same layout, with green as luma, then blue and red.
// A format with alpha holds it in a third plane the size of the first.
struct VideoSurfacePixelFormat {
    u32 pixel_format;
    u8 bit_depth;
    Media::Subsampling subsampling;
    Media::VideoFullRangeFlag range;
    bool has_alpha { false };

    size_t plane_count() const { return has_alpha ? 3 : 2; }
};

Optional<VideoSurfacePixelFormat> video_surface_pixel_format(u32 pixel_format);

// The formats that hold a picture of the given bit depth and subsampling, one per range. Empty if there are none.
Vector<VideoSurfacePixelFormat, 2> video_surface_pixel_formats_holding(u8 bit_depth, Media::Subsampling, bool has_alpha = false);

ErrorOr<void> validate_video_surface(Core::IOSurfaceHandle const&);

// Reads a decoder's surface back into RGBA pixels, for the paths that need them in memory rather than on the GPU.
// Without an alpha type, the surface is read as opaque.
ErrorOr<NonnullRefPtr<Bitmap>> bitmap_from_video_surface(Core::IOSurfaceHandle const&, Media::CodingIndependentCodePoints, Optional<AlphaType> = {});

// The bitmap must be opaque. Its pixels are left premultiplied.
ErrorOr<void> apply_luma_of_video_surface_as_alpha(Core::IOSurfaceHandle const&, Bitmap&, AlphaType);

}

#endif
