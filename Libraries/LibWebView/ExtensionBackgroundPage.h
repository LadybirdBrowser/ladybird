/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/Time.h>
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
    // Stops the page, and starts it again once its process let it go.
    void restart();
    bool is_running() const { return m_view; }
    // Whether the page loaded and ran its scripts since it last started.
    bool has_finished_loading() const { return m_load_finished_at.has_value(); }
    // Calls the callback once the page has finished loading, at once if it has.
    void when_loaded_for_testing(Function<void()>);

    static constexpr u32 max_restarts_after_crashes = 3;
    static constexpr u32 max_restarts_in_total = 20;
    // A page that crashes after it ran for this long since its load finished is not in a crash loop.
    static constexpr AK::Duration crash_loop_run_time = AK::Duration::from_seconds(10 * 60);

private:
    explicit ExtensionBackgroundPage(Extension&);

    void did_crash();
    void fire_installed_once();

    Extension& m_extension;
    OwnPtr<BackgroundPageView> m_view;
    u32 m_restarts_after_crashes { 0 };
    u32 m_restarts_in_total { 0 };
    // When the load of the page finished last, if it did since the page started.
    Optional<MonotonicTime> m_load_finished_at;
    // Whether runtime.onInstalled fired in the page, which it does once for an extension that is new to the profile.
    bool m_has_fired_installed { false };
    Vector<Function<void()>> m_on_load_for_testing;
};

}
