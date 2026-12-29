/*
 * Copyright (c) 2026, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibCore/Timer.h>
#include <LibFileSystem/FileSystem.h>
#include <LibHTTP/HeaderList.h>
#include <LibRequests/Request.h>
#include <LibRequests/RequestClient.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/Loader/UserAgent.h>
#include <LibWebView/Application.h>
#include <LibWebView/DownloadStore.h>
#include <LibWebView/FetchController.h>
#include <LibWebView/FileDownloader.h>
#include <LibWebView/RequestServerManager.h>
#include <LibWebView/StringFFI.h>
#include <LibWebView/UIRequestSession.h>

#if defined(AK_OS_MACOS)
#    include <LibWebView/QuarantineMacOS.h>
#    include <sys/xattr.h>
#elif defined(AK_OS_WINDOWS)
#    include <LibWebView/ZoneIdentifierWindows.h>
#endif

namespace WebView {

Optional<AK::Duration> FileDownloader::Download::estimated_time_remaining() const
{
    if (!bytes_per_second.has_value() || *bytes_per_second == 0)
        return {};
    if (!total_size.has_value() || downloaded_size >= *total_size)
        return {};

    auto remaining_size = *total_size - downloaded_size;
    return AK::Duration::from_seconds(static_cast<i64>(remaining_size / *bytes_per_second));
}

Optional<double> FileDownloader::Download::progress() const
{
    if (!total_size.has_value() || *total_size == 0)
        return {};

    return static_cast<double>(min(downloaded_size, *total_size)) / static_cast<double>(*total_size);
}

static FFI::DownloadOptions download_options()
{
    auto const& settings = Application::settings();
    return {
        .maximum_connections = settings.config_variable_as_integer<u32>(ConfigVariableID::MaximumConnectionsPerDownload),
        .splits_without_validators = settings.config_variable_as_bool(ConfigVariableID::SplitDownloadsWithoutValidators),
        .restarts_stalled_connections = settings.config_variable_as_bool(ConfigVariableID::RestartStalledConnections),
    };
}

static FFI::MoveResult move_downloaded_file(FFI::FfiBytes from, FFI::FfiBytes to, bool may_replace, i32* error_code)
{
    auto result = may_replace
        ? FileSystem::move_file(string_view(to), string_view(from))
        : FileSystem::rename_without_replacing(string_view(to), string_view(from));
    if (!result.is_error())
        return FFI::MoveResult::Moved;
    // Rust expects a native error code. On Windows ERROR_NOT_SAME_DEVICE has the same
    // value as the C runtime's EEXIST, so only treat the latter as a name collision.
    auto const& error = result.error();
    if (!may_replace && error.is_errno() && error.code() == EEXIST)
        return FFI::MoveResult::DestinationExists;
    *error_code = error.is_errno() || error.is_windows_error() ? error.code() : EIO;
    return FFI::MoveResult::Failed;
}

static void mark_as_downloaded([[maybe_unused]] FFI::FfiBytes path, [[maybe_unused]] bool is_private)
{
#if defined(AK_OS_MACOS)
    // The quarantine event of a web download stays in a system log after the file is gone, which a private download must
    // not leave behind.
    ByteString path_string { string_view(path) };
    if (!is_private && mark_as_web_download(path_string))
        return;

    // Without a quarantine event the system tells the user that we created the file, but it does check the file. These
    // are the quarantine flags of a download, and the time of the download in hexadecimal seconds.
    auto quarantine = ByteString::formatted("0083;{:08x};Ladybird;", UnixDateTime::now().seconds_since_epoch());
    if (::setxattr(path_string.characters(), "com.apple.quarantine", quarantine.characters(), quarantine.length(), 0, 0) < 0)
        dbgln("Unable to quarantine a download: {}", Error::from_errno(errno));
#elif defined(AK_OS_WINDOWS)
    auto file = Core::File::open(string_view(path), Core::File::OpenMode::ReadWrite);
    if (auto result = file.is_error() ? file.release_error() : mark_as_from_internet_zone(*file.value()); result.is_error())
        dbgln("Unable to mark a download as coming from the internet zone: {}", result.error());
#endif
}

FileDownloader::FileDownloader()
{
    m_rust = FFI::webview_downloads_create({
        .context = this,
        .perform = [](void* context, FFI::DownloadAction const* action) { return static_cast<FileDownloader*>(context)->perform(*action); },
        .options = [](void*) { return download_options(); },
        .should_upgrade_to_https = [](void* context, u64 id, URL::FFI::RustUrl const* raw_url) {
            URL::URL url;
            url.set_from_rust(*raw_url);
            auto& transfer = static_cast<FileDownloader*>(context)->m_transfers.get(id).value();
            return transfer.request_session->should_upgrade_to_https(url); },
        .move_file = move_downloaded_file,
        .mark_as_downloaded = mark_as_downloaded,
        .try_remove_record = [](void* context, i64 id) { return static_cast<FileDownloader*>(context)->m_download_store->remove_download(id); },
    });
}

FileDownloader::~FileDownloader()
{
    FFI::webview_downloads_destroy(m_rust);
}

template<typename T>
static Optional<T> to_optional(T const* value)
{
    return value ? Optional<T> { *value } : OptionalNone {};
}

template<typename T>
static T const* to_nullable(Optional<T> const& value)
{
    return value.has_value() ? &value.value() : nullptr;
}

static FFI::FfiBytes optional_ffi_bytes(Optional<StringView> string)
{
    return string.has_value() ? ffi_bytes(*string) : FFI::FfiBytes { nullptr, 0 };
}

static FileDownloader::Download to_download(FFI::FfiDownload const& download)
{
    URL::URL url;
    url.set_from_rust(download.url);
    return {
        .id = download.id,
        .is_private = download.is_private ? IsPrivate::Yes : IsPrivate::No,
        .private_session_id = to_optional(download.private_session),
        .url = move(url),
        .destination = LexicalPath { string_view(download.destination) },
        .redirected_url = MUST(String::from_utf8(string_view(download.redirected_url))),
        .status = static_cast<FileDownloader::DownloadStatus>(download.status),
        .mime_type = MUST(String::from_utf8(string_view(download.mime_type))),
        .downloaded_size = download.downloaded_size,
        .total_size = to_optional(download.total_size),
        .error = download.error.data ? MUST(String::from_utf8(string_view(download.error))) : Optional<String> {},
        .http_error_status = to_optional(download.http_error_status),
        .failed_to_save = download.failed_to_save,
        .is_detached = download.is_detached,
        .can_resume = download.can_resume,
        .can_retry = download.can_retry,
        .bytes_per_second = to_optional(download.bytes_per_second),
        .is_waiting_to_retry = download.is_waiting_to_retry,
        .created_time = UnixDateTime::from_nanoseconds_since_epoch(download.created_time),
    };
}

FileDownloader::DownloadSource::DownloadSource(BrowsingSession& session)
    : is_private(session.is_private())
    , private_session(is_private == IsPrivate::Yes ? &session : nullptr)
{
}

FileDownloader::DownloadSource::DownloadSource(IsPrivate privacy)
    : is_private(privacy)
    , private_session(is_private == IsPrivate::Yes ? Application::private_session_if_open() : nullptr)
{
}

u64 FileDownloader::add_download(DownloadSource const& source, FFI::FfiNewDownload& download, URL::URL const& url, LexicalPath const& destination, Optional<DownloadRequestContext> request_context)
{
    auto const& session = source.private_session;
    auto session_id = session ? Optional<u64> { session->id() } : OptionalNone {};
    download.url = url.to_rust();
    download.destination = ffi_bytes(destination.string());
    download.is_private = source.is_private == IsPrivate::Yes;
    download.private_session = to_nullable(session_id);
    download.session_has_ended = session && session->browsing_has_ended();

    auto id = FFI::webview_downloads_add(m_rust, &download);
    m_transfers.set(id, {
                            .is_private = source.is_private,
                            .private_session = session ? Optional<WeakPtr<BrowsingSession>> { session->make_weak_ptr() } : OptionalNone {},
                            .detached_session = download.session_has_ended ? session : nullptr,
                            .request_session = make<UIRequestSession>(source.is_private, session.ptr()),
                            .request_context = move(request_context),
                            .on_response_finished = {},
                            .response_timing = {},
                        });
    return id;
}

u64 FileDownloader::start_download(DownloadSource const& source, URL::URL const& url, LexicalPath destination, Optional<u64> total_size, MayReplaceDestination may_replace_destination, StringView temporary_directory)
{
    FFI::FfiNewDownload download {};
    download.total_size = to_nullable(total_size);
    download.may_replace_destination = may_replace_destination == MayReplaceDestination::Yes;
    download.temporary_directory = ffi_bytes(temporary_directory);
    return add_download(source, download, url, destination);
}

u64 FileDownloader::add_failed_download(DownloadSource const& source, URL::URL const& url, LexicalPath destination, String error)
{
    FFI::FfiNewDownload download {};
    download.failure = ffi_bytes(error);
    return add_download(source, download, url, destination);
}

u64 FileDownloader::download_file(DownloadSource const& source, URL::URL const& url, LexicalPath destination, MayReplaceDestination may_replace_destination, HTTPResponsePolicy response_policy, StringView temporary_directory, RequestCredentials request_credentials)
{
    auto credentials = static_cast<FFI::DownloadCredentials>(request_credentials);
    FFI::FfiNewDownload download {};
    download.may_replace_destination = may_replace_destination == MayReplaceDestination::Yes;
    download.temporary_directory = ffi_bytes(temporary_directory);
    download.can_issue_own_requests = true;
    download.response_policy = static_cast<FFI::DownloadResponsePolicy>(response_policy);
    download.can_restart_from_zero = true;
    download.retry_credentials = &credentials;
    auto id = add_download(source, download, url, destination, DownloadRequestContext { url });
    FFI::webview_downloads_command(m_rust, FFI::DownloadCommand::Request, id);
    return id;
}

u64 FileDownloader::adopt_download(BrowsingSession& session, URL::URL const& url, LexicalPath destination, Optional<u64> total_size, DownloadRequestContext request_context, int request_server_client_id, u64 request_server_request_id, int owner_client_id, RefPtr<Requests::RequestClient> owner, MayIssueOwnRequests may_issue_own_requests, Optional<RequestCredentials> retry_credentials, ResponseFinished on_response_finished, MayReplaceDestination may_replace_destination)
{
    auto credentials = retry_credentials.map([](auto credentials) { return static_cast<FFI::DownloadCredentials>(credentials); });
    FFI::FfiNewDownload new_download {};
    new_download.total_size = to_nullable(total_size);
    new_download.may_replace_destination = may_replace_destination == MayReplaceDestination::Yes;
    new_download.can_issue_own_requests = may_issue_own_requests == MayIssueOwnRequests::Yes;
    new_download.retry_credentials = to_nullable(credentials);
    auto id = add_download(session, new_download, url, destination, move(request_context));

    if (auto download = this->download(id); download.has_value() && download->status == DownloadStatus::InProgress) {
        // The response lives in the RequestServer of its owner.
        RefPtr<Requests::Request> request;
        if (auto request_server = RequestServerManager::the().instance_for_client(owner_client_id); request_server && request_server->session() == &session)
            request = request_server->ui_client().adopt_request(request_server_client_id, request_server_request_id, Requests::RequestClient::TransferLease::No, owner_client_id);
        if (!request) {
            fail_download(id, "Unable to adopt request to download file"_string);
        } else if (auto request_id = FFI::webview_downloads_adopt_response(m_rust, id); request_id != 0) {
            m_transfers.get(id)->on_response_finished = move(on_response_finished);
            observe_request(id, request_id, request.release_nonnull(), move(owner));
            return id;
        }
    }
    if (on_response_finished)
        on_response_finished(0, nullptr, "Unable to adopt the download response"sv);
    return id;
}

bool FileDownloader::perform(FFI::DownloadAction const& action)
{
    using Tag = FFI::DownloadAction::Tag;

    switch (action.tag) {
    case Tag::StartRequest:
        start_request(action);
        break;
    case Tag::StopRequest:
        if (auto request = m_requests.take(action.stop_request._0); request.has_value())
            (*request)->stop();
        break;
    case Tag::ResumeBody:
        if (auto request = m_requests.get(action.resume_body._0); request.has_value())
            (*request)->resume_body_delivery();
        break;
    case Tag::WakeAfter: {
        auto [wake, milliseconds] = action.wake_after;
        if (milliseconds == 0) {
            Core::deferred_invoke([this, wake] { FFI::webview_downloads_did_wake(m_rust, wake); });
            break;
        }
        auto timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(milliseconds), [this, wake] {
            auto timer = m_timers.take(wake);
            FFI::webview_downloads_did_wake(m_rust, wake);
        });
        timer->start();
        m_timers.set(wake, move(timer));
        break;
    }
    case Tag::Added: {
        auto download = to_download(action.added._0);
        for (auto& observer : m_observers)
            observer.download_added(download);
        break;
    }
    case Tag::Updated: {
        auto download = to_download(action.updated._0);
        for (auto& observer : m_observers)
            observer.download_updated(download);
        break;
    }
    case Tag::Removed:
        for (auto& observer : m_observers)
            observer.download_removed(action.removed.download, action.removed.is_private ? IsPrivate::Yes : IsPrivate::No);
        break;
    case Tag::Ended: {
        auto const& ended = action.ended;
        auto transfer = m_transfers.get(ended.download);
        if (!transfer.has_value())
            break;
        // NB: This may be a call from the client that they hold.
        Core::deferred_invoke([request_session = move(transfer->request_session), detached_session = move(transfer->detached_session)] { });
        auto timing = ended.came_with_one_response ? move(transfer->response_timing) : OptionalNone {};
        if (auto on_response_finished = move(transfer->on_response_finished))
            on_response_finished(ended.downloaded_size, to_nullable(timing), ended.error.data ? string_view(ended.error) : Optional<StringView> {});
        break;
    }
    case Tag::Forgotten:
        m_transfers.remove(action.forgotten._0);
        break;
    case Tag::DetachedDownloadsChanged:
        notify_detached_downloads_changed();
        break;
    case Tag::SaveRecord: {
        // NB: Only a download that can make requests of its own is recorded.
        auto const& record = action.save_record._0;
        return m_download_store->save_download(record, m_transfers.get(record.id)->request_context->save());
    }
    case Tag::RemoveRecord:
        return m_download_store->remove_download(action.remove_record._0);
    }
    return true;
}

void FileDownloader::start_request(FFI::DownloadAction const& action)
{
    auto const& new_request = action.start_request;
    auto id = new_request.download;

    // FIXME: What other request headers should be set? Perhaps we want to use exactly the same request headers used to
    //        originally fetch the image in WebContent.
    auto headers = HTTP::HeaderList::create();
    headers->set({ "User-Agent"sv, Web::default_user_agent });
    if (new_request.range.data)
        headers->set({ "Range"sv, string_view(new_request.range) });
    if (new_request.if_range.data)
        headers->set({ "If-Range"sv, string_view(new_request.if_range) });

    auto& transfer = m_transfers.get(id).value();
    URL::URL url;
    url.set_from_rust(new_request.url);
    auto cache_mode = new_request.range.data ? HTTP::CacheMode::NoStore : HTTP::CacheMode::Default;
    auto credentials = new_request.includes_credentials ? HTTP::Cookie::IncludeCredentials::Yes : HTTP::Cookie::IncludeCredentials::No;
    auto request = transfer.request_session->start_request("GET"sv, url, *headers, {}, cache_mode, credentials, &*transfer.request_context, new_request.segment_index);
    if (!request) {
        fail_download(id, "Unable to start request to download file"_string);
        return;
    }
    observe_request(id, new_request.request, request.release_nonnull());
}

void FileDownloader::observe_request(u64 id, u64 request_id, NonnullRefPtr<Requests::Request> request, RefPtr<Requests::RequestClient> owner_of_adopted_response)
{
    m_requests.set(request_id, request);

    // Response data does not arrive in lockstep with response headers - it comes over its own pipe, which can be
    // ready before the headers message has been dispatched. Hold the body back until the response has been checked
    // over, so redirects and rejected ranges cannot write bytes that belong to a response we are about to discard.
    request->set_body_delivery_paused(true);

    // RequestServer drops a response whose owner disconnects, and the messages of two clients have no order. So the owner
    // stays connected until RequestServer has answered the adoption, or the request has ended.
    request->set_unbuffered_request_callbacks(
        [this, id, request_id, owner_of_adopted_response = move(owner_of_adopted_response)](NonnullRefPtr<HTTP::HeaderList> headers, Optional<u32> status, Optional<String> const& reason_phrase, Requests::CacheState cache_state) mutable {
            owner_of_adopted_response = nullptr;

            Vector<FFI::FfiHeader> lent_headers;
            lent_headers.ensure_capacity(headers->headers().size());
            for (auto const& header : *headers)
                lent_headers.unchecked_append({ ffi_bytes(header.name), ffi_bytes(header.value) });
            auto reason = reason_phrase.map([](auto const& reason) { return reason.bytes_as_string_view(); });
            FFI::webview_downloads_did_receive_headers(m_rust, id, request_id, lent_headers.data(), lent_headers.size(), to_nullable(status), optional_ffi_bytes(reason), cache_state == Requests::CacheState::NotCached);
        },
        [this, id, request_id](Requests::ResponseData data) {
            FFI::webview_downloads_did_receive_data(m_rust, id, request_id, ffi_bytes(StringView { data.bytes() }));
        },
        [](Core::ImmutableBytes) {
        },
        [this, id, request_id](u64 delivered_size, Requests::RequestTimingInfo const& timing, Optional<Requests::NetworkError> network_error) {
            auto request = m_requests.take(request_id);
            if (auto transfer = m_transfers.get(id); transfer.has_value() && request.has_value() && transfer->on_response_finished)
                transfer->response_timing = timing;
            auto error = network_error.map([](auto error) { return Requests::network_error_to_string(error); });
            FFI::webview_downloads_did_finish_request(m_rust, id, request_id, delivered_size, optional_ffi_bytes(error));
        });
}

void FileDownloader::add_pending_download(u64 id, PendingDownload pending)
{
    auto is_private = pending.session->is_private();
    m_pending_downloads.set(id, move(pending));
    if (is_private == IsPrivate::Yes)
        notify_detached_downloads_changed();
}

Optional<FileDownloader::PendingDownload> FileDownloader::pending_download(u64 id) const
{
    if (auto pending = m_pending_downloads.get(id); pending.has_value())
        return *pending;
    return {};
}

void FileDownloader::finish_pending_download(u64 id)
{
    auto pending = m_pending_downloads.take(id);
    if (pending.has_value() && pending->session->is_private() == IsPrivate::Yes)
        notify_detached_downloads_changed();
}

void FileDownloader::cancel_pending_private_downloads()
{
    for (auto id : m_pending_downloads.keys()) {
        auto pending = m_pending_downloads.get(id);
        if (!pending.has_value() || pending->session->is_private() == IsPrivate::No)
            continue;
        pending->controller->cancel();
        finish_pending_download(id);
    }
}

bool FileDownloader::has_detached_downloads() const
{
    return FFI::webview_downloads_has_detached(m_rust)
        || any_of(m_pending_downloads, [](auto const& entry) { return entry.value.session->is_private() == IsPrivate::Yes; });
}

void FileDownloader::append_download_data(u64 id, ReadonlyBytes bytes)
{
    FFI::webview_downloads_did_receive_data(m_rust, id, 0, ffi_bytes(StringView { bytes }));
}

void FileDownloader::finish_download(u64 id)
{
    FFI::webview_downloads_command(m_rust, FFI::DownloadCommand::Finish, id);
}

void FileDownloader::pause_download(u64 id)
{
    FFI::webview_downloads_command(m_rust, FFI::DownloadCommand::Pause, id);
}

void FileDownloader::resume_download(u64 id)
{
    FFI::webview_downloads_command(m_rust, FFI::DownloadCommand::Resume, id);
}

void FileDownloader::cancel_download(u64 id)
{
    FFI::webview_downloads_command(m_rust, FFI::DownloadCommand::Cancel, id);
}

void FileDownloader::remove_inactive_download(u64 id)
{
    FFI::webview_downloads_command(m_rust, FFI::DownloadCommand::RemoveInactive, id);
}

void FileDownloader::fail_download(u64 id, String error)
{
    FFI::webview_downloads_fail(m_rust, id, ffi_bytes(error));
}

void FileDownloader::retry_download(u64 id)
{
    if (auto download = this->download(id); !download.has_value() || !download->can_retry)
        return;

    auto& transfer = m_transfers.ensure(id);
    auto session = transfer.private_session.has_value() ? transfer.private_session->strong_ref() : nullptr;
    auto session_has_ended = transfer.private_session.has_value() && !session;
    if (!transfer.request_session && !session_has_ended)
        transfer.request_session = make<UIRequestSession>(transfer.is_private, session.ptr());
    transfer.request_context->start_over();
    FFI::webview_downloads_retry(m_rust, id, session_has_ended);
}

void FileDownloader::pause_active_downloads()
{
    FFI::webview_downloads_pause_all(m_rust);
}

void FileDownloader::cancel_unresumable_downloads()
{
    cancel_pending_private_downloads();
    FFI::webview_downloads_cancel_unresumable(m_rust);
}

void FileDownloader::discard_private_downloads(BrowsingSession* session)
{
    if (!session) {
        cancel_pending_private_downloads();
        FFI::webview_downloads_discard_private(m_rust, nullptr, false);
        return;
    }
    if (session->browsing_has_ended()) {
        for (auto& [_, transfer] : m_transfers) {
            if (transfer.request_session && transfer.private_session.has_value() && transfer.private_session->ptr() == session)
                transfer.detached_session = session;
        }
    }
    u64 session_id = session->id();
    FFI::webview_downloads_discard_private(m_rust, &session_id, session->browsing_has_ended());
}

void FileDownloader::prune_inactive_downloads(IsPrivate is_private)
{
    using Tag = FFI::DownloadHistoryScope::Tag;
    FFI::DownloadHistoryScope downloads {};
    downloads.tag = is_private == IsPrivate::Yes ? Tag::Private : Tag::Regular;
    if (!FFI::webview_downloads_remove_inactive_created_since(m_rust, UnixDateTime::earliest().nanoseconds_since_epoch(), downloads))
        Application::the().display_error_dialog("Could not clear all finished downloads from the list."sv);
}

bool FileDownloader::remove_inactive_downloads_created_since(UnixDateTime since, BrowsingDataScope scope)
{
    using Tag = FFI::DownloadHistoryScope::Tag;
    FFI::DownloadHistoryScope downloads {};
    if (scope.all_private_sessions)
        downloads.tag = Tag::All;
    else if (auto session = Application::private_session_if_open(); session && scope.includes(*session))
        downloads = { .tag = Tag::RegularAndPrivateSession, .regular_and_private_session = { .id = session->id() } };
    else
        downloads.tag = Tag::Regular;
    return FFI::webview_downloads_remove_inactive_created_since(m_rust, since.nanoseconds_since_epoch(), downloads);
}

void FileDownloader::adopt_download_store(Badge<Application>, DownloadStore& download_store)
{
    m_download_store = &download_store;
    HashMap<u64, DownloadRequestContext> request_contexts;
    download_store.for_each_resumable_download([&](auto const& record, auto const& request_context) {
        auto original_url = URL::Parser::basic_parse(string_view(record.display_url));
        auto current_url = URL::Parser::basic_parse(string_view(record.url));
        if (original_url.has_value() && current_url.has_value())
            request_contexts.set(record.id, DownloadRequestContext { request_context, original_url.release_value(), current_url.release_value() });
        FFI::webview_downloads_read_record(m_rust, &record);
    });
    FFI::webview_downloads_restore(m_rust, static_cast<u64>(download_store.maximum_download_id()));
    for (auto& [id, request_context] : request_contexts) {
        if (!download(id).has_value())
            continue;
        auto& transfer = m_transfers.ensure(id);
        transfer.request_session = make<UIRequestSession>(IsPrivate::No);
        transfer.request_context = move(request_context);
    }
}

static void append_download(void* context, FFI::FfiDownload const* download)
{
    static_cast<Vector<FileDownloader::Download>*>(context)->append(to_download(*download));
}

Vector<FileDownloader::Download> FileDownloader::downloads() const
{
    Vector<Download> downloads;
    FFI::webview_downloads_look_at(m_rust, nullptr, &downloads, append_download);
    return downloads;
}

Vector<FileDownloader::Download> FileDownloader::downloads_of_session(IsPrivate is_private) const
{
    Vector<Download> downloads;
    for (auto& download : this->downloads()) {
        if (!download.is_detached && download.is_private == is_private)
            downloads.append(move(download));
    }
    return downloads;
}

Optional<FileDownloader::Download> FileDownloader::download(u64 id) const
{
    Vector<Download> downloads;
    FFI::webview_downloads_look_at(m_rust, &id, &downloads, append_download);
    return downloads.is_empty() ? OptionalNone {} : Optional<Download> { downloads.take_first() };
}

Vector<FileDownloader::SegmentProgress> FileDownloader::segment_progress(u64 id) const
{
    Vector<SegmentProgress> segments;
    FFI::webview_downloads_segments(m_rust, id, &segments, [](void* context, u64 start_offset, u64 end_offset, u64 next_offset) {
        static_cast<Vector<SegmentProgress>*>(context)->append({ start_offset, end_offset, next_offset });
    });
    return segments;
}

LexicalPath FileDownloader::free_destination(ByteString const& directory, StringView name) const
{
    ByteString path;
    FFI::webview_downloads_free_destination(m_rust, ffi_bytes(directory), ffi_bytes(name), &path, set_byte_string);
    return LexicalPath { move(path) };
}

void FileDownloader::notify_detached_downloads_changed()
{
    auto still_downloading = has_detached_downloads();
    for (auto& observer : m_observers)
        observer.detached_downloads_changed(still_downloading);
}

void FileDownloader::add_observer(Badge<FileDownloaderObserver>, FileDownloaderObserver& observer)
{
    m_observers.append(observer);
}

void FileDownloader::remove_observer(Badge<FileDownloaderObserver>, FileDownloaderObserver& observer)
{
    auto was_removed = m_observers.remove_first_matching([&](auto const& candidate) {
        return &candidate == &observer;
    });
    VERIFY(was_removed);
}

FileDownloaderObserver::FileDownloaderObserver()
    : FileDownloaderObserver(Application::the().file_downloader())
{
}

FileDownloaderObserver::FileDownloaderObserver(FileDownloader& file_downloader)
    : m_file_downloader(file_downloader)
{
    m_file_downloader->add_observer({}, *this);
}

FileDownloaderObserver::~FileDownloaderObserver()
{
    if (m_file_downloader)
        m_file_downloader->remove_observer({}, *this);
}

}
