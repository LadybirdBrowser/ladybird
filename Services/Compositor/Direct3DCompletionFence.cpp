/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <Compositor/Direct3DCompletionFence.h>
#include <LibCore/Notifier.h>

#include <AK/Windows.h>
#include <d3d12.h>

namespace Compositor {

ErrorOr<NonnullOwnPtr<Direct3DCompletionFence>> Direct3DCompletionFence::create(NonnullRefPtr<Gfx::Direct3DContext> direct3d_context, Function<void()> on_completion)
{
    ID3D12Fence* fence = nullptr;
    auto hr = direct3d_context->device()->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence));
    if (FAILED(hr))
        return Error::from_windows_error(hr);

    HANDLE event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    if (!event) {
        auto error = Error::from_windows_error();
        fence->Release();
        return error;
    }

    auto completion_fence = adopt_own(*new Direct3DCompletionFence(move(direct3d_context), fence, event));
    completion_fence->m_notifier = Core::Notifier::construct(Core::Notifier::Kind::WaitableObject, reinterpret_cast<uintptr_t>(event), Core::Notifier::Type::Read);
    completion_fence->m_notifier->on_activation = move(on_completion);
    return completion_fence;
}

Direct3DCompletionFence::Direct3DCompletionFence(NonnullRefPtr<Gfx::Direct3DContext> direct3d_context, ID3D12Fence* fence, void* event)
    : m_direct3d_context(move(direct3d_context))
    , m_fence(fence)
    , m_event(event)
{
}

Direct3DCompletionFence::~Direct3DCompletionFence()
{
    if (m_notifier) {
        m_notifier->on_activation = {};
        m_notifier->close();
    }
    if (m_fence->GetCompletedValue() < m_last_signaled_value)
        (void)m_fence->SetEventOnCompletion(m_last_signaled_value, nullptr);
    m_fence->Release();
    CloseHandle(m_event);
}

void Direct3DCompletionFence::signal_once_submitted_work_completes()
{
    auto value = m_last_signaled_value + 1;
    if (FAILED(m_direct3d_context->queue()->Signal(m_fence, value))) {
        SetEvent(m_event);
        return;
    }
    m_last_signaled_value = value;
    if (FAILED(m_fence->SetEventOnCompletion(value, m_event)))
        SetEvent(m_event);
}

}
