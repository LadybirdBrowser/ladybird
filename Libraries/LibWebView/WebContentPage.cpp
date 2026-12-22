/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Debug.h>
#include <AK/HashMap.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <AK/Random.h>
#include <AK/ScopeGuard.h>
#include <LibCore/ElapsedTimer.h>
#include <LibCore/EventLoop.h>
#include <LibCore/StatsLog.h>
#include <LibCore/Timer.h>
#include <LibFetch/Fetch/Engine/WholeBodyRead.h>
#include <LibFetch/HTML/Scripting/RemoteEnvironmentSettings.h>
#include <LibHTTP/ContentDisposition.h>
#include <LibHTTP/Cookie/ParsedCookie.h>
#include <LibHTTP/Method.h>
#include <LibWakeLock/SystemSleepInhibitor.h>
#include <LibWebCommon/Geolocation/GeolocationPositionErrorCode.h>
#include <LibWebCommon/HTML/BrowsingContext.h>
#include <LibWebCommon/HTML/PolicyContainers.h>
#include <LibWebCommon/HTML/URLRewriting.h>
#include <LibWebCommon/Loader/DownloadFilename.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebCommon/SecureContexts/AbstractOperations.h>
#include <LibWebCommon/WebDriver/Error.h>
#include <LibWebView/Application.h>
#include <LibWebView/AuthenticatorManager.h>
#include <LibWebView/BlobURLStore.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CanonicalBrowsingContext.h>
#include <LibWebView/CanonicalBrowsingContextGroup.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/CaptureAuthorizer.h>
#include <LibWebView/CookieJar.h>
#include <LibWebView/DisplayCaptureManager.h>
#include <LibWebView/ExtensionActions.h>
#include <LibWebView/ExtensionBackgroundPage.h>
#include <LibWebView/ExtensionContentScripts.h>
#include <LibWebView/ExtensionCookies.h>
#include <LibWebView/ExtensionDownloads.h>
#include <LibWebView/ExtensionIdentity.h>
#include <LibWebView/ExtensionMenus.h>
#include <LibWebView/ExtensionPlaces.h>
#include <LibWebView/ExtensionPorts.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/ExtensionWebNavigation.h>
#include <LibWebView/ExtensionWebRequests.h>
#include <LibWebView/FileSystemStore.h>
#include <LibWebView/GamepadManager.h>
#include <LibWebView/IndexedDBRegistry.h>
#include <LibWebView/NavigationLoader.h>
#include <LibWebView/NavigationRequest.h>
#include <LibWebView/NotificationManager.h>
#include <LibWebView/PageTranslation.h>
#include <LibWebView/PermissionManager.h>
#include <LibWebView/PictureInPictureManager.h>
#include <LibWebView/ProcessResponsiveness.h>
#include <LibWebView/RecordingNotificationBackend.h>
#include <LibWebView/RequestServerManager.h>
#include <LibWebView/ServiceWorkerRegistry.h>
#include <LibWebView/StorageAreaRegistry.h>
#include <LibWebView/StorageJar.h>
#include <LibWebView/URL.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>
#include <LibWebView/WebContentTestClient.h>
#include <LibWebView/WebDriverBiDi.h>
#include <LibWebView/WebUI.h>
#include <LibWebView/WorkerAgentManager.h>

namespace WebView {

// Audible pages with the same reason share an inhibition, so that the desktop lists each site once.
class SharedSystemSleepInhibitor : public RefCounted<SharedSystemSleepInhibitor> {
public:
    AK_ALLOC_WITH_KMALLOC;

    static NonnullRefPtr<SharedSystemSleepInhibitor> for_reason(ByteString const& reason)
    {
        if (auto existing = inhibitors().get(reason); existing.has_value())
            return *existing.value();
        auto shared = adopt_ref(*new SharedSystemSleepInhibitor(reason));
        inhibitors().set(reason, shared.ptr());
        return shared;
    }

    ~SharedSystemSleepInhibitor() { inhibitors().remove(m_reason); }

private:
    explicit SharedSystemSleepInhibitor(ByteString const& reason)
        : m_reason(reason)
        , m_inhibitor(WakeLock::SystemSleepInhibitor::create(reason))
    {
    }

    static HashMap<ByteString, SharedSystemSleepInhibitor*>& inhibitors()
    {
        static auto* inhibitors = new HashMap<ByteString, SharedSystemSleepInhibitor*>;
        return *inhibitors;
    }

