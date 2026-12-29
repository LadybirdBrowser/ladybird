/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/D3DSharedTexture.h>
#include <LibGfx/Direct3DContext.h>

#ifdef USE_DIRECTX

#    include <AK/ScopeGuard.h>
#    include <AK/Windows.h>
#    include <d3d11.h>
#    include <d3d12.h>
#    include <dxgi1_2.h>

namespace Gfx {

using Microsoft::WRL::ComPtr;

D3DSharedTexture::D3DSharedTexture(ID3D12Resource* resource, IntSize size)
    : m_resource(resource)
    , m_size(size)
{
}

D3DSharedTexture::~D3DSharedTexture()
{
    m_resource->Release();
}

ErrorOr<ComPtr<ID3D11Texture2D>> D3DSharedTexture::create_d3d11_texture(ID3D11Device& device, IntSize size)
{
    VERIFY(!size.is_empty());

    D3D11_TEXTURE2D_DESC description {};
    description.Width = size.width();
    description.Height = size.height();
    description.MipLevels = 1;
    description.ArraySize = 1;
    description.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    description.SampleDesc.Count = 1;
    description.Usage = D3D11_USAGE_DEFAULT;
    description.BindFlags = D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE;
    description.MiscFlags = D3D11_RESOURCE_MISC_SHARED | D3D11_RESOURCE_MISC_SHARED_NTHANDLE;

    ComPtr<ID3D11Texture2D> texture;
    if (auto result = device.CreateTexture2D(&description, nullptr, &texture); FAILED(result))
        return Error::from_windows_error(result);
    return texture;
}

ErrorOr<NonnullRefPtr<D3DSharedTexture>> D3DSharedTexture::open(Direct3DContext& context, ID3D11Texture2D& texture)
{
    ComPtr<IDXGIResource1> shareable_texture;
    if (auto result = texture.QueryInterface(IID_PPV_ARGS(&shareable_texture)); FAILED(result))
        return Error::from_windows_error(result);

    HANDLE shared_handle = nullptr;
    if (auto result = shareable_texture->CreateSharedHandle(nullptr, GENERIC_ALL, nullptr, &shared_handle); FAILED(result))
        return Error::from_windows_error(result);
    ScopeGuard close_shared_handle = [&] { CloseHandle(shared_handle); };

    ComPtr<ID3D12Resource> resource;
    if (auto result = context.device()->OpenSharedHandle(shared_handle, IID_PPV_ARGS(&resource)); FAILED(result))
        return Error::from_windows_error(result);

    D3D11_TEXTURE2D_DESC description {};
    texture.GetDesc(&description);
    return adopt_ref(*new D3DSharedTexture(resource.Detach(), { static_cast<int>(description.Width), static_cast<int>(description.Height) }));
}

}

#endif
