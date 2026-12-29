/*
 * Copyright (c) 2026, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Badge.h>
#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/LexicalPath.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/Span.h>
#include <AK/String.h>
#include <AK/Time.h>
#include <AK/WeakPtr.h>
#include <AK/Weakable.h>
#include <LibCore/Forward.h>
#include <LibRequests/Forward.h>
#include <LibRequests/RequestTimingInfo.h>
#include <LibURL/URL.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/DownloadRequestContext.h>
#include <LibWebView/Forward.h>

namespace WebView {

namespace FFI {

struct DownloadAction;
struct FfiDownloads;
struct FfiNewDownload;

}

class FileDownloaderObserver;
class UIRequestSession;

// The downloads of the browser, which are in Rust with their files. This makes their requests, and tells observers.
class WEBVIEW_API FileDownloader : public Weakable<FileDownloader> {
    AK_MAKE_NONCOPYABLE(FileDownloader);
    AK_MAKE_NONMOVABLE(FileDownloader);

public:
    enum class DownloadStatus : u8 {
        InProgress,
        Paused,
        Completed,
        Canceled,
        Failed,
    };

    static bool status_is_active(DownloadStatus status)
    {
        return status == DownloadStatus::InProgress || status == DownloadStatus::Paused;
    }

    struct SegmentProgress {
        u64 start_offset { 0 };
        u64 end_offset { 0 };
        u64 next_offset { 0 };
    };

    struct WEBVIEW_API Download {
        Optional<double> progress() const;

        u64 id { 0 };
        IsPrivate is_private { IsPrivate::No };
        // Standalone downloads don't belong to a window's private session.
        Optional<u64> private_session_id {};
        URL::URL url;
        LexicalPath destination;
        String redirected_url {};
        DownloadStatus status { DownloadStatus::InProgress };
        String mime_type {};
        u64 downloaded_size { 0 };
        Optional<u64> total_size;
        Optional<String> error;
        Optional<u32> http_error_status {};
        bool failed_to_save { false };

        // Private partial files cannot be restored after the browser quits.
        bool can_resume_after_quit() const { return is_private == IsPrivate::No && can_resume; }

        bool is_detached { false };
        bool can_resume { false };
        bool can_retry { false };
        Optional<u64> bytes_per_second;
        bool is_waiting_to_retry { false };
        UnixDateTime created_time;

        Optional<AK::Duration> estimated_time_remaining() const;
    };

    FileDownloader();
    ~FileDownloader();

    // Whether the user chose to replace a file at the destination. A download never replaces any other file.
    enum class MayReplaceDestination : u8 {
        No,
        Yes,
    };

    enum class HTTPResponsePolicy : u8 {
        Default,
        RequireContent,
        AllowErrors,
    };

    enum class RequestCredentials : u8 {
        Omit,
        SameOrigin,
        Include,
    };

    // A view supplies its own session, which can differ from the current one after a reset.
    // Callers without a view can request a private download even when no private window is open.
    struct WEBVIEW_API DownloadSource {
        DownloadSource(BrowsingSession&);
        DownloadSource(IsPrivate);

        IsPrivate is_private;
        RefPtr<BrowsingSession> private_session;
    };

    // When the destination is inside subdirectories named by an extension, keep the partial file in the
    // downloads directory and create the subdirectories only when the file is complete.
    u64 download_file(DownloadSource const&, URL::URL const&, LexicalPath, MayReplaceDestination = MayReplaceDestination::No, HTTPResponsePolicy = HTTPResponsePolicy::Default, StringView temporary_directory = {}, RequestCredentials = RequestCredentials::Include);
    using ResponseFinished = Function<void(u64 decoded_body_size, Requests::RequestTimingInfo const*,
        Optional<StringView> error)>;
    // Whether an adopted download may make requests of its own.
    enum class MayIssueOwnRequests : u8 {
        No,
        Yes,
    };
    u64 adopt_download(BrowsingSession&, URL::URL const&, LexicalPath, Optional<u64> total_size, DownloadRequestContext, int request_server_client_id, u64 request_server_request_id, int owner_client_id, RefPtr<Requests::RequestClient> owner, MayIssueOwnRequests, Optional<RequestCredentials> retry_credentials = {}, ResponseFinished = {}, MayReplaceDestination = MayReplaceDestination::No);
    u64 start_download(DownloadSource const&, URL::URL const&, LexicalPath, Optional<u64> total_size = {}, MayReplaceDestination = MayReplaceDestination::No, StringView temporary_directory = {});
    // Lists a download that failed before any of it was received.
    u64 add_failed_download(DownloadSource const&, URL::URL const&, LexicalPath, String error);
    // A hyperlink download starts before the response determines its filename and destination.
    struct PendingDownload {
        NonnullRefPtr<BrowsingSession> session;
        NonnullRefPtr<FetchController> controller;
    };
    void add_pending_download(u64, PendingDownload);
    Optional<PendingDownload> pending_download(u64) const;
    void finish_pending_download(u64);

    bool has_detached_downloads() const;
    void append_download_data(u64 id, ReadonlyBytes);
    void finish_download(u64 id);
    void cancel_unresumable_downloads();
    void discard_private_downloads(BrowsingSession* = nullptr);
    void cancel_download(u64 id);
    void pause_download(u64 id);
    void resume_download(u64 id);
    void retry_download(u64 id);
    void pause_active_downloads();
    void fail_download(u64 id, String);
    void remove_inactive_download(u64 id);
    void prune_inactive_downloads(IsPrivate);
    void remove_inactive_downloads_created_since(UnixDateTime, Optional<IsPrivate> = {});

    Vector<Download> downloads() const;
    // The downloads of one browsing session, which that session's UI lists without the other's.
    Vector<Download> downloads_of_session(IsPrivate) const;
    Optional<Download> download(u64 id) const;

    // Those of a download that is split.
    Vector<SegmentProgress> segment_progress(u64 id) const;

    // A path in the directory for a file with the name, which must have been sanitized. No file or download has it.
    LexicalPath free_destination(ByteString const& directory, StringView name) const;

    void adopt_download_store(Badge<Application>, DownloadStore&);

    void add_observer(Badge<FileDownloaderObserver>, FileDownloaderObserver&);
    void remove_observer(Badge<FileDownloaderObserver>, FileDownloaderObserver&);

private:
    // What the browser has for a download that Rust runs.
    struct Transfer {
        IsPrivate is_private { IsPrivate::No };
        // Empty for a download that belongs to no private window.
        Optional<WeakPtr<BrowsingSession>> private_session;
        // A transfer can outlive its private windows. Keep the original network context for redirects and ranges.
        RefPtr<BrowsingSession> detached_session;
        OwnPtr<UIRequestSession> request_session;
        // Only a download that makes no requests of its own has none.
        Optional<DownloadRequestContext> request_context;
        // NB: The one who adopted a response is told about the end of the download, not that of the response.
        ResponseFinished on_response_finished;
        Optional<Requests::RequestTimingInfo> response_timing;
    };

    u64 add_download(DownloadSource const&, FFI::FfiNewDownload&, URL::URL const&, LexicalPath const&, Optional<DownloadRequestContext> = {});
    void perform(FFI::DownloadAction const&);
    void start_request(FFI::DownloadAction const&);
    void observe_request(u64 id, u64 request_id, NonnullRefPtr<Requests::Request>, RefPtr<Requests::RequestClient> owner_of_adopted_response = {});

    void cancel_pending_private_downloads();
    void notify_detached_downloads_changed();

    FFI::FfiDownloads* m_rust { nullptr };
    HashMap<u64, PendingDownload> m_pending_downloads;
    HashMap<u64, Transfer> m_transfers;
    HashMap<u64, NonnullRefPtr<Requests::Request>> m_requests;
    HashMap<u64, NonnullRefPtr<Core::Timer>> m_timers;
    Vector<FileDownloaderObserver&> m_observers;
    DownloadStore* m_download_store { nullptr };
};

class WEBVIEW_API FileDownloaderObserver {
public:
    FileDownloaderObserver();
    explicit FileDownloaderObserver(FileDownloader&);
    virtual ~FileDownloaderObserver();

    virtual void download_added(FileDownloader::Download const&) { }
    virtual void download_updated(FileDownloader::Download const&) { }
    virtual void detached_downloads_changed(bool) { }
    virtual void download_removed(u64, IsPrivate) { }

private:
    WeakPtr<FileDownloader> m_file_downloader;
};

}
