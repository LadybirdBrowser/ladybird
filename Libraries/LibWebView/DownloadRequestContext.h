/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/Utf16String.h>
#include <LibHTTP/Cookie/Cookie.h>
#include <LibHTTP/NetworkIsolationKey.h>
#include <LibURL/URL.h>
#include <LibWebView/Export.h>

namespace Web::Fetch::Infrastructure {

class Request;

}

namespace WebView {

// What decides which cookies and HTTP credentials the requests of a download carry. It keeps the request that started
// the download, and follows its redirects, so that it's always up to date with the URL that is requested.
class WEBVIEW_API DownloadRequestContext {
public:
    // What a download that goes on in the next run of the browser has of its context.
    struct Saved {
        // Whether a page started the download, rather than the browser itself. Only the latter has the first-party
        // cookies of any URL.
        bool is_started_by_page { true };
        HTTP::Cookie::SameSiteContext same_site_context;
        // That of the first request, which a retry makes again.
        HTTP::Cookie::SameSiteStatus original_same_site_status { HTTP::Cookie::SameSiteStatus::CrossSite };
        // Whether the status is the same wherever a redirect leads, as it is for a URL that the user entered.
        bool has_fixed_same_site_status { false };
        // None of these are set for a top-level navigation, which is under the site of its own URL.
        Optional<Utf16String> top_level_site {};
        Optional<Utf16String> frame_site {};
        bool is_subframe_document { false };
        // For a subframe document, the site of its parent. Whether the document itself has a cross-site ancestor depends
        // on where the redirects lead, so the flag is that of the parent then.
        Optional<Utf16String> parent_site {};
        bool has_cross_site_ancestor { false };
    };

    // That of a download which the browser itself starts.
    explicit DownloadRequestContext(URL::URL);
    explicit DownloadRequestContext(Web::Fetch::Infrastructure::Request const&);
    DownloadRequestContext(Saved const&, URL::URL original_url, URL::URL current_url);
    DownloadRequestContext(DownloadRequestContext const&);
    DownloadRequestContext(DownloadRequestContext&&);
    DownloadRequestContext& operator=(DownloadRequestContext&&);
    ~DownloadRequestContext();

    // Has the next request be for the URL, which is where a redirect leads if it isn't the current one.
    void set_current_url(URL::URL const&);
    // Forgets the redirects that were followed.
    void start_over();

    HTTP::Cookie::SameSiteContext same_site_context() const;
    Optional<HTTP::NetworkIsolationKey> network_isolation_key() const;
    // A page without a partition, such as one in a sandboxed top-level document, is a third party that has no cookies.
    bool may_include_credentials() const;

    Saved save() const;

private:
    bool is_started_by_page() const;

    NonnullRefPtr<Web::Fetch::Infrastructure::Request const> m_original_request;
    NonnullRefPtr<Web::Fetch::Infrastructure::Request> m_request;
};

}
