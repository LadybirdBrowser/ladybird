/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <AK/JsonObject.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <AK/WeakPtr.h>
#include <AK/kmalloc.h>
#include <LibGfx/Bitmap.h>
#include <LibIPC/Reply.h>
#include <LibURL/Origin.h>
#include <LibURL/URL.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/NotificationsAPI/NotificationData.h>
#include <LibWebCommon/Page/PageId.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/Forward.h>
#include <LibWebView/NotificationBackend.h>

namespace WebView {

// Owns the notifications the browser has shown, each with the page that asked for it and the origin it belongs to,
// and drives the platform backend. A notification outlives its page: a click on one whose page is gone opens the
// origin in a new tab. Same origin and same tag replace an earlier notification, and an origin keeps at most
// max_live_notifications_per_origin at a time.
class WEBVIEW_API NotificationManager {
public:
    AK_ALLOC_WITH_KMALLOC;

    static NotificationManager& the();

    static constexpr size_t max_live_notifications_per_origin = 8;
    // The longest side an icon may have by the time it reaches a backend; a renderer sending more is misbehaving.
    static constexpr int icon_maximum_side = 128;

    // The origin is the top-level origin of the document the notification came from, as the UI process knows it.
    void show(WebContentPage&, u64 page_notification_id, Web::HTML::CrossProcessId document_id, URL::Origin top_level_origin, Web::NotificationsAPI::NotificationData, RefPtr<Gfx::Bitmap const> icon, IPC::Reply<bool>);
    void close(WebContentPage&, u64 page_notification_id);
    // The page's document is gone: The notification stays up, and a click on it opens the site in a new tab.
    void abandon(WebContentPage&, u64 page_notification_id);
    void click_handled(WebContentPage&, u64 page_notification_id, bool into_focus);
    void page_did_close(WebContentPage&);
    // Drops everything a page's tests left behind: its live notifications and the clicks it owes an answer for.
    void reset_page_for_testing(WebContentPage&);

    void handle_extension_request(Extension const&, Web::PageId, StringView function, String const& request_json, ExtensionAPIReply);
    void close_extension_notifications(Extension const&);

    NotificationBackend& backend();
    void set_backend(NonnullOwnPtr<NotificationBackend>);

    // The manager's id of a page's notification, for tests that act on it through the backend.
    Optional<u64> id_for(WebContentPage const&, u64 page_notification_id) const;
    // The ids of a page's notifications whose document has gone, so a test can wait for the page to have said so.
    Vector<u64> ids_without_a_page_for_testing(Web::PageId) const;

private:
    struct Record {
        u64 id { 0 };
        // Null once the page has closed or abandoned the notification; the record then only serves a later click.
        RefPtr<WebContentPage> page;
        Web::PageId page_id;
        u64 page_notification_id { 0 };
        Optional<IPC::Reply<bool>> show_reply;
        Web::HTML::CrossProcessId document_id;
        URL::Origin origin;
        // What a click opens once the page is gone.
        URL::URL origin_url;
        WeakPtr<CanonicalTraversable> traversable;
        Utf16String tag;
        // Tag replacement and the per-origin cap never reach across sessions, so a private window's notification
        // can't close a normal window's and the other way around.
        IsPrivate is_private { IsPrivate::No };
        u64 session_id { 0 };
    };

    // An extension notification belongs to the loaded extension, independent of the page that created it.
    struct ExtensionRecord {
        NonnullRefPtr<Extension const> owner;
        String id;
        JsonObject options;
        Web::NotificationsAPI::NotificationData data;
        RefPtr<Gfx::Bitmap const> icon;

        void apply(JsonObject const& request);

        void fire(String event, Optional<bool> by_user = {}) const;
    };

    NotificationManager() = default;

    void install_backend_callbacks();
    Optional<size_t> index_of(u64 id) const;
    Optional<size_t> index_of(WebContentPage const&, u64 page_notification_id) const;
    void close_extension_notification(u64 id);
    void close_record_from_browser(size_t index);
    void report_closed(Record const&, bool by_user);

    void backend_did_show(u64 id);
    void backend_did_fail(u64 id);
    void backend_did_click(u64 id);
    void backend_did_close(u64 id, NotificationBackend::ByUser);

    // A click sent to a page, until the page says whether its handler let the tab come into focus.
    struct PendingClickReply {
        RefPtr<WebContentPage> page;
        u64 page_notification_id { 0 };
    };

    OwnPtr<NotificationBackend> m_backend;
    OrderedHashMap<u64, ExtensionRecord> m_extension_notifications;
    Vector<Record> m_records;
    Vector<PendingClickReply> m_clicks_awaiting_reply;
    u64 m_next_id { 1 };
};

}
