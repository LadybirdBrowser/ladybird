/*
 * Copyright (c) 2024, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AtomicRefCounted.h>
#include <AK/ByteString.h>
#include <AK/Function.h>
#include <AK/Optional.h>
#include <AK/Platform.h>
#include <AK/String.h>
#include <AK/Time.h>
#include <LibCore/Forward.h>
#include <LibCore/Platform/ProcessStatistics.h>
#include <LibCore/Process.h>
#include <LibIPC/Reply.h>
#include <LibURL/URL.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/Loader/NavigatorCompatibilityMode.h>
#include <LibWebCommon/Page/PageId.h>
#include <LibWebView/Application.h>
#include <LibWebView/Autocomplete.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CrashReportOutbox.h>
#include <LibWebView/ProcessSnapshot.h>
#include <LibWebView/UpdateCheck.h>
#include <UI/Qt/BrowserWindow.h>
#include <UI/Qt/HubConnection.h>
#include <UI/Qt/UpdateInstaller.h>

#include <QApplication>
#include <QPointer>
#include <QSet>
#include <QString>
#include <QUrl>

class QAction;
class QActionGroup;
class QKeySequence;
class QMenu;
class QMenuBar;
class QMimeData;
class QWidget;

namespace Ladybird {

class WebUIPages;

class BackgroundTabLoader;
class Bookmarks;
class CompositorLayersWindow;
class ExtensionWindow;
class ProcessManagerWindow;
class SoftwareUpdater;
class WebContentView;

struct WindowConfiguration {
    Optional<Web::DevicePixels> x {};
    Optional<Web::DevicePixels> y {};
    Optional<Web::DevicePixels> width {};
    Optional<Web::DevicePixels> height {};
    Optional<bool> maximized {};
    bool allow_scripts_to_close_initial_tabs { false };
};

enum class ShowWindow {
    No,
    Yes,
};

class Application final
    : public WebView::AutocompleteHost
    , public WebView::CrashReportOutboxObserver {
    friend class Bookmarks;
    friend class BookmarksPage;
    friend class RemoteDownloads;
    friend class RemoteView;
    friend class HubConnection;

public:
    AK_ALLOC_WITH_KMALLOC;

    struct BookmarkDialogResult {
        Variant<WebView::BookmarkItem::Bookmark, WebView::BookmarkItem::Folder> data;
        Optional<String> target_folder_id;
    };
    using BookmarkPromise = Core::Promise<BookmarkDialogResult>;
    using ClipboardType = WebView::Application::ClipboardType;

    static ErrorOr<NonnullOwnPtr<Application>> create(Main::Arguments const&, Optional<ByteString> ladybird_binary_path = {});
    static Application& the() { return *s_the; }
    static ErrorOr<ByteString> hub_executable_path();
    static WebView::BrowserOptions const& browser_options() { return s_the->m_browser_options; }

    Optional<u16> devtools_port() const { return m_devtools_port; }
    URL::URL new_bug_report_url() const;
    bool shows_cpu_painting_bar() const { return !m_gpu_painting_enabled && !m_cpu_painting_bar_dismissed; }
    void dismiss_cpu_painting_bar();
    bool has_translator() const;
    WebView::CaptureAuthorizer* capture_authorizer() { return m_capture_authorizer.ptr(); }
    WebView::DefaultBrowser* default_browser() { return m_default_browser.ptr(); }
    // The status to exit with right away, if the browser has nothing for this process to do.
    Optional<int> exit_status_if_done() const;
    ErrorOr<int> execute();

    Function<void(Vector<URL::URL> const&)> on_new_tab;
    Function<void(Vector<URL::URL> const&, WebView::IsPrivate)> on_new_window;
    static WebView::Settings& settings() { return *s_the->m_settings; }
    // Windows can be shown before the settings are known, as the one that asks about an unresponsive browser.
    static bool has_settings() { return s_the && s_the->m_settings; }
    static Bookmarks& bookmarks() { return *s_the->m_bookmarks; }
    static BackgroundTabLoader& background_tab_loader();
    static WebView::BookmarkStore& bookmark_store() { return *s_the->m_bookmark_store; }

    // The windows and tabs of each kind of window, which this run keeps for the next one unless they are private.
    static SessionStore& session_store(WebView::IsPrivate);

    // Browsing history and the favicons it, the bookmarks and the open tabs show. Private windows keep no history.
    static WebView::HistoryStore& history_store() { return *s_the->m_history_store; }
    static WebView::FaviconStore& favicon_store(WebView::IsPrivate);
    void remove_unreferenced_favicons(HashTable<String> referenced_hashes);

    // The location bars make their suggestions from the history, and from the search engine through the Hub.
    virtual WebView::AutocompleteService& autocomplete_service() override { return *m_autocomplete_service; }
    // Whether the omnibox thread reads the history that the UI keeps, which it does only when the history is persisted.
    virtual WebView::Settings& autocomplete_settings() override { return *m_settings; }
    virtual Function<void()> fetch_remote_suggestions(WebView::SearchEngine const&, String const& query, WebView::IsPrivate, Function<void(RemoteResponse)>) override;

    static WebUIPages& web_ui_pages() { return *s_the->m_web_ui_pages; }
    String const& command_line() const { return m_command_line; }

    virtual ~Application() override;

    Function<void(URL::URL)> on_open_file;
    Function<void(URL::URL const&, WebView::ExternalURLHandlerCallback)> external_url_handler_resolver_for_testing;

    // A page's initial navigation, when there is one, starts in place of the first initial URL.
    BrowserWindow& new_window(Vector<URL::URL> const& initial_urls, WindowConfiguration const& = {}, BrowserWindow::IsPopupWindow is_popup_window = BrowserWindow::IsPopupWindow::No, WebView::IsPrivate = WebView::IsPrivate::No, Optional<u64> hub_view_id = {}, ShowWindow = ShowWindow::Yes, Optional<Web::HTML::PreparedNavigationDescriptor> initial_navigation = {}, Function<void(BrowserWindow&)> const& arrange = {});
    WindowConfiguration configuration_for_new_window() const;
    void open_view_in_new_tab(u64 view_id, Optional<u64> source_view_id, WebView::IsPrivate, Web::HTML::ActivateTab);
    static HubWindow* window_with_hub_key(u64 key);
    // Does a request of extensions for the tabs and windows, and answers it once it did, after the windows that changed
    // reported to the Hub.
    void do_window_request(WebView::WindowRequest const&, Function<void(Optional<String> error, Optional<u64> window_key)> on_done);

    // Opens the windows startup recovery kept open, and returns the frontmost one, if any.
    BrowserWindow* restore_previous_session(WindowConfiguration const& frontmost_window_configuration);
    // After the last run ended unexpectedly, offers to restore the tabs it left open that didn't come back by themselves.
    void offer_to_restore_unexpectedly_closed_tabs();
    void open_startup_tabs(BrowserWindow&, Vector<URL::URL> const&);
    SessionLaunchPolicy launch_restore_policy() const;

    void open_new_tab();
    BrowserWindow& open_new_window(WebView::IsPrivate);
    enum class ReopenClosedWindow {
        InNewWindow,
        InTargetWindow,
    };
    // Reopens the given closed tab or window, or else the one closed most recently, and gives the tab that it activated.
    Tab* reopen_recently_closed_tab(BrowserWindow* target_window, Optional<SessionWindowId> = {}, ReopenClosedWindow = ReopenClosedWindow::InNewWindow);
    struct RestoredSession {
        u64 tab_id { 0 };
        Optional<u64> window_key {};
    };
    Optional<RestoredSession> reopen_closed_session_for_extension(RecentlyClosedSessionUnit const&);
    void open_file();
    static void choose_file_to_open(QWidget*, WebView::IsPrivate, Function<void(URL::URL)> on_chosen);
    // A picker goes away with its parent, unanswered.
    static void show_open_file_picker(QWidget* parent, QString const& title, QString const& name_filter, WebView::IsPrivate, Function<void(QUrl const&)> on_chosen);
    static void remember_open_file(QString const& path, WebView::IsPrivate);

    void restart_private_browsing_session();
    void focus_location_editor();
    void show_process_manager();
    void set_shows_compositor_layers(bool);
    // Asks every window's pages if they may unload, one window at a time. Once all of them agree, it confirms stopping
    // the downloads and quits; if a page refuses or the downloads are kept, the quit is canceled and no window closes.
    void quit();
    bool is_quit_in_progress() const { return m_quit_in_progress; }
    struct RestartCommand {
        ByteString executable;
        Vector<ByteString> arguments;
        Optional<Core::Process> hub;
        bool relaunched_by_updater { false };
        Optional<RunningUpdateInstaller> installer;

        ErrorOr<void> run();
    };
    Function<bool()> is_active = [] { return QGuiApplication::applicationState() == Qt::ApplicationActive; };
    Function<void(QWidget&)> alert = [](QWidget& window) { QApplication::alert(&window); };
    ErrorOr<RunningUpdateInstaller> (*run_update_installer)(ByteString const&, StringView) = RunningUpdateInstaller::start;
    void offer_restart_after_update(WebView::UpdateCheckTrigger);
    Optional<QString> update_button_label() const;
    bool is_update_button_enabled() const { return m_restart != Restart::ByInstaller; }
    void show_update_popover(BrowserWindow&);
    void restart();
    Optional<RestartCommand> take_restart_command();
    bool is_finishing_quit() const { return m_quit_is_finishing; }
    bool is_deciding_on_downloads() const { return m_download_prompt; }
    void last_page_closed_during_download_prompt(Function<void()> on_cancel) { m_download_prompt->on_cancel = move(on_cancel); }
    Function<void()> prepare_to_stop_active_downloads(HubWindow* = nullptr);

    void update_feedback_buttons();
    void report_active_view() const;

    BrowserWindow& active_window() const { return *m_active_window; }
    void set_active_window(BrowserWindow&);
    BrowserWindow* active_window_if_any() const { return m_active_window; }
    BrowserWindow* non_private_window_if_any() const;

#if defined(LADYBIRD_HAS_SPARKLE)
    SoftwareUpdater* software_updater() { return m_software_updater.ptr(); }
#endif

    // The page that the user looks at, in the current tab of the active window, or in a window of an extension.
    WebContentView* active_view() const;
    // The window that shows the view in one of its tabs, if any.
    BrowserWindow* window_of_view(u64 view_id) const;

    // Runs the browser's shortcut for a key that the page in a view got first and left to the browser. The document is
    // the one that the view showed as the key was pressed.
    void run_shortcut_after_page(WebContentView&, QKeyEvent&, Optional<Web::HTML::CrossProcessId> document_id);
    struct ShortcutAfterPage {
        int event_loop_level { 0 };
        WebContentView* view { nullptr };
        Web::HTML::CrossProcessId document_id;
    };
    Optional<ShortcutAfterPage const&> shortcut_after_page() const;

    // The current tab of the active window, or the tab that the window of developer tools that the user is in inspects.
    Tab* active_tab() const;
    // Brings the inspected tab to the front for a command that is about its window, if the user is in a window of developer
    // tools.
    void leave_devtools_window() const;
    // Whether the page in the view says which of the application's actions are enabled.
    bool actions_follow_view(RemoteView const&) const;
    void update_reopen_recently_closed_actions() const;
    void update_actions_for_active_view() const;
    void update_vertical_tabs_action() const;

    enum class ForBrowserWindow : u8 {
        No,
        Yes,
    };
    QMenuBar* create_application_menu_bar(ForBrowserWindow);
    void add_global_application_actions(QWidget& parent);
    QSet<QKeySequence> shortcuts_for_window(QWidget const& window) const;
    void add_extension_window_actions(QWidget& parent);
    void add_devtools_window_actions(QWidget& parent);

    QMenu* bookmarks_menu() const { return m_bookmarks_menu; }
    QMenu* history_menu() const { return m_history_menu; }
    QMenu* inspect_menu() const { return m_inspect_menu; }
    QMenu* debug_menu() const { return m_debug_menu; }
    QMenu* help_menu() const { return m_help_menu; }

    QAction* new_tab_action() const { return m_new_tab_action; }
    QAction* new_window_action() const { return m_new_window_action; }
    QAction* new_private_window_action() const { return m_new_private_window_action; }
    QAction* reopen_recently_closed_tab_action() const { return m_reopen_recently_closed_tab_action; }
    QAction* search_tabs_action() const { return m_search_tabs_action; }

    QAction* open_settings_action() const { return m_open_settings_action; }
    QAction* open_downloads_action() const { return m_open_downloads_action; }
    QAction* open_extensions_action() const { return m_open_extensions_action; }
    QAction* view_source_action() const { return m_view_source_action; }

    QAction* navigate_back_action() const { return m_navigate_back_action; }
    QAction* navigate_forward_action() const { return m_navigate_forward_action; }
    QAction* navigate_home_action() const { return m_navigate_home_action; }
    QAction* reload_action() const { return m_reload_action; }
    QAction* reload_bypassing_cache_action() const { return m_reload_bypassing_cache_action; }

    QAction* find_in_page_action() const { return m_find_in_page_action; }

    QAction* zoom_in_action() const { return m_zoom_in_action; }
    QAction* zoom_out_action() const { return m_zoom_out_action; }
    QAction* reset_zoom_action() const { return m_reset_zoom_action; }

    QAction* cut_selection_action() const { return m_cut_selection_action; }
    QAction* copy_selection_action() const { return m_copy_selection_action; }
    QAction* paste_action() const { return m_paste_action; }
    QAction* paste_and_match_style_action() const { return m_paste_and_match_style_action; }
    QAction* select_all_action() const { return m_select_all_action; }

    QAction* report_website_issue_action() const { return m_report_website_issue_action; }
    QAction* quit_action() const { return m_quit_action; }

    void set_clipboard_text(String, ClipboardType = ClipboardType::Text);
    void insert_clipboard_item(Web::Clipboard::SystemClipboardItem);
    bool supports_private_browsing_windows() const { return true; }

private:
    class ActionSettingsObserver;

    explicit Application();

    void present_window(BrowserWindow&, WindowConfiguration const&, ShowWindow, RestoredSessionWindow const* = nullptr);
    ExtensionWindow& open_extension_window(URL::URL const&, String const& extension_name, WindowConfiguration const&);

    // The page settings the Hub had in effect when this process started.
    struct PageOptions {
        String user_agent;
        Web::NavigatorCompatibilityMode navigator_compatibility_mode;
        bool scripting_enabled { false };
        bool blocks_pop_ups { false };
        bool devtools_enabled { false };
    };
    void initialize_platform_actions(PageOptions const&);
    void for_each_application_shortcut(Function<void(QAction*, QList<QKeySequence> const&)> const&) const;
    Vector<String> browser_shortcuts() const;
    void create_application_actions(PageOptions const&);
    void create_view_actions();
    void create_history_actions();
    void create_debug_actions(PageOptions const&);
    void create_help_actions();
    void update_page_snapshot_menu();

    void update_review_crash_reports_action();
    void update_allow_remote_debugging_action(bool enabled);
    void update_website_color_scheme_actions();

    void ask_next_window_to_close_for_private_session_restart();
    void finish_private_session_restart();
    void cancel_private_session_restart();

    void ask_next_window_to_close_for_quit();
    bool ask_windows_yet_to_agree_to_quit(bool recheck_documents = false);
    void finish_quit();
    void cancel_quit();

    void will_create_event_loop(Main::Arguments&);
    void did_create_event_loop(Core::EventLoop&);

    Optional<String> ui_font_family() const;
    Web::CSS::PreferredColorScheme interface_color_scheme() const;
    void show_bookmark_popover();
    Optional<String> system_font_family() const;

    OwnPtr<WebView::NotificationBackend> create_notification_backend();
    WebView::NotificationBackend& notification_backend();
    OwnPtr<WebView::MediaSessionPlatformBackend> create_media_session_platform_backend();
    WebView::MediaSessionPlatformBackend* media_session_platform_backend();
    void focus_view_from_notification(u64 view_id);
    void open_url_in_new_tab_from_notification(URL::URL const&, Optional<u64> view_id, WebView::IsPrivate);

    bool supports_picture_in_picture() const { return true; }
    void open_picture_in_picture_window(u64 view_id, u64 owner_view_id, Gfx::IntSize video_size);
    void hide_picture_in_picture_window(u64 view_id);
    void set_picture_in_picture_video_size(u64 view_id, Gfx::IntSize);
    void close_picture_in_picture_window(u64 view_id);

    Vector<WebView::BookmarkItem::Bookmark> bookmarks_for_all_tabs_in_active_window() const;
    Tab* activate_tab_with_url(URL::URL const&, URL::ExcludeFragment) const;
    void activate_or_open_tab_with_url(URL::URL const&);

    struct NewTabTarget {
        BrowserWindow* window;
        Tab* opener;
    };
    NewTabTarget target_for_new_tab(Optional<u64> source_view_id, WebView::IsPrivate) const;
    void open_url_in_new_tab(URL::URL const&, Web::HTML::ActivateTab, Optional<u64> source_view_id, WebView::IsPrivate) const;
    void open_urls_in_new_tabs(ReadonlySpan<URL::URL>) const;
    void open_url_in_new_window(URL::URL const&, WebView::IsPrivate);
    void open_navigation_in_new_tab(Web::HTML::PreparedNavigationDescriptor, Web::HTML::ActivateTab, Optional<u64> source_view_id, WebView::IsPrivate) const;
    void open_navigation_in_new_window(Web::HTML::PreparedNavigationDescriptor, WebView::IsPrivate);

    virtual void resolve_external_url_handler(URL::URL const&, WebView::ExternalURLHandlerCallback) const override;
    void resolve_external_url_handler_for_hub(URL::URL const&, IPC::Reply<Optional<u64>, String, bool>);
    void launch_external_url(u64 handler_id, URL::URL const&, IPC::Reply<bool>);
    void release_external_url_handler(u64 handler_id);

    void ask_user_for_download_path(ByteString const& file, IPC::Reply<Optional<ByteString>> reply) const;
    void display_download_confirmation_dialog(StringView download_name, ByteString const& path) const;
    void display_error_dialog(StringView error_message) const;
    void display_openssl_mismatch(String const& curl_openssl_version, String const& linked_openssl_version);
    void show_openssl_mismatch_card(BrowserWindow&);
#if defined(LADYBIRD_HAS_UPDATE_CHECK)
    void display_update_check_result(WebView::UpdateCheckResult::Kind, Optional<String> const& version, Optional<URL::URL> const& release_notes, WebView::InstallMethod, bool has_artifact, WebView::UpdateCheckTrigger);
    void finish_update_download(String const& version, WebView::UpdateDownloadResult, ByteString path);
#endif
    void open_file(String const& path) const;

    virtual void crash_reports_changed() override;

    bool supports_clipboard_type(ClipboardType) const;
    Utf16String clipboard_text(ClipboardType) const;

    Web::Clipboard::SystemClipboardItem clipboard_item() const;

    bool supports_system_menu_bar() const;
    bool supports_vertical_tabs() const { return true; }
    bool supports_client_side_window_decorations() const
    {
#if defined(AK_OS_MACOS) || defined(AK_OS_WINDOWS)
        return false;
#else
        return true;
#endif
    }

    bool platform_reports_scroll_momentum() const;
    bool platform_scrolls_elastically() const;
    bool platform_scrollbar_track_press_jumps() const;
    bool platform_scrollbars_always_shown() const;
    bool platform_prefers_reduced_motion() const;
    bool platform_prefers_more_contrast() const;
    Vector<String> platform_preferred_languages() const;
    Optional<Gfx::GpuDeviceIdentity> platform_presentation_gpu_device() const;
    Optional<Gfx::DrmRenderNode> platform_presentation_render_node() const;
    Vector<u64> platform_presentation_drm_format_modifiers() const;

    void update_tabs_display() const;

    void rebuild_bookmarks_menu() const;
    void show_bookmark_context_menu(Gfx::IntPoint, Optional<WebView::BookmarkItem const&>, Optional<String const&> target_folder_id, Optional<String const&> parent_folder_id);
    void show_bookmark_context_menu_for_items(Gfx::IntPoint, ReadonlySpan<String> item_ids, Function<void()> on_move, Function<void()> on_delete);
    NonnullRefPtr<BookmarkPromise> display_add_bookmark_dialog(Optional<String const&> target_folder_id = {}) const;
    NonnullRefPtr<BookmarkPromise> display_edit_bookmark_dialog(WebView::BookmarkItem const& current_bookmark, Optional<String const&> parent_folder_id) const;
    NonnullRefPtr<BookmarkPromise> display_add_bookmark_folder_dialog(Optional<String const&> default_title = {}, Optional<String const&> target_folder_id = {}) const;
    NonnullRefPtr<BookmarkPromise> display_edit_bookmark_folder_dialog(WebView::BookmarkItem const& current_folder, Optional<String const&> parent_folder_id) const;

    void did_enable_devtools(u16 port);
    void did_disable_devtools();
    void did_change_gpu_painting(bool enabled);
    void update_cpu_painting_bars() const;
    void on_recently_closed_entries_changed() const;
    bool clear_history_since(UnixDateTime);
    void create_session_store(ByteString const& data_directory, bool persists_sessions);
    void create_history_store(ByteString const& data_directory, bool uses_sql_database);
    void quit_for_signal();

    static Application* s_the;

    String m_command_line;
    Optional<u16> m_devtools_port;
    bool m_gpu_painting_enabled { true };
    bool m_cpu_painting_bar_dismissed { false };

    ErrorOr<void> connect_to_hub(Main::Arguments const&);
    Hub::UIInfo current_ui_info() const;
    Vector<WebView::ProcessSnapshot> process_snapshots();

    // NB: QApplication holds on to these by reference, so they must live as long as it does.
    Main::Arguments m_arguments_for_qt;

    Core::EventLoop* m_event_loop { nullptr };
    WebView::BrowserOptions m_browser_options;
    Optional<int> m_exit_status_if_done;
    Core::Platform::ProcessStatistics m_ui_process_statistics;
    // What this process used when it was last measured off the main thread. Only the main thread reads or writes
    // its members.
    struct MemoryInUse : public AtomicRefCounted<MemoryInUse> {
        Optional<u64> bytes;
        Optional<MonotonicTime> measured_at;
        bool is_pending { false };
    };
    NonnullRefPtr<MemoryInUse> m_ui_memory_in_use { make_ref_counted<MemoryInUse>() };
#if defined(AK_OS_MACOS)
    OwnPtr<Core::TimeZoneWatcher> m_time_zone_watcher;
#endif
    WebView::Translator* translator() { return m_translator.ptr(); }
    WebView::SpellChecker* spell_checker() { return m_spell_checker.ptr(); }

    OwnPtr<WebView::Translator> m_translator;
    OwnPtr<WebView::SpellChecker> m_spell_checker;
    OwnPtr<WebView::CaptureAuthorizer> m_capture_authorizer;
    OwnPtr<WebView::DefaultBrowser> m_default_browser;
    OwnPtr<WebView::Settings> m_settings;
#if defined(LADYBIRD_HAS_SPARKLE)
    OwnPtr<SoftwareUpdater> m_software_updater;
#endif
    OwnPtr<SessionStore> m_session_store;
    OwnPtr<SessionStore> m_private_session_store;
    OwnPtr<WebView::FaviconStore> m_favicon_store;
    OwnPtr<WebView::FaviconStore> m_private_favicon_store;
    OwnPtr<WebView::BookmarkStore> m_bookmark_store;
    OwnPtr<WebView::HistoryStore> m_history_store;
    OwnPtr<WebView::AutocompleteService> m_autocomplete_service;
    bool m_should_remove_unreferenced_favicons { false };
    Vector<int> m_session_signal_handlers;
    OwnPtr<Bookmarks> m_bookmarks;
    OwnPtr<BackgroundTabLoader> m_background_tab_loader;
    // NB: Declared after the stores and the bookmarks, so the pages that show them are gone first.
    OwnPtr<WebUIPages> m_web_ui_pages;
    RefPtr<HubConnection> m_hub_connection;
    OwnPtr<QApplication> m_application;

    // A widget owns the application menus and actions, including while no browser window is open.
    OwnPtr<QWidget> m_application_menu_owner;
    OwnPtr<ActionSettingsObserver> m_action_settings_observer;

    QMenu* m_bookmarks_menu { nullptr };
    QMenu* m_history_menu { nullptr };
    QMenu* m_inspect_menu { nullptr };
    QMenu* m_debug_menu { nullptr };
    QMenu* m_page_snapshot_menu { nullptr };
    QMenu* m_help_menu { nullptr };

    QAction* m_new_tab_action { nullptr };
    QAction* m_new_window_action { nullptr };
    QAction* m_new_private_window_action { nullptr };
    QAction* m_reopen_recently_closed_tab_action { nullptr };
    QAction* m_close_current_tab_action { nullptr };
    QAction* m_close_current_window_action { nullptr };

    QAction* m_open_next_tab_action { nullptr };
    QAction* m_open_previous_tab_action { nullptr };
    QAction* m_search_tabs_action { nullptr };

    QAction* m_open_file_action { nullptr };
    QAction* m_open_settings_action { nullptr };
    QAction* m_open_downloads_action { nullptr };
    QAction* m_open_extensions_action { nullptr };
    QAction* m_history_action { nullptr };
    QAction* m_clear_data_action { nullptr };

    QAction* m_navigate_back_action { nullptr };
    QAction* m_navigate_forward_action { nullptr };
    QAction* m_navigate_home_action { nullptr };
    QAction* m_reload_action { nullptr };
    QAction* m_reload_bypassing_cache_action { nullptr };
    QAction* m_stop_action { nullptr };

    QAction* m_focus_location_action { nullptr };
    QAction* m_move_focus_action { nullptr };

    QAction* m_toggle_sidebar_action { nullptr };
    QAction* m_toggle_menu_bar_action { nullptr };

    QAction* m_find_in_page_action { nullptr };
    QAction* m_find_next_action { nullptr };
    QAction* m_find_previous_action { nullptr };

    QAction* m_zoom_in_action { nullptr };
    QAction* m_zoom_out_action { nullptr };
    QAction* m_reset_zoom_action { nullptr };

    QAction* m_undo_action { nullptr };
    QAction* m_redo_action { nullptr };
    QAction* m_cut_selection_action { nullptr };
    QAction* m_copy_selection_action { nullptr };
    QAction* m_paste_action { nullptr };
    QAction* m_paste_and_match_style_action { nullptr };
    QAction* m_select_all_action { nullptr };

    QAction* m_view_source_action { nullptr };
    QAction* m_toggle_developer_tools_action { nullptr };
    QAction* m_select_element_action { nullptr };
    QAction* m_toggle_console_action { nullptr };
    QAction* m_allow_remote_debugging_action { nullptr };
    QAction* m_open_task_manager_action { nullptr };

    QAction* m_show_compositor_layers_action { nullptr };
    QAction* m_show_tab_performance_monitor_action { nullptr };

    QAction* m_report_website_issue_action { nullptr };
    QAction* m_review_crash_reports_action { nullptr };

    QAction* m_quit_action { nullptr };

    QActionGroup* m_color_scheme_actions { nullptr };
    QActionGroup* m_contrast_actions { nullptr };
    QActionGroup* m_motion_actions { nullptr };

    HashMap<u64, NonnullOwnPtr<WebView::PictureInPictureWindow>> m_picture_in_picture_windows;
    OwnPtr<WebView::NotificationBackend> m_notification_backend;
    OwnPtr<WebView::MediaSessionPlatformBackend> m_media_session_platform_backend;
    bool m_media_session_platform_backend_is_unavailable { false };
    HashMap<u64, NonnullRefPtr<WebView::ExternalURLHandler>> m_external_url_handlers;
    u64 m_next_external_url_handler_id { 1 };
    BrowserWindow* m_active_window { nullptr };
    Optional<ShortcutAfterPage> m_shortcut_after_page;
    OwnPtr<ProcessManagerWindow> m_process_manager_window;
    OwnPtr<CompositorLayersWindow> m_compositor_layers_window;
    QPointer<WebContentView> m_view_picking_compositor_layer;

    bool m_private_session_restart_in_progress { false };
    struct DownloadPrompt {
        Function<void()> on_cancel;
    };
    DownloadPrompt* m_download_prompt { nullptr };
    bool m_quit_in_progress { false };
    bool m_quit_is_finishing { false };
    Vector<QPointer<QWidget>> m_windows_awaiting_quit_preflight;
    Function<void()> m_stop_downloads_for_quit;

#if defined(AK_OS_LINUX)
    void watch_for_replaced_installation();
    RefPtr<Core::FileWatcher> m_installation_watcher;
#endif
    enum class Restart : u8 {
        None,
        ByLadybird,
        ByUpdater,
        ByInstaller,
    };
    Restart m_restart { Restart::None };
    bool m_installation_replaced { false };

    struct UpdateOffer {
        enum class Kind : u8 {
            UpdateAvailable,
            DownloadingUpdate,
            RestartToInstallUpdate,
            RestartAfterUpdate,
        };
        Kind kind { Kind::UpdateAvailable };
        String version;
        Optional<URL::URL> release_notes;
        WebView::InstallMethod install_method { WebView::InstallMethod::Manual };
        bool has_artifact { false };
        bool is_debug { false };
        ByteString artifact_path {};
    };
    void set_update_offer(Optional<UpdateOffer>);
    void update_update_buttons();
    void show_automatic_update_offer();
    static MessagePopover::Action go_to_downloads_action();
#if defined(LADYBIRD_HAS_UPDATE_CHECK)
    void download_update();
#endif
    void restart_to_install_update();
    void start_update_installer();
    void wait_for_update_installer(MonotonicTime deadline);
    void cancel_update_installation(StringView reason);
    Optional<UpdateOffer> m_update_offer;
    bool m_profile_is_temporary { false };
    RestartCommand m_restart_command;

    struct OpenSSLMismatch {
        String curl_openssl_version;
        String linked_openssl_version;
    };
    // Kept until a window shows it: on macOS, the last window can close while the system probe is still running.
    Optional<OpenSSLMismatch> m_openssl_mismatch_awaiting_window;
};

Web::Clipboard::SystemClipboardItem clipboard_item_from_mime_data(QMimeData const&);

}
