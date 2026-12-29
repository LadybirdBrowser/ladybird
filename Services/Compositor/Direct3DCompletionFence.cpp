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

ErrorOr<NonnullOwnPtr<Direct3DCompletionFence>> Direct3DCompletionFence::create(NonnullRefPtr<Gfx::Direct3DContext> direct3d_context, Function<void()> on_completion, Function<void()> on_device_removal)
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

    HANDLE device_removal_event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    if (!device_removal_event) {
        auto error = Error::from_windows_error();
        CloseHandle(event);
        fence->Release();
        return error;
    }

    auto completion_fence = adopt_own(*new Direct3DCompletionFence(move(direct3d_context), fence, event, device_removal_event));
    completion_fence->m_notifier = Core::Notifier::construct(Core::Notifier::Kind::WaitableObject, reinterpret_cast<uintptr_t>(event), Core::Notifier::Type::Read);
    completion_fence->m_notifier->on_activation = move(on_completion);

    // Removing the device completes each of its fences with the highest value, which no submitted work reaches.
    completion_fence->m_device_removal_notifier = Core::Notifier::construct(Core::Notifier::Kind::WaitableObject, reinterpret_cast<uintptr_t>(device_removal_event), Core::Notifier::Type::Read);
    completion_fence->m_device_removal_notifier->on_activation = move(on_device_removal);
    hr = fence->SetEventOnCompletion(UINT64_MAX, device_removal_event);
    if (FAILED(hr))
        return Error::from_windows_error(hr);
    return completion_fence;
}

Direct3DCompletionFence::Direct3DCompletionFence(NonnullRefPtr<Gfx::Direct3DContext> direct3d_context, ID3D12Fence* fence, void* event, void* device_removal_event)
    : m_direct3d_context(move(direct3d_context))
    , m_fence(fence)
    , m_event(event)
    , m_device_removal_event(device_removal_event)
{
}

Direct3DCompletionFence::~Direct3DCompletionFence()
{
    if (m_notifier) {
        m_notifier->on_activation = {};
        m_notifier->close();
    }
    if (m_device_removal_notifier) {
        m_device_removal_notifier->on_activation = {};
        m_device_removal_notifier->close();
    }
    if (m_fence->GetCompletedValue() < m_last_signaled_value)
        (void)m_fence->SetEventOnCompletion(m_last_signaled_value, nullptr);
    m_fence->Release();
    CloseHandle(m_event);
    CloseHandle(m_device_removal_event);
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
