/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Math.h>
#include <LibGfx/ImageFormats/ImageDecoder.h>
#include <LibIPC/RawAttachment.h>
#include <LibImageDecoders/RustFFI.h>

namespace Gfx {

ErrorOr<NonnullRefPtr<ImageDecoder>> ImageDecoder::create(ReadonlyBytes data)
{
    ImageDecoders::FFI::ImageDescription description {};
    auto* image = ImageDecoders::FFI::image_rust_open(data, &description);
    if (!image)
        return Error::from_string_literal("Could not open an image");
    return adopt_ref(*new ImageDecoder(*image, description));
}

ImageDecoder::ImageDecoder(ImageDecoders::FFI::OpenImage& image, ImageDecoders::FFI::ImageDescription const& description)
    : m_image(image)
    , m_size(description.size)
    , m_frame_count(description.frame_count)
    , m_loop_count(description.loop_count)
{
}

ImageDecoder::~ImageDecoder()
{
    ImageDecoders::FFI::image_rust_close(&m_image);
}

int ImageDecoder::frame_duration(size_t index) const
{
    return AK::clamp_to<int>(ImageDecoders::FFI::image_rust_frame_duration(&m_image, index));
}

ErrorOr<ImageFrameDescriptor> ImageDecoder::frame(size_t index) const
{
    ErrorOr<DecodedImageFrame> frame = Error::from_string_literal("Could not decode a frame of an image");
    ImageDecoders::FFI::image_rust_frame(&m_image, index, &frame, [](void* frame, ReadonlyBytes bytes, ReadonlySpan<IPC::RawAttachment> raw_attachments) {
        *static_cast<ErrorOr<DecodedImageFrame>*>(frame) = DecodedImageFrame::receive_from_rust(bytes, raw_attachments);
    });
    auto decoded_frame = TRY(move(frame));
    auto image = decoded_frame.bitmap_sharing_pixels();
    return ImageFrameDescriptor { move(image), frame_duration(index), move(decoded_frame) };
}

}
