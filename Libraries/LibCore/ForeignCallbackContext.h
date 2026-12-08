/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Noncopyable.h>
#include <AK/StdLibExtras.h>

namespace Core {

// The context pointer of a callback that code in another language handed over, for a Function to capture. The
// context is destroyed along with the Function, on whichever thread that happens.
class ForeignCallbackContext {
    AK_MAKE_NONCOPYABLE(ForeignCallbackContext);

public:
    ForeignCallbackContext(void* context, void (*destroy_context)(void*))
        : m_context(context)
        , m_destroy_context(destroy_context)
    {
    }

    ForeignCallbackContext(ForeignCallbackContext&& other)
        : m_context(exchange(other.m_context, nullptr))
        , m_destroy_context(exchange(other.m_destroy_context, nullptr))
    {
    }

    ~ForeignCallbackContext()
    {
        if (m_destroy_context)
            m_destroy_context(m_context);
    }

    void* context() const { return m_context; }

private:
    void* m_context { nullptr };
    void (*m_destroy_context)(void*) { nullptr };
};

}
