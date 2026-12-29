/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#ifdef USE_DIRECTX

#    include <AK/Error.h>
#    include <AK/Function.h>
#    include <AK/NonnullOwnPtr.h>
#    include <AK/NonnullRefPtr.h>
#    include <AK/RefPtr.h>
#    include <AK/kmalloc.h>
#    include <LibCore/Forward.h>
#    include <LibGfx/Direct3DContext.h>

struct ID3D12Fence;

namespace Compositor {

class Direct3DCompletionFence {
    AK_MAKE_NONCOPYABLE(Direct3DCompletionFence);
    AK_MAKE_NONMOVABLE(Direct3DCompletionFence);

public:
    AK_ALLOC_WITH_KMALLOC;

    static ErrorOr<NonnullOwnPtr<Direct3DCompletionFence>> create(NonnullRefPtr<Gfx::Direct3DContext>, Function<void()> on_completion, Function<void()> on_device_removal);
    ~Direct3DCompletionFence();

    void signal_once_submitted_work_completes();

private:
    Direct3DCompletionFence(NonnullRefPtr<Gfx::Direct3DContext>, ID3D12Fence*, void* event, void* device_removal_event);

    NonnullRefPtr<Gfx::Direct3DContext> m_direct3d_context;
    ID3D12Fence* m_fence { nullptr };
    void* m_event { nullptr };
    void* m_device_removal_event { nullptr };
    u64 m_last_signaled_value { 0 };
    RefPtr<Core::Notifier> m_notifier;
    RefPtr<Core::Notifier> m_device_removal_notifier;
};

}

#endif
