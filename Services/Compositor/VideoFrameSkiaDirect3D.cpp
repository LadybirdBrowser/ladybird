/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <Compositor/SkiaBackendContext.h>
#include <Compositor/SkiaUtils.h>
#include <Compositor/VideoFrameSkia.h>
#include <LibGfx/Direct3DContext.h>
#include <LibMediaCodecs/Direct3D12/D3D12VideoDevice.h>
#include <LibMediaCodecs/VideoSurface.h>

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

sk_sp<SkImage> sk_image_from_video_surface(Media::VideoSurface const& surface, Media::CodingIndependentCodePoints cicp, Gfx::SkiaBackendContext& skia_backend_context)
{
    auto* gr_context = skia_backend_context.sk_context();
    if (!gr_context)
        return nullptr;
    if (cicp.matrix_coefficients() == Media::MatrixCoefficients::Identity)
        return nullptr;

    auto* device = skia_backend_context.direct3d_context().device();
    ComPtr<ID3D12Resource> texture;
    auto result = device->OpenSharedHandle(to_handle(surface.shared_texture_handle().fd()), IID_PPV_ARGS(&texture));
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
    auto size = surface.size();
    auto size_matches = description.Width == static_cast<u64>(size.width()) && description.Height == static_cast<u32>(size.height());
    if (bit_depth.value() != surface.bit_depth() || !size_matches) {
        dbgln("A video surface's texture is not the {} texture it was described as", surface.describe_format());
        return nullptr;
    }

    // P010 keeps each sample in the high bits of a 16-bit component, so a 16-bit UNORM view reads it at the right scale.
    Array plane_formats { DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM };
    if (surface.bit_depth() > 8)
        plane_formats = { DXGI_FORMAT_R16_UNORM, DXGI_FORMAT_R16G16_UNORM };
    Array plane_sizes { size, Gfx::IntSize { (size.width() + 1) / 2, (size.height() + 1) / 2 } };

    Array<GrBackendTexture, 2> plane_textures;
    for (u32 plane = 0; plane < plane_formats.size(); plane++) {
        // gr_cp adopts the reference it is given, so each plane's backend texture needs a separate one.
        texture->AddRef();
        GrD3DTextureResourceInfo texture_info;
        texture_info.fResource = gr_cp<ID3D12Resource> { texture.Get() };
        texture_info.fResourceState = SAMPLED_STATE;
        texture_info.fFormat = plane_formats[plane];
        texture_info.fPlaneSlice = plane;
        texture_info.fLevelCount = 1;
        plane_textures[plane] = GrBackendTextures::MakeD3D(plane_sizes[plane].width(), plane_sizes[plane].height(), texture_info);
    }

    return sk_image_from_two_plane_textures(*gr_context, plane_textures[0], plane_textures[1], size, Media::Subsampling::yuv420(), cicp);
}

}
