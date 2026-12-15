/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <Hub/HubClientEndpoint.h>
#include <LibIPC/TransportHandle.h>
#include <LibRequests/Request.h>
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
    AK_ALLOC_WITH_KMALLOC;

    static ErrorOr<NonnullOwnPtr<ConnectionFromUI>> create(IPC::TransportHandle);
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

    void start_request(u64 request_id, ByteString const& method, URL::URL const&, HTTP::HeaderList const& headers, ByteString const& body, HTTP::CacheMode, HTTP::Cookie::IncludeCredentials, WebView::IsPrivate, ReadonlySpan<StringView> response_header_names);
    void stop_request(u64 request_id);
    void update_settings(u64 change_id, ByteString changes_json);

private:
    explicit ConnectionFromUI(FFI::Service const&);
    void post(IPC::MessageBuffer);

    virtual void crash_reports_changed() override;
    virtual void download_added(WebView::FileDownloader::Download const&) override;
    virtual void download_updated(WebView::FileDownloader::Download const&) override;
    virtual void download_removed(u64 id, WebView::IsPrivate) override;

    FFI::Service const& m_service;
    HashMap<u64, NonnullRefPtr<Requests::Request>> m_requests;
    u64 m_last_applied_settings_change_id { 0 };
};

}
