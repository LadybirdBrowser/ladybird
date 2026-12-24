/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Math.h>
#include <LibGfx/ImageFormats/ImageDecoder.h>
#include <LibImageDecoders/RustFFI.h>

namespace Gfx {

static ColorSpace color_space_of(ImageDecoders::FFI::ImageDescription const& description)
{
    if (description.has_cicp) {
        // NB: The decoders only name color spaces that this takes.
        return MUST(ColorSpace::from_cicp({ Media::color_primaries_from_code_point(description.color_primaries), Media::transfer_characteristics_from_code_point(description.transfer_characteristics), Media::MatrixCoefficients::Identity, Media::VideoFullRangeFlag::Full }, description.maximum_content_light_level));
    }
    return MUST(ColorSpace::from_icc_bytes(description.icc_profile));
}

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
    , m_size(description.size.width, description.size.height)
    , m_frame_count(description.frame_count)
    , m_loop_count(description.loop_count)
    , m_color_space(color_space_of(description))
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
    auto* bitmap = static_cast<Bitmap*>(ImageDecoders::FFI::image_rust_frame(&m_image, index));
    if (!bitmap)
        return Error::from_string_literal("Could not decode a frame of an image");
    return ImageFrameDescriptor { adopt_ref(*bitmap), frame_duration(index) };
}

Optional<GainMap> ImageDecoder::gain_map() const
{
    ImageDecoders::FFI::GainMapMetadata metadata {};
    auto* bitmap = static_cast<Bitmap*>(ImageDecoders::FFI::image_rust_gain_map(&m_image, &metadata));
    if (!bitmap)
        return {};
    return GainMap { adopt_ref(*bitmap), bit_cast<GainMapMetadata>(metadata) };
}

}
