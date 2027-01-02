/*
 * Copyright (c) 2024, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/ByteString.h>
#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/JsonValue.h>
#include <AK/LexicalPath.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullRawPtr.h>
#include <AK/Optional.h>
#include <AK/Variant.h>
#include <AK/WeakPtr.h>
#include <LibCompositing/Forward.h>
#include <LibCompositing/Types.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Forward.h>
#include <LibCore/GeolocationProvider.h>
#include <LibCore/Handle.h>
#include <LibCore/Timer.h>
#include <LibDatabase/Forward.h>
#include <LibDevTools/DevToolsDelegate.h>
#include <LibDevTools/Forward.h>
#include <LibGfx/DrmRenderNode.h>
#include <LibGfx/Forward.h>
#include <LibGfx/GpuDeviceIdentity.h>
#include <LibGfx/Point.h>
#include <LibGfx/ShareableBitmap.h>
#include <LibGfx/Size.h>
#include <LibIPC/ChannelEnd.h>
#include <LibIPC/File.h>
#include <LibIPC/Forward.h>
#include <LibIPC/Reply.h>
#include <LibIPC/ReplyScope.h>
#include <LibMain/Main.h>
#include <LibRequests/Forward.h>
#include <LibURL/URL.h>
#include <LibWebCommon/CSS/PreferredColorScheme.h>
#include <LibWebCommon/CSS/PreferredContrast.h>
#include <LibWebCommon/CSS/PreferredMotion.h>
#include <LibWebCommon/Clipboard/SystemClipboard.h>
#include <LibWebCommon/HTML/ActivateTab.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/HTML/PreparedNavigationDescriptor.h>
#include <LibWebCommon/HTML/ReplicatedNavigableState.h>
#include <LibWebCommon/HTML/SessionHistoryEntryDescriptor.h>
#include <LibWebCommon/HTML/VisibilityState.h>
#include <LibWebCommon/Loader/NavigatorCompatibilityMode.h>
#include <LibWebCommon/Loader/UserAgent.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebCommon/Page/PageId.h>
#include <LibWebCommon/WebDriver/Response.h>
#include <LibWebView/BlobURLStore.h>
#include <LibWebView/BrowserProcess.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CompositorContextNesting.h>
#include <LibWebView/CompositorCrashTally.h>
#include <LibWebView/DownloadStore.h>
#include <LibWebView/ExtensionButton.h>
#include <LibWebView/ExternalURLHandler.h>
#include <LibWebView/FileDownloader.h>
#include <LibWebView/Forward.h>
#include <LibWebView/MediaSessionCoordinator.h>
#include <LibWebView/Options.h>
#include <LibWebView/PlatformFeatureDecisions.h>
#include <LibWebView/Process.h>
#include <LibWebView/ProcessManager.h>
#include <LibWebView/Profile.h>
#include <LibWebView/Settings.h>
#include <LibWebView/StorageJar.h>
#include <LibWebView/WebContentPage.h>
#include <LibWebView/WebDriverSessionConfig.h>
#include <RequestServer/SiteBinding.h>

class CompositorWebContentServerEndpoint;
class VideoPresentationClientEndpoint;

#if defined(AK_OS_MACOS)
#    include <LibIPC/TransportBootstrapMach.h>
#endif

namespace Compositing {

struct KeyEvent;
struct MouseEvent;
struct PinchEvent;

}

namespace WebView {

struct ApplicationSettingsObserver;
enum class InstalledExtensionChange : u8;
struct ApplicationPermissionManagerObserver;

// Stands for a prompt that the browser process has the operating system show, for as long as it may be open.
class WEBVIEW_API SystemPromptScope {
    AK_MAKE_NONCOPYABLE(SystemPromptScope);
    AK_MAKE_NONMOVABLE(SystemPromptScope);

public:
    AK_ALLOC_WITH_KMALLOC;

    SystemPromptScope();
    ~SystemPromptScope();
};

class WEBVIEW_API Application : public DevTools::DevToolsDelegate {
    AK_MAKE_NONCOPYABLE(Application);

public:
    AK_ALLOC_WITH_KMALLOC;

    virtual ~Application();

    ErrorOr<int> execute();

    static Application& the() { return *s_the; }
    static bool is_initialized() { return s_the != nullptr; }

    static Settings& settings() { return *the().m_settings; }
    static Profile const& profile() { return *the().m_profile; }
    BrowserProcess& browser_process() { return *m_browser_process; }
    bool should_exit_after_profile_coordination() const { return m_should_exit_after_profile_coordination; }
    // Whether the process exits because a browser is running for the profile, but does not take what we were asked to
    // open.
    bool browser_is_unresponsive() const { return m_browser_is_unresponsive; }

    static BrowserOptions const& browser_options() { return the().m_browser_options; }
    static RequestServerOptions const& request_server_options() { return the().m_request_server_options; }
    // The proxies that requests go through: those that an extension set, or else those of the environment.
    static HTTP::ProxyConfiguration const& proxy_configuration()
    {
        auto const& set_by_extension = the().m_proxy_configuration_set_by_extension;
        return set_by_extension.has_value() ? *set_by_extension : request_server_options().proxy_configuration;
    }
    static WebContentOptions& web_content_options() { return the().m_web_content_options; }

    struct HelperProcessPaths {
        Vector<ByteString> paths;
        Optional<int> first_path_fd;

        Optional<int> executable_fd_for(size_t index) const { return index == 0 ? first_path_fd : Optional<int> {}; }
    };
    ErrorOr<HelperProcessPaths> helper_process_paths(StringView name) const;
    void clear_helper_executables_for_testing();

    SpellChecker* spell_checker() { return m_spell_checker.ptr(); }

    // Going through history, the application can have a reason to keep what was typed to reach a page.

    void set_spell_checker(OwnPtr<SpellChecker>);

    Translator* translator() { return m_translator.ptr(); }
    void set_translator(OwnPtr<Translator>);
    CaptureAuthorizer& capture_authorizer();
    DefaultBrowser& default_browser();
    static Gfx::FontService& font_service() { return *the().m_font_service; }
    static ExtensionRegistry& extension_registry() { return *the().m_extension_registry; }
    // NB: The registry is gone while the browser exits.
    static bool has_extension_registry() { return the().m_extension_registry; }
    // Loads the extension in the directory, which must be an absolute path, and starts its background page.
    ErrorOr<NonnullRefPtr<Extension>, String> load_extension(StringView directory);
    // Stops the extension with the ID: its popups and the tabs that show its pages close, without a prompt to unload,
    // its ports, messages and listeners go away, and requests that wait for it go on as if it had none, except that
    // those that wait for the proxy it chooses fail. A tab that is
    // still on its way to a page of the extension stays, and the load of that page fails, as for any page of an
    // extension that is not loaded. Its pages in frames of other pages stay, as do its content scripts in their
    // documents, but none of them can use its API any more. Its UUID and the storage it keeps stay.
    ErrorOr<void, String> unload_extension(StringView id);
    ErrorOr<void, String> disable_extension(StringView id);
    ErrorOr<void, String> enable_extension_for_testing(StringView id);
    ErrorOr<NonnullRefPtr<Extension>, String> forget_extension_and_load_again_for_testing(StringView id);
    // Unloads the extension with the ID and loads it again from where it loaded, as runtime.reload() asks.
    ErrorOr<void, String> reload_extension(StringView id);
    // The directory of the extension with the name that tests load, if this browser runs tests.
    virtual Optional<ByteString> test_extension_directory(StringView) const { return {}; }
    virtual Vector<ByteString> native_messaging_host_directories() const;
    // Loads the extension in the directory as a new one, see ExtensionRegistry::load_with_new_id_for_testing().
    ErrorOr<NonnullRefPtr<Extension>, String> load_extension_with_new_id_for_testing(StringView directory);
    // Loads the extension with the ID again as it loads when the browser starts, but starts its background page only
    // with start_extension_background_page_for_testing().
    ErrorOr<void, String> restart_extension_as_at_browser_start_for_testing(StringView id);

    // Applies the settings that extensions control, and tells the extensions that may read them, if they changed.
    void extension_settings_may_have_changed();
    // Whether speculative connections and lookups are made, which an extension may turn off.
    bool network_prediction_enabled() const { return m_network_prediction_enabled; }
    ErrorOr<void, String> start_extension_background_page_for_testing(StringView id);

    // Installs the extension in the packed file at the path, which the user picked, once the user accepts the prompt
    // that this has the UI show. Nothing is copied into the profile for good or loaded before then.
    enum class ExtensionInstallSource {
        File,
        Installed,
    };
    void begin_extension_install(StringView source, ExtensionInstallSource = ExtensionInstallSource::File);
    void answer_extension_install(u64 request_id, bool accepted);
    // Enables, disables or removes an extension that the user installed, which loads or unloads it at once. What cannot
    // take effect at once, as in a browser that does not own the profile, does at the next start, which the UI tells.
    void set_installed_extension_enabled(StringView id, bool enabled);
    void set_user_scripts_allowed(Badge<ExtensionsUI>, StringView id, bool from_folder, bool allowed);
    void allow_unsigned_extensions_setting_changed(Badge<ApplicationSettingsObserver>);
    // Lets the extension run in private windows or not, which takes effect as it loads again. The user is shown why it
    // could not be changed, which this returns too.
    ErrorOr<void, String> set_extension_private_browsing_allowed(StringView id, bool allowed);
    // The same for the installed extension, even while one that is loaded from a folder runs with its ID.
    ErrorOr<void, String> set_installed_extension_private_browsing_allowed(StringView id, bool allowed);
    void remove_installed_extension(StringView id);

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/permissions/request
    // Grants the extension the optional permissions, as JSON that permissions.request() made in the document of the
    // page, once the user accepts the prompt that this has the UI show, and resolves the request with whether they were
    // granted. One prompt shows at a time.
    void request_extension_permissions(Extension&, WebContentPage&, ExtensionAPIReply reply, String const& permissions_json);
    void answer_extension_permission_prompt(u64 request_id, bool accepted);
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/permissions/remove
    // Returns false if the change could not be kept, which then changes nothing.
    bool remove_extension_permissions(Extension&, String const& permissions_json);
    // The next permission prompt of the extension with the ID is answered so, "allow" or "deny", rather than shown, or
    // with "hold" waits for no answer, without being shown.
    void answer_next_extension_permission_prompt_for_testing(String extension_id, StringView answer);

    // Opens the popup of the toolbar button of the extension with the ID, as part of the tab of the view, and closes the
    // one that the tab had open. See ExtensionPopup.h.
    ErrorOr<void, String> open_extension_popup(ViewImplementation& owner_view, StringView extension_id, Optional<ExtensionButton> = {});
    // The URL of the popup that open_extension_popup() would open, or why it would not.
    struct PopupTarget {
        URL::URL url;
        ExtensionButton button;
    };
    ErrorOr<PopupTarget, String> extension_popup_target(ViewImplementation const& owner_view, StringView extension_id, Optional<ExtensionButton> = {}) const;
    ErrorOr<void, String> open_extension_sidebar(u64 window_id, Extension const&);
    ErrorOr<void, String> open_extension_sidebar(u64 window_id, Extension const&, Optional<u64> tab_id);
    ErrorOr<void, String> close_extension_side_panel(u64 window_id, Extension const&, Optional<u64> tab_id);
    void refresh_extension_sidebar(u64 window_id, bool tab_changed = false);
    void refresh_extension_sidebars(StringView extension_id);
    void extension_sidebar_opened(u64 view_id);
    bool close_extension_sidebar(u64 window_id, StringView extension_id);
    bool close_extension_sidebar_view(u64 view_id);
    void close_extension_sidebar_for_tab(u64 window_id, u64 tab_id);
    void close_extension_sidebars_in_window(u64 window_id);
    void close_all_extension_sidebars();
    bool can_toggle_extension_sidebar(Extension const&, Optional<u64> tab_id) const;
    bool extension_sidebar_is_open(u64 window_id, StringView extension_id) const;
    bool extension_sidebar_may_show(u64 view_id, URL::URL const&) const;
    void close_extension_popup(u64 owner_view_id);
    void close_all_extension_popups();
    ExtensionPopup* extension_popup_of_tab(u64 owner_view_id);
    ExtensionPopup* extension_popup_with_view(u64 view_id);
    // Whether the popup that the view shows may show the URL, which only a page of its extension is.
    bool extension_popup_may_show(u64 view_id, URL::URL const&);
    // For tests: the popup of the tab as JSON, "null" with none open, and a call back once that is no longer the state
    // given, which a change to the popup checks for.
    String extension_popup_state_for_testing(ViewImplementation const& owner_view);
    void when_extension_popup_state_changes_for_testing(ViewImplementation const& owner_view, String state, Function<void(String)>);
    void extension_popup_state_may_have_changed(u64 owner_view_id);
    void view_will_be_destroyed(u64 view_id);
    // The views of closed tabs whose documents are still being unloaded.
    Vector<NonnullOwnPtr<ViewImplementation>>& views_being_unloaded() { return m_views_being_unloaded; }
    JsonValue const& site_compatibility_data() const { return m_site_compatibility_data; }
    bool blocks_pop_ups() const { return m_blocks_pop_ups; }
    ErrorOr<void> reload_site_compatibility_data();

    bool claim_cpu_profiler(ProcessType);
    void set_cpu_profiler_process(Core::Process, OwnPtr<Core::File> control_socket);

    virtual Optional<String> system_font_family() const { return {}; }
    virtual Optional<String> ui_font_family() const { return {}; }
    // The browser's own pages, such as about:settings, are part of its interface, so they follow the interface theme
    // rather than the website color scheme.
    virtual Web::CSS::PreferredColorScheme interface_color_scheme() const;

    static RequestServerManager& request_server_manager() { return *the().m_request_server_manager; }
    static ImageDecoderManager& image_decoder_manager() { return *the().m_image_decoder_manager; }
    // The UI process's own client of the session's RequestServer with no site.
    static ErrorOr<NonnullRefPtr<Requests::RequestClient>> request_server_client(BrowsingSession& = default_session());
    // The control connection of the default session's RequestServer with no site.
    static Requests::RequestControlClient& request_server_control_client();

    virtual bool supports_system_menu_bar() const { return false; }
    virtual bool supports_vertical_tabs() const { return false; }
    virtual bool supports_private_browsing_windows() const { return false; }
    virtual bool supports_client_side_window_decorations() const { return false; }
    virtual bool supports_picture_in_picture() const;

    // Returns true if the platform sends momentum scroll events after a touchpad flick.
    // If it does not, the compositor makes the fling.
    virtual bool platform_reports_scroll_momentum() const { return true; }
    // Returns true if a touchpad may pull a scroller past the edges of its scroll range, from where it springs back.
    // This needs the platform to say when the fingers lift from the touchpad, or the scroller would stay stretched.
    virtual bool platform_scrolls_elastically() const { return false; }
    // Returns true if a press on a scrollbar track beside the thumb jumps to that spot, rather than paging toward it.
    virtual bool platform_scrollbar_track_press_jumps() const { return false; }
    // Tells the compositor of a change to what platform_scrollbar_track_press_jumps() returns.
    void platform_scrollbar_track_press_behavior_changed();
    // Returns true if the system scrollbar preference uses always-visible scrollbars.
    virtual bool platform_scrollbars_always_shown() const { return false; }
    void platform_scrollbar_visibility_changed();
    // Returns true if the platform's settings ask for less motion, which pages see while the motion preference is Auto.
    virtual bool platform_prefers_reduced_motion() const { return false; }
    // Tells every page of a change to what platform_prefers_reduced_motion() returns.
    void platform_motion_preference_changed();
    // Returns true if the platform's settings ask for more contrast, which pages see while the contrast preference is Auto.
    virtual bool platform_prefers_more_contrast() const { return false; }
    // Tells every page of a change to what platform_prefers_more_contrast() returns.
    void platform_contrast_preference_changed();
    // The system theme of the browser's windows, as the UI gave it last, which the pages that no window shows have too,
    // so that they see the colors and the color scheme that the user sees.
    Core::AnonymousBuffer const& browser_system_theme() const { return m_browser_system_theme; }
    void set_browser_system_theme(Core::AnonymousBuffer const&);
    // The languages the user prefers, as the platform lists them (BCP 47 tags, most preferred first).
    virtual Vector<String> platform_preferred_languages() const { return {}; }
    // The GPU the platform presents on, which the compositor paints on too, so that it can share its frames without a copy.
    virtual Optional<Gfx::GpuDeviceIdentity> platform_presentation_gpu_device() const { return {}; }
    virtual Optional<Gfx::DrmRenderNode> platform_presentation_render_node() const { return {}; }
    // The DRM format modifiers the platform can present frames in that are shared from that GPU, or empty if it does
    // not say.
    virtual Vector<u64> platform_presentation_drm_format_modifiers() const { return {}; }

    virtual OwnPtr<PictureInPictureWindow> create_picture_in_picture_window(WebContentPage& requesting_page, CanonicalTraversable&, Gfx::IntSize video_size);
    virtual OwnPtr<ExtensionSidebar> create_extension_sidebar(ViewImplementation&, u64 window_id, String extension_id);
    virtual OwnPtr<ExtensionPopup> create_extension_popup(ViewImplementation& owner_view, String extension_id, ExtensionButton);
    // An extension was loaded.
    virtual Vector<String> browser_shortcuts() const { return {}; }
    virtual void extensions_did_change() { }
    // Asks the user whether to install the extension, which the UI answers with answer_extension_install(). A browser
    // without a UI installs nothing.
    virtual void show_extension_install_prompt(ExtensionInstallPrompt const&);
    // Asks the user whether an extension gets the optional permissions that it requested, which the UI answers with
    // answer_extension_permission_prompt(). A browser without a UI grants nothing.
    virtual void show_extension_permission_prompt(ExtensionPermissionPrompt const&);
    // Takes away the prompt that the request ID names, whose answer is no longer wanted.
    virtual void close_extension_permission_prompt(u64) { }
    // Tells the user what became of an install or another change to the installed extensions, or why it failed.
    virtual void show_extension_notice(String const& title, String const& text);
    // Has the UI ask the user for a packed extension to install.
    virtual void choose_extension_to_install() { }

    // The platform's notification support; the NotificationManager asks once, the first time a page shows one.
    virtual NonnullOwnPtr<NotificationBackend> create_notification_backend();
    // A click on a notification brought its page's tab into focus (the page's click handler didn't cancel it).
    virtual void focus_page_from_notification(WebContentPage&) { }
    // A click on a notification whose page is gone: Open the URL in a new foreground tab of that window, if it's
    // still open, or of the active window.
    virtual void open_url_in_new_tab_from_notification(URL::URL const&, [[maybe_unused]] Web::PageId originating_page, CanonicalTraversable*, IsPrivate) { }

    void appearance_changed(Badge<ApplicationSettingsObserver>);
    void tab_settings_changed(Badge<ApplicationSettingsObserver>);
    void languages_changed(Badge<ApplicationSettingsObserver>);
    void global_privacy_control_changed(Badge<ApplicationSettingsObserver>);

    // The spoofing choices in effect: what every page and worker reports from its navigator.
    String user_agent_string() const;
    Web::NavigatorCompatibilityMode navigator_compatibility_mode() const;

    void background_networking_settings_changed(Badge<ApplicationSettingsObserver>);

    // True unless the user has turned location off, or there's no way to find it.
    bool sites_can_ask_for_location() const;
    Core::GeolocationAuthorization geolocation_authorization();

    void permission_settings_changed(Badge<ApplicationSettingsObserver>);
    void permissions_changed(Badge<ApplicationPermissionManagerObserver>, PermissionManager const&);

    bool content_blocking_enabled() const;
    // The canonical hosts of the sites the user turned content blocking off for.
    HashTable<String> sites_without_content_blocking() const;
    bool has_content_blocking_rules() const;
    void apply_content_blocking_policy(WebContentPage&);
    void content_blocker_settings_changed(Badge<ApplicationSettingsObserver>);

    bool content_blocker_list_update_in_progress() const;
    void update_content_blocker_lists(Badge<SettingsUI>);
    void download_content_blocker_list_if_needed(Badge<Application, SettingsUI>, StringView identifier);
    ErrorOr<void> import_local_content_blocker_list(String name, String contents);
    void remove_content_blocker_list(Badge<SettingsUI>, StringView identifier);
    Optional<UnixDateTime> content_blocker_list_last_updated_at(StringView identifier) const;

    static BrowsingSession& default_session() { return *the().m_default_session; }
    // The private session, while a view or a process keeps it.
    static RefPtr<BrowsingSession> private_session_if_open() { return the().m_private_session.strong_ref(); }

    static NonnullRefPtr<BrowsingSession> session_for_new_view(IsPrivate);

    // Whether the windows and tabs of this run are kept for the next one. A headless run, a browser that WebDriver drives,
    // and one that logs process statistics never join a browser already running on their profile, so they keep none.
    bool persists_sessions() const { return m_persists_sessions; }

    // A RequestServer client uses the cookies of the browsing session it was created for, whatever RequestServer says.
    void did_connect_request_server_client(int client_id, BrowsingSession&, RequestServer::SiteBinding);
    void did_disconnect_request_server_client(int client_id);
    // Installs what every RequestServer asks the UI process for: cookies, and where to put the HSTS policies and
    // cookies of responses.
    void configure_request_server_control_client(Requests::RequestControlClient&, RequestServerInstance&);
    RefPtr<BrowsingSession> session_for_request_server_client(int client_id) const;
    Vector<int> request_server_client_ids_for_testing(BrowsingSession const&) const;

    // NB: Null once that session has ended, so a closed private tab is not offered back afterwards.

    static ProcessManager& process_manager() { return *the().m_process_manager; }
#if defined(AK_OS_WINDOWS)
    static IPC::HandleBrokerServer& handle_broker_server() { return *the().m_handle_broker_server; }
    static HelperOutputRelay& helper_output_relay() { return *the().m_helper_output_relay; }
#endif

#if defined(AK_OS_MACOS)
    static IPC::TransportBootstrapMachServer& transport_bootstrap_server() { return the().m_transport_bootstrap_server; }
    void set_browser_process_transport_handler(Function<void(NonnullOwnPtr<IPC::Transport>)> handler);
#endif

    ErrorOr<Core::GeolocationProvider::RequestId, Core::GeolocationError> request_geolocation_position(Core::GeolocationProvider::SuccessCallback on_success, Core::GeolocationProvider::ErrorCallback on_error);
    void cancel_geolocation_position_request(Core::GeolocationProvider::RequestId);
    ErrorOr<Core::GeolocationProvider::WatchId, Core::GeolocationError> start_watching_geolocation_position(Core::GeolocationProvider::SuccessCallback on_success, Core::GeolocationProvider::ErrorCallback on_error);
    void stop_watching_geolocation_position(Core::GeolocationProvider::WatchId);

    bool tabs_may_share_processes() const;
    ErrorOr<NonnullRefPtr<WebContentPage>> open_page_for_new_tab(IsPrivate);
    ErrorOr<NonnullRefPtr<WebContentPage>> open_page_for_navigable_in_new_process(CanonicalNavigable&, Web::HTML::SessionHistoryEntryDescriptor current_entry, IsPrivate);
    Optional<CanonicalTraversable&> create_traversable_for_extension_popup(ViewImplementation const& owner_view, StringView extension_id);
    // For what may share a process with no page. It ends once nothing keeps it.
    ErrorOr<NonnullRefPtr<WebContentClient>> launch_web_content_process_without_page(BrowsingSession&);

    MediaSessionCoordinator& media_session_coordinator() { return m_media_session_coordinator; }
    virtual OwnPtr<MediaSessionPlatformBackend> create_media_session_platform_backend();
    void set_media_session_platform_backend(OwnPtr<MediaSessionPlatformBackend>);

    Web::PageId allocate_page_id();
    Web::HTML::CrossProcessIdAllocator allocate_cross_process_id_allocator();
    Web::HTML::CrossProcessId allocate_ui_process_cross_process_id();

    void reset_private_browsing_session();
    void private_browsing_did_end(BrowsingSession&);

    virtual void notify_webdriver_window_created(String const& handle);
    virtual void notify_webdriver_window_closed(String const& handle);
    void webdriver_browser_connection_died(Badge<WebDriverBrowserConnection>);
    void push_webdriver_session_config(ViewImplementation&);
    void push_webdriver_session_config(WebContentPage&);
    void update_webdriver_session_config(Badge<WebDriverBrowserConnection>, Function<void(WebDriverSessionConfig&)> update);
    Optional<u64> webdriver_page_load_timeout() const;
    void complete_webdriver_content_command(u64 command_id, Web::WebDriver::Response);
    // The command takes a screenshot with the request it is sent with, and is answered once both the Compositor and the
    // process have answered.
    Compositing::ScreenshotRequestId begin_webdriver_screenshot_command(u64 command_id, String name, WebContentPage&);

    Web::CompositorContextId allocate_compositor_context_id();
    ErrorOr<void> connect_web_content_to_compositor(WebContentClient&);
    // For a process whose connection ended while the Compositor lives on.
    void reconnect_after_compositor_connection_loss(WebContentClient&);
    // Hands the Compositor its end of a video presentation channel for the renderer. False if the renderer has no
    // Compositor connection to pair it with.
    bool connect_video_presentation_to_compositor(WebContentClient&, IPC::ChannelEnd<VideoPresentationClientEndpoint> compositor_end);
    void connect_worker_to_compositor(WebWorkerClient&, IPC::ChannelEnd<CompositorWebContentServerEndpoint> client, IPC::Reply<u64> reply);
    // Counts the Compositor processes that were launched, so that a client can tell which one it is connected to.
    u64 compositor_generation() const { return m_compositor_generation; }
    size_t compositor_restart_count() const { return m_compositor_restart_count; }
    CompositorCrashTally const& compositor_crash_tally() const { return m_compositor_crash_tally; }
    void set_compositor_stable_uptime_for_testing(AK::Duration uptime) { m_compositor_stable_uptime = uptime; }
    void register_compositor_context(WebContentClient&, Web::CompositorContextId, Optional<Web::PageId> page_id);
    ErrorOr<void> try_register_compositor_context(WebContentClient&, Web::CompositorContextId, Optional<Web::PageId> page_id);
    void update_compositor_viewport(Web::CompositorContextId, Gfx::IntSize viewport_size, double device_pixel_ratio, Compositing::WindowResizingInProgress = Compositing::WindowResizingInProgress::No);
    void update_compositor_ui_overlays(Web::CompositorContextId, Compositing::UIOverlays const&);
    void update_compositor_high_dynamic_range_surfaces();
    void update_compositor_display_metadata(Web::CompositorContextId, Optional<u64> display_id, double refresh_rate, Optional<float> high_dynamic_range_headroom);
    void notify_compositor_display_refreshed(u64 display_id, MonotonicTime refresh_time, AK::Duration refresh_interval);
    void update_compositor_context_visibility(Web::CompositorContextId, Web::HTML::VisibilityState);
    void nest_compositor_context(Web::CompositorContextId, Optional<Web::CompositorContextId> parent_context_id);
    ErrorOr<Optional<Web::CompositorContextId>> parent_of_compositor_context_for_testing(Web::CompositorContextId);
    CompositorContextNesting& compositor_context_nesting() { return m_compositor_context_nesting; }
    void update_compositor_context_presents_from_cpu_memory(Web::CompositorContextId, bool);
    void update_compositor_context_scales_frames_to_fit(Web::CompositorContextId, bool);

    struct RemoteLayer {
        u64 id { 0 };
        Compositing::RemoteLayerHostHandle host_handle;
    };
    // None where the Compositor offers no remote layers, or is gone.
    Optional<RemoteLayer> create_remote_layer();
    void destroy_remote_layer(u64 remote_layer_id);
    // A remote layer shows one of the contexts that belong to it, and keeps the frame it shows until that context
    // presents one.
    void set_remote_layer_of_context(Web::CompositorContextId, Optional<u64> remote_layer_id);
    void show_context_in_remote_layer(u64 remote_layer_id, Optional<Web::CompositorContextId>, Compositing::RemoteLayerWaitForFrame);
    void set_remote_layer_fit(u64 remote_layer_id, Optional<Gfx::IntSize> fit_within);
    void begin_synchronized_resize(u64 remote_layer_id, u64 token);
    void await_synchronized_resize_frame(u64 remote_layer_id, u64 token, Gfx::IntSize, IPC::ReplyCallback<void> on_reply);
    void commit_synchronized_resize(u64 remote_layer_id, u64 token, IPC::ReplyCallback<void> on_reply);
    void take_frame_snapshot(Web::CompositorContextId, Function<void(Optional<Gfx::ShareableBitmap>)>);
    // A screenshot of an element can come from a subframe. A tab capture must use the context of the requested page.
    Compositing::ScreenshotRequestId request_screenshot(WebContentPage&, Function<void(Optional<Gfx::ShareableBitmap>)>, Optional<Web::CompositorContextId> required_context_id = {}, Optional<Gfx::IntSize> required_viewport_size = {});
    void cancel_screenshot(Compositing::ScreenshotRequestId);
    void web_content_did_cancel_screenshot(WebContentClient&, Compositing::ScreenshotRequestId);
    bool handle_and_dispatch_key_event_in_compositor(WebContentClient&, Web::CompositorContextId, u64 dispatch_id, Web::KeyEvent const&, bool allow_keyboard_scroll);
    bool handle_and_dispatch_pinch_event_in_compositor(Web::CompositorContextId, Web::PinchEvent const&);
    bool handle_and_dispatch_mouse_event_in_compositor(Web::CompositorContextId, Web::MouseEvent const&);
    void notify_compositor_presented_bitmap_ready_to_paint(Web::CompositorContextId, i32 bitmap_id);

    Function<void()> on_compositor_process_death;

    virtual Optional<ViewImplementation&> active_web_view() const { return {}; }
    // Whether a UI puts the tabs in its windows and reports them to the Hub. Without one, each tab is a window of its own.
    virtual bool ui_places_tabs_in_windows() const { return false; }

    // Opens a tab like the related view, or like the active one if there is none. The tab is private only if that view
    // is and `may_be_private` lets it be.
    enum class MayBePrivate : u8 {
        No,
        Yes,
    };
    virtual Optional<ViewImplementation&> open_blank_new_tab(Web::HTML::ActivateTab, ViewImplementation const* = nullptr, MayBePrivate = MayBePrivate::Yes) const { return {}; }
    virtual void open_url_in_new_tab(URL::URL const&, Web::HTML::ActivateTab, ViewImplementation const* source_view = nullptr) const;
    virtual void open_urls_in_new_tabs(ReadonlySpan<URL::URL>) const;
    virtual void open_url_in_new_window(URL::URL const&, IsPrivate) { }
    virtual void open_navigation_in_new_tab(WebContentPage::NavigationFromPage, Web::HTML::ActivateTab, ViewImplementation const* source_view = nullptr) const;
    virtual void open_navigation_in_new_window(WebContentPage::NavigationFromPage, IsPrivate) { }

    virtual void resolve_external_url_handler(URL::URL const&, ExternalURLHandlerCallback callback) const { callback(nullptr); }

    ChildIdentity add_child_process(Process&&);

    // FIXME: Should these methods be part of Application, instead of deferring to ProcessManager?
#if defined(AK_OS_MACH)
    void set_process_task_name_port(pid_t, Core::MachPort&&);
#endif
    Optional<Process&> find_process(pid_t);

    virtual bool should_capture_web_content_output() const { return false; }

    virtual ErrorOr<ByteString> default_download_directory() const;
    ErrorOr<LexicalPath> default_path_for_downloaded_file(ByteString const& file) const;
    NonnullRefPtr<Core::Promise<LexicalPath>> path_for_downloaded_file(ByteString const& file) const;

    virtual void display_download_confirmation_dialog(StringView download_name, LexicalPath const& path) const;
    virtual void display_error_dialog(StringView error_message) const;
    // Tells the user that Ladybird has to be rebuilt against the OpenSSL that the system's curl uses.
    virtual void display_openssl_mismatch(PlatformFeatures::OpenSSLFacts const&) { }
    // Called right before the browser process makes the operating system ask the user something, and after the answer.
    virtual void did_open_system_prompt() { }
    virtual void did_close_system_prompt() { }
#if defined(LADYBIRD_HAS_UPDATE_CHECK)
    virtual void display_update_check_result(UpdateCheckResult const&, UpdateCheckTrigger) { }
    virtual void finish_update_download(String const&, UpdateDownloadResult, ByteString) { }

    UpdateChecker* update_checker() { return m_update_checker.ptr(); }
#endif

    // FIXME: We should implement UI-agnostic platform APIs to interact with the system clipboard.
    enum class ClipboardType : u8 {
        Text,
        Selection,
    };
    virtual bool supports_clipboard_type(ClipboardType) const;
    virtual Utf16String clipboard_text(ClipboardType = ClipboardType::Text) const;
    virtual void set_clipboard_text(String, ClipboardType = ClipboardType::Text);

    virtual Web::Clipboard::SystemClipboardItem clipboard_item() const { return m_clipboard; }
    // The clipboard can be in another process, so reading it does not have to finish right away.
    virtual void read_clipboard_text(ClipboardType, Function<void(Utf16String)>) const;
    virtual void read_clipboard_item(Function<void(Web::Clipboard::SystemClipboardItem)>) const;
    virtual void insert_clipboard_item(Web::Clipboard::SystemClipboardItem item) { m_clipboard = move(item); }

    struct BrowsingDataSizes {
        u64 cache_size_since_requested_time { 0 };
        u64 total_cache_size { 0 };

        u64 site_data_size_since_requested_time { 0 };
        u64 total_site_data_size { 0 };
    };
    NonnullRefPtr<Core::Promise<BrowsingDataSizes>> estimate_browsing_data_size_accessed_since(UnixDateTime since);

    struct ClearBrowsingDataOptions {
        enum class Delete {
            No,
            Yes,
        };

        UnixDateTime since { UnixDateTime::earliest() };
        Delete delete_cached_files { Delete::No };
        Delete delete_history { Delete::No };
        Delete delete_download_history { Delete::No };
        Delete delete_site_data { Delete::No };
    };
    NonnullRefPtr<Core::Promise<Empty>> clear_browsing_data(ClearBrowsingDataOptions const&);

    // Options every page runs with, which the user can change while browsing.
    Web::CSS::PreferredColorScheme website_color_scheme() const { return m_color_scheme; }
    Web::CSS::PreferredContrast preferred_contrast() const { return m_contrast; }
    void set_preferred_contrast(Web::CSS::PreferredContrast);
    Web::CSS::PreferredMotion preferred_motion() const { return m_motion; }
    void set_preferred_motion(Web::CSS::PreferredMotion);
    void set_user_agent_string(String);
    void set_navigator_compatibility_mode(Web::NavigatorCompatibilityMode);
    bool scripting_enabled() const { return m_scripting_enabled; }
    void set_scripting_enabled(bool);
    void set_blocks_pop_ups(bool);
    void set_shows_line_box_borders(bool);
    void set_shows_caret_hit_test_debug_overlay(bool);
    bool shows_compositor_layers() const { return m_shows_compositor_layers; }
    void set_shows_compositor_layers(bool);

    bool devtools_enabled() const { return m_devtools; }
    Optional<u16> bound_devtools_port() const { return m_bound_devtools_port; }
    void crash_compositor_process();
    bool has_compositor_process() const { return m_compositor_client; }

    FileDownloader& file_downloader() { return m_file_downloader; }

    void apply_view_options(Badge<ViewImplementation>, WebContentPage&);
    PageOptions page_options() const;
    void send_page_options(WebContentPage&);

    ErrorOr<void> toggle_devtools_enabled();
    ErrorOr<void> launch_devtools_client();
    void refresh_tab_list();

    Optional<Core::TimeZoneWatcher&> time_zone_watcher();

    // A page's process can't always find out the time zone of the system from inside its sandbox.
    void send_system_time_zone_to(WebContentClient&);
    void send_content_blockers(WebContentClient&);
    void system_time_zone_did_change();

    // The GPU that hardware decoders must output to for the Compositor to display their frames, if there is one.
    struct CompositorGpuDevice {
        Optional<Gfx::GpuDeviceIdentity> identity;
        // How other processes reach it, where the system has render nodes.
        Optional<Gfx::DrmRenderNode> render_node;

        bool operator==(CompositorGpuDevice const&) const = default;
    };
    // Runs the callback with that GPU as soon as the Compositor has reported it.
    using CompositorGpuDeviceCallback = Function<void(CompositorGpuDevice const&)>;
    void when_compositor_gpu_device_is_known(CompositorGpuDeviceCallback);

    // Wait for this launch's probe only until the startup deadline, then use the facts available.
    void when_platform_features_are_current(Function<void()>);
    PlatformFeatures::ProcessFeatures platform_features_for(FeatureProcess) const;

    // What a VideoDecoderServer can decode with the current GPU and features, as one gave it, for a MediaServer to read.
    // This is empty while it is not known.
    Optional<ByteBuffer> video_decoder_capabilities() const;
    // Answers a MediaServer once they are known for the current GPU and features, for which a VideoDecoderServer is asked
    // if need be. The answer is empty if no server could be launched, or if it did not answer in time.
    void request_video_decoder_capabilities(IPC::Reply<Optional<ByteBuffer>>);

    // Whether GPU painting is in the features the Compositor was last launched with. Until the Compositor first launches,
    // it counts as enabled.
    bool compositor_gpu_painting_enabled() const { return m_compositor_gpu_painting_enabled; }
    // Every feature's decision and the facts they were made from, for people to read.
    JsonObject platform_features_report() const;
    // The same as header lines of a report that leaves the machine: the features of one process or of all of them, the
    // GPU, and every fact but the device's identity.
    ByteString describe_platform_features_for_report(Optional<FeatureProcess>) const;

protected:
    explicit Application(Optional<ByteString> ladybird_binary_path = {});

    ErrorOr<void> initialize(Main::Arguments const&);

    virtual void process_did_exit(Process&&, Optional<int> exit_status);

    virtual void create_platform_arguments(Core::ArgsParser&) { }
    virtual void create_platform_options(BrowserOptions&, RequestServerOptions&, WebContentOptions&) { }
    virtual void create_platform_actions() { }
    virtual Core::EventLoop& create_platform_event_loop();
    virtual NonnullOwnPtr<CaptureAuthorizer> create_capture_authorizer();
    virtual NonnullOwnPtr<DefaultBrowser> create_default_browser();

    virtual bool should_coordinate_browser_process() const { return true; }
    // The process that shows this browser to the user, if that is not this process.
    virtual Optional<pid_t> ui_process_id() const { return {}; }
    virtual bool captures_browser_crashes() const { return false; }
    virtual bool should_use_os_geolocation() const { return true; }

    virtual NonnullRefPtr<Core::Promise<ByteString>> ask_user_for_download_path(ByteString const& file) const;

    virtual void update_tabs_display() const { }

    // The user cleared the history from this time on, so the application's records of it go too.
    virtual void clear_history_since(UnixDateTime, Function<void(bool)> on_complete) const { on_complete(true); }

    // A run stopped by SIGINT or SIGTERM ends like a quit, rather than like a crash.
    virtual void quit_for_signal();

    virtual void on_devtools_enabled() const { }
    virtual void on_devtools_disabled() const { }
    virtual void on_compositor_gpu_painting_changed() const { }

    Main::Arguments& arguments() { return m_arguments; }

    bool has_spare_web_content_process() const { return m_spare_web_content_process; }
    bool keeps_spare_web_content_process() const;

private:
    friend struct SystemProbeTestAccess;

    ErrorOr<void> create_profile(Optional<StringView> profile_name, Optional<StringView> profile_path, bool temporary_profile);
    void create_mach_port_server(ByteString const& profile_identity);
    void update_website_color_scheme();
    void send_motion_preference_to_compositor();
    ErrorOr<NonnullRefPtr<WebContentClient>> create_web_content_client(BrowsingSession&, Web::PageId initial_page_id, Optional<Web::HTML::CrossProcessId> navigable_to_adopt = {}, Optional<Web::HTML::CrossProcessId> initial_document_state_id = {}, Vector<Web::HTML::RemoteNavigableDescriptor> remote_navigables = {}, Optional<Web::HTML::SessionHistoryEntryDescriptor> canonical_initial_history_entry = {}, Web::HTML::VisibilityState system_visibility_state = Web::HTML::VisibilityState::Hidden);

    ErrorOr<void> launch_services();
    void launch_spare_web_content_process();
    enum class CompositorLaunch {
        Now,
        WhenPlatformFeaturesAreCurrent,
    };
    CompositorLaunch prepare_platform_features();
    JsonArray platform_features_json(Optional<FeatureProcess>) const;
    void system_facts_arrived(SystemFacts const&);
    void run_platform_feature_callbacks();
    void reevaluate_platform_features();
    ErrorOr<void> launch_compositor_process();
    void retry_compositor_launch_later(Error const&);
    void bring_up_compositor_process();
    Optional<u64> process_that_dead_compositor_worked_for() const;
    void end_process_named_by_compositor_crashes(u64 child_id);
#if defined(AK_OS_WINDOWS)
    bool is_window_of_compositor_process(u64 window_handle);
#endif
    void compositor_reported_gpu_device(CompositorGpuDevice);
    void update_video_decoder_capabilities();
    void answer_video_decoder_capabilities_requests();
    void handle_compositor_process_death();
    void recover_compositor_process();
    void relaunch_compositor_process_after_failure();
    void relaunch_compositor_process(bool counts_as_crash);
    bool reconnect_to_compositor(Vector<NonnullRefPtr<WebContentClient>>);
    void end_process_that_cannot_show_anything(WebContentClient&);
    void discard_input_events_routed_through_lost_compositor(WebContentClient&);
    ErrorOr<void> launch_request_server();
    ErrorOr<void> launch_devtools_server();
    // Returns whether the combined rules changed.
    ErrorOr<bool> load_content_blocker_lists();
    ErrorOr<void> install_content_blocker_rules_in_ui_process(IPC::File const* compiled_rules_file, u64 compiled_rules_size);
    void update_page_options();
    void apply_content_blocker_settings();
    void rebuild_content_blocker_list_paths();
    ByteString content_blocker_list_path(StringView identifier) const;
    ErrorOr<void> save_content_blocker_list(ByteString const& path, ReadonlyBytes);
    enum class ContentBlockerListUpdateTrigger {
        Automatic,
        UserInitiated,
    };
    void start_content_blocker_list_update(ContentBlockerListUpdateTrigger, Optional<StringView> requested_identifier = {});
    void start_next_content_blocker_list_update();
    void did_receive_content_blocker_list_update_data(ReadonlyBytes);
    void stop_current_content_blocker_list_update_and_continue();
    void finish_current_content_blocker_list_update();
    ErrorOr<NonnullRawPtr<Core::GeolocationProvider>> ensure_geolocation_provider();
    void update_permission_defaults();
    void update_os_location_authorization();
    void schedule_permission_expiry();

    void initialize_page_options();
    void initialize_extensions(ProfileOwnership);
    enum class ExtensionLoadEvent {
        None,
        Installed,
        Enabled,
    };
    void did_load_extension(NonnullRefPtr<Extension> const&, ExtensionLoadEvent = ExtensionLoadEvent::None);
    void load_installed_extension(StringView id, String const& error_title, ExtensionLoadEvent);
    ErrorOr<void, String> did_change_private_browsing_allowed(StringView id, ErrorOr<InstalledExtensionChange, String>);
    void clear_site_data_of_forgotten_extensions();

    void update_ui_process_loader_config();

    WebDriverBrowserConnection* webdriver_browser_connection();

    virtual Optional<String> extension_id_for_source(StringView) const override;
    virtual Vector<DevTools::TabDescription> tab_list() const override;
    virtual Vector<DevTools::CSSProperty> css_property_list() const override;
    virtual void navigate_tab(DevTools::TabDescription const&, String const&) const override;
    virtual void reload_tab(DevTools::TabDescription const&, bool) const override;
    virtual void traverse_the_history_by_delta(DevTools::TabDescription const&, int) const override;
    virtual Vector<HTTP::Cookie::Cookie> cookies(DevTools::TabDescription const&) const override;
    virtual ErrorOr<void> set_cookie(DevTools::TabDescription const&, Optional<HTTP::Cookie::Cookie>, HTTP::Cookie::Cookie) const override;
    virtual void delete_cookies(DevTools::TabDescription const&, Vector<HTTP::Cookie::Cookie>) const override;
    virtual void listen_for_host_cookie_changes(DevTools::TabDescription const&, OnHostCookieChange) const override;
    virtual void stop_listening_for_host_cookie_changes(DevTools::TabDescription const&) const override;
    virtual void inspect_storage(DevTools::TabDescription const&, Web::StorageAPI::StorageEndpointType, OnStorageItemsReceived) const override;
    virtual ErrorOr<Optional<String>> set_storage_item(DevTools::TabDescription const&, Web::StorageAPI::StorageEndpointType, String const&, String const&, String const&) const override;
    virtual ErrorOr<Optional<String>> remove_storage_item(DevTools::TabDescription const&, Web::StorageAPI::StorageEndpointType, String const&, String const&) const override;
    virtual ErrorOr<void> clear_storage(DevTools::TabDescription const&, Web::StorageAPI::StorageEndpointType, String const&) const override;
    virtual u64 add_storage_change_listener(DevTools::TabDescription const&, OnStorageChange) const override;
    virtual void remove_storage_change_listener(DevTools::TabDescription const&, u64) const override;
    virtual void inspect_indexed_database_storage(DevTools::TabDescription const&, OnIndexedDBInspectionComplete) const override;
    virtual void inspect_indexed_database_objects(DevTools::TabDescription const&, String const&, Optional<JsonArray>, JsonObject, OnIndexedDBInspectionComplete) const override;
    virtual void delete_indexed_database(DevTools::TabDescription const&, String const&, String const&, OnIndexedDBInspectionComplete) const override;
    virtual void clear_indexed_database_object_store(DevTools::TabDescription const&, String const&, String const&, OnIndexedDBInspectionComplete) const override;
    virtual void delete_indexed_database_record(DevTools::TabDescription const&, String const&, String const&, OnIndexedDBInspectionComplete) const override;
    virtual u64 add_indexed_database_change_listener(DevTools::TabDescription const&, OnIndexedDatabaseChange) const override;
    virtual void remove_indexed_database_change_listener(DevTools::TabDescription const&, u64) const override;
    virtual void inspect_tab(DevTools::TabDescription const&, OnTabInspectionComplete) const override;
    virtual void inspect_accessibility_tree(DevTools::TabDescription const&, OnAccessibilityTreeInspectionComplete) const override;
    virtual void inspect_dom_node(DevTools::TabDescription const&, DOMNodeProperties::Type, Web::UniqueNodeID, Optional<Web::CSS::PseudoElement>, JsonObject options, OnDOMNodePropertiesReceived) const override;
    virtual void clear_inspected_dom_node(DevTools::TabDescription const&) const override;
    virtual void start_node_picker(DevTools::TabDescription const&, OnNodePickerEvent) const override;
    virtual void stop_node_picker(DevTools::TabDescription const&) const override;
    virtual void clear_node_picker(DevTools::TabDescription const&) const override;
    virtual void inspect_grid_layouts(DevTools::TabDescription const&, Web::UniqueNodeID, OnGridLayoutsReceived) const override;
    virtual void inspect_current_grid(DevTools::TabDescription const&, Web::UniqueNodeID, OnCurrentGridReceived) const override;
    virtual void inspect_current_flexbox(DevTools::TabDescription const&, Web::UniqueNodeID, bool, OnCurrentFlexboxReceived) const override;
    virtual void highlight_dom_node(DevTools::TabDescription const&, Web::UniqueNodeID, Optional<Web::CSS::PseudoElement>) const override;
    virtual void clear_highlighted_dom_node(DevTools::TabDescription const&) const override;
    virtual void highlight_flexbox(DevTools::TabDescription const&, Web::UniqueNodeID, JsonValue) const override;
    virtual void clear_flexbox_highlight(DevTools::TabDescription const&, Web::UniqueNodeID) const override;
    virtual void highlight_grid(DevTools::TabDescription const&, Web::UniqueNodeID, JsonValue) const override;
    virtual void clear_grid_highlight(DevTools::TabDescription const&, Web::UniqueNodeID) const override;
    virtual void listen_for_dom_mutations(DevTools::TabDescription const&, OnDOMMutationReceived) const override;
    virtual void stop_listening_for_dom_mutations(DevTools::TabDescription const&) const override;
    virtual void get_dom_node_inner_html(DevTools::TabDescription const&, Web::UniqueNodeID, OnDOMNodeHTMLReceived) const override;
    virtual void get_dom_node_outer_html(DevTools::TabDescription const&, Web::UniqueNodeID, OnDOMNodeHTMLReceived) const override;
    virtual void set_dom_node_outer_html(DevTools::TabDescription const&, Web::UniqueNodeID, String const&, OnDOMNodeEditComplete) const override;
    virtual void set_dom_node_text(DevTools::TabDescription const&, Web::UniqueNodeID, String const&, OnDOMNodeEditComplete) const override;
    virtual void set_dom_node_tag(DevTools::TabDescription const&, Web::UniqueNodeID, Utf16FlyString const&, OnDOMNodeEditComplete) const override;
    virtual void add_dom_node_attributes(DevTools::TabDescription const&, Web::UniqueNodeID, ReadonlySpan<Attribute>, OnDOMNodeEditComplete) const override;
    virtual void replace_dom_node_attribute(DevTools::TabDescription const&, Web::UniqueNodeID, Utf16FlyString const&, ReadonlySpan<Attribute>, OnDOMNodeEditComplete) const override;
    virtual void create_child_element(DevTools::TabDescription const&, Web::UniqueNodeID, OnDOMNodeEditComplete) const override;
    virtual void insert_dom_node_before(DevTools::TabDescription const&, Web::UniqueNodeID, Web::UniqueNodeID, Optional<Web::UniqueNodeID>, OnDOMNodeEditComplete) const override;
    virtual void clone_dom_node(DevTools::TabDescription const&, Web::UniqueNodeID, OnDOMNodeEditComplete) const override;
    virtual void remove_dom_node(DevTools::TabDescription const&, Web::UniqueNodeID, OnDOMNodeEditComplete) const override;
    virtual void retrieve_style_sheets(DevTools::TabDescription const&, OnStyleSheetsReceived) const override;
    virtual void retrieve_style_sheet_source(DevTools::TabDescription const&, Web::CSS::StyleSheetIdentifier const&, OnStyleSheetSourceReceived) const override;
    virtual void retrieve_sources(DevTools::TabDescription const&, OnSourcesReceived) const override;
    virtual void retrieve_source(DevTools::TabDescription const&, Web::HTML::ScriptRegistryIdentifier, OnSourceReceived) const override;
    virtual void listen_for_sources(DevTools::TabDescription const&, OnSourceAvailable) const override;
    virtual void stop_listening_for_sources(DevTools::TabDescription const&) const override;
    virtual void attach_debugger(DevTools::TabDescription const&, OnDebuggerPaused, OnDebuggerResumed) const override;
    virtual void configure_debugger(DevTools::TabDescription const&, DebuggerConfiguration) const override;
    virtual void detach_debugger(DevTools::TabDescription const&) const override;
    virtual void interrupt_debugger(DevTools::TabDescription const&) const override;
    virtual void resume_debugger(DevTools::TabDescription const&, DebuggerResumeMode) const override;
    virtual void update_debugger_blackboxing(DevTools::TabDescription const&, Utf16String, Vector<DebuggerBlackboxRange>, DebuggerBlackboxingOperation) const override;
    virtual void set_debugger_breakpoint(DevTools::TabDescription const&, DebuggerBreakpointLocation, DebuggerBreakpointOptions, OnDebuggerBreakpointOperationComplete) const override;
    virtual void remove_debugger_breakpoint(DevTools::TabDescription const&, DebuggerBreakpointLocation, OnDebuggerBreakpointOperationComplete) const override;
    virtual void retrieve_debugger_environments(DevTools::TabDescription const&, u64 frame_id, OnDebuggerEnvironmentsReceived) const override;
    virtual void evaluate_javascript_in_debugger_frame(DevTools::TabDescription const&, u64 frame_id, String const&, OnDebuggerEvaluationComplete) const override;
    virtual void retrieve_debugger_object_properties(DevTools::TabDescription const&, u64 object_id, DebuggerObjectScope, OnDebuggerObjectPropertiesReceived) const override;
    virtual void retrieve_debugger_source_positions(DevTools::TabDescription const&, Web::HTML::ScriptRegistryIdentifier, OnDebuggerSourcePositionsReceived) const override;
    virtual void complete_console_input(DevTools::TabDescription const&, String const&, OnConsoleInputCompleted) const override;
    virtual void resolve_dom_node_url(DevTools::TabDescription const&, Optional<Web::UniqueNodeID>, String const&, OnResolvedURLReceived) const override;
    virtual void evaluate_javascript(DevTools::TabDescription const&, String const&, OnScriptEvaluationComplete) const override;
    virtual void listen_for_console_messages(DevTools::TabDescription const&, OnConsoleMessage) const override;
    virtual void stop_listening_for_console_messages(DevTools::TabDescription const&) const override;
    virtual void start_sending_console_output(DevTools::TabDescription const&, bool messages, bool errors) const override;
    virtual void listen_for_network_events(DevTools::TabDescription const&, OnNetworkRequestStarted, OnNetworkResponseHeadersReceived, OnNetworkResponseBodyReceived, OnNetworkRequestFinished) const override;
    virtual void stop_listening_for_network_events(DevTools::TabDescription const&) const override;
    virtual void listen_for_navigation_events(DevTools::TabDescription const&, OnNavigationStarted, OnNavigationFinished) const override;
    virtual void stop_listening_for_navigation_events(DevTools::TabDescription const&) const override;
    virtual void listen_for_inspect_element_requests(DevTools::TabDescription const&, OnInspectElementRequest) const override;
    virtual void stop_listening_for_inspect_element_requests(DevTools::TabDescription const&) const override;
    virtual void did_connect_devtools_client(DevTools::TabDescription const&) const override;
    virtual void did_disconnect_devtools_client(DevTools::TabDescription const&) const override;
    virtual void did_close_devtools_connection() override;

    static Application* s_the;

#if defined(LADYBIRD_PGO_GENERATE)
    struct ExitingHelpers {
        ~ExitingHelpers();
        Vector<Core::Process> processes;
    };
    ExitingHelpers m_exiting_helpers;
#endif

    Optional<Profile> m_profile;
    // Another browser may start on the profile as soon as this is destroyed, so everything that writes to the profile is
    // declared after it.
    OwnPtr<BrowserProcess> m_browser_process;
    OwnPtr<Settings> m_settings;
    bool m_should_exit_after_profile_coordination { false };
    bool m_browser_is_unresponsive { false };
    OwnPtr<ApplicationSettingsObserver> m_settings_observer;
    OwnPtr<ApplicationPermissionManagerObserver> m_permission_manager_observer;
    RefPtr<Core::Timer> m_permission_expiry_timer;

    MediaSessionCoordinator m_media_session_coordinator;

    Main::Arguments m_arguments;
    OwnPtr<Core::StatsLog> m_stats_log;
#if defined(AK_OS_LINUX)
    struct HelperExecutable {
        Vector<ByteString> paths;
        Core::Handle handle;
    };
    HashMap<StringView, HelperExecutable> m_helper_executables;
#endif
    BrowserOptions m_browser_options;
    Optional<Core::Process> m_cpu_profiler_process;
    OwnPtr<Core::File> m_cpu_profiler_control_socket;
    bool m_cpu_profiler_claimed { false };
    Vector<int> m_cpu_profiler_signal_handlers;
    Vector<int> m_session_signal_handlers;
    bool m_persists_sessions { false };
    RequestServerOptions m_request_server_options;
    WebContentOptions m_web_content_options;
    OwnPtr<Gfx::FontService> m_font_service;
    JsonValue m_site_compatibility_data;
    Optional<Core::AnonymousBuffer> m_content_blocker_list_buffer;
    // What the lists compile to, which every process that uses the rules maps. Absent where there are no rules.
    Optional<IPC::File> m_compiled_content_blocker_rules;
    u64 m_compiled_content_blocker_rules_size { 0 };
    RefPtr<Core::Timer> m_content_blocker_list_update_timer;
    ByteString m_instance_data_directory;
#if defined(LADYBIRD_HAS_UPDATE_CHECK)
    OwnPtr<UpdateChecker> m_update_checker;
#endif
    struct PendingContentBlockerListUpdate {
        String identifier;
        String name;
        URL::URL url;
        ByteString path;
        ContentBlockerListUpdateTrigger trigger;
        bool may_redirect_to_http { false };
        u8 redirect_count { 0 };
    };
    Vector<ByteString> m_explicit_content_blocker_list_paths;
    ByteString m_content_blocker_lists_directory;
    Vector<PendingContentBlockerListUpdate> m_pending_content_blocker_list_updates;
    Optional<PendingContentBlockerListUpdate> m_active_content_blocker_list_update;
    ByteBuffer m_content_blocker_list_update_payload;
    bool m_content_blocker_list_update_response_ok { false };
    RefPtr<Requests::Request> m_content_blocker_list_update_request;
    bool m_content_blocker_list_update_cancelled { false };
    bool m_content_blocker_list_update_had_success { false };

    OwnPtr<ExtensionRegistry> m_extension_registry;
    // The permission prompt that the user has yet to answer, and the request that it answers.
    struct PendingExtensionPermissionPrompt {
        u64 prompt_id { 0 };
        NonnullRefPtr<Extension> extension;
        NonnullRefPtr<WebContentPage> page;
        ExtensionAPIReply reply;
        String permissions_json;
        // Whether the UI shows it, rather than a test answering it.
        bool is_shown { false };
        // Whether the page is a toolbar popup, which closes as the shown prompt takes the focus.
        bool is_of_popup { false };
        bool outlives_its_page() const { return is_shown && is_of_popup; }
    };
    Vector<PendingExtensionPermissionPrompt> m_pending_extension_permission_prompts;
    u64 m_next_extension_permission_prompt_id { 1 };
    enum class ExtensionPermissionAnswerForTesting : u8 {
        Allow,
        Deny,
        Hold,
    };
    HashMap<String, ExtensionPermissionAnswerForTesting> m_next_extension_permission_answers_for_testing;
    // Answers no to the prompts that wait for an answer and meet the condition, and takes them away.
    void deny_extension_permission_prompts_if(Function<bool(PendingExtensionPermissionPrompt const&)> const&);
    bool extension_permissions_did_change(Extension&, String const& permissions_json, StringView event_name);
    // Uninstall URLs of extensions that stopped for a removal that is not done yet, by extension ID.
    HashMap<String, String> m_uninstall_urls_of_removed_extensions;
    // Whether the extensions that load now do so as the browser starts.
    bool m_loads_extensions_at_start { false };
    bool m_network_prediction_enabled { true };
    bool m_webrtc_may_use_network { true };
    void update_proxy_configuration_set_by_extension();
    Optional<HTTP::ProxyConfiguration> m_proxy_configuration_set_by_extension;
    bool m_proxy_configuration_may_have_changed { false };
    // Whether an extension is unloaded only to load again at once.
    bool m_extension_loads_again { false };
    // The extensions whose background pages wait for start_extension_background_page_for_testing().
    HashTable<String> m_extensions_held_from_start_for_testing;
    // The popup that each tab has open, by the ID of the tab's view.
    ExtensionSidebar* visible_extension_sidebar(u64 window_id) const;
    ExtensionSidebar* extension_sidebar_for_scope(u64 window_id, Optional<u64> tab_id) const;
    HashMap<u64, NonnullOwnPtr<ExtensionSidebar>> m_extension_sidebars;
    HashMap<u64, String> m_extension_sidebars_to_open_on_activation;
    HashMap<u64, NonnullOwnPtr<ExtensionPopup>> m_extension_popups;
    struct ExtensionPopupStateWaiter {
        String state;
        Function<void(String)> on_change;
    };
    HashMap<u64, Vector<ExtensionPopupStateWaiter>> m_extension_popup_state_waiters_for_testing;
    Vector<ByteString> m_extension_directories;
    Vector<ByteString> m_extension_ids_to_forget;

    RefPtr<WebDriverBrowserConnection> m_webdriver_browser_connection;
    bool m_webdriver_browser_connection_failed { false };
    WebDriverSessionConfig m_webdriver_session_config;

    OwnPtr<RequestServerManager> m_request_server_manager;
    OwnPtr<ImageDecoderManager> m_image_decoder_manager;
    RefPtr<CompositorClient> m_compositor_client;
    CompositorContextNesting m_compositor_context_nesting;
    struct PendingWorkerConnection {
        WeakPtr<WebWorkerClient> worker;
        IPC::ChannelEnd<CompositorWebContentServerEndpoint> client;
        IPC::Reply<u64> reply;
    };
    Vector<PendingWorkerConnection> m_workers_awaiting_compositor;
    i32 m_next_web_content_connection_id { 0 };

    struct PendingScreenshot {
        WeakPtr<WebContentClient> client;
        Web::PageId page_id;
        Optional<Web::CompositorContextId> required_context_id;
        Optional<Gfx::IntSize> required_viewport_size;
        Function<void(Optional<Gfx::ShareableBitmap>)> callback;
        // The request to the Compositor, if it was asked already.
        OwnPtr<IPC::ReplyScope> request {};
    };
    void ask_compositor_for_screenshot(Compositing::ScreenshotRequestId, i32 web_content_connection_id);
    void did_take_screenshot(Compositing::ScreenshotRequestId, Optional<Gfx::ShareableBitmap>);
    void fail_screenshots_of_closed_web_content_clients();
    HashMap<Compositing::ScreenshotRequestId, PendingScreenshot> m_pending_screenshots;
    u64 m_next_screenshot_request_id { 1 };

    struct WebDriverScreenshotCommand {
        String name;
        Compositing::ScreenshotRequestId request_id;
        Optional<Optional<Gfx::ShareableBitmap>> screenshot;
        Optional<Web::WebDriver::Response> response;
    };
    void complete_webdriver_screenshot_command_if_answered(u64 command_id);
    HashMap<u64, WebDriverScreenshotCommand> m_webdriver_screenshot_commands;
    u64 m_compositor_generation { 0 };
    RefPtr<CompositorPresentationClient> m_compositor_presentation_client;
    u64 m_compositor_presentation_id { 0 };
    // IDs are never reused, so one from before a Compositor restart names no layer of the new process.
    u64 m_next_remote_layer_id { 1 };
    // The last GPU a Compositor reported, which outlives that Compositor until its replacement reports.
    Optional<CompositorGpuDevice> m_compositor_gpu_device;
    Vector<CompositorGpuDeviceCallback> m_callbacks_awaiting_compositor_gpu_device;

    // What the decoders of a VideoDecoderServer depend on.
    struct VideoDecoderEnvironment {
        CompositorGpuDevice gpu_device;
        ByteString platform_features;

        bool operator==(VideoDecoderEnvironment const&) const = default;
    };
    VideoDecoderEnvironment video_decoder_environment() const;

    struct VideoDecoderCapabilities {
        VideoDecoderEnvironment environment;
        ByteBuffer capabilities;
    };
    // Every MediaServer is told of each change.
    void set_video_decoder_capabilities(Optional<VideoDecoderCapabilities>);
    Optional<VideoDecoderCapabilities> m_video_decoder_capabilities;
    Vector<IPC::Reply<Optional<ByteBuffer>>> m_video_decoder_capabilities_requests;
    bool m_is_querying_video_decoder_capabilities { false };
    RefPtr<Core::Timer> m_video_decoder_capabilities_startup_timer;

    size_t m_compositor_restart_count { 0 };
    Core::AnonymousBuffer m_compositor_crash_note;
    // The child ID of each process that connected to the running Compositor, by connection ID.
    HashMap<u64, u64> m_processes_connected_to_compositor;
    Optional<u64> m_process_named_by_last_compositor_crash;
    CompositorCrashTally m_compositor_crash_tally;
    MonotonicTime m_compositor_launch_time { MonotonicTime::now() };
    AK::Duration m_compositor_stable_uptime { AK::Duration::from_seconds(60) };
    // Set when the Browser ends a Compositor to relaunch it with other features, which does not count as a crash.
    bool m_compositor_relaunch_is_planned { false };
    RefPtr<Core::Timer> m_compositor_relaunch_timer;
    ByteString m_compositor_launched_features;
    bool m_compositor_gpu_painting_enabled { true };

    FeatureOverrides m_feature_overrides;
    HashMap<PlatformFeatures::Feature, String> m_feature_runtime_failures;
    // The facts the decisions were made from, which are the cached ones until the probe reports.
    SystemFacts m_system_facts;
    Optional<PlatformFeatureDecisions> m_platform_feature_decisions;
    OwnPtr<SystemProbeClient> m_system_probe;
    RefPtr<Core::Timer> m_platform_features_startup_timer;
    Vector<Function<void()>> m_callbacks_awaiting_current_platform_features;

    enum class CompositorRecoveryState {
        Idle,
        Queued,
        Recovering,
    };
    CompositorRecoveryState m_compositor_recovery_state { CompositorRecoveryState::Idle };

    Vector<NonnullOwnPtr<ViewImplementation>> m_views_being_unloaded;
    RefPtr<WebContentClient> m_spare_web_content_process;
    // Every WebContent client, from its launch until its process exits. A page keeps no hold on its client.
    HashTable<NonnullRefPtr<WebContentClient>> m_web_content_clients;
    bool m_has_queued_task_to_launch_spare_web_content_process { false };
    u64 m_next_page_or_compositor_context_id { 1 };
    u64 m_next_cross_process_id_namespace { Web::HTML::CrossProcessId::first_renderer_namespace_id };
    Web::HTML::CrossProcessIdAllocator m_ui_process_cross_process_id_allocator { .namespace_id = Web::HTML::CrossProcessId::hub_namespace_id };

    OwnPtr<DownloadStore> m_download_store;
    RefPtr<BrowsingSession> m_default_session;
    WeakPtr<BrowsingSession> m_private_session;
    Vector<WeakPtr<BrowsingSession>> m_replaced_private_sessions;
    HashMap<int, WeakPtr<BrowsingSession>> m_request_server_client_sessions;

    // The RequestServer clients of the UI process itself, which may use the cookies of any site.
    HashTable<int> m_unrestricted_request_server_clients;

    // Has the user asked for the credentials that a RequestServer client requests.
    static void prompt_for_credentials(ViewImplementation&, NonnullRefPtr<BrowsingSession>, Utf16String top_level_site, URL::URL, ByteString realm, IPC::Reply<Optional<u64>>);

    // Whether a RequestServer client may use cookies in the given context for a request for url.
    bool request_server_client_may_use_cookies_in(int client_id, Optional<HTTP::Cookie::PartitionContext> const&) const;

    OwnPtr<Core::GeolocationProvider> m_geolocation_provider;
    OwnPtr<SpellChecker> m_spell_checker;
    OwnPtr<Translator> m_translator;
    OwnPtr<CaptureAuthorizer> m_capture_authorizer;
    OwnPtr<DefaultBrowser> m_default_browser;
    OwnPtr<Core::TimeZoneWatcher> m_time_zone_watcher;
    Optional<Utf16String> m_system_time_zone;

    struct TimeZoneFile {
        ByteString path;
        u64 device { 0 };
        u64 inode { 0 };
        i64 changed_at { 0 };

        bool operator==(TimeZoneFile const&) const = default;
    };
    static Optional<TimeZoneFile> system_time_zone_file();
    Optional<TimeZoneFile> m_system_time_zone_file;

    Core::EventLoop* m_event_loop { nullptr };
#if defined(AK_OS_WINDOWS)
    OwnPtr<IPC::HandleBrokerServer> m_handle_broker_server;
    // NB: This is declared before the processes that write to it, so it prints what they wrote once they are gone.
    OwnPtr<HelperOutputRelay> m_helper_output_relay;
#endif
    OwnPtr<ProcessManager> m_process_manager;
    OwnPtr<TabDiscarder> m_tab_discarder;

    Web::CSS::PreferredColorScheme m_color_scheme { Web::CSS::PreferredColorScheme::Auto };
    Core::AnonymousBuffer m_browser_system_theme;
    Web::CSS::PreferredContrast m_contrast { Web::CSS::PreferredContrast::Auto };
    Web::CSS::PreferredMotion m_motion { Web::CSS::PreferredMotion::Auto };
    String m_user_agent_string;
    Web::NavigatorCompatibilityMode m_navigator_compatibility_mode { Web::default_navigator_compatibility_mode };
    bool m_scripting_enabled { true };
    bool m_blocks_pop_ups { true };
    bool m_shows_line_box_borders { false };
    bool m_shows_caret_hit_test_debug_overlay { false };
    bool m_shows_compositor_layers { false };

    Web::Clipboard::SystemClipboardItem m_clipboard;

    FileDownloader m_file_downloader;

#if defined(AK_OS_MACOS)
    OwnPtr<IPC::MachBootstrapListener> m_mach_port_server;
    IPC::TransportBootstrapMachServer m_transport_bootstrap_server;
    Function<void(NonnullOwnPtr<IPC::Transport>)> m_on_browser_process_transport;
#endif

    OwnPtr<DevTools::DevToolsServer> m_devtools;
    Optional<u16> m_bound_devtools_port;
    OwnPtr<DevTools::FirefoxClient> m_devtools_client;

    mutable HashMap<u64, u64> m_navigation_listener_ids;
};

}

#define WEB_VIEW_APPLICATION(ApplicationType)                                                                                                \
public:                                                                                                                                      \
    template<typename... ApplicationArguments>                                                                                               \
    static ErrorOr<NonnullOwnPtr<ApplicationType>> create(Main::Arguments const& arguments, ApplicationArguments&&... application_arguments) \
    {                                                                                                                                        \
        auto app = adopt_own(*new ApplicationType { forward<ApplicationArguments>(application_arguments)... });                              \
        TRY(app->initialize(arguments));                                                                                                     \
        return app;                                                                                                                          \
    }                                                                                                                                        \
                                                                                                                                             \
    static ApplicationType& the()                                                                                                            \
    {                                                                                                                                        \
        return static_cast<ApplicationType&>(WebView::Application::the());                                                                   \
    }                                                                                                                                        \
                                                                                                                                             \
private:
