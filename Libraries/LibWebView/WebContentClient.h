/*
 * Copyright (c) 2020-2021, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/NonnullRawPtr.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/SourceLocation.h>
#include <AK/String.h>
#include <AK/StringView.h>
#include <AK/Time.h>
#include <AK/WeakPtr.h>
#include <LibAudio/Audibility.h>
#include <LibAudio/PlaybackGroupId.h>
#include <LibCamera/DeviceInfo.h>
#include <LibCompositing/Types.h>
#include <LibCore/Forward.h>
#include <LibGfx/Point.h>
#include <LibGfx/SharedImage.h>
#include <LibHTTP/Header.h>
#include <LibIPC/ChannelEnd.h>
#include <LibIPC/ConnectionToServer.h>
#include <LibIPC/File.h>
#include <LibIPC/Transport.h>
#include <LibMediaClient/MediaServerControllerClient.h>
#include <LibRequests/CacheState.h>
#include <LibRequests/NetworkError.h>
#include <LibRequests/RequestTimingInfo.h>
#include <LibScreenCapture/ScreenCaptureTypes.h>
#include <LibURL/Origin.h>
#include <LibURL/URL.h>
#include <LibWebCommon/Bindings/Navigation.h>
#include <LibWebCommon/CSS/StyleSheetIdentifier.h>
#include <LibWebCommon/Forward.h>
#include <LibWebCommon/Gamepad/GamepadSnapshot.h>
#include <LibWebCommon/HTML/ActivateTab.h>
#include <LibWebCommon/HTML/ApplyHistoryStep.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/HTML/FileFilter.h>
#include <LibWebCommon/HTML/HistoryHandlingBehavior.h>
#include <LibWebCommon/HTML/HistoryOperation.h>
#include <LibWebCommon/HTML/MuteState.h>
#include <LibWebCommon/HTML/RendererSeed.h>
#include <LibWebCommon/HTML/ReplicatedNavigableState.h>
#include <LibWebCommon/HTML/SameDocumentNavigationEntry.h>
#include <LibWebCommon/HTML/Scripting/EnvironmentId.h>
#include <LibWebCommon/HTML/Scripting/ScriptRegistryTypes.h>
#include <LibWebCommon/HTML/SelectItem.h>
#include <LibWebCommon/HTML/SessionHistoryEntryDescriptor.h>
#include <LibWebCommon/HTML/UserNavigationInvolvement.h>
#include <LibWebCommon/HTML/VisibilityState.h>
#include <LibWebCommon/HTML/WebViewHints.h>
#include <LibWebCommon/HTML/WorkerAgentTypes.h>
#include <LibWebCommon/Loader/LoaderConfigSnapshot.h>
#include <LibWebCommon/Page/EventResult.h>
#include <LibWebCommon/Page/PageId.h>
#include <LibWebCommon/Page/ScreenWakeLockState.h>
#include <LibWebCommon/Page/ViewportIsFullscreen.h>
#include <LibWebCommon/StorageAPI/StorageEndpoint.h>
#include <LibWebCommon/WebView/Debugger.h>
#include <LibWebView/AudioServerActivity.h>
#include <LibWebView/BlobURLStore.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CaptureAuthorizer.h>
#include <LibWebView/ChildIdentity.h>
#include <LibWebView/Forward.h>
#include <LibWebView/IndexedDBRegistry.h>
#include <LibWebView/IsolationKey.h>
#include <LibWebView/RequestServerSiteBindings.h>
#include <LibWebView/StorageAreaRegistry.h>
#include <LibWebView/WebContentPage.h>
#include <LibWebView/WebDriverBiDiNetworkEvents.h>
#include <WebContent/WebContentClientEndpoint.h>
#include <WebContent/WebContentServerEndpoint.h>

class AudioServerEndpoint;
class CameraServerEndpoint;
class ImageDecoderServerEndpoint;
class MediaServerEndpoint;
class ScreenCaptureServerEndpoint;
class WebRTCClientServerEndpoint;
class WebWorkerClientEndpoint;

namespace WebView {

class ViewImplementation;

class WEBVIEW_API WebContentClient final
    : public IPC::ConnectionToServer<WebContentClientEndpoint, WebContentServerEndpoint, WebContentClientPageRoutingStub>
    , public WebContentClientEndpoint
    , public StorageAreaListener
    , public IndexedDBClientOwner {
    C_OBJECT_ABSTRACT(WebContentClient);

    friend class WebContentTestClient;
    friend class ResponsivenessWatch;

public:
    template<CallableAs<IterationDecision, WebContentClient&> Callback>
    static void for_each_client(Callback callback);

    static size_t client_count() { return clients().size(); }
    static Optional<WebContentClient&> client_for_compositor_context_id(Web::CompositorContextId);

    virtual Messages::WebContentClient::DidRequestFileSystemOperationResponse did_request_file_system_operation(Web::PageId page_id, Web::HTML::EnvironmentId environment_id, Web::FileSystem::Request request) override;
    virtual Messages::WebContentClient::DidAddBlobUrlEntryResponse did_add_blob_url_entry(Web::PageId page_id, Web::HTML::EnvironmentId environment_id, Web::FileAPI::SerializedBlobURLEntry entry) override;
    virtual void did_remove_blob_url_entries(Web::PageId page_id, Web::HTML::EnvironmentId environment_id, Vector<Utf16String> urls) override;
    virtual void close_worker_agent(Web::PageId page_id, Web::HTML::WorkerAgentId agent_id, Web::HTML::WorkerAgentOwnerToken owner_token) override;
    virtual void did_retain_blob_url_token(Web::HTML::CrossProcessId navigable_id, URL::BlobURLEntry::Token token) override;
    virtual Messages::WebContentClient::DidRequestBlobUrlEntryResponse did_request_blob_url_entry(Utf16String url, Optional<URL::BlobURLEntry::Token> token) override;
    virtual Messages::WebContentClient::DidRequestBlobUrlEntryOriginResponse did_request_blob_url_entry_origin(Utf16String url) override;

    WebContentClient(NonnullOwnPtr<IPC::Transport>, BrowsingSession&, Web::PageId initial_page_id, Web::HTML::CrossProcessId root_navigable_id);
    ~WebContentClient();

    IsPrivate is_private() const { return m_is_private; }
    BrowsingSession& session() const { return *m_session; }

    RequestServerSiteBindings& request_server_site_bindings() { return m_request_server_site_bindings; }
    RequestServerSiteBindings const& request_server_site_bindings() const { return m_request_server_site_bindings; }
    void remove_blob_url_entries();
    bool hosts_the_top_level_document_created_at(Utf16String const& url);

    ErrorOr<void> connect_test_endpoint();
    // Null outside test mode: the test endpoint is only connected when the UI process runs tests.
    WebContentTestClient* test_connection() { return m_test_connection; }

    void set_initial_top_level_history_entry(Badge<Application>, Web::HTML::SessionHistoryEntryDescriptor entry, Web::HTML::CrossProcessId document_id, Web::HTML::EnvironmentId environment_id)
    {
        m_initial_top_level_history_entry = move(entry);
        m_initial_top_level_document_id = document_id;
        m_initial_top_level_environment_id = move(environment_id);
    }
    void set_initialization_state(Badge<Application>, u64 cross_process_id_namespace, Web::HTML::RendererSeed const&);
    Optional<u64> cross_process_id_namespace() const { return m_cross_process_id_namespace; }
    Optional<Web::HTML::RendererSeed> const& renderer_seed() const { return m_renderer_seed; }
    bool may_have_allocated(Web::HTML::CrossProcessId) const;
    // NB: Admission is all-or-nothing.
    [[nodiscard]] ErrorOr<void> admit_introduced_ids(ReadonlySpan<Web::HTML::CrossProcessId>);

    WebContentPage& open_initial_page_for_new_top_level_traversable();
    WebContentPage& open_page_for_fresh_top_level_traversable();
    WebContentPage& open_page_for_new_top_level_traversable(Web::PageId, CanonicalTraversable&);
    void discard_page_of_undisplayed_top_level_traversable(Web::PageId);
    void close_page_of_closed_tab(Web::PageId page_id);

    void set_compositor_connection_id(Badge<Application>, i32);
    u64 last_keyboard_dispatch_id() const { return m_next_keyboard_dispatch_id - 1; }
    u64 allocate_keyboard_dispatch_id(Badge<ViewImplementation>) { return m_next_keyboard_dispatch_id++; }
    Optional<i32> compositor_connection_id(Badge<Application>) const { return m_compositor_connection_id; }

    virtual void did_misbehave(StringView message_name, StringView reason) override;
    // The process is about to be ended for using more memory than the limit.
    void did_exceed_memory_limit() { m_exceeded_memory_limit = true; }
    // A tab that a page of this process belongs to was shown or hidden.
    void did_change_visibility_of_a_tab();
    // Something the user may notice, or that other processes may wait for, started or stopped in this process.
    void did_change_activity();
    enum class HTTPCookieAccess : u8 {
        Allowed,
        // A WebDriver cookie command runs, but for another document, which the renderer may not have heard of yet.
        RefusedForURL,
        Refused,
    };
    HTTPCookieAccess http_cookie_access_for(URL::URL const&) const;
    static bool renderers_may_synthesize_input_for_testing();
    bool may_read_local_files() const;

    // The site compatibility data a test gave the process, which the navigations the UI process fetches for its pages
    // read too.
    RefPtr<Web::SharedSiteCompatibilityData const> const& site_compatibility_data_for_testing() const { return m_site_compatibility_data_for_testing; }
    void set_site_compatibility_data_for_testing(NonnullRefPtr<Web::SharedSiteCompatibilityData const> data) { m_site_compatibility_data_for_testing = move(data); }
    // Documents with no site, such as those of an opaque origin, come with whatever made them, so they do not count.
    void did_host_document_of_site(Utf16String site);

    // Connects a client to the ImageDecoder of this process, for its main thread or for a worker on a thread of it.
    void connect_new_image_decoder_client(IPC::ChannelEnd<ImageDecoderServerEndpoint> client, Optional<u64>& client_generation);

    Optional<IsolationKey> const& isolation_key() const { return m_isolation_key; }
    [[nodiscard]] bool ensure_isolation_key(IsolationKey const& key)
    {
        if (m_isolation_key.has_value())
            return m_isolation_key == key;
        m_isolation_key = key;
        return true;
    }

    // A process that has hosted local file content may read local files. Site isolation gives such content processes
    // of its own, which host nothing else.
    bool has_hosted_local_file_content() const { return m_has_hosted_local_file_content; }
    void set_has_hosted_local_file_content() { m_has_hosted_local_file_content = true; }
    // The WebUI whose documents the process has hosted, whose channel the process may have. Site isolation gives such
    // documents processes of their own, which host nothing else.
    Optional<String> const& hosted_web_ui() const { return m_hosted_web_ui; }
    void set_hosted_web_ui(String host) { m_hosted_web_ui = move(host); }
    // The UUID of the WebExtension whose pages the process has hosted. The process may load every file of that
    // extension. Site isolation gives such pages processes of their own, which host nothing else.
    Optional<String> const& hosted_extension_uuid() const { return m_hosted_extension_uuid; }
    void set_hosted_extension_uuid(String uuid);
    // The extension whose pages the process has hosted, while it is loaded. The process acts for the extension as it
    // was when the process got its first page, so it acts for none once the extension unloads, even if it loads again.
    RefPtr<Extension> hosted_extension() const;
    // The extension whose pages' sandboxed documents the process has hosted, while it is loaded. Site isolation gives
    // such documents a process of their own, which may load every file of the extension as it was then.
    RefPtr<Extension> extension_of_hosted_sandboxed_documents() const;
    void set_extension_of_hosted_sandboxed_documents(Extension&);
    // Whether the process has hosted such documents, of an extension that may have unloaded since.
    bool has_hosted_sandboxed_documents_of_an_extension() const { return m_extension_of_hosted_sandboxed_documents; }
    // The process of the browsing session that hosts the pages of the extension with the UUID, if there is one.
    static RefPtr<WebContentClient> process_hosting_extension(StringView extension_uuid, IsPrivate);
    // A process can take in a tab of an origin only if all it has ever hosted, and so may still hold, is tabs of that
    // origin with their same-site and data: URL iframes. An origin-keyed tab keeps apart from the other origins of
    // its site, so it only joins origin-keyed tabs of its origin, in a process that has not hosted iframes of those
    // other origins. The user may let the tabs of all origins of a site share processes, which then go by site.
    void note_hosted_document(CanonicalDocument const&);
    bool has_hosted_only_tabs_like(CanonicalDocument const&) const;
    // Whether it has hosted a document already, other than tabs like this one and about:blank documents.
    bool has_hosted_documents_unlike(CanonicalDocument const&) const;
    void register_embedded_page(Web::PageId page_id, CanonicalTraversable&);
    void unregister_embedded_page(Web::PageId page_id);
    Optional<Web::PageId> page_id_for_traversable(CanonicalTraversable const&) const;
    bool holds_part_of_a_tab_in_the_group_of(CanonicalTraversable const&);
    void release_unneeded_representing_pages();
    bool hosts_an_environment_with_storage_key(Web::StorageAPI::StorageKey const&);

    // Whether the process may have the blob URL entries of `origin`, which decides every use of an entry it names.
    bool may_have_blob_url_entries_of(URL::Origin const&);
    void rebind_named_blob_url_entry(URL::URL&);
    Optional<CanonicalEnvironmentSettingsObject const&> hosted_environment(Web::HTML::EnvironmentId const& environment_id);

    WebContentPage* page(Web::PageId page_id) const;
    template<CallableAs<IterationDecision, WebContentPage&> Callback>
    void for_each_page(Callback);

    Optional<CanonicalNavigable&> hosted_navigable(Web::HTML::CrossProcessId navigable_id);
    // True for every page ID the UI process has handed to this connection, closed pages included, since a
    // message the connection sent while it had the page can arrive after the page is gone.
    virtual bool may_act_for_page(Web::PageId page_id) const override;
    // True for every storage area ID the UI process has handed to this connection, torn-down areas included, for
    // the same reason.
    virtual bool may_act_for_storage_area(Web::StorageAPI::StorageAreaId) const override;

    // The tabs with an open page in this process, each listed once.
    Vector<u64> performance_owners() const;
    Optional<u64> exclusive_performance_owner() const;

    void process_did_exit(Badge<Application>);
    void wait_for_exit(Function<void(bool exited)>);
    void did_save_crash_report(ByteString const& report_name);
    ErrorOr<void> reconnect_to_compositor_process(Badge<Application>);
    ErrorOr<void> recreate_compositor_contexts(Badge<Application>);
    // The user let the page at the URL capture audio. The process's AudioServer hears of the permission before this
    // returns, so a page told afterwards finds it in place.
    // A file: page's microphone grant, which has no origin to be kept for; every other site's is the PermissionManager's.
    ErrorOr<void> grant_audio_capture_to_file(URL::URL const&);

    // The sites this process asked for the permissions of, which the UI process keeps it up to date on.
    Vector<URL::Origin> const& permission_origins() const { return m_permission_origins; }
    // Keeps the process up to date on a site's permissions from now on.
    void add_permission_origin(URL::Origin const&);
    // The permission follows the origins the process's open pages show, so it goes with a navigation away.
    void update_audio_capture_permission();
    // The same for the camera, whose permission is another: the process's CameraServer hears of it.
    ErrorOr<void> grant_camera_capture_to_file(URL::URL const&);
    void update_camera_capture_permission();
    // The cameras by name, the default one marked, if the process has looked for cameras; none otherwise.
    Vector<Camera::DeviceInfo> camera_devices() const;
    // The camera the user chose, which every process's pages get from here on when they name none. It lasts as long as
    // the browser runs.
    // FIXME: Keep it with the settings, and offer the choice there too.
    static void set_preferred_camera(ByteString device_id);
    // Both, for a change that says nothing of which.
    void update_capture_permissions();
    // The ScreenCaptureServer of this process, from the first time a page of it asks to capture a display until the
    // server or the process ends.
    ScreenCaptureServerControlClient* screen_capture_server() const { return m_screen_capture_server_client.ptr(); }
    // Launches the server if the process has none, and has it ask the user to select a source for the session.
    ErrorOr<void> start_display_capture_selection(u64 session_id, ScreenCapture::SelectionOptions);
    // Launches the server if the process has none, and hands it the source that the user chose for the session, along
    // with the file that the server needs to capture it, if it needs one.
    ErrorOr<void> use_chosen_display_capture_source(u64 session_id, ScreenCapture::ChosenSource, Optional<IPC::File> platform_file);
    // Forgets a server whose connection closed before its end was heard of, so that the next selection launches another.
    void forget_screen_capture_server_if_it_is_gone();
    // Launches the server if the process has none, for a test to script its synthetic sources.
    ScreenCaptureServerControlClient* ensure_screen_capture_server_for_testing();
    u64 audio_capture_decision_count() const { return m_audio_capture_decision_count; }
    u64 audio_capture_refusal_count() const { return m_audio_capture_refusal_count; }
    // Stands in for the AudioServer reporting a capture stream with the given label, which the renderer chooses.
    void report_audio_capture_for_testing(Web::PageId labelled_page_id, bool capturing);
    // The process's AudioServer plays the page's sound while the page is authorized. It hears of an authorization
    // before this returns, so a document the page goes on to run is heard from its start.
    void authorize_audio_playback(Web::PageId);
    void revoke_audio_playback(Web::PageId);
    // Muting the page leaves its sound out whether or not it is authorized, and authorizes nothing.
    void set_audio_playback_mute_state(Web::PageId, Web::HTML::MuteState);
    void forget_audio_playback(Web::PageId);
    void replay_compositor_view_state_after_reconnect(Badge<Application>);
    void notify_compositor_process_reconnected(Badge<Application>);
    Web::CompositorContextId compositor_context_id_for_page(WebContentPage const&);
    Web::CompositorContextId allocate_compositor_context(Web::PageId page_id, Web::PagePresentationRegistration);
    Optional<Web::PageId> page_id_for_compositor_context_id(Web::CompositorContextId) const;
    bool owns_compositor_context(Web::CompositorContextId context_id) const { return m_compositor_contexts.contains(context_id); }
    bool has_requested_close() const { return m_requested_close; }
    void close_server_if_unused();
    void render_svg_icon(Core::AnonymousBuffer const&, Gfx::IntSize, Web::CSS::PreferredColorScheme, IPC::ReplyCallback<Optional<Gfx::ShareableBitmap>>);

    pid_t pid() const { return m_child_identity.pid; }
    u64 child_id() const { return m_child_identity.child_id; }
    void set_child_identity(ChildIdentity identity) { m_child_identity = identity; }

private:
    bool forget_compositor_context(Web::CompositorContextId);
    void destroy_all_compositor_contexts();
    void cancel_navigation_transactions();

    virtual WebContentClientPageStub* page_stub(Web::PageId const& page_id) override { return page(page_id); }

    virtual void die() override;
    void did_lose_process();
    void finish_waiting_for_exit(bool exited);

    virtual Messages::WebContentClient::AllocateCompositorContextIdResponse allocate_compositor_context_id(Web::PageId page_id, Web::PagePresentationRegistration) override;
    virtual void did_destroy_compositor_context(Web::CompositorContextId) override;
    virtual Messages::WebContentClient::DidRequestAllCookiesWebdriverResponse did_request_all_cookies_webdriver(URL::URL, Optional<HTTP::Cookie::PartitionContext>) override;
    virtual Messages::WebContentClient::DidRequestAllCookiesCookiestoreResponse did_request_all_cookies_cookiestore(Web::PageId page_id, Web::HTML::EnvironmentId, URL::URL) override;
    virtual Messages::WebContentClient::DidRequestPermissionSnapshotResponse did_request_permission_snapshot(Web::PageId, Web::HTML::EnvironmentId environment_id) override;
    virtual Messages::WebContentClient::DidRequestNamedCookieResponse did_request_named_cookie(URL::URL, String) override;
    virtual Messages::WebContentClient::DidRequestNotificationsStateForTestingResponse did_request_notifications_state_for_testing(Web::PageId) override;
    virtual void did_request_open_extension_popup_for_testing(Web::PageId, String extension_id, IPC::Reply<String>) override;
    virtual Messages::WebContentClient::DidRequestExtensionFrameInfoResponse did_request_extension_frame_info(Web::PageId, Web::HTML::CrossProcessId) override;
    virtual Messages::WebContentClient::DidRequestExtensionPopupStateForTestingResponse did_request_extension_popup_state_for_testing(Web::PageId) override;
    virtual void did_request_extension_popup_state_change_for_testing(Web::PageId, String state, IPC::Reply<String>) override;
    virtual void did_request_extension_change_for_testing(Web::PageId, String action, String argument, IPC::Reply<String>) override;
    virtual Messages::WebContentClient::DidRequestIsUserVerifyingPlatformAuthenticatorAvailableResponse did_request_is_user_verifying_platform_authenticator_available(Web::PageId) override;
    virtual Messages::WebContentClient::DidRequestVirtualAuthenticatorCommandForTestingResponse did_request_virtual_authenticator_command_for_testing(Web::PageId, String command, String parameters) override;
    virtual Messages::WebContentClient::DidRequestCookieResponse did_request_cookie(Web::PageId page_id, Optional<Web::HTML::EnvironmentId>, URL::URL, HTTP::Cookie::Source) override;
    virtual void did_cancel_screenshot(Compositing::ScreenshotRequestId) override;
    virtual void did_close_browsing_context(Web::PageId page_id) override;
    virtual Messages::WebContentClient::DidRequestMediaDeviceSaltResponse did_request_media_device_salt(Web::PageId page_id, Web::HTML::EnvironmentId environment_id) override;
    virtual Messages::WebContentClient::DidRequestStorageUsageResponse did_request_storage_usage(Web::PageId page_id, Web::HTML::EnvironmentId environment_id) override;
    virtual Messages::WebContentClient::ConnectToStorageAreaResponse connect_to_storage_area(Web::PageId page_id, Web::StorageAPI::StorageEndpointType, Web::HTML::EnvironmentId environment_id) override;
    virtual void disconnect_from_storage_area(Web::StorageAPI::StorageAreaId) override;
    virtual void set_storage_item(Web::StorageAPI::StorageAreaId, Utf16String key, Utf16String value, String url) override;
    virtual void remove_storage_item(Web::StorageAPI::StorageAreaId, Utf16String key, String url) override;
    virtual void clear_storage_area(Web::StorageAPI::StorageAreaId, String url) override;
    virtual Messages::WebContentClient::ConnectToIndexedDbResponse connect_to_indexed_db(Web::PageId page_id, Web::HTML::EnvironmentId environment_id) override;
    virtual void indexed_db_request(u64 client_id, ByteBuffer request) override;
    virtual void disconnect_from_indexed_db(u64 client_id) override;
    virtual Messages::WebContentClient::IndexedDbInspectResponse indexed_db_inspect(u64 client_id, ByteBuffer inspection) override;
    virtual void indexed_db_events(u64 client_id, ByteBuffer events) override;

    // StorageAreaListener: what the registry tells this process about the areas it mirrors.
    virtual void storage_area_changed(Web::StorageAPI::StorageAreaId, Optional<Utf16String> const& key, Optional<Utf16String> const& old_value, Optional<Utf16String> const& new_value, String const& url) override;
    virtual void storage_area_write_acknowledged(Web::StorageAPI::StorageAreaId) override;
    virtual void storage_area_write_refused(Web::StorageAPI::StorageAreaId, Vector<StorageItem>) override;
    virtual void storage_area_write_failed(Web::StorageAPI::StorageAreaId) override;
    virtual void storage_area_reset(Web::StorageAPI::StorageAreaId, Vector<StorageItem>) override;
    virtual Messages::WebContentClient::DidRequestNewWebViewResponse did_request_new_web_view(Web::PageId page_id, Web::HTML::ActivateTab, Web::HTML::WebViewHints, Web::HTML::CrossProcessId current_navigable_id, Utf16String name, bool no_opener, Optional<URL::URL> current_document_base_url) override;
    virtual Messages::WebContentClient::StartWorkerAgentResponse start_worker_agent(Web::PageId page_id, Web::HTML::WorkerAgentStartRequest request) override;
    virtual void register_dedicated_worker(Web::PageId page_id, Web::HTML::WorkerAgentStartRequest request, IPC::ChannelEnd<WebWorkerClientEndpoint> end) override;
    virtual void did_update_cookie(HTTP::Cookie::Cookie) override;
    virtual Messages::WebContentClient::DidLoseRequestServerConnectionResponse did_lose_request_server_connection(Optional<Utf16String> top_level_site) override;
    virtual Messages::WebContentClient::DidRequestConnectionForHostPermissionResponse did_request_connection_for_host_permission(URL::URL url) override;
    virtual void request_media_server_connection(IPC::ChannelEnd<MediaServerEndpoint> client) override;
    virtual void request_audio_server_connection(IPC::ChannelEnd<AudioServerEndpoint> client) override;
    virtual void request_camera_server_connection(IPC::ChannelEnd<CameraServerEndpoint> client) override;
    virtual void request_screen_capture_server_connection(IPC::ChannelEnd<ScreenCaptureServerEndpoint> client) override;
    virtual void request_webrtc_client_connection(IPC::ChannelEnd<WebRTCClientServerEndpoint> client) override;
    virtual void request_image_decoder_connection(IPC::ChannelEnd<ImageDecoderServerEndpoint> client) override;
    virtual void did_release_image_decoder() override;
    virtual void request_video_presentation_channel() override;
    virtual void gamepad_play_effect(Web::Gamepad::GamepadHandle handle, Web::Gamepad::GamepadEffect effect) override;
    virtual void gamepad_stop_effects(Web::Gamepad::GamepadHandle handle) override;
    virtual void did_observe_webdriver_bidi_network_activity(Web::Fetch::Infrastructure::FetchControllerToken, Optional<u64> request, Web::Fetch::Engine::Event::FetchNetworkActivity, double end_time) override;
    virtual void did_stop_webdriver_bidi_observed_fetch(Web::Fetch::Infrastructure::FetchControllerToken, Optional<u64> request_id, Optional<Web::Fetch::Engine::Event::ObservedRequest>, bool request_is_done, String error_text, double end_time) override;
    virtual void did_forget_webdriver_bidi_observed_fetch(Web::Fetch::Infrastructure::FetchControllerToken) override;
    virtual void did_forget_webdriver_bidi_network_request(u64 request) override;

    void remember_compositor_context(Web::CompositorContextId, Optional<Web::PageId> page_id);

    RefPtr<WebContentTestClient> m_test_connection;

    IsPrivate m_is_private { IsPrivate::No };
    RefPtr<BrowsingSession> m_session;
    RequestServerSiteBindings m_request_server_site_bindings;
    bool m_requested_close { false };
    Optional<u64> m_cross_process_id_namespace;
    Optional<Web::HTML::RendererSeed> m_renderer_seed;
    // NB: The Hub can keep state of an object by its ID once the object is gone, so an ID is introduced once ever.
    u64 m_highest_introduced_local_id { 0 };
    bool m_rejected_ipc { false };
    RefPtr<Web::SharedSiteCompatibilityData const> m_site_compatibility_data_for_testing;
    bool m_exceeded_memory_limit { false };
    // The site of the documents this process hosts, if it has only hosted those of one.
    Optional<Utf16String> m_site_of_hosted_documents;
    Optional<u64> m_image_decoder_client_generation;
    bool m_has_hosted_documents_of_several_sites { false };
    Optional<IsolationKey> m_isolation_key;
    bool m_has_hosted_local_file_content { false };
    Optional<String> m_hosted_web_ui;
    Optional<String> m_hosted_extension_uuid;
    RefPtr<Extension> m_hosted_extension;
    RefPtr<Extension> m_extension_of_hosted_sandboxed_documents;
    Optional<URL::Origin> m_origin_of_hosted_tabs;
    bool m_hosted_tabs_are_origin_keyed { false };
    bool m_has_hosted_more_than_tabs_of_one_origin { false };
    // NB: Such a process takes in more tabs only while the tabs of a site share processes.
    bool m_has_hosted_tabs_of_more_than_one_origin_of_a_site { false };
    Vector<u64> m_crashed_view_ids;

    bool has_hosted_only_tabs_of_the_site_of(CanonicalDocument const&) const;
    WebContentPage& open_page(Web::PageId, CanonicalTraversable&);
    WebContentPage* find_page(Web::PageId) const;

    // Every page ID the UI process has handed to this connection. A page stays in the map once it closes,
    // because messages the connection sent while it had the page can arrive after the page is gone.
    HashMap<Web::PageId, NonnullRefPtr<WebContentPage>> m_pages;
    struct ResponsivenessCheck {
        Web::PageId page_id;
        u64 interval;
    };
    Optional<ResponsivenessCheck> m_responsiveness_check;
    HashMap<Web::CompositorContextId, Optional<Web::PageId>> m_compositor_contexts;

    // The fetches of this process whose network activity WebDriver BiDi observes, by their controller's serial.
    struct WebDriverBiDiObservedFetch {
        NonnullRefPtr<BiDiObservedFetch> fetch;
        Web::HTML::CrossProcessId navigable_id;
    };
    bool reports_webdriver_bidi_network_navigable(Web::Fetch::Infrastructure::FetchControllerToken, Web::HTML::CrossProcessId) const;
    bool hosts_or_populates_navigable(Web::HTML::CrossProcessId) const;
    void forget_webdriver_bidi_observed_fetches();
    void resolve_webdriver_bidi_network_interception(Web::Fetch::Infrastructure::FetchControllerToken, Web::Fetch::Engine::ContinuationId, Web::Fetch::Engine::NetworkDecision, Function<void(bool was_taken)> on_answered);
    void share_webdriver_bidi_network_request(Optional<u64> request, BiDiObservedFetch const&);
    WebDriverBiDiObservedFetch& ensure_webdriver_bidi_observed_fetch(Web::Fetch::Infrastructure::FetchControllerToken, Optional<u64> request, Web::HTML::CrossProcessId navigable_id);
    HashMap<u64, WebDriverBiDiObservedFetch> m_webdriver_bidi_observed_fetches;
    // The WebDriver BiDi state of the requests this process names, which their fetches share while the request lives.
    HashMap<u64, NonnullRefPtr<BiDiNetworkRequest>> m_webdriver_bidi_network_requests;
    Optional<i32> m_compositor_connection_id;
    u64 m_next_keyboard_dispatch_id { 1 };
    Optional<Web::PageId> m_unassigned_initial_page_id;
    Web::HTML::CrossProcessId m_root_navigable_id;
    Optional<Web::HTML::SessionHistoryEntryDescriptor> m_initial_top_level_history_entry;
    Web::HTML::CrossProcessId m_initial_top_level_document_id;
    Optional<Web::HTML::EnvironmentId> m_initial_top_level_environment_id;

    ChildIdentity m_child_identity;

    ErrorOr<void> connect_audio_server_client(IPC::ChannelEnd<AudioServerEndpoint> client);
    ErrorOr<void> ensure_audio_server_controller();
    void initialize_audio_server_controller();
    ErrorOr<void> tell_audio_server_of_capture_permission();
    ErrorOr<void> tell_audio_server_of_playback_authorization(Audio::PlaybackGroupId);
    void did_change_audio_playback_audibility(Audio::PlaybackGroupId, Audio::Audibility);
    static String audio_capture_permission_key(URL::URL const&);
    bool audio_capture_permitted() const { return page_permitting_audio_capture(); }
    WebContentPage* page_permitting_audio_capture() const;
    bool page_permits_audio_capture(WebContentPage const&) const;
    void decide_audio_capture_request(Audio::PlaybackGroupId, IPC::Reply<bool> reply);
    void send_audio_capture_decision(IPC::Reply<bool> const& reply, bool allowed);
    // Whether the tab the page is part of has the permission, by the site's decision or, for a file, by its own grant.
    bool page_may_capture(WebContentPage const&, Web::Permissions::PermissionName, HashTable<String> const& file_grants) const;
    // Whether the page's documents may use what the tab was granted, too.
    bool page_permits_capture(WebContentPage const&, Web::Permissions::PermissionName, Web::PermissionsPolicy::PolicyControlledFeature, HashTable<String> const& file_grants) const;
    bool page_permits_capture_from(WebContentPage const&, CaptureDevice) const;
    Vector<Web::PageId> capture_stream_labels(CaptureDevice) const;
    void update_capture_indicators(CaptureDevice);

    ErrorOr<void> connect_camera_server_client(IPC::ChannelEnd<CameraServerEndpoint> client);
    ErrorOr<void> ensure_camera_server_controller();
    ErrorOr<void> tell_camera_server_of_capture_permission();
    bool page_permits_camera_capture(WebContentPage const&) const;
    WebContentPage* page_permitting_camera_capture() const;
    void decide_camera_capture_request(u64 page_label, IPC::Reply<bool> reply);

    ErrorOr<void> ensure_screen_capture_server();
    void forget_screen_capture_server();

    // The controller connections to the MediaServer and AudioServer spawned for this process, from its first media use
    // until it exits. The AudioServer mixes for this process alone, so a compromised one hears only its own site.
    RefPtr<MediaClient::MediaServerControllerClient> m_media_server_client;
    RefPtr<AudioServerControlClient> m_audio_server_client;
    u64 m_audio_tab_id { 0 };
    // The pages the user let capture audio, and whether an open page is one of them; the AudioServer is told of the latter,
    // again whenever it relaunches, and rules on nothing itself.
    HashTable<String> m_audio_capture_grants;
    Vector<URL::Origin> m_permission_origins;
    bool m_audio_capture_permitted { false };
    u64 m_audio_capture_decision_count { 0 };
    u64 m_audio_capture_refusal_count { 0 };
    // Likewise, the AudioServer is told again of the groups it may play, and of those the user has muted.
    HashTable<Audio::PlaybackGroupId> m_authorized_audio_playback_groups;
    HashTable<Audio::PlaybackGroupId> m_muted_audio_playback_groups;
    AudioServerActivity m_audio_server_activity {
        [this](Audio::PlaybackGroupId group, Audio::Audibility audibility) { did_change_audio_playback_audibility(group, audibility); },
        [this] { update_capture_indicators(CaptureDevice::Microphone); },
    };
    // The CameraServer spawned for this process, from the first time it looks for a camera until it exits; it is told
    // what the AudioServer is of the microphone, and rules on nothing itself either.
    RefPtr<CameraServerControlClient> m_camera_server_client;
    HashTable<String> m_camera_capture_grants;
    bool m_camera_capture_permitted { false };
    // The labels the CameraServer holds capture streams for, which the renderer chose.
    HashTable<u64> m_camera_capturing_labels;
    // The ScreenCaptureServer spawned for this process, see screen_capture_server(). The DisplayCaptureManager rules on
    // what it captures, and it rules on nothing itself.
    RefPtr<ScreenCaptureServerControlClient> m_screen_capture_server_client;
    RefPtr<Core::Timer> m_detached_page_close_timer;
    RefPtr<Core::Timer> m_exit_wait_timer;
    Vector<Function<void(bool exited)>> m_exit_waiters;

    bool all_tabs_are_hidden() const;
    bool shows_a_tab() const;
    void update_priority_of_frame_threads();
    void release_memory_of_hidden_tabs();
    RefPtr<Core::Timer> m_release_memory_of_hidden_tabs_timer;

    bool may_run_in_background() const;
    void run_in_background_if_possible();
    RefPtr<Core::Timer> m_run_in_background_timer;
    bool m_runs_in_background { false };

    // When this process last got a WebRTCClient, so that it can't make us spawn them in a loop.
    Vector<MonotonicTime> m_webrtc_client_launch_times;

    static HashTable<WebContentClient*>& clients();
};

template<CallableAs<IterationDecision, WebContentPage&> Callback>
void WebContentClient::for_each_page(Callback callback)
{
    for (auto const& [page_id, page] : m_pages) {
        if (!page->is_open())
            continue;
        if (callback(*page) == IterationDecision::Break)
            return;
    }
}

template<CallableAs<IterationDecision, WebContentClient&> Callback>
void WebContentClient::for_each_client(Callback callback)
{
    for (auto& it : clients()) {
        if (callback(*it) == IterationDecision::Break)
            return;
    }
}

}
