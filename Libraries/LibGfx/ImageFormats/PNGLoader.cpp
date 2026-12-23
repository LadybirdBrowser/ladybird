/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NumericLimits.h>
#include <AK/Vector.h>
#include <LibGfx/ImageFormats/ExifOrientedBitmap.h>
#include <LibGfx/ImageFormats/ExifReader.h>
#include <LibGfx/ImageFormats/PNGLoader.h>
#include <LibGfx/ImageFormats/TIFFMetadata.h>
#include <LibImageDecoders/RustFFI.h>

namespace Gfx {

struct PNGLoadingContext {
    AK_ALLOC_WITH_KMALLOC;

    ReadonlyBytes data;
    // What the header says, before the EXIF orientation turns the image.
    IntSize stored_size;
    IntSize size;
    bool has_animation { false };
    u32 loop_count { 0 };
    Vector<ImageFrameDescriptor> frame_descriptors;
    Optional<Media::CodingIndependentCodePoints> cicp;
    Optional<ByteBuffer> icc_profile;
    OwnPtr<ExifMetadata> exif_metadata;

    RefPtr<Bitmap> pending_bitmap;
    int pending_frame_duration { 0 };

    PNGLoadingContext(ReadonlyBytes data)
        : data(data)
    {
    }

    ErrorOr<void> read_image_info(ImageDecoders::FFI::PNGImageInfo const&);
    ErrorOr<void> ensure_frames();
    ErrorOr<void> apply_exif_orientation();

    static bool image_info(void* context, ImageDecoders::FFI::PNGImageInfo const* info)
    {
        return !static_cast<PNGLoadingContext*>(context)->read_image_info(*info).is_error();
    }

    static bool get_frame_buffer(void* context, u32 duration_ms, u8** buffer, size_t* stride)
    {
        auto& self = *static_cast<PNGLoadingContext*>(context);
        if (self.pending_bitmap)
            return false;

        auto bitmap_or_error = Bitmap::create_shareable_with_gpu_access(BitmapFormat::BGRA8888, AlphaType::Unpremultiplied, self.stored_size);
        if (bitmap_or_error.is_error())
            return false;

        self.pending_bitmap = bitmap_or_error.release_value();
        self.pending_frame_duration = AK::clamp_to<int>(duration_ms);
        *buffer = self.pending_bitmap->scanline_u8(0);
        *stride = self.pending_bitmap->pitch();
        return true;
    }

