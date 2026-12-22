/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Atomic.h>
#include <AK/Concepts.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Once.h>
#include <AK/OwnPtr.h>
#include <AK/kmalloc.h>

namespace Gfx {

// What a rasterizer keeps with a font, typeface, or decoded image frame for its lifetime.
class RasterizerData {
    AK_ALLOC_WITH_KMALLOC;

public:
    virtual ~RasterizerData() = default;
};

// The data in a slot that Rust owns, which is null until a rasterizer first asks for it. Threads that ask at once can each
// make the data, and then all of them get what one of them published.
template<typename T, typename Callback>
T& ensure_rasterizer_data(void* const& slot, Callback make)
requires(SameAs<decltype(make()), NonnullOwnPtr<T>>)
{
    auto** writable_slot = const_cast<void**>(&slot);
    auto* data = AK::atomic_load(writable_slot, AK::memory_order_acquire);
    if (!data) {
        NonnullOwnPtr<RasterizerData> made = make();
        if (AK::atomic_compare_exchange_strong(writable_slot, data, static_cast<void*>(made.ptr()), AK::memory_order_acq_rel))
            data = made.leak_ptr();
    }
    return static_cast<T&>(*static_cast<RasterizerData*>(data));
}

// The rasterizer defines T. LibGfx can destroy it through RasterizerData while T is incomplete.
template<typename T>
class RasterizerDataSlot {
    AK_MAKE_NONCOPYABLE(RasterizerDataSlot);
    AK_MAKE_NONMOVABLE(RasterizerDataSlot);

public:
    RasterizerDataSlot() = default;

    template<typename Callback>
    T& get(Callback make) const
    requires(SameAs<decltype(make()), NonnullOwnPtr<T>>)
    {
        call_once(m_once, [&] { m_data = make(); });
        return static_cast<T&>(*m_data);
    }

private:
    mutable OnceFlag m_once;
    mutable OwnPtr<RasterizerData> m_data;
};

}
