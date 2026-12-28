/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/ByteString.h>
#include <AK/Error.h>
#include <AK/Function.h>
#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/RefPtr.h>
#include <AK/String.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <AK/Weakable.h>
#include <LibCore/Forward.h>
#include <LibRequests/Forward.h>
#include <LibURL/URL.h>
#include <LibWebView/Export.h>
#include <LibWebView/FileDownloader.h>
#include <LibWebView/SystemDescription.h>

namespace WebView {

struct ReleaseArtifact {
    String name;
    URL::URL url;
    u64 size { 0 };
    ByteString sha256;
    Optional<URL::URL> attestation {};
};

struct AvailableUpdate {
    String version;
    Optional<URL::URL> release_notes;
    InstallMethod install_method { InstallMethod::Manual };
    Optional<ReleaseArtifact> artifact {};
};

enum class UpdateCheckTrigger : u8 {
    Automatic,
    UserInitiated,
    Debug,
};

struct UpdateCheckResult {
    enum class Kind : u8 {
        UpdateAvailable,
        UpToDate,
        NewerThanReleases,
        NoReleaseForSystem,
        DevelopmentBuild,
        Failed,
    };

    Kind kind { Kind::Failed };
    Optional<AvailableUpdate> update;
};

enum class UpdateDownloadResult : u8 {
    Ready,
    Failed,
    NotVerified,
};

#if defined(LADYBIRD_HAS_UPDATE_CHECK)

constexpr StringView RELEASES_FEED_URL = "https://download.ladybird.org/releases.json"sv;

WEBVIEW_API AK::Duration time_until_next_update_check(UnixDateTime last_check, UnixDateTime now, AK::Duration interval);
WEBVIEW_API String release_page_url(StringView version);
WEBVIEW_API ErrorOr<void> check_downloaded_artifact(ByteString const& path, u64 expected_size, StringView expected_sha256);
WEBVIEW_API ByteString attestation_path(ByteString const& artifact_path);
WEBVIEW_API ErrorOr<void> check_appimage(ByteString const& path, ByteString const& attestation_path, StringView version);
WEBVIEW_API void remove_old_artifacts(ByteString const& directory, UnixDateTime now);

class WEBVIEW_API UpdateChecker : public Weakable<UpdateChecker> {
    AK_MAKE_NONCOPYABLE(UpdateChecker);
    AK_MAKE_NONMOVABLE(UpdateChecker);

public:
    AK_ALLOC_WITH_KMALLOC;

    explicit UpdateChecker(ByteString state_path);
    ~UpdateChecker();

    void start();
    void settings_changed();
    void check(UpdateCheckTrigger);
    void skip_version(String const&);
    void download_update(String const& version);

    Function<void(UpdateCheckResult const&, UpdateCheckTrigger)> on_result;
    Function<void(String const& version, UpdateDownloadResult, ByteString path)> on_download_finished;

private:
    struct State {
        Optional<UnixDateTime> first_start;
        Optional<UnixDateTime> last_check;
        Optional<String> skipped_version;
    };

    State read_state() const;
    void write_state(State const&) const;
    Optional<UnixDateTime> last_check() const;
    UnixDateTime next_check_waits_from() const;

    void schedule();
    void check_if_due();
    void receive(ReadonlyBytes);
    void stop_request(Error);
    void finish(ErrorOr<StringView> payload);

    class DownloadObserver;
    struct UpdateDownload {
        String version;
        ReleaseArtifact artifact;
        ByteString path;
        bool is_attestation { false };
        u64 id { 0 };
    };
    void start_download(UpdateDownload);
    ByteString artifact_directory() const;
    void download_did_update(FileDownloader::Download const&);
    void attestation_did_download();
    void finish_download(String const& version, ErrorOr<ByteString> path, UpdateDownloadResult result_of_error = UpdateDownloadResult::Failed);

    ByteString m_state_path;
    bool m_started { false };
    Optional<UnixDateTime> m_first_start;
    Optional<UnixDateTime> m_last_check;
    UnixDateTime m_check_started;

    RefPtr<Core::Timer> m_timer;
    RefPtr<Core::Timer> m_timeout;
    RefPtr<Requests::Request> m_request;
    ByteBuffer m_payload;
    Vector<UpdateCheckTrigger> m_waiting_triggers;

    Optional<AvailableUpdate> m_newest_update;
    FileDownloader m_downloader;
    OwnPtr<DownloadObserver> m_download_observer;
    Optional<UpdateDownload> m_download;
    RefPtr<Core::Timer> m_download_timeout;
};

#endif

}
