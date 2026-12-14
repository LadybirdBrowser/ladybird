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
#    include <LibCore/Handle.h>
#    include <LibGfx/Size.h>

struct ID3D12Resource;

namespace Gfx {

class Direct3DContext;

// A DXGI_FORMAT_R8G8B8A8_UNORM render-target texture allocated on a shared heap, so that another device of the process
// can open it by its NT handle.
class D3DSharedTexture final : public AtomicRefCounted<D3DSharedTexture> {
public:
    static ErrorOr<NonnullRefPtr<D3DSharedTexture>> create(Direct3DContext&, IntSize);
    ~D3DSharedTexture();

    ID3D12Resource* resource() const { return m_resource; }
    IntSize size() const { return m_size; }

    // The NT handle itself, for opening the texture on another device in this process.
    void* shared_handle() const { return m_shared_handle.native(); }

private:
    D3DSharedTexture(ID3D12Resource*, Core::Handle shared_handle, IntSize);

    ID3D12Resource* m_resource { nullptr };
    Core::Handle m_shared_handle;
    IntSize m_size;
};

}

#endif
