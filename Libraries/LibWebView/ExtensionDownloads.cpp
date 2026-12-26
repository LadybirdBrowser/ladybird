/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <AK/LexicalPath.h>
#include <AK/NeverDestroyed.h>
#include <LibCore/Promise.h>
#include <LibCore/System.h>
#include <LibFileSystem/FileSystem.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/Fetch/Infrastructure/DataURL.h>
#include <LibWebCommon/Loader/DownloadFilename.h>
#include <LibWebCommon/MimeSniff/MimeType.h>
#include <LibWebView/Application.h>
#include <LibWebView/BlobURLStore.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionDownloads.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/FileDownloader.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

#if !defined(AK_OS_WINDOWS)
#    include <sys/stat.h>
#endif

namespace WebView::ExtensionDownloads {

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/downloads/InterruptReason
static StringView interruption_reason(FileDownloader::Download const& download)
{
    if (download.failed_to_save || !download.url.scheme().is_one_of("http"sv, "https"sv))
        return "FILE_FAILED"sv;
    if (!download.http_error_status.has_value())
        return "NETWORK_FAILED"sv;
    switch (*download.http_error_status) {
    case 204:
    case 205:
    case 404:
        return "SERVER_BAD_CONTENT"sv;
    case 402:
    case 407:
        return "SERVER_UNAUTHORIZED"sv;
    case 403:
        return "SERVER_FORBIDDEN"sv;
    default:
        return "SERVER_FAILED"sv;
    }
}

// Tells the extensions of the downloads they started, as the file downloader tells of them.
class Observer final : public FileDownloaderObserver {
public:
    static Observer& the()
    {
        static NeverDestroyed<Observer> observer;
        return *observer;
    }

    // The extension, by its UUID, of each download that one started.
    HashMap<u64, String> extensions_of_downloads;

    void report(FileDownloader::Download const& download)
    {
        auto uuid = extensions_of_downloads.get(download.id);
        if (!uuid.has_value())
            return;
        auto extension = Application::extension_registry().find_by_uuid(*uuid);
        if (!extension || !extension->is_loaded()) {
            extensions_of_downloads.remove(download.id);
            return;
        }
        auto state = Extension::DownloadState::InProgress;
        StringView error;
        switch (download.status) {
        case FileDownloader::DownloadStatus::InProgress:
            break;
        case FileDownloader::DownloadStatus::Paused:
            state = Extension::DownloadState::Paused;
            break;
        case FileDownloader::DownloadStatus::Completed:
            state = Extension::DownloadState::Complete;
            break;
        case FileDownloader::DownloadStatus::Canceled:
            state = Extension::DownloadState::Interrupted;
            error = "USER_CANCELED"sv;
            break;
        case FileDownloader::DownloadStatus::Failed:
            state = Extension::DownloadState::Interrupted;
            error = interruption_reason(download);
            break;
        }
        auto delta = extension->download_changed(download.id, state, error, download.destination.string(), download.mime_type, download.redirected_url, download.downloaded_size, download.total_size);
        if (delta.has_value())
            fire(*extension, "downloads.onChanged"_string, MUST(String::formatted("[{}]", *delta)));
    }

    static void fire(Extension const& extension, String const& event_name, String const& arguments_json)
    {
        WebContentPage::for_each_extension_document(extension, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) { page.async_deliver_extension_event(document_id, {}, 0, event_name, arguments_json); }, WebContentPage::IncludeDocumentsToCommit::Yes);
    }

    void erased(u64 id)
    {
        auto uuid = extensions_of_downloads.take(id);
        if (!uuid.has_value())
            return;
        if (auto extension = Application::extension_registry().find_by_uuid(*uuid); extension && extension->download_erased(id))
            fire(*extension, "downloads.onErased"_string, MUST(String::formatted("[{}]", id)));
    }

private:
    virtual void download_updated(FileDownloader::Download const& download) override { report(download); }
    virtual void download_removed(u64 id, IsPrivate) override { erased(id); }
};

// Whether a regular file is at the path, without following a link there.
static bool file_exists(StringView path)
{
#if !defined(AK_OS_WINDOWS)
    auto stat = Core::System::lstat(path);
    return !stat.is_error() && S_ISREG(stat.value().st_mode);
#else
    return FileSystem::exists(path) && !FileSystem::is_link(path) && !FileSystem::is_directory(path);
#endif
}

