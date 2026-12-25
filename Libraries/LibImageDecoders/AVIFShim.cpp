/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Assertions.h>
#include <AK/Types.h>
#include <LibImageDecoders/RustFFI.h>
#include <avif/avif.h>

// The functions that Libraries/LibImageDecoders/Rust/src/avif.rs decodes AVIFs with.

namespace ImageDecoders::FFI {

extern "C" void* ladybird_avif_open(ReadonlyBytes data, AvifDescription* description)
{
    auto* decoder = avifDecoderCreate();
    if (!decoder)
        return nullptr;

    // This makes the decoder not error if an item in the file is missing the mandatory pixi property.
    // Reason for this is that older versions of ImageMagick do not set this property, which leads to
    // broken web content if the error is not ignored.
    decoder->strictFlags &= ~AVIF_STRICT_PIXI_REQUIRED;

    // We use no Exif or XMP metadata, since the orientation comes from the 'irot' and 'imir' properties. Ignoring
    // it also keeps a malformed Exif item, such as one without a TIFF header, from failing the whole image.
    decoder->ignoreExif = AVIF_TRUE;
    decoder->ignoreXMP = AVIF_TRUE;

    if (avifDecoderSetIOMemory(decoder, data.data(), data.size()) != AVIF_RESULT_OK || avifDecoderParse(decoder) != AVIF_RESULT_OK) {
        avifDecoderDestroy(decoder);
        return nullptr;
    }

    auto const& image = *decoder->image;
    auto mirroring = AvifMirroring::None;
    // NB: An axis of 0 exchanges the top and bottom, and an axis of 1 the left and right.
    if (image.transformFlags & AVIF_TRANSFORM_IMIR)
        mirroring = image.imir.axis == 0 ? AvifMirroring::TopAndBottom : AvifMirroring::LeftAndRight;
    // NB: libavif counts the repeats after the first play, and has negative values for an infinite and an unspecified
    //     number of them.
    auto const loop_count = decoder->imageCount > 1 && decoder->repetitionCount >= 0 ? static_cast<u32>(decoder->repetitionCount) + 1 : 0;
    *description = {
        .stored_size = { static_cast<int>(image.width), static_cast<int>(image.height) },
        .has_alpha = decoder->alphaPresent == AVIF_TRUE,
        .frame_count = static_cast<size_t>(decoder->imageCount),
        .loop_count = loop_count,
        .rotation = image.transformFlags & AVIF_TRANSFORM_IROT ? image.irot.angle : static_cast<u8>(0),
        .mirroring = mirroring,
        .color_primaries = static_cast<u8>(image.colorPrimaries),
        .transfer_characteristics = static_cast<u8>(image.transferCharacteristics),
        .icc_profile = { image.icc.data, image.icc.size },
    };
    return decoder;
}

extern "C" void ladybird_avif_close(void* decoder)
{
    avifDecoderDestroy(static_cast<avifDecoder*>(decoder));
}

extern "C" double ladybird_avif_frame_duration(void* decoder, size_t index)
{
    avifImageTiming timing;
    if (avifDecoderNthImageTiming(static_cast<avifDecoder*>(decoder), index, &timing) != AVIF_RESULT_OK)
        return 0;
    return timing.duration;
}

extern "C" bool ladybird_avif_decode_frame(void* opaque_decoder, size_t index, Gfx::IntSize size, Bytes pixels, size_t pitch)
{
    auto* decoder = static_cast<avifDecoder*>(opaque_decoder);
    // NB: libavif decodes the next frame directly when frames are requested in order, does no decoding when the
    //     current frame is requested again, and otherwise decodes forward from the nearest keyframe.
    if (avifDecoderNthImage(decoder, index) != AVIF_RESULT_OK)
        return false;
    if (decoder->image->width != static_cast<u32>(size.width()) || decoder->image->height != static_cast<u32>(size.height()))
        return false;
    VERIFY(pixels.size() >= pitch * static_cast<size_t>(size.height()));

    avifRGBImage rgb;
    avifRGBImageSetDefaults(&rgb, decoder->image);
    rgb.pixels = pixels.data();
    rgb.rowBytes = pitch;
    rgb.format = AVIF_RGB_FORMAT_BGRA;
    rgb.depth = 8;
    return avifImageYUVToRGB(decoder->image, &rgb) == AVIF_RESULT_OK;
}

}
