/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/String.h>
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
    // fires_startup: whether runtime.onStartup fires in the page, as for an extension that loads as the browser starts.
    static NonnullOwnPtr<ExtensionBackgroundPage> create(Extension&, bool fires_startup);
    ~ExtensionBackgroundPage();

    void start();
    bool is_running() const { return m_view; }
    void browser_system_theme_did_change();
    // Whether the page loaded and ran its scripts since it last started.
    bool has_finished_loading() const { return m_load_finished_at.has_value(); }
    // Calls the callback once the page has finished loading, at once if it has, or with why it never will.
    void when_loaded_for_testing(Function<void(Optional<String>)>);

    static constexpr u32 max_restarts_after_crashes = 3;
    static constexpr u32 max_restarts_in_total = 20;
    // A page that crashes after it ran for this long since its load finished is not in a crash loop.
    static constexpr AK::Duration crash_loop_run_time = AK::Duration::from_seconds(10 * 60);

private:
    ExtensionBackgroundPage(Extension&, bool fires_startup);

    void did_crash();
    void did_stop_for_good(String reason);
    bool deliver_event(String name, String arguments_json);
    void fire_installed_once();

    Extension& m_extension;
    OwnPtr<BackgroundPageView> m_view;
    u32 m_restarts_after_crashes { 0 };
    u32 m_restarts_in_total { 0 };
    // When the load of the page finished last, if it did since the page started.
    Optional<MonotonicTime> m_load_finished_at;
    // Whether runtime.onInstalled fired in the page, which it does once for an extension that is new to the profile.
    bool m_has_fired_installed { false };
    // Whether runtime.onStartup is yet to fire in the page, which it does once.
    bool m_fires_startup { false };
    Vector<Function<void(Optional<String>)>> m_on_load_for_testing;
    // Why the page will not start again, once it will not.
    Optional<String> m_stopped_for_good_because;
};

}
