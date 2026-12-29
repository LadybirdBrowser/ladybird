/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#ifdef USE_DIRECTX

#    include <AK/AtomicRefCounted.h>
#    include <AK/Error.h>
#    include <AK/NonnullRefPtr.h>
#    include <LibGfx/Size.h>
#    include <wrl/client.h>

struct ID3D11Device;
struct ID3D11Texture2D;
struct ID3D12Resource;

namespace Gfx {

class Direct3DContext;

// A DXGI_FORMAT_R8G8B8A8_UNORM render-target texture of a Direct3D 11 device of the process, opened on the Direct3D 12
// device that Skia paints with.
//
// The texture has to be made on the Direct3D 11 device, and not on the Direct3D 12 one. With textures made on the Direct3D
// 12 device, NVIDIA's driver fails in a way that takes the whole display down with it. It appears to be unable to cope with
// a Direct3D 12 device letting go of a texture that it made while a Direct3D 11 device that opened the texture, such as the
// window server's or ANGLE's, has yet to submit commands that use it.
class D3DSharedTexture final : public AtomicRefCounted<D3DSharedTexture> {
public:
    static ErrorOr<Microsoft::WRL::ComPtr<ID3D11Texture2D>> create_d3d11_texture(ID3D11Device&, IntSize);

    // The texture must be one from create_d3d11_texture().
    static ErrorOr<NonnullRefPtr<D3DSharedTexture>> open(Direct3DContext&, ID3D11Texture2D&);
    ~D3DSharedTexture();

    ID3D12Resource* resource() const { return m_resource; }
    IntSize size() const { return m_size; }

private:
    D3DSharedTexture(ID3D12Resource*, IntSize);

    ID3D12Resource* m_resource { nullptr };
    IntSize m_size;
};

}

#endif
