/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/ColorSpace.h>
#include <LibGfx/GainMap.h>
#include <LibGfx/ImageReduction.h>
#include <LibGfx/Size.h>

namespace ImageDecoders::FFI {

struct ImageDescription;
struct OpenImage;

}

namespace Gfx {

// The frame at the reduced size, each of whose pixels is the average of those it stands for, or the frame itself if its
// format has other than four bytes for each pixel. The frame is opaque or has premultiplied alpha.
ErrorOr<NonnullRefPtr<Bitmap>> reduced_bitmap(NonnullRefPtr<Bitmap>, u8 denominator);

struct ImageFrameDescriptor {
    NonnullRefPtr<Bitmap> image;
    // In milliseconds.
    int duration { 0 };
};

// The frames of an image file, which Libraries/LibImageDecoders/Rust decodes.
class ImageDecoder : public RefCounted<ImageDecoder> {
public:
    static ErrorOr<NonnullRefPtr<ImageDecoder>> create(ReadonlyBytes);
    ~ImageDecoder();

    // The size of the frames, unless they are decoded at a reduced size.
    IntSize size() const { return m_size; }

    bool is_animated() const { return m_frame_count > 1; }
    size_t frame_count() const { return m_frame_count; }
    // How many times an animation plays, or 0 for one that repeats forever.
    size_t loop_count() const { return m_loop_count; }
    int frame_duration(size_t index) const;

    // Whether frame() decodes this image at a reduced size when the ideal size lets it.
    bool can_decode_at_reduced_sizes() const { return m_can_decode_at_reduced_sizes; }
    // Whether the header alone tells that this is a still image, whose frame has the size that size() gives unless it is
    // decoded at a reduced size.
    bool header_tells_still_image() const { return m_header_tells_still_image; }

    ColorSpace const& color_space() const { return m_color_space; }

    // The frame is decoded into a shareable bitmap. The ideal size is how large it is needed, in the coordinates of size().
    // An image that can be decoded at reduced sizes is decoded at the smallest one that still covers it, see
    // reduction_denominator_covering().
    ErrorOr<ImageFrameDescriptor> frame(size_t index, Optional<IntSize> ideal_size = {}) const;

    // The gain map for the frame that frame() gives for the ideal size.
    Optional<GainMap> gain_map(Optional<IntSize> ideal_size = {}) const;

private:
    ImageDecoder(ImageDecoders::FFI::OpenImage&, ImageDecoders::FFI::ImageDescription const&);

    ImageDecoders::FFI::OpenImage& m_image;
    IntSize m_size;
    size_t m_frame_count { 1 };
    size_t m_loop_count { 0 };
    bool m_can_decode_at_reduced_sizes { false };
    bool m_header_tells_still_image { false };
    ColorSpace m_color_space;
};

}
