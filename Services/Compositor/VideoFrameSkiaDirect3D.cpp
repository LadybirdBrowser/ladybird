/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <Compositor/SkiaBackendContext.h>
#include <Compositor/SkiaUtils.h>
#include <Compositor/VideoFrameSkia.h>
#include <LibGfx/Direct3DContext.h>
#include <LibMediaCodecs/Direct3D12/D3D12VideoDevice.h>

#include <AK/Windows.h>
#include <d3d12.h>
#include <wrl/client.h>

#include <core/SkImage.h>
#include <gpu/ganesh/GrBackendSurface.h>
#include <gpu/ganesh/GrDirectContext.h>
#include <gpu/ganesh/d3d/GrD3DBackendSurface.h>
#include <gpu/ganesh/d3d/GrD3DTypes.h>

namespace Compositor {

using Microsoft::WRL::ComPtr;

// The decoder hands each texture over in the common state once decoding into it has finished. Sampling promotes it
// implicitly, and it decays back after each submission, so Skia is told it is already in the sampled state and never
// transitions it.
static constexpr D3D12_RESOURCE_STATES SAMPLED_STATE = D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE;

static Gfx::IntSize size_of_video_surface(VideoFramePixelsView const& surface)
{
    return { surface.surface_width, surface.surface_height };
}

static StringView describe_format_of_video_surface(VideoFramePixelsView const& surface)
{
    return surface.shared_texture_bit_depth > 8 ? "Direct3D 12 P010"sv : "Direct3D 12 NV12"sv;
}

// Opens the texture of a surface, which must be the texture that the surface was described as.
static ComPtr<ID3D12Resource> open_video_surface_texture(VideoFramePixelsView const& surface, Gfx::SkiaBackendContext& skia_backend_context)
{
    auto* device = skia_backend_context.direct3d_context().device();
    ComPtr<ID3D12Resource> texture;
    auto result = device->OpenSharedHandle(static_cast<HANDLE>(surface.shared_texture), IID_PPV_ARGS(&texture));
    if (FAILED(result)) {
        dbgln("Could not open a video surface's texture: {:#x}", static_cast<u32>(result));
        return nullptr;
    }

    auto bit_depth = Media::D3D12VideoDevice::bit_depth_of_video_texture(*texture.Get());
    if (bit_depth.is_error()) {
        dbgln("A video surface's texture cannot be sampled: {}", bit_depth.error());
        return nullptr;
    }
    auto description = texture->GetDesc();
    auto size = size_of_video_surface(surface);
    auto size_matches = description.Width == static_cast<u64>(size.width()) && description.Height == static_cast<u32>(size.height());
    if (bit_depth.value() != surface.shared_texture_bit_depth || !size_matches) {
        dbgln("A video surface's texture is not the {} texture it was described as", describe_format_of_video_surface(surface));
        return nullptr;
    }
    return texture;
}

static GrBackendTexture backend_texture_of_plane(ID3D12Resource& texture, u32 plane, DXGI_FORMAT format, Gfx::IntSize size)
{
    // gr_cp adopts the reference it is given, so each plane's backend texture needs a separate one.
    texture.AddRef();
    GrD3DTextureResourceInfo texture_info;
    texture_info.fResource = gr_cp<ID3D12Resource> { &texture };
    texture_info.fResourceState = SAMPLED_STATE;
    texture_info.fFormat = format;
    texture_info.fPlaneSlice = plane;
    texture_info.fLevelCount = 1;
    return GrBackendTextures::MakeD3D(size.width(), size.height(), texture_info);
}

// P010 keeps each sample in the high bits of a 16-bit component, so a 16-bit UNORM view reads it at the right scale.
static DXGI_FORMAT luma_plane_format(VideoFramePixelsView const& surface)
{
    return surface.shared_texture_bit_depth > 8 ? DXGI_FORMAT_R16_UNORM : DXGI_FORMAT_R8_UNORM;
}

static DXGI_FORMAT chroma_plane_format(VideoFramePixelsView const& surface)
{
    return surface.shared_texture_bit_depth > 8 ? DXGI_FORMAT_R16G16_UNORM : DXGI_FORMAT_R8G8_UNORM;
}

sk_sp<SkImage> sk_image_from_video_surface(VideoFramePixelsView const& surface, Media::CodingIndependentCodePoints cicp, Gfx::SkiaBackendContext& skia_backend_context, VideoFramePixelsView const* attached_alpha_surface)
{
    auto* gr_context = skia_backend_context.sk_context();
    if (!gr_context)
        return nullptr;
    if (cicp.matrix_coefficients() == Media::MatrixCoefficients::Identity)
        return nullptr;

    auto texture = open_video_surface_texture(surface, skia_backend_context);
    if (!texture)
        return nullptr;
    auto size = size_of_video_surface(surface);
    Gfx::IntSize chroma_size { (size.width() + 1) / 2, (size.height() + 1) / 2 };
    auto luma = backend_texture_of_plane(*texture.Get(), 0, luma_plane_format(surface), size);
    auto chroma = backend_texture_of_plane(*texture.Get(), 1, chroma_plane_format(surface), chroma_size);
    if (attached_alpha_surface == nullptr)
        return sk_image_from_plane_textures(*gr_context, luma, chroma, nullptr, size, Media::Subsampling::yuv420(), cicp);

    // The luma plane of the second surface stands where a third plane of the first would be.
    if (size_of_video_surface(*attached_alpha_surface) != size)
        return nullptr;
    auto alpha_texture = open_video_surface_texture(*attached_alpha_surface, skia_backend_context);
    if (!alpha_texture)
        return nullptr;
    auto alpha = backend_texture_of_plane(*alpha_texture.Get(), 0, luma_plane_format(*attached_alpha_surface), size);
    return sk_image_from_plane_textures(*gr_context, luma, chroma, &alpha, size, Media::Subsampling::yuv420(), cicp);
}

sk_sp<SkImage> sk_image_of_video_surface_luma(VideoFramePixelsView const&, Gfx::SkiaBackendContext&)
{
    return nullptr;
}

}
