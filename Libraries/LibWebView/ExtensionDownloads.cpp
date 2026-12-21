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
        case FileDownloader::DownloadStatus::Paused:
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
            error = download.url.scheme().is_one_of("http"sv, "https"sv) ? "NETWORK_FAILED"sv : "FILE_FAILED"sv;
            break;
        }
        auto delta = extension->download_changed(download.id, state, error, download.destination.string(), download.downloaded_size, download.total_size);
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

static void respond_with(WebContentPage& page, Web::HTML::CrossProcessId document_id, u64 request_id, ErrorOr<String> result)
{
    if (!page.is_open())
        return;
    if (result.is_error())
        page.async_deliver_extension_api_response(document_id, {}, request_id, MUST(String::formatted("{}", result.error())), {});
    else
        page.async_deliver_extension_api_response(document_id, {}, request_id, {}, result.release_value());
}

// Starts the download of the URL to the path, and answers the call with its ID before the file downloader tells of its
// progress.
static void start(WebContentPage& page, Extension const& extension, Web::HTML::CrossProcessId document_id, u64 request_id, URL::URL const& url, LexicalPath const& path, FileDownloader::MayReplaceDestination may_replace_destination, BrowsingSession& session)
{
    // NB: Rust allowed a private download only for an extension that runs in private windows, and the session that it
    //     goes to must still be there.
    Optional<u64> private_session_id;
    if (session.is_private() == IsPrivate::Yes) {
        if (!extension.may_run_in(IsPrivate::Yes) || !session.may_start_download()) {
            respond_with(page, document_id, request_id, Error::from_string_view("private browsing access not allowed"sv));
            return;
        }
        private_session_id = session.id();
    }
    auto& file_downloader = Application::the().file_downloader();
    auto respond_error = [&](StringView error) {
        respond_with(page, document_id, request_id, Error::from_string_view(error));
    };

    // NB: The bytes of a blob URL are those that the Hub keeps for it, and only a blob URL of the extension is read.
    Optional<ReadonlyBytes> bytes;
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
    } else if (url.scheme() == "data"sv) {
        auto processed = Web::Fetch::Infrastructure::process_data_url(url);
        if (processed.is_error()) {
            respond_error("The data URL could not be read"sv);
            return;
        }
        data_url = processed.release_value();
        bytes = data_url->body.bytes();
    }

    auto id = bytes.has_value()
        ? file_downloader.start_download(session, url, path, bytes->size(), may_replace_destination)
        : file_downloader.download_file(session, url, path, may_replace_destination);
    auto download = file_downloader.download(id);
    if (!download.has_value()) {
        respond_error("The download could not be started"sv);
        return;
    }

    auto& observer = Observer::the();
    observer.extensions_of_downloads.set(id, extension.uuid());
    Vector<u64> evicted_ids;
    if (auto item = extension.download_created(id, url.serialize(), download->destination.string(), download->total_size, private_session_id, evicted_ids); item.has_value())
        Observer::fire(extension, "downloads.onCreated"_string, MUST(String::formatted("[{}]", *item)));
    for (auto evicted_id : evicted_ids)
        observer.extensions_of_downloads.remove(evicted_id);
    respond_with(page, document_id, request_id, String::number(id));
    observer.report(*download);

    if (bytes.has_value() && download->status == FileDownloader::DownloadStatus::InProgress) {
        file_downloader.append_download_data(id, *bytes);
        file_downloader.finish_download(id);
    }
}

