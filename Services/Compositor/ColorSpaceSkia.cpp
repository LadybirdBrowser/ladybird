/*
 * Copyright (c) 2024, Lucas Chollet <lucas.chollet@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Mutex.h>
#include <AK/NeverDestroyed.h>
#include <AK/Vector.h>
#include <Compositor/SkiaUtils.h>
#include <LibGfx/ColorSpace.h>

#include <core/SkCanvas.h>
#include <core/SkColorFilter.h>
#include <core/SkColorSpace.h>
#include <core/SkData.h>
#include <core/SkSurface.h>
#include <gpu/ganesh/GrDirectContext.h>
#include <gpu/ganesh/SkSurfaceGanesh.h>
#include <private/SkHdrMetadata.h>

namespace Gfx {

static skcms_Matrix3x3 to_xyz_d50_for_color_primaries(Media::ColorPrimaries color_primaries)
{
    auto primaries = [&] {
        switch (color_primaries) {
        case Media::ColorPrimaries::BT709:
        case Media::ColorPrimaries::Unspecified:
            return SkNamedPrimaries::kRec709;
        case Media::ColorPrimaries::BT470M:
            return SkNamedPrimaries::kRec470SystemM;
        case Media::ColorPrimaries::BT470BG:
            return SkNamedPrimaries::kRec470SystemBG;
        case Media::ColorPrimaries::BT601:
            return SkNamedPrimaries::kRec601;
        case Media::ColorPrimaries::SMPTE240:
            return SkNamedPrimaries::kSMPTE_ST_240;
        case Media::ColorPrimaries::GenericFilm:
            return SkNamedPrimaries::kGenericFilm;
        case Media::ColorPrimaries::BT2020:
            return SkNamedPrimaries::kRec2020;
        case Media::ColorPrimaries::SMPTE431:
            return SkNamedPrimaries::kSMPTE_RP_431_2;
        case Media::ColorPrimaries::SMPTE432:
            return SkNamedPrimaries::kSMPTE_EG_432_1;
        case Media::ColorPrimaries::EBU3213:
            return SkNamedPrimaries::kITU_T_H273_Value22;
        case Media::ColorPrimaries::XYZ:
        case Media::ColorPrimaries::Reserved:
            break;
        }
        VERIFY_NOT_REACHED();
    };

    if (color_primaries == Media::ColorPrimaries::XYZ)
        return SkNamedGamut::kXYZ;
    skcms_Matrix3x3 result;
    VERIFY(primaries().toXYZD50(&result));
    return result;
}

static skcms_TransferFunction transfer_function_for_transfer_characteristics(Media::TransferCharacteristics transfer_characteristics)
{
    switch (transfer_characteristics) {
    case Media::TransferCharacteristics::BT709:
    case Media::TransferCharacteristics::Unspecified:
    case Media::TransferCharacteristics::BT601:
    case Media::TransferCharacteristics::BT2020BitDepth10:
    case Media::TransferCharacteristics::BT2020BitDepth12:
        // This is not technically correct, but other browsers treat these as sRGB as an optimization. The actual
        // transfer characteristics would give output that is not the same as theirs.
        return SkNamedTransferFn::kSRGB;
    case Media::TransferCharacteristics::BT470M:
        return SkNamedTransferFn::kRec470SystemM;
    case Media::TransferCharacteristics::BT470BG:
        return SkNamedTransferFn::kRec470SystemBG;
    case Media::TransferCharacteristics::SMPTE240:
        return SkNamedTransferFn::kSMPTE_ST_240;
    case Media::TransferCharacteristics::Linear:
        return SkNamedTransferFn::kLinear;
    case Media::TransferCharacteristics::IEC61966:
        return SkNamedTransferFn::kIEC61966_2_4;
    case Media::TransferCharacteristics::SRGB:
        return SkNamedTransferFn::kSRGB;
    case Media::TransferCharacteristics::SMPTE2084:
        return SkNamedTransferFn::kPQ;
    case Media::TransferCharacteristics::SMPTE428:
        return SkNamedTransferFn::kSMPTE_ST_428_1;
    case Media::TransferCharacteristics::HLG:
        return SkNamedTransferFn::kHLG;
    case Media::TransferCharacteristics::Log100:
    case Media::TransferCharacteristics::Log100Sqrt10:
    case Media::TransferCharacteristics::BT1361:
    case Media::TransferCharacteristics::Reserved:
        // ColorSpace::from_cicp() and IPC decoding reject these.
        break;
    }
    VERIFY_NOT_REACHED();
}

static sk_sp<SkColorSpace> create_skia_color_space(ColorSpace::Data const& data)
{
    return data.visit(
        [](Empty) -> sk_sp<SkColorSpace> {
            return nullptr;
        },
        [](ColorSpace::CICP const& cicp) -> sk_sp<SkColorSpace> {
            return SkColorSpace::MakeRGB(transfer_function_for_transfer_characteristics(cicp.transfer_characteristics), to_xyz_d50_for_color_primaries(cicp.color_primaries));
        },
        [](NonnullRefPtr<ColorSpace::ICCProfile const> const& icc_profile) -> sk_sp<SkColorSpace> {
            auto icc_bytes = icc_profile->bytes();
            skcms_ICCProfile parsed_icc_profile {};
            if (!skcms_Parse(icc_bytes.data(), icc_bytes.size(), &parsed_icc_profile)) {
                dbgln("Failed to parse an ICC profile, drawing as sRGB");
                return nullptr;
            }

            auto color_space = SkColorSpace::Make(parsed_icc_profile);
            if (!color_space && parsed_icc_profile.has_trc && parsed_icc_profile.has_toXYZD50) {
                skcms_TransferFunction transfer_function;
                float max_error;
                if (skcms_ApproximateCurve(&parsed_icc_profile.trc[0], &transfer_function, &max_error))
                    color_space = SkColorSpace::MakeRGB(transfer_function, parsed_icc_profile.toXYZD50);
            }
            return color_space;
        });
}

static bool have_same_data(ColorSpace::Data const& a, ColorSpace::Data const& b)
{
    if (a.index() != b.index())
        return false;
    return a.visit(
        [](Empty) { return true; },
        [&](ColorSpace::CICP const& cicp) {
            auto const& other = b.get<ColorSpace::CICP>();
            return cicp.color_primaries == other.color_primaries && cicp.transfer_characteristics == other.transfer_characteristics;
        },
        [&](NonnullRefPtr<ColorSpace::ICCProfile const> const& icc_profile) {
            auto const& other = b.get<NonnullRefPtr<ColorSpace::ICCProfile const>>();
            return icc_profile->bytes() == other->bytes();
        });
}

sk_sp<SkColorSpace> to_skia_color_space(ColorSpace const& color_space)
{
    if (color_space.data().has<Empty>())
        return nullptr;

    // Images in one color space are drawn many times, and each request would parse the ICC profile again, or make a
    // new Skia color space object for anything but sRGB. So keep the color spaces that were made last.
    struct CachedColorSpace {
        ColorSpace::Data data;
        sk_sp<SkColorSpace> skia_color_space;
    };
    struct Cache {
        Mutex mutex;
        Vector<CachedColorSpace> entries;
    };
    static constexpr size_t max_cached_color_spaces = 32;
    static NeverDestroyed<Cache> cache;

    MutexLocker locker(cache->mutex);
    for (auto const& entry : cache->entries) {
        if (have_same_data(entry.data, color_space.data()))
            return entry.skia_color_space;
    }
    if (cache->entries.size() >= max_cached_color_spaces)
        cache->entries.clear();
    auto skia_color_space = create_skia_color_space(color_space.data());
    cache->entries.append({ color_space.data(), skia_color_space });
    return skia_color_space;
}

// SDR masters of PQ video put SDR white near 100 nits, as AVFoundation does, rather than at BT.2408's 203 nits.
static constexpr float perceptual_quantizer_standard_dynamic_range_white_luminance = 100;

static sk_sp<SkColorSpace> with_standard_dynamic_range_white_of_perceptual_quantizer(SkColorSpace const& color_space)
{
    skcms_TransferFunction transfer_function;
    color_space.transferFn(&transfer_function);
    if (skcms_TransferFunction_getType(&transfer_function) != skcms_TFType_PQ)
        return nullptr;
    skcms_Matrix3x3 to_xyz_d50;
    if (!color_space.toXYZD50(&to_xyz_d50))
        return nullptr;
    // The PQ transfer function's a is the luminance in nits that it decodes to 1.
    transfer_function.a = perceptual_quantizer_standard_dynamic_range_white_luminance;
    return SkColorSpace::MakeRGB(transfer_function, to_xyz_d50);
}

// reinterpretColorSpace() copies the pixels of an image in memory, so such an image is given its new color space by
// wrapping the same pixels instead. The pixel data holds a reference to the image, so the pixels stay alive and
// unchanged for as long as the new image uses them.
static sk_sp<SkImage> reinterpreted_in_color_space(sk_sp<SkImage> image, sk_sp<SkColorSpace> color_space)
{
    SkPixmap pixmap;
    if (!image->peekPixels(&pixmap))
        return image->reinterpretColorSpace(move(color_space));
    auto release_image = [](void const*, void* image) { static_cast<SkImage*>(image)->unref(); };
    auto pixels = SkData::MakeWithProc(pixmap.addr(), pixmap.computeByteSize(), release_image, SkRef(image.get()));
    if (auto reinterpreted_image = SkImages::RasterFromData(pixmap.info().makeColorSpace(color_space), move(pixels), pixmap.rowBytes()))
        return reinterpreted_image;
    return image->reinterpretColorSpace(move(color_space));
}

static sk_sp<SkImage> tone_mapped_into_standard_dynamic_range(skhdr::Metadata const& metadata, sk_sp<SkImage> image, GrDirectContext* gr_context, sk_sp<SkColorSpace> output_color_space)
{
    static constexpr float standard_dynamic_range_headroom = 0;
    auto tone_map = metadata.makeToneMapColorFilter(standard_dynamic_range_headroom, image->colorSpace());
    if (!tone_map)
        return nullptr;
    auto image_info = SkImageInfo::Make(image->width(), image->height(), kBGRA_8888_SkColorType, kPremul_SkAlphaType, output_color_space);
    auto surface = gr_context ? SkSurfaces::RenderTarget(gr_context, skgpu::Budgeted::kYes, image_info) : SkSurfaces::Raster(image_info);
    if (!surface && gr_context && !image->isTextureBacked())
        surface = SkSurfaces::Raster(image_info);
    if (!surface)
        return nullptr;
    SkPaint paint;
    paint.setColorFilter(move(tone_map));
    paint.setBlendMode(SkBlendMode::kSrc);
    surface->getCanvas()->drawImage(image.get(), 0, 0, SkSamplingOptions {}, &paint);
    return surface->makeImageSnapshot();
}

sk_sp<SkImage> tone_mapped_video_frame(skhdr::Metadata const& metadata, sk_sp<SkImage> image, GrDirectContext* gr_context)
{
    auto output_color_space = SkColorSpace::MakeSRGB();
    auto image_to_tone_map = image;
    if (auto const* color_space = image->colorSpace()) {
        if (auto perceptual_quantizer_color_space = with_standard_dynamic_range_white_of_perceptual_quantizer(*color_space)) {
            image_to_tone_map = reinterpreted_in_color_space(image, move(perceptual_quantizer_color_space));
            // SDR masters are graded for the BT.1886 EOTF, and we show SDR video's pixels as sRGB, so encode the
            // tone-mapped light the way an SDR master would be encoded.
            output_color_space = SkColorSpace::MakeRGB(SkNamedTransferFn::kRec709, SkNamedGamut::kSRGB);
        }
    }
    if (auto result = tone_mapped_into_standard_dynamic_range(metadata, move(image_to_tone_map), gr_context, move(output_color_space)))
        return reinterpreted_in_color_space(move(result), SkColorSpace::MakeSRGB());
    return image;
}

sk_sp<SkImage> tone_mapped_image(ColorSpace const& color_space, sk_sp<SkImage> image, GrDirectContext* gr_context)
{
    if (!image || !image->colorSpace())
        return image;
    skcms_TransferFunction transfer_function;
    image->colorSpace()->transferFn(&transfer_function);
    auto type = skcms_TransferFunction_getType(&transfer_function);
    if (type != skcms_TFType_PQ && type != skcms_TFType_HLG)
        return image;

    auto metadata = skhdr::Metadata::MakeEmpty();
    if (auto const* cicp = color_space.data().get_pointer<ColorSpace::CICP>(); cicp && cicp->maximum_content_light_level > 0)
        metadata.setContentLightLevelInformation({ .fMaxCLL = cicp->maximum_content_light_level, .fMaxFALL = 0 });
    if (auto result = tone_mapped_into_standard_dynamic_range(metadata, image, gr_context, SkColorSpace::MakeSRGB()))
        return result;
    return image;
}

}
