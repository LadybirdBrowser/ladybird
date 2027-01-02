/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Noncopyable.h>
#include <AK/String.h>
#include <AK/StringView.h>
#include <AK/Time.h>
#include <LibWebView/Forward.h>

namespace WebView::FFI {

struct DevToolsSiteStore;

}

namespace WebView {

// What the developer tools keep for each site that a browsing session visited, as its breakpoints.
class WEBVIEW_API DevToolsSiteStore {
    AK_ALLOC_WITH_KMALLOC;
    AK_MAKE_NONCOPYABLE(DevToolsSiteStore);
    AK_MAKE_NONMOVABLE(DevToolsSiteStore);

public:
    // An empty path is for a session that leaves no trace.
    explicit DevToolsSiteStore(StringView path = {});
    ~DevToolsSiteStore();

    String state(StringView site) const;
    ErrorOr<void> save(StringView site, StringView state);

    [[nodiscard]] bool remove_saved_since(UnixDateTime);

private:
    FFI::DevToolsSiteStore* m_store { nullptr };
};

}
