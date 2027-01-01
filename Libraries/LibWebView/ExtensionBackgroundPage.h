/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/RefPtr.h>
#include <AK/String.h>
#include <AK/Time.h>
#include <AK/WeakPtr.h>
#include <AK/Weakable.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>

namespace WebView {

class BackgroundPageView;
class ResponsivenessWatch;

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
    // Whether the view is the page's, also before it committed the URL of the extension.
    bool is_shown_in(ViewImplementation const&) const;
    void browser_system_theme_did_change();
    // Whether the page loaded and ran its scripts since it last started.
    bool has_finished_loading() const { return m_load_finished_at.has_value(); }
    // Calls the callback once the page has finished loading, at once if it has, or with why it never will.
    void when_loaded(Function<void(Optional<String>)>);
    // A webRequest listener of the document may have been added or removed. Those of the page, once its scripts ran, are
    // kept for the next start of the browser.
    void web_request_listeners_did_change(Web::HTML::CrossProcessId document_id);
    // The top-level document of the navigable fired DOMContentLoaded. Once that of the page did, its scripts ran.
    void top_level_document_did_dispatch_dom_content_loaded(CanonicalNavigable const&);
    bool is_in(CanonicalTraversable const&) const;
    // What waits for the page to start goes on without it if its process stops responding first.
    void message_or_port_waits_for_start();
    void request_waits_for_start();
    enum class StartFailed : u8 {
        No,
        Yes,
    };
    void stop_holding_requests(StartFailed);
    // Whether the page did not start, or stopped for good. The requests that its proxy.onRequest listeners were to choose
    // proxies for then fail, as they may not go out directly.
    bool start_has_failed() const { return m_start_has_failed; }
    void documents_may_have_gone_away();
    // The page of the extension if what the document sends to the extension has to wait for the page to start. The page's
    // own document never waits, as it doesn't get what it sends.
    static ExtensionBackgroundPage* page_holding_messages_of(Extension&, Web::HTML::CrossProcessId sender_document_id);

    // The arguments of a message or port that waits for the page to start. They count toward the limit on what may wait
    // for as long as they exist.
    class HeldArguments {
        AK_ALLOC_WITH_KMALLOC;
        AK_MAKE_NONCOPYABLE(HeldArguments);
        AK_MAKE_NONMOVABLE(HeldArguments);

    public:
        HeldArguments(ExtensionBackgroundPage&, String json);
        ~HeldArguments();

        String const& json() const { return m_json; }

    private:
        WeakPtr<ExtensionBackgroundPage> m_page;
        String m_json;
    };
    // Returns an error if too much would wait for the page to start.
    ErrorOr<NonnullOwnPtr<HeldArguments>, String> hold_arguments(String json);

    static constexpr size_t max_size_of_held_arguments = 64 * MiB;
    static constexpr u32 max_restarts_after_crashes = 3;
    static constexpr u32 max_restarts_in_total = 20;
    // A page that crashes after it ran for this long since its load finished is not in a crash loop.
    static constexpr AK::Duration crash_loop_run_time = AK::Duration::from_seconds(10 * 60);

private:
    ExtensionBackgroundPage(Extension&, bool fires_startup);

    void start_did_end();
    void watch_responsiveness_of_start();
    void stop_holding_messages();
    void did_crash();
    void did_stop_for_good(String reason);
    bool deliver_event(String name, String arguments_json);
    Optional<Web::HTML::CrossProcessId> active_document_id() const;
    void fire_installed_once();

    Extension& m_extension;
    OwnPtr<BackgroundPageView> m_view;
    u32 m_restarts_after_crashes { 0 };
    u32 m_restarts_in_total { 0 };
    // When the load of the page finished last, if it did since the page started.
    Optional<MonotonicTime> m_load_finished_at;
    Optional<String> m_load_failed_because;
    // The document of the page whose scripts ran, once one did since the page last started. The listeners of a later
    // document, as after a reload, are kept once its scripts ran too.
    Optional<Web::HTML::CrossProcessId> m_started_document_id;
    // Whether the start of the page ended, as its scripts ran, or it went to a page of another origin.
    bool m_start_has_ended { false };
    bool m_start_has_failed { false };
    // Whether messages and ports wait for the page to start. That can end before the start does.
    bool m_holds_messages { true };
    size_t m_size_of_held_arguments { 0 };
    RefPtr<ResponsivenessWatch> m_start_responsiveness_watch;
    // The number of responsiveness checks when requests began to wait for the page to start.
    Optional<u64> m_check_count_when_requests_began_to_wait;
    // Counts the starts of the page. The watch remembers the start whose page it watched last, so that a page that
    // stopped responding cannot release the requests that wait for the start that replaced it.
    u64 m_start_serial { 0 };
    u64 m_watched_start_serial { 0 };
    // Whether runtime.onInstalled fired in the page, which it does once for an extension that is new to the profile.
    bool m_has_fired_installed { false };
    // Whether runtime.onStartup is yet to fire in the page, which it does once.
    bool m_fires_startup { false };
    Vector<Function<void(Optional<String>)>> m_on_load;
    // Why the page will not start again, once it will not.
    Optional<String> m_stopped_for_good_because;
};

}
