/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullRefPtr.h>
#include <AK/RefCounted.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibGfx/Size.h>

namespace ImageDecoders::FFI {

struct ImageDescription;
struct OpenImage;

}

namespace Gfx {

struct ImageFrameDescriptor {
    // Shares the pixels of the frame below.
    NonnullRefPtr<Bitmap const> image;
    // In milliseconds.
    int duration { 0 };
    // As a process receives it from the ImageDecoder, except that its alpha can be unpremultiplied.
    DecodedImageFrame decoded_frame;
};

// The frames of an image file, for tests and tools. Images from the web are only decoded in the ImageDecoder, by the same
// code in Libraries/LibImageDecoders/Rust.
class ImageDecoder : public RefCounted<ImageDecoder> {
public:
    static ErrorOr<NonnullRefPtr<ImageDecoder>> create(ReadonlyBytes);
    ~ImageDecoder();

    IntSize size() const { return m_size; }

    bool is_animated() const { return m_frame_count > 1; }
    size_t frame_count() const { return m_frame_count; }
    // How many times an animation plays, or 0 for one that repeats forever.
    size_t loop_count() const { return m_loop_count; }
    int frame_duration(size_t index) const;

    ErrorOr<ImageFrameDescriptor> frame(size_t index) const;

private:
    ImageDecoder(ImageDecoders::FFI::OpenImage&, ImageDecoders::FFI::ImageDescription const&);

    ImageDecoders::FFI::OpenImage& m_image;
    IntSize m_size;
    size_t m_frame_count { 1 };
    size_t m_loop_count { 0 };
};

}
