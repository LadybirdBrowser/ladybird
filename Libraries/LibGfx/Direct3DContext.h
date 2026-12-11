/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#ifdef USE_DIRECTX

#    include <AK/Error.h>
#    include <AK/NonnullOwnPtr.h>
#    include <AK/NonnullRefPtr.h>
#    include <AK/Optional.h>
#    include <AK/RefCounted.h>

struct ID3D12CommandQueue;
struct ID3D12Device;
struct IDXGIAdapter1;

namespace Gfx {

class Direct3DContext final : public RefCounted<Direct3DContext> {
public:
    ~Direct3DContext();

    IDXGIAdapter1* adapter() const;
    ID3D12Device* device() const;
    ID3D12CommandQueue* queue() const;
    u64 adapter_luid() const;

private:
    struct Impl;

    explicit Direct3DContext(NonnullOwnPtr<Impl>);

    NonnullOwnPtr<Impl> m_impl;

    friend ErrorOr<NonnullRefPtr<Direct3DContext>> create_direct3d_context(Optional<u64>);
    friend NonnullRefPtr<Direct3DContext> create_direct3d_context_over(IDXGIAdapter1*, ID3D12Device*, ID3D12CommandQueue*);
};

// Creates the context on the adapter that the LUID names, or on the first adapter that has Direct3D 12 without one.
ErrorOr<NonnullRefPtr<Direct3DContext>> create_direct3d_context(Optional<u64> adapter_luid = {});

// Keeps a reference to the adapter, device and queue that another API made.
NonnullRefPtr<Direct3DContext> create_direct3d_context_over(IDXGIAdapter1*, ID3D12Device*, ID3D12CommandQueue*);

}

#endif
