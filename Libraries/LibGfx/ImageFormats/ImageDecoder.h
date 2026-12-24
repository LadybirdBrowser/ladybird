/*
 * Copyright (c) 2018-2021, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <AK/OwnPtr.h>
#include <AK/RefCounted.h>
#include <AK/RefPtr.h>
#include <AK/String.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/CMYKBitmap.h>
#include <LibGfx/ColorSpace.h>
#include <LibGfx/GainMap.h>
#include <LibGfx/Size.h>
#include <LibMediaCodecs/Color/CodingIndependentCodePoints.h>

namespace Gfx {

struct ImageFrameDescriptor {
    NonnullRefPtr<Bitmap> image;
    int duration { 0 };
};

class Metadata {
public:
    AK_ALLOC_WITH_KMALLOC;

    Metadata() = default;
    virtual ~Metadata() = default;
};

// The size of a frame decoded at 1/denominator of an image's size, rounded up as libjpeg rounds it.
inline IntSize reduced_size(IntSize size, u8 denominator)
{
    return { ceil_div(size.width(), static_cast<int>(denominator)), ceil_div(size.height(), static_cast<int>(denominator)) };
}

// The denominator of the reduction that decodes an image of the size to a frame of frame_size, if one does.
inline Optional<u8> reduction_denominator_giving(IntSize frame_size, IntSize size)
{
    for (u8 denominator : { 1, 2, 4, 8 }) {
        if (reduced_size(size, denominator) == frame_size)
            return denominator;
    }
    return {};
}

// Of the reductions an image can be decoded at, 1/8, 1/4 and 1/2, the denominator of the smallest whose frame still
// covers ideal_size, or 1 if none does.
inline u8 reduction_denominator_covering(IntSize size, Optional<IntSize> ideal_size)
{
    if (!ideal_size.has_value() || ideal_size->is_empty())
        return 1;
    for (int denominator : { 8, 4, 2 }) {
        auto reduced = reduced_size(size, denominator);
        if (reduced.width() >= ideal_size->width() && reduced.height() >= ideal_size->height())
            return static_cast<u8>(denominator);
    }
    return 1;
}

// The frame at the reduced size, each of whose pixels is the average of those it stands for, or the frame itself if its
// format has other than four bytes for each pixel. The frame is opaque or has premultiplied alpha.
ErrorOr<NonnullRefPtr<Bitmap>> reduced_bitmap(NonnullRefPtr<Bitmap>, u8 denominator);

enum class NaturalFrameFormat {
    RGB,
    Grayscale,
    CMYK,
};

class ImageDecoderPlugin {
public:
    AK_ALLOC_WITH_KMALLOC;

    virtual ~ImageDecoderPlugin() = default;

    // Each plugin should implement these static functions and register them in ImageDecoder.cpp
    // Implement sniff() if the file includes a magic number
    // static bool sniff(ReadonlyBytes);
    // Implement validate_before_create() otherwise
    // static ErrorOr<bool> validate_before_create(ReadonlyBytes);

    // This function should be used to both create the context and parse the image header.
    // static ErrorOr<NonnullOwnPtr<ImageDecoderPlugin>> create(ReadonlyBytes);

    // This should always be available as gathered in create()
    virtual IntSize size() = 0;

    // Override this if the format supports animated images
    virtual bool is_animated() { return false; }
    virtual size_t loop_count() { return 0; }
    virtual size_t frame_count() { return 1; }
    virtual size_t first_animated_frame_index() { return 0; }

    // Frames are decoded in the ImageDecoder and handed to the processes that show them, so a plugin decodes each frame
    // it returns straight into a shareable bitmap. The pixels then never sit in the decoder's own heap.
    // ideal_size is how large the frame is needed, in the coordinates of size(). An image that can be decoded at reduced
    // sizes is decoded at the smallest one that still covers it (see reduction_denominator_covering()); any other
    // image is decoded at its full size.
    virtual ErrorOr<ImageFrameDescriptor> frame(size_t index, Optional<IntSize> ideal_size = {}) = 0;

    // Whether frame() decodes this image at a reduced size when the ideal size given lets it.
    virtual bool can_decode_at_reduced_sizes() { return false; }

    // Whether the header alone tells that this is a still image, whose frame has the size that size() gives unless it is
    // decoded at a reduced size.
    virtual bool header_tells_still_image() { return false; }

    // Returns the duration of a frame in milliseconds without decoding pixel data.
    // Not all formats support this; the default returns 0.
    virtual int frame_duration(size_t index)
    {
        (void)index;
        return 0;
    }

    virtual ErrorOr<Optional<GainMap>> gain_map() { return OptionalNone {}; }

    virtual Optional<Metadata const&> metadata() { return OptionalNone {}; }

    virtual ErrorOr<Optional<Media::CodingIndependentCodePoints>> cicp() { return OptionalNone {}; }
    virtual float maximum_content_light_level() const { return 0; }
    virtual ErrorOr<Optional<ReadonlyBytes>> icc_data() { return OptionalNone {}; }

    virtual NaturalFrameFormat natural_frame_format() const { return NaturalFrameFormat::RGB; }
    virtual ErrorOr<NonnullRefPtr<CMYKBitmap>> cmyk_frame() { VERIFY_NOT_REACHED(); }

protected:
    ImageDecoderPlugin() = default;
};

class ImageDecoder : public RefCounted<ImageDecoder> {
public:
    static ErrorOr<RefPtr<ImageDecoder>> try_create_for_raw_bytes(ReadonlyBytes, Optional<ByteString> mime_type = {});
    ~ImageDecoder() = default;

    IntSize size() const { return m_plugin->size(); }
    int width() const { return size().width(); }
    int height() const { return size().height(); }
    bool is_animated() const { return m_plugin->is_animated(); }
    size_t loop_count() const { return m_plugin->loop_count(); }
    size_t frame_count() const { return m_plugin->frame_count(); }
    size_t first_animated_frame_index() const { return m_plugin->first_animated_frame_index(); }

    ErrorOr<ImageFrameDescriptor> frame(size_t index, Optional<IntSize> ideal_size = {}) const { return m_plugin->frame(index, ideal_size); }
    bool can_decode_at_reduced_sizes() const { return m_plugin->can_decode_at_reduced_sizes(); }
    bool header_tells_still_image() const { return m_plugin->header_tells_still_image(); }
    ErrorOr<Optional<GainMap>> gain_map() const { return m_plugin->gain_map(); }
    int frame_duration(size_t index) const { return m_plugin->frame_duration(index); }

    Optional<Metadata const&> metadata() const { return m_plugin->metadata(); }
    ErrorOr<ColorSpace> color_space();
    ErrorOr<Optional<ReadonlyBytes>> icc_data() const { return m_plugin->icc_data(); }

    NaturalFrameFormat natural_frame_format() { return m_plugin->natural_frame_format(); }

    // Call only if natural_frame_format() == NaturalFrameFormat::CMYK.
    ErrorOr<NonnullRefPtr<CMYKBitmap>> cmyk_frame() { return m_plugin->cmyk_frame(); }

private:
    explicit ImageDecoder(NonnullOwnPtr<ImageDecoderPlugin>);

    NonnullOwnPtr<ImageDecoderPlugin> mutable m_plugin;
};

}
