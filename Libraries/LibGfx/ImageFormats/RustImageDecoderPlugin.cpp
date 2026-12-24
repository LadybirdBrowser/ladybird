/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Math.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/ImageFormats/RustImageDecoderPlugin.h>

namespace ImageDecoders::FFI {

static Gfx::BitmapFormat to_gfx(BitmapFormat format)
{
    switch (format) {
    case BitmapFormat::BGRx8888:
        return Gfx::BitmapFormat::BGRx8888;
    case BitmapFormat::BGRA8888:
        return Gfx::BitmapFormat::BGRA8888;
    case BitmapFormat::RGBx8888:
        return Gfx::BitmapFormat::RGBx8888;
    case BitmapFormat::RGBA8888:
        return Gfx::BitmapFormat::RGBA8888;
    }
    VERIFY_NOT_REACHED();
}

static Gfx::AlphaType to_gfx(AlphaType alpha_type)
{
    switch (alpha_type) {
    case AlphaType::Premultiplied:
        return Gfx::AlphaType::Premultiplied;
    case AlphaType::Unpremultiplied:
        return Gfx::AlphaType::Unpremultiplied;
    }
    VERIFY_NOT_REACHED();
}

extern "C" void* ladybird_image_bitmap_create(BitmapFormat format, AlphaType alpha_type, i32 width, i32 height, u8** pixels, size_t* pitch)
{
    auto bitmap = Gfx::Bitmap::create_shareable_with_gpu_access(to_gfx(format), to_gfx(alpha_type), { width, height });
    if (bitmap.is_error())
        return nullptr;
    *pixels = bitmap.value()->scanline_u8(0);
    *pitch = bitmap.value()->pitch();
    return &bitmap.release_value().leak_ref();
}

extern "C" void ladybird_image_bitmap_ref(void* bitmap)
{
    static_cast<Gfx::Bitmap*>(bitmap)->ref();
}

extern "C" void ladybird_image_bitmap_unref(void* bitmap)
{
    static_cast<Gfx::Bitmap*>(bitmap)->unref();
}

}

namespace Gfx {

ErrorOr<OwnPtr<ImageDecoderPlugin>> RustImageDecoderPlugin::try_create(ReadonlyBytes data)
{
    bool is_known_format = false;
    ImageDecoders::FFI::ImageDescription description {};
    auto* image = ImageDecoders::FFI::image_rust_open(data, &is_known_format, &description);
    if (image)
        return adopt_own(*new RustImageDecoderPlugin(*image, description));
    if (is_known_format)
        return Error::from_string_literal("Failed to read the header of an image");
    return OwnPtr<ImageDecoderPlugin> {};
}

RustImageDecoderPlugin::~RustImageDecoderPlugin()
{
    ImageDecoders::FFI::image_rust_close(&m_image);
}

int RustImageDecoderPlugin::frame_duration(size_t index)
{
    return AK::clamp_to<int>(ImageDecoders::FFI::image_rust_frame_duration(&m_image, index));
}

ErrorOr<ImageFrameDescriptor> RustImageDecoderPlugin::frame(size_t index, Optional<IntSize> ideal_size)
{
    m_ideal_size = ideal_size.map([](auto size) { return ImageDecoders::FFI::IntSize { size.width(), size.height() }; });
    auto* bitmap = static_cast<Bitmap*>(ImageDecoders::FFI::image_rust_frame(&m_image, index, m_ideal_size.has_value() ? &*m_ideal_size : nullptr));
    if (!bitmap)
        return Error::from_string_literal("Failed to decode a frame of an image");
    return ImageFrameDescriptor { adopt_ref(*bitmap), frame_duration(index) };
}

ErrorOr<Optional<GainMap>> RustImageDecoderPlugin::gain_map()
{
    ImageDecoders::FFI::GainMapMetadata metadata {};
    auto* bitmap = static_cast<Bitmap*>(ImageDecoders::FFI::image_rust_gain_map(&m_image, m_ideal_size.has_value() ? &*m_ideal_size : nullptr, &metadata));
    if (!bitmap)
        return OptionalNone {};
    return GainMap { adopt_ref(*bitmap), bit_cast<GainMapMetadata>(metadata) };
}

ErrorOr<Optional<Media::CodingIndependentCodePoints>> RustImageDecoderPlugin::cicp()
{
    if (!m_description.has_cicp)
        return OptionalNone {};
    return Media::CodingIndependentCodePoints {
        Media::color_primaries_from_code_point(m_description.color_primaries),
        Media::transfer_characteristics_from_code_point(m_description.transfer_characteristics),
        Media::MatrixCoefficients::Identity,
        Media::VideoFullRangeFlag::Full,
    };
}

ErrorOr<Optional<ReadonlyBytes>> RustImageDecoderPlugin::icc_data()
{
    if (m_description.icc_profile.is_empty())
        return OptionalNone {};
    return m_description.icc_profile;
}

}