    static bool frame_decoded(void* context)
    {
        auto& self = *static_cast<PNGLoadingContext*>(context);
        if (!self.pending_bitmap)
            return false;
        return !self.frame_descriptors.try_empend(self.pending_bitmap.release_nonnull(), self.pending_frame_duration).is_error();
    }
};

ErrorOr<void> PNGLoadingContext::read_image_info(ImageDecoders::FFI::PNGImageInfo const& info)
{
    if (info.width > static_cast<u32>(NumericLimits<int>::max()) || info.height > static_cast<u32>(NumericLimits<int>::max()))
        return Error::from_string_literal("PNGImageDecoderPlugin: Image dimensions are too large");
    stored_size = { static_cast<int>(info.width), static_cast<int>(info.height) };
    size = stored_size;
    if (Bitmap::size_would_overflow(BitmapFormat::BGRA8888, size))
        return Error::from_string_literal("PNGImageDecoderPlugin: Image dimensions are too large");

    has_animation = info.has_animation;
    loop_count = info.loop_count;

    if (info.has_cicp) {
        cicp = Media::CodingIndependentCodePoints {
            Media::color_primaries_from_code_point(info.cicp_color_primaries),
            Media::transfer_characteristics_from_code_point(info.cicp_transfer_function),
            Media::matrix_coefficients_from_code_point(info.cicp_matrix_coefficients),
            Media::video_full_range_flag_from_code_point(info.cicp_video_full_range_flag),
        };
    } else if (info.icc_profile) {
        icc_profile = TRY(ByteBuffer::copy(info.icc_profile, info.icc_profile_len));
    }

    if (info.exif) {
        exif_metadata = TRY(TIFF::read_exif_metadata({ info.exif, info.exif_len }));
        size = ExifOrientedBitmap::oriented_size(stored_size, exif_metadata->orientation().value_or(TIFF::Orientation::Default));
    }

    return {};
}

ErrorOr<NonnullOwnPtr<ImageDecoderPlugin>> PNGImageDecoderPlugin::create(ReadonlyBytes bytes)
{
    auto decoder = adopt_own(*new PNGImageDecoderPlugin(bytes));
    auto& context = *decoder->m_context;

    if (!ImageDecoders::FFI::png_rust_read_info(bytes.data(), bytes.size(), &context, PNGLoadingContext::image_info))
        return Error::from_string_literal("PNGImageDecoderPlugin: Unable to read the image header");

    // NB: Only decoding an animation tells how many of its frames can be shown.
    if (context.has_animation)
        TRY(context.ensure_frames());
    return decoder;
}

ErrorOr<void> PNGLoadingContext::ensure_frames()
{
    if (!frame_descriptors.is_empty())
        return {};

    bool decoded = ImageDecoders::FFI::png_rust_decode(data.data(), data.size(), this, get_frame_buffer, frame_decoded);
    pending_bitmap = nullptr;

    if (!decoded) {
        // NOTE: The header was read, so we know the size. We create a single-frame bitmap with that size and return it.
        //       This is weird, but kinda matches the behavior of other browsers.
        frame_descriptors.clear();
        auto bitmap = TRY(Bitmap::create_shareable_with_gpu_access(BitmapFormat::BGRA8888, AlphaType::Premultiplied, size));
        frame_descriptors.append({ move(bitmap), 0 });
        return {};
    }

    if (exif_metadata)
        TRY(apply_exif_orientation());
    return {};
}

PNGImageDecoderPlugin::PNGImageDecoderPlugin(ReadonlyBytes data)
    : m_context(adopt_own(*new PNGLoadingContext(data)))
{
}

size_t PNGImageDecoderPlugin::first_animated_frame_index()
{
    return 0;
}

IntSize PNGImageDecoderPlugin::size()
{
    return m_context->size;
}

bool PNGImageDecoderPlugin::is_animated()
{
    return m_context->frame_descriptors.size() > 1;
}

size_t PNGImageDecoderPlugin::loop_count()
{
    return m_context->loop_count;
}

size_t PNGImageDecoderPlugin::frame_count()
{
    if (!m_context->has_animation)
        return 1;
    return m_context->frame_descriptors.size();
}

int PNGImageDecoderPlugin::frame_duration(size_t index)
{
    if (index >= m_context->frame_descriptors.size())
        return 0;
    return m_context->frame_descriptors[index].duration;
}

bool PNGImageDecoderPlugin::header_tells_still_image()
{
    return !m_context->has_animation;
}

ErrorOr<ImageFrameDescriptor> PNGImageDecoderPlugin::frame(size_t index, Optional<IntSize>)
{
    if (index >= frame_count())
        return Error::from_errno(EINVAL);

    TRY(m_context->ensure_frames());
    return m_context->frame_descriptors[index];
}

ErrorOr<Optional<Media::CodingIndependentCodePoints>> PNGImageDecoderPlugin::cicp()
{
    return m_context->cicp;
}

ErrorOr<Optional<ReadonlyBytes>> PNGImageDecoderPlugin::icc_data()
{
    if (m_context->icc_profile.has_value())
        return Optional<ReadonlyBytes>(*m_context->icc_profile);
    return OptionalNone {};
}

ErrorOr<void> PNGLoadingContext::apply_exif_orientation()
{
    auto orientation = exif_metadata->orientation().value_or(TIFF::Orientation::Default);
    if (orientation == TIFF::Orientation::Default)
        return {};

    for (auto& img_frame_descriptor : frame_descriptors) {
        auto& img = img_frame_descriptor.image;
        auto oriented_bmp = TRY(ExifOrientedBitmap::create(orientation, img->size(), img->format(), img->alpha_type()));

        for (int y = 0; y < img->size().height(); ++y) {
            for (int x = 0; x < img->size().width(); ++x) {
                auto pixel = img->get_pixel(x, y);
                oriented_bmp.set_pixel(x, y, pixel.value());
            }
        }

        img_frame_descriptor.image = oriented_bmp.bitmap();
    }

    return {};
}

PNGImageDecoderPlugin::~PNGImageDecoderPlugin() = default;

bool PNGImageDecoderPlugin::sniff(ReadonlyBytes data)
{
    return ImageDecoders::FFI::png_rust_sniff(data.data(), data.size());
}

Optional<Metadata const&> PNGImageDecoderPlugin::metadata()
{
    if (m_context->exif_metadata)
        return *m_context->exif_metadata;
    return OptionalNone {};
}

}
