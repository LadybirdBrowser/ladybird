/*
 * Copyright (c) 2026, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Badge.h>
#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/LexicalPath.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/Span.h>
#include <AK/String.h>
#include <AK/Time.h>
#include <AK/WeakPtr.h>
#include <AK/Weakable.h>
#include <LibHTTP/Cookie/Cookie.h>
#include <LibHTTP/Forward.h>
#include <LibRequests/CacheState.h>
#include <LibRequests/Forward.h>
#include <LibRequests/NetworkError.h>
#include <LibURL/URL.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/Forward.h>

namespace Core {

class File;

}

namespace WebView {

class FileDownloaderObserver;

class WEBVIEW_API FileDownloader : public Weakable<FileDownloader> {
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
        DownloadStatus status { DownloadStatus::InProgress };
        u64 downloaded_size { 0 };
        Optional<u64> total_size;
        Optional<String> error;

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

    enum class RequestCredentials : u8 {
        Omit,
        SameOrigin,
        Include,
    };

    struct RetryRequest {
        // An empty optional denotes a standalone or ordinary download. An expired session cannot be retried.
        Optional<WeakPtr<BrowsingSession>> private_session {};
        HTTP::Cookie::SameSiteContext same_site_context;
        RequestCredentials credentials { RequestCredentials::Include };
        MayReplaceDestination may_replace_destination { MayReplaceDestination::No };
    };

    // A view supplies its own session, which can differ from the current one after a reset.
    // Callers without a view can request a private download even when no private window is open.
    struct WEBVIEW_API DownloadSource {
        DownloadSource(BrowsingSession&);
        DownloadSource(IsPrivate);

        IsPrivate is_private;
        RefPtr<BrowsingSession> private_session;
    };

    u64 download_file(DownloadSource const&, URL::URL const&, LexicalPath, MayReplaceDestination = MayReplaceDestination::No);
    using ResponseFinished = Function<void(u64 decoded_body_size, Requests::RequestTimingInfo const*,
        Optional<StringView> error)>;
    // Whether an adopted download may make requests of its own.
    enum class MayIssueOwnRequests : u8 {
        No,
        Yes,
    };
    u64 adopt_download(BrowsingSession&, URL::URL const&, LexicalPath, Optional<u64> total_size, HTTP::Cookie::SameSiteContext, int request_server_client_id, u64 request_server_request_id, int owner_client_id, MayIssueOwnRequests, Optional<RequestCredentials> retry_credentials = {}, ResponseFinished = {}, MayReplaceDestination = MayReplaceDestination::No);
    u64 start_download(DownloadSource const&, URL::URL const&, LexicalPath, Optional<u64> total_size = {}, MayReplaceDestination = MayReplaceDestination::No, Optional<RetryRequest> = {});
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

    bool has_active_downloads() const;
    bool has_detached_downloads() const;
    bool has_unresumable_downloads() const;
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

    ReadonlySpan<Download> downloads() const { return m_downloads.span(); }
    // The downloads of one browsing session, which that session's UI lists without the other's.
    Vector<Download> downloads_of_session(IsPrivate) const;
    Optional<Download const&> download(u64 id) const;

    Vector<SegmentProgress> segment_progress(u64 id) const;

    void adopt_download_store(Badge<Application>, DownloadStore&);

    void add_observer(Badge<FileDownloaderObserver>, FileDownloaderObserver&);
    void remove_observer(Badge<FileDownloaderObserver>, FileDownloaderObserver&);

private:
    struct ActiveDownload;
    struct Segment;

    Download* mutable_download_or_null(u64 id);
    ActiveDownload* active_download(u64 id);
    ActiveDownload* create_active_download(Download const&, MayReplaceDestination, BrowsingSession* private_session);
    void start_download_request(u64 id, URL::URL const&);
    void follow_download_redirect(u64 id, HTTP::HeaderList const&);
    void attach_request_to_download(u64 id, size_t segment_index, NonnullRefPtr<Requests::Request>,
        ResponseFinished = {});
    void maybe_redistribute_segments(u64 id);
    void start_stall_watchdog(u64 id);
    void check_for_stalled_segments(u64 id);
    void restart_stalled_segment(u64 id, size_t segment_index);
    void handle_segment_headers(u64 id, size_t segment_index, u64 request_generation, HTTP::HeaderList const&, Optional<u32> response_code, Optional<String> const& reason_phrase, Requests::CacheState);
    void handle_segment_finished(u64 id, size_t segment_index, u64 request_generation, u64 delivered_size, Optional<Requests::NetworkError> const&);
    bool validate_range_response(u64 id, size_t segment_index, HTTP::HeaderList const&, Optional<u32> response_code);
    void append_segment_data(u64 id, size_t segment_index, ReadonlyBytes, Optional<u64> request_generation = {});
    static ErrorOr<void> write_segment_data(ActiveDownload&, Segment&, ReadonlyBytes);
    static void refresh_download_progress(Download&, ActiveDownload const&);
    static void sample_download_rate(Download&, ActiveDownload&);
    static void stop_segment_request(ActiveDownload&, size_t segment_index);

    void fail_or_pause_download(u64 id, String);

    enum class PersistUrgency : u8 {
        Throttled,
        Immediate,
    };
    void persist_download_snapshot(u64 id, PersistUrgency);
    void forget_persisted_download(u64 id);
    void restore_persisted_downloads();
    bool restore_persisted_download(DownloadRecord&);
    void remove_orphaned_temporary_files_once(ByteString const& directory);
    static void remove_orphaned_temporary_files(HashTable<ByteString> const& directories, HashTable<ByteString> const& temporary_paths_in_use);

    void maybe_split_download(u64 id);
    void start_segment_request(u64 id, size_t segment_index);
    bool retry_segment_request(u64 id, size_t segment_index, AK::Duration delay = {});
    void handle_rate_limited_segment(u64 id, size_t segment_index, HTTP::HeaderList const&);
    void abandon_segmentation(u64 id);
    void restart_download_from_zero(u64 id, String reason_if_exhausted);
    void maybe_finish_download(u64 id);
    void discard_active_download(u64 id);

    void notify_detached_downloads_changed();
    void cancel_pending_private_downloads();
    void notify_download_added(Download const&);
    void notify_download_updated(Download const&);
    void notify_download_removed(u64 id, IsPrivate);

    HashMap<u64, PendingDownload> m_pending_downloads;
    Vector<Download> m_downloads;
    HashMap<u64, NonnullOwnPtr<ActiveDownload>> m_active_downloads;
    HashMap<u64, RetryRequest> m_retry_requests;
    Vector<FileDownloaderObserver&> m_observers;
    DownloadStore* m_download_store { nullptr };
    HashTable<ByteString> m_directories_cleared_of_orphaned_temporary_files;
    u64 m_next_download_id { 0 };
};

class WEBVIEW_API FileDownloaderObserver {
public:
    FileDownloaderObserver();
    virtual ~FileDownloaderObserver();

    virtual void download_added(FileDownloader::Download const&) { }
    virtual void download_updated(FileDownloader::Download const&) { }
    virtual void detached_downloads_changed(bool) { }
    virtual void download_removed(u64, IsPrivate) { }

private:
    WeakPtr<FileDownloader> m_file_downloader;
};

}
