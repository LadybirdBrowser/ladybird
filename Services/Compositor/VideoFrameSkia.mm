/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/GenericShorthands.h>
#include <Compositor/SkiaBackendContext.h>
#include <Compositor/SkiaUtils.h>
#include <Compositor/VideoFrameSkia.h>
#include <LibCore/IOSurface.h>
#include <LibGfx/ColorSpace.h>
#include <LibGfx/MetalContext.h>
#include <LibGfx/VideoSurfaceImage.h>

#include <core/SkColorSpace.h>
#include <core/SkImage.h>
#include <core/SkYUVAInfo.h>
#include <gpu/ganesh/GrBackendSurface.h>
#include <gpu/ganesh/GrDirectContext.h>
#include <gpu/ganesh/GrYUVABackendTextures.h>
#include <gpu/ganesh/SkImageGanesh.h>
#include <gpu/ganesh/mtl/GrMtlBackendSurface.h>
#include <gpu/ganesh/mtl/GrMtlTypes.h>
#include <ports/SkCFObject.h>

namespace Compositor {

sk_sp<SkImage> sk_image_from_video_surface(VideoFramePixelsView const& surface, Media::CodingIndependentCodePoints cicp, Gfx::SkiaBackendContext& skia_backend_context, VideoFramePixelsView const* attached_alpha_surface)
{
    auto* gr_context = skia_backend_context.sk_context();
    if (!gr_context)
        return nullptr;

    auto io_surface = Core::IOSurfaceHandle::from_ref(surface.io_surface);

    auto format = Gfx::video_surface_pixel_format(io_surface.pixel_format());
    if (!format.has_value() || io_surface.plane_count() != format->plane_count())
        return nullptr;

    // Samples deeper than 8 bits sit in the high bits of each 16-bit component, so they read as full range unexpanded.
    Array plane_formats { Gfx::MetalTextureFormat::R8, Gfx::MetalTextureFormat::RG8, Gfx::MetalTextureFormat::R8 };
    if (format->bit_depth > 8)
        plane_formats = { Gfx::MetalTextureFormat::R16, Gfx::MetalTextureFormat::RG16, Gfx::MetalTextureFormat::R16 };

    auto subsampling = format->subsampling;
    if (!first_is_one_of(subsampling, Media::Subsampling::yuv420(), Media::Subsampling::yuv422(), Media::Subsampling::yuv444()))
        return nullptr;
    if (cicp.matrix_coefficients() == Media::MatrixCoefficients::Identity && subsampling != Media::Subsampling::yuv444())
        return nullptr;

    Array<GrBackendTexture, 3> plane_textures;
    for (size_t plane = 0; plane < format->plane_count(); plane++) {
        auto metal_texture = skia_backend_context.metal_context().create_texture_from_iosurface(io_surface, plane_formats[plane], plane);
        if (!metal_texture)
            return nullptr;

        // The backend texture retains the Metal texture, so it outlives this handle to it.
        GrMtlTextureInfo texture_info;
        texture_info.fTexture = sk_ret_cfp(metal_texture->texture());
        plane_textures[plane] = GrBackendTextures::MakeMtl(
            static_cast<int>(metal_texture->width()), static_cast<int>(metal_texture->height()),
            skgpu::Mipmapped::kNo, texture_info);
    }

    Gfx::IntSize size { static_cast<int>(io_surface.plane_width(0)), static_cast<int>(io_surface.plane_height(0)) };
    auto has_alpha = format->has_alpha;
    if (attached_alpha_surface != nullptr) {
        // The luma plane of the second surface stands where a third plane of the first would be.
        auto alpha_io_surface = Core::IOSurfaceHandle::from_ref(attached_alpha_surface->io_surface);
        auto alpha_format = Gfx::video_surface_pixel_format(alpha_io_surface.pixel_format());
        if (has_alpha || !alpha_format.has_value())
            return nullptr;
        if (alpha_io_surface.plane_width(0) != io_surface.plane_width(0) || alpha_io_surface.plane_height(0) != io_surface.plane_height(0))
            return nullptr;
        auto alpha_texture_format = alpha_format->bit_depth > 8 ? Gfx::MetalTextureFormat::R16 : Gfx::MetalTextureFormat::R8;
        auto metal_texture = skia_backend_context.metal_context().create_texture_from_iosurface(alpha_io_surface, alpha_texture_format, 0);
        if (!metal_texture)
            return nullptr;
        GrMtlTextureInfo texture_info;
        texture_info.fTexture = sk_ret_cfp(metal_texture->texture());
        plane_textures[2] = GrBackendTextures::MakeMtl(
            static_cast<int>(metal_texture->width()), static_cast<int>(metal_texture->height()),
            skgpu::Mipmapped::kNo, texture_info);
        has_alpha = true;
    }

    auto const* alpha_texture = has_alpha ? &plane_textures[2] : nullptr;
    return sk_image_from_plane_textures(*gr_context, plane_textures[0], plane_textures[1], alpha_texture, size, subsampling, cicp);
}

sk_sp<SkImage> sk_image_of_video_surface_luma(VideoFramePixelsView const&, Gfx::SkiaBackendContext&)
{
    return nullptr;
}

}
