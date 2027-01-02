/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/Export.h>
#include <LibWebView/WebUI.h>

namespace WebView {

// Whether developer tools may end the session of another client that inspects the same tab.
enum class TakeOver : u8 {
    No,
    Yes,
};

// Why developer tools lost their session, if they did not end it themselves.
enum class DevToolsDetachReason : u8 {
    TargetBecamePrivileged,
    TooMuchData,
    TakenOver,
    TabClosed,
    InvalidPacket,
};

// A page that the application answers, rather than anything in this process. What goes between the page and the
// application passes through here without being looked at, other than the packets of the developer tools, which go to
// the DevTools server in this process.
class WEBVIEW_API ApplicationWebUI final : public WebUI {
    WEB_UI(ApplicationWebUI);

public:
    struct Callbacks {
        Function<void(u64 id, u64 view_id, String const& host, IsPrivate)> on_open;
        Function<void(u64 id, String name, JsonValue data)> on_message;
        Function<void(u64 id)> on_close;
        Function<void(u64 id, DevToolsDetachReason)> on_devtools_detached;
        Function<void(u64 id)> on_bring_devtools_to_front;
    };
    static void set_callbacks(Callbacks);

    static ApplicationWebUI* find(u64 id);

    virtual ~ApplicationWebUI() override;

    void send_to_page(String const& name, JsonValue const& data);

    // NB: Some actions of a page, such as opening a download, need the user's own click in it.
    bool consume_user_activation();

    // Lets about:devtools inspect the tab whose view owns the view that the page is in, and nothing else. The page alone
    // never gets this, as other pages of the browser can open it. Returns whether the page may inspect a tab.
    bool attach_devtools(TakeOver);

    // Shows the user the developer tools that inspect the view, if any do. This comes from what happened in the view, as
    // the tools alone may not take the focus from what the user is doing.
    static void bring_devtools_to_front(u64 inspected_view_id);

private:
    virtual void register_interfaces() override;
    virtual void received_message(String name, JsonValue data) override;

    Optional<ViewImplementation&> tab_to_inspect() const;
    void detach_devtools();
    void did_lose_devtools(DevToolsDetachReason);

    u64 m_id { 0 };
    Optional<u64> m_devtools_session;
    // Tells the sessions of the page apart, as one can still hear of its end after the next one began.
    u64 m_devtools_attachment { 0 };
};

}