void handle_request(WebContentPage& page, Extension const& extension, Web::HTML::CrossProcessId document_id, u64 request_id, StringView function_name, StringView arguments_json)
{
    auto respond_error = [&](String error) {
        page.async_deliver_extension_api_response(document_id, {}, request_id, move(error), {});
    };
    if (!page.client().session().may_start_download()) {
        respond_error("The browsing session has ended"_string);
        return;
    }
    auto answer = extension.handle_downloads_request(function_name, arguments_json, file_exists);
    switch (answer.kind) {
    case ExtensionDownloadsAnswer::Kind::Result:
        page.async_deliver_extension_api_response(document_id, {}, request_id, {}, move(answer.value));
        return;
    case ExtensionDownloadsAnswer::Kind::Error:
        respond_error(move(answer.value));
        return;
    case ExtensionDownloadsAnswer::Kind::Cancel: {
        auto id = answer.value.to_number<u64>();
        if (id.has_value())
            Application::the().file_downloader().cancel_download(*id);
        page.async_deliver_extension_api_response(document_id, {}, request_id, {}, {});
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
        page.async_deliver_extension_api_response(document_id, {}, request_id, {}, move(answer.value));
        return;
    }
    case ExtensionDownloadsAnswer::Kind::Start:
        break;
    }

    auto request = MUST(JsonValue::from_string(answer.value)).as_object();
    auto is_private = request.get_bool("incognito"sv).value_or(false) ? IsPrivate::Yes : IsPrivate::No;
    auto url = URL::Parser::basic_parse(request.get_string("url"sv).value_or({}));
    if (!url.has_value()) {
        if (answer.save_as)
            (void)extension.download_save_as_ended();
        respond_error("Invalid URL"_string);
        return;
    }
    // NB: Without a name, the file is named after the URL as a page's download is.
    auto filename = request.get_string("filename"sv);
    auto file_name = filename.has_value()
        ? filename->to_byte_string()
        : Web::sanitize_suggested_download_filename(url->has_an_opaque_path() ? ByteString {} : url->basename()).to_byte_string();

    RefPtr<BrowsingSession> session = is_private == IsPrivate::Yes ? Application::private_session_if_open() : RefPtr { Application::default_session() };
    if (!session) {
        if (answer.save_as)
            (void)extension.download_save_as_ended();
        respond_error("private browsing access not allowed"_string);
        return;
    }

    // NB: With saveAs, the user picks where the file goes, as for a page's "Save As". The page, its process or the
    //     extension may be gone once the user chose.
    if (answer.save_as) {
        Application::the().path_for_downloaded_file(file_name)->when_resolved([page = NonnullRefPtr { page }, extension = NonnullRefPtr { extension }, document_id, request_id, url = *url, weak_session = session->make_weak_ptr()](LexicalPath const& path) {
                                                                  // NB: A page of the extension can outlive its unload, as a frame in a tab.
                                                                  if (!extension->is_loaded()) {
                                                                      respond_with(*page, document_id, request_id, Error::from_string_view("The extension is not loaded"sv));
                                                                      return;
                                                                  }
                                                                  if (!extension->download_save_as_ended()) {
                                                                      respond_with(*page, document_id, request_id, Error::from_string_view("Too many downloads are in progress"sv));
                                                                      return;
                                                                  }
                                                                  if (!page->is_open())
                                                                      return;
                                                                  auto session = weak_session.strong_ref();
                                                                  if (!session) {
                                                                      respond_with(*page, document_id, request_id, Error::from_string_view("The browsing session has ended"sv));
                                                                      return;
                                                                  }
                                                                  // NB: A file at a path the user chose was there when the user chose to replace it.
                                                                  auto may_replace_destination = FileSystem::exists(path.string()) ? FileDownloader::MayReplaceDestination::Yes : FileDownloader::MayReplaceDestination::No;
                                                                  start(*page, *extension, document_id, request_id, url, path, may_replace_destination, *session);
                                                              })
            .when_rejected([page = NonnullRefPtr { page }, extension = NonnullRefPtr { extension }, document_id, request_id](Error const&) {
                if (extension->is_loaded())
                    (void)extension->download_save_as_ended();
                respond_with(*page, document_id, request_id, Error::from_string_view("Download canceled by the user"sv));
            });
        return;
    }

    auto path = Application::the().default_path_for_downloaded_file(file_name);
    if (path.is_error()) {
        respond_error("The downloads directory is not available"_string);
        return;
    }
    start(page, extension, document_id, request_id, *url, path.release_value(), FileDownloader::MayReplaceDestination::No, *session);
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
