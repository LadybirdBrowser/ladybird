/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullOwnPtr.h>
#include <AK/OwnPtr.h>
#include <AK/Weakable.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>

namespace WebView {

class BackgroundPageView;

// A hidden page that a WebExtension's background scripts run in, in the extension's process: no tab, no window, never
// painted, and never closed by script. The browser starts it again if its process ends, a few times at most.
class WEBVIEW_API ExtensionBackgroundPage final : public Weakable<ExtensionBackgroundPage> {
public:
    AK_ALLOC_WITH_KMALLOC;

    // The extension owns the page, and so outlives it.
    static NonnullOwnPtr<ExtensionBackgroundPage> create(Extension&);
    ~ExtensionBackgroundPage();

    void start();
    bool is_running() const { return m_view; }

    static constexpr u32 max_restarts_after_crashes = 3;
    static constexpr u32 max_restarts_in_total = 20;

private:
    explicit ExtensionBackgroundPage(Extension&);

    void did_crash();

    Extension& m_extension;
    OwnPtr<BackgroundPageView> m_view;
    u32 m_restarts_after_crashes { 0 };
    u32 m_restarts_in_total { 0 };
};

}
