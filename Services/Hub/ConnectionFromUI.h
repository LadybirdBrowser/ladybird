/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <Hub/HubClientEndpoint.h>
#include <LibIPC/ReplyScope.h>
#include <LibWebView/CrashReportOutbox.h>
#include <LibWebView/FileDownloader.h>

namespace Hub {

namespace FFI {

struct Service;

}

// The LibWebView observers and callbacks attached to the Rust connection.
class ConnectionFromUI final
    : public WebView::FileDownloaderObserver
    , public WebView::CrashReportOutboxObserver {
    AK_MAKE_NONCOPYABLE(ConnectionFromUI);
    AK_MAKE_NONMOVABLE(ConnectionFromUI);

public:
    explicit ConnectionFromUI(FFI::Service const&);
    virtual ~ConnectionFromUI() override;

    static ConnectionFromUI* the();
    static Vector<DownloadState> downloads();

    // The ID that the UI gave an input event, from the browser data of the event. Input the UI didn't send has none,
    // whether it carries no browser data or someone else's (WebDriver's, e.g.).
    static Optional<u64> input_id_of(Web::BrowserInputData const*);

    template<typename Event, typename... Args>
    void send(Args&&... args)
    {
        post(MUST(Event::static_encode(forward<Args>(args)...)));
    }

    FFI::Service const& service() const { return m_service; }

    static bool can_send(IPC::MessageBuffer const&);

    // Lets what made a request that the generated functions sent cancel it.
    static void did_send_request(FFI::Service const&, u64 call_id, IPC::RequestTerms const&);

private:
    void post(IPC::MessageBuffer);

    virtual void crash_reports_changed() override;
    virtual void download_added(WebView::FileDownloader::Download const&) override;
    virtual void download_updated(WebView::FileDownloader::Download const&) override;
    virtual void detached_downloads_changed(bool) override;
    virtual void download_removed(u64 id, WebView::IsPrivate) override;

    FFI::Service const& m_service;
    IPC::ReplyScope m_extension_requests;
};

}
