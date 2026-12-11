/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/NonnullRefPtr.h>
#include <AK/RefCounted.h>
#include <AK/Weakable.h>
#include <AK/kmalloc.h>

namespace WebView {

// Keeps the page that a view shows covered. A navigation that asks the user to sign in keeps it until its document
// takes the place of that page, or until it ends without a document.
class PageCoverHold final
    : public RefCounted<PageCoverHold>
    , public Weakable<PageCoverHold> {
public:
    AK_ALLOC_WITH_KMALLOC;

    static NonnullRefPtr<PageCoverHold> create(Function<void()> on_release)
    {
        return adopt_ref(*new PageCoverHold(move(on_release)));
    }

    ~PageCoverHold()
    {
        if (m_on_release)
            m_on_release();
    }

private:
    explicit PageCoverHold(Function<void()> on_release)
        : m_on_release(move(on_release))
    {
    }

    Function<void()> m_on_release;
};

}