// The call gets its ID before the file downloader reports progress.
static void start(WebContentPage& page, Extension const& extension, ExtensionAPIReply const& reply, URL::URL const& url, LexicalPath const& path, FileDownloader::MayReplaceDestination may_replace_destination, FileDownloader::HTTPResponsePolicy response_policy, BrowsingSession& session, StringView temporary_directory = {})
{
    // NB: Rust allowed a private download only for an extension that runs in private windows, and the session that it
    //     goes to must still be there.
    Optional<u64> private_session_id;
    if (session.is_private() == IsPrivate::Yes) {
        if (!extension.may_run_in(IsPrivate::Yes) || !session.may_start_download()) {
            reply("private browsing access not allowed"_string, {});
            return;
        }
        private_session_id = session.id();
    }
    auto& file_downloader = Application::the().file_downloader();
    auto respond_error = [&](StringView error) {
        reply(MUST(String::from_utf8(error)), {});
    };

    // NB: The bytes of a blob URL are those that the Hub keeps for it, and only a blob URL of the extension is read.
    Optional<ReadonlyBytes> bytes;
    String mime_type;
    Optional<Web::FileAPI::SerializedBlobURLEntry> blob_entry;
    Optional<Web::Fetch::Infrastructure::DataURL> data_url;
    if (url.scheme() == "blob"sv) {
        auto* store = page.client().session().blob_url_store.ptr();
        if (store)
            blob_entry = store->resolve(Utf16String::from_utf8(url.serialize(URL::ExcludeFragment::Yes)), {});
        auto const* blob = blob_entry.has_value() ? blob_entry->object.get_pointer<Web::FileAPI::SerializedBlobURLEntry::Blob>() : nullptr;
        if (!blob || !blob_entry->origin.is_same_origin(extension.base_url().origin())) {
            respond_error("Access denied for URL"sv);
            return;
        }
        bytes = blob->data.bytes();
        if (auto parsed = Web::MimeSniff::MimeType::parse(blob->type); parsed.has_value())
            mime_type = parsed->essence();
    } else if (url.scheme() == "data"sv) {
        auto processed = Web::Fetch::Infrastructure::process_data_url(url);
        if (processed.is_error()) {
            respond_error("The data URL could not be read"sv);
            return;
        }
        data_url = processed.release_value();
        bytes = data_url->body.bytes();
        mime_type = data_url->mime_type.essence();
    }

    auto id = bytes.has_value()
        ? file_downloader.start_download(session, url, path, bytes->size(), may_replace_destination, temporary_directory)
        : file_downloader.download_file(session, url, path, may_replace_destination, response_policy, temporary_directory);
    auto download = file_downloader.download(id);
    if (!download.has_value()) {
        respond_error("The download could not be started"sv);
        return;
    }

    auto& observer = Observer::the();
    observer.extensions_of_downloads.set(id, extension.uuid());
    Vector<u64> evicted_ids;
    if (auto item = extension.download_created(id, url.serialize(), download->destination.string(), mime_type, download->total_size, private_session_id, evicted_ids); item.has_value())
        Observer::fire(extension, "downloads.onCreated"_string, MUST(String::formatted("[{}]", *item)));
    for (auto evicted_id : evicted_ids)
        observer.extensions_of_downloads.remove(evicted_id);
    reply({}, String::number(id));
    observer.report(*download);

    if (bytes.has_value() && download->status == FileDownloader::DownloadStatus::InProgress) {
        file_downloader.append_download_data(id, *bytes);
        file_downloader.finish_download(id);
    }
}