    ByteString m_reason;
    WakeLock::SystemSleepInhibitor m_inhibitor;
};

static JsonObject parse_json(StringView json, StringView name)
{
    auto parsed_tree = JsonValue::from_string(json);
    if (parsed_tree.is_error()) {
        dbgln("Unable to parse {}: {}", name, parsed_tree.error());
        return {};
    }

    if (!parsed_tree.value().is_object()) {
        dbgln("Expected {} to be an object: {}", name, parsed_tree.value());
        return {};
    }

    return move(parsed_tree.release_value().as_object());
}

static JsonArray parse_json_array(StringView json, StringView name)
{
    auto parsed_tree = JsonValue::from_string(json);
    if (parsed_tree.is_error()) {
        dbgln("Unable to parse {}: {}", name, parsed_tree.error());
        return {};
    }

    if (!parsed_tree.value().is_array()) {
        dbgln("Expected {} to be an array: {}", name, parsed_tree.value());
        return {};
    }

    return move(parsed_tree.release_value().as_array());
}

static Optional<JsonObject> parse_optional_json_object(StringView json, StringView name)
{
    auto parsed_tree = JsonValue::from_string(json);
    if (parsed_tree.is_error()) {
        dbgln("Unable to parse {}: {}", name, parsed_tree.error());
        return {};
    }

    if (parsed_tree.value().is_null())
        return {};

    if (!parsed_tree.value().is_object()) {
        dbgln("Expected {} to be an object or null: {}", name, parsed_tree.value());
        return {};
    }

    return move(parsed_tree.release_value().as_object());
}

static ErrorOr<Vector<DevTools::DevToolsDelegate::StorageItem>> parse_storage_items(String const& storage_items)
{
    auto parsed_items = JsonValue::from_string(storage_items);
    if (parsed_items.is_error())
        return Error::from_string_literal("Unable to parse storage items");

    if (!parsed_items.value().is_array())
        return Error::from_string_literal("Expected storage items to be an array");

    Vector<DevTools::DevToolsDelegate::StorageItem> items;
    parsed_items.value().as_array().for_each([&](auto const& item) {
        if (!item.is_object())
            return;

        auto name = item.as_object().get_string("name"sv);
        auto value = item.as_object().get_string("value"sv);
        if (!name.has_value() || !value.has_value())
            return;

        items.append({ name.release_value(), value.release_value() });
    });
    return items;
}

static Optional<LexicalPath> choose_download_destination_or_report_error(URL::URL const& url, ByteString const& suggested_filename)
{
    auto destination = Application::the().default_path_for_downloaded_file(suggested_filename);
    if (destination.is_error()) {
        if (!destination.error().is_errno() || destination.error().code() != ECANCELED)
            Application::the().display_error_dialog(ByteString::formatted("Unable to download {}: {}", url, destination.error()));
        return {};
    }

    return destination.release_value();
}

static bool is_download_in_progress(FileDownloader const& file_downloader, u64 download_id)
{
    auto download = file_downloader.download(download_id);
    return download.has_value() && download->status == FileDownloader::DownloadStatus::InProgress;
}

using DownloadBody = Variant<ReadonlyBytes, NavigationLoader::ResponseBodyForDownload, NonnullRefPtr<ServiceWorkerNavigationBody>>;

// https://html.spec.whatwg.org/multipage/links.html#handle-as-a-download
// Returns whether a download adopted the response body that RequestServer holds.
static bool handle_as_a_download(BrowsingSession& session, URL::URL const& response_url, HTTP::HeaderList const& header_list, DownloadBody const& body, Optional<ByteString> const& proposed_filename, Optional<URL::Origin> const& interface_origin, FileDownloader::MayIssueOwnRequests may_issue_own_requests, Optional<FileDownloader::RequestCredentials> retry_credentials, FileDownloader::ResponseFinished report_download_finished)
{
    // 1. Let suggestedFilename be the result of getting the suggested filename for response.
    auto suggested_filename = Web::suggested_download_filename(response_url, header_list, proposed_filename, interface_origin);

    // 2. Let download behavior be the result of WebDriver BiDi download will begin with navigable and a new WebDriver
    //    BiDi navigation status whose id is navigationId, status is "pending", url is response's URL, suggestedFilename
    //    is suggestedFilename, and downloadResponse is response.
    // 3. If download behavior is not null and download behavior's allowed is false:
    //    1. Invoke WebDriver BiDi download end with navigable and a new WebDriver BiDi navigation status whose id is
    //       navigationId, status is "canceled", url is response's URL, and downloadResponse is response.
    //    2. Return.
    // 4. If download behavior is not null, let destinationFolder be download behavior's destinationFolder.
    // FIXME: Invoke WebDriver BiDi download will begin and download end.

    // 5. Run these steps in parallel:
    //    1. Run implementation-defined steps to save response for later use. If destinationFolder is not null, the user
    //       agent should save the file to that path. If the user agent needs a filename, the user agent should use the
    //       suggestedFilename.
    auto destination = choose_download_destination_or_report_error(response_url, suggested_filename);
    if (!destination.has_value()) {
        report_download_finished(0, nullptr, "Download destination was not selected"sv);
        return false;
    }
    auto& file_downloader = Application::the().file_downloader();
    if (auto const* bytes = body.get_pointer<ReadonlyBytes>()) {
        auto download_id = file_downloader.start_download(session, response_url, destination.release_value(), bytes->size());
        if (!is_download_in_progress(file_downloader, download_id)) {
            report_download_finished(0, nullptr, "Download failed"sv);
            return false;
        }
        file_downloader.append_download_data(download_id, *bytes);
        file_downloader.finish_download(download_id);
        auto download = file_downloader.download(download_id);
        if (!download.has_value() || download->status != FileDownloader::DownloadStatus::Completed) {
            report_download_finished(0, nullptr, "Download failed"sv);
            return false;
        }
        report_download_finished(bytes->size(), nullptr, {});
        return false;
    }
    if (auto const* service_worker_body = body.get_pointer<NonnullRefPtr<ServiceWorkerNavigationBody>>()) {
        auto download_id = file_downloader.start_download(session, response_url, destination.release_value(), Web::response_content_length(header_list));
        if (!is_download_in_progress(file_downloader, download_id)) {
            report_download_finished(0, nullptr, "Download failed"sv);
            return false;
        }
        struct DownloadedSize : public RefCounted<DownloadedSize> {
            u64 value { 0 };
        };
        auto downloaded_size = make_ref_counted<DownloadedSize>();
        auto on_bytes = [download_id, downloaded_size](ReadonlyBytes bytes) {
            downloaded_size->value += bytes.size();
            Application::the().file_downloader().append_download_data(download_id, bytes);
        };
        // NB: The body is read for as long as its steps hold it.
        auto on_end = [service_worker_body = *service_worker_body, download_id, downloaded_size, report_download_finished = move(report_download_finished)](bool succeeded) mutable {
            auto& file_downloader = Application::the().file_downloader();
            if (succeeded)
                file_downloader.finish_download(download_id);
            else
                file_downloader.fail_download(download_id, "The service worker's response body errored"_string);
            auto download = file_downloader.download(download_id);
            if (!succeeded || !download.has_value() || download->status != FileDownloader::DownloadStatus::Completed)
                report_download_finished(0, nullptr, "Download failed"sv);
            else
                report_download_finished(downloaded_size->value, nullptr, {});
        };
        (*service_worker_body)->read_to_end(move(on_bytes), move(on_end));
        return false;
    }
    auto const& lease = body.get<NavigationLoader::ResponseBodyForDownload>();
    auto download_id = file_downloader.adopt_download(session, response_url, destination.release_value(), Web::response_content_length(header_list), lease.same_site_context, lease.transfer_lease.source_client_id, lease.transfer_lease.source_request_id, lease.owner_client_id, may_issue_own_requests, retry_credentials, move(report_download_finished));
    return is_download_in_progress(file_downloader, download_id);
}

// An error page's title is about the failure, not the page it couldn't load, so it's never recorded in history.
static bool shows_error_page(ViewImplementation const& view)
{
    return view.has_traversable() && view.traversable().active_document().creation_url() == URL::about_error();
}

static Optional<String> history_title(Utf16String const& title, URL::URL const& url)
{
    if (title.is_empty())
        return {};

    auto title_utf8 = title.to_utf8();
    if (title_utf8 == url.serialize() || title_utf8 == url.serialize(URL::ExcludeFragment::Yes))
        return {};

    return title_utf8;
}

WebContentPage::WebContentPage(WebContentClient& client, Web::PageId id, CanonicalTraversable& traversable)
    : m_client(client)
    , m_id(id)
    , m_traversable(traversable.make_weak_ptr<CanonicalTraversable>())
{
}

WebContentPage::~WebContentPage() = default;

WebContentServerProxy* WebContentPage::routed_proxy() const
{
    return routed_connection();
}

WebContentClient& WebContentPage::client() const
{
    VERIFY(m_client);
    return *m_client;
}

CanonicalTraversable& WebContentPage::traversable() const
{
    VERIFY(m_traversable);
    return *m_traversable;
}

ViewImplementation& WebContentPage::view() const
{
    auto view = traversable().view();
    VERIFY(view.has_value());
    return *view;
}

ViewImplementation* WebContentPage::view_if_exists() const
{
    if (!has_traversable())
        return nullptr;
    if (auto view = traversable().view(); view.has_value())
        return &*view;
    return nullptr;
}

bool WebContentPage::displays_tab() const
{
    return traversable().display_page() == this;
}

String WebContentPage::dump_process_tree() const
{
    StringBuilder builder;
    Vector<WebContentClient const*> processes;

    auto process_index = [&](WebContentClient const& process) -> size_t {
        for (size_t i = 0; i < processes.size(); ++i) {
            if (processes[i] == &process)
                return i;
        }
        processes.append(&process);
        return processes.size() - 1;
    };

    Function<void(CanonicalNavigable const&, size_t)> dump_frame_tree;
    dump_frame_tree = [&](CanonicalNavigable const& parent, size_t depth) {
        for (size_t i = 0; i < parent.children().size(); ++i) {
            auto const& child_frame = *parent.children()[i];

            builder.append_repeated(' ', depth * 2);
            builder.appendff("iframe#{}: {}", i, child_frame.has_remote_host() ? "remote"sv : "local"sv);
            if (child_frame.has_remote_host())
                builder.appendff(" WebContent#{}", process_index(child_frame.remote_host().client()));
            builder.append('\n');

            dump_frame_tree(child_frame, depth + 1);
        }
    };

    builder.appendff("WebContent#{}\n", process_index(client()));
    dump_frame_tree(traversable(), 1);
    return builder.to_string_without_validation();
}

Optional<CanonicalNavigable&> WebContentPage::hosted_navigable(Web::HTML::CrossProcessId navigable_id) const
{
    auto navigable = traversable().find(navigable_id);
    if (!navigable.has_value() || !traversable().hosts(*navigable, *this))
        return {};
    return *navigable;
}

Optional<CanonicalNavigable&> WebContentPage::hosted_or_populating_navigable(Web::HTML::CrossProcessId navigable_id) const
{
    if (auto navigable = hosted_navigable(navigable_id); navigable.has_value())
        return navigable;
    auto navigable = traversable().find(navigable_id);
    if (!navigable.has_value())
        return {};
    bool populating = false;
    navigable->for_each_populated_document_state([&](CanonicalDocumentState const& document_state) {
        if (document_state.populated_document->host() == this)
            populating = true;
    });
    if (!populating)
        return {};
    return navigable;
}

// A page standing in for a lost document hosts its navigable, but not the document.
bool WebContentPage::hosts_active_document_of(CanonicalNavigable const& navigable) const
{
    return navigable.active_document().host() == this;
}

// The environments a page names are the window environments of the documents it hosts, and of those populated for it
// to host.
void WebContentPage::for_each_hosted_document(Function<IterationDecision(CanonicalNavigable const&, CanonicalDocument&)> const& callback) const
{
    traversable().for_each_in_inclusive_subtree([&](CanonicalNavigable const& navigable) {
        auto decision = IterationDecision::Continue;
        if (traversable().hosts(navigable, *this))
            decision = callback(navigable, navigable.active_document());
        navigable.for_each_populated_document_state([&](CanonicalDocumentState const& document_state) {
            auto& document = *document_state.populated_document;
            if (decision == IterationDecision::Continue && document.host() == this)
                decision = callback(navigable, document);
        });
        return decision;
    });
}

Optional<WebContentPage::HostedDocument> WebContentPage::document_with_hosted_environment(Web::HTML::EnvironmentId const& environment_id) const
{
    Optional<HostedDocument> found;
    for_each_hosted_document([&](CanonicalNavigable const& navigable, CanonicalDocument& document) {
        if (document.relevant_global_object().relevant_settings_object().id() != environment_id)
            return IterationDecision::Continue;
        found = HostedDocument { navigable, document };
        return IterationDecision::Break;
    });
    return found;
}

static bool has_cross_site_ancestor(CanonicalNavigable const& navigable, CanonicalDocument const& document)
{
    if (&document == &navigable.active_document())
        return navigable.active_document_has_cross_site_ancestor();

    // NB: A document being populated has a cross-site ancestor if its navigable's parent's active document has one, or
    //     is of another site.
    auto const* parent = navigable.parent();
    return parent && (parent->active_document_has_cross_site_ancestor() || !parent->active_document().origin().is_same_site(document.origin()));
}

bool WebContentPage::hosts_an_environment_with_storage_key(Web::StorageAPI::StorageKey const& storage_key) const
{
    bool hosts_one = false;
    for_each_hosted_document([&](CanonicalNavigable const&, CanonicalDocument& document) {
        hosts_one = obtain_a_storage_key_for_non_storage_purposes(document.relevant_global_object().relevant_settings_object()) == storage_key;
        return hosts_one ? IterationDecision::Break : IterationDecision::Continue;
    });
    return hosts_one;
}

void WebContentPage::for_each_hosted_environment(Function<IterationDecision(CanonicalEnvironmentSettingsObject const&, bool has_cross_site_ancestor)> const& callback) const
{
    for_each_hosted_document([&](CanonicalNavigable const& navigable, CanonicalDocument& document) {
        return callback(document.relevant_global_object().relevant_settings_object(), has_cross_site_ancestor(navigable, document));
    });
}

Optional<CanonicalNavigable const&> WebContentPage::navigable_of_hosted_environment(Web::HTML::EnvironmentId const& environment_id) const
{
    auto hosted = document_with_hosted_environment(environment_id);
    if (!hosted.has_value())
        return {};
    return hosted->navigable;
}

Optional<CanonicalEnvironmentSettingsObject const&> WebContentPage::hosted_environment(Web::HTML::EnvironmentId const& environment_id) const
{
    auto hosted = document_with_hosted_environment(environment_id);
    if (!hosted.has_value())
        return {};
    return hosted->document.relevant_global_object().relevant_settings_object();
}

void WebContentPage::spoof_document_origin_for_testing(Web::HTML::EnvironmentId const& environment_id, URL::Origin origin)
{
    if (auto hosted = document_with_hosted_environment(environment_id); hosted.has_value())
        hosted->document.set_origin_for_testing(move(origin));
}

// A child frame's container speaks for it only in the page holding the container. Any other page naming it, the
// traversable included, misbehaves.
bool WebContentPage::holds_container_of(CanonicalNavigable const& child_frame, StringView message_name)
{
    if (child_frame.reporting_page() == *this)
        return true;
    client().did_misbehave(message_name, "frame whose container the page does not hold"sv);
    return false;
}

RefPtr<WebContentPage> WebContentPage::endpoint_hosting_navigable_represented_by(Web::HTML::CrossProcessId navigable_id) const
{
    auto target = traversable().find(navigable_id);
    if (!target.has_value() || traversable().hosts(*target, *this))
        return {};
    auto endpoint = traversable().page_hosting(*target);
    if (!endpoint || !endpoint->is_open())
        return {};
    return endpoint;
}

// A navigation's population steps run in the process recorded as its population worker at admission, which is
// the process with the live source document. That is not necessarily the process hosting the target's document.
Optional<CanonicalNavigable&> WebContentPage::population_worker_navigable(Web::HTML::CrossProcessId navigable_id) const
{
    if (auto navigable = hosted_navigable(navigable_id); navigable.has_value())
        return navigable;

    auto navigable = traversable().top_level_traversable().find(navigable_id);
    if (!navigable.has_value() || !navigable->uncommitted_navigation() || navigable->uncommitted_navigation()->worker() != this)
        return {};
    return *navigable;
}

StorageJar* WebContentPage::storage_jar(Web::StorageAPI::StorageEndpointType storage_endpoint) const
{
    if (storage_endpoint == Web::StorageAPI::StorageEndpointType::SessionStorage)
        return &traversable().top_level_traversable().session_storage();
    return client().session().storage_jar.ptr();
}

// The browser process obtains a key a page names again from the environment it was obtained for.
Optional<String> WebContentPage::canonical_storage_key(Web::HTML::EnvironmentId const& environment_id) const
{
    auto environment = hosted_environment(environment_id);
    if (!environment.has_value())
        return {};
    auto storage_key = obtain_a_storage_key(*environment);
    if (!storage_key.has_value())
        return {};
    return storage_key->to_string();
}

// A position a page sends is in the viewport of a local root it hosts, which the tab's view places in its own.
Optional<WebContentPage::ViewPosition> WebContentPage::view_position(Web::HTML::CrossProcessId local_root_id, Gfx::IntPoint position) const
{
    auto local_root = hosted_navigable(local_root_id);
    if (!local_root.has_value())
        return {};
    position.translate_by(view().traversable().local_root_offset(*local_root).to_type<int>());
    return ViewPosition { view(), position };
}

// A dialog blocks the whole tab, so every other page of the tab is told of the one a document of this page opened.
void WebContentPage::did_open_dialog(Web::PendingDialog dialog, Utf16String const& message, Optional<Web::HTML::CrossProcessId> check_id)
{
    traversable().set_dialog_page(this, check_id);
    traversable().for_each_hosting_page([&](WebContentPage& page) {
        if (&page != this)
            page.async_did_open_dialog_in_another_process(dialog, message);
    });
}

void WebContentPage::maybe_record_history_visit_for_current_load(URL::URL const& url, Optional<String> title, StringView reason)
{
    auto normalized_url = normalize_url_for_history(url);
    if (!normalized_url.has_value())
        return;

    if (m_history_recorded_url_for_current_load == *normalized_url) {
        dbgln_if(WEBVIEW_HISTORY_DEBUG, "[History] Visit for page {} at '{}' was already recorded during this load before {}", m_id, *normalized_url, reason);
        return;
    }

    dbgln_if(WEBVIEW_HISTORY_DEBUG, "[History] Recording history visit for page {} at '{}' after {}", m_id, *normalized_url, reason);

    // Title and favicon updates already give us a useful history entry, so
    // do not wait for did_finish_loading() on pages that never reach it.
    // NB: Only a page that shows a tab has a view to tell the application through.
    if (!displays_tab())
        return;
    view().did_visit_page(url, title, view().m_history_visit_transition_for_current_load);
    m_history_recorded_url_for_current_load = normalized_url.release_value();
}

void WebContentPage::begin_top_level_load(URL::URL const& url)
{
    if (auto process = WebView::Application::process_manager().find_child(client().child_id()); process.has_value())
        process->set_title(OptionalNone {});

    m_history_recorded_url_for_current_load.clear();

    auto& view = this->view();
    view.m_history_visit_transition_for_current_load = view.m_history_visit_transition_for_next_load;
    view.m_history_visit_transition_for_next_load = HistoryVisitTransition::Link;
    view.did_start_navigation();

    view.set_editing_history_state(false, false);

    if (view.on_load_start)
        view.on_load_start();

    for (auto const& [id, listener] : view.m_navigation_listeners) {
        if (listener.on_load_start)
            listener.on_load_start(url);
    }
}

void WebContentPage::request_close()
{
    // The frontend may destroy the view immediately after this for pages that cannot prompt during beforeunload.
    // Keep owning the WebContent close until the page reports that its top-level traversable has been closed.
    m_detached_close_pending = true;
    async_request_close();
}

void WebContentPage::discard()
{
    async_discard_embedded_page();
    // The page stops being a history job endpoint now; queued history work must not start against it. Its
    // client outlives the discard acknowledgement, so a shared process is not closed under the page.
    m_detached_close_pending = true;
    client().unregister_embedded_page(m_id);
}

Web::CompositorContextId WebContentPage::compositor_context_id()
{
    if (!m_is_open)
        return Web::compositor_context_id_for_page(m_id);
    return client().compositor_context_id_for_page(*this);
}

bool WebContentPage::handle_and_dispatch_key_event_in_compositor(u64 dispatch_id, Web::KeyEvent const& event, bool allow_keyboard_scroll)
{
    auto posted = Application::the().handle_and_dispatch_key_event_in_compositor(client(), compositor_context_id(), dispatch_id, event, allow_keyboard_scroll);
    dbgln_if(COMPOSITOR_DEBUG, "[Compositor] UI posted key event {} for page {} to the compositor: {}", event.id, m_id, posted);
    return posted;
}

bool WebContentPage::handle_and_dispatch_pinch_event_in_compositor(Web::PinchEvent const& event)
{
    auto posted = Application::the().handle_and_dispatch_pinch_event_in_compositor(compositor_context_id(), event);
    dbgln_if(COMPOSITOR_DEBUG, "[Compositor] UI posted pinch event {} for page {} to the compositor: {}", event.id, m_id, posted);
    return posted;
}

bool WebContentPage::handle_and_dispatch_mouse_event_in_compositor(Web::MouseEvent const& event)
{
    auto posted = Application::the().handle_and_dispatch_mouse_event_in_compositor(compositor_context_id(), event);
    dbgln_if(COMPOSITOR_DEBUG, "[Compositor] UI posted mouse event {} (type {}) for page {} to the compositor: {}",
        event.id, to_underlying(event.type), m_id, posted);
    return posted;
}

void WebContentPage::did_consume_input_event_in_compositor(u64 event_id)
{
    dbgln_if(COMPOSITOR_DEBUG, "[Compositor] UI compositor consumed input event {} for page {}", event_id, m_id);
    if (displays_tab()) {
        view().did_consume_input_event_in_compositor({}, event_id);
        return;
    }

    // The view displaying the tab handed the event down; it hears the result.
    if (auto display_page = traversable().display_page(); display_page) {
        if (display_page->is_open() && display_page.ptr() != this)
            display_page->did_consume_input_event_in_compositor(event_id);
    }
}

void WebContentPage::did_update_compositor_layers(Compositing::CompositorLayersDescription const& layers)
{
    if (displays_tab())
        view().did_update_compositor_layers({}, layers);
}

void WebContentPage::did_not_dispatch_input_event_through_compositor(u64 event_id)
{
    dbgln_if(COMPOSITOR_DEBUG, "[Compositor] UI compositor did not dispatch input event {} for page {}; sending it to WebContent directly", event_id, m_id);
    if (displays_tab()) {
        view().did_not_dispatch_input_event_through_compositor({}, event_id);
        return;
    }

    if (auto display_page = traversable().display_page(); display_page) {
        if (display_page->is_open() && display_page.ptr() != this)
            display_page->did_not_dispatch_input_event_through_compositor(event_id);
    }
}

void WebContentPage::did_dispatch_input_event_through_compositor(u64 event_id, bool performed_default_action)
{
    if (displays_tab()) {
        view().did_dispatch_input_event_through_compositor({}, event_id, performed_default_action);
        return;
    }

    if (auto display_page = traversable().display_page(); display_page) {
        if (display_page->is_open() && display_page.ptr() != this)
            display_page->did_dispatch_input_event_through_compositor(event_id, performed_default_action);
    }
}

void WebContentPage::did_present_bitmap(Gfx::IntRect content_rect, Gfx::IntRect damage_rect, i32 bitmap_id, double device_pixel_ratio)
{
    dbgln_if(COMPOSITOR_DEBUG, "[Compositor] UI compositor IPC did_paint for page {} bitmap {} rect={}x{} at {},{}",
        m_id, bitmap_id, content_rect.width(), content_rect.height(), content_rect.x(), content_rect.y());
    if (displays_tab()) {
        view().server_did_paint({}, bitmap_id, content_rect.size(), damage_rect, device_pixel_ratio);
        return;
    }
    dbgln_if(COMPOSITOR_DEBUG, "[Compositor] UI dropping did_paint for page {} bitmap {}: no view", m_id, bitmap_id);
    release_presented_bitmap(bitmap_id);
}

void WebContentPage::did_present_frame_in_remote_layer(Gfx::IntRect content_rect, Gfx::IntRect damage_rect, double device_pixel_ratio)
{
    if (displays_tab())
        view().server_did_present_frame_in_remote_layer({}, content_rect.size(), damage_rect, device_pixel_ratio);
}

void WebContentPage::did_present_backing_stores(Vector<i32> bitmap_ids, Vector<Gfx::SharedImage> backing_stores)
{
    dbgln_if(COMPOSITOR_DEBUG, "[Compositor] UI received {} backing stores for page {}", backing_stores.size(), m_id);
    if (!displays_tab()) {
        // The page can begin to display the tab, when the view installs them. The compositor reserves the first
        // published buffer for the UI to install as its front buffer.
        dbgln_if(COMPOSITOR_DEBUG, "[Compositor] UI keeping {} backing stores for page {} until it displays the tab", backing_stores.size(), m_id);
        if (m_presented_backing_stores.has_value() && !m_presented_backing_stores->bitmap_ids.is_empty())
            release_presented_bitmap(m_presented_backing_stores->bitmap_ids[0]);
        m_presented_backing_stores = PresentedBackingStores { move(bitmap_ids), move(backing_stores) };
        return;
    }
    view().did_allocate_backing_stores({}, move(bitmap_ids), move(backing_stores));
}

void WebContentPage::did_add_backing_stores(Vector<i32> bitmap_ids, Vector<Gfx::SharedImage> backing_stores)
{
    dbgln_if(COMPOSITOR_DEBUG, "[Compositor] UI received {} additional backing stores for page {}", backing_stores.size(), m_id);
    if (displays_tab()) {
        view().did_add_backing_stores({}, move(bitmap_ids), move(backing_stores));
        return;
    }
    if (!m_presented_backing_stores.has_value())
        return;
    m_presented_backing_stores->bitmap_ids.extend(move(bitmap_ids));
    m_presented_backing_stores->backing_stores.extend(move(backing_stores));
}

void WebContentPage::did_retire_backing_stores(ReadonlySpan<i32> bitmap_ids)
{
    dbgln_if(COMPOSITOR_DEBUG, "[Compositor] UI retiring backing stores {} for page {}", bitmap_ids, m_id);
    if (displays_tab()) {
        view().did_retire_backing_stores({}, bitmap_ids);
        return;
    }
    if (!m_presented_backing_stores.has_value())
        return;
    // The first store is the one the view installs as its front buffer, which the compositor never retires.
    for (size_t i = m_presented_backing_stores->bitmap_ids.size(); i-- > 1;) {
        if (!bitmap_ids.contains_slow(m_presented_backing_stores->bitmap_ids[i]))
            continue;
        m_presented_backing_stores->bitmap_ids.remove(i);
        m_presented_backing_stores->backing_stores.remove(i);
    }
}

Optional<WebContentPage::PresentedBackingStores> WebContentPage::take_presented_backing_stores()
{
    auto backing_stores = move(m_presented_backing_stores);
    m_presented_backing_stores.clear();
    return backing_stores;
}

void WebContentPage::release_presented_bitmap(i32 bitmap_id)
{
    auto context_id = Web::compositor_context_id_for_page(m_id);
    if (!m_is_open || client().page_id_for_compositor_context_id(context_id) != m_id)
        return;

    Application::the().notify_compositor_presented_bitmap_ready_to_paint(context_id, bitmap_id);
}

static void dismiss_passkey_prompt(WebContentPage&, AuthenticatorManager::CeremonyCancellation const&);
static void forget_extension_message_receivers_of(WebContentPage&);

void WebContentPage::close(WebContentProcessLost process_lost)
{
    // NB: A page whose process is gone, or that is discarded, cannot tell that its lock ended.
    if (auto* view = view_if_exists())
        view->release_pointer_lock({}, *this, false);
    if (m_traversable) {
        if (auto view = m_traversable->view(); view.has_value())
            Application::the().media_session_coordinator().remove({ view->view_id(), m_id, view->is_private() == IsPrivate::Yes });
    }
    PictureInPictureManager::the().close_window(*this);
    NotificationManager::the().page_did_close(*this);
    if (m_client)
        DisplayCaptureManager::the().page_did_close(*this);
    forget_extension_message_receivers_of(*this);
    ExtensionIdentity::page_did_close(*this);
    ExtensionPorts::page_did_close(*this);
    ExtensionContentScripts::page_did_close(*this);
    ExtensionWebRequests::page_did_close(*this);
    ExtensionWebNavigation::page_did_close(*this);
    // NB: What the user is being asked for a request of this page goes away with the page.
    // NB: A prompt that goes away can end its request, which takes the request out of the map.
    Vector<NonnullRefPtr<AuthenticatorManager::CeremonyCancellation>> cancellations;
    for (auto const& [request_id, request] : m_active_web_authentication_requests)
        cancellations.append(request.cancellation);
    for (auto const& cancellation : cancellations)
        dismiss_passkey_prompt(*this, *cancellation);
    // NB: The page is closed before its requests end, so that nothing they do reaches for its view.
    m_is_open = false;
    for (auto request_id : m_active_web_authentication_requests.keys())
        end_web_authentication_request(request_id);
    m_conditional_get_assertion_requests.clear();
    auto text_directive_user_activation_takers = move(m_text_directive_user_activation_takers);
    for (auto& [request_id, steps] : text_directive_user_activation_takers)
        steps(false);
    // NB: The process can outlive the page, for the shared workers it runs, or for other pages.
    if (m_client) {
        WorkerAgentManager::the().remove_web_content_page_owner(*m_client, m_id);
        // NB: This may have been the only page of the process with a tab that is shown.
        m_client->did_change_visibility_of_a_tab();
    }
    // NB: Nothing finishes the input this page held, including a page discarded while its process hosts other pages.
    if (m_traversable) {
        if (auto view = m_traversable->view(); view.has_value())
            view->did_lose_input_event_endpoint({}, *this, process_lost);
    }
    m_needs_beforeunload_check = true;
    m_has_reported_needs_beforeunload_check = false;
    m_had_user_edits = false;
    m_history_recorded_url_for_current_load.clear();
    if (m_client) {
        m_client->update_capture_permissions();
        if (auto* bidi = WebDriverBiDi::the())
            bidi->push_session_state_for_client(*m_client);
        m_client->forget_audio_playback(m_id);
        GamepadManager::the().page_closed(*this);
    }
    set_audibility(Audio::Audibility::Inaudible);
    m_web_ui = nullptr;
    auto owed_replies = move(m_owed_replies);
    for (auto owed : owed_replies)
        owe_reply(owed);
}

void WebContentPage::set_web_ui(RefPtr<WebUI> web_ui)
{
    m_web_ui = move(web_ui);
}

// A WebUI whose connection closed is dropped, unless the page has another by then.
void WebContentPage::web_ui_disconnected(Badge<WebUI>, WebUI& web_ui)
{
    if (m_web_ui == &web_ui)
        m_web_ui = nullptr;
}

void WebContentPage::owe_reply(OwedReply owed)
{
    if (m_is_open) {
        m_owed_replies.set(owed);
        return;
    }
    Core::deferred_invoke([traversable = m_traversable, owed] {
        if (traversable)
            traversable->did_not_receive_reply(owed);
    });
}

bool WebContentPage::take_owed_reply(OwedReply owed)
{
    return m_owed_replies.remove(owed);
}

static bool may_navigate_to_a_local_file(WebContentClient& requesting_client);

void WebContentPage::did_request_navigation_of_navigable(Web::HTML::CrossProcessId navigable_id, Web::HTML::CrossProcessId source_navigable_id, Web::HTML::CrossProcessId source_document_id, Web::HTML::PreparedNavigationDescriptor navigation)
{
    (void)rebind_blob_url_entry(client().session().blob_url_store.ptr(), navigation.url);
    if (navigation.url.scheme() == "file"sv && !may_navigate_to_a_local_file(client()))
        return;

    auto target = traversable().find(navigable_id);
    if (!target.has_value())
        return;
    // NB: As for did_request_navigation_start().
    if (target->navigation_with_id(navigation.navigation_id)) {
        client().did_misbehave("did_request_navigation_of_navigable"sv, "navigation ID is taken"sv);
        return;
    }

    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate
    // NB: The page ran the steps up to 7 for a sourceDocument it hosts. The UI process runs those guarding navigable
    //     again, with the sourceDocument and sandboxing flags it holds. sourceDocument can be in another tab, in this
    //     process's page for it.
    Optional<CanonicalNavigable&> source;
    RefPtr<WebContentPage> source_page;
    client().for_each_page([&](WebContentPage& page) {
        auto navigable = page.traversable().find(source_navigable_id);
        if (!navigable.has_value() || navigable->active_document().id() != source_document_id || !page.hosts_active_document_of(*navigable))
            return IterationDecision::Continue;
        source = *navigable;
        source_page = page;
        return IterationDecision::Break;
    });
    if (!source.has_value())
        return;
    auto& source_document = source->active_document();
    auto const& fetch_client = navigation.source_snapshot_params.fetch_client;
    if (!fetch_client.has_value() || fetch_client->id != source_document.relevant_global_object().relevant_settings_object().id()) {
        client().did_misbehave("did_request_navigation_of_navigable"sv, "fetch client is not the source document's environment"sv);
        return;
    }

    // 6. Otherwise:
    //    2. If sourceDocument's node navigable is not allowed by sandboxing to navigate navigable given
    //       sourceSnapshotParams:
    //       2. Return.
    Web::InitiatorSourceSnapshot source_snapshot_params {
        .sandboxing_flags = navigation.source_snapshot_params.sandboxing_flags | source_document.active_sandboxing_flag_set(),
        .has_transient_activation = navigation.source_snapshot_params.has_transient_activation,
    };
    if (!source->allowed_by_sandboxing_to_navigate(*target, source_snapshot_params))
        return;
    navigation.source_snapshot_params.sandboxing_flags = source_snapshot_params.sandboxing_flags;

    //    3. Set initiatorOriginSnapshot to sourceDocument's origin.
    navigation.initiator_origin_snapshot = source_document.origin();
    // NB: The Hub's record of the source document says whether it allows downloading, which its process does not.
    navigation.source_snapshot_params.allows_downloading = source_document.allows_downloading();
    navigation.source_page_id = source_page->id();

    target->begin_navigation(move(navigation), move(source_page));
}

void WebContentPage::did_post_message_to_navigable(Web::HTML::CrossProcessId navigable_id, Web::HTML::PostedMessageDescriptor posted_message)
{
    // https://html.spec.whatwg.org/multipage/web-messaging.html#window-post-message-steps
    // 2. Let incumbentSettings be the incumbent settings object.
    // NB: The posting process determined it. Any page of that process can host it, since the request comes through the
    //     page holding the target's tab.
    auto incumbent_settings = client().hosted_environment(posted_message.incumbent_settings_id);

    // 8. Queue a global task on the posted message task source given targetWindow to run the following steps:
    // NB: The process hosting targetWindow's document queues it, with the origin and source given here.
    auto endpoint = endpoint_hosting_navigable_represented_by(navigable_id);
    if (!endpoint)
        return;

    // 8.2. Let origin be incumbentSettings's origin.
    // AD-HOC: The Hub may no longer hold incumbentSettings, as a same-origin document can call into a window whose
    //         document its process no longer shows. The origin is then that of a same-origin environment it names.
    auto settings_of_origin = incumbent_settings;
    if (!settings_of_origin.has_value() && posted_message.same_origin_settings_id.has_value())
        settings_of_origin = client().hosted_environment(*posted_message.same_origin_settings_id);
    if (!settings_of_origin.has_value())
        return;
    auto const& origin = settings_of_origin->origin();

    // 8.3. Let source be the WindowProxy object corresponding to incumbentSettings's global object (a Window object).
    // NB: The source must be a navigable the posting process hosts.
    Optional<Web::HTML::CrossProcessId> source_navigable_id;
    if (posted_message.source_navigable_id.has_value() && client().hosted_navigable(*posted_message.source_navigable_id).has_value())
        source_navigable_id = posted_message.source_navigable_id;

    Web::HTML::MessageDescriptor message {
        .serialize_with_transfer_result = move(posted_message.serialize_with_transfer_result),
        .target_origin = move(posted_message.target_origin),
        .source_origin = origin,
        .source_navigable_id = source_navigable_id,
    };
    endpoint->async_deliver_posted_message(navigable_id, move(message));
}

void WebContentPage::did_request_focusing_steps_for_navigable(Web::HTML::CrossProcessId navigable_id, Web::HTML::FocusTrigger focus_trigger)
{
    auto navigable = traversable().find(navigable_id);
    if (!navigable.has_value() || !holds_container_of(*navigable, "did_request_focusing_steps_for_navigable"sv))
        return;

    // The focusing steps for a navigable container go on in the process hosting its content navigable's document.
    auto endpoint = endpoint_hosting_navigable_represented_by(navigable_id);
    if (!endpoint)
        return;
    // The requesting page has moved focus to the container, so the tab's focused navigable is the content navigable
    // from here on. Recording it before the host runs the steps keeps a report the requesting page makes meanwhile
    // ahead of the host's, which only confirms this.
    traversable().set_focused_navigable(*navigable, *this);
    endpoint->async_run_focusing_steps_for_navigable(navigable_id, focus_trigger);
}

void WebContentPage::did_request_sequential_focus_navigation_into_navigable(Web::HTML::CrossProcessId navigable_id, bool forward)
{
    auto navigable = traversable().find(navigable_id);
    if (!navigable.has_value() || !holds_container_of(*navigable, "did_request_sequential_focus_navigation_into_navigable"sv))
        return;
    if (auto endpoint = endpoint_hosting_navigable_represented_by(navigable_id))
        endpoint->async_navigate_focus_sequentially_into_navigable(navigable_id, forward);
}

void WebContentPage::did_request_sequential_focus_navigation_out_of_navigable(Web::HTML::CrossProcessId navigable_id, bool forward)
{
    auto host = page_hosting_container_of(navigable_id);
    if (!host)
        return;
    // The focus leaves the navigable for its parent, so input that follows goes to the parent's host, which runs the
    // search first.
    traversable().set_focused_navigable(*hosted_navigable(navigable_id)->parent(), *host);
    host->async_navigate_focus_sequentially_from_container_of(navigable_id, forward);
}

void WebContentPage::did_request_window_focus_of_navigable(Web::HTML::CrossProcessId navigable_id)
{
    // window.focus() on a window another process hosts runs there.
    auto endpoint = endpoint_hosting_navigable_represented_by(navigable_id);
    if (!endpoint)
        return;
    endpoint->async_focus_window_of_navigable(navigable_id);
}

void WebContentPage::did_request_set_opener_of_navigable(Web::HTML::CrossProcessId navigable_id, Web::HTML::CrossProcessId opener_navigable_id)
{
    // window.open() on a navigable another process hosts sets the opener of its active browsing context there, to that
    // of a navigable the requesting process hosts. The request comes through the page holding the target's tab, which
    // is not the opener's when the two are different tabs.
    if (!client().hosted_navigable(opener_navigable_id).has_value())
        return;

    auto endpoint = endpoint_hosting_navigable_represented_by(navigable_id);
    if (!endpoint)
        return;
    endpoint->async_set_opener_of_navigable(navigable_id, opener_navigable_id);
}

void WebContentPage::did_completely_finish_loading(Web::HTML::CrossProcessId navigable_id, Web::HTML::CrossProcessId document_id)
{
    // Only the process hosting a document speaks for it.
    auto navigable = traversable().find(navigable_id);
    if (!navigable.has_value())
        return;
    auto document = navigable->document_with_id(document_id);
    if (!document || document->host() != this)
        return;
    navigable->document_completely_finished_loading(*document);
}

void WebContentPage::did_dispatch_dom_content_loaded(Web::HTML::CrossProcessId navigable_id, Web::HTML::CrossProcessId document_id)
{
    // Only the process hosting a document speaks for it.
    auto navigable = traversable().find(navigable_id);
    if (!navigable.has_value())
        return;
    auto document = navigable->document_with_id(document_id);
    if (!document || document->host() != this)
        return;
    navigable->document_did_dispatch_dom_content_loaded(*document);
}

// NB: A same-document entry inherits the active entry's directive state unless its URL has a fragment directive.
//     The renderer's active entry may still be queued in the Hub.
static bool holds_directive_state_of(CanonicalTraversable const& traversable, CanonicalNavigable const& navigable, Web::HTML::CrossProcessId directive_state_id)
{
    auto has_directive_state = [&](auto const& entry) { return entry->directive_state_id == directive_state_id; };
    for (auto const& entry : { navigable.active_session_history_entry(), navigable.current_session_history_entry() }) {
        if (entry && has_directive_state(entry))
            return true;
    }
    if (auto entries = traversable.session_history().get_session_history_entries(navigable); entries.has_value() && any_of(*entries, has_directive_state))
        return true;
    return any_of(traversable.queued_same_document_session_history_entries(navigable), has_directive_state);
}

void WebContentPage::did_create_child_frame(Web::HTML::CrossProcessId parent_frame_id, Web::HTML::CrossProcessId container_document_id, Web::HTML::CrossProcessId frame_id, Web::HTML::ReplicatedContainerState container_state, Web::HTML::HostedNavigableState hosted_state, Web::HTML::PendingSessionHistoryEntryDescriptor initial_history_entry, Web::HTML::CrossProcessId document_id, Web::HTML::CrossProcessId operation_id)
{
    auto& traversable = this->traversable();

    if (!client().may_have_allocated(operation_id)) {
        client().did_misbehave("did_create_child_frame"sv, "operation ID outside the process's namespace"sv);
        return;
    }
    // NB: The IDs are taken even if the frame is then dropped.
    if (auto admitted = client().admit_introduced_ids(Array { frame_id, document_id, initial_history_entry.document_state.id, initial_history_entry.directive_state_id }); admitted.is_error()) {
        client().did_misbehave("did_create_child_frame"sv, admitted.error().string_literal());
        return;
    }

    // The parent can be gone by the time its frame is reported: its own container was removed meanwhile.
    auto parent_navigable = traversable.find(parent_frame_id);
    if (!parent_navigable.has_value()) {
        async_complete_history_operation(operation_id, {}, {}, traversable.session_history().size());
        return;
    }

    auto container_document = parent_navigable->document_with_id(container_document_id);
    if (!container_document || container_document->host() != this) {
        client().did_misbehave("did_create_child_frame"sv, "frame created in a document the page does not hold"sv);
        return;
    }

    VERIFY(!traversable.find(frame_id).has_value());

    // https://html.spec.whatwg.org/multipage/document-sequences.html#initialize-the-navigable
    // 2. Let entry be a new session history entry, with
    //      URL: documentState's document's URL
    // NB: That document is the new browsing context's initial about:blank document, created from about:blank.
    if (!Web::HTML::url_matches_about_blank(initial_history_entry.url)) {
        client().did_misbehave("did_create_child_frame"sv, "initial session history entry is not about:blank"sv);
        return;
    }

    // https://html.spec.whatwg.org/multipage/document-sequences.html#create-a-new-child-navigable
    // NB: The process creating the navigable reports the entry that initializing it, in step 8, created.
    auto initial_entry = CanonicalSessionHistoryEntry::create_from_descriptor(Web::HTML::create_session_history_entry_descriptor(move(initial_history_entry), 0));
    if (initial_entry.is_error()) {
        client().did_misbehave("did_create_child_frame"sv, "invalid initial session history entry"sv);
        return;
    }

    // 2. Let group be element's node document's browsing context's top-level browsing context's group.
    auto group = container_document->browsing_context().top_level_browsing_context().group();
    // NB: A browsing context group switch takes the previous top-level browsing context out of its group as it commits,
    //     so a frame reported afterwards in one of its documents comes too late, like one whose parent is gone.
    if (!group) {
        async_complete_history_operation(operation_id, {}, {}, traversable.session_history().size());
        return;
    }

    auto container = CanonicalNavigableContainer::create(*container_document, move(container_state));
    traversable.adopt_nested_history_for_created_child(*parent_navigable, *container_document, frame_id);

    // 3. Let browsingContext and document be the result of creating a new browsing context and document given element's node document, element, and group.
    auto const& renderer_seed = *client().renderer_seed();
    auto document = CanonicalBrowsingContext::create_a_new_browsing_context_and_document(container_document.ptr(), container, *group, document_id, Web::HTML::derive_environment_id(renderer_seed, document_id), {}, Web::HTML::derive_sandboxed_origin_nonce(renderer_seed, document_id)).document;

    // 6. Let documentState be a new document state, with
    //    document: document
    //    initiator origin: document's origin
    //    origin: document's origin
    //    navigable target name: targetName
    //    about base URL: document's about base URL
    // NB: The process creating the navigable holds documentState's other fields, and reports its ID with the navigable's
    //     state.
    auto& document_state = *initial_entry.value()->document_state;
    document_state.initiator_origin = document->origin();
    document_state.origin = document->origin();

    traversable.insert(*this, *parent_navigable, frame_id, move(container), move(hosted_state), initial_entry.release_value(), move(document), operation_id);
}

void WebContentPage::did_set_browser_zoom(double factor)
{
    view().set_zoom(factor);
}

void WebContentPage::did_set_device_pixel_ratio_for_testing(double device_pixel_ratio)
{
    view().set_device_pixel_ratio_for_testing(*this, device_pixel_ratio);
}

void WebContentPage::did_find_in_page(size_t current_match_index, Optional<size_t> total_match_count)
{
    if (displays_tab()) {
        if (view().on_find_in_page)
            view().on_find_in_page(current_match_index, total_match_count);
    }
}

void WebContentPage::did_request_certificate_warning(Web::HTML::CrossProcessId document_state_id)
{
    if (displays_tab())
        view().did_request_certificate_warning({}, document_state_id);
}

void WebContentPage::did_request_cursor_change(Gfx::Cursor cursor)
{
    view().did_request_cursor_change({}, move(cursor));
}

void WebContentPage::did_update_editing_history_state(bool can_undo, bool can_redo)
{
    // Undo and redo go to the page hosting the tab's focused navigable.
    auto host = view().traversable().focused_navigable_host();
    if (host != *this)
        return;
    view().set_editing_history_state(can_undo, can_redo);
}

void WebContentPage::did_set_text_fragment_indication_visibility(bool visible)
{
    if (displays_tab())
        view().set_text_fragment_indication_visibility({}, visible);
}

void WebContentPage::did_enter_tooltip_area(ByteString title)
{
    view().did_enter_tooltip_area({}, move(title));
}

void WebContentPage::did_leave_tooltip_area()
{
    view().did_leave_tooltip_area({});
}

void WebContentPage::did_hover_link(URL::URL url)
{
    if (view().on_link_hover)
        view().on_link_hover(url);
}

void WebContentPage::did_unhover_link()
{
    if (view().on_link_unhover)
        view().on_link_unhover();
}

// A page reaches local file content only by navigating there from local file content, or from the browser's UI: a
// process holding none could otherwise come to host a file: document, and with it read every file the user can.
static bool may_navigate_to_a_local_file(WebContentClient& requesting_client)
{
    return requesting_client.may_read_local_files();
}

// A navigation a page asked the browser's UI to start for it, with the initiator origin the UI process takes from the
// fetch client — as it does for a navigation the page starts itself, so a process names only a source it hosts.
static Optional<Web::HTML::PreparedNavigationDescriptor> navigation_from_page(WebContentClient& requesting_client, Web::HTML::PreparedNavigationDescriptor navigation)
{
    // A page's own click or context menu names a document the page's process hosts, so only that process vouches for it.
    if (!navigation.source_snapshot_params.fetch_client.has_value())
        return {};
    auto source = WebContentPage::find_source_of_navigation(requesting_client, *navigation.source_snapshot_params.fetch_client);
    if (!source.has_value())
        return {};
    (void)rebind_blob_url_entry(requesting_client.session().blob_url_store.ptr(), navigation.url);
    if (navigation.url.scheme() == "file"sv && !may_navigate_to_a_local_file(requesting_client))
        return {};
    navigation.initiator_origin_snapshot = source->client_context->origin;
    // NB: The Hub's record of the source document says whether it allows downloading, which its process does not.
    navigation.source_snapshot_params.allows_downloading = source->allows_downloading;
    navigation.source_page_id = source->page->id();
    return navigation;
}

void WebContentPage::did_click_link(Web::HTML::PreparedNavigationDescriptor navigation, ByteString target, unsigned modifiers)
{
    auto verified_navigation = navigation_from_page(client(), move(navigation));
    if (!verified_navigation.has_value())
        return;
    // NB: A link the browser does not handle itself is an external application's. The page asking to open it is not
    //     the browser's UI, so the request takes the page's path, which honors only input the UI process saw.
    if (!is_url_handled_internally(verified_navigation->url)) {
        view().handle_external_url({}, verified_navigation->url, verified_navigation->initiator_origin_snapshot, verified_navigation->source_snapshot_params.has_transient_activation && has_transient_user_activation());
        return;
    }
    auto open_in_background = modifiers == Web::UIEvents::Mod_PlatformCtrl;
    auto open_in_foreground = modifiers == (Web::UIEvents::Mod_PlatformCtrl | Web::UIEvents::Mod_Shift);
    if (open_in_background || open_in_foreground || target == "_blank"sv) {
        // NB: The renderer sends a link to open in a new tab only for the user's own click, which the view delivered.
        //     That click opens the link whatever activation the page used up for other things, such as a popup its
        //     click handler opened.
        if (!view().take_input_to_open_link_in_new_tab({}, *this))
            return;
        view().open_navigation_in_new_tab(verified_navigation.release_value(), open_in_background ? Web::HTML::ActivateTab::No : Web::HTML::ActivateTab::Yes);
    } else {
        view().load(verified_navigation.release_value());
    }
}

void WebContentPage::did_middle_click_link(Web::HTML::PreparedNavigationDescriptor navigation, ByteString, unsigned)
{
    auto verified_navigation = navigation_from_page(client(), move(navigation));
    if (!verified_navigation.has_value())
        return;
    // NB: A link the browser does not handle itself is an external application's. The page asking to open it is not
    //     the browser's UI, so the request takes the page's path, which honors only input the UI process saw.
    if (!is_url_handled_internally(verified_navigation->url)) {
        view().handle_external_url({}, verified_navigation->url, verified_navigation->initiator_origin_snapshot, verified_navigation->source_snapshot_params.has_transient_activation && has_transient_user_activation());
        return;
    }
    // NB: The renderer sends a link to open in a new tab only for the user's own click, which the view delivered.
    //     That click opens the link whatever activation the page used up for other things.
    if (!view().take_input_to_open_link_in_new_tab({}, *this))
        return;
    view().open_navigation_in_new_tab(verified_navigation.release_value(), Web::HTML::ActivateTab::No);
}

void WebContentPage::handle_external_url_from_navigation(URL::URL const& url, URL::Origin const& initiator_origin, bool has_transient_activation)
{
    if (auto* view = view_if_exists())
        view->handle_external_url({}, url, initiator_origin, has_transient_activation);
}

void WebContentPage::did_inspect_storage(u64 request_id, String storage_items)
{
    if (displays_tab()) {
        auto handler = view().on_received_storage_items.take(request_id);
        if (handler.has_value())
            (*handler)(parse_storage_items(storage_items));
    }
}

void WebContentPage::did_inspect_grid_layouts(String grid_layouts)
{
    if (displays_tab()) {
        if (view().on_received_grid_layouts)
            view().on_received_grid_layouts(parse_json_array(grid_layouts, "grid layouts"sv));
    }
}

void WebContentPage::did_inspect_current_grid(String grid_layout)
{
    if (displays_tab()) {
        if (view().on_received_current_grid)
            view().on_received_current_grid(parse_optional_json_object(grid_layout, "current grid"sv));
    }
}

void WebContentPage::did_inspect_current_flexbox(String flexbox_layout)
{
    if (displays_tab()) {
        if (view().on_received_current_flexbox)
            view().on_received_current_flexbox(parse_optional_json_object(flexbox_layout, "current flexbox"sv));
    }
}

void WebContentPage::did_inspect_indexed_database(u64 request_id, String result)
{
    if (displays_tab())
        view().did_receive_indexed_database_inspection(request_id, parse_json(result, "IndexedDB inspection result"sv));
}

void WebContentPage::did_inspect_accessibility_tree(String accessibility_tree)
{
    if (displays_tab()) {
        if (view().on_received_accessibility_tree)
            view().on_received_accessibility_tree(parse_json(accessibility_tree, "accessibility tree"sv));
    }
}

void WebContentPage::did_get_accessibility_tree(u64 sequence, EncodedAccessibilityTree tree)
{
    if (displays_tab()) {
        if (view().on_accessibility_tree_received)
            view().on_accessibility_tree_received(sequence, move(tree));
    }
}

void WebContentPage::did_change_accessibility_tree(u64 base_sequence, u64 sequence, EncodedAccessibilityTreeDelta delta)
{
    if (displays_tab()) {
        if (view().on_accessibility_tree_changed)
            view().on_accessibility_tree_changed(base_sequence, sequence, move(delta));
    }
}

void WebContentPage::did_accessibility_focus_change(i64 focused_node_id)
{
    if (displays_tab()) {
        if (view().on_accessibility_focus_changed)
            view().on_accessibility_focus_changed(focused_node_id);
    }
}

void WebContentPage::did_get_node_id_at_position(u64 request_id, Web::UniqueNodeID node_id)
{
    if (displays_tab()) {
        view().did_receive_node_hit_test(request_id, node_id);
    }
}

void WebContentPage::did_list_style_sheets(Vector<Web::CSS::StyleSheetIdentifier> stylesheets)
{
    if (displays_tab()) {
        if (view().on_received_style_sheet_list)
            view().on_received_style_sheet_list(stylesheets);
    }
}

void WebContentPage::did_get_style_sheet_source(Web::CSS::StyleSheetIdentifier identifier, URL::URL base_url, Utf16String source)
{
    if (displays_tab()) {
        if (view().on_received_style_sheet_source)
            view().on_received_style_sheet_source(identifier, base_url, source);
    }
}

void WebContentPage::did_list_devtools_sources(u64 request_id, Vector<Web::HTML::ScriptRegistryDescription> sources)
{
    if (displays_tab()) {
        auto handler = view().on_received_devtools_sources.take(request_id);
        if (handler.has_value())
            (*handler)(move(sources));
    }
}

void WebContentPage::did_get_devtools_source(Web::HTML::ScriptRegistryIdentifier source_id, Optional<Web::HTML::ScriptRegistryContent> source)
{
    if (displays_tab()) {
        auto handler = view().on_received_devtools_source.take(source_id);
        if (handler.has_value())
            (*handler)(move(source));
    }
}

void WebContentPage::did_add_devtools_source(Web::HTML::ScriptRegistryDescription source)
{
    if (displays_tab()) {
        if (view().on_devtools_source_available)
            view().on_devtools_source_available(move(source));
    }
}

void WebContentPage::did_pause_debugger(DebuggerPause pause)
{
    if (displays_tab()) {
        view().did_pause_debugger({});
        if (view().on_debugger_paused)
            view().on_debugger_paused(move(pause));
    }
}

void WebContentPage::did_resume_debugger()
{
    if (displays_tab())
        view().did_resume_debugger({});
}

void WebContentPage::did_complete_debugger_breakpoint_operation(u64 request_id, Optional<String> error)
{
    if (displays_tab())
        view().did_complete_debugger_breakpoint_operation(request_id, move(error));
}

void WebContentPage::did_cancel_screenshot(Compositing::ScreenshotRequestId request_id)
{
    Application::the().web_content_did_cancel_screenshot(client(), request_id);
}

void WebContentPage::did_get_internal_page_info(WebView::PageInfoType type, Optional<IPC::BufferCopiedOnReceipt> info)
{
    if (displays_tab())
        view().did_receive_internal_page_info({}, type, info);
}

void WebContentPage::did_describe_owners_of_visual_context_nodes(u64 structural_epoch, Vector<u32> spatial_node_indices, Vector<u32> effect_node_indices, Vector<String> owners)
{
    if (displays_tab())
        view().did_describe_owners_of_visual_context_nodes({}, structural_epoch, spatial_node_indices, effect_node_indices, owners);
}

void WebContentPage::did_get_selected_text(u64 request_id, ByteString selection)
{
    view().did_receive_selected_text({}, *this, request_id, move(selection));
}

void WebContentPage::did_get_dictionary_lookup(u64 request_id, Optional<DictionaryLookup> lookup)
{
    // The page hosting the tab's focused navigable gives the baseline origin in the viewport of its local root.
    if (lookup.has_value() && lookup->baseline_origin.has_value())
        lookup->baseline_origin->translate_by(view().traversable().focused_navigable_host_offset().to_type<int>());
    view().did_receive_dictionary_lookup({}, *this, request_id, move(lookup));
}

void WebContentPage::did_execute_js_console_input(DebuggerValue result)
{
    if (displays_tab()) {
        if (view().on_received_js_console_result)
            view().on_received_js_console_result(move(result));
    }
}

void WebContentPage::did_output_js_console_message(ConsoleOutput console_output)
{
    if (displays_tab()) {
        if (view().on_console_message)
            view().on_console_message(move(console_output));
    }
}

void WebContentPage::did_block_resource(URL::URL url, String kind)
{
    view().did_block_resource({}, url, kind);
}

void WebContentPage::did_start_network_request(u64 request_id, URL::URL url, ByteString method, Vector<HTTP::Header> request_headers, ByteBuffer request_body, Optional<String> initiator_type, String referrer_policy, bool is_navigation_request, Web::Fetch::Infrastructure::RequestPriority priority)
{
    if (displays_tab()) {
        if (view().on_network_request_started)
            view().on_network_request_started(request_id, url, method, request_headers, move(request_body), move(initiator_type), move(referrer_policy), is_navigation_request, priority);
    }
}

// NB: A document that took over the response body of a navigation the Hub fetched reports the rest of it under the
//     Hub's id for the request, to the tab whose DevTools show the navigation, which its page need not display.
Optional<ViewImplementation&> WebContentPage::view_for_network_activity(u64 request_id) const
{
    if (displays_tab())
        return view();
    if (ViewImplementation::is_ui_process_network_request_id(request_id))
        return traversable().view();
    return {};
}

void WebContentPage::did_receive_network_response_body(u64 request_id, ByteBuffer data)
{
    if (auto view = view_for_network_activity(request_id); view.has_value() && view->on_network_response_body_received)
        view->on_network_response_body_received(request_id, move(data));
}

void WebContentPage::did_finish_network_request(u64 request_id, u64 body_size, Requests::RequestTimingInfo timing_info, Optional<Requests::NetworkError> network_error)
{
    if (auto view = view_for_network_activity(request_id); view.has_value() && view->on_network_request_finished)
        view->on_network_request_finished(request_id, body_size, timing_info, network_error);
}

void WebContentPage::did_request_set_prompt_text(Utf16String message)
{
    if (view().on_request_set_prompt_text)
        view().on_request_set_prompt_text(message);
}

void WebContentPage::did_request_accept_dialog()
{
    if (view().on_request_accept_dialog)
        view().on_request_accept_dialog();
}

void WebContentPage::did_request_dismiss_dialog()
{
    if (view().on_request_dismiss_dialog)
        view().on_request_dismiss_dialog();
}

void WebContentPage::did_request_document_cookie_version_index(Web::HTML::EnvironmentId environment_id, i64 document_id, String domain)
{
    auto environment = hosted_environment(environment_id);
    if (!environment.has_value() || environment->origin().is_opaque() || domain != environment->origin().host().serialize().to_ascii_lowercase())
        return;

    if (displays_tab()) {
        if (auto document_index = view().ensure_document_cookie_version_index({}, domain); !document_index.is_error())
            async_set_document_cookie_version_index(document_id, document_index.value());
    }
}

void WebContentPage::clear_storage_for_testing(Web::StorageAPI::StorageEndpointType storage_endpoint, Web::HTML::EnvironmentId const& environment_id)
{
    auto canonical_key = canonical_storage_key(environment_id);
    auto* storage_jar = this->storage_jar(storage_endpoint);
    if (canonical_key.has_value() && storage_jar)
        storage_jar->clear_storage_key(storage_endpoint, *canonical_key);
}

Optional<u64> WebContentPage::connect_to_indexed_db(Web::HTML::EnvironmentId const& environment_id)
{
    auto canonical_key = canonical_storage_key(environment_id);
    if (!canonical_key.has_value())
        return {};
    return IndexedDBRegistry::the().connect(client().session(), *canonical_key, client());
}

Messages::WebContentClient::ConnectToStorageAreaResponse WebContentPage::connect_to_storage_area(Web::StorageAPI::StorageEndpointType storage_endpoint, Web::HTML::EnvironmentId environment_id)
{
    auto canonical_key = canonical_storage_key(environment_id);
    auto* storage_jar = this->storage_jar(storage_endpoint);
    if (!canonical_key.has_value() || !storage_jar)
        return { {}, {}, {}, 0 };

    auto connection = StorageAreaRegistry::the().connect(client(), *storage_jar, storage_endpoint, *canonical_key);
    if (!connection.has_value())
        return { {}, {}, {}, 0 };

    Vector<Utf16String> keys;
    Vector<Utf16String> values;
    keys.ensure_capacity(connection->items.size());
    values.ensure_capacity(connection->items.size());
    for (auto& item : connection->items) {
        keys.unchecked_append(move(item.key));
        values.unchecked_append(move(item.value));
    }
    return { connection->id, move(keys), move(values), connection->usage };
}

void WebContentPage::did_change_needs_beforeunload_check(bool needs_beforeunload_check)
{
    m_needs_beforeunload_check = needs_beforeunload_check;
    m_has_reported_needs_beforeunload_check = true;
}

void WebContentPage::did_change_had_user_edits(bool had_user_edits)
{
    m_had_user_edits = had_user_edits;
}

void WebContentPage::did_save_session_history_entry_state(Web::HTML::CrossProcessId navigable_id, Web::HTML::SessionHistoryEntryPersistedState persisted_state)
{
    if (!has_traversable())
        return;
    // NB: A page saves the state of the documents it hosts alone.
    auto navigable = hosted_navigable(navigable_id);
    if (!navigable.has_value() || !hosts_active_document_of(*navigable))
        return;
    traversable().save_session_history_entry_persisted_state({}, *navigable, persisted_state);
}

void WebContentPage::did_save_session_history_entry_states()
{
    if (!has_traversable())
        return;
    if (auto view = traversable().view(); view.has_value())
        view->did_save_session_history_entry_states({}, *this);
}

// https://html.spec.whatwg.org/multipage/interaction.html#transient-activation-duration
static constexpr auto transient_activation_duration = AK::Duration::from_seconds(5);

void WebContentPage::give_user_activation()
{
    m_last_user_activation = MonotonicTime::now();
}

void WebContentPage::give_sticky_activation_to_window_of(Web::HTML::CrossProcessId document_id)
{
    traversable().for_each_in_inclusive_subtree([&](CanonicalNavigable const& navigable) {
        auto document = navigable.document_with_id(document_id);
        if (!document || document->host() != this)
            return IterationDecision::Continue;
        navigable.give_sticky_activation_to_window_of(*document);
        return IterationDecision::Break;
    });
}

void WebContentPage::notify_about_user_activation(Web::HTML::CrossProcessId document_id)
{
    give_user_activation();
    async_notify_about_user_activation(document_id);
}

// NB: The internals object of a test, and a WebDriver input command in the page it runs in, dispatch input as though
//     the user produced it.
static bool may_synthesize_input(WebContentPage const& page)
{
    if (WebContentClient::renderers_may_synthesize_input_for_testing())
        return true;
    auto view = page.traversable().view();
    return view.has_value() && view->is_running_webdriver_input_command_in(page);
}

bool WebContentPage::consume_extension_user_activation(Web::HTML::CrossProcessId document_id)
{
    auto had_transient_activation = consume_transient_user_activation();
    auto click = m_extension_clicks.find(document_id);
    if (click == m_extension_clicks.end() || !click->value->is_active())
        return had_transient_activation;
    click->value->consumed = true;
    return true;
}

bool WebContentPage::has_extension_user_activation(Web::HTML::CrossProcessId document_id) const
{
    auto click = m_extension_clicks.find(document_id);
    return (click != m_extension_clicks.end() && click->value->is_active()) || has_transient_user_activation();
}

bool WebContentPage::has_transient_user_activation() const
{
    // NB: Automation lets a renderer synthesize the input that gives it activation.
    if (may_synthesize_input(*this))
        return true;
    if (m_last_user_activation.has_value() && MonotonicTime::now() - *m_last_user_activation < transient_activation_duration)
        return true;
    auto view = traversable().view();
    return view.has_value() && view->is_delivering_user_activation_to(*this);
}

// NB: The UI process consumes its activation only where the renderer consumes the activation of its windows too, so
//     the two agree on what is left of it. As the renderer does, it consumes the activation every page of the tab has
//     from input they finished handling, along with that of the input the page is handling, which the renderer gave
//     the activation it consumes. A page whose activation comes only from input it has yet to finish handling consumes
//     that of the earliest such input. Input queued behind keeps its activation either way, as the renderer gives
//     activation anew for each press it handles.
bool WebContentPage::consume_transient_user_activation()
{
    if (!has_transient_user_activation())
        return false;

    auto has_activation_of_handled_input = m_last_user_activation.has_value() && MonotonicTime::now() - *m_last_user_activation < transient_activation_duration;
    auto& top_level_traversable = traversable().top_level_traversable();
    top_level_traversable.for_each_hosting_page([](WebContentPage& page) {
        page.m_last_user_activation.clear();
    });
    if (auto view = top_level_traversable.view(); view.has_value()) {
        if (has_activation_of_handled_input)
            view->consume_user_activation_of_input_handled_by({}, *this);
        else
            view->consume_user_activation_of_input_in_flight_to({}, *this);
    }
    return true;
}

void WebContentPage::did_consume_user_activation(Web::HTML::UserActivationConsumption consumption)
{
    auto& page_host = this->traversable();
    page_host.top_level_traversable().for_each_hosting_page([&](WebContentPage& page) {
        if (&page == this)
            return;
        page.async_consume_user_activation(consumption);
    });
}

// https://html.spec.whatwg.org/multipage/interaction.html#activation-notification
// NB: The renderer ran the steps for input in the document with the given ID, and notified the windows this page hosts.
//     The windows of the steps that other pages host are notified here.
void WebContentPage::did_notify_about_user_activation(Web::HTML::CrossProcessId document_id)
{
    // NB: The renderer runs the steps for input the view is delivering to it, and it sends this before it reports that
    //     it finished handling that input. So any other claim is a renderer handing out activation for input it never
    //     got, unless automation lets it synthesize input.
    if (!may_synthesize_input(*this)) {
        auto view = traversable().view();
        if (!view.has_value() || !view->is_delivering_user_activation_to(*this))
            return;
    }

    HashTable<Web::HTML::CrossProcessId> notified_document_ids;
    CanonicalNavigable const* navigable = nullptr;
    for_each_navigable_with_a_hosted_active_document([&](CanonicalNavigable const& hosted_navigable) {
        auto hosted_document_id = hosted_navigable.active_document().id();
        notified_document_ids.set(hosted_document_id);
        if (hosted_document_id == document_id)
            navigable = &hosted_navigable;
        return IterationDecision::Continue;
    });
    if (navigable)
        navigable->run_activation_notification_steps_for_active_document(notified_document_ids);
}

void WebContentPage::webdriver_user_prompt_handling_complete(u64 request_id, Web::WebDriver::Response response)
{
    if (displays_tab())
        view().did_complete_webdriver_user_prompt_handling({}, request_id, move(response));
}

void WebContentPage::webdriver_did_set_current_browsing_context(u64 command_id, Web::HTML::CrossProcessId navigable_id)
{
    view().did_set_webdriver_current_browsing_context({}, *this, command_id, navigable_id);
}

void WebContentPage::webdriver_command_complete(u64 command_id, Web::WebDriver::Response response)
{
    view().did_complete_webdriver_content_command(*this, command_id, move(response));
}

void WebContentPage::webdriver_bidi_event(Web::HTML::CrossProcessId navigable_id, String name, JsonValue params)
{
    if (auto* webdriver_bidi = WebDriverBiDi::the())
        webdriver_bidi->did_receive_event(*this, navigable_id, name, move(params));
}

void WebContentPage::webdriver_bidi_navigation_event(Web::HTML::CrossProcessId navigable_id, String name, Optional<Utf16String> navigation_id, URL::URL url)
{
    if (auto* webdriver_bidi = WebDriverBiDi::the())
        webdriver_bidi->did_receive_navigation_event(*this, navigable_id, name, move(navigation_id), move(url));
}

void WebContentPage::did_update_resource_count(i32 count_waiting)
{
    if (displays_tab()) {
        if (view().on_resource_status_change)
            view().on_resource_status_change(count_waiting);
    }
}

// Only WebDriver's window commands and the internals object of a test ask for a change to the window.
static bool may_change_window(WebContentPage& page, StringView message)
{
    if (WebContentClient::renderers_may_synthesize_input_for_testing())
        return true;
    if (auto view = page.traversable().view(); view.has_value() && view->is_running_webdriver_window_command_in(page))
        return true;
    page.client().did_misbehave(message, "not driven by WebDriver or a test"sv);
    return false;
}

void WebContentPage::did_request_restore_window()
{
    if (!may_change_window(*this, "did_request_restore_window"sv))
        return;
    if (view().on_restore_window)
        view().on_restore_window();
}

void WebContentPage::did_request_reposition_window(Gfx::IntPoint position, u64 completion_id)
{
    if (!may_change_window(*this, "did_request_reposition_window"sv))
        return;
    if (view().on_reposition_window)
        view().on_reposition_window(position);
    async_did_complete_window_rect_request(completion_id);
}

void WebContentPage::did_request_resize_window(Gfx::IntSize size, u64 completion_id)
{
    if (!may_change_window(*this, "did_request_resize_window"sv))
        return;
    if (view().on_resize_window)
        view().on_resize_window(size);
    async_did_complete_window_rect_request(completion_id);
}

void WebContentPage::did_request_maximize_window(u64 completion_id)
{
    if (!may_change_window(*this, "did_request_maximize_window"sv))
        return;
    if (view().on_maximize_window)
        view().on_maximize_window();
    async_did_complete_window_rect_request(completion_id);
}

void WebContentPage::did_request_minimize_window()
{
    if (!may_change_window(*this, "did_request_minimize_window"sv))
        return;
    if (view().on_minimize_window)
        view().on_minimize_window();
}

void WebContentPage::did_request_fullscreen_window()
{
    // Element fullscreen needs and consumes the activation of the user's input, which the renderer checks. A
    // compromised renderer skips that check. The process of an isolated iframe asks for the window of its tab itself.
    // NB: WebDriver's Fullscreen Window command makes the document element fullscreen with no input from the user.
    auto tab_view = traversable().view();
    auto is_webdriver_window_command = tab_view.has_value() && tab_view->is_running_webdriver_window_command_in(*this);
    if (!is_webdriver_window_command && !consume_transient_user_activation()) {
        async_deny_fullscreen_window();
        return;
    }
    if (view().on_fullscreen_window)
        view().on_fullscreen_window();
}

void WebContentPage::did_request_exit_fullscreen()
{
    if (view().on_exit_fullscreen_window)
        view().on_exit_fullscreen_window();
}

void WebContentPage::did_stop_middle_button_scroll(u64 input_event_id)
{
    auto* view = view_if_exists();
    if (!view || !view->m_middle_button_scroll.has_value())
        return;
    auto& scroll = *view->m_middle_button_scroll;
    if (scroll.input_event_id == input_event_id && scroll.document && scroll.document->host() == this)
        view->m_middle_button_scroll.clear();
}

void WebContentPage::did_request_pointer_lock(Web::HTML::CrossProcessId document_id, bool has_transient_activation)
{
    // NB: A page that lost its view, as one that is closing, has no pointer to lock.
    if (auto* view = view_if_exists())
        view->request_pointer_lock({}, *this, document_id, has_transient_activation);
    else
        async_answer_pointer_lock_request(Web::PointerLockResponse::Denied);
}

void WebContentPage::did_release_pointer_lock(bool released_by_document)
{
    if (auto* view = view_if_exists())
        view->release_pointer_lock({}, *this, released_by_document);
}

void WebContentPage::did_exit_picture_in_picture()
{
    PictureInPictureManager::the().close_window(*this);
}

void WebContentPage::did_change_picture_in_picture_video_size(Gfx::IntSize video_size)
{
    PictureInPictureManager::the().video_size_did_change(*this, video_size);
}

void WebContentPage::did_change_picture_in_picture_player_controls_visibility(bool shown)
{
    view().did_change_picture_in_picture_player_controls_visibility({}, shown);
}

void WebContentPage::did_request_file(ByteString path, i32 request_id)
{
    // NB: The renderer's sandbox keeps it out of the local file system, so this is the only way it can read a file.
    //     Answer only a process that has hosted local file content.
    if (!client().may_read_local_files()) {
        async_handle_file_return(EACCES, {}, request_id);
        return;
    }

    auto file = open_local_file_for_renderer(path);
    if (file.is_error())
        async_handle_file_return(file.error().code(), {}, request_id);
    else
        async_handle_file_return(0, file.release_value(), request_id);
}

namespace {

// The document that sent a request of the API of an extension, with its navigable and its URL.
struct ExtensionRequestSender {
    CanonicalNavigable const& navigable;
    CanonicalDocument const& document;
    URL::URL const& url;
};

}

// NB: A document sends requests before it is active too: the page runs its scripts, and the content scripts that run at
//     document_start, as it creates it. The Hub takes a request of a document that the page hosts only if it is the
//     active document of its navigable, or the document that the navigable commits next, and the predicate accepts
//     it. Its URL is that of its history entry when it is active, and the URL it was created with before.
static Optional<ExtensionRequestSender> extension_request_sender(WebContentPage const& page, Web::HTML::CrossProcessId document_id, Function<bool(CanonicalNavigable const&, CanonicalDocument const&)> const& predicate)
{
    Optional<ExtensionRequestSender> sender;
    page.traversable().for_each_in_inclusive_subtree([&](CanonicalNavigable const& navigable) {
        if (page.hosts_active_document_of(navigable) && navigable.active_document().id() == document_id) {
            if (predicate(navigable, navigable.active_document()))
                sender = ExtensionRequestSender { navigable, navigable.active_document(), navigable.active_document_url() };
            return IterationDecision::Break;
        }
        auto document = navigable.document_to_commit();
        if (!document || document->id() != document_id)
            return IterationDecision::Continue;
        if (document->host() == &page && predicate(navigable, *document))
            sender = ExtensionRequestSender { navigable, *document, document->creation_url() };
        return IterationDecision::Break;
    });
    return sender;
}

// A process that hosts an extension's pages may load each of its files, and any other only the web-accessible files of
// extensions. The response does not tell a file the process may not load from one that does not exist.
void WebContentPage::did_request_extension_resource(URL::URL url, ByteString method, Optional<Web::HTML::CrossProcessId> client_document_id, bool has_origin_of_url_unlike_client, Optional<URL::URL> document_url, Optional<URL::URL> url_that_redirected, ByteString web_request_type, i32 request_id)
{
    auto extension = Application::extension_registry().extension_for_url(url);
    // NB: A page of a private session loads only the files of extensions that run in private sessions.
    if (!extension || !HTTP::is_method(method) || !extension->may_run_in(client().is_private())) {
        async_handle_extension_resource_return(request_id, {}, {});
        return;
    }
    auto access = client().hosted_extension() == extension ? ExtensionResourceAccess::All : ExtensionResourceAccess::WebAccessibleOnly;
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/Content_scripts#xhr_and_fetch
    // NB: In Manifest V2, the content scripts of an extension load each of its files, with its origin, in a document in
    //     which they run. The process can claim this for its own scripts too, so it can read the files of an extension
    //     whose content scripts, which it has already, run in one of its documents.
    if (access == ExtensionResourceAccess::WebAccessibleOnly && has_origin_of_url_unlike_client && client_document_id.has_value() && extension->manifest_version() == 2
        && extension_request_sender(*this, *client_document_id, [&](CanonicalNavigable const& navigable, CanonicalDocument const& document) { return ExtensionContentScripts::run_in(*extension, *this, navigable, document); }).has_value())
        access = ExtensionResourceAccess::All;
    // NB: A sandboxed document of one of the extension's pages loads the files of the extension as that page does.
    //     Site isolation hosts it only with other sandboxed documents of the extension's pages, and what they made.
    if (access == ExtensionResourceAccess::WebAccessibleOnly && client().extension_of_hosted_sandboxed_documents() == extension && client_document_id.has_value()
        && extension_request_sender(*this, *client_document_id, [&](CanonicalNavigable const&, CanonicalDocument const& document) {
               return document.origin().is_opaque() && has_flag(document.active_sandboxing_flag_set(), Web::HTML::SandboxingFlagSet::SandboxedOrigin)
                   && Application::extension_registry().extension_for_url(document.creation_url()) == extension;
           })
            .has_value())
        access = ExtensionResourceAccess::All;

    // NB: The requester is the document that the process names, if this page hosts it or one was populated for this
    //     page to host, with the origin that the Hub knows it by. A request that names no such document comes from no
    //     one the Hub knows. A process can name any document that it hosts, which site isolation keeps to documents of
    //     one site, so it can claim to be another document of that site, but never one of another site.
    ExtensionResourceRequester requester;
    ExtensionWebRequest web_request { .id = 0, .url = url, .method = move(method), .resource_type = move(web_request_type), .document_url = {}, .request_headers = {}, .status_code = {}, .response_headers = {}, .from_cache = false, .tab_id = ExtensionTabs::tab_of_page(*this), .redirect_url = {}, .error = {}, .frame_id = 0, .parent_frame_id = -1, .is_of_background_page = false };
    if (client_document_id.has_value()) {
        if (auto document = hosted_document_with_id(*client_document_id)) {
            requester.origin = document->origin();
            if (document_url.has_value())
                (void)rebind_blob_url_entry(client().session().blob_url_store.ptr(), *document_url);
            // NB: The document's URL may have changed since it was created, by pushState(), which the Hub may not have
            //     heard of yet. The process can name only a URL of the document's origin, as pushState() can. What it
            //     names is the fallback base URL, which for an about:srcdoc or about:blank document is its parent's, so
            //     such a document keeps its own.
            if (document_url.has_value() && document->creation_url().scheme() != "about"sv && document_url->origin().is_same_origin(document->origin()))
                web_request.document_url = move(document_url);
            else
                web_request.document_url = document->creation_url();
            auto frame = ExtensionWebRequests::frame_of_document(*this, *client_document_id);
            web_request.frame_id = frame.frame_id;
            web_request.parent_frame_id = frame.parent_frame_id;
        }
    }
    // NB: The process can only narrow what it loads by naming the URL that redirected: the extension's own process may
    //     load every file of the extension anyway.
    if (url_that_redirected.has_value())
        (void)rebind_blob_url_entry(client().session().blob_url_store.ptr(), *url_that_redirected);
    if (url_that_redirected.has_value() && !extension->narrow_access_after_redirect(url.serialize_path(), *url_that_redirected, access, requester)) {
        async_handle_extension_resource_return(request_id, {}, {});
        return;
    }
    web_request.is_private = client().is_private() == IsPrivate::Yes;
    ExtensionWebRequests::will_load_extension_resource(move(web_request), m_resource_requester_id, [page = NonnullRefPtr { *this }, extension = extension.release_nonnull(), path = url.serialize_path(), access, requester, request_id](bool may_load) {
        if (!page->is_open())
            return;
        if (!may_load) {
            page->async_handle_extension_resource_return(request_id, {}, {});
            return;
        }
        extension->read_resource_in_background(path, access, requester, [page, request_id](Optional<ExtensionResource> resource) {
            if (!page->is_open())
                return;
            if (!resource.has_value()) {
                page->async_handle_extension_resource_return(request_id, {}, {});
                return;
            }
            page->async_handle_extension_resource_return(request_id, move(resource->data), move(resource->response_headers));
        });
    });
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/MessageSender
// NB: A page of the extension in a tab, or in a frame of one, tells its tab and its frame, as a content script does. The
//     background page and popups are in no tab.
static JsonObject extension_page_sender(Extension const& extension, WebContentPage const& page, ExtensionRequestSender const& sender)
{
    JsonObject message_sender;
    message_sender.set("id"sv, extension.id());
    message_sender.set("url"sv, sender.url.serialize());
    message_sender.set("origin"sv, sender.document.origin().serialize());
    if (auto tab = ExtensionTabs::tab_json_of_page(extension, page); tab.has_value()) {
        auto tab_json = MUST(JsonValue::from_string(*tab));
        if (auto window_id = tab_json.as_object().get("windowId"sv); window_id.has_value())
            message_sender.set("windowId"sv, *window_id);
        message_sender.set("tab"sv, move(tab_json));
        message_sender.set("frameId"sv, sender.navigable.extension_frame_id());
    }
    return message_sender;
}

// NB: An extension that reloads itself each time it starts would reload for ever, so it may reload only so many times in
//     a short while, after which a request to reload is ignored.
static constexpr size_t max_fast_extension_reloads = 5;
static constexpr AK::Duration fast_extension_reload_period = AK::Duration::from_seconds(10);

static void reload_extension_soon(Extension const& extension)
{
    static NeverDestroyed<HashMap<String, Vector<MonotonicTime>>> recent_reloads;
    auto now = MonotonicTime::now();
    auto& reloads = recent_reloads->ensure(extension.id());
    reloads.remove_all_matching([&](auto time) { return now - time >= fast_extension_reload_period; });
    if (reloads.size() >= max_fast_extension_reloads) {
        warnln("The extension {} reloaded too often in a short while, so it does not reload now", extension.id());
        return;
    }
    reloads.append(now);
    // NB: Reloading closes the pages of the extension, which may include the one that asked, so it happens once this
    //     request is handled. The extension may have unloaded meanwhile, so it reloads only if it is still loaded.
    Core::deferred_invoke([extension = NonnullRefPtr { extension }] {
        if (!extension->is_loaded())
            return;
        (void)Application::the().reload_extension(extension->id());
    });
}

// NB: Only the documents of the extension's own origin, in the process that hosts its pages, get its API. A request
//     that claims to come from any other document, or from one that is no longer active or to become active next,
//     gets an error, so that the promise of its call settles.
void WebContentPage::did_send_extension_api_request(Web::HTML::CrossProcessId document_id, Optional<String> content_script_extension_uuid, u64 request_id, String namespace_name, String function_name, String arguments_json)
{
    // NB: The Hub reads only what it has a function for, and no more of it than that function takes.
    if (auto error = Extension::check_api_request(client().is_private(), namespace_name, function_name, arguments_json.bytes().size()); error.has_value()) {
        async_deliver_extension_api_response(document_id, content_script_extension_uuid, request_id, move(error), {});
        return;
    }

    if (content_script_extension_uuid.has_value()) {
        did_send_content_script_api_request(document_id, *content_script_extension_uuid, request_id, namespace_name, function_name, arguments_json);
        return;
    }

    auto extension = client().hosted_extension();
    auto sender = extension_request_sender(*this, document_id, [&](CanonicalNavigable const&, CanonicalDocument const& document) {
        return extension && document.extension_uuid() == extension->uuid();
    });
    if (!sender.has_value()) {
        async_deliver_extension_api_response(document_id, {}, request_id, "The document cannot use the API of the extension"_string, {});
        return;
    }

    // NB: The process of a page of an extension in a private session is private only for one that runs there. A page
    //     that claims otherwise speaks for no such extension.
    if (!extension->may_run_in(client().is_private())) {
        async_deliver_extension_api_response(document_id, {}, request_id, "The extension does not run in private browsing"_string, {});
        return;
    }

    // NB: The browser looks up names for extensions in the session that is not private, which is to learn nothing of
    //     what a private session does.
    if (client().is_private() == IsPrivate::Yes && namespace_name == "dns"sv) {
        async_deliver_extension_api_response(document_id, {}, request_id, "dns is not available in private browsing"_string, {});
        return;
    }

    if (namespace_name == "commands"sv) {
        auto answer = Application::extension_registry().command_request(extension->id(), function_name, arguments_json);
        if (answer.is_error()) {
            async_deliver_extension_api_response(document_id, {}, request_id, answer.release_error(), {});
            return;
        }
        if (function_name != "getAll"sv)
            Application::the().extensions_did_change();
        if (!answer.value().change.is_empty()) {
            for_each_extension_document(*extension, [&](WebContentPage& page, Web::HTML::CrossProcessId id) { page.async_deliver_extension_event(id, {}, 0, "commands.onChanged"_string, answer.value().change); }, IncludeDocumentsToCommit::Yes);
        }
        async_deliver_extension_api_response(document_id, {}, request_id, {}, move(answer.value().result));
        return;
    }

    if (namespace_name == "cookies"sv) {
        ExtensionCookies::handle_request(*this, *extension, document_id, request_id, function_name, arguments_json);
        return;
    }

    if (namespace_name == "downloads"sv) {
        ExtensionDownloads::handle_request(*this, *extension, document_id, request_id, function_name, arguments_json);
        return;
    }

    // NB: Private sessions keep no history, and the closed tabs that are kept are those outside them.
    if (namespace_name.is_one_of("history"sv, "bookmarks"sv, "sessions"sv)) {
        ExtensionPlaces::handle_request(*this, *extension, document_id, request_id, namespace_name, function_name, arguments_json);
        return;
    }

    if (namespace_name == "webNavigation"sv && function_name.is_one_of("getFrame"sv, "getAllFrames"sv)) {
        ExtensionWebNavigation::handle_frames_request(*this, *extension, document_id, request_id, function_name, arguments_json);
        return;
    }

    if (namespace_name.is_one_of("sidebarAction"sv, "sidePanel"sv)) {
        auto run = [extension, document_id, request_id, namespace_name, function_name, arguments_json, activated = has_extension_user_activation(document_id)](WebContentPage& page, CanonicalNavigable const& source) {
            auto view = source.top_level_traversable().view();
            auto result = ExtensionActions::handle_sidebar_request(*extension, view.has_value() ? ExtensionTabs::window_id_of(*view) : Optional<u64> {}, activated, namespace_name, function_name, arguments_json);
            if (result.is_error())
                page.async_deliver_extension_api_response(document_id, {}, request_id, result.release_error(), {});
            else
                page.async_deliver_extension_api_response(document_id, {}, request_id, {}, result.release_value());
        };
        Optional<u64> tab_id;
        if (auto arguments = JsonValue::from_string(arguments_json); !arguments.is_error() && arguments.value().is_array()) {
            auto const& array = arguments.value().as_array();
            if (array.size() == 1 && array[0].is_object())
                tab_id = array[0].as_object().get_u64("tabId"sv);
        }
        if (tab_id.has_value()) {
            auto after_placement = [page = NonnullRefPtr { *this }, document_id, request_id, run, source = sender->navigable.make_weak_ptr()] {
                if (!page->is_open())
                    return;
                if (!source || !page->hosted_document_with_id(document_id)) {
                    page->async_deliver_extension_api_response(document_id, {}, request_id, "The document cannot use the API of the extension"_string, {});
                    return;
                }
                run(*page, *source);
            };
            if (ExtensionTabs::when_placed(*this, { &*tab_id, 1 }, move(after_placement)))
                return;
        }
        run(*this, sender->navigable);
        return;
    }

    if (namespace_name.is_one_of("action"sv, "browserAction"sv, "pageAction"sv)) {
        auto view = sender->navigable.top_level_traversable().view();
        auto current_window = view.has_value() ? ExtensionTabs::window_id_of(*view) : Optional<u64> {};
        ExtensionActions::handle_request(*this, *extension, current_window, has_extension_user_activation(document_id), document_id, request_id, namespace_name, function_name, arguments_json);
        return;
    }

    if (namespace_name == "management"sv) {
        auto answer = Application::extension_registry().management_request(*extension, function_name, arguments_json);
        if (answer.error.has_value())
            async_deliver_extension_api_response(document_id, {}, request_id, answer.error.release_value(), {});
        else
            async_deliver_extension_api_response(document_id, {}, request_id, {}, move(answer.result_json));
        return;
    }

    if (namespace_name == "runtime"sv && function_name == "openOptionsPage"sv) {
        auto opener = sender->navigable.top_level_traversable().view();
        auto result = ExtensionTabs::open_options_page(*extension, opener, [page = NonnullRefPtr { *this }, document_id, request_id] {
            if (page->is_open())
                page->async_deliver_extension_api_response(document_id, {}, request_id, {}, {});
        });
        if (result.is_error())
            async_deliver_extension_api_response(document_id, {}, request_id, result.release_error(), {});
        return;
    }

    if (namespace_name == "tabs"sv) {
        ExtensionTabs::handle_request(*this, *extension, sender->navigable, sender->url, document_id, request_id, function_name, arguments_json);
        return;
    }

    // NB: The windows that tabs are in are those of the tabs API, so its functions run under their qualified names.
    if (namespace_name == "windows"sv) {
        auto qualified_name = MUST(String::formatted("windows.{}", function_name));
        ExtensionTabs::handle_request(*this, *extension, sender->navigable, sender->url, document_id, request_id, qualified_name, arguments_json);
        return;
    }

    // NB: The functions of the search API load the search into a tab, as tabs.update() and tabs.create() do.
    if (namespace_name == "search"sv && function_name.is_one_of("get"sv, "query"sv, "search"sv)) {
        auto qualified_name = MUST(String::formatted("search.{}", function_name));
        ExtensionTabs::handle_request(*this, *extension, sender->navigable, sender->url, document_id, request_id, qualified_name, arguments_json);
        return;
    }

    // NB: The functions of the scripting API that put content into tabs are run as those of the tabs API are, under
    //     their qualified names.
    if (namespace_name == "scripting"sv && function_name.is_one_of("executeScript"sv, "insertCSS"sv, "removeCSS"sv)) {
        auto qualified_name = MUST(String::formatted("scripting.{}", function_name));
        ExtensionTabs::handle_request(*this, *extension, sender->navigable, sender->url, document_id, request_id, qualified_name, arguments_json);
        return;
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/permissions/request
    // NB: The Hub goes by the activation of the input that it delivered to the page, whatever the process claims. Each
    //     request takes the activation, as the renderer does, so that a page cannot ask again without the user acting
    //     again, and the two agree on what is left of it.
    if (namespace_name == "permissions"sv && function_name == "request"sv && !consume_extension_user_activation(document_id)) {
        async_deliver_extension_api_response(document_id, {}, request_id, "permissions.request may only be called from a user input handler"_string, {});
        return;
    }

    auto answer = extension->handle_api_request(document_id, Extension::APIRequester::ExtensionPage, namespace_name, function_name, arguments_json);
    if (namespace_name.is_one_of("webRequest"sv, "contentScripts"sv, "declarativeNetRequest"sv))
        ExtensionWebRequests::listeners_may_have_changed();
    if (auto* background_page = extension->background_page(); background_page && namespace_name == "webRequest"sv)
        background_page->web_request_listeners_did_change(document_id);
    if (namespace_name == "alarms"sv)
        extension->schedule_alarms();
    // NB: The extensions hear of a change of a setting before the call that made it resolves.
    if (namespace_name.starts_with_bytes("privacy."sv))
        Application::the().extension_settings_may_have_changed();
    switch (answer.kind) {
    case ExtensionAPIAnswer::Kind::Result:
        async_deliver_extension_api_response(document_id, {}, request_id, {}, move(answer.value));
        break;
    case ExtensionAPIAnswer::Kind::Error:
        async_deliver_extension_api_response(document_id, {}, request_id, move(answer.value), {});
        break;
    case ExtensionAPIAnswer::Kind::DeliverMessage: {
        send_extension_message(*extension, document_id, {}, extension_page_sender(*extension, *this, *sender), request_id, answer.value);
        break;
    }
    case ExtensionAPIAnswer::Kind::StorageChanged:
        fire_storage_changed(*extension, answer.value);
        async_deliver_extension_api_response(document_id, {}, request_id, {}, {});
        break;
    case ExtensionAPIAnswer::Kind::Connect: {
        ExtensionPorts::connect(*extension, { this, document_id, {} }, extension_page_sender(*extension, *this, *sender).serialized(), request_id, answer.value);
        break;
    }
    case ExtensionAPIAnswer::Kind::PostPortMessage:
        ExtensionPorts::post_message(*extension, { this, document_id, {} }, request_id, answer.port_id, answer.value);
        break;
    case ExtensionAPIAnswer::Kind::DisconnectPort:
        ExtensionPorts::disconnect(*extension, { this, document_id, {} }, request_id, answer.port_id);
        break;
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/reload
    case ExtensionAPIAnswer::Kind::Reload:
        async_deliver_extension_api_response(document_id, {}, request_id, {}, {});
        reload_extension_soon(*extension);
        break;
    case ExtensionAPIAnswer::Kind::LaunchWebAuthFlow:
        ExtensionIdentity::launch(*extension, *this, document_id, request_id, sender->navigable.top_level_traversable().view(), answer.value);
        break;
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/dns/resolve
    case ExtensionAPIAnswer::Kind::ResolveHost: {
        // NB: The lookup goes through the resolver that the requests of the session use, so that the DNS settings of
        //     the browser apply to it. A lookup that cannot start is one that found nothing.
        auto on_resolved = [page = NonnullRefPtr { *this }, extension = extension.release_nonnull(), document_id, request_id, arguments_json = move(arguments_json)](Vector<ByteString> addresses, ByteString canonical_name) {
            auto record = extension->dns_record(arguments_json, addresses, canonical_name);
            if (!page->is_open())
                return;
            if (record.kind == ExtensionAPIAnswer::Kind::Result)
                page->async_deliver_extension_api_response(document_id, {}, request_id, {}, move(record.value));
            else
                page->async_deliver_extension_api_response(document_id, {}, request_id, move(record.value), {});
        };
        // NB: The Hub names the host, and how the lookup may use what the resolver remembers.
        auto lookup = MUST(JsonValue::from_string(answer.value)).as_object();
        auto cache_use = Requests::RequestClient::HostCacheUse::Normal;
        if (lookup.get_bool("cacheOnly"sv).value_or(false))
            cache_use = Requests::RequestClient::HostCacheUse::Only;
        else if (lookup.get_bool("bypassCache"sv).value_or(false))
            cache_use = Requests::RequestClient::HostCacheUse::Bypass;
        auto instance = Application::request_server_manager().browser_instance(Application::default_session());
        if (instance.is_error() || !instance.value()->ui_client().is_open())
            on_resolved({}, {});
        else
            instance.value()->ui_client().resolve_host(lookup.get_string("host"sv)->to_byte_string(), cache_use, move(on_resolved));
        break;
    }
    case ExtensionAPIAnswer::Kind::RequestPermissions:
        Application::the().request_extension_permissions(*extension, *this, document_id, request_id, answer.value);
        break;
    case ExtensionAPIAnswer::Kind::RemovePermissions:
        if (!Application::the().remove_extension_permissions(*extension, answer.value)) {
            async_deliver_extension_api_response(document_id, {}, request_id, "The permissions could not be removed"_string, {});
            break;
        }
        async_deliver_extension_api_response(document_id, {}, request_id, {}, "true"_string);
        break;
    case ExtensionAPIAnswer::Kind::ConnectNative:
        ExtensionPorts::connect_to_native_application(*extension, { this, document_id, {} }, request_id, answer.value);
        break;
    }
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/Content_scripts#webextension_apis
// NB: The process may be compromised, and claim to run the content scripts of any extension in any document. The Hub
//     believes it only for a document that this page hosts, which is active or which its navigable commits next, and
//     in which the content scripts of the extension run, and runs only the functions of the API of content scripts for
//     it. Any other request gets an error, so that the
//     promise of its call settles.
void WebContentPage::did_send_content_script_api_request(Web::HTML::CrossProcessId document_id, String const& extension_uuid, u64 request_id, String const& namespace_name, String const& function_name, String const& arguments_json)
{
    auto extension = Application::extension_registry().find_by_uuid(extension_uuid);
    auto sender = extension_request_sender(*this, document_id, [&](CanonicalNavigable const& navigable, CanonicalDocument const& document) {
        return extension && ExtensionContentScripts::run_in(*extension, *this, navigable, document);
    });
    if (!sender.has_value()) {
        async_deliver_extension_api_response(document_id, extension_uuid, request_id, "The content scripts of the document cannot use the API of the extension"_string, {});
        return;
    }

    auto respond = [&](Optional<String> error, Optional<String> result_json) {
        async_deliver_extension_api_response(document_id, extension_uuid, request_id, move(error), move(result_json));
    };
    // NB: The Hub refuses a storage area that the extension keeps from its content scripts.
    auto is_content_script_function = (namespace_name == "runtime"sv && function_name.is_one_of("sendMessage"sv, "connect"sv, "postPortMessage"sv, "disconnectPort"sv))
        || (namespace_name == "i18n"sv && function_name == "getPreferredSystemLanguages"sv)
        || namespace_name.is_one_of("storage.local"sv, "storage.sync"sv, "storage.session"sv);
    if (!is_content_script_function) {
        respond(MUST(String::formatted("{}.{}() is not available to content scripts", namespace_name, function_name)), {});
        return;
    }

    auto answer = extension->handle_api_request(document_id, Extension::APIRequester::ContentScript, namespace_name, function_name, arguments_json);
    switch (answer.kind) {
    case ExtensionAPIAnswer::Kind::Result:
        respond({}, move(answer.value));
        break;
    case ExtensionAPIAnswer::Kind::Error:
        respond(move(answer.value), {});
        break;
    case ExtensionAPIAnswer::Kind::DeliverMessage:
    case ExtensionAPIAnswer::Kind::Connect: {
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/MessageSender
        // NB: The Hub tells who sent the message from what it knows, never from what the process claims.
        JsonObject message_sender;
        message_sender.set("id"sv, extension->id());
        message_sender.set("url"sv, sender->url.serialize());
        message_sender.set("origin"sv, sender->document.origin().serialize());
        message_sender.set("frameId"sv, sender->navigable.extension_frame_id());
        if (auto tab = ExtensionTabs::tab_json_of_page(*extension, *this); tab.has_value()) {
            auto tab_json = MUST(JsonValue::from_string(*tab));
            if (auto window_id = tab_json.as_object().get("windowId"sv); window_id.has_value())
                message_sender.set("windowId"sv, *window_id);
            message_sender.set("tab"sv, move(tab_json));
        }
        if (answer.kind == ExtensionAPIAnswer::Kind::Connect)
            ExtensionPorts::connect(*extension, { this, document_id, extension_uuid }, message_sender.serialized(), request_id, answer.value);
        else
            send_extension_message(*extension, document_id, extension_uuid, message_sender, request_id, answer.value);
        break;
    }
    case ExtensionAPIAnswer::Kind::StorageChanged:
        fire_storage_changed(*extension, answer.value);
        respond({}, {});
        break;
    case ExtensionAPIAnswer::Kind::PostPortMessage:
        ExtensionPorts::post_message(*extension, { this, document_id, extension_uuid }, request_id, answer.port_id, answer.value);
        break;
    case ExtensionAPIAnswer::Kind::DisconnectPort:
        ExtensionPorts::disconnect(*extension, { this, document_id, extension_uuid }, request_id, answer.port_id);
        break;
    case ExtensionAPIAnswer::Kind::Reload:
    case ExtensionAPIAnswer::Kind::LaunchWebAuthFlow:
    case ExtensionAPIAnswer::Kind::ResolveHost:
    case ExtensionAPIAnswer::Kind::RequestPermissions:
    case ExtensionAPIAnswer::Kind::RemovePermissions:
    case ExtensionAPIAnswer::Kind::ConnectNative:
        respond(MUST(String::formatted("{}.{}() is not available to content scripts", namespace_name, function_name)), {});
        break;
    }
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/storage/onChanged
// NB: The event fires in every page of the extension, the one that made the change too, and for the content scripts of
//     the extension, before the call resolves. Nothing answers it.
void WebContentPage::fire_storage_changed(Extension const& extension, String const& changes_json)
{
    if (changes_json.is_empty())
        return;
    for_each_extension_document(extension, [&](WebContentPage& page, Web::HTML::CrossProcessId id) {
        page.async_deliver_extension_event(id, {}, 0, "storage.onChanged"_string, changes_json);
    });
    // NB: The arguments are the changes and the name of the storage area, which the Hub made. Content scripts hear only
    //     of the areas that the extension opens to them.
    auto arguments = JsonValue::from_string(changes_json);
    if (arguments.is_error() || !arguments.value().is_array() || arguments.value().as_array().size() != 2)
        return;
    if (auto const& area_name = arguments.value().as_array().at(1); !area_name.is_string() || !extension.storage_area_is_open_to_content_scripts(area_name.as_string()))
        return;
    ExtensionContentScripts::for_each_document(extension, [&](WebContentPage& page, CanonicalNavigable const& navigable) {
        page.async_deliver_extension_event(navigable.active_document().id(), extension.uuid(), 0, "storage.onChanged"_string, changes_json);
    });
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/alarms/onAlarm
// NB: The alarms belong to the extension, not to a page or a session, so the event fires in all its pages.
void WebContentPage::fire_alarm(Extension const& extension, String const& arguments_json)
{
    for_each_extension_document(extension, [&](WebContentPage& page, Web::HTML::CrossProcessId id) {
        page.async_deliver_extension_event(id, {}, 0, "alarms.onAlarm"_string, arguments_json);
    });
}

void WebContentPage::for_each_extension_document(Extension const& extension, Function<void(WebContentPage&, Web::HTML::CrossProcessId)> const& callback, IncludeDocumentsToCommit include_documents_to_commit)
{
    WebContentClient::for_each_client([&](WebContentClient& client) {
        if (!client.is_open() || !extension.may_run_in(client.is_private()) || client.hosted_extension().ptr() != &extension)
            return IterationDecision::Continue;
        client.for_each_page([&](WebContentPage& page) {
            // NB: A page that is not open never answers.
            if (!page.is_open())
                return IterationDecision::Continue;
            page.traversable().for_each_in_inclusive_subtree([&](CanonicalNavigable const& navigable) {
                if (page.hosts_active_document_of(navigable) && navigable.active_document().extension_uuid() == extension.uuid())
                    callback(page, navigable.active_document().id());
                if (include_documents_to_commit == IncludeDocumentsToCommit::No)
                    return IterationDecision::Continue;
                if (auto document = navigable.document_to_commit(); document && document->host() == &page && document->extension_uuid() == extension.uuid())
                    callback(page, document->id());
                return IterationDecision::Continue;
            });
            return IterationDecision::Continue;
        });
        return IterationDecision::Continue;
    });
}

// A message that an extension page or a content script sent with runtime.sendMessage(), or an extension page with
// tabs.sendMessage(), which waits for the answer of the documents it went to.
struct PendingExtensionMessage {
    // The UUID of the extension whose message it is.
    String extension_uuid;
    RefPtr<WebContentPage> sender_page;
    Web::HTML::CrossProcessId sender_document_id;
    // The UUID of the extension whose content scripts sent the message, or none for an extension page.
    Optional<String> sender_content_script_extension_uuid;
    u64 request_id { 0 };
    // The UUID of the extension whose content scripts the message went to, or none if it went to extension pages.
    Optional<String> receiver_content_script_extension_uuid;
    // The documents that did not answer yet, with the page of each.
    HashMap<Web::HTML::CrossProcessId, RefPtr<WebContentPage>> awaited_documents;
    bool has_receiver { false };
};

static HashMap<u64, PendingExtensionMessage>& pending_extension_messages()
{
    static NeverDestroyed<HashMap<u64, PendingExtensionMessage>> messages;
    return *messages;
}

static void answer_extension_message(PendingExtensionMessage const& message, Optional<String> error, Optional<String> response_json)
{
    if (message.sender_page->is_open())
        message.sender_page->async_deliver_extension_api_response(message.sender_document_id, message.sender_content_script_extension_uuid, message.request_id, move(error), move(response_json));
}

// NB: A document that kept a message waiting, but that another document answered, or whose sender went away, waits
//     for nothing any more.
static void retire_extension_message(u64 token, PendingExtensionMessage const& message)
{
    for (auto const& [document_id, page] : message.awaited_documents) {
        if (page->is_open())
            page->async_retire_extension_event(document_id, message.receiver_content_script_extension_uuid, token);
    }
}

// Forgets the messages that the page sent, which the predicate picks, as nobody waits for their answers any more.
static void forget_extension_messages_of_sender(WebContentPage const& page, Function<bool(PendingExtensionMessage const&)> const& predicate)
{
    pending_extension_messages().remove_all_matching([&](u64 token, auto const& message) {
        if (message.sender_page != &page || !predicate(message))
            return false;
        retire_extension_message(token, message);
        return true;
    });
}

// NB: The documents of a page that closes answer none of the messages they got, so they count as documents without
//     listeners. The messages that the page sent have nobody to answer any more.
static void forget_extension_message_receivers_of(WebContentPage& page)
{
    forget_extension_messages_of_sender(page, [](auto const&) { return true; });
    Vector<u64> answered_tokens;
    for (auto& [token, message] : pending_extension_messages()) {
        message.awaited_documents.remove_all_matching([&](auto const&, auto const& receiver) { return receiver == &page; });
        if (message.awaited_documents.is_empty())
            answered_tokens.append(token);
    }
    for (auto token : answered_tokens) {
        auto message = pending_extension_messages().take(token).release_value();
        Optional<String> no_receiver_error;
        if (!message.has_receiver)
            no_receiver_error = MUST(String::from_utf8(Extension::no_message_receiver_error));
        answer_extension_message(message, move(no_receiver_error), {});
    }
}

void WebContentPage::extension_did_unload(String const& extension_uuid)
{
    pending_extension_messages().remove_all_matching([&](u64 token, auto const& message) {
        if (message.extension_uuid != extension_uuid)
            return false;
        retire_extension_message(token, message);
        answer_extension_message(message, MUST(String::from_utf8(Extension::no_message_receiver_error)), {});
        return true;
    });
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/sendMessage
// NB: The message goes to the runtime.onMessage listeners of every other active document of the extension's origin.
//     The first that answers decides the result.
// Whether the page may have one more message wait for an answer, which it rejects for the sender if not.
static bool may_send_one_more_extension_message(WebContentPage& page, Web::HTML::CrossProcessId sender_document_id, Optional<String> const& sender_content_script_extension_uuid, u64 request_id)
{
    // NB: A listener can keep a message waiting for as long as its page is open, so a page has only so many waiting.
    static constexpr size_t max_pending_messages_per_page = 1024;
    auto count_pending_messages_of_page = [&] {
        size_t count = 0;
        for (auto const& [token, message] : pending_extension_messages()) {
            if (message.sender_page == &page)
                ++count;
        }
        return count;
    };
    auto pending_messages_of_page = count_pending_messages_of_page();
    if (pending_messages_of_page >= max_pending_messages_per_page) {
        // NB: The messages of a document of the page that went away wait for nobody, so they make way first. Those of a
        //     document that the page hosts, whether it is active or a navigable commits it next, stay.
        HashTable<Web::HTML::CrossProcessId> hosted_documents;
        page.for_each_navigable_with_a_hosted_active_document([&](CanonicalNavigable const& navigable) {
            hosted_documents.set(navigable.active_document().id());
            return IterationDecision::Continue;
        });
        if (page.has_traversable()) {
            page.traversable().for_each_in_inclusive_subtree([&](CanonicalNavigable const& navigable) {
                if (auto document = navigable.document_to_commit(); document && document->host() == &page)
                    hosted_documents.set(document->id());
                return IterationDecision::Continue;
            });
        }
        forget_extension_messages_of_sender(page, [&](auto const& message) { return !hosted_documents.contains(message.sender_document_id); });
        pending_messages_of_page = count_pending_messages_of_page();
    }
    if (pending_messages_of_page >= max_pending_messages_per_page) {
        page.async_deliver_extension_api_response(sender_document_id, sender_content_script_extension_uuid, request_id, "Too many messages are waiting for an answer"_string, {});
        return false;
    }
    return true;
}

void WebContentPage::send_extension_message(Extension const& extension, Web::HTML::CrossProcessId sender_document_id, Optional<String> const& sender_content_script_extension_uuid, JsonObject const& sender, u64 request_id, String const& message_json)
{
    if (!may_send_one_more_extension_message(*this, sender_document_id, sender_content_script_extension_uuid, request_id))
        return;

    auto token = Extension::allocate_event_token();
    auto arguments_json = MUST(String::formatted("[{},{}]", message_json, sender.serialized()));

    PendingExtensionMessage message { extension.uuid(), this, sender_document_id, sender_content_script_extension_uuid, request_id, {}, {}, false };
    for_each_extension_document(extension, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) {
        if (document_id == sender_document_id && !sender_content_script_extension_uuid.has_value())
            return;
        message.awaited_documents.set(document_id, page);
        page.async_deliver_extension_event(document_id, {}, token, "runtime.onMessage"_string, arguments_json);
    });

    if (message.awaited_documents.is_empty()) {
        answer_extension_message(message, MUST(String::from_utf8(Extension::no_message_receiver_error)), {});
        return;
    }
    pending_extension_messages().set(token, move(message));
}

void WebContentPage::send_extension_message_to_content_scripts(Extension const& extension, Web::HTML::CrossProcessId sender_document_id, URL::URL const& sender_url, u64 request_id, CanonicalTraversable const& traversable, Optional<u64> frame_id, String const& message_json)
{
    if (!may_send_one_more_extension_message(*this, sender_document_id, {}, request_id))
        return;

    auto token = Extension::allocate_event_token();
    JsonObject sender;
    sender.set("id"sv, extension.id());
    sender.set("url"sv, sender_url.serialize());
    auto arguments_json = MUST(String::formatted("[{},{}]", message_json, sender.serialized()));

    PendingExtensionMessage message { extension.uuid(), this, sender_document_id, {}, request_id, extension.uuid(), {}, false };
    ExtensionContentScripts::for_each_document(extension, [&](WebContentPage& page, CanonicalNavigable const& navigable) {
        if (&page.traversable() != &traversable || (frame_id.has_value() && navigable.extension_frame_id() != *frame_id))
            return;
        auto document_id = navigable.active_document().id();
        message.awaited_documents.set(document_id, page);
        page.async_deliver_extension_event(document_id, extension.uuid(), token, "runtime.onMessage"_string, arguments_json);
    });

    if (message.awaited_documents.is_empty()) {
        answer_extension_message(message, MUST(String::from_utf8(Extension::no_message_receiver_error)), {});
        return;
    }
    pending_extension_messages().set(token, move(message));
}

// NB: A document answers each event that it got once, from the page that the event went to.
void WebContentPage::did_check_responsiveness(u64 token)
{
    ResponsivenessWatch::page_did_answer_check(*this, token);
}

void WebContentPage::did_control_extension_response_filter(Web::HTML::CrossProcessId document_id, u64 filter_id, u8 command, u64 argument, ByteBuffer data)
{
    ExtensionWebRequests::did_control_response_filter(*this, document_id, filter_id, command, argument, data);
}

void WebContentPage::did_reply_to_extension_event(Web::HTML::CrossProcessId document_id, Optional<String> content_script_extension_uuid, u64 token, bool has_listeners, bool has_response, Optional<String> response_json, Optional<String> error)
{
    if (!content_script_extension_uuid.has_value() && ExtensionWebRequests::did_reply_to_event(*this, document_id, token, has_response, response_json))
        return;
    if (!content_script_extension_uuid.has_value() && ExtensionWebNavigation::did_reply_to_commit(*this, document_id, token))
        return;
    if (ExtensionPorts::did_reply_to_connect(*this, document_id, content_script_extension_uuid, token, has_listeners))
        return;
    if (!content_script_extension_uuid.has_value()) {
        auto click = m_extension_clicks.find(document_id);
        if (click != m_extension_clicks.end() && click->value->token == token)
            m_extension_clicks.remove(click);
    }
    if (!content_script_extension_uuid.has_value() && ExtensionActions::did_reply_to_click(*this, document_id, token, has_listeners))
        return;
    auto it = pending_extension_messages().find(token);
    if (it == pending_extension_messages().end())
        return;
    auto& message = it->value;
    if (content_script_extension_uuid != message.receiver_content_script_extension_uuid)
        return;
    auto receiver = message.awaited_documents.get(document_id);
    if (!receiver.has_value() || *receiver != this)
        return;
    message.awaited_documents.remove(document_id);
    message.has_receiver |= has_listeners;

    if (has_response) {
        if (response_json.has_value()) {
            if (auto response_error = Extension::message_response_error(*response_json); response_error.has_value()) {
                response_json = {};
                error = move(response_error);
            }
        }
        answer_extension_message(message, move(error), move(response_json));
        retire_extension_message(token, message);
    } else if (message.awaited_documents.is_empty()) {
        Optional<String> no_receiver_error;
        if (!message.has_receiver)
            no_receiver_error = MUST(String::from_utf8(Extension::no_message_receiver_error));
        answer_extension_message(message, move(no_receiver_error), {});
    } else {
        return;
    }
    pending_extension_messages().remove(it);
}

void WebContentPage::did_inject_extension_content(Web::HTML::CrossProcessId document_id, u64 token, Web::WebExtensions::ContentInjectionOutcome outcome, Optional<String> result)
{
    ExtensionContentScripts::did_inject(*this, document_id, token, outcome, move(result));
}

// NB: For a file input, Element Send Keys selects the files listed in its text. The page running the command may read
//     those files and no others.
void WebContentPage::did_request_file_for_webdriver(u64 command_id, ByteString path, i32 request_id)
{
    auto view = traversable().view();
    if (!view.has_value() || !view->is_running_webdriver_command_to_select_file(*this, command_id, path)) {
        async_handle_file_return(EACCES, {}, request_id);
        return;
    }

    auto file = open_local_file_for_renderer(path);
    if (file.is_error())
        async_handle_file_return(file.error().code(), {}, request_id);
    else
        async_handle_file_return(0, file.release_value(), request_id);
}

void WebContentPage::did_request_color_picker(Color current_color)
{
    view().did_request_color_picker({}, *this, current_color);
}

void WebContentPage::did_request_date_picker(Utf16String input_type, Utf16String value, Utf16String minimum, Utf16String maximum)
{
    view().did_request_date_picker({}, *this, move(input_type), move(value), move(minimum), move(maximum));
}

static Optional<Web::Permissions::PermissionName> permission_name_from(Utf16String const& name)
{
    if (name == "camera"_utf16)
        return Web::Permissions::PermissionName::Camera;
    if (name == "geolocation"_utf16)
        return Web::Permissions::PermissionName::Geolocation;
    if (name == "microphone"_utf16)
        return Web::Permissions::PermissionName::Microphone;
    if (name == "notifications"_utf16)
        return Web::Permissions::PermissionName::Notifications;
    return {};
}

// The policy-controlled feature that gates a permission, for the permissions that have one.
static Optional<Web::PermissionsPolicy::PolicyControlledFeature> policy_controlled_feature_for(Web::Permissions::PermissionName name)
{
    switch (name) {
    case Web::Permissions::PermissionName::Camera:
        return Web::PermissionsPolicy::PolicyControlledFeature::Camera;
    case Web::Permissions::PermissionName::Geolocation:
        return Web::PermissionsPolicy::PolicyControlledFeature::Geolocation;
    case Web::Permissions::PermissionName::Microphone:
        return Web::PermissionsPolicy::PolicyControlledFeature::Microphone;
    case Web::Permissions::PermissionName::Notifications:
        return {};
    }
    VERIFY_NOT_REACHED();
}

bool WebContentPage::hosts_a_document_allowed_to_use(Web::PermissionsPolicy::PolicyControlledFeature feature) const
{
    auto is_allowed = false;
    for_each_navigable_with_a_hosted_active_document([&](CanonicalNavigable const& navigable) {
        is_allowed = navigable.active_document().is_allowed_to_use(feature);
        return is_allowed ? IterationDecision::Break : IterationDecision::Continue;
    });
    return is_allowed;
}

// Unlike for_each_hosted_document(), this skips the documents populated for navigations, which are not active yet.
void WebContentPage::for_each_navigable_with_a_hosted_active_document(Function<IterationDecision(CanonicalNavigable const&)> const& callback) const
{
    traversable().for_each_in_inclusive_subtree([&](CanonicalNavigable const& navigable) {
        if (!hosts_active_document_of(navigable))
            return IterationDecision::Continue;
        return callback(navigable);
    });
}

// Notifications has no policy-controlled feature, so the frame check is ours: only a document whose origin is the
// top-level origin, the site the user sees in the location bar, gets to ask for it or to show one.
static bool permission_reaches_document(Web::Permissions::PermissionName name, CanonicalDocument const& document, URL::Origin const& top_level_origin)
{
    if (name != Web::Permissions::PermissionName::Notifications)
        return true;
    return document.origin().is_same_origin(top_level_origin);
}

bool WebContentPage::document_may_use(Web::HTML::CrossProcessId document_id, Web::Permissions::PermissionName name) const
{
    auto document = hosted_document_with_id(document_id);
    if (!document)
        return false;
    auto top_level_origin = document->top_level_origin();
    if (!top_level_origin.has_value())
        return false;
    if (auto feature = policy_controlled_feature_for(name); feature.has_value() && Web::PermissionsPolicy::check_permissions_policy(document->permissions_policy(), *feature, document->origin(), document->origin()) != Web::PermissionsPolicy::FeatureValue::Enabled)
        return false;
    if (!permission_reaches_document(name, *document, *top_level_origin))
        return false;
    auto& manager = *view().session().permission_manager;
    if (top_level_origin->is_opaque()) {
        // A file: page's grant lasts as long as the page, but the global default still binds it.
        if (manager.global_default(name) == Web::Permissions::EffectiveState::Denied)
            return false;
        return m_file_permission_grants.find_first_index_if([&](auto const& grant) { return grant.document_id == document_id && grant.name == name; }).has_value();
    }
    return manager.effective_state(name, *top_level_origin) == Web::Permissions::EffectiveState::Granted;
}

bool WebContentPage::hosts_a_local_file_document_that_may_use(Web::Permissions::PermissionName name) const
{
    return any_of(m_file_permission_grants, [&](auto const& grant) { return grant.name == name && document_may_use(grant.document_id, name); });
}

void WebContentPage::did_request_geolocation_position(u64 request_id, Web::HTML::CrossProcessId document_id)
{
    // The UI process hands out a position only to a document it knows the user let have one.
    if (!document_may_use(document_id, Web::Permissions::PermissionName::Geolocation)) {
        async_geolocation_position_response(request_id, {}, to_underlying(Web::Geolocation::GeolocationPositionErrorCode::PermissionDenied));
        return;
    }
    if (view().on_request_geolocation_position)
        view().on_request_geolocation_position(*this, request_id, document_id);
}

RefPtr<CanonicalDocument> WebContentPage::hosted_document_with_id(Web::HTML::CrossProcessId document_id) const
{
    RefPtr<CanonicalDocument> found;
    traversable().for_each_in_inclusive_subtree([&](CanonicalNavigable const& navigable) {
        auto document = navigable.document_with_id(document_id);
        if (!document || document->host() != this)
            return IterationDecision::Continue;
        found = move(document);
        return IterationDecision::Break;
    });
    return found;
}

void WebContentPage::did_request_permission(u64 request_id, Web::HTML::CrossProcessId document_id, Utf16String name, bool names_device)
{
    auto permission_name = permission_name_from(name);
    if (!permission_name.has_value()) {
        client().did_misbehave("did_request_permission"sv, "unknown permission name"sv);
        return;
    }

    auto deny = [&] { async_permission_request_completed(request_id, Web::Permissions::EffectiveState::Denied); };

    view().did_request_permission({}, *permission_name);

    // The UI process decides from what it knows of the requesting document, never from what the renderer says of it.
    auto document = hosted_document_with_id(document_id);
    if (!document) {
        deny();
        return;
    }
    auto top_level_origin = document->top_level_origin();
    if (!top_level_origin.has_value()) {
        deny();
        return;
    }

    if (auto feature = policy_controlled_feature_for(*permission_name); feature.has_value()) {
        auto policy = Web::PermissionsPolicy::check_permissions_policy(document->permissions_policy(), *feature, document->origin(), document->origin());
        if (policy != Web::PermissionsPolicy::FeatureValue::Enabled) {
            deny();
            return;
        }
    }
    if (!permission_reaches_document(*permission_name, *document, *top_level_origin)) {
        deny();
        return;
    }

    // A file: page has an opaque origin, and it's the only one that gets to ask. Its answer lasts as long as the page.
    auto is_file = top_level_origin->is_opaque() && view().url().scheme() == "file"sv;
    if (!is_file) {
        auto is_trustworthy = [](URL::Origin const& origin) {
            return Web::SecureContexts::is_origin_potentially_trustworthy(origin) == Web::SecureContexts::Trustworthiness::PotentiallyTrustworthy;
        };
        if (!is_trustworthy(*top_level_origin) || !is_trustworthy(document->origin())) {
            deny();
            return;
        }
    }

    auto& manager = *view().session().permission_manager;
    if (!is_file) {
        if (auto state = manager.effective_state(*permission_name, *top_level_origin); state != Web::Permissions::EffectiveState::Prompt) {
            async_permission_request_completed(request_id, state);
            return;
        }
    } else if (manager.global_default(*permission_name) == Web::Permissions::EffectiveState::Denied) {
        // The global default binds a file: page too; its own grant only matters while sites may ask.
        deny();
        return;
    }

    // A page asks for notifications only from a gesture, and the UI process holds it to the activation it delivered
    // itself, consuming it as the renderer does: a renderer that skipped its own check gets no prompt.
    if (*permission_name == Web::Permissions::PermissionName::Notifications && !consume_transient_user_activation()) {
        deny();
        return;
    }

    // Allowing the site a device the system keeps from the browser would get it nothing, so the user is told why instead
    // of being asked. Nothing is decided for the site, which may ask again once the system relents.
    auto capture_device = capture_device_of(*permission_name);
    if (capture_device.has_value() && view().capture_authorization(*capture_device) == CaptureAuthorization::Denied) {
        view().show_capture_denied_notice(*capture_device);
        async_permission_request_completed(request_id, Web::Permissions::EffectiveState::Prompt);
        return;
    }

    auto generation_when_asked = manager.decision_generation(*permission_name, *top_level_origin);
    // When the system hasn't yet let the browser use the feature either, the prompt says the system will ask next.
    auto show_os_hint = [&] {
        switch (*permission_name) {
        case Web::Permissions::PermissionName::Camera:
        case Web::Permissions::PermissionName::Microphone:
            return view().capture_authorization(*capture_device) == CaptureAuthorization::NotDetermined;
        case Web::Permissions::PermissionName::Geolocation:
            return Application::the().geolocation_authorization() == Core::GeolocationAuthorization::NotDetermined;
        case Web::Permissions::PermissionName::Notifications:
            return NotificationManager::the().backend().os_authorization_is_undetermined();
        }
        VERIFY_NOT_REACHED();
    }();
    PermissionPromptRequest request { *permission_name, *top_level_origin, is_file, show_os_hint };
    // A page that names no camera gets the one the user chooses, where there are several to choose from.
    if (*permission_name == Web::Permissions::PermissionName::Camera && !names_device) {
        if (auto cameras = client().camera_devices(); cameras.size() > 1) {
            for (auto const& camera : cameras)
                request.devices.append({ camera.dom_device_id, String::from_utf8_with_replacement_character(camera.label), camera.is_default });
        }
    }

    view().request_permission_prompt(move(request), [page = NonnullRefPtr(*this), request_id, document_id, permission_name = *permission_name, top_level_origin = *top_level_origin, is_file, generation_when_asked](Web::Permissions::PromptOutcome outcome) {
        if (!page->is_open())
            return;

        auto state = Web::Permissions::EffectiveState::Prompt;
        if (is_file) {
            if (outcome == Web::Permissions::PromptOutcome::AllowAlways || outcome == Web::Permissions::PromptOutcome::AllowOnce)
                state = Web::Permissions::EffectiveState::Granted;
            else if (outcome == Web::Permissions::PromptOutcome::Block)
                state = Web::Permissions::EffectiveState::Denied;
            if (state == Web::Permissions::EffectiveState::Granted)
                page->m_file_permission_grants.append({ document_id, permission_name });
            if (state == Web::Permissions::EffectiveState::Granted && permission_name == Web::Permissions::PermissionName::Microphone) {
                if (auto result = page->client().grant_audio_capture_to_file(page->view().url()); result.is_error())
                    warnln("Unable to grant audio capture: {}", result.error());
            }
            if (state == Web::Permissions::EffectiveState::Granted && permission_name == Web::Permissions::PermissionName::Camera) {
                if (auto result = page->client().grant_camera_capture_to_file(page->view().url()); result.is_error())
                    warnln("Unable to grant camera capture: {}", result.error());
            }
        } else {
            auto& manager = *page->view().session().permission_manager;

            // The answer counts only if nothing was decided for the site while the prompt was up: A decision made
            // elsewhere (in the site-info panel, e.g.) wins, and a document that's gone takes its prompt with it. And
            // requests that shared one prompt record its answer once, as the first of them records it.
            auto still_relevant = page->hosted_document_with_id(document_id) && manager.decision_generation(permission_name, top_level_origin) == generation_when_asked;
            if (still_relevant)
                manager.record_prompt_outcome(permission_name, top_level_origin, outcome);
            state = manager.effective_state(permission_name, top_level_origin);
        }

        // The AudioServer hears of the permission before the page does, so the page's first request finds it in place.
        if (permission_name == Web::Permissions::PermissionName::Microphone)
            page->client().update_audio_capture_permission();
        if (permission_name == Web::Permissions::PermissionName::Camera)
            page->client().update_camera_capture_permission();

        auto capture_device = capture_device_of(permission_name);
        if (!capture_device.has_value() || state != Web::Permissions::EffectiveState::Granted) {
            page->async_permission_request_completed(request_id, state);
            return;
        }

        // The system may only now ask the user for the device. If it keeps it from the browser, the site keeps the user's
        // answer for when it relents, but this request gets nothing.
        page->view().ensure_capture_authorization(*capture_device, [page, request_id, document_id, permission_name](bool authorized) {
            if (!page->is_open())
                return;
            // The user may have taken the permission away while the system asked.
            auto granted = authorized && page->document_may_use(document_id, permission_name);
            page->async_permission_request_completed(request_id, granted ? Web::Permissions::EffectiveState::Granted : Web::Permissions::EffectiveState::Prompt);
        });
    });
}

void WebContentPage::did_request_display_capture(u64 request_id, Web::HTML::CrossProcessId document_id, ScreenCapture::SelectionOptions options, bool show_cursor)
{
    DisplayCaptureManager::the().did_request_display_capture(*this, request_id, document_id, options, show_cursor);
}

void WebContentPage::did_fail_to_start_display_capture(u64 session_id)
{
    DisplayCaptureManager::the().did_fail_to_start_display_capture(*this, session_id);
}

Web::Permissions::PermissionSnapshot WebContentPage::set_permission_for_testing(Web::HTML::CrossProcessId document_id, String const& name, String const& state)
{
    auto& manager = *view().session().permission_manager;
    auto permission_name = Web::Permissions::permission_name_from_string(name);
    auto document = hosted_document_with_id(document_id);
    auto top_level_origin = document ? document->top_level_origin() : Optional<URL::Origin> {};

    if (permission_name.has_value() && top_level_origin.has_value()) {
        if (state == "granted"sv)
            manager.set_decision(*permission_name, *top_level_origin, PermissionDecision::Allow);
        else if (state == "denied"sv)
            manager.set_decision(*permission_name, *top_level_origin, PermissionDecision::Block);
        else if (state == "prompt"sv)
            manager.set_decision(*permission_name, *top_level_origin, {});
        if (*permission_name == Web::Permissions::PermissionName::Microphone)
            client().update_audio_capture_permission();
        if (*permission_name == Web::Permissions::PermissionName::Camera)
            client().update_camera_capture_permission();
        client().add_permission_origin(*top_level_origin);
    }
    return manager.snapshot_for(client().permission_origins());
}

void WebContentPage::set_next_permission_prompt_outcome_for_testing(String const& name, String const& outcome, bool held)
{
    auto permission_name = Web::Permissions::permission_name_from_string(name);
    if (!permission_name.has_value())
        return;

    Optional<Web::Permissions::PromptOutcome> prompt_outcome;
    if (outcome == "allow"sv)
        prompt_outcome = Web::Permissions::PromptOutcome::AllowAlways;
    else if (outcome == "allow-once"sv)
        prompt_outcome = Web::Permissions::PromptOutcome::AllowOnce;
    else if (outcome == "block"sv)
        prompt_outcome = Web::Permissions::PromptOutcome::Block;
    else if (outcome == "dismiss"sv)
        prompt_outcome = Web::Permissions::PromptOutcome::Dismissed;
    else if (outcome == "ignore"sv)
        prompt_outcome = Web::Permissions::PromptOutcome::Ignored;
    if (prompt_outcome.has_value())
        view().set_next_permission_prompt_outcome_for_testing(*permission_name, *prompt_outcome, held);
}

void WebContentPage::set_paste_confirmation_answer_for_testing(String const& answer, u32 reads)
{
    if (answer == "paste"sv || answer == "dismiss"sv)
        view().set_paste_confirmation_answer_for_testing(answer == "paste"sv, reads);
}

static Optional<CaptureAuthorization> capture_authorization_from_string(StringView string)
{
    if (string == "not-determined"sv)
        return CaptureAuthorization::NotDetermined;
    if (string == "authorized"sv)
        return CaptureAuthorization::Authorized;
    if (string == "denied"sv)
        return CaptureAuthorization::Denied;
    return {};
}

void WebContentPage::set_system_microphone_authorization_for_testing(String const& authorization, String const& answer, bool held)
{
    auto current = capture_authorization_from_string(authorization);
    auto answered = capture_authorization_from_string(answer);
    if (current.has_value() && answered.has_value())
        view().set_capture_authorization_for_testing(CaptureDevice::Microphone, *current, *answered, held);
}

void WebContentPage::release_system_microphone_answer_for_testing()
{
    view().release_system_capture_answer_for_testing(CaptureDevice::Microphone);
}

String WebContentPage::microphone_state_for_testing() const
{
    JsonObject state;
    state.set("noticesShown"sv, view().capture_denied_notices_shown_for_testing(CaptureDevice::Microphone));
    state.set("systemRequests"sv, view().system_capture_requests_for_testing(CaptureDevice::Microphone));
    state.set("captureDecisions"sv, client().audio_capture_decision_count());
    state.set("captureRefusals"sv, client().audio_capture_refusal_count());
    state.set("dismissals"sv, view().session().permission_manager->dismissals_for_testing(Web::Permissions::PermissionName::Microphone, view().permission_origin()));
    return state.serialized();
}

void WebContentPage::set_system_camera_authorization_for_testing(String const& authorization, String const& answer, bool held)
{
    auto current = capture_authorization_from_string(authorization);
    auto answered = capture_authorization_from_string(answer);
    if (current.has_value() && answered.has_value())
        view().set_capture_authorization_for_testing(CaptureDevice::Camera, *current, *answered, held);
}

void WebContentPage::release_system_camera_answer_for_testing()
{
    view().release_system_capture_answer_for_testing(CaptureDevice::Camera);
}

String WebContentPage::camera_state_for_testing() const
{
    JsonObject state;
    state.set("noticesShown"sv, view().capture_denied_notices_shown_for_testing(CaptureDevice::Camera));
    state.set("systemRequests"sv, view().system_capture_requests_for_testing(CaptureDevice::Camera));
    state.set("dismissals"sv, view().session().permission_manager->dismissals_for_testing(Web::Permissions::PermissionName::Camera, view().permission_origin()));
    return state.serialized();
}

void WebContentPage::release_held_permission_prompt_for_testing(u32 waiters)
{
    view().release_held_permission_prompt_for_testing(waiters);
}

Web::Permissions::PermissionSnapshot WebContentPage::advance_permission_clock_for_testing(u64 milliseconds)
{
    auto& manager = *view().session().permission_manager;
    manager.age_origin_for_testing(view().url().origin(), AK::Duration::from_milliseconds(static_cast<i64>(milliseconds)));
    return manager.snapshot_for(client().permission_origins());
}

// Whether a ceremony is one of conditional mediation, which offers credentials for a form control and does not tell the
// user that there are none.
enum class IsConditionalMediation : u8 {
    No,
    Yes,
};

static AuthenticatorManager::UserInterface web_authentication_user_interface(WebContentPage&, IsConditionalMediation, NonnullRefPtr<AuthenticatorManager::CeremonyCancellation>);

// The view to show and ask the user things for the request in. A page that closed has none: Its view can be gone,
// and with it the tab. A request that was taken back has none either: The view can show another ceremony by now.
static ViewImplementation* view_to_ask_user_in(WebContentPage& page, AuthenticatorManager::CeremonyCancellation const& cancellation)
{
    if (!page.is_open() || cancellation.is_cancelled())
        return nullptr;
    return page.view_if_exists();
}

// Takes away what the user is being shown or asked for the request, when its ceremony ends without them.
// NB: This is before the request is taken back, and only for the ceremony that the user of the view is asked for.
static void dismiss_passkey_prompt(WebContentPage& page, AuthenticatorManager::CeremonyCancellation const& cancellation)
{
    auto* view = view_to_ask_user_in(page, cancellation);
    if (!view || !AuthenticatorManager::the().is_ceremony_with_user(view->view_id(), cancellation))
        return;
    if (view->on_dismiss_passkey_prompt)
        view->on_dismiss_passkey_prompt();
}

// What the browser process itself knows about a document that asks for a WebAuthn ceremony. A renderer is not asked:
// One that an attacker controls would say what serves the attacker.
struct WebAuthenticationDocumentFacts {
    NonnullRefPtr<CanonicalDocument> document;
    // https://w3c.github.io/webappsec-credential-management/#same-origin-with-its-ancestors
    bool same_origin_with_ancestors { true };
    // Whether the permissions policy of the document allows the feature for its origin.
    bool is_allowed_by_permissions_policy { false };
    // Whether the document and every document above it have a potentially trustworthy origin. The API is exposed
    // only in a secure context, which a renderer that an attacker controls does not have to care about.
    bool is_secure_context { false };
    // Whether the tab of the document is the one that the user sees.
    bool is_visible { false };
};

static Optional<WebAuthenticationDocumentFacts> web_authentication_document_facts(WebContentPage const& page, Web::HTML::CrossProcessId document_id, Web::PermissionsPolicy::PolicyControlledFeature feature)
{
    Optional<WebAuthenticationDocumentFacts> facts;
    // NB: A renderer can still ask for a page whose traversable is gone.
    if (!page.has_traversable())
        return facts;
    page.traversable().for_each_in_inclusive_subtree([&](CanonicalNavigable const& navigable) {
        // NB: Only the document that the navigable shows can ask. A document that a navigation has made but not shown
        //     yet has an origin that the user does not see, and a renderer that an attacker controls could ask for it.
        NonnullRefPtr<CanonicalDocument> document = navigable.active_document();
        if (document->id() != document_id || document->host() != &page)
            return IterationDecision::Continue;

        WebAuthenticationDocumentFacts found { .document = document };
        // 3. For each navigable of document's ancestor navigables: if navigable's active document's origin is not
        //    same origin with origin, return false.
        for (auto const* ancestor = navigable.parent(); ancestor; ancestor = ancestor->parent()) {
            if (!ancestor->active_document().origin().is_same_origin(document->origin())) {
                found.same_origin_with_ancestors = false;
                break;
            }
        }
        auto is_trustworthy = [](URL::Origin const& origin) {
            return Web::SecureContexts::is_origin_potentially_trustworthy(origin) == Web::SecureContexts::Trustworthiness::PotentiallyTrustworthy;
        };
        found.is_secure_context = is_trustworthy(document->origin());
        for (auto const* ancestor = navigable.parent(); ancestor && found.is_secure_context; ancestor = ancestor->parent())
            found.is_secure_context = is_trustworthy(ancestor->active_document().origin());
        // NB: A page that the user does not see does not get to ask them things, such as with the prompt of the
        //     platform, which shows over whatever the user is doing.
        found.is_visible = navigable.top_level_traversable().system_visibility_state() == Web::HTML::VisibilityState::Visible;
        found.is_allowed_by_permissions_policy = Web::PermissionsPolicy::check_permissions_policy(document->permissions_policy(), feature, document->origin(), document->origin()) == Web::PermissionsPolicy::FeatureValue::Enabled;
        facts = found;
        return IterationDecision::Break;
    });
    return facts;
}

void WebContentPage::did_request_make_credential(u64 request_id, Web::HTML::CrossProcessId document_id, Web::WebAuthentication::MakeCredentialRequest request)
{
    auto facts = web_authentication_document_facts(*this, document_id, Web::PermissionsPolicy::PolicyControlledFeature::PublickeyCredentialsCreate);
    // NB: A renderer that asks for a document that is not a secure context, or whose permissions policy does not
    //     allow the feature, skipped its own checks.
    // NB: A page can host a document before it has a view, and after its view is gone.
    if (!facts.has_value() || !view_if_exists() || !facts->is_secure_context || !facts->is_visible || !facts->is_allowed_by_permissions_policy) {
        async_make_credential_completed(request_id, Web::WebAuthentication::AuthenticatorError::NotAllowed);
        return;
    }
    // https://w3c.github.io/webauthn/#sctn-createCredential
    // 2. If sameOriginWithAncestors is false:
    //    2. If the relevant global object, as determined by the calling create() implementation, does not have
    //       transient activation:
    //       1. Throw a "NotAllowedError" DOMException.
    //    3. Consume user activation of the relevant global object.
    // NB: The renderer did these steps with the activation of its window. This is the activation that this process
    //     gave the page for input of the user, which a renderer cannot claim.
    if (!facts->same_origin_with_ancestors && !consume_transient_user_activation()) {
        async_make_credential_completed(request_id, Web::WebAuthentication::AuthenticatorError::NotAllowed);
        return;
    }
    auto document = facts->document;
    // NB: This goes into the client data that the Relying Party trusts, so it is never what the renderer says.
    request.same_origin_with_ancestors = facts->same_origin_with_ancestors;
    auto cancellation = start_web_authentication_request(request_id, WebAuthenticationCeremony::MakeCredential, request.timeout);
    AuthenticatorManager::Caller caller { .view_id = view().view_id(), .origin = document->origin(), .top_level_origin = document->top_level_origin(), .cancellation = cancellation };
    auto user_interface = web_authentication_user_interface(*this, IsConditionalMediation::No, cancellation);
    AuthenticatorManager::the().make_credential(move(caller), move(request), move(user_interface), [page = NonnullRefPtr { *this }, request_id, cancellation](auto result) {
        // NB: A request that was taken back has its answer, and its ID can be that of another request by now.
        if (cancellation->is_cancelled())
            return;
        dismiss_passkey_prompt(*page, *cancellation);
        page->end_web_authentication_request(request_id);
        page->async_make_credential_completed(request_id, move(result));
    });
}

void WebContentPage::did_request_get_assertion(u64 request_id, Web::HTML::CrossProcessId document_id, Web::WebAuthentication::GetAssertionRequest request)
{
    // NB: A page can host a document before it has a view, and after its view is gone.
    if (!view_if_exists()) {
        async_get_assertion_completed(request_id, Web::WebAuthentication::AuthenticatorError::NotAllowed);
        return;
    }
    bool was_asking_user = false;
    if (request.is_conditional) {
        // NB: A request with conditional mediation waits without a timer, so what a renderer can make this process
        //     keep is one request for each document that the page shows. A request of a document that is gone goes,
        //     and so does the earlier request of the same document, which the new one takes the place of.
        auto facts = web_authentication_document_facts(*this, document_id, Web::PermissionsPolicy::PolicyControlledFeature::PublickeyCredentialsGet);
        Vector<ConditionalGetAssertionRequest> ended_requests;
        for (size_t i = 0; i < m_conditional_get_assertion_requests.size();) {
            auto const& pending = m_conditional_get_assertion_requests[i];
            bool is_replaced = pending.document_id == document_id;
            if (is_replaced || !web_authentication_document_facts(*this, pending.document_id, Web::PermissionsPolicy::PolicyControlledFeature::PublickeyCredentialsGet).has_value()) {
                was_asking_user |= is_replaced && pending.is_asking_user;
                ended_requests.append(m_conditional_get_assertion_requests.take(i));
                continue;
            }
            ++i;
        }
        for (auto const& ended : ended_requests) {
            auto active_request = m_active_web_authentication_requests.get(ended.request_id);
            if (!active_request.has_value())
                continue;
            // NB: The chooser of a request that ends has no ceremony to answer anymore.
            dismiss_passkey_prompt(*this, *active_request->cancellation);
            end_web_authentication_request(ended.request_id);
            async_get_assertion_completed(ended.request_id, Web::WebAuthentication::AuthenticatorError::NotAllowed);
        }
        // NB: A renderer that asks for a document that the page does not show, that is not a secure context, or
        //     whose permissions policy does not allow the feature, skipped its own checks.
        if (!facts.has_value() || !facts->is_secure_context || !facts->is_allowed_by_permissions_policy) {
            async_get_assertion_completed(request_id, Web::WebAuthentication::AuthenticatorError::NotAllowed);
            return;
        }
    }

    (void)start_web_authentication_request(request_id, request.is_conditional ? WebAuthenticationCeremony::GetAssertionWithConditionalMediation : WebAuthenticationCeremony::GetAssertion, request.timeout);

    // NB: A virtual authenticator answers at once, as there is no user to wait for.
    if (!request.is_conditional || AuthenticatorManager::the().has_virtual_authenticators_for(view().view_id())) {
        run_get_assertion(request_id, document_id, move(request));
        return;
    }

    m_conditional_get_assertion_requests.append(ConditionalGetAssertionRequest { .request_id = request_id, .document_id = document_id, .request = move(request) });
    // NB: The user was choosing a credential for the request that this one took the place of, and the form control
    //     that they chose it for can still have the focus, so the new request offers its credentials at once.
    if (was_asking_user)
        did_focus_web_authentication_field(document_id);
}

void WebContentPage::run_get_assertion(u64 request_id, Web::HTML::CrossProcessId document_id, Web::WebAuthentication::GetAssertionRequest request)
{
    auto active_request = m_active_web_authentication_requests.get(request_id);
    if (!active_request.has_value())
        return;
    auto cancellation = active_request->cancellation;

    auto is_conditional = request.is_conditional;
    auto complete = [page = NonnullRefPtr { *this }, request_id, is_conditional, cancellation](Web::WebAuthentication::GetAssertionResult result) {
        // NB: A request that was taken back has its answer, and its ID can be that of another request by now.
        if (cancellation->is_cancelled())
            return;
        dismiss_passkey_prompt(*page, *cancellation);
        auto& pending_requests = page->m_conditional_get_assertion_requests;
        auto index_of_pending_request = pending_requests.find_first_index_if([&](auto const& pending) { return pending.request_id == request_id; });
        if (is_conditional && index_of_pending_request.has_value()) {
            pending_requests[*index_of_pending_request].is_asking_user = false;
            // NB: The request stays pending when the user chooses no credential, or when there is none to choose.
            if (result.has<Web::WebAuthentication::AuthenticatorError>() && result.get<Web::WebAuthentication::AuthenticatorError>() == Web::WebAuthentication::AuthenticatorError::NotAllowed)
                return;
            pending_requests.remove(*index_of_pending_request);
        }
        page->end_web_authentication_request(request_id);
        page->async_get_assertion_completed(request_id, move(result));
    };

    auto facts = web_authentication_document_facts(*this, document_id, Web::PermissionsPolicy::PolicyControlledFeature::PublickeyCredentialsGet);
    // NB: A renderer that asks for a document that is not a secure context, or whose permissions policy does not
    //     allow the feature, skipped its own checks.
    // NB: A page can host a document before it has a view, and after its view is gone.
    if (!facts.has_value() || !view_if_exists() || !facts->is_secure_context || !facts->is_visible || !facts->is_allowed_by_permissions_policy) {
        complete(Web::WebAuthentication::AuthenticatorError::NotAllowed);
        return;
    }
    auto document = facts->document;
    // NB: This goes into the client data that the Relying Party trusts, so it is never what the renderer says.
    request.same_origin_with_ancestors = facts->same_origin_with_ancestors;
    AuthenticatorManager::Caller caller { .view_id = view().view_id(), .origin = document->origin(), .top_level_origin = document->top_level_origin(), .cancellation = cancellation };
    AuthenticatorManager::the().get_assertion(move(caller), move(request), web_authentication_user_interface(*this, is_conditional ? IsConditionalMediation::Yes : IsConditionalMediation::No, cancellation), move(complete));
}

static AuthenticatorManager::UserInterface web_authentication_user_interface(WebContentPage& this_page, IsConditionalMediation is_conditional_mediation, NonnullRefPtr<AuthenticatorManager::CeremonyCancellation> cancellation)
{
    AuthenticatorManager::UserInterface user_interface;
    user_interface.choose = [page = NonnullRefPtr { this_page }, is_conditional_mediation, cancellation](PasskeyChoiceKind kind, String const& rp_id, Vector<Utf16String> const& options, Function<void(Optional<u32>)> on_choice) {
        // NB: With conditional mediation, the user is not told that there is no credential.
        if (options.is_empty() && is_conditional_mediation == IsConditionalMediation::Yes) {
            on_choice({});
            return;
        }
        auto* view = view_to_ask_user_in(*page, *cancellation);
        if (!view) {
            on_choice({});
            return;
        }
        // NB: Without a user interface to ask with, the first option is used: the newest credential, or the
        //     built-in authenticator. With conditional mediation the user did not ask to sign in, so none is used.
        //     When the passkeys were not read, the first option is to try again, which no user asked for here.
        if (!view->on_request_passkey_choice) {
            on_choice(options.is_empty() || is_conditional_mediation == IsConditionalMediation::Yes || kind == PasskeyChoiceKind::PasskeysNotRead ? Optional<u32> {} : Optional<u32> { 0 });
            return;
        }
        view->on_request_passkey_choice(kind, rp_id, options, move(on_choice));
    };
    if (this_page.view().on_request_security_key_prompt) {
        user_interface.show_security_key_prompt = [page = NonnullRefPtr { this_page }, cancellation](SecurityKeyPromptKind kind, String const& rp_id, ReadonlyBytes qr_code, Function<void()> on_cancel) {
            if (auto* view = view_to_ask_user_in(*page, *cancellation); view && view->on_request_security_key_prompt)
                view->on_request_security_key_prompt(kind, rp_id, qr_code, move(on_cancel));
        };
        if (this_page.view().on_update_phone_prompt) {
            user_interface.show_phone_prompt_state = [page = NonnullRefPtr { this_page }, cancellation](PhonePromptState state) {
                if (auto* view = view_to_ask_user_in(*page, *cancellation); view && view->on_update_phone_prompt)
                    view->on_update_phone_prompt(state);
            };
        }
        user_interface.dismiss_passkey_prompt = [page = NonnullRefPtr { this_page }, cancellation] {
            dismiss_passkey_prompt(*page, *cancellation);
        };
        user_interface.request_pin = [page = NonnullRefPtr { this_page }, cancellation](PinPromptReason reason, String const& rp_id, Function<void(Optional<String>)> on_pin) {
            auto* view = view_to_ask_user_in(*page, *cancellation);
            if (!view || !view->on_request_pin) {
                on_pin({});
                return;
            }
            view->on_request_pin(reason, rp_id, move(on_pin));
        };
        user_interface.show_message = [page = NonnullRefPtr { this_page }, cancellation](PasskeyMessage message, String const& rp_id) {
            if (auto* view = view_to_ask_user_in(*page, *cancellation); view && view->on_show_passkey_message)
                view->on_show_passkey_message(message, rp_id);
        };
    }
    return user_interface;
}

// NB: The range that a timeout is corrected to, and the timeout of a request that has none.
static constexpr u32 SHORTEST_WEB_AUTHENTICATION_TIMEOUT_IN_MILLISECONDS = 5 * 60 * 1000;
static constexpr u32 LONGEST_WEB_AUTHENTICATION_TIMEOUT_IN_MILLISECONDS = 10 * 60 * 1000;
static constexpr u32 DEFAULT_WEB_AUTHENTICATION_TIMEOUT_IN_MILLISECONDS = SHORTEST_WEB_AUTHENTICATION_TIMEOUT_IN_MILLISECONDS;

// https://w3c.github.io/webauthn/#sctn-createCredential
// https://w3c.github.io/webauthn/#sctn-getAssertion
NonnullRefPtr<AuthenticatorManager::CeremonyCancellation> WebContentPage::start_web_authentication_request(u64 request_id, WebAuthenticationCeremony ceremony, Optional<u32> timeout)
{
    // NB: A process that an attacker controls can use the ID of a request again.
    if (auto earlier_request = m_active_web_authentication_requests.get(request_id); earlier_request.has_value())
        dismiss_passkey_prompt(*this, *earlier_request->cancellation);
    end_web_authentication_request(request_id);

    auto cancellation = adopt_ref(*new AuthenticatorManager::CeremonyCancellation);

    // If pkOptions.timeout is present, check if its value lies within a reasonable range as defined by the client and
    // if not, correct it to the closest value lying within that range. Set a timer lifetimeTimer to this adjusted
    // value. If pkOptions.timeout is not present, then set lifetimeTimer to a client-specific default.
    RefPtr<Core::Timer> lifetime_timer;
    if (ceremony != WebAuthenticationCeremony::GetAssertionWithConditionalMediation) {
        auto adjusted_timeout = clamp(timeout.value_or(DEFAULT_WEB_AUTHENTICATION_TIMEOUT_IN_MILLISECONDS), SHORTEST_WEB_AUTHENTICATION_TIMEOUT_IN_MILLISECONDS, LONGEST_WEB_AUTHENTICATION_TIMEOUT_IN_MILLISECONDS);
        // NB: The request owns the timer, and the page owns the request.
        lifetime_timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(adjusted_timeout), [this, request_id, ceremony] {
            auto request = m_active_web_authentication_requests.get(request_id);
            if (!request.has_value())
                return;
            // NB: The timer and the page outlive the end of the request, which would otherwise take both away here.
            NonnullRefPtr protected_page { *this };
            auto protected_timer = request->lifetime_timer;

            // If lifetimeTimer expires, for each authenticator in issuedRequests invoke the authenticatorCancel
            // operation on authenticator and remove authenticator from issuedRequests.
            dismiss_passkey_prompt(*this, *request->cancellation);
            end_web_authentication_request(request_id);
            if (ceremony == WebAuthenticationCeremony::MakeCredential)
                async_make_credential_completed(request_id, Web::WebAuthentication::AuthenticatorError::NotAllowed);
            else
                async_get_assertion_completed(request_id, Web::WebAuthentication::AuthenticatorError::NotAllowed);
        });
        lifetime_timer->start();
    }

    m_active_web_authentication_requests.set(request_id, { cancellation, move(lifetime_timer) });
    return cancellation;
}

// NB: What the ceremony still does for the request has no effect after this.
void WebContentPage::end_web_authentication_request(u64 request_id)
{
    // NB: A request with conditional mediation that waits for the user is one ceremony with its ID.
    m_conditional_get_assertion_requests.remove_all_matching([&](auto const& pending) { return pending.request_id == request_id; });
    auto request = m_active_web_authentication_requests.take(request_id);
    if (!request.has_value())
        return;
    if (request->lifetime_timer)
        request->lifetime_timer->stop();
    request->cancellation->cancel();
}

void WebContentPage::did_cancel_web_authentication_request(u64 request_id)
{
    if (auto request = m_active_web_authentication_requests.get(request_id); request.has_value()) {
        dismiss_passkey_prompt(*this, *request->cancellation);
        end_web_authentication_request(request_id);
    }
    m_conditional_get_assertion_requests.remove_all_matching([&](auto const& pending) { return pending.request_id == request_id; });
}

void WebContentPage::did_focus_web_authentication_field(Web::HTML::CrossProcessId document_id)
{
    auto index = m_conditional_get_assertion_requests.find_first_index_if([&](auto const& pending) { return pending.document_id == document_id; });
    if (!index.has_value() || m_conditional_get_assertion_requests[*index].is_asking_user)
        return;
    auto& pending = m_conditional_get_assertion_requests[*index];
    pending.is_asking_user = true;
    // NB: The ceremony can end at once, and then takes the pending request away.
    auto request_id = pending.request_id;
    auto request = pending.request;
    run_get_assertion(request_id, document_id, move(request));
}

void WebContentPage::did_request_show_notification(u64 notification_id, Web::HTML::CrossProcessId document_id, Web::NotificationsAPI::NotificationData data, Optional<Gfx::ShareableBitmap> icon)
{
    // The UI process shows a notification only for a document it knows the user let notify, read from its own store
    // as the notification arrives: A decision made while the page was still fetching the icon counts, and a renderer
    // that skipped its own check gets nothing.
    auto document = hosted_document_with_id(document_id);
    if (!document || !document_may_use(document_id, Web::Permissions::PermissionName::Notifications)) {
        async_notification_show_failed(notification_id);
        return;
    }

    RefPtr<Gfx::Bitmap const> icon_bitmap;
    if (icon.has_value() && icon->is_valid())
        icon_bitmap = icon->bitmap();
    NotificationManager::the().show(*this, notification_id, document_id, *document->top_level_origin(), move(data), move(icon_bitmap));
}

void WebContentPage::did_request_close_notification(u64 notification_id)
{
    NotificationManager::the().close(*this, notification_id);
}

void WebContentPage::did_abandon_notification(u64 notification_id)
{
    NotificationManager::the().abandon(*this, notification_id);
}

void WebContentPage::did_handle_notification_click(u64 notification_id, bool into_focus)
{
    NotificationManager::the().click_handled(*this, notification_id, into_focus);
}

void WebContentPage::did_request_click_notification_for_testing(u64 notification_id)
{
    auto* recording_backend = NotificationManager::the().backend().as_recording_backend();
    if (!recording_backend)
        return;
    if (auto id = NotificationManager::the().id_for(*this, notification_id); id.has_value())
        recording_backend->click(*id);
}

void WebContentPage::did_request_click_notification_by_id_for_testing(u64 browser_notification_id)
{
    if (auto* recording_backend = NotificationManager::the().backend().as_recording_backend())
        recording_backend->click(browser_notification_id);
}

void WebContentPage::did_request_dismiss_notification_for_testing(u64 notification_id)
{
    auto* recording_backend = NotificationManager::the().backend().as_recording_backend();
    if (!recording_backend)
        return;
    if (auto id = NotificationManager::the().id_for(*this, notification_id); id.has_value())
        recording_backend->dismiss(*id);
}

void WebContentPage::did_request_hold_next_notification_show_for_testing()
{
    if (auto* recording_backend = NotificationManager::the().backend().as_recording_backend())
        recording_backend->hold_next_show_of(id());
}

void WebContentPage::did_request_fail_held_notification_show_for_testing()
{
    if (auto* recording_backend = NotificationManager::the().backend().as_recording_backend())
        recording_backend->fail_held_shows_of(id());
}

void WebContentPage::did_cancel_geolocation_position_request(u64 request_id)
{
    if (view().on_cancel_geolocation_position_request)
        view().on_cancel_geolocation_position_request(*this, request_id);
}

void WebContentPage::did_start_geolocation_position_watch(u64 request_id, Web::HTML::CrossProcessId document_id)
{
    if (!document_may_use(document_id, Web::Permissions::PermissionName::Geolocation)) {
        async_geolocation_position_response(request_id, {}, to_underlying(Web::Geolocation::GeolocationPositionErrorCode::PermissionDenied));
        return;
    }
    if (view().on_start_geolocation_position_watch)
        view().on_start_geolocation_position_watch(*this, request_id, document_id);
}

void WebContentPage::did_stop_geolocation_position_watch(u64 request_id)
{
    if (view().on_stop_geolocation_position_watch)
        view().on_stop_geolocation_position_watch(*this, request_id);
}

void WebContentPage::did_request_file_picker(Web::HTML::FileFilter accepted_file_types, Web::HTML::AllowMultipleFiles allow_multiple_files)
{
    view().did_request_file_picker({}, *this, accepted_file_types, allow_multiple_files);
}

void WebContentPage::did_finish_handling_input_event(u64 event_id, Web::EventResult event_result, Optional<Web::HTML::CrossProcessId> scrolling_navigable_id)
{
    relay_finished_input_event(*this, event_id, event_result, scrolling_navigable_id);
}

void WebContentPage::relay_finished_input_event(WebContentPage const& reporting_page, u64 event_id, Web::EventResult event_result, Optional<Web::HTML::CrossProcessId> scrolling_navigable_id)
{
    if (displays_tab()) {
        view().did_finish_handling_input_event({}, reporting_page, event_id, event_result, scrolling_navigable_id);
        return;
    }

    // The view displaying the tab handed the event down; it hears the result.
    if (auto display_page = traversable().display_page(); display_page) {
        if (display_page->is_open() && display_page.ptr() != this)
            display_page->relay_finished_input_event(reporting_page, event_id, event_result, scrolling_navigable_id);
    }
}

void WebContentPage::did_update_input_method_state(Optional<Web::DevicePixelRect> caret_rect, bool is_enabled, bool is_sensitive, i32 cursor_position, i32 anchor_position, Utf16String text_before_cursor, Utf16String text_after_cursor, Web::HTML::InputMode input_mode)
{

    // The page hosting the tab's focused navigable describes its text input, in the viewport of its local root.
    auto& traversable = view().traversable();
    auto host = traversable.focused_navigable_host();
    if (host != *this)
        return;
    if (caret_rect.has_value())
        caret_rect->translate_by(traversable.focused_navigable_host_offset());
    view().set_input_method_state({}, { is_enabled, is_sensitive, cursor_position, anchor_position, move(text_before_cursor), move(text_after_cursor), caret_rect, input_mode });
}

void WebContentPage::did_change_theme_color(Gfx::Color color)
{
    if (displays_tab()) {
        if (view().on_theme_color_change)
            view().on_theme_color_change(color);
    }
}

void WebContentPage::did_change_background_color(Gfx::Color color)
{
    if (displays_tab())
        view().did_change_background_color({}, color);
}

// NB: A page that may read the system clipboard gets no entries from it while it is empty. So outside a read that an
//     extension's permission grants, empty data tells the page that it may not read the clipboard.
static Optional<Vector<Web::Clipboard::SystemClipboardItem>> entries_or_denial(Vector<Web::Clipboard::SystemClipboardItem> items)
{
    if (items.is_empty())
        return {};
    return items;
}

// NB: As other browsers do, a page of an extension whose manifest asks for the permission reads or writes the system
//     clipboard without the user's input. The Hub knows which extension the process acts for, so a process of web
//     pages never gets this, whatever it claims.
static bool extension_grants_clipboard_access(WebContentPage const& page, Optional<Web::HTML::CrossProcessId> document_id, StringView permission)
{
    if (!document_id.has_value())
        return false;
    auto extension = page.client().hosted_extension();
    if (!extension || !extension->has_api_permission(permission))
        return false;
    auto document = page.hosted_document_with_id(*document_id);
    return document && document->extension_uuid() == extension->uuid();
}

// NB: The system clipboard belongs to the user, so a page reaches it only right after the user's own input to it, as
//     with a copy or paste shortcut, a click on a page control, or the browser's Paste command.
void WebContentPage::did_insert_clipboard_item(Web::Clipboard::SystemClipboardItem item, String, Optional<Web::HTML::CrossProcessId> writing_document_id)
{
    if (!has_transient_user_activation() && !extension_grants_clipboard_access(*this, writing_document_id, "clipboardWrite"sv)) {
        if (!m_traversable)
            return;
        auto view = m_traversable->view();
        if (!view.has_value() || !view->is_running_clipboard_command_on(*this))
            return;
    }

    // A page writes only text, HTML and PNG data. Any other format can carry more, like a list of file URLs that the
    // next paste opens for the page. The internals object stands in for other applications, so tests write any format.
    if (!WebContentClient::renderers_may_synthesize_input_for_testing()) {
        item.system_clipboard_representations.remove_all_matching([](Web::Clipboard::SystemClipboardRepresentation const& representation) {
            return !representation.data.has<ByteString>() || !representation.name.is_one_of("text/plain"sv, "text/html"sv, "image/png"sv);
        });
        if (item.system_clipboard_representations.is_empty())
            return;
    }

    // NB: A page of an extension that no view shows, like its background page, writes the clipboard of the browser,
    //     which a view writes too.
    auto* view = view_if_exists();
    if (!view) {
        Application::the().insert_clipboard_item(move(item));
        return;
    }
    if (writing_document_id.has_value()) {
        if (auto document = hosted_document_with_id(*writing_document_id))
            view->did_insert_clipboard_item_written_by(document->origin(), item);
    }
    view->insert_clipboard_item(move(item));
}

void WebContentPage::set_audibility(Audio::Audibility audibility)
{
    if (m_audibility == audibility)
        return;
    m_audibility = audibility;
    update_system_sleep_inhibitor();
    if (m_traversable) {
        if (auto view = m_traversable->view(); view.has_value())
            view->update_audibility({});
    }
}

// The AudioServer judges audibility from what the page actually plays, so the page's own process has no say in it.
void WebContentPage::update_system_sleep_inhibitor()
{
    if (m_audibility == Audio::Audibility::Inaudible || Application::browser_options().headless_mode.has_value()) {
        m_system_sleep_inhibitor = nullptr;
        return;
    }
    if (m_system_sleep_inhibitor)
        return;

    // The reason names the tab's site rather than the page's, which may be an isolated iframe.
    ByteString reason = "Playing audio"sv;
    if (m_traversable) {
        if (auto view = m_traversable->view(); view.has_value())
            reason = sleep_inhibition_reason("Playing audio"sv, view->url(), view->is_private());
    }
    m_system_sleep_inhibitor = SharedSystemSleepInhibitor::for_reason(reason);
}

void WebContentPage::set_capturing(CaptureDevice device, bool capturing)
{
    auto changed = capturing ? m_capturing_devices.set(device) == HashSetResult::InsertedNewEntry : m_capturing_devices.remove(device);
    if (!changed)
        return;
    if (m_traversable) {
        if (auto view = m_traversable->view(); view.has_value())
            view->update_capture({}, device);
    }
}

void WebContentPage::did_change_media_session_state(Optional<Web::MediaSession::MediaSessionState> state)
{
    if (!m_is_open || !m_traversable)
        return;
    auto view = m_traversable->view();
    if (!view.has_value())
        return;
    Application::the().media_session_coordinator().update({ view->view_id(), m_id, view->is_private() == IsPrivate::Yes }, move(state), view->title().to_utf8());
}

void WebContentPage::did_change_screen_wake_lock_state(Web::ScreenWakeLockState wake_lock_state)
{
    if (displays_tab())
        view().did_change_screen_wake_lock_state({}, wake_lock_state);
}

void WebContentPage::did_start_using_gamepads()
{
    GamepadManager::the().page_did_start_using_gamepads(*this);
}

void WebContentPage::did_update_session_history_entry_navigation_api_state(Web::HTML::CrossProcessId navigable_id, Web::HTML::SessionHistoryEntryIdentity entry_identity, Web::HTML::StorageSerializationRecord navigation_api_state)
{
    auto navigable = hosted_navigable(navigable_id);
    if (!navigable.has_value())
        return;
    navigable->top_level_traversable().update_session_history_entry_navigation_api_state(*navigable, entry_identity, move(navigation_api_state));
}

void WebContentPage::did_set_navigable_target_name(Web::HTML::CrossProcessId navigable_id, Web::HTML::CrossProcessId document_id, Utf16String navigable_target_name)
{
    auto navigable = hosted_navigable(navigable_id);
    if (!navigable.has_value() || !hosts_active_document_of(*navigable))
        return;
    traversable().set_navigable_target_name(*navigable, document_id, move(navigable_target_name));
}

void WebContentPage::did_change_focused_navigable(Web::HTML::CrossProcessId navigable_id)
{
    // A page moves focus to a navigable it hosts.
    auto navigable = hosted_navigable(navigable_id);
    if (!navigable.has_value())
        return;
    navigable->top_level_traversable().set_focused_navigable(*navigable, *this);
}

void WebContentPage::did_request_key_event_for_testing(Web::KeyEvent event)
{
    // NB: The event enters the tab's input path as the user's own, reaching the focused navigable in whatever process
    //     hosts it and granting user activation, so only automation may ask for one.
    if (!WebContentClient::renderers_may_synthesize_input_for_testing()) {
        client().did_misbehave("did_request_key_event_for_testing"sv, "not a test"sv);
        return;
    }
    // Only the compositor sets these, on its way to WebContent.
    event.async_scroll_performed_default_action = false;
    event.user_input_scroll_count_with_nothing_to_scroll = {};
    view().enqueue_input_event(move(event));
}

// NB: The process hosting a document reports the URL its URL and history update steps gave the document. Only a URL
//     the document could have been given is accepted: one it can have its URL rewritten to, as history.pushState(),
//     history.replaceState(), the navigation API and fragment navigations require; one of its origin, as
//     document.open() gives it the URL of an entry document of its origin; or, for an about:blank document, one that
//     matches about:blank, as a new child navigable or popup is given. Any other URL could name a document of another
//     origin, or a local file.
static bool document_may_have_url(WebContentPage const& page, CanonicalNavigable const& navigable, Web::HTML::CrossProcessId document_id, URL::URL const& url)
{
    auto document = navigable.document_with_id(document_id);
    if (!document || document->host() != &page)
        return false;
    if (Web::HTML::url_matches_about_blank(url) && Web::HTML::url_matches_about_blank(document->creation_url()))
        return true;
    if (url.origin().is_same_origin(document->origin()))
        return true;

    // NB: The document's URL is its creation URL, or one it was given since, which is the URL of the navigable's active
    //     session history entry, or of a same-document entry still queued.
    if (Web::HTML::can_have_its_url_rewritten(document->creation_url(), url))
        return true;
    if (document == &navigable.active_document()) {
        if (auto const& entry = navigable.active_session_history_entry(); entry && Web::HTML::can_have_its_url_rewritten(entry->url, url))
            return true;
    }
    return any_of(page.traversable().queued_same_document_session_history_entries(navigable), [&](auto const& entry) {
        return entry->document_state->document == document && Web::HTML::can_have_its_url_rewritten(entry->url, url);
    });
}

void WebContentPage::request_history_operation(Web::HTML::CrossProcessId operation_id, Web::HistoryOperationParameters parameters)
{
    if (!client().may_have_allocated(operation_id)) {
        client().did_misbehave("request_history_operation"sv, "operation ID outside the process's namespace"sv);
        return;
    }
    if (auto* cross_document = parameters.get_pointer<Web::FinalizeCrossDocumentNavigationHistoryOperationParameters>(); cross_document && cross_document->javascript_url_history_entry.has_value()) {
        auto const& entry = *cross_document->javascript_url_history_entry;
        Vector<Web::HTML::CrossProcessId, 3> introduced_ids { entry.document_state_id, entry.directive_state_id };
        if (cross_document->document_id.has_value())
            introduced_ids.append(*cross_document->document_id);
        if (auto admitted = client().admit_introduced_ids(introduced_ids); admitted.is_error()) {
            client().did_misbehave("request_history_operation"sv, admitted.error().string_literal());
            return;
        }
    }

    // A traversal's initiator is the navigable of the document that asked for it, which the process hosts. The Hub
    // checks the traversal against the sandboxing of that navigable's active document, so it takes no other navigable.
    // NB: The document can have gone from the page since, which drops the traversal.
    if (auto* traverse = parameters.get_pointer<Web::TraverseByDeltaHistoryOperationParameters>(); traverse && !hosted_navigable(traverse->initiator_to_check).has_value()) {
        async_complete_history_operation(operation_id, {}, {}, traversable().session_history().size());
        return;
    }
    if (auto* traverse = parameters.get_pointer<Web::NavigationAPITraverseHistoryOperationParameters>(); traverse && !hosted_navigable(traverse->navigable_id).has_value()) {
        async_complete_history_operation(operation_id, Web::NavigationAPITraversalRejected {}, {}, traversable().session_history().size());
        return;
    }

    // Only the process hosting a navigable's active document appends its synchronous navigation steps, and only for a
    // URL its document could have.
    if (auto* same_document = parameters.get_pointer<Web::FinalizeSameDocumentNavigationHistoryOperationParameters>()) {
        (void)rebind_blob_url_entry(client().session().blob_url_store.ptr(), same_document->target_entry.url);
        auto navigable = hosted_navigable(same_document->navigable_id);
        if (!navigable.has_value() || !document_may_have_url(*this, *navigable, same_document->document_id, same_document->target_entry.url)) {
            async_complete_history_operation(operation_id, {}, {}, traversable().session_history().size());
            return;
        }
        // NB: An entry that held the directive state can have been pruned since, which drops the navigation.
        auto directive_state_id = same_document->target_entry.directive_state_id;
        if (!holds_directive_state_of(traversable(), *navigable, directive_state_id) && client().admit_introduced_ids({ &directive_state_id, 1 }).is_error()) {
            async_complete_history_operation(operation_id, {}, {}, traversable().session_history().size());
            return;
        }
        ExtensionWebNavigation::tell_of_navigation_target(*navigable, same_document->target_entry.url);
    }
    // A page reloads a navigable whose active document it hosts.
    Optional<CanonicalTraversable::ReloadRequest> reload_request;
    if (auto* reload = parameters.get_pointer<Web::ReloadHistoryOperationParameters>()) {
        if (auto navigable = hosted_navigable(reload->navigable_id); navigable.has_value())
            reload_request = traversable().prepare_to_reload(*navigable, reload->entry, reload->navigation_api_state);
        if (!reload_request.has_value()) {
            async_complete_history_operation(operation_id, {}, {}, traversable().session_history().size());
            return;
        }
    }
    traversable().enqueue_history_operation(operation_id, move(parameters), *this, move(reload_request));
}

void WebContentPage::revoke_history_operation(Web::HTML::CrossProcessId operation_id)
{
    traversable().revoke_history_operation(*this, operation_id);
}

void WebContentPage::beforeunload_check_result(Web::HTML::CrossProcessId operation_id, Web::HTML::CheckIfUnloadingIsCanceledResult result, Web::HTML::UnloadPromptShown unload_prompt_shown)
{
    traversable().did_receive_beforeunload_check_result(*this, operation_id, result, unload_prompt_shown);
}

void WebContentPage::changing_navigable_history_job_reached_population(Web::HTML::CrossProcessId operation_id, Web::HTML::CrossProcessId navigable_id, Optional<Web::HTML::NavigationSourceSnapshot> active_document_source_snapshot_params)
{
    traversable().did_receive_changing_navigable_history_job_reached_population(*this, operation_id, navigable_id, move(active_document_source_snapshot_params));
}

void WebContentPage::changing_navigable_history_job_ready(Web::HTML::CrossProcessId operation_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::ChangingNavigableHistoryStepJobDisposition disposition, bool update_only)
{
    traversable().did_receive_changing_navigable_history_job_ready(*this, operation_id, navigable_id, disposition, update_only);
}

void WebContentPage::descendant_unload_task_complete(Web::HTML::CrossProcessId unload_id, Web::HTML::CrossProcessId navigable_id)
{
    traversable().did_receive_descendant_unload_task_complete(*this, unload_id, navigable_id);
}

void WebContentPage::request_navigable_document_abort(Web::HTML::CrossProcessId navigable_id)
{
    auto navigable = traversable().find(navigable_id);
    if (!navigable.has_value() || !holds_container_of(*navigable, "request_navigable_document_abort"sv))
        return;
    auto endpoint = endpoint_hosting_navigable_represented_by(navigable_id);
    if (!endpoint)
        return;
    endpoint->async_abort_navigable_document(navigable_id);
}

void WebContentPage::request_navigable_document_unfullscreen(Web::HTML::CrossProcessId navigable_id)
{
    auto endpoint = endpoint_hosting_navigable_represented_by(navigable_id);
    if (!endpoint)
        return;
    endpoint->async_unfullscreen_navigable_document(navigable_id);
}

// The container of a navigable is in the page hosting its parent, which runs the remaining steps of the request.
// The request waits in the page hosting the requesting navigable's document until every page above has answered.
void WebContentPage::request_navigable_container_fullscreen(Web::HTML::CrossProcessId navigable_id, Web::HTML::CrossProcessId requesting_navigable_id, Web::Fullscreen::RequestType request_type)
{
    if (auto host = page_hosting_container_of(navigable_id))
        host->async_fullscreen_navigable_container(navigable_id, requesting_navigable_id, request_type);
    else
        navigable_container_fullscreen_complete(requesting_navigable_id);
}

void WebContentPage::navigable_container_fullscreen_complete(Web::HTML::CrossProcessId requesting_navigable_id)
{
    if (auto host = page_hosting_navigable(requesting_navigable_id))
        host->async_container_fullscreen_complete(requesting_navigable_id);
}

void WebContentPage::request_navigable_container_unfullscreen(Web::HTML::CrossProcessId navigable_id)
{
    if (auto host = page_hosting_container_of(navigable_id))
        host->async_unfullscreen_navigable_container(navigable_id);
    else
        navigable_container_unfullscreen_complete(navigable_id);
}

void WebContentPage::navigable_container_unfullscreen_complete(Web::HTML::CrossProcessId navigable_id)
{
    if (auto host = page_hosting_navigable(navigable_id))
        host->async_container_unfullscreen_complete(navigable_id);
}

// The document of the tab's top-level traversable runs the steps, wherever a close request reached fullscreen.
void WebContentPage::request_fully_exit_fullscreen()
{
    view().exit_fullscreen();
}

RefPtr<WebContentPage> WebContentPage::page_hosting_container_of(Web::HTML::CrossProcessId navigable_id) const
{
    auto navigable = hosted_navigable(navigable_id);
    if (!navigable.has_value() || !navigable->parent())
        return {};
    auto host = traversable().page_hosting(*navigable->parent());
    if (!host || !host->is_open())
        return {};
    return host;
}

RefPtr<WebContentPage> WebContentPage::page_hosting_navigable(Web::HTML::CrossProcessId navigable_id) const
{
    auto navigable = traversable().find(navigable_id);
    if (!navigable.has_value())
        return {};
    auto host = traversable().page_hosting(*navigable);
    if (!host || !host->is_open())
        return {};
    return host;
}

void WebContentPage::request_child_navigable_unload(Web::HTML::CrossProcessId navigable_id)
{
    if (auto navigable = traversable().find(navigable_id); navigable.has_value() && !holds_container_of(*navigable, "request_child_navigable_unload"sv))
        return;
    traversable().did_receive_child_navigable_unload_request(*this, navigable_id);
}

void WebContentPage::changing_navigable_continuation_applied(Web::HTML::CrossProcessId operation_id, Web::HTML::CrossProcessId navigable_id, Optional<Web::HTML::HostedNavigableState> activated_navigable_state, Optional<Web::HTML::SessionHistoryEntryPersistedState> previous_entry_persisted_state)
{
    traversable().did_receive_changing_navigable_continuation_applied(*this, operation_id, navigable_id, move(activated_navigable_state), move(previous_entry_persisted_state));
}

void WebContentPage::nonchanging_navigable_history_state_updated(Web::HTML::CrossProcessId operation_id, Web::HTML::CrossProcessId navigable_id)
{
    traversable().did_receive_nonchanging_navigable_history_state_updated(*this, operation_id, navigable_id);
}

void WebContentPage::did_request_close_of_traversable(Web::HTML::CrossProcessId navigable_id, Web::HTML::CrossProcessId source_navigable_id, Web::HTML::NavigationSourceSnapshot source_snapshot)
{
    // window.close() from a document another process hosts: the process hosting the traversable's document runs the
    // rest of its steps.
    if (traversable().id() != navigable_id)
        return;

    // The process closing it must host the navigable it closes from. The request comes through the page holding the
    // traversable's tab, which is not the source's when the two are different tabs.
    Optional<CanonicalNavigable&> source;
    RefPtr<WebContentPage> source_page;
    client().for_each_page([&](WebContentPage& page) {
        source = page.hosted_navigable(source_navigable_id);
        if (!source.has_value())
            return IterationDecision::Continue;
        source_page = page;
        return IterationDecision::Break;
    });
    if (!source.has_value())
        return;

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-close
    // 6. If all the following are true:
    //    - thisTraversable is script-closable;
    //    - the incumbent global object's browsing context is familiar with browsingContext; and
    //    - the incumbent global object's navigable is allowed by sandboxing to navigate thisTraversable, given sourceSnapshotParams,
    // NB: The requesting process found these true. The UI process checks them again with the state it holds, including
    //     the sandboxing flags of the incumbent global object's associated Document and the activation of the input it
    //     delivered to the page hosting it.
    Web::InitiatorSourceSnapshot source_snapshot_params {
        .sandboxing_flags = source_snapshot.sandboxing_flags | source->active_document().active_sandboxing_flag_set(),
        .has_transient_activation = source_snapshot.has_transient_activation && source_page->has_transient_user_activation(),
    };
    if (!traversable().is_script_closable() || !source->is_familiar_with(traversable()) || !source->allowed_by_sandboxing_to_navigate(traversable(), source_snapshot_params))
        return;

    auto endpoint = endpoint_hosting_navigable_represented_by(navigable_id);
    if (!endpoint)
        return;
    endpoint->async_close_traversable_from_script(navigable_id);
}

void WebContentPage::did_inspect_dom_tree(String dom_tree)
{
    if (displays_tab()) {
        if (view().on_received_dom_tree)
            view().on_received_dom_tree(parse_json(dom_tree, "DOM tree"sv));
    }
}

void WebContentPage::did_inspect_dom_node(DOMNodeProperties properties)
{
    if (displays_tab()) {
        if (view().on_received_dom_node_properties)
            view().on_received_dom_node_properties(move(properties));
    }
}

void WebContentPage::did_finish_editing_dom_node(Optional<Web::UniqueNodeID> node_id)
{
    if (displays_tab()) {
        if (view().on_finished_editing_dom_node)
            view().on_finished_editing_dom_node(node_id);
    }
}

void WebContentPage::did_mutate_dom(Mutation mutation)
{
    if (displays_tab()) {
        if (view().on_dom_mutation_received)
            view().on_dom_mutation_received(move(mutation));
    }
}

void WebContentPage::did_get_dom_node_html(String html)
{
    if (displays_tab()) {
        if (view().on_received_dom_node_html)
            view().on_received_dom_node_html(move(html));
    }
}

void WebContentPage::did_resolve_dom_node_url(u64 request_id, String resolved_url)
{
    if (displays_tab()) {
        auto handler = view().on_resolved_dom_node_url.take(request_id);
        if (handler.has_value())
            (*handler)(move(resolved_url));
    }
}

void WebContentPage::did_complete_js_console_input(u64 request_id, Optional<Vector<String>> matches, String match_prop)
{
    if (displays_tab()) {
        auto handler = view().on_completed_js_console_input.take(request_id);
        if (handler.has_value())
            (*handler)(DevTools::DevToolsDelegate::ConsoleInputCompletion { move(matches), move(match_prop) });
    }
}

void WebContentPage::did_receive_network_response_headers(u64 request_id, u32 status_code, Optional<String> reason_phrase, Vector<HTTP::Header> response_headers, Requests::CacheState cache_state)
{
    if (displays_tab()) {
        if (view().on_network_response_headers_received)
            view().on_network_response_headers_received(request_id, status_code, reason_phrase, response_headers, cache_state);
    }
}

void WebContentPage::did_update_indexed_database(String update)
{
    if (displays_tab())
        view().notify_indexed_database_changed(parse_json(update, "IndexedDB update"sv));
}

// NB: The page gets the system clipboard data for its paste action once, while it handles the paste shortcut the view
//     delivered to it. The browser's Paste command hands the data over itself.
void WebContentPage::did_request_clipboard_entries_for_paste(u64 request_id)
{
    Vector<Web::Clipboard::SystemClipboardItem> items;
    if (!may_synthesize_input(*this) && !view().take_paste_shortcut_handled_by({}, *this)) {
        async_retrieved_clipboard_entries(request_id, entries_or_denial(move(items)));
        return;
    }
    view().read_clipboard_item([page = NonnullRefPtr { *this }, request_id](Web::Clipboard::SystemClipboardItem item) {
        if (!page->is_open())
            return;
        Vector<Web::Clipboard::SystemClipboardItem> items;
        if (!item.system_clipboard_representations.is_empty())
            items.append(move(item));
        page->async_retrieved_clipboard_entries(request_id, entries_or_denial(move(items)));
    });
}

void WebContentPage::did_request_clipboard_entries(u64 request_id, Web::HTML::CrossProcessId reading_document_id)
{
    Vector<Web::Clipboard::SystemClipboardItem> items;
    auto document = hosted_document_with_id(reading_document_id);
    if (document && extension_grants_clipboard_access(*this, reading_document_id, "clipboardRead"sv)) {
        // NB: A page of an extension that no view shows, like its background page, reads the clipboard of the
        //     browser, which a view reads too.
        auto on_read = [page = NonnullRefPtr { *this }, request_id](Web::Clipboard::SystemClipboardItem item) {
            if (!page->is_open())
                return;
            Vector<Web::Clipboard::SystemClipboardItem> items;
            if (!item.system_clipboard_representations.is_empty())
                items.append(move(item));
            page->async_retrieved_clipboard_entries(request_id, move(items));
        };
        if (auto* view = view_if_exists())
            view->read_clipboard_item(move(on_read));
        else
            Application::the().read_clipboard_item(move(on_read));
        return;
    }
    if (!document || !has_transient_user_activation()) {
        async_retrieved_clipboard_entries(request_id, entries_or_denial(move(items)));
        return;
    }
    view().read_clipboard_item([page = NonnullRefPtr { *this }, request_id, reading_document_id, origin = document->origin()](Web::Clipboard::SystemClipboardItem item) mutable {
        if (!page->is_open())
            return;
        auto* view = page->view_if_exists();
        if (!view || item.system_clipboard_representations.is_empty()) {
            page->async_retrieved_clipboard_entries(request_id, OptionalNone {});
            return;
        }
        if (view->is_clipboard_data_written_by(item, origin)) {
            Vector<Web::Clipboard::SystemClipboardItem> items;
            items.append(move(item));
            page->async_retrieved_clipboard_entries(request_id, entries_or_denial(move(items)));
            return;
        }
        // The clipboard is read again once the user presses Paste, so the page gets what the user is pasting.
        view->request_paste_confirmation(origin, [page = move(page), request_id, reading_document_id](bool accepted) {
            if (!page->is_open())
                return;
            auto* view = page->view_if_exists();
            if (!accepted || !view || !page->hosted_document_with_id(reading_document_id)) {
                page->async_retrieved_clipboard_entries(request_id, OptionalNone {});
                return;
            }
            view->read_clipboard_item([page, request_id](Web::Clipboard::SystemClipboardItem item) {
                if (!page->is_open())
                    return;
                Vector<Web::Clipboard::SystemClipboardItem> items;
                if (!item.system_clipboard_representations.is_empty())
                    items.append(move(item));
                page->async_retrieved_clipboard_entries(request_id, entries_or_denial(move(items)));
            });
        });
    });
}

// The navigations the UI process fetches for the view send the header that lets the disk cache store their responses
// in test mode.
void WebContentPage::did_set_disk_cache_enabled_for_navigations_for_testing(bool enabled)
{
    if (Application::web_content_options().is_test_mode != IsTestMode::Yes) {
        client().did_misbehave("did_set_disk_cache_enabled_for_navigations_for_testing"sv, "not a test"sv);
        return;
    }
    if (auto* view = view_if_exists())
        view->set_disk_cache_enabled_for_navigations_for_testing(enabled);
}

void WebContentPage::did_set_site_compatibility_data_for_testing(JsonValue data)
{
    if (Application::web_content_options().is_test_mode != IsTestMode::Yes) {
        client().did_misbehave("did_set_site_compatibility_data_for_testing"sv, "not a test"sv);
        return;
    }
    auto parsed_data = Web::SiteCompatibilityData::from_json(data);
    if (parsed_data.is_error()) {
        client().did_misbehave("did_set_site_compatibility_data_for_testing"sv, "invalid site compatibility data"sv);
        return;
    }
    client().set_site_compatibility_data_for_testing(make_ref_counted<Web::SharedSiteCompatibilityData>(parsed_data.release_value()));
}

void WebContentPage::did_run_clipboard_command()
{
    if (!m_traversable)
        return;
    if (auto view = m_traversable->view(); view.has_value())
        view->did_run_clipboard_command({}, *this);
}

void WebContentPage::did_request_copy_selection_for_testing()
{
    // NB: This stands in for the browser's Copy command.
    if (!WebContentClient::renderers_may_synthesize_input_for_testing()) {
        client().did_misbehave("did_request_copy_selection_for_testing"sv, "not a test"sv);
        return;
    }
    view().copy_selection();
}

void WebContentPage::did_request_cut_selection_for_testing()
{
    // NB: This stands in for the browser's Cut command.
    if (!WebContentClient::renderers_may_synthesize_input_for_testing()) {
        client().did_misbehave("did_request_cut_selection_for_testing"sv, "not a test"sv);
        return;
    }
    view().cut_selection();
}

void WebContentPage::did_request_paste_from_clipboard_for_testing()
{
    // NB: This stands in for the browser's Paste command, which hands the page the system clipboard data.
    if (!WebContentClient::renderers_may_synthesize_input_for_testing()) {
        client().did_misbehave("did_request_paste_from_clipboard_for_testing"sv, "not a test"sv);
        return;
    }
    view().paste_from_clipboard(Web::Clipboard::PasteMode::AllMimeTypes);
}

void WebContentPage::did_request_spell_check(u64 request_id, Utf16String text)
{
    view().did_request_spell_check({}, *this, request_id, move(text));
}

void WebContentPage::did_request_writing_suggestion(u64 request_id, Utf16String text, u32 caret_offset)
{
    view().did_request_writing_suggestion({}, *this, request_id, move(text), caret_offset);
}

void WebContentPage::did_request_text_replacement(u64 request_id, Utf16String text)
{
    view().did_request_text_replacement({}, *this, request_id, move(text));
}

void WebContentPage::did_get_translation_language_sample(u64 request_id, Web::TranslationLanguageSample sample)
{
    view().page_translation().did_get_language_sample({}, request_id, move(sample));
}

void WebContentPage::did_request_translation(Web::TranslationUnit unit)
{
    view().page_translation().did_request_translation({}, *this, move(unit));
}

void WebContentPage::did_request_set_system_focus(bool has_system_focus)
{
    if (!may_change_window(*this, "did_request_set_system_focus"sv))
        return;
    traversable().set_has_system_focus(has_system_focus, *this);
}

void WebContentPage::did_request_set_system_visibility_state(Web::HTML::VisibilityState visibility_state)
{
    if (!may_change_window(*this, "did_request_set_system_visibility_state"sv))
        return;
    view().set_system_visibility_state(visibility_state);
}

void WebContentPage::did_request_navigation_start(Web::HTML::CrossProcessId navigable_id, URL::URL url, Utf16String navigation_id, Optional<Web::HTML::NavigationStartRequest> start_request)
{
    (void)rebind_blob_url_entry(client().session().blob_url_store.ptr(), url);
    auto target_navigable = hosted_navigable(navigable_id);

    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate
    // 20. If navigable's ongoing navigation is "traversal":
    //     2. Return.
    // NB: The page ran this step against the ongoing navigation it knew of, which the traversal queue can have set to
    //     "traversal" since.
    if (!target_navigable.has_value() || target_navigable->ongoing_navigation().has<OngoingTraversal>()) {
        async_navigation_ended(navigable_id, navigation_id);
        return;
    }

    Optional<SourceOfNavigation> source;
    if (start_request.has_value()) {
        if (auto const& fetch_client = start_request->source_snapshot_params.fetch_client; fetch_client.has_value()) {
            source = find_source_of_navigation(client(), *fetch_client);
            if (!source.has_value()) {
                async_navigation_ended(navigable_id, navigation_id);
                return;
            }
            start_request->initiator_origin = source->client_context->origin;
            // NB: The Hub's record of the source document says whether it allows downloading, which its process does not.
            start_request->source_snapshot_params.allows_downloading = source->allows_downloading;
        }
        // NB: A page names the source document of a navigation it starts, but for one that internals.loadURL() starts
        //     in test mode, which is a navigation from the browser's UI.
        else if (Application::web_content_options().is_test_mode == IsTestMode::Yes) {
            start_request->source_snapshot_params = Web::HTML::create_navigation_source_snapshot_without_a_source_document();
            start_request->initiator_origin = URL::Origin::create_opaque();
        } else {
            async_navigation_ended(navigable_id, navigation_id);
            return;
        }
    }

    // NB: The steps of a navigation that this page's process takes name it by its ID, so a navigation that the process
    //     starts must not take the ID of one that the navigable has, as one that the browser's UI started.
    if (target_navigable->navigation_with_id(navigation_id)) {
        client().did_misbehave("did_request_navigation_start"sv, "navigation ID is taken"sv);
        return;
    }
    if (start_request.has_value() && url.scheme() == "file"sv && !may_navigate_to_a_local_file(client())) {
        async_navigation_ended(navigable_id, navigation_id);
        return;
    }
    if (ExtensionIdentity::intercept_navigation(*target_navigable, url) || target_navigable->is_navigation_refused_by_extension_popup(url)) {
        // NB: The page's process has already reported the start of the navigation to WebDriver BiDi.
        if (auto* webdriver_bidi = WebDriverBiDi::the())
            webdriver_bidi->navigation_failed(*target_navigable, { .id = navigation_id, .status = WebDriverBiDi::NavigationStatusType::Canceled, .url = url });
        async_navigation_ended(navigable_id, navigation_id);
        return;
    }

    if (!start_request.has_value()) {
        if (url.scheme() != "javascript"sv) {
            client().did_misbehave("did_request_navigation_start"sv, "navigation without a start request is not to a javascript: URL"sv);
            return;
        }
        target_navigable->begin_evaluating_javascript_url(url, navigation_id, *this);
        return;
    }

    target_navigable->admit_navigation(move(url), move(navigation_id), start_request.release_value(), move(source), *this, StartedInBrowserUI::No);
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate
void WebContentPage::begin_navigation_unload_check(CanonicalNavigable& target_navigable, Utf16String const& navigation_id)
{
    // 25.1. Let unloadPromptCanceled be the result of checking if unloading is canceled for navigable's active
    //       document's inclusive descendant navigables.
    auto on_complete = [page = NonnullRefPtr<WebContentPage>(*this), navigable_id = target_navigable.id(), navigation_id](Web::HTML::CheckIfUnloadingIsCanceledResult result) {
        page->did_complete_navigation_unload_check(navigable_id, navigation_id, result);
    };
    // NB: The navigating process checks this itself where no document could show an unload prompt.
    if (auto navigation = target_navigable.navigation_with_id(navigation_id)) {
        if (auto const* checking = navigation->state.get_pointer<CanonicalNavigation::CheckingIfUnloadingIsCanceled>(); checking && checking->start_request.checked_if_unloading_is_canceled) {
            on_complete(Web::HTML::CheckIfUnloadingIsCanceledResult::Continue);
            return;
        }
    }
    target_navigable.top_level_traversable().check_if_unloading_is_canceled(target_navigable, move(on_complete), navigation_id);
}

Optional<WebContentPage::SourceOfNavigation> WebContentPage::source_of_navigation(CanonicalNavigable const& navigable, WebContentPage& page, Web::HTML::SerializedEnvironmentSettingsObject const& fetch_client)
{
    if (navigable.active_document().relevant_global_object().relevant_settings_object().id() != fetch_client.id || !page.hosts_active_document_of(navigable))
        return {};
    auto const& url = navigable.active_document_url();
    Optional<URL::URL> inherited_url;
    if (Web::HTML::url_matches_about_blank(url) || Web::HTML::url_matches_about_srcdoc(url))
        inherited_url = ExtensionContentScripts::principal_url_of(navigable, navigable.active_document().origin());
    return SourceOfNavigation {
        .page = page,
        .client_context = navigation_source_client_context(navigable, fetch_client),
        .inherited_url = move(inherited_url),
        .content_script_precursor = navigable.active_document().content_script_precursor(),
        .allows_downloading = navigable.active_document().allows_downloading(),
        .embedder_policy = navigable.active_document().embedder_policy(),
    };
}

RefPtr<WebContentPage> WebContentPage::page_with_id(Web::PageId page_id)
{
    RefPtr<WebContentPage> found;
    WebContentClient::for_each_client([&](WebContentClient& client) {
        found = client.page(page_id);
        return found ? IterationDecision::Break : IterationDecision::Continue;
    });
    return found;
}

Optional<WebContentPage::SourceOfNavigation> WebContentPage::find_source_of_navigation(WebContentClient& process, Web::HTML::SerializedEnvironmentSettingsObject const& fetch_client)
{
    Optional<SourceOfNavigation> source;
    process.for_each_page([&](WebContentPage& page) {
        if (!page.has_traversable())
            return IterationDecision::Continue;
        page.traversable().for_each_in_inclusive_subtree([&](CanonicalNavigable const& navigable) {
            source = source_of_navigation(navigable, page, fetch_client);
            return source.has_value() ? IterationDecision::Break : IterationDecision::Continue;
        });
        return source.has_value() ? IterationDecision::Break : IterationDecision::Continue;
    });
    return source;
}

struct HeldSourceOfNavigation {
    Web::HTML::EnvironmentId environment_id;
    WebContentPage::SourceOfNavigation source;
};

static HashMap<Utf16String, HeldSourceOfNavigation>& held_sources_of_navigation()
{
    static auto& held_sources = *new HashMap<Utf16String, HeldSourceOfNavigation>;
    return held_sources;
}

void WebContentPage::hold_source_of_navigation(Web::HTML::PreparedNavigationDescriptor const& navigation)
{
    auto const& fetch_client = navigation.source_snapshot_params.fetch_client;
    if (!fetch_client.has_value() || !navigation.source_page_id.has_value())
        return;
    auto source_page = page_with_id(*navigation.source_page_id);
    if (!source_page)
        return;
    auto source = find_source_of_navigation(source_page->client(), *fetch_client);
    if (!source.has_value())
        return;
    // NB: The browser's UI loads the navigation, which takes its held source, or lets go of the source if it never does.
    held_sources_of_navigation().set(navigation.navigation_id, { .environment_id = fetch_client->id, .source = source.release_value() });
}

Optional<WebContentPage::SourceOfNavigation> WebContentPage::take_held_source_of_navigation(Utf16String const& navigation_id, Web::HTML::SerializedEnvironmentSettingsObject const& fetch_client)
{
    auto held = held_sources_of_navigation().take(navigation_id);
    if (!held.has_value() || held->environment_id != fetch_client.id)
        return {};
    return move(held->source);
}

void WebContentPage::release_held_source_of_navigation(Utf16String const& navigation_id)
{
    held_sources_of_navigation().remove(navigation_id);
}

static NonnullRefPtr<NetworkLoader> create_network_loader_for(WebContentPage& page, MayReadLocalFile may_read_local_file, Optional<NavigationFrame> frame, RefPtr<PartitionedRequestServerClient> previous_client = {})
{
    auto content_blocking = Application::the().content_blocking_enabled() ? NetworkLoader::ContentBlocking::Enabled : NetworkLoader::ContentBlocking::Disabled;
    auto* performance_view = page.view_if_exists();
    auto performance_owner = performance_view ? performance_view->owner_view_id().value_or(performance_view->view_id()) : Optional<u64> {};
    auto client_provider = NetworkLoader::client_provider_for(page.client().session(), performance_owner, frame, move(previous_client));
    auto network_loader = NetworkLoader::create(move(client_provider), content_blocking, may_read_local_file);
    if (Application::web_content_options().proxy_autoconfig_url.has_value())
        network_loader->set_uses_proxy_autoconfig();
    if (auto* view = page.view_if_exists(); view && view->disk_cache_enabled_for_navigations_for_testing())
        network_loader->set_disk_cache_enabled_for_testing();
    if (auto const& data = page.client().site_compatibility_data_for_testing())
        network_loader->set_site_compatibility_data_for_testing(*data);
    network_loader->set_sites_without_content_blocking(Application::the().sites_without_content_blocking());
    return network_loader;
}

NonnullRefPtr<NetworkLoader> WebContentPage::create_network_loader(MayReadLocalFile may_read_local_file)
{
    return create_network_loader_for(*this, may_read_local_file, {});
}

NonnullRefPtr<NetworkLoader> WebContentPage::create_network_loader(MayReadLocalFile may_read_local_file, NavigationFrame const& frame)
{
    return create_network_loader_for(*this, may_read_local_file, frame);
}

// A navigation the user starts in the browser's UI may load every file of every extension, a traversal to an entry
// whose document was an extension's page every file of that extension, and a navigation that an extension's page starts
// every file of that extension. The others may load only web-accessible files. The process that hosts the source
// document hosts the pages of an extension only if site isolation put them there.
static ExtensionNavigationAccess extension_navigation_access(WebContentClient const& requesting_client, StartedInBrowserUI started_in_browser_ui, Optional<WebContentPage::SourceOfNavigation> const& source, Optional<String> const& held_extension_uuid)
{
    using Scope = ExtensionNavigationAccess::Scope;
    // NB: A navigation in a private session loads the files only of the extensions that run in private sessions.
    auto is_private = requesting_client.is_private();
    if (started_in_browser_ui == StartedInBrowserUI::Yes)
        return { Scope::EveryExtension, {}, {}, {}, {}, is_private };
    ExtensionResourceRequester requester;
    if (source.has_value())
        requester.origin = source->client_context->origin;
    if (held_extension_uuid.has_value())
        return { Scope::OneExtension, *held_extension_uuid, move(requester), {}, {}, is_private };
    if (source.has_value()) {
        if (auto extension = source->page->client().hosted_extension())
            return { Scope::OneExtension, extension->uuid(), move(requester), {}, {}, is_private };
    }
    return { Scope::WebAccessibleResources, {}, move(requester), {}, {}, is_private };
}

RefPtr<NavigationParamsCreation> WebContentPage::start_creating_navigation_params(CanonicalNavigable& navigable, Web::HTML::NavigationPopulationRequest const& request, OngoingNavigation expected_ongoing_navigation, Optional<SourceOfNavigation> const& given_source, AllowPOST allow_POST, MayReadLocalFile may_read_local_file, StartedInBrowserUI started_in_browser_ui, Optional<String> const& held_extension_uuid, NavigationParamsCreation::CompletionSteps completion_steps)
{
    auto const& fetch_client = request.source_snapshot_params.fetch_client;
    auto source = fetch_client.has_value() ? given_source : Optional<SourceOfNavigation> {};

    auto& session = client().session();
    // NB: The requests of the navigation are for the navigable, which the Hub names to extensions by its frame ID.
    auto frame = navigable.navigation_frame();
    if (source.has_value()) {
        frame.document_origin = source->client_context->origin;
        frame.inherited_url = source->inherited_url;
    }
    if (auto const* parent = navigable.parent())
        frame.parent_document_url = parent->active_document_url();
    auto network_loader = create_network_loader_for(*this, may_read_local_file, frame, navigable.active_document().navigation_client());
    auto extension_access = extension_navigation_access(client(), started_in_browser_ui, source, held_extension_uuid);
    extension_access.tab_id = ExtensionTabs::tab_of_page(*this);
    extension_access.frame = move(frame);
    network_loader->set_extension_access(move(extension_access));
    NavigationParamsCreation::OtherProcessSteps other_process_steps;
    if (source.has_value()) {
        other_process_steps.report_source_violation = [source_page = source->page, environment_id = fetch_client->id](auto directive, u64 policy_index, URL::URL const& url) {
            if (!source_page->is_open() || !source_page->hosted_environment(environment_id).has_value())
                return;
            source_page->async_report_violation_of_environment(environment_id, policy_index, directive, url);
        };
    }
    if (RefPtr container_document = navigable.container_document()) {
        other_process_steps.report_container_document_violation = [container_document](auto directive, u64 policy_index, URL::URL const& url) {
            auto const& host = container_document->host();
            if (!host || !host->is_open())
                return;
            auto const& environment_id = container_document->relevant_global_object().relevant_settings_object().id();
            host->async_report_violation_of_environment(environment_id, policy_index, directive, url);
        };
        other_process_steps.clear_container_pending_resource_timing_start_time = [container_document, navigable_id = navigable.id()](Utf16String const& navigation_id) {
            auto const& host = container_document->host();
            if (host && host->is_open())
                host->async_clear_pending_resource_timing_start_time_of_container(navigable_id, navigation_id);
        };
    }
    if (RefPtr host = navigable.active_document().host()) {
        other_process_steps.take_text_directive_user_activation = [host, navigable_id = navigable.id()](Function<void(bool)> steps) {
            host->take_text_directive_user_activation(navigable_id, move(steps));
        };
    }
    RefPtr<Web::Fetch::Infrastructure::ClientContextSnapshot const> source_client_context = source.has_value() ? source->client_context.ptr() : nullptr;
    return NavigationParamsCreation::start(session, navigable, request, move(expected_ongoing_navigation), move(source_client_context), allow_POST, move(other_process_steps), move(network_loader), move(completion_steps));
}

void WebContentPage::did_complete_navigation_unload_check(Web::HTML::CrossProcessId navigable_id, Utf16String navigation_id, Web::HTML::CheckIfUnloadingIsCanceledResult unload_prompt_canceled)
{
    auto navigable = population_worker_navigable(navigable_id);
    if (!navigable.has_value())
        return;

    auto ongoing_navigation = navigable->navigation_with_id(navigation_id);
    auto* checking = ongoing_navigation ? ongoing_navigation->state.get_pointer<CanonicalNavigation::CheckingIfUnloadingIsCanceled>() : nullptr;
    if (!checking || ongoing_navigation->worker() != this)
        return;

    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate
    // 25.2. If unloadPromptCanceled is not "continue", or navigable's ongoing navigation is no longer navigationId:
    if (unload_prompt_canceled != Web::HTML::CheckIfUnloadingIsCanceledResult::Continue) {
        // 1. Invoke WebDriver BiDi navigation failed with navigable and a new WebDriver BiDi navigation status whose
        //    id is navigationId, status is "canceled", and url is url.
        // 2. Abort these steps.
        // NB: Canceling the navigation does both.
        navigable->did_cancel_navigation(move(navigation_id));
        return;
    }

    auto source = move(checking->source);
    auto population_request = Web::HTML::create_navigation_population_request(
        navigable_id, ongoing_navigation->url, navigation_id, move(checking->start_request),
        Application::the().allocate_ui_process_cross_process_id(),
        navigable->target_name());
    population_request.target_snapshot_params.sandboxing_flags |= navigable->snapshot_target_snapshot_params().sandboxing_flags;
    ongoing_navigation->history_entry = MUST(CanonicalSessionHistoryEntry::create_from_descriptor(Web::HTML::create_session_history_entry_descriptor(population_request.history_entry, 0)));
    ongoing_navigation->history_change = CanonicalNavigation::HistoryChange {
        .history_handling = population_request.history_handling,
        .user_involvement = population_request.user_involvement,
    };
    NonnullRefPtr loader = NavigationLoader::create(move(population_request));
    ongoing_navigation->state = CanonicalNavigation::Populating { loader };
    auto started_in_browser_ui = ongoing_navigation->started_in_browser_ui;
    // NB: Starting the navigation refused a file: URL to a process that may not navigate to local files.
    auto started = loader->attempt_to_populate_the_history_entrys_document(*ongoing_navigation->history_entry, *navigable, *this, source, AllowPOST::Yes, MayReadLocalFile::Yes, started_in_browser_ui,
        [weak_navigable = navigable->make_weak_ptr(), navigation_id, weak_loader = loader->make_weak_ptr()](RefPtr<WebContentPage> host) {
            if (!weak_navigable)
                return;
            if (!host) {
                weak_navigable->did_cancel_navigation(navigation_id);
                return;
            }

            // NB: The task step 5 of attempting to populate the history entry's document queues would leave historyEntry's
            //     document null and run these steps.
            if (weak_loader->creates_no_document()) {
                auto navigation = weak_navigable->navigation_with_id(navigation_id);
                if (!navigation)
                    return;
                NonnullRefPtr loader = *weak_loader;
                navigation->state = CanonicalNavigation::Finalizing { loader };

                // https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate
                // 25.9.1. Append session history traversal steps to navigable's traversable navigable to finalize a
                //         cross-document navigation given navigable, historyHandling, userInvolvement, and historyEntry.
                auto parameters = Web::FinalizeCrossDocumentNavigationHistoryOperationParameters {
                    .navigable_id = weak_navigable->id(),
                    .javascript_url_history_entry = {},
                    .navigation_id = navigation_id,
                    .user_involvement = {},
                    .environment_id = {},
                    .document_id = {},
                };
                weak_navigable->top_level_traversable().enqueue_history_operation(Application::the().allocate_ui_process_cross_process_id(), move(parameters), nullptr);
                return;
            }

            // https://html.spec.whatwg.org/multipage/browsing-the-web.html#attempt-to-populate-the-history-entry's-document
            // 5. Queue a global task on the navigation and traversal task source, given navigable's active window, to
            //    run these steps:
            // NB: The UI process ran the task's checks, and the page to host the document runs the rest.
            auto population = weak_loader->take_population();
            ExtensionContentScripts::add_to_population(*host, *weak_loader, weak_loader->populated_document(), population);
            host->async_populate_navigation(move(population));
        });

    // A navigation that fetches with a source document the UI process found no record of ends without its navigation
    // params.
    if (!started) {
        m_history_recorded_url_for_current_load.clear();
        navigable->did_cancel_navigation(move(navigation_id));
        return;
    }
    async_navigation_params_creation_started(navigable_id, navigation_id);

    // Requesting navigation params starts the fetch, so a view's top-level population begins its recorded
    // load here.
    if (navigable->is_top_level_traversable()) {
        if (displays_tab())
            begin_top_level_load(ongoing_navigation->loader()->request().history_entry.url);
    }
}

void WebContentPage::take_text_directive_user_activation(Web::HTML::CrossProcessId navigable_id, Function<void(bool)> steps)
{
    if (!is_open()) {
        steps(false);
        return;
    }
    auto request_id = m_next_text_directive_user_activation_request_id++;
    m_text_directive_user_activation_takers.set(request_id, move(steps));
    async_take_text_directive_user_activation(navigable_id, request_id);
}

void WebContentPage::did_take_text_directive_user_activation(u64 request_id, bool text_directive_user_activation)
{
    auto steps = m_text_directive_user_activation_takers.take(request_id);
    if (!steps.has_value()) {
        // A closed page answers its requests itself, and can still be sent the process's replies to them.
        if (is_open())
            client().did_misbehave("did_take_text_directive_user_activation"sv, "reply to no request"sv);
        return;
    }
    (*steps)(text_directive_user_activation);
}

void WebContentPage::did_fail_navigation_population(Web::HTML::CrossProcessId navigable_id, Utf16String navigation_id, Web::HTML::ResponseBodyAdopted response_body_adopted)
{
    // NB: The page populating a navigable's next document need not host the navigable yet.
    auto navigable = traversable().top_level_traversable().find(navigable_id);
    if (!navigable.has_value())
        return;

    // The failure must name the admitted transaction, and must come from a process that owns part of its
    // outcome: the population worker (javascript: evaluation) or the population host.
    auto ongoing_navigation = navigable->navigation_with_id(navigation_id);
    if (!ongoing_navigation
        || ongoing_navigation->is_finalizing()
        || (ongoing_navigation->worker() != this && ongoing_navigation->host() != this)) {
        return;
    }

    // Only the UI process ends a navigation while it creates the navigation params.
    auto const* populating = ongoing_navigation->state.get_pointer<CanonicalNavigation::Populating>();
    if (populating && populating->loader->navigation_params_creation())
        return;

    // Only a failed population handoff owns the loader's response body.
    if (populating && ongoing_navigation->host() == this) {
        if (response_body_adopted == Web::HTML::ResponseBodyAdopted::No)
            populating->loader->did_refuse_handoff_before_adopting_response_body();
        populating->loader->reclaim_response_body_after_failed_handoff();
    }

    m_history_recorded_url_for_current_load.clear();
    navigable->did_cancel_navigation(move(navigation_id));
}

// https://html.spec.whatwg.org/multipage/document-lifecycle.html#stop-document-loading
void WebContentPage::did_stop_navigation(Web::HTML::CrossProcessId navigable_id, Utf16String navigation_id)
{
    // NB: Only the process hosting a navigable's active document stops its navigation.
    auto navigable = hosted_navigable(navigable_id);
    if (!navigable.has_value() || !hosts_active_document_of(*navigable))
        return;

    // NB: A stop ends the navigation it names only while that is the navigable's uncommitted navigation.
    auto navigation = navigable->uncommitted_navigation();
    if (!navigation || navigation->navigation_id != navigation_id)
        return;

    // NB: The queued task of a stopped javascript: URL navigation ends it.
    if (navigation->state.has<CanonicalNavigation::EvaluatingJavaScriptURL>())
        return;

    navigable->did_cancel_navigation(move(navigation_id));
}

void WebContentPage::did_change_hosted_navigable_state(Web::HTML::CrossProcessId navigable_id, Web::HTML::HostedNavigableState state)
{
    // Only the process hosting a navigable's active document speaks for its state.
    auto navigable = hosted_navigable(navigable_id);
    if (!navigable.has_value())
        return;

    // A page standing in for a document the navigable lost, as the page displaying the tab after its process crashed
    // does, does not speak for that document.
    if (!hosts_active_document_of(*navigable))
        return;

    navigable->update_hosted_state(move(state));
}

void WebContentPage::did_set_opener_browsing_context(Web::HTML::CrossProcessId navigable_id, Optional<Web::HTML::CrossProcessId> opener_navigable_id)
{
    // Only the process hosting a navigable's active document speaks for its browsing context.
    auto navigable = hosted_navigable(navigable_id);
    if (!navigable.has_value() || !hosts_active_document_of(*navigable))
        return;
    navigable->did_set_opener_browsing_context(opener_navigable_id);
}

void WebContentPage::did_change_navigable_container_state(Web::HTML::CrossProcessId navigable_id, Web::HTML::ReplicatedContainerState state)
{
    auto navigable = traversable().find(navigable_id);
    if (!navigable.has_value() || !holds_container_of(*navigable, "did_change_navigable_container_state"sv))
        return;
    navigable->update_container_state(move(state));
}

void WebContentPage::did_update_frame_stats_displayed(Web::HTML::CrossProcessId frame_id, bool displayed)
{
    if (!Core::StatsLog::the())
        return;
    auto child_frame = traversable().find(frame_id);
    if (!child_frame.has_value() || !holds_container_of(*child_frame, "did_update_frame_stats_displayed"sv))
        return;
    child_frame->set_stats_displayed(displayed);
}

void WebContentPage::did_update_child_frame_viewport(Web::HTML::CrossProcessId frame_id, Web::DevicePixelRect viewport_rect, Web::DevicePixelRect viewport_intersection, double device_pixel_ratio)
{
    auto child_frame = traversable().find(frame_id);
    if (!child_frame.has_value() || !holds_container_of(*child_frame, "did_update_child_frame_viewport"sv))
        return;
    child_frame->set_viewport(viewport_rect, viewport_intersection, device_pixel_ratio);
}

void WebContentPage::did_forward_hover_to_child_frame(Web::HTML::CrossProcessId frame_id, Optional<Web::CSSPixelPoint> position, Web::CSSPixelPoint screen_position, u32 buttons, u32 modifiers)
{
    auto child_frame = traversable().find(frame_id);
    if (!child_frame.has_value() || !holds_container_of(*child_frame, "did_forward_hover_to_child_frame"sv) || !child_frame->has_remote_host())
        return;
    child_frame->remote_host().async_update_hover_in_hosted_root(frame_id, position, screen_position, buttons, modifiers);
}

// The page found the pointer over a child frame another process hosts, and hands the event down to that process. The
// view displaying the tab waits for the event until the process it went to finishes it.
void WebContentPage::did_forward_mouse_event_to_child_frame(Web::HTML::CrossProcessId frame_id, Web::MouseEvent event)
{
    auto child_frame = traversable().find(frame_id);
    if (!child_frame.has_value() || !holds_container_of(*child_frame, "did_forward_mouse_event_to_child_frame"sv) || !child_frame->has_remote_host()) {
        did_finish_handling_input_event(event.id, Web::EventResult::Dropped, {});
        return;
    }

    auto& host = child_frame->remote_host();
    view().did_forward_input_event({}, *this, event.id, host);
    host.async_mouse_event(frame_id, move(event), host.client().last_keyboard_dispatch_id());
}

// The page found a pinch over a child frame another process hosts, whose document gets the pinch's ctrl+wheel event.
void WebContentPage::did_forward_pinch_event_to_child_frame(Web::HTML::CrossProcessId frame_id, Web::PinchEvent event)
{
    auto child_frame = traversable().find(frame_id);
    if (!child_frame.has_value() || !holds_container_of(*child_frame, "did_forward_pinch_event_to_child_frame"sv) || !child_frame->has_remote_host()) {
        did_finish_handling_input_event(event.id, Web::EventResult::Dropped, {});
        return;
    }

    auto& host = child_frame->remote_host();
    view().did_forward_pinch_event({}, *this, event, host);
    // NB: The frame has yet to dispatch the event, whatever the page that forwards it claims.
    event.wheel_event_was_dispatched = false;
    host.async_pinch_event(frame_id, event, host.client().last_keyboard_dispatch_id());
}

void WebContentPage::did_destroy_child_frame(Web::HTML::CrossProcessId frame_id, Optional<Web::HTML::CrossProcessId> parent_document_state_id)
{
    auto child_frame = traversable().find(frame_id);
    if (!child_frame.has_value() || !holds_container_of(*child_frame, "did_destroy_child_frame"sv))
        return;
    traversable().remove(*child_frame, parent_document_state_id);
}

// https://html.spec.whatwg.org/multipage/links.html#downloading-hyperlinks
void WebContentPage::did_request_hyperlink_download(Web::HTML::SerializedEnvironmentSettingsObject fetch_client, URL::URL url, Optional<ByteString> proposed_filename, Web::ReferrerPolicy::ReferrerPolicy referrer_policy)
{
    // NB: The source document may have gone away since the renderer asked.
    auto source = find_source_of_navigation(client(), fetch_client);
    if (!source.has_value())
        return;

    // 2. If subject's node document's active sandboxing flag set has the sandboxed downloads browsing context flag
    //    set, then return.
    if (!source->allows_downloading || !client().session().may_start_download())
        return;

    // 8. Optionally, the user agent may return, if it believes doing so would safeguard the user from a potentially
    //    hostile download.

    // 9. Let request be a new request whose URL is urlString, client is entry settings object, initiator is "download",
    //    destination is the empty string, referrer policy is referrerPolicy, and whose use-URL-credentials flag is set.
    // AD-HOC: The entry settings object may be empty when a hyperlink is activated by the user, so the node
    //         document's relevant settings object is used as the request client instead.
    auto request = Web::Fetch::Infrastructure::Request::create();
    request->set_url(move(url));
    request->set_client(Web::HTML::RemoteEnvironmentSettings::create(fetch_client));
    request->set_client_snapshot(source->client_context);
    request->set_initiator(Web::Fetch::Infrastructure::Request::Initiator::Download);
    request->set_referrer_policy(referrer_policy);
    request->set_use_url_credentials(true);

    // NB: Populating the request from its client cannot read these from a client another process hosts.
    auto policy_container = Web::HTML::create_a_policy_container_from_serialized_policy_container(fetch_client.policy_container);
    // NB: The UI process holds the source document's embedder policy.
    policy_container->embedder_policy = source->embedder_policy;
    request->set_policy_container(move(policy_container));
    request->set_traversable_for_user_prompts(source->page->traversable().id());

    // 10. Fetch request, with processResponse set to the following steps given response response:
    // The downloader owns the fetch and its original session until the response can be handed off.
    auto& downloader = Application::the().file_downloader();
    auto& session = client().session();
    auto may_read_local_file = client().may_read_local_files() ? MayReadLocalFile::Yes : MayReadLocalFile::No;
    static u64 s_next_pending_download_id = 0;
    auto pending_download_id = s_next_pending_download_id++;
    auto source_navigable = source->page->traversable().find(*source->client_context->navigable_id);
    auto webdriver_bidi_context = source_navigable.map([](auto const& navigable) { return WebDriverBiDi::navigable_id(navigable); });
    // NB: The download is a request of the frame that the hyperlink is in.
    auto network_loader = source_navigable.has_value() ? create_network_loader(may_read_local_file, source_navigable->navigation_frame()) : create_network_loader(may_read_local_file);
    auto fetch_controller = WebView::fetch(session, request, move(network_loader), FetchController::ResponseBody::LeftInRequestServer, FetchController::ManualRedirects::NotProcessed,
        {
            .process_response = [downloader = downloader.make_weak_ptr(), pending_download_id, request, proposed_filename = move(proposed_filename), interface_origin = source->client_context->origin, webdriver_bidi_context = move(webdriver_bidi_context)](NonnullRefPtr<Web::Fetch::Infrastructure::Response const> response, Web::Fetch::Engine::LocalBodyPresentation body) {
                if (!downloader)
                    return;
                auto pending = downloader->pending_download(pending_download_id);
                if (!pending.has_value())
                    return;
                ArmedScopeGuard finish_pending = [&] { downloader->finish_pending_download(pending_download_id); };
                auto& session = pending->session;
                if (response->is_network_error())
                    return;

                // 1. Handle as a download response with subject's node navigable and null.
                auto internal_response = response->unsafe_response();
                auto response_url = internal_response->url().value_or(request->url());
                auto header_list = internal_response->header_list();
                auto* bidi = WebDriverBiDi::the();
                auto webdriver_bidi_network_response = pending->controller->webdriver_bidi_network_response(*internal_response);
                // FIXME: Report the response's end to DevTools.
                FileDownloader::ResponseFinished report_download_finished = [weak_bidi = bidi ? bidi->make_weak_ptr() : WeakPtr<WebDriverBiDi> {}, webdriver_bidi_context, webdriver_bidi_network_response = move(webdriver_bidi_network_response)](u64 decoded_size, Requests::RequestTimingInfo const* timing, Optional<StringView> error) {
                    if (weak_bidi && webdriver_bidi_context.has_value() && webdriver_bidi_network_response.is_object())
                        weak_bidi->navigation_response_finished(*webdriver_bidi_context, webdriver_bidi_network_response.as_object(), decoded_size, timing, error);
                };

                // NB: Handling a response with a null body as a download downloads nothing.
                if (body.has<Web::Fetch::Engine::NullBody>()) {
                    if (auto const& network_transport = internal_response->network_transport(); network_transport.has_value()) {
                        network_transport->handle->release_transfer_lease();
                        network_transport->handle->stop();
                    }
                    report_download_finished(0, nullptr, {});
                    return;
                }

                if (auto const& network_transport = internal_response->network_transport(); network_transport.has_value()) {
                    auto const& handle = network_transport->handle;
                    if (auto const& lease = handle->transfer_lease(); lease.has_value()) {
                        NavigationLoader::ResponseBodyForDownload lease_body {
                            .transfer_lease = *lease,
                            .owner_client_id = handle->request()->request_server_client_id(),
                            .same_site_context = request->same_site_context(),
                        };
                        // RequestServer ignores the stop of a request it moved, and ends one whose adoption it rejected.
                        FileDownloader::ResponseFinished stop_source_and_report = [weak_handle = handle->make_weak_ptr<Web::Fetch::Engine::NetworkTransportHandle>(), report = move(report_download_finished)](u64 decoded_size, Requests::RequestTimingInfo const* timing, Optional<StringView> error) {
                            if (auto source = weak_handle.strong_ref(); source && error.has_value()) {
                                source->release_transfer_lease();
                                source->stop();
                            }
                            report(decoded_size, timing, error);
                        };
                        // NB: The credentials mode is "same-origin", so an opaque response came without credentials.
                        auto retry_credentials = request->response_tainting() == Web::Fetch::Infrastructure::Request::ResponseTainting::Basic
                            ? FileDownloader::RequestCredentials::SameOrigin
                            : FileDownloader::RequestCredentials::Omit;
                        if (!handle_as_a_download(*session, response_url, *header_list, lease_body, proposed_filename, interface_origin, FileDownloader::MayIssueOwnRequests::No, retry_credentials, move(stop_source_and_report))) {
                            handle->release_transfer_lease();
                            handle->stop();
                        }
                        return;
                    }
                }

                auto const& delivered_body = body.get<Web::Fetch::Engine::Delivered<Web::Fetch::Engine::NonNullLocalBodyHandle>>();
                if (auto const* bytes = delivered_body.handle().get_pointer<Core::ImmutableBytes>()) {
                    handle_as_a_download(*session, response_url, *header_list, bytes->bytes(), proposed_filename, interface_origin, FileDownloader::MayIssueOwnRequests::No, {}, move(report_download_finished));
                    return;
                }
                auto const& channel = delivered_body.handle().get<NonnullRefPtr<Web::Fetch::Engine::FetchByteChannel>>();
                auto length = internal_response->body().has_value() ? internal_response->body()->length() : Optional<u64> {};
                finish_pending.disarm();
                Web::Fetch::Engine::read_whole_body(Web::Fetch::Infrastructure::ResponseBody { channel, length }, [downloader, pending_download_id, response_url, header_list, proposed_filename, interface_origin, report_download_finished = move(report_download_finished)](Web::Fetch::Engine::WholeBodyReadResult result) mutable {
                    if (!downloader)
                        return;
                    auto pending = downloader->pending_download(pending_download_id);
                    if (!pending.has_value()) {
                        report_download_finished(0, nullptr, "The browsing session has ended"sv);
                        return;
                    }
                    ScopeGuard finish_pending = [&] { downloader->finish_pending_download(pending_download_id); };
                    auto& session = pending->session;
                    auto const* bytes = result.get_pointer<ByteBuffer>();
                    if (!bytes) {
                        report_download_finished(0, nullptr, "Response body could not be read"sv);
                        return;
                    }
                    handle_as_a_download(*session, response_url, *header_list, bytes->bytes(), proposed_filename, interface_origin, FileDownloader::MayIssueOwnRequests::No, {}, move(report_download_finished));
                }); },
            // NB: Main fetch checks the request against its client's connect-src.
            .on_violation = [source_page = source->page, environment_id = fetch_client.id](Web::ContentSecurityPolicy::RequestViolation violation) {
                auto const* client = violation.reported_to.get_pointer<Web::ContentSecurityPolicy::RequestViolation::RemoteClient>();
                if (!client || violation.effective_directive != "connect-src"sv)
                    return;
                if (!source_page->is_open() || !source_page->hosted_environment(environment_id).has_value())
                    return;
                source_page->async_report_violation_of_environment(environment_id, client->policy_index, Web::ContentSecurityPolicy::RemoteViolationDirective::ConnectSrc, violation.resource); },
            .on_transport_activity = {},
        });
    downloader.add_pending_download(pending_download_id, { session, move(fetch_controller) });
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#attempt-to-populate-the-history-entry's-document
void WebContentPage::handle_navigation_response_as_a_download(NavigationLoader& loader)
{
    auto const& navigation_params = loader.result().navigation_params.get<NavigationParams>();
    auto const& response = *navigation_params.response;
    // NB: Handling a response with a null body as a download downloads nothing.
    if (navigation_params.response_body.has<Empty>() && !navigation_params.service_worker_response_body)
        return;
    auto header_list = response.header_list();

    auto response_url = response.url().value();
    auto* bidi = WebDriverBiDi::the();
    auto report_download_finished = [weak_bidi = bidi ? bidi->make_weak_ptr() : WeakPtr<WebDriverBiDi> {}, response_end = loader.take_webdriver_bidi_response_end()](u64 decoded_size, Requests::RequestTimingInfo const* timing, Optional<StringView> error) {
        if (weak_bidi && response_end.has_value())
            weak_bidi->navigation_response_finished(response_end->context, response_end->network_response, decoded_size, timing, error);
    };

    // 5. Queue a global task on the navigation and traversal task source, given navigable's active window, to run these
    //    steps:
    //    5. Otherwise, if navigationParams's response has a `Content-Disposition` header specifying the attachment
    //       disposition type, then:
    // AD-HOC: A response of a type that loading a document hands off to external software is handled the same way.
    //       1. Let sourceAllowsDownloading be sourceSnapshotParams's allows downloading.
    auto source_allows_downloading = loader.request().source_snapshot_params.allows_downloading;

    //       2. Let targetAllowsDownloading be false if navigationParams's final sandboxing flag set has the sandboxed
    //          downloads browsing context flag set; otherwise true.
    // INTEROP: The final sandboxing flag set includes the flags from the response's own Content Security Policy. Chrome
    //          and Firefox download a response whose policy has a sandbox directive without allow-downloads, so only
    //          consider targetSnapshotParams's sandboxing flags. See https://github.com/whatwg/html/issues/13468.
    auto target_allows_downloading = !has_flag(loader.request().target_snapshot_params.sandboxing_flags, Web::HTML::SandboxingFlagSet::SandboxedDownloads);

    //       3. Let uaAllowsDownloading be true.
    //       4. Optionally, the user agent may set uaAllowsDownloading to false, if it believes doing so would safeguard
    //          the user from a potentially hostile download.
    //       5. If sourceAllowsDownloading, targetAllowsDownloading, and uaAllowsDownloading are true, then:
    if (!source_allows_downloading || !target_allows_downloading || !client().session().may_start_download()) {
        report_download_finished(0, nullptr, "Navigation download was rejected"sv);
        return;
    }

    //          1. Handle as a download navigationParams's response with navigable and navigationId.
    if (auto const* bytes = navigation_params.response_body.get_pointer<ByteBuffer>()) {
        handle_as_a_download(client().session(), response_url, *header_list, bytes->bytes(), {}, loader.source_origin(), FileDownloader::MayIssueOwnRequests::Yes, {}, move(report_download_finished));
        return;
    }
    if (auto body = navigation_params.service_worker_response_body) {
        handle_as_a_download(client().session(), response_url, *header_list, body.release_nonnull(), {}, loader.source_origin(), FileDownloader::MayIssueOwnRequests::Yes, {}, move(report_download_finished));
        return;
    }

    auto body = loader.response_body_for_a_download();
    if (!body.has_value()) {
        report_download_finished(0, nullptr, "Navigation response is no longer available for download"sv);
        return;
    }
    // RequestServer ignores the stop of a request it moved, and ends one whose adoption it rejected.
    FileDownloader::ResponseFinished stop_source_and_report = [weak_source = loader.response_body_request(), report = move(report_download_finished)](u64 decoded_size, Requests::RequestTimingInfo const* timing, Optional<StringView> error) {
        if (auto source = weak_source.strong_ref(); source && error.has_value()) {
            source->release_transfer_lease();
            source->stop();
        }
        report(decoded_size, timing, error);
    };
    // NB: A retry sends a GET request, which would not repeat a form submission.
    Optional<FileDownloader::RequestCredentials> retry_credentials;
    if (body->same_site_context.is_safe_method)
        retry_credentials = FileDownloader::RequestCredentials::Include;

    // NB: A download that failed before adopting the response body leaves the loader to stop it.
    if (handle_as_a_download(client().session(), response_url, *header_list, body.release_value(), {}, loader.source_origin(), FileDownloader::MayIssueOwnRequests::Yes, retry_credentials, move(stop_source_and_report)))
        loader.did_hand_response_body_to_a_download();

    //       6. Set saveExtraDocumentState to false.
}

void WebContentPage::did_finish_loading(Web::HTML::CrossProcessId navigable_id, Web::HTML::CrossProcessId document_id)
{
    // NB: Only the page hosting the active document finishes loading it. A page standing in for a document the
    //     navigable lost, as the page displaying the tab after its process crashed does, finishes loading the stand-in;
    //     that must not surface in the view.
    auto navigable = traversable().find(navigable_id);
    if (!navigable.has_value() || !hosts_active_document_of(*navigable))
        return;

    if (navigable->active_document().id() != document_id)
        return;

    if (navigable->tracked_load_navigation_id() != navigable->active_document_load().navigation_id)
        return;

    // NB: The document a history operation is fetching a replacement for does not finish the operation's load.
    if (navigable->is_top_level_traversable() && traversable().has_unactivated_load())
        return;

    navigable->clear_active_document_load();
    if (!navigable->is_top_level_traversable())
        return;

    if (displays_tab()) {
        auto const& committed_url = view().url();

        // The WebUI channel goes to the process the UI process gave the WebUI's document to, never by a URL a process
        // reports. A page that loads anything else loses its channel.
        if (auto const& web_ui_host = navigable->active_document().web_ui_host(); web_ui_host.has_value() && client().hosted_web_ui() == web_ui_host) {
            if (auto web_ui = WebUI::create(client(), m_id, *web_ui_host); web_ui.is_error()) {
                warnln("Could not create WebUI for {}: {}", committed_url, web_ui.error());
                m_web_ui = nullptr;
            } else {
                m_web_ui = web_ui.release_value();
            }
        } else {
            m_web_ui = nullptr;
        }

        auto title = shows_error_page(view()) ? Optional<String> {} : history_title(view().title(), committed_url);

        dbgln_if(WEBVIEW_HISTORY_DEBUG, "[History] Load finished for page {} at '{}' with title '{}'",
            m_id,
            committed_url,
            title.has_value() ? title->bytes_as_string_view() : "<none>"sv);

        maybe_record_history_visit_for_current_load(committed_url, title, "load finish"sv);
        if (title.has_value())
            view().did_change_visited_page_title(committed_url, *title);

        view().did_finish_navigation();

        if (view().on_load_finish)
            view().on_load_finish(committed_url);

        for (auto const& [id, listener] : view().m_navigation_listeners) {
            if (listener.on_load_finish)
                listener.on_load_finish(committed_url);
        }
    }
}

// Whether this is the page that shows the popup of an extension, while it shows a page of the extension.
static bool is_page_of_extension_popup(WebContentPage const& page, ViewImplementation const* view)
{
    return view && view->is_extension_popup() && &view->page() == &page
        && Application::the().extension_popup_may_show(view->view_id(), view->traversable().active_document_url());
}

// Only the popup of an extension has a size to ask for.
void WebContentPage::did_change_preferred_size(Gfx::IntSize size, Web::DevicePixelSize viewport_size)
{
    auto* view = view_if_exists();
    if (is_page_of_extension_popup(*this, view) && view->on_preferred_size_change)
        view->on_preferred_size_change(size, viewport_size);
}

// Only the popup of an extension waits for its page to paint.
void WebContentPage::did_first_paint(Web::HTML::CrossProcessId document_id, bool is_contentful)
{
    auto* view = view_if_exists();
    if (is_page_of_extension_popup(*this, view) && view->on_first_paint)
        view->on_first_paint(document_id, is_contentful);
}

void WebContentPage::did_change_title(Utf16String title)
{
    if (auto process = WebView::Application::process_manager().find_child(client().child_id()); process.has_value())
        process->set_title(title);

    if (displays_tab()) {
        if (!title.is_empty() && !shows_error_page(view())) {
            auto title_utf8 = title.to_utf8();

            maybe_record_history_visit_for_current_load(view().url(), title_utf8, "title change"sv);
            dbgln_if(WEBVIEW_HISTORY_DEBUG, "[History] Title changed for page {} at '{}' to '{}'",
                m_id,
                view().url(),
                title_utf8);

            view().did_change_visited_page_title(view().url(), title_utf8);
        }

        if (title.is_empty())
            title = Utf16String::from_utf8(view().url().serialize());

        view().set_title({}, title);
    }
}

void WebContentPage::did_request_context_menu(Web::HTML::CrossProcessId local_root_id, Web::HTML::CrossProcessId navigable_id, Gfx::IntPoint content_position, Web::ContextMenuForInputEventsTarget for_input_events_target, Optional<Utf16String> misspelled_word, Optional<u64> text_fragment_generation_id)
{
    if (auto target = view_position(local_root_id, content_position); target.has_value()) {
        ExtensionMenus::page_will_request_context_menu(target->view, *this, navigable_id);
        target->view.did_request_page_context_menu({}, *this, target->position, for_input_events_target, move(misspelled_word), text_fragment_generation_id);
    }
}

void WebContentPage::did_request_spelling_menu_action_for_testing(Web::SpellingMenuActionForTesting action, u32 guess_index)
{
    // NB: This activates the tab's own menu actions, so only automation may ask for it.
    if (!WebContentClient::renderers_may_synthesize_input_for_testing()) {
        client().did_misbehave("did_request_spelling_menu_action_for_testing"sv, "not a test"sv);
        return;
    }
    view().activate_spelling_menu_action_for_testing({}, *this, action, guess_index);
}

void WebContentPage::did_request_page_translation_for_testing(String target_language)
{
    // NB: This translates the tab as its menu would, so only automation may ask for it.
    if (!WebContentClient::renderers_may_synthesize_input_for_testing()) {
        client().did_misbehave("did_request_page_translation_for_testing"sv, "not a test"sv);
        return;
    }
    view().page_translation().translate_for_testing({}, move(target_language));
}

void WebContentPage::did_request_link_context_menu(Web::HTML::CrossProcessId local_root_id, Web::HTML::CrossProcessId navigable_id, Gfx::IntPoint content_position, Web::HTML::PreparedNavigationDescriptor navigation, ByteString, unsigned, Optional<u64> text_fragment_generation_id)
{
    auto verified_navigation = navigation_from_page(client(), move(navigation));
    if (!verified_navigation.has_value())
        return;
    if (auto target = view_position(local_root_id, content_position); target.has_value()) {
        ExtensionMenus::page_will_request_context_menu(target->view, *this, navigable_id);
        target->view.did_request_link_context_menu({}, *this, target->position, verified_navigation.release_value(), text_fragment_generation_id);
    }
}

void WebContentPage::did_generate_text_fragment_url(u64 request_id, Optional<URL::URL> url)
{
    view().did_generate_text_fragment_url(request_id, move(url));
}

void WebContentPage::did_request_image_context_menu(Web::HTML::CrossProcessId local_root_id, Web::HTML::CrossProcessId navigable_id, Gfx::IntPoint content_position, Web::HTML::PreparedNavigationDescriptor navigation, ByteString, unsigned, bool image_can_be_copied, Optional<Web::HTML::PreparedNavigationDescriptor> link_navigation, Optional<String> image_mime_type)
{
    auto verified_navigation = navigation_from_page(client(), move(navigation));
    if (!verified_navigation.has_value())
        return;
    // NB: A link the page may not navigate to takes only its own actions out of the menu, the image's stay.
    Optional<Web::HTML::PreparedNavigationDescriptor> verified_link_navigation;
    if (link_navigation.has_value())
        verified_link_navigation = navigation_from_page(client(), link_navigation.release_value());
    if (auto target = view_position(local_root_id, content_position); target.has_value()) {
        ExtensionMenus::page_will_request_context_menu(target->view, *this, navigable_id);
        target->view.did_request_image_context_menu({}, *this, target->position, verified_navigation.release_value(), image_can_be_copied, move(verified_link_navigation), move(image_mime_type));
    }
}

void WebContentPage::did_request_media_context_menu(Web::HTML::CrossProcessId local_root_id, Web::HTML::CrossProcessId navigable_id, Gfx::IntPoint content_position, ByteString, unsigned, Web::MediaContextMenu menu, Optional<Web::HTML::PreparedNavigationDescriptor> navigation)
{
    Optional<Web::HTML::PreparedNavigationDescriptor> verified_navigation;
    if (navigation.has_value()) {
        verified_navigation = navigation_from_page(client(), navigation.release_value());
        if (!verified_navigation.has_value())
            return;
    }
    if (auto target = view_position(local_root_id, content_position); target.has_value()) {
        ExtensionMenus::page_will_request_context_menu(target->view, *this, navigable_id);
        target->view.did_request_media_context_menu({}, *this, target->position, move(menu), move(verified_navigation));
    }
}

void WebContentPage::did_get_highlighted_source(String html)
{
    // NB: The source belongs to this page, so the new tab must have its privacy, whichever tab is active by now.
    ViewImplementation* related_view = nullptr;
    if (m_traversable) {
        if (auto view = m_traversable->view(); view.has_value())
            related_view = &view.value();
    }
    if (auto new_tab = Application::the().open_blank_new_tab(Web::HTML::ActivateTab::Yes, related_view); new_tab.has_value()) {
        new_tab->did_start_showing_page_source();
        new_tab->load_html(html);
    }
}

void WebContentPage::did_get_debugger_environments(u64 request_id, Optional<String> error, Vector<DebuggerEnvironment> environments)
{
    if (displays_tab()) {
        auto callback = view().m_pending_debugger_environments_requests.take(request_id);
        if (!callback.has_value()) {
            if (view().m_cancelled_debugger_environments_requests.remove(request_id))
                return;
            client().did_misbehave("did_get_debugger_environments"sv, "unexpected request ID"sv);
            return;
        }
        if (error.has_value())
            (*callback)(Error::from_string_view(error->bytes_as_string_view()));
        else
            (*callback)(move(environments));
    }
}

void WebContentPage::did_evaluate_javascript_in_debugger_frame(u64 request_id, Optional<String> error, DebuggerEvaluationResult result)
{
    if (displays_tab()) {
        auto callback = view().m_pending_debugger_evaluation_requests.take(request_id);
        if (!callback.has_value()) {
            if (view().m_cancelled_debugger_evaluation_requests.remove(request_id))
                return;
            client().did_misbehave("did_evaluate_javascript_in_debugger_frame"sv, "unexpected request ID"sv);
            return;
        }
        if (error.has_value())
            (*callback)(error.release_value());
        else
            (*callback)(move(result));
    }
}

void WebContentPage::did_get_debugger_object_properties(u64 request_id, Optional<String> error, DebuggerObjectProperties properties)
{
    if (displays_tab()) {
        auto callback = view().m_pending_debugger_object_properties_requests.take(request_id);
        if (!callback.has_value()) {
            if (view().m_cancelled_debugger_object_properties_requests.remove(request_id))
                return;
            client().did_misbehave("did_get_debugger_object_properties"sv, "unexpected request ID"sv);
            return;
        }
        if (error.has_value())
            (*callback)(error.release_value());
        else
            (*callback)(move(properties));
    }
}

void WebContentPage::did_get_debugger_source_positions(u64 request_id, Vector<DebuggerSourcePosition> positions)
{
    if (displays_tab()) {
        auto callback = view().m_pending_debugger_source_positions_requests.take(request_id);
        if (!callback.has_value()) {
            if (view().m_cancelled_debugger_source_positions_requests.remove(request_id))
                return;
            client().did_misbehave("did_get_debugger_source_positions"sv, "unexpected request ID"sv);
            return;
        }
        (*callback)(move(positions));
    }
}

void WebContentPage::did_request_alert(Utf16String message)
{
    did_open_dialog(Web::PendingDialog::Alert, message);
    view().did_open_user_prompt({});
    if (view().on_request_alert)
        view().on_request_alert(message);
}

static HashTable<String>& origins_with_before_unload_prompts_for_testing()
{
    static NeverDestroyed<HashTable<String>> origins;
    return *origins;
}

bool WebContentPage::has_requested_before_unload_prompt_for_testing(StringView origin)
{
    return origins_with_before_unload_prompts_for_testing().contains(origin);
}

// The prompts of an origin that a test holds, to answer them later, and how many it asked for since the test held them.
struct HeldBeforeUnloadPrompts {
    u32 count { 0 };
    Vector<Function<void(bool)>> prompts;
    // NB: Every call that waits for a prompt hears of it, so that a second call does not leave the first one waiting.
    Vector<Function<void()>> prompt_waiters;
};

static HashMap<String, HeldBeforeUnloadPrompts>& held_before_unload_prompts_for_testing()
{
    static NeverDestroyed<HashMap<String, HeldBeforeUnloadPrompts>> prompts;
    return *prompts;
}

// Holds the prompts of the origin from now on, and tells how many it asked for since then.
String WebContentPage::hold_before_unload_prompts_for_testing(String origin)
{
    return String::number(held_before_unload_prompts_for_testing().ensure(move(origin)).count);
}

// Tells once the origin has a held prompt how many it asked for, or answers its oldest held prompt.
void WebContentPage::answer_before_unload_prompt_for_testing(String const& origin, Optional<bool> accepted, Function<void(String)> answer)
{
    auto held = held_before_unload_prompts_for_testing().find(origin);
    if (held == held_before_unload_prompts_for_testing().end()) {
        answer("The prompts of the origin are not held"_string);
        return;
    }
    if (held->value.prompts.is_empty()) {
        if (accepted.has_value()) {
            answer("The origin has no held prompt"_string);
            return;
        }
        held->value.prompt_waiters.append([origin, answer = move(answer)]() mutable {
            answer_before_unload_prompt_for_testing(origin, {}, move(answer));
        });
        return;
    }
    if (accepted.has_value())
        held->value.prompts.take_first()(*accepted);
    answer(String::number(held->value.count));
}

void WebContentPage::did_request_before_unload(Web::HTML::CrossProcessId check_id, String source)
{
    // A close may already have moved on while this process was unresponsive.
    if (!m_owed_replies.contains({ OwedReply::Kind::BeforeunloadCheck, check_id, {} })) {
        routed_proxy()->async_before_unload_closed(id(), false);
        return;
    }
    if (Application::web_content_options().is_test_mode == IsTestMode::Yes)
        origins_with_before_unload_prompts_for_testing().set(source);
    did_open_dialog(Web::PendingDialog::BeforeUnload, {}, check_id);
    auto weak_traversable = m_traversable;
    auto origin_page_id = id();
    auto close_prompt = [weak_traversable, origin_page_id, check_id](bool accepted) {
        if (!weak_traversable)
            return;
        accepted = weak_traversable->answer_beforeunload_prompt(check_id, accepted);

        weak_traversable->for_each_hosting_page([&](WebContentPage& page) {
            if (page.id() != origin_page_id)
                page.async_did_open_dialog_in_another_process(Web::PendingDialog::None, Utf16View {});
            else
                page.routed_proxy()->async_before_unload_closed(origin_page_id, accepted);
        });
    };

    if (view().on_request_before_unload) {
        view().on_request_before_unload(source, move(close_prompt));
        return;
    }
    if (auto held = held_before_unload_prompts_for_testing().find(source); held != held_before_unload_prompts_for_testing().end()) {
        ++held->value.count;
        held->value.prompts.append(move(close_prompt));
        auto prompt_waiters = move(held->value.prompt_waiters);
        for (auto& prompt_waiter : prompt_waiters)
            prompt_waiter();
        return;
    }

    close_prompt(true);
}

void WebContentPage::did_request_confirm(Utf16String message)
{
    did_open_dialog(Web::PendingDialog::Confirm, message);
    view().did_open_user_prompt({});
    if (view().on_request_confirm)
        view().on_request_confirm(message);
}

void WebContentPage::did_request_prompt(Utf16String message, Utf16String default_)
{
    did_open_dialog(Web::PendingDialog::Prompt, message);
    view().did_open_user_prompt({});
    if (view().on_request_prompt)
        view().on_request_prompt(message, default_);
}

void WebContentPage::did_change_favicon(Web::HTML::CrossProcessId document_id, Optional<URL::URL> icon_url, Optional<Gfx::ShareableBitmap> favicon, Web::HTML::FaviconChangeCause cause)
{
    if (favicon.has_value() && !favicon->is_valid()) {
        dbgln("DidChangeFavicon: Received invalid favicon");
        return;
    }

    if (displays_tab() && hosts_active_document_of(traversable()) && traversable().active_document().id() == document_id) {
        if (cause == Web::HTML::FaviconChangeCause::Page)
            maybe_record_history_visit_for_current_load(view().url(), history_title(view().title(), view().url()), "favicon change"sv);
        auto bitmap = favicon.map([](auto const& icon) -> Gfx::Bitmap const& { return *icon.bitmap(); });
        view().set_favicon({}, bitmap, icon_url, cause);
    }
}

void WebContentPage::did_request_delete_all_cookies(u64 request_id, URL::URL url)
{
    if (auto access = client().http_cookie_access_for(url); access != WebContentClient::HTTPCookieAccess::Allowed) {
        if (access == WebContentClient::HTTPCookieAccess::Refused)
            client().did_misbehave("did_request_delete_all_cookies"sv, "not running a WebDriver cookie command"sv);
        else
            async_did_delete_all_cookies(request_id);
        return;
    }

    client().session().cookie_jar->delete_all_cookies(url);
    async_did_delete_all_cookies(request_id);
}

Messages::WebContentClient::DidRequestNewWebViewResponse WebContentPage::did_request_new_web_view(Web::HTML::ActivateTab activate_tab, Web::HTML::WebViewHints hints, Web::HTML::CrossProcessId current_navigable_id, Utf16String name, bool no_opener, Optional<URL::URL> current_document_base_url)
{
    // The requesting navigable is one the requesting page hosts. A request naming one it does not is refused before the
    // chrome is asked for a view, so nothing is created for a traversable that never will be.
    auto current_navigable = hosted_navigable(current_navigable_id);
    if (!current_navigable.has_value())
        return { {}, {}, {}, {}, {}, {}, {}, Web::HTML::VisibilityState::Hidden, {} };

    // AD-HOC: The background page of a WebExtension has no window, and nothing would show one that it opens.
    // FIXME: Open a tab through the browser UI instead, as tabs.create() does.
    if (view().is_extension_background_page())
        return { {}, {}, {}, {}, {}, {}, {}, Web::HTML::VisibilityState::Hidden, {} };

    Optional<CanonicalNavigable&> picture_in_picture_navigable;
    if (hints.picture_in_picture_window.has_value()) {
        picture_in_picture_navigable = hosted_navigable(hints.picture_in_picture_window->navigable_id);
        if (!picture_in_picture_navigable.has_value())
            return { {}, {}, {}, {}, {}, {}, {}, Web::HTML::VisibilityState::Hidden, {} };

        // https://w3c.github.io/picture-in-picture/#request-picture-in-picture
        // A window needs and consumes the activation of the user's input, which the renderer checks, unless the document
        // asking for it has one open. A compromised renderer skips that check, so whatever the popup setting, the UI
        // process checks the activation of input it delivered, and the window it opened for the navigable's document.
        if (!PictureInPictureManager::the().document_has_open_window(*picture_in_picture_navigable) && !consume_transient_user_activation())
            return { {}, {}, {}, {}, {}, {}, {}, Web::HTML::VisibilityState::Hidden, {} };
    } else {
        // https://html.spec.whatwg.org/multipage/document-sequences.html#the-rules-for-choosing-a-navigable
        // --> If currentNavigable's active window does not have transient activation and the user agent has been
        //     configured to not show popups
        // NB: The popup blocker runs in the renderer, which a compromised renderer skips, so the UI process checks the
        //     activation of the input it delivered to the page.
        if (Application::the().blocks_pop_ups() && !has_transient_user_activation())
            return { {}, {}, {}, {}, {}, {}, {}, Web::HTML::VisibilityState::Hidden, {} };

        // --> If sandboxingFlagSet has the sandboxed auxiliary navigation browsing context flag set
        // NB: The renderer checks this too. The Hub checks its own record of the active document's sandboxing.
        if (has_flag(current_navigable->active_document().active_sandboxing_flag_set(), Web::HTML::SandboxingFlagSet::SandboxedAuxiliaryNavigation))
            return { {}, {}, {}, {}, {}, {}, {}, Web::HTML::VisibilityState::Hidden, {} };
    }

    auto root_navigable_id = Application::the().allocate_ui_process_cross_process_id();
    auto document_id = Application::the().allocate_ui_process_cross_process_id();

    // A Picture-in-Picture window is not chosen by web content, so it skips the rules for choosing a navigable.
    auto [traversable, window_type] = picture_in_picture_navigable.has_value()
        ? CanonicalNavigable::ChosenTopLevelTraversable { CanonicalTraversable::create_a_new_top_level_traversable(root_navigable_id, {}, Web::HTML::create_initial_session_history_entry_descriptor(Application::the().allocate_ui_process_cross_process_id(), Application::the().allocate_ui_process_cross_process_id(), {}, {}), document_id), Web::HTML::WindowType::NewAndUnrestricted }
        : current_navigable->choose_a_new_top_level_traversable(*this, name, no_opener, move(current_document_base_url), root_navigable_id, document_id);

    auto new_page_id = Application::the().allocate_page_id();
    client().open_page_for_new_top_level_traversable(new_page_id, traversable);

    String window_handle;
    if (picture_in_picture_navigable.has_value()) {
        window_handle = PictureInPictureManager::the().open_window(*this, *picture_in_picture_navigable, traversable, hints.picture_in_picture_window->video_size);
    } else if (view().on_new_web_view) {
        window_handle = view().on_new_web_view(activate_tab, hints, traversable);
    }

    if (!traversable.view().has_value()) {
        client().discard_page_of_undisplayed_top_level_traversable(new_page_id);
        CanonicalTraversable::remove_from_user_agent_top_level_traversable_set(traversable);
        return { {}, {}, {}, {}, {}, {}, {}, Web::HTML::VisibilityState::Hidden, move(window_handle) };
    }
    traversable.represent_group_everywhere();
    ExtensionTabs::view_did_open_from(view(), *traversable.view());
    if (auto source = hosted_navigable(current_navigable_id); source.has_value() && !picture_in_picture_navigable.has_value())
        ExtensionWebNavigation::navigation_target_did_open(*source, traversable);

    auto environment_id = traversable.active_document().relevant_global_object().relevant_settings_object().id();
    Optional<u64> browsing_context_group_id = traversable.active_browsing_context().group()->id();
    return { new_page_id, root_navigable_id, traversable.active_session_history_entry()->descriptor(), move(environment_id), document_id, browsing_context_group_id, window_type, traversable.system_visibility_state(), move(window_handle) };
}

void WebContentPage::did_close_browsing_context()
{
    traversable().remove_page(*this);
    // NB: Before unregistering, so an acknowledged embedded discard closes an otherwise-unused server immediately.
    m_detached_close_pending = false;
    close();
    client().unregister_embedded_page(m_id);

    if (displays_tab()) {
        auto& view = this->view();
        view.did_close_browsing_context({});
        if (view.on_close)
            view.on_close();
    }
}

void WebContentPage::did_show_validation_message(Web::HTML::CrossProcessId local_root_id, Gfx::IntPoint position, Utf16String message)
{
    if (auto target = view_position(local_root_id, position); target.has_value() && target->view.on_show_validation_message)
        target->view.on_show_validation_message(target->view.to_widget_position(target->position), move(message));
}

void WebContentPage::did_close_select_dropdown()
{
    if (auto* view = view_if_exists())
        view->did_close_select_dropdown({}, *this);
}

void WebContentPage::did_request_select_dropdown(u64 request_id, Web::HTML::CrossProcessId local_root_id, Gfx::IntRect select_rect, float item_font_size, Vector<Web::HTML::SelectItem> items)
{
    if (auto target = view_position(local_root_id, select_rect.location()); target.has_value())
        target->view.did_request_select_dropdown({}, *this, request_id, { target->position, select_rect.size() }, item_font_size, move(items));
}

void WebContentPage::did_request_primary_paste()
{
    if (!has_transient_user_activation())
        return;
    Application::the().read_clipboard_text(Application::ClipboardType::Selection, [page = NonnullRefPtr { *this }](Utf16String text) {
        if (page->is_open())
            page->async_paste(text);
    });
}

void WebContentPage::did_update_primary_selection(String text)
{
    Application::the().set_clipboard_text(move(text), Application::ClipboardType::Selection);
}

void WebContentPage::did_update_session_history_entry_scroll_restoration_mode(Web::HTML::CrossProcessId navigable_id, Web::HTML::SessionHistoryEntryIdentity entry_identity, Web::HTML::ScrollRestorationMode scroll_restoration_mode)
{
    auto navigable = hosted_navigable(navigable_id);
    if (!navigable.has_value())
        return;
    if (scroll_restoration_mode != Web::HTML::ScrollRestorationMode::Auto
        && scroll_restoration_mode != Web::HTML::ScrollRestorationMode::Manual) {
        client().did_misbehave("did_update_session_history_entry_scroll_restoration_mode"sv, "invalid scroll restoration mode"sv);
        return;
    }
    navigable->top_level_traversable().update_session_history_entry_scroll_restoration_mode(*navigable, entry_identity, scroll_restoration_mode);
}

void WebContentPage::did_request_pinch_event_for_testing(Web::HTML::CrossProcessId local_root_id, Web::PinchEvent event)
{
    // NB: As for a key event for testing, the event is dispatched as the user's own.
    if (!WebContentClient::renderers_may_synthesize_input_for_testing()) {
        client().did_misbehave("did_request_pinch_event_for_testing"sv, "not a test"sv);
        return;
    }

    // The event is relative to the viewport of the local root its page dispatches input to.
    if (auto root = view().traversable().find(local_root_id); root.has_value())
        event.position.translate_by(view().traversable().local_root_offset(*root));
    // Only the compositor sets this, on its way to WebContent.
    event.async_zoom_performed_default_action = false;
    view().enqueue_pinch_event_for_testing({}, event);
}

void WebContentPage::did_request_webdriver_mouse_event(u64 request_id, Web::HTML::CrossProcessId local_root_id, Web::MouseEvent event)
{
    // NB: As for a key event for testing, the event is dispatched as the user's own.
    if (!may_synthesize_input(*this)) {
        client().did_misbehave("did_request_webdriver_mouse_event"sv, "not driven by WebDriver or a test"sv);
        return;
    }

    // NB: The renderer dispatches the event to a local root it hosts, so naming another would aim it at a document of
    //     another page. The renderer reports the viewports of the child navigables it hosts with their parents, so
    //     only a local root's viewport bounds the event below.
    auto root = hosted_navigable(local_root_id);
    if (!root.has_value() || (!root->is_top_level_traversable() && !root->has_remote_host())) {
        client().did_misbehave("did_request_webdriver_mouse_event"sv, "not a local root hosted by the page"sv);
        return;
    }

    // NB: The event enters the tab's input path at its position in the tab, so a position outside the viewport of the
    //     local root would reach whatever the tab shows there. A legitimate one is inside, as WebDriver's actions move
    //     the pointer only within the viewport. The viewport of an isolated iframe may not be known yet.
    auto viewport_size = root->is_top_level_traversable() ? view().viewport_size() : root->viewport_rect().map([](auto const& rect) { return rect.size(); }).value_or({});
    Web::DevicePixelRect viewport { {}, viewport_size };
    if (!viewport.contains(event.position)) {
        // NB: The viewport can shrink while a button is pressed, and the page must still get the button's release, so
        //     it goes to the nearest position in the viewport.
        if (event.type != Web::MouseEvent::Type::MouseUp || viewport.is_empty()) {
            async_did_handle_webdriver_mouse_event(request_id);
            return;
        }
        auto clamped_x = clamp(event.position.x(), viewport.left(), viewport.right() - 1);
        auto clamped_y = clamp(event.position.y(), viewport.top(), viewport.bottom() - 1);
        event.screen_position.translate_by(Web::DevicePixelPoint { clamped_x, clamped_y } - event.position);
        event.position = { clamped_x, clamped_y };
    }

    // The event is relative to the viewport of the local root its page dispatches input to.
    auto offset = view().traversable().local_root_offset(*root);
    event.position.translate_by(offset);
    event.screen_position.translate_by(offset);
    // Only the compositor sets these, on its way to WebContent.
    event.async_scroll_performed_default_action = false;
    event.scrollbar_dragged_by_compositor = {};
    event.wheel_gesture_mark = {};
    auto on_handled = [page = NonnullRefPtr<WebContentPage>(*this), request_id]() {
        page->async_did_handle_webdriver_mouse_event(request_id);
    };
    view().enqueue_webdriver_mouse_event({}, move(event), move(on_handled));
}

void WebContentPage::request_traversable_close(bool prompt_to_unload)
{
    if (!displays_tab())
        return;

    // AD-HOC: Script cannot close the background page of a WebExtension, which the process hosting it already
    //         knows. The browser closes the page as it unloads the extension, without this request.
    if (auto view = traversable().view(); view.has_value() && view->is_extension_background_page())
        return;

    traversable().definitely_close_top_level_traversable(prompt_to_unload);
}

Messages::WebContentClient::StartWorkerAgentResponse WebContentPage::start_worker_agent(Web::HTML::WorkerAgentStartRequest request)
{
    // A page hosting an isolated iframe's document belongs to its tab's view as much as the view's own page does.
    auto outside_document = document_with_hosted_environment(request.outside_settings.id);
    if (!outside_document.has_value())
        return { 0, {}, false };
    request.outside_settings = serialize_settings_of(outside_document->navigable, outside_document->document, request.outside_settings);
    auto const& outside_settings = outside_document->document.relevant_global_object().relevant_settings_object();
    auto started_agent = WorkerAgentManager::the().start_worker_agent(client(), m_id, outside_settings, move(request));
    return { started_agent.agent_id, move(started_agent.thread_transport), started_agent.is_hosted_in_owner_process };
}

void WebContentPage::register_dedicated_worker(Web::HTML::WorkerAgentStartRequest request, IPC::TransportHandle worker_transport)
{
    auto outside_document = document_with_hosted_environment(request.outside_settings.id);
    if (!outside_document.has_value())
        return;
    request.outside_settings = serialize_settings_of(outside_document->navigable, outside_document->document, request.outside_settings);
    auto const& outside_settings = outside_document->document.relevant_global_object().relevant_settings_object();
    WorkerAgentManager::the().register_dedicated_worker(client(), outside_settings, move(request), move(worker_transport));
}

Messages::WebContentClient::DidRequestMediaDeviceSaltResponse WebContentPage::did_request_media_device_salt(Web::HTML::EnvironmentId environment_id)
{
    auto key = canonical_storage_key(environment_id);
    if (!key.has_value())
        return ByteString {};
    auto& jar = *client().session().storage_jar;
    auto endpoint = Web::StorageAPI::StorageEndpointType::MediaDeviceIdSalt;
    jar.mark_accessed(endpoint, *key);
    if (auto salt = jar.get_item(endpoint, *key, {}); salt.has_value())
        return salt->to_byte_string();
    auto salt = Utf16String::from_utf8(generate_random_uuid());
    if (jar.set_item(endpoint, *key, {}, salt).has<StorageOperationError>())
        return ByteString {};
    return salt.to_byte_string();
}

Messages::WebContentClient::DidRequestStorageUsageResponse WebContentPage::did_request_storage_usage(Web::HTML::EnvironmentId environment_id)
{
    auto canonical_key = canonical_storage_key(environment_id);
    if (!canonical_key.has_value())
        return 0;
    auto usage = client().session().storage_jar->usage(*canonical_key);
    if (auto* store = client().session().file_system_store.ptr())
        usage += store->usage(*canonical_key);
    usage += IndexedDBRegistry::the().usage(client().session(), *canonical_key);
    if (auto settings = hosted_environment(environment_id); settings.has_value()) {
        ServiceWorkerClientEnvironment client_environment {
            .connection = ServiceWorkerClientConnection { client() },
            .settings = *settings,
            .has_cross_site_ancestor = hosted_environment_has_cross_site_ancestor(environment_id).value_or(true),
        };
        usage += client().session().service_worker_registry->storage_usage(client_environment);
    }
    return usage;
}

void WebContentPage::did_post_broadcast_channel_message(Web::HTML::PostedBroadcastChannelMessage message)
{
    if (auto settings = hosted_environment(message.environment_id); settings.has_value())
        WorkerAgentManager::the().post_broadcast_channel_message(move(message), *settings, client(), client().is_private());
}

void WebContentPage::did_schedule_service_worker_job(Web::ServiceWorker::ServiceWorkerJobRequest request)
{
    auto client_document = document_with_hosted_environment(request.client.id);
    if (!client_document.has_value())
        return;
    auto const& navigable = client_document->navigable;
    request.client = serialize_settings_of(navigable, client_document->document, request.client);
    ServiceWorkerClientEnvironment client_environment {
        .connection = ServiceWorkerClientConnection { client() },
        .settings = client_document->document.relevant_global_object().relevant_settings_object(),
        .has_cross_site_ancestor = request.client.has_cross_site_ancestor,
    };
    client_environment.navigable_id = navigable.id();
    client_environment.top_level_traversable_id = navigable.top_level_traversable().id();
    client().session().service_worker_registry->schedule_job(client_environment, move(request));
}

void WebContentPage::did_request_service_worker_registration(Web::HTML::EnvironmentId environment_id, u64 request_id, URL::URL client_url)
{
    auto settings = hosted_environment(environment_id);
    if (!settings.has_value()) {
        client().async_service_worker_registration_lookup_finished(request_id, {});
        return;
    }
    ServiceWorkerClientEnvironment client_environment {
        .connection = ServiceWorkerClientConnection { client() },
        .settings = *settings,
        .has_cross_site_ancestor = hosted_environment_has_cross_site_ancestor(environment_id).value_or(true),
    };
    client().session().service_worker_registry->get_registration(client_environment, request_id, move(client_url));
}

void WebContentPage::did_request_service_worker_registrations(Web::HTML::EnvironmentId environment_id, u64 request_id)
{
    auto settings = hosted_environment(environment_id);
    if (!settings.has_value()) {
        client().async_service_worker_registration_lookup_finished(request_id, {});
        return;
    }
    ServiceWorkerClientEnvironment client_environment {
        .connection = ServiceWorkerClientConnection { client() },
        .settings = *settings,
        .has_cross_site_ancestor = hosted_environment_has_cross_site_ancestor(environment_id).value_or(true),
    };
    client().session().service_worker_registry->get_registrations(client_environment, request_id);
}

void WebContentPage::did_request_service_worker_ready(Web::HTML::EnvironmentId environment_id, u64 request_id, URL::URL creation_url)
{
    auto settings = hosted_environment(environment_id);
    if (!settings.has_value())
        return;
    ServiceWorkerClientEnvironment client_environment {
        .connection = ServiceWorkerClientConnection { client() },
        .settings = *settings,
        .has_cross_site_ancestor = hosted_environment_has_cross_site_ancestor(environment_id).value_or(true),
    };
    client().session().service_worker_registry->get_ready_registration(client_environment, request_id, move(creation_url));
}

void WebContentPage::did_post_message_to_service_worker(Web::ServiceWorker::ServiceWorkerClientSnapshot source, u64 service_worker_id, Web::HTML::SerializedTransferRecord message)
{
    auto settings = hosted_environment(source.id);
    if (!settings.has_value())
        return;
    if (source.type != Web::Bindings::ClientType::Window) {
        client().did_misbehave("did_post_message_to_service_worker"sv, "a page sent a message from a client that is not a window"sv);
        return;
    }
    ServiceWorkerClientEnvironment client_environment {
        .connection = ServiceWorkerClientConnection { client() },
        .settings = *settings,
        .has_cross_site_ancestor = hosted_environment_has_cross_site_ancestor(source.id).value_or(true),
    };
    client().session().service_worker_registry->post_message_to_service_worker(client_environment, move(source), service_worker_id, move(message));
}

void WebContentPage::did_request_cache_storage_operation(Web::HTML::EnvironmentId environment_id, u64 request_id, Web::ServiceWorker::CacheStorageRequest request)
{
    auto settings = hosted_environment(environment_id);
    if (!settings.has_value()) {
        // The environment's process waits for a result, as when a document in a frame that was removed asks.
        client().async_cache_storage_operation_finished(request_id, Web::ServiceWorker::CacheStorageError::InvalidStateError);
        return;
    }
    ServiceWorkerClientEnvironment client_environment {
        .connection = ServiceWorkerClientConnection { client() },
        .settings = *settings,
        .has_cross_site_ancestor = hosted_environment_has_cross_site_ancestor(environment_id).value_or(true),
    };
    client().session().service_worker_registry->cache_storage_operation(client_environment, request_id, request);
}

void WebContentPage::did_release_cache_objects(Web::HTML::EnvironmentId environment_id, Vector<u64> cache_ids)
{
    if (hosted_environment(environment_id).has_value())
        client().session().service_worker_registry->cache_objects_were_released(environment_id, cache_ids);
}

void WebContentPage::did_request_navigation_preload(Web::HTML::EnvironmentId environment_id, u64 request_id, u64 registration_id, Web::ServiceWorker::ServiceWorkerNavigationPreloadOperation operation, ByteString header_value)
{
    auto settings = hosted_environment(environment_id);
    if (!settings.has_value()) {
        client().async_navigation_preload_settled(request_id, {});
        return;
    }
    ServiceWorkerClientEnvironment client_environment {
        .connection = ServiceWorkerClientConnection { client() },
        .settings = *settings,
        .has_cross_site_ancestor = hosted_environment_has_cross_site_ancestor(environment_id).value_or(true),
    };
    client().session().service_worker_registry->navigation_preload(client_environment, request_id, registration_id, operation, move(header_value));
}

void WebContentPage::did_request_service_worker_fetch_channel(u64 request_id, Web::HTML::EnvironmentId client_id, u64 service_worker_id)
{
    client().session().service_worker_registry->connect_fetch_channel(ServiceWorkerClientConnection { client() }, request_id, client_id, service_worker_id);
}

void WebContentPage::did_fetch_subresource_with_service_worker(Web::HTML::EnvironmentId client_id, u64 service_worker_id)
{
    client().session().service_worker_registry->client_did_fetch_subresource(ServiceWorkerClientConnection { client() }, client_id, service_worker_id);
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#make-active
// 4. Set window's relevant settings object's execution ready flag.
void WebContentPage::did_set_execution_ready_flag(Web::HTML::EnvironmentId environment_id)
{
    auto hosted = document_with_hosted_environment(environment_id);
    if (!hosted.has_value())
        return;
    hosted->document.relevant_global_object().relevant_settings_object().set_execution_ready_flag(true);
    ServiceWorkerRegistry::environment_became_execution_ready(environment_id);
}

void WebContentPage::did_dispatch_dom_content_loaded_for_service_worker_jobs(Web::HTML::EnvironmentId environment_id)
{
    if (!hosted_environment(environment_id).has_value())
        return;
    client().session().service_worker_registry->client_did_dispatch_dom_content_loaded(environment_id);
}

void WebContentPage::did_finish_test(String text)
{
    if (displays_tab() && view().on_test_finish)
        view().on_test_finish(text);
}

void WebContentPage::did_set_test_timeout(double milliseconds)
{
    if (displays_tab() && view().on_set_test_timeout)
        view().on_set_test_timeout(milliseconds);
}

void WebContentPage::did_receive_reference_test_metadata(JsonValue metadata)
{
    if (displays_tab() && view().on_reference_test_metadata)
        view().on_reference_test_metadata(metadata);
}

void WebContentPage::did_request_service_worker_termination_for_testing(u64 service_worker_id, bool kill_process)
{
    VERIFY(Application::web_content_options().is_test_mode == IsTestMode::Yes);
    client().session().service_worker_registry->terminate_service_worker_for_testing(service_worker_id, kill_process);
}

void WebContentPage::did_request_reload_of_stored_service_worker_registrations_for_testing()
{
    VERIFY(Application::web_content_options().is_test_mode == IsTestMode::Yes);
    client().session().service_worker_registry->reload_stored_registrations_for_testing(view().url().origin());
}

void WebContentPage::did_simulate_worker_request_server_connection_loss()
{
    VERIFY(Application::web_content_options().is_test_mode == IsTestMode::Yes);
    if (auto result = WorkerAgentManager::the().simulate_request_server_connection_loss_for_testing(client(), m_id); result.is_error()) {
        warnln("Unable to reconnect workers to RequestServer: {}", result.error());
        VERIFY_NOT_REACHED();
    }
}

Messages::WebContentTestClient::DidRequestUiProcessSessionHistoryForTestingResponse WebContentPage::did_request_ui_process_session_history_for_testing()
{
    if (displays_tab())
        return { view().ui_process_session_history_for_testing({}) };
    return { "{}"_string };
}

Messages::WebContentTestClient::DidRequestSiteIsolationProcessTreeForTestingResponse WebContentPage::did_request_site_isolation_process_tree_for_testing()
{
    return { dump_process_tree() };
}

Messages::WebContentTestClient::DidRequestNowPlayingStateForTestingResponse WebContentPage::did_request_now_playing_state_for_testing()
{
    if (!m_traversable)
        return Optional<Web::MediaSession::MediaSessionState> {};
    auto view = m_traversable->view();
    if (!view.has_value())
        return Optional<Web::MediaSession::MediaSessionState> {};
    return Application::the().media_session_coordinator().state_for_view(view->view_id());
}

void WebContentPage::trigger_now_playing_action_for_testing(Web::Bindings::MediaSessionAction action, Optional<double> seek_offset, Optional<double> seek_time, Optional<bool> fast_seek)
{
    if (!m_traversable)
        return;
    if (auto view = m_traversable->view(); view.has_value())
        Application::the().media_session_coordinator().handle_action_for_view(view->view_id(), action, seek_offset, seek_time, fast_seek);
}

Messages::WebContentTestClient::DidRequestTabIsPlayingAudioForTestingResponse WebContentPage::did_request_tab_is_playing_audio_for_testing()
{
    auto view = traversable().view();
    return view.has_value() && view->tab_indicator_visible(TabIndicator::PlayingAudio);
}

Messages::WebContentTestClient::DidRequestTabIsHeardPlayingAudioForTestingResponse WebContentPage::did_request_tab_is_heard_playing_audio_for_testing()
{
    auto view = traversable().view();
    return view.has_value() && view->is_playing_audio();
}

Messages::WebContentTestClient::DidRequestTabIsUsingMicrophoneForTestingResponse WebContentPage::did_request_tab_is_using_microphone_for_testing()
{
    auto view = traversable().view();
    return view.has_value() && view->tab_indicator_visible(TabIndicator::UsingMicrophone);
}

Messages::WebContentTestClient::DidRequestTabIsCapturingAudioForTestingResponse WebContentPage::did_request_tab_is_capturing_audio_for_testing()
{
    auto view = traversable().view();
    return view.has_value() && view->is_capturing(CaptureDevice::Microphone);
}

Messages::WebContentTestClient::DidRequestTabIsCapturingVideoForTestingResponse WebContentPage::did_request_tab_is_capturing_video_for_testing()
{
    auto view = traversable().view();
    return view.has_value() && view->is_capturing(CaptureDevice::Camera);
}

void WebContentPage::report_audio_capture_for_testing(Web::PageId labelled_page_id, bool capturing)
{
    client().report_audio_capture_for_testing(labelled_page_id, capturing);
}

void WebContentPage::retire_picture_in_picture_window_for_testing()
{
    PictureInPictureManager::the().close_window(*this);
}

Messages::WebContentTestClient::DidRequestTabAudibilityTransitionsForTestingResponse WebContentPage::did_request_tab_audibility_transitions_for_testing()
{
    auto view = traversable().view();
    return view.has_value() ? view->playing_audio_indicator_transitions() : Vector<bool> {};
}

void WebContentPage::did_request_close_tab_for_testing()
{
    if (displays_tab())
        view().close_tab_for_testing();
}

void WebContentPage::did_request_crash_of_remote_frame_processes_for_testing()
{
    traversable().for_each_in_subtree([](CanonicalNavigable& child_frame) {
        if (child_frame.has_remote_host())
            child_frame.remote_host().async_debug_request("crash-current-page"sv, ""sv);
        return IterationDecision::Continue;
    });
}

// The tab's Stop and Reload buttons.
void WebContentPage::did_request_stop_loading_for_testing()
{
    if (displays_tab())
        view().stop_loading();
}

void WebContentPage::did_request_reload_for_testing(bool bypass_cache)
{
    if (displays_tab())
        view().reload(bypass_cache ? BypassCache::Yes : BypassCache::No);
}

// The tab's Back and Forward buttons, which traverse the history with no source document.
void WebContentPage::did_request_traverse_history_by_delta_for_testing(i32 delta)
{
    if (displays_tab())
        view().traverse_the_history_by_delta(delta);
}

void WebContentPage::reset_state_for_testing()
{
    auto* client = routed_connection();
    if (!client || !client->test_connection())
        return;
    client->transport().flush();
    client->test_connection()->async_reset_state_for_testing(m_id);
}

void WebContentPage::did_reset_state_for_testing(Web::HTML::SessionHistoryEntryDescriptor active_entry)
{
    if (displays_tab())
        view().did_reset_state_for_testing({}, move(active_entry));
}

void WebContentPage::reset_gamepad_access_for_testing()
{
    GamepadManager::the().reset_access_for_testing(*this);
}

Messages::WebContentTestClient::DidRequestCaptureSessionHistorySnapshotForTestingResponse WebContentPage::did_request_capture_session_history_snapshot_for_testing()
{
    if (displays_tab())
        return { view().capture_session_history_snapshot_for_testing({}) };
    return { false };
}

Messages::WebContentTestClient::DidRequestRestoreSessionHistorySnapshotForTestingResponse WebContentPage::did_request_restore_session_history_snapshot_for_testing()
{
    if (displays_tab())
        return { view().restore_captured_session_history_snapshot_for_testing({}) };
    return { false };
}

Messages::WebContentTestClient::DidRequestRecordReportedSessionHistoryForTestingResponse WebContentPage::did_request_record_reported_session_history_for_testing()
{
    if (!displays_tab())
        return { false };
    view().record_reported_session_history_for_testing({});
    return { true };
}

// A document populated for a navigable is one the browser process created for it, and has not made active yet.
Messages::WebContentTestClient::DidRequestHasPopulatedDocumentForTestingResponse WebContentPage::did_request_has_populated_document_for_testing(Web::HTML::CrossProcessId navigable_id) const
{
    auto navigable = traversable().top_level_traversable().find(navigable_id);
    if (!navigable.has_value())
        return false;
    bool has_populated_document = false;
    navigable->for_each_populated_document_state([&](auto const&) {
        has_populated_document = true;
    });
    return has_populated_document;
}

Messages::WebContentTestClient::DidRequestReportedSessionHistoryForTestingResponse WebContentPage::did_request_reported_session_history_for_testing()
{
    if (displays_tab())
        return { view().reported_session_history_for_testing({}) };
    return { "{}"_string };
}

Messages::WebContentClient::DidRequestFileSystemOperationResponse WebContentPage::did_request_file_system_operation(Web::HTML::EnvironmentId environment_id, Web::FileSystem::Request request)
{
    // NB: The storage key is the one of the environment as this process knows it, not one that the page names.
    auto canonical_key = canonical_storage_key(environment_id);
    auto* store = client().session().file_system_store.ptr();
    if (!canonical_key.has_value() || !store)
        return Web::FileSystem::Response::failure(Web::FileSystem::Error::Failed);
    return store->handle_request(*canonical_key, bit_cast<FlatPtr>(&client()), environment_id, request);
}

Messages::WebContentClient::DidAddBlobUrlEntryResponse WebContentPage::did_add_blob_url_entry(Web::HTML::EnvironmentId environment_id, Web::FileAPI::SerializedBlobURLEntry entry)
{
    auto hosted = document_with_hosted_environment(environment_id);
    if (!hosted.has_value())
        return { {}, 0 };

    auto const& document = hosted->document;
    auto added_by_local_file_content = client().may_read_local_files() ? AddedByLocalFileContent::Yes : AddedByLocalFileContent::No;
    auto added_entry = client().session().blob_url_store->add_an_entry(move(entry), document.origin(), WeakPtr<WebContentClient> { client() }, added_by_local_file_content, document.content_script_precursor());
    return { move(added_entry.url), added_entry.token };
}

// https://w3c.github.io/FileAPI/#dfn-revokeObjectURL
void WebContentPage::did_remove_blob_url_entries(Web::HTML::EnvironmentId environment_id, Vector<Utf16String> urls)
{
    auto environment = hosted_environment(environment_id);
    if (!environment.has_value())
        return;
    client().session().blob_url_store->remove_entries(urls, environment->origin(), WeakPtr<WebContentClient> { client() });
}

Optional<bool> WebContentPage::hosted_environment_is_cross_origin_isolated(Web::HTML::EnvironmentId const& environment_id) const
{
    auto hosted = document_with_hosted_environment(environment_id);
    if (!hosted.has_value())
        return {};
    return hosted->document.relevant_global_object().agent().agent_cluster_cross_origin_isolation_mode() != Web::HTML::CrossOriginIsolationMode::None;
}

Optional<bool> WebContentPage::hosted_environment_has_cross_site_ancestor(Web::HTML::EnvironmentId const& environment_id) const
{
    auto hosted = document_with_hosted_environment(environment_id);
    if (!hosted.has_value())
        return {};
    return has_cross_site_ancestor(hosted->navigable, hosted->document);
}

// The settings of a hosted document's environment that a worker or a service worker job takes. Of the snapshot that the
// page's process sent, they keep only what the Hub keeps no record of.
Web::HTML::SerializedEnvironmentSettingsObject WebContentPage::serialize_settings_of(CanonicalNavigable const& navigable, CanonicalDocument const& document, Web::HTML::SerializedEnvironmentSettingsObject const& snapshot)
{
    auto const& settings = document.relevant_global_object().relevant_settings_object();
    auto isolation_mode = document.relevant_global_object().agent().agent_cluster_cross_origin_isolation_mode();
    auto const* claimed_window = snapshot.global.get_pointer<Web::HTML::SerializedWindow>();

    // NB: The history API changes a document's URL before the Hub learns of it, but only to one that is same origin with
    //     the document.
    auto url = &document == &navigable.active_document() ? navigable.active_document_url() : document.creation_url();
    if (claimed_window && claimed_window->associated_document.url.origin().is_same_origin(document.origin()))
        url = claimed_window->associated_document.url;

    auto policy_container = snapshot.policy_container;
    policy_container.embedder_policy = document.embedder_policy();
    auto document_policy_container = claimed_window ? claimed_window->associated_document.relevant_settings_object_policy_container : snapshot.policy_container;
    document_policy_container.embedder_policy = document.embedder_policy();

    Web::HTML::SerializedWindow window {
        .associated_document = {
            .url = move(url),
            .site_for_cookies = navigable.site_for_cookies(document),
            .relevant_settings_object_is_secure_context = settings.is_secure_context(),
            .relevant_settings_object_policy_container = move(document_policy_container),
        },
        .navigable_is_top_level = !navigable.parent(),
    };

    // NB: A window may use the APIs of a cross-origin isolated agent cluster only if it is in one.
    auto cross_origin_isolated_capability = isolation_mode == Web::HTML::CrossOriginIsolationMode::None ? Web::HTML::CanUseCrossOriginIsolatedAPIs::No : snapshot.cross_origin_isolated_capability;

    return {
        .id = settings.id(),
        .environment = {
            .creation_url = document.creation_url(),
            .top_level_creation_url = settings.top_level_creation_url(),
            .top_level_origin = settings.top_level_origin(),
        },
        .api_base_url = snapshot.api_base_url,
        .origin = document.origin(),
        .has_cross_site_ancestor = has_cross_site_ancestor(navigable, document),
        .is_part_of_the_browser = document.is_the_browsers_own() || Web::HTML::is_url_of_an_about_page_of_the_browser(document.creation_url()),
        .policy_container = move(policy_container),
        .cross_origin_isolated_capability = cross_origin_isolated_capability,
        .prohibits_mixed_security_contexts = does_settings_prohibit_mixed_security_contexts(navigable, document),
        .agent_cluster_id = snapshot.agent_cluster_id,
        .agent_cluster_cross_origin_isolation_mode = isolation_mode,
        .time_origin = snapshot.time_origin,
        .global = move(window),
    };
}

// Script reaches cookies through an environment the page hosts, and only those of that environment's origin. This is
// the environment's cookie partition context, or nothing if the page hosts no such environment, or if the environment's
// top-level document has an opaque origin and so is a third-party context of no site, which has no cookies.
static Optional<HTTP::Cookie::PartitionContext> cookie_partition_context_for(WebContentPage const& page, Optional<Web::HTML::EnvironmentId> const& environment_id, URL::URL const& url)
{
    if (!environment_id.has_value())
        return {};

    auto environment = page.hosted_environment(*environment_id);
    if (!environment.has_value() || !environment->may_use_cookies_of(url))
        return {};

    auto top_level_site = network_isolation_top_level_site(*environment);
    if (!top_level_site.has_value())
        return {};

    return HTTP::Cookie::PartitionContext {
        .top_level_site = top_level_site.release_value(),
        .has_cross_site_ancestor = page.hosted_environment_has_cross_site_ancestor(*environment_id).value_or(true),
    };
}

void WebContentPage::did_set_cookie(Optional<Web::HTML::EnvironmentId> environment_id, URL::URL url, HTTP::Cookie::ParsedCookie cookie, HTTP::Cookie::Source source)
{
    // NB: Only WebDriver sets cookies like HTTP does, for the top-level documents it drives.
    if (source == HTTP::Cookie::Source::Http) {
        if (auto access = client().http_cookie_access_for(url); access != WebContentClient::HTTPCookieAccess::Allowed) {
            if (access == WebContentClient::HTTPCookieAccess::Refused)
                client().did_misbehave("did_set_cookie"sv, "HTTP cookie source"sv);
            return;
        }
        client().session().cookie_jar->set_cookie(url, cookie, source, {}, HTTP::Cookie::SameSiteContext::same_site());
        return;
    }

    auto partition_context = cookie_partition_context_for(*this, environment_id, url);
    if (!partition_context.has_value())
        return;

    client().session().cookie_jar->set_cookie(url, cookie, source, partition_context, HTTP::Cookie::non_http_same_site_context(*partition_context));
}

Messages::WebContentClient::DidRequestAllCookiesCookiestoreResponse WebContentPage::did_request_all_cookies_cookiestore(Web::HTML::EnvironmentId const& environment_id, URL::URL url)
{
    auto partition_context = cookie_partition_context_for(*this, environment_id, url);
    if (!partition_context.has_value())
        return Vector<HTTP::Cookie::Cookie> {};

    return client().session().cookie_jar->get_all_cookies_cookiestore(url, partition_context, HTTP::Cookie::non_http_same_site_context(*partition_context));
}

Messages::WebContentClient::DidRequestCookieResponse WebContentPage::did_request_cookie(Optional<Web::HTML::EnvironmentId> const& environment_id, URL::URL url, HTTP::Cookie::Source source)
{
    // NB: Only WebDriver reads cookies like HTTP does, for the top-level documents it drives.
    Optional<HTTP::Cookie::PartitionContext> partition_context;
    auto same_site_context = HTTP::Cookie::SameSiteContext::same_site();
    if (source != HTTP::Cookie::Source::Http) {
        partition_context = cookie_partition_context_for(*this, environment_id, url);
        if (!partition_context.has_value())
            return HTTP::Cookie::VersionedCookie {};
        same_site_context = HTTP::Cookie::non_http_same_site_context(*partition_context);
    }

    HTTP::Cookie::VersionedCookie cookie;
    cookie.cookie = client().session().cookie_jar->get_cookie(url, source, partition_context, same_site_context);
    if (source != HTTP::Cookie::Source::Http)
        cookie.cookie_version = view().document_cookie_version(url);
    return cookie;
}

}
