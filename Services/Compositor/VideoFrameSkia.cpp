/*
 * Copyright (c) 2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <Compositor/PaintingSurface.h>
#include <Compositor/SkiaBackendContext.h>
#include <Compositor/SkiaUtils.h>
#include <Compositor/VideoFrameSkia.h>
#include <LibCore/Timer.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/ColorSpace.h>
#include <LibGfx/YUVData.h>

#include <core/SkCanvas.h>
#include <core/SkColorFilter.h>
#include <core/SkData.h>
#include <core/SkImage.h>
#include <core/SkShader.h>
#include <core/SkString.h>
#include <core/SkSurface.h>
#include <core/SkYUVAInfo.h>
#include <core/SkYUVAPixmaps.h>
#include <effects/SkRuntimeEffect.h>
#include <gpu/ganesh/GrBackendSurface.h>
#include <gpu/ganesh/GrDirectContext.h>
#include <gpu/ganesh/GrYUVABackendTextures.h>
#include <gpu/ganesh/SkImageGanesh.h>
#include <gpu/ganesh/SkSurfaceGanesh.h>
#include <private/SkHdrMetadata.h>

namespace Compositor {

#if !defined(AK_OS_MACOS) && !defined(USE_VULKAN_DMABUF_IMAGES) && !defined(USE_DIRECTX)
sk_sp<SkImage> sk_image_from_video_surface(VideoFramePixelsView const&, Media::CodingIndependentCodePoints, Gfx::SkiaBackendContext&, VideoFramePixelsView const*)
{
    return nullptr;
}

sk_sp<SkImage> sk_image_of_video_surface_luma(VideoFramePixelsView const&, Gfx::SkiaBackendContext&)
{
    return nullptr;
}
#endif

#ifndef USE_VULKAN_DMABUF_IMAGES
void video_surface_image_will_show_new_frame(SkImage&)
{
}
#endif

SkYUVColorSpace skia_yuv_color_space(Media::CodingIndependentCodePoints cicp)
{
    bool full_range = cicp.video_full_range_flag() == Media::VideoFullRangeFlag::Full;

    switch (cicp.matrix_coefficients()) {
    case Media::MatrixCoefficients::BT709:
        return full_range ? kRec709_Full_SkYUVColorSpace : kRec709_Limited_SkYUVColorSpace;
    case Media::MatrixCoefficients::FCC:
        return full_range ? kFCC_Full_SkYUVColorSpace : kFCC_Limited_SkYUVColorSpace;
    case Media::MatrixCoefficients::BT470BG:
    case Media::MatrixCoefficients::BT601:
        return full_range ? kJPEG_Full_SkYUVColorSpace : kRec601_Limited_SkYUVColorSpace;
    case Media::MatrixCoefficients::SMPTE240:
        return full_range ? kSMPTE240_Full_SkYUVColorSpace : kSMPTE240_Limited_SkYUVColorSpace;
    case Media::MatrixCoefficients::YCgCo:
        return full_range ? kYCgCo_16bit_Full_SkYUVColorSpace : kYCgCo_16bit_Limited_SkYUVColorSpace;
    case Media::MatrixCoefficients::BT2020NonConstantLuminance:
    case Media::MatrixCoefficients::BT2020ConstantLuminance:
        return full_range ? kBT2020_16bit_Full_SkYUVColorSpace : kBT2020_16bit_Limited_SkYUVColorSpace;
    case Media::MatrixCoefficients::SMPTE2085:
        return full_range ? kYDZDX_Full_SkYUVColorSpace : kYDZDX_Limited_SkYUVColorSpace;
    case Media::MatrixCoefficients::Identity:
        return cicp.video_full_range_flag() == Media::VideoFullRangeFlag::Studio ? kGBR_Limited_SkYUVColorSpace : kGBR_Full_SkYUVColorSpace;
    default:
        // Default to BT.709 for unsupported matrix coefficients
        return full_range ? kRec709_Full_SkYUVColorSpace : kRec709_Limited_SkYUVColorSpace;
    }
}

static SkYUVAInfo::Subsampling skia_subsampling(Media::Subsampling subsampling)
{
    if (!subsampling.x() && !subsampling.y())
        return SkYUVAInfo::Subsampling::k444;
    if (subsampling.x() && !subsampling.y())
        return SkYUVAInfo::Subsampling::k422;
    if (!subsampling.x() && subsampling.y())
        return SkYUVAInfo::Subsampling::k440;
    return SkYUVAInfo::Subsampling::k420;
}

Gfx::ColorSpace color_space_of(Media::CodingIndependentCodePoints cicp)
{
    if (cicp.color_primaries() == Media::ColorPrimaries::Reserved)
        cicp.set_color_primaries(Media::ColorPrimaries::Unspecified);
    switch (cicp.transfer_characteristics()) {
    case Media::TransferCharacteristics::Reserved:
    case Media::TransferCharacteristics::Log100:
    case Media::TransferCharacteristics::Log100Sqrt10:
    case Media::TransferCharacteristics::BT1361:
        cicp.set_transfer_characteristics(Media::TransferCharacteristics::Unspecified);
        break;
    default:
        break;
    }
    auto color_space = Gfx::ColorSpace::from_cicp(cicp);
    if (color_space.is_error())
        return {};
    return color_space.release_value();
}

sk_sp<SkImage> sk_image_from_plane_textures(GrDirectContext& gr_context, GrBackendTexture const& luma, GrBackendTexture const& chroma, GrBackendTexture const* alpha, Gfx::IntSize size, Media::Subsampling subsampling, Media::CodingIndependentCodePoints cicp)
{
    SkYUVAInfo yuva_info {
        SkISize::Make(size.width(), size.height()),
        alpha ? SkYUVAInfo::PlaneConfig::kY_UV_A : SkYUVAInfo::PlaneConfig::kY_UV,
        skia_subsampling(subsampling),
        skia_yuv_color_space(cicp),
    };
    GrBackendTexture plane_textures[SkYUVAInfo::kMaxPlanes] { luma, chroma };
    if (alpha)
        plane_textures[2] = *alpha;
    GrYUVABackendTextures yuva_textures { yuva_info, plane_textures, kTopLeft_GrSurfaceOrigin };
    return SkImages::TextureFromYUVATextures(&gr_context, yuva_textures, Gfx::to_skia_color_space(color_space_of(cicp)));
}

static u16 expand_sample_to_full_16_bit_range(u16 sample, u8 bit_depth)
{
    if (bit_depth >= 16)
        return sample;

    auto const shift = 16 - bit_depth;
    auto const inverse_shift = bit_depth - shift;
    return static_cast<u16>((sample << shift) | (sample >> inverse_shift));
}

static void copy_plane_expanded_to_full_16_bit_range(ReadonlyBytes source_buffer, SkPixmap const& destination, Gfx::IntSize plane_size, u8 bit_depth)
{
    VERIFY(bit_depth > 8);

    auto const* source = reinterpret_cast<u16 const*>(source_buffer.data());
    auto source_stride = static_cast<size_t>(plane_size.width());

    for (int row = 0; row < plane_size.height(); row++) {
        auto const* source_row = source + (static_cast<size_t>(row) * source_stride);
        auto* destination_row = destination.writable_addr16(0, row);
        for (int column = 0; column < plane_size.width(); column++)
            destination_row[column] = expand_sample_to_full_16_bit_range(source_row[column], bit_depth);
    }
}

SkYUVAPixmaps make_yuva_pixmaps(Gfx::YUVData const& yuv_data)
{
    auto size = yuv_data.size();
    auto skia_size = SkISize::Make(size.width(), size.height());

    auto const& alpha_plane = yuv_data.alpha_plane();
    auto yuva_info = SkYUVAInfo(
        skia_size,
        alpha_plane.has_value() ? SkYUVAInfo::PlaneConfig::kY_U_V_A : SkYUVAInfo::PlaneConfig::kY_U_V,
        skia_subsampling(yuv_data.subsampling()),
        skia_yuv_color_space(yuv_data.cicp()));

    SkColorType color_type;
    SkYUVAPixmapInfo::DataType data_type;
    size_t component_size;
    if (yuv_data.bit_depth() <= 8) {
        color_type = kAlpha_8_SkColorType;
        data_type = SkYUVAPixmapInfo::DataType::kUnorm8;
        component_size = 1;
    } else {
        SkYUVAPixmapInfo pixmap_info(yuva_info, SkYUVAPixmapInfo::DataType::kUnorm16, nullptr);
        auto pixmaps = SkYUVAPixmaps::Allocate(pixmap_info);
        if (!pixmaps.isValid())
            return pixmaps;

        copy_plane_expanded_to_full_16_bit_range(yuv_data.y_data(), pixmaps.plane(0), size, yuv_data.bit_depth());

        auto uv_size = yuv_data.subsampling().subsampled_size(size);
        copy_plane_expanded_to_full_16_bit_range(yuv_data.u_data(), pixmaps.plane(1), uv_size, yuv_data.bit_depth());
        copy_plane_expanded_to_full_16_bit_range(yuv_data.v_data(), pixmaps.plane(2), uv_size, yuv_data.bit_depth());
        if (alpha_plane.has_value())
            copy_plane_expanded_to_full_16_bit_range(alpha_plane->data, pixmaps.plane(3), size, yuv_data.bit_depth());

        return pixmaps;
    }

    auto y_row_bytes = static_cast<size_t>(size.width()) * component_size;

    auto uv_size = yuv_data.subsampling().subsampled_size(size);
    auto uv_row_bytes = static_cast<size_t>(uv_size.width()) * component_size;

    SkYUVAPixmapInfo pixmap_info(yuva_info, data_type, nullptr);

    // Create pixmaps from our buffers
    SkPixmap y_pixmap(
        SkImageInfo::Make(skia_size, color_type, kOpaque_SkAlphaType),
        yuv_data.y_data().data(),
        y_row_bytes);
    SkPixmap u_pixmap(
        SkImageInfo::Make(uv_size.width(), uv_size.height(), color_type, kOpaque_SkAlphaType),
        yuv_data.u_data().data(),
        uv_row_bytes);
    SkPixmap v_pixmap(
        SkImageInfo::Make(uv_size.width(), uv_size.height(), color_type, kOpaque_SkAlphaType),
        yuv_data.v_data().data(),
        uv_row_bytes);

    SkPixmap plane_pixmaps[SkYUVAInfo::kMaxPlanes] = { y_pixmap, u_pixmap, v_pixmap, {} };
    if (alpha_plane.has_value())
        plane_pixmaps[3] = SkPixmap(SkImageInfo::Make(skia_size, color_type, kOpaque_SkAlphaType), alpha_plane->data.data(), y_row_bytes);

    return SkYUVAPixmaps::FromExternalPixmaps(yuva_info, plane_pixmaps);
}

// Kept for a while after it was last drawn in case its surface comes back, but no longer, since the image keeps the
// surface's memory alive after the decoder has let go of it.
struct VideoSurfaceImage {
    AK_ALLOC_WITH_KMALLOC;

    NonnullRefPtr<Gfx::SkiaBackendContext> skia_backend_context;
    Media::CodingIndependentCodePoints cicp;
    sk_sp<SkImage> image;
    u64 shown_frame_id { 0 };
    MonotonicTime last_drawn_time { MonotonicTime() };
};

enum class VideoSurfaceImageContent : u8 {
    Color,
    LumaAlone,
};

// Surface IDs are chosen by whoever sent the surface, so images are kept apart per sender.
struct VideoSurfaceImageKey {
    u64 sender_id { 0 };
    u64 surface_id { 0 };
    // Zero for an image of a surface alone.
    u64 attached_alpha_surface_id { 0 };
    VideoSurfaceImageContent content { VideoSurfaceImageContent::Color };

    bool operator==(VideoSurfaceImageKey const&) const = default;
};

}

template<>
struct AK::Traits<Compositor::VideoSurfaceImageKey> : public DefaultTraits<Compositor::VideoSurfaceImageKey> {
    static unsigned hash(Compositor::VideoSurfaceImageKey const& key)
    {
        auto hash = pair_int_hash(pair_int_hash(u64_hash(key.sender_id), u64_hash(key.surface_id)), u64_hash(key.attached_alpha_surface_id));
        return pair_int_hash(hash, to_underlying(key.content));
    }
};

namespace Compositor {

static constexpr auto UNDRAWN_VIDEO_SURFACE_IMAGE_LIFETIME = AK::Duration::from_seconds(1);
static constexpr size_t MAX_VIDEO_SURFACE_IMAGES_PER_SENDER = 32;

static HashMap<VideoSurfaceImageKey, NonnullOwnPtr<VideoSurfaceImage>>& video_surface_images()
{
    // Leaked so that no image outlives the GPU context at exit.
    static auto& images = *new HashMap<VideoSurfaceImageKey, NonnullOwnPtr<VideoSurfaceImage>>;
    return images;
}

static void expire_undrawn_video_surface_images();

static Core::Timer& video_surface_image_expiry_timer()
{
    static auto& timer = Core::Timer::create_single_shot(AK::Duration::zero(), [] { expire_undrawn_video_surface_images(); }).leak_ref();
    return timer;
}

static void schedule_video_surface_image_expiry()
{
    auto& timer = video_surface_image_expiry_timer();
    if (timer.is_active())
        return;
    auto const& images = video_surface_images();
    if (images.is_empty())
        return;
    auto oldest_drawn_time = MonotonicTime::now();
    for (auto const& entry : images)
        oldest_drawn_time = min(oldest_drawn_time, entry.value->last_drawn_time);
    auto delay = max(AK::Duration::zero(), oldest_drawn_time + UNDRAWN_VIDEO_SURFACE_IMAGE_LIFETIME - MonotonicTime::now());
    timer.set_interval(delay);
    timer.start();
}

static void expire_undrawn_video_surface_images()
{
    auto expiry_time = MonotonicTime::now() - UNDRAWN_VIDEO_SURFACE_IMAGE_LIFETIME;
    video_surface_images().remove_all_matching([&](auto const&, auto const& image) {
        return image->last_drawn_time <= expiry_time;
    });
    schedule_video_surface_image_expiry();
}

// Images of the luma of alpha surfaces have a separate budget, as their surfaces come from a separate decoder.
static void make_room_for_video_surface_image(u64 sender_id, VideoSurfaceImageContent content)
{
    auto& images = video_surface_images();
    size_t sender_image_count = 0;
    Optional<VideoSurfaceImageKey> least_recently_drawn_key;
    MonotonicTime least_recently_drawn_time = MonotonicTime::now();
    for (auto const& [key, image] : images) {
        if (key.sender_id != sender_id || key.content != content)
            continue;
        sender_image_count++;
        if (!least_recently_drawn_key.has_value() || image->last_drawn_time < least_recently_drawn_time) {
            least_recently_drawn_key = key;
            least_recently_drawn_time = image->last_drawn_time;
        }
    }
    if (sender_image_count >= MAX_VIDEO_SURFACE_IMAGES_PER_SENDER)
        images.remove(least_recently_drawn_key.value());
}

static bool s_video_surface_import_is_allowed = false;

void allow_video_surface_import()
{
    s_video_surface_import_is_allowed = true;
}

// The surface is the frame's own or that of its attached alpha.
static sk_sp<SkImage> image_for_video_surface(VideoFrameView const& frame, VideoFramePixelsView const& surface, VideoSurfaceImageContent content, VideoFramePixelsView const* attached_alpha_surface, Gfx::SkiaBackendContext& skia_backend_context)
{
    VERIFY(content == VideoSurfaceImageContent::Color || attached_alpha_surface == nullptr);
    VERIFY(pixels_are_in_surface(surface));
    if (!s_video_surface_import_is_allowed)
        return nullptr;

    auto sender_id = frame.sender_id;
    auto cicp = cicp_of(frame);
    VideoSurfaceImageKey key { sender_id, surface.surface_id, attached_alpha_surface ? attached_alpha_surface->surface_id : 0, content };

    auto& images = video_surface_images();
    auto* cached_image = [&]() -> VideoSurfaceImage* {
        auto cached = images.get(key);
        if (!cached.has_value())
            return nullptr;
        auto& image = *cached.value();
        if (image.skia_backend_context.ptr() != &skia_backend_context || image.cicp != cicp)
            return nullptr;
        return &image;
    }();

    if (!cached_image) {
        images.remove(key);
        sk_sp<SkImage> image;
        if (content == VideoSurfaceImageContent::LumaAlone)
            image = sk_image_of_video_surface_luma(surface, skia_backend_context);
        else
            image = sk_image_from_video_surface(surface, cicp, skia_backend_context, attached_alpha_surface);
        if (!image)
            return nullptr;
        make_room_for_video_surface_image(sender_id, content);
        auto new_image = make<VideoSurfaceImage>(skia_backend_context, cicp, move(image));
        cached_image = new_image.ptr();
        images.set(key, move(new_image));
    }

    cached_image->last_drawn_time = MonotonicTime::now();
    schedule_video_surface_image_expiry();

    if (cached_image->shown_frame_id != frame.id) {
        video_surface_image_will_show_new_frame(*cached_image->image);
        cached_image->shown_frame_id = frame.id;
    }
    return cached_image->image;
}

static bool frame_holds_high_dynamic_range(VideoFrameView const& frame)
{
    auto transfer_characteristics = cicp_of(frame).transfer_characteristics();
    return transfer_characteristics == Media::TransferCharacteristics::SMPTE2084 || transfer_characteristics == Media::TransferCharacteristics::HLG;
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

static skhdr::Metadata high_dynamic_range_metadata_of(Media::ColorMetadata const& color_metadata)
{
    auto metadata = skhdr::Metadata::MakeEmpty();
    if (auto const& volume = color_metadata.mastering_display_color_volume; volume.has_value()) {
        metadata.setMasteringDisplayColorVolume({
            .fDisplayPrimaries = {
                volume->red.x,
                volume->red.y,
                volume->green.x,
                volume->green.y,
                volume->blue.x,
                volume->blue.y,
                volume->white_point.x,
                volume->white_point.y,
            },
            .fMaximumDisplayMasteringLuminance = volume->maximum_luminance,
            .fMinimumDisplayMasteringLuminance = volume->minimum_luminance,
        });
    }
    // Skia's tone map only reads MaxCLL, as the peak of the content. The peak of the scene replaces that of the video, so
    // that dark scenes are not compressed to make room for highlights elsewhere in it.
    if (color_metadata.maximum_scene_luminance.has_value())
        metadata.setContentLightLevelInformation({ .fMaxCLL = *color_metadata.maximum_scene_luminance, .fMaxFALL = 0 });
    else if (auto const& information = color_metadata.content_light_level_information; information.has_value() && information->maximum_content_light_level != 0)
        metadata.setContentLightLevelInformation(skhdr::ContentLightLevelInformation::MakeUint16(information->maximum_content_light_level, information->maximum_frame_average_light_level));
    return metadata;
}

// reinterpretColorSpace() copies the pixels of an image in memory, so such an image is given its new colour space by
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

// A PQ or HLG frame holds light up to many times as bright as SDR white, which an SDR surface would clip. Such a frame
// is drawn once through a tone map into an sRGB image instead, on the GPU when there is a context for it.
static sk_sp<SkImage> tone_mapped_into_standard_dynamic_range(Media::ColorMetadata const& color_metadata, sk_sp<SkImage> image, GrDirectContext* gr_context)
{
    auto output_color_space = SkColorSpace::MakeSRGB();
    // Only the tone map sees the image with SDR white moved, so a frame that cannot be tone mapped keeps its own tag.
    auto image_to_tone_map = image;
    if (auto const* color_space = image->colorSpace()) {
        if (auto perceptual_quantizer_color_space = with_standard_dynamic_range_white_of_perceptual_quantizer(*color_space)) {
            image_to_tone_map = reinterpreted_in_color_space(image, move(perceptual_quantizer_color_space));
            // SDR masters are graded for the BT.1886 EOTF, and we show SDR video's pixels as sRGB, so encode the
            // tone-mapped light the way an SDR master would be encoded.
            output_color_space = SkColorSpace::MakeRGB(SkNamedTransferFn::kRec709, SkNamedGamut::kSRGB);
        }
    }

    // The headroom is in stops above SDR white.
    static constexpr float standard_dynamic_range_headroom = 0;
    auto tone_map = high_dynamic_range_metadata_of(color_metadata).makeToneMapColorFilter(standard_dynamic_range_headroom, image_to_tone_map->colorSpace());
    if (!tone_map)
        return image;
    auto image_info = SkImageInfo::Make(image->width(), image->height(), kBGRA_8888_SkColorType, kPremul_SkAlphaType, output_color_space);
    auto surface = gr_context ? SkSurfaces::RenderTarget(gr_context, skgpu::Budgeted::kYes, image_info) : SkSurfaces::Raster(image_info);
    if (!surface)
        return image;
    SkPaint paint;
    paint.setColorFilter(move(tone_map));
    paint.setBlendMode(SkBlendMode::kSrc);
    surface->getCanvas()->drawImage(image_to_tone_map.get(), 0, 0, SkSamplingOptions {}, &paint);
    return reinterpreted_in_color_space(surface->makeImageSnapshot(), SkColorSpace::MakeSRGB());
}

static sk_sp<SkImage> in_standard_dynamic_range(VideoFrameView const& frame, sk_sp<SkImage> image, GrDirectContext* gr_context)
{
    if (!image || !frame_holds_high_dynamic_range(frame))
        return image;
    return tone_mapped_into_standard_dynamic_range(color_metadata_of(frame), move(image), gr_context);
}

static Gfx::ColorSpace color_space_of(VideoFrameView const& frame)
{
    return color_space_of(cicp_of(frame));
}

// Draws a shader over a new surface of an image's size and colour space, so that colour is worked on as the image
// encodes it.
static sk_sp<SkImage> image_drawn_by_shader(SkImage const& image, sk_sp<SkShader> shader, GrDirectContext* gr_context)
{
    auto image_info = SkImageInfo::Make(image.width(), image.height(), kBGRA_8888_SkColorType, kPremul_SkAlphaType, image.refColorSpace());
    auto surface = gr_context ? SkSurfaces::RenderTarget(gr_context, skgpu::Budgeted::kYes, image_info) : SkSurfaces::Raster(image_info);
    if (!surface)
        return nullptr;
    SkPaint paint;
    paint.setShader(move(shader));
    paint.setBlendMode(SkBlendMode::kSrc);
    surface->getCanvas()->drawPaint(paint);
    return surface->makeImageSnapshot();
}

// Skia takes the colour in planes with alpha to be unpremultiplied, and multiplies it by the alpha as it samples them.
// A frame whose colour is premultiplied already is drawn once to divide that back out.
static sk_sp<SkImage> with_color_multiplied_by_alpha_only_once(sk_sp<SkImage> image, GrDirectContext* gr_context)
{
    static auto& effect = *SkRuntimeEffect::MakeForShader(SkString(R"(
        uniform shader image;
        half4 main(float2 coordinates) {
            half4 color = image.eval(coordinates);
            if (color.a <= 0)
                return half4(0);
            return half4(min(color.rgb / color.a, half3(color.a)), color.a);
        }
    )"))
                               .effect.release();

    sk_sp<SkShader> image_shader = image->makeShader(SkSamplingOptions {});
    auto divided_image = image_drawn_by_shader(*image, effect.makeShader(nullptr, &image_shader, 1), gr_context);
    if (!divided_image)
        return image;
    return divided_image;
}

// Draws the colour of one image with the luma of another, held as its green, as its alpha. The result is premultiplied
// as Skia samples planes with alpha, so a frame whose colour is premultiplied already needs no more.
static sk_sp<SkImage> with_luma_image_as_alpha(sk_sp<SkImage> image, sk_sp<SkImage> luma_image, Gfx::AlphaType alpha_type, GrDirectContext* gr_context)
{
    static auto& effect = *SkRuntimeEffect::MakeForShader(SkString(R"(
        uniform shader image;
        uniform shader luma_image;
        uniform int color_is_premultiplied;
        half4 main(float2 coordinates) {
            half alpha = luma_image.eval(coordinates).g;
            half3 color = image.eval(coordinates).rgb;
            if (color_is_premultiplied != 0)
                return half4(min(color, half3(alpha)), alpha);
            return half4(color * alpha, alpha);
        }
    )"))
                               .effect.release();

    if (luma_image->dimensions() != image->dimensions())
        return nullptr;

    // The luma is read as it is stored.
    SkRuntimeEffectBuilder builder(sk_ref_sp(&effect));
    builder.child("image") = image->makeShader(SkSamplingOptions {});
    builder.child("luma_image") = luma_image->makeRawShader(SkSamplingOptions {});
    builder.uniform("color_is_premultiplied") = alpha_type == Gfx::AlphaType::Premultiplied ? 1 : 0;
    return image_drawn_by_shader(*image, builder.makeShader(), gr_context);
}

sk_sp<SkImage> sk_image_from_video_frame(VideoFrameView const& frame, RefPtr<Gfx::SkiaBackendContext> const& skia_backend_context)
{
    sk_sp<SkImage> image;
    auto* gr_context = skia_backend_context ? skia_backend_context->sk_context() : nullptr;
    auto frame_is_in_surface = pixels_are_in_surface(frame.pixels);

    VideoFramePixelsView const* attached_alpha_surface = nullptr;
    if (frame.has_attached_alpha && pixels_are_in_surface(frame.attached_alpha_pixels))
        attached_alpha_surface = &frame.attached_alpha_pixels;
    if (frame_is_in_surface && skia_backend_context)
        image = image_for_video_surface(frame, frame.pixels, VideoSurfaceImageContent::Color, attached_alpha_surface, *skia_backend_context);

    // The two images are drawn together where the alpha surface's luma cannot be sampled as a plane of the colour's.
    auto color_is_multiplied_by_alpha = false;
    if (!image && frame_is_in_surface && attached_alpha_surface && skia_backend_context) {
        auto color_image = image_for_video_surface(frame, frame.pixels, VideoSurfaceImageContent::Color, nullptr, *skia_backend_context);
        auto luma_image = image_for_video_surface(frame, *attached_alpha_surface, VideoSurfaceImageContent::LumaAlone, nullptr, *skia_backend_context);
        if (color_image && luma_image) {
            image = with_luma_image_as_alpha(move(color_image), move(luma_image), alpha_type_of(frame).value(), gr_context);
            color_is_multiplied_by_alpha = image != nullptr;
        }
    }

    auto yuv_data = image ? Optional<Gfx::YUVData> {} : yuv_data_of(frame);
    if (!image && !frame_is_in_surface && !pixels_are_in_buffer(frame.pixels))
        return nullptr;

    auto color_space = color_space_of(frame);

    if (!image && gr_context && yuv_data.has_value()) {
        image = SkImages::TextureFromYUVAPixmaps(
            gr_context,
            make_yuva_pixmaps(*yuv_data),
            skgpu::Mipmapped::kNo,
            false,
            Gfx::to_skia_color_space(color_space));
    }

    if (image && !color_is_multiplied_by_alpha && alpha_type_of(frame) == Gfx::AlphaType::Premultiplied)
        image = with_color_multiplied_by_alpha_only_once(move(image), gr_context);

    if (!image) {
        // Without a GPU to sample a surface on, its pixels have to be read back into memory to be drawn.
        auto bitmap_or_error = bitmap_of(frame);
        if (bitmap_or_error.is_error()) {
            dbgln("Could not convert video frame to bitmap: {}", bitmap_or_error.release_error());
            return nullptr;
        }
        auto raster_image = Gfx::sk_image_adopting_bitmap(bitmap_or_error.release_value(), color_space);
        if (gr_context)
            image = SkImages::TextureFromImage(gr_context, raster_image.get(), skgpu::Mipmapped::kNo, skgpu::Budgeted::kYes);
        if (!image)
            image = move(raster_image);
    }

    return in_standard_dynamic_range(frame, move(image), gr_context);
}

// Draws the frame's surface on the GPU into a fresh surface and reads its pixels back from there, in sRGB.
static ErrorOr<NonnullRefPtr<Gfx::Bitmap>> read_back_video_surface_through_gpu(VideoFrameView const& frame, RefPtr<Gfx::SkiaBackendContext> const& skia_backend_context)
{
    auto image = sk_image_from_video_frame(frame, skia_backend_context);
    if (!image)
        return Error::from_string_literal("Could not make an image of the video frame's surface");
    auto size = size_of(frame);
    auto surface = Gfx::PaintingSurface::create_with_size(size, Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, skia_backend_context);
    auto rect = SkRect::MakeIWH(size.width(), size.height());
    SkPaint paint;
    paint.setBlendMode(SkBlendMode::kSrc);
    surface->canvas().drawImageRect(image.get(), rect, rect, Gfx::to_skia_sampling_options(Gfx::ScalingMode::NearestNeighbor), &paint, SkCanvas::kStrict_SrcRectConstraint);
    auto bitmap = TRY(Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, size));
    surface->read_into_bitmap(*bitmap);
    return bitmap;
}

sk_sp<SkImage> sk_image_in_memory_from_video_frame(VideoFrameView const& frame, RefPtr<Gfx::SkiaBackendContext> const& skia_backend_context)
{
    auto bitmap_or_error = bitmap_of(frame);
    if (!bitmap_or_error.is_error())
        return in_standard_dynamic_range(frame, Gfx::sk_image_adopting_bitmap(bitmap_or_error.release_value(), color_space_of(frame)), nullptr);

    // NB: Only macOS reads a video surface on the CPU. Elsewhere the GPU reads it, into a surface of its own: a readback
    //     of the image of the video surface could be one Skia cached for an earlier frame that the surface showed.
    if (pixels_are_in_surface(frame.pixels) && skia_backend_context) {
        bitmap_or_error = read_back_video_surface_through_gpu(frame, skia_backend_context);
        if (!bitmap_or_error.is_error())
            return Gfx::sk_image_adopting_bitmap(bitmap_or_error.release_value(), {});
    }

    dbgln("Could not convert video frame to bitmap: {}", bitmap_or_error.release_error());
    return nullptr;
}

ErrorOr<BitmapInColorSpace> bitmap_from_video_frame(VideoFrameView const& frame, RefPtr<Gfx::SkiaBackendContext> const& skia_backend_context)
{
    if (pixels_are_in_surface(frame.pixels) && skia_backend_context) {
        auto bitmap = TRY(read_back_video_surface_through_gpu(frame, skia_backend_context));
        // The pixels are read back in sRGB.
        return BitmapInColorSpace { move(bitmap), {} };
    }

    auto bitmap = TRY(bitmap_of(frame));
    if (!frame_holds_high_dynamic_range(frame))
        return BitmapInColorSpace { move(bitmap), color_space_of(frame) };

    auto image = tone_mapped_into_standard_dynamic_range(color_metadata_of(frame), Gfx::sk_image_adopting_bitmap(bitmap, color_space_of(frame)), nullptr);
    auto tone_mapped_bitmap = TRY(Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, bitmap->size()));
    auto surface = Gfx::PaintingSurface::wrap_bitmap(*tone_mapped_bitmap);
    SkPaint paint;
    paint.setBlendMode(SkBlendMode::kSrc);
    surface->canvas().drawImage(image.get(), 0, 0, SkSamplingOptions {}, &paint);
    // The tone map leaves the pixels in sRGB.
    return BitmapInColorSpace { move(tone_mapped_bitmap), {} };
}

}