void handle_request(WebContentPage& page, Extension const& extension, ExtensionAPIReply reply, StringView function_name, StringView arguments_json)
{
    auto respond_error = [&](String error) {
        reply(move(error), {});
    };
    if (!page.client().session().may_start_download()) {
        respond_error("The browsing session has ended"_string);
        return;
    }
    auto answer = extension.handle_downloads_request(function_name, arguments_json, file_exists);
    switch (answer.kind) {
    case ExtensionDownloadsAnswer::Kind::Result:
        reply({}, move(answer.value));
        return;
    case ExtensionDownloadsAnswer::Kind::Error:
        respond_error(move(answer.value));
        return;
    case ExtensionDownloadsAnswer::Kind::Pause:
    case ExtensionDownloadsAnswer::Kind::Resume: {
        auto id = answer.value.to_number<u64>().value();
        auto& downloader = Application::the().file_downloader();
        if (answer.kind == ExtensionDownloadsAnswer::Kind::Pause) {
            // The downloader can only pause once a server has supplied a validator for range requests.
            auto download = downloader.download(id);
            if (!download.has_value() || !download->can_resume) {
                respond_error(MUST(String::formatted("Download {} cannot be paused", id)));
                return;
            }
            downloader.pause_download(id);
        } else {
            downloader.resume_download(id);
            // Reopening the partial file can fail before the downloader issues a request.
            using Status = FileDownloader::DownloadStatus;
            auto download = downloader.download(id);
            if (!download.has_value() || (download->status != Status::InProgress && download->status != Status::Completed)) {
                respond_error(MUST(String::formatted("Download {} cannot be resumed", id)));
                return;
            }
        }
        reply({}, {});
        return;
    }
    case ExtensionDownloadsAnswer::Kind::Cancel: {
        auto id = answer.value.to_number<u64>();
        if (id.has_value())
            Application::the().file_downloader().cancel_download(*id);
        reply({}, {});
        return;
    }
    case ExtensionDownloadsAnswer::Kind::Erase: {
        auto& file_downloader = Application::the().file_downloader();
        auto ids = MUST(JsonValue::from_string(answer.value));
        ids.as_array().for_each([&](JsonValue const& value) {
            auto id = value.get_integer<u64>();
            if (!id.has_value())
                return;
            auto download = file_downloader.download(*id);
            // NB: A download that ended leaves the downloads list of the browser too, as in other browsers.
            if (download.has_value() && !FileDownloader::status_is_active(download->status))
                file_downloader.remove_inactive_download(*id);
            Observer::the().erased(*id);
        });
        reply({}, move(answer.value));
        return;
    }
    case ExtensionDownloadsAnswer::Kind::Start:
        break;
    }

    auto request = MUST(JsonValue::from_string(answer.value)).as_object();
    auto response_policy = request.get_bool("allowHttpErrors"sv).value_or(false)
        ? FileDownloader::HTTPResponsePolicy::AllowErrors
        : FileDownloader::HTTPResponsePolicy::RequireContent;
    auto is_private = request.get_bool("incognito"sv).value_or(false) ? IsPrivate::Yes : IsPrivate::No;
    auto url = URL::Parser::basic_parse(request.get_string("url"sv).value_or({}));
    if (!url.has_value()) {
        if (answer.save_as)
            (void)extension.download_save_as_ended();
        respond_error("Invalid URL"_string);
        return;
    }
    auto file_name = request.get_string("filename"sv).value().to_byte_string();

    RefPtr<BrowsingSession> session = is_private == IsPrivate::Yes ? Application::private_session_if_open() : RefPtr { Application::default_session() };
    if (!session) {
        if (answer.save_as)
            (void)extension.download_save_as_ended();
        respond_error("private browsing access not allowed"_string);
        return;
    }

    // Only an explicit filename may contain directories. Rust checked each component. With saveAs
    // the user picks the directory, so suggest just the final component of the name.
    if (file_name.contains('/')) {
        LexicalPath relative { file_name };
        file_name = relative.basename();
        if (!answer.save_as) {
            auto directory = Application::the().default_download_directory();
            if (directory.is_error()) {
                respond_error("The downloads directory is not available"_string);
                return;
            }
            auto path = LexicalPath::join(directory.value(), relative.dirname(), Web::sanitize_suggested_download_filename(file_name));
            start(page, extension, reply, *url, path, FileDownloader::MayReplaceDestination::No, response_policy, *session, directory.value());
            return;
        }
    }

    // NB: With saveAs, the user picks where the file goes, as for a page's "Save As". The page, its process or the
    //     extension may be gone once the user chose.
    if (answer.save_as) {
        struct SaveAs : RefCounted<SaveAs> {
            explicit SaveAs(ExtensionAPIReply reply)
                : reply(move(reply))
            {
            }
            ExtensionAPIReply reply;
        };
        auto save = adopt_ref(*new SaveAs(move(reply)));
        auto promise = Application::the().path_for_downloaded_file(file_name);
        promise->when_resolved([save, page = NonnullRefPtr { page }, extension = NonnullRefPtr { extension }, url = *url, response_policy, weak_session = session->make_weak_ptr()](LexicalPath const& path) {
            if (!extension->is_loaded()) {
                save->reply("The extension is not loaded"_string, {});
                return;
            }
            if (!extension->download_save_as_ended()) {
                save->reply("Too many downloads are in progress"_string, {});
                return;
            }
            if (!page->is_open())
                return;
            auto session = weak_session.strong_ref();
            if (!session) {
                save->reply("The browsing session has ended"_string, {});
                return;
            }
            // A file at a path the user chose was there when the user chose to replace it.
            auto may_replace_destination = FileSystem::exists(path.string()) ? FileDownloader::MayReplaceDestination::Yes : FileDownloader::MayReplaceDestination::No;
            start(*page, *extension, save->reply, url, path, may_replace_destination, response_policy, *session);
        });
        promise->when_rejected([save, extension = NonnullRefPtr { extension }](Error const&) {
            if (extension->is_loaded())
                (void)extension->download_save_as_ended();
            save->reply("Download canceled by the user"_string, {});
        });
        return;
    }

    auto path = Application::the().default_path_for_downloaded_file(file_name);
    if (path.is_error()) {
        respond_error("The downloads directory is not available"_string);
        return;
    }
    start(page, extension, reply, *url, path.release_value(), FileDownloader::MayReplaceDestination::No, response_policy, *session);
}

void private_session_did_end(u64 private_session_id)
{
    if (!Application::has_extension_registry())
        return;
    auto& observer = Observer::the();
    for (auto const& extension : Application::extension_registry().extensions()) {
        for (auto id : extension->forget_private_downloads(private_session_id)) {
            observer.extensions_of_downloads.remove(id);
            Observer::fire(*extension, "downloads.onErased"_string, MUST(String::formatted("[{}]", id)));
        }
    }
}

void extension_did_unload(String const& extension_uuid)
{
    Observer::the().extensions_of_downloads.remove_all_matching([&](u64, String const& uuid) {
        return uuid == extension_uuid;
    });
}

}
