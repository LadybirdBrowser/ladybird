/*
 * Copyright (c) 2025-2026, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Array.h>
#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/Noncopyable.h>
#include <AK/Optional.h>
#include <AK/Platform.h>
#include <AK/WeakPtr.h>
#include <AK/Weakable.h>
#include <LibGfx/Point.h>
#include <LibGfx/Size.h>
#include <LibHTTP/Cache/DiskCacheSettings.h>
#include <LibURL/URL.h>
#include <LibWebCommon/HTML/AutoplayPolicy.h>
#include <LibWebCommon/Permissions/Permissions.h>
#include <LibWebCommon/WebView/BrowsingBehavior.h>
#include <LibWebView/Forward.h>
#include <LibWebView/Options.h>
#include <LibWebView/SearchEngine.h>

namespace WebView::FFI {

struct Settings;
struct SettingsChange;
struct SettingsChanges;
struct SettingsValues;

}

namespace WebView {

struct WindowSettings {
    Optional<Gfx::IntPoint> position;
    Gfx::IntSize size { 1200, 900 };
    bool maximized { false };
};

enum class ShowBookmarksBar : u8 {
    Always,
    Never,
    OnHover,
    OnNewTabPage,
};

// Whether something follows the system's light or dark appearance, or always uses one of them.
enum class ThemePreference : u8 {
    System,
    Light,
    Dark,
};

// The colors of the browser's own tabs, toolbars and menus. Each theme is made from one or two base colors.
enum class ColorTheme : u8 {
    Neutral,
    Harbor,
    Glacier,
    Lagoon,
    Moss,
    Saffron,
    Copper,
    Cherry,
    Blossom,
    Lavender,
};

struct Appearance {
    bool show_all_tabs_button { false };
    bool show_sidebar_button { true };
    bool show_home_button { false };
    bool show_menu_bar { false };
#if defined(AK_OS_MACOS)
    bool always_show_scrollbars { false };
#else
    bool always_show_scrollbars { true };
#endif
    ShowBookmarksBar show_bookmarks_bar { ShowBookmarksBar::Never };
    ThemePreference interface_theme { ThemePreference::System };
    ThemePreference website_color_scheme { ThemePreference::System };
    ColorTheme color_theme { ColorTheme::Neutral };
};

struct ContentSettings {
    double default_zoom_level_factor { 1.0 };
    HashMap<String, double> zoom_per_host;

    bool enable_force_dark { false };
    HashMap<String, bool> force_dark_per_host;
};

// Which tabs may share a WebContent process. Sharing one uses less memory, but a crash then takes all its tabs down.
enum class TabProcesses : u8 {
    PerTab,
    PerOrigin,
    PerSite,
};

enum class VerticalTabsPosition : u8 {
    Left,
    Right,
};

// The side of the page that the developer tools are docked to.
enum class DevToolsSide : u8 {
    Right,
    Bottom,
    Left,
};

enum class HorizontalTabMinWidthPreset : u8 {
    Small,
    Medium,
    Large,
};

struct TabSettings {
    HorizontalTabMinWidthPreset horizontal_tab_min_width_preset { HorizontalTabMinWidthPreset::Small };
    bool vertical_tabs_enabled { false };
    bool vertical_tabs_expanded { true };
    bool vertical_tabs_expand_on_hover { false };
    VerticalTabsPosition vertical_tabs_position { VerticalTabsPosition::Left };
    // With vertical tabs, the open sidebar also holds the navigation buttons, the address field and the toolbar's other
    // buttons, and there is no toolbar row. The sidebar is then always on the left. Collapsed, it leaves nothing in the
    // window but the page, and shows over the page while the pointer is at the window's edge.
    bool everything_in_sidebar { false };
    Optional<u16> vertical_tabs_expanded_width;
    Optional<u16> extension_side_panel_width;
    DevToolsSide devtools_side { DevToolsSide::Bottom };
    // The side is then where the developer tools go back to.
    bool devtools_in_window { false };
    Optional<u16> devtools_width;
    Optional<u16> devtools_height;
    // A tab that was hidden for this many minutes is discarded, unless it does something the user would notice. Zero
    // means that tabs are kept however long they are hidden.
    u32 discard_hidden_tabs_after_minutes { 120 };
    TabProcesses tab_processes { TabProcesses::PerOrigin };
    // A WebContent process is launched ahead of time, so the next new tab opens faster. The waiting process uses memory.
    bool keep_spare_web_content_process { false };
};

struct SearchEngineSettings {
    Optional<SearchEngine> engine;
    bool suggestions { false };
};

template<typename Policy, Policy default_policy>
struct SiteSetting {
    Policy policy { default_policy };
    OrderedHashMap<String, Policy> site_filters;
};

using AutoplaySiteSetting = SiteSetting<Web::HTML::AutoplayPolicy, Web::HTML::AutoplayPolicy::BlockAudio>;

enum class PermissionPolicy : u8 {
    Ask,
    Block,
};

enum class GlobalPrivacyControl {
    No,
    Yes,
};

enum class CrashReportSending {
    AskMe,
    NeverSend,
};

struct ContentBlockerList {
    String identifier;
    String name;
    Optional<URL::URL> url;
    bool enabled { true };
};

enum class ConfigVariableID : u8 {
    ShowWebContentProcessIDInTabTitle,
    ShowAdvancedDebugMenu,
    ShowTabPerformanceMonitor,
    ShowFeedbackButton,
    UseClientSideWindowDecorations,
    VerticalTabsHoverExpandDelay,
    VerticalTabsHoverCollapseDelay,
    VerticalTabsHoverExpandAnimationDuration,
    MaximumDiskCacheSize,
    MaximumConnectionsPerDownload,
    SplitDownloadsWithoutValidators,
    RestartStalledConnections,
    DisableHighDynamicRangeSurfaces,
    AllowUnsignedExtensions,
    OfferToTrustSelfSignedCertificates,
    OfferToTrustInvalidCertificates,
    // Only has an effect on macOS.
    IgnorePointerInBackgroundWindows,
    // Only has an effect in builds that check for updates.
    UpdateCheckInterval,

    Count,
};

class WEBVIEW_API SettingsObserver {
public:
    explicit SettingsObserver();
    explicit SettingsObserver(Settings&);
    virtual ~SettingsObserver();

    // Calls the function below for each thing that changed.
    virtual void settings_changed(FFI::SettingsChanges const&);

    virtual void new_tab_page_url_changed() { }
    virtual void restore_previous_session_changed() { }
    virtual void languages_changed() { }
    virtual void appearance_changed() { }
    virtual void content_settings_changed() { }
    virtual void tab_settings_changed() { }
    virtual void browsing_behavior_changed() { }
    virtual void search_engine_settings_changed() { }
    virtual void autoplay_settings_changed() { }
    virtual void permission_settings_changed(Web::Permissions::PermissionName) { }
    virtual void global_privacy_control_changed() { }
    virtual void crash_report_sending_changed() { }
    virtual void dns_settings_changed() { }
    virtual void config_variable_changed(ConfigVariableID) { }
    virtual void background_networking_settings_changed() { }
    virtual void content_blocker_settings_changed() { }
    virtual void save_failure_changed() { }

private:
    WeakPtr<Settings> m_settings;
};

// The settings of the browser. This is what the browser reads of them. The settings themselves are in Rust.
class WEBVIEW_API Settings : public Weakable<Settings> {
    AK_MAKE_NONCOPYABLE(Settings);
    AK_MAKE_NONMOVABLE(Settings);

public:
    AK_ALLOC_WITH_KMALLOC;

    // The platform's languages stand in for the user's list until the settings file carries one.
    static Settings create(ByteString const& settings_path, Vector<String> const& platform_languages = {});

    // Settings that live in another process, and are never read from or written to a file here.
    static Settings create_from_json(StringView);

    ~Settings();

    // Called whenever the settings were saved, or would have been if they had a file here.
    Function<void()> on_persist;
    // Called with each change to the force-dark choices of private windows, which are never persisted: the host, and
    // its choice, or none once reset.
    Function<void(String const& host, Optional<bool> enabled)> on_private_force_dark_change;
    Function<void()> on_private_host_settings_forgotten;

    ByteString serialized() const;

    // The UI process sends the Hub what changed in its copy, and follows the settings that the Hub sends back.
    struct ChangesForHub {
        u64 id { 0 };
        ByteString json;
    };
    Optional<ChangesForHub> take_changes_for_hub();
    void apply_changes(StringView json);
    void follow_hub(StringView json, u64 last_applied_change_id);

    bool first_run_complete() const { return m_first_run_complete; }
    ErrorOr<void> complete_first_run();

    ByteString last_open_directory(IsPrivate) const;
    void set_last_open_directory(StringView, IsPrivate);

    // What the developer tools keep for the next time that they open. Only they know what it means.
    String const& devtools_page_state(IsPrivate) const;
    void set_devtools_page_state(StringView, IsPrivate);

    WindowSettings const& window_settings() const { return m_window_settings; }
    void set_window_settings(WindowSettings const&);
    // The window that the developer tools were last in, if they were in one of their own. It has no position before that.
    WindowSettings const& devtools_window_settings() const { return m_devtools_window_settings; }
    void set_devtools_window_settings(WindowSettings const&);

    static URL::URL const& default_new_tab_page_url();
    static bool allows_new_tab_page_override(IsPrivate, URL::URL const& configured_url);
    URL::URL const& new_tab_page_url() const { return m_new_tab_page_url; }
    bool is_builtin_new_tab_page(URL::URL const&) const;

    // Read only at launch, so a change applies at the next launch.
    bool restore_previous_session() const { return m_restore_previous_session; }

    Vector<String> const& languages() const { return m_languages; }

    // Whether pages are translated with the platform's higher-quality models, rather than its faster ones.
    bool translation_prefers_higher_quality() const { return m_translation_prefers_higher_quality; }
    void set_translation_prefers_higher_quality(bool);

    Appearance const& appearance() const { return m_appearance; }
    void set_appearance(Appearance const&);

    ContentSettings const& content_settings() const { return m_content_settings; }

    // Private windows start from the profile's choices, and keep their own in memory only, for as long as the private
    // session lasts.
    bool force_dark_for_host(StringView host, IsPrivate) const;
    void set_force_dark_for_host(String const& host, bool enabled, IsPrivate);
    void reset_force_dark_for_host(String const& host, IsPrivate);
    HashMap<String, bool> force_dark_per_host(IsPrivate) const;
    bool has_private_force_dark_for_host(StringView host) const { return m_private_force_dark_per_host.contains(host); }
    double zoom_for_host(StringView host) const;
    double zoom_for_host(StringView host, IsPrivate) const;
    void set_zoom_for_host(String const& host, double zoom_level, IsPrivate);
    // Runs as the private session ends, so no private view is left to tell.
    void forget_private_host_settings();

    TabSettings const& tab_settings() const { return m_tab_settings; }
    void set_tab_settings(TabSettings const&);

    BrowsingBehavior browsing_behavior() const;

    SearchEngineSettings const& search_engine_settings() const { return m_search_engine_settings; }
    // The built-in engines, followed by those of the user.
    ReadonlySpan<SearchEngine> search_engines() const { return m_search_engines; }
    Optional<SearchEngine> find_search_engine_by_name(StringView name) const;

    AutoplaySiteSetting const& autoplay_settings() const { return m_autoplay; }
    void add_autoplay_site_filter(String const&, Web::HTML::AutoplayPolicy);
    void remove_autoplay_site_filter(String const&);

    PermissionPolicy permission_policy(Web::Permissions::PermissionName name) const { return m_permission_policies[to_underlying(name)]; }

    HTTP::DiskCacheSettings disk_cache_settings() const;

    GlobalPrivacyControl global_privacy_control() const { return m_global_privacy_control; }
    CrashReportSending crash_report_sending() const { return m_crash_report_sending; }

    bool background_networking_enabled() const { return m_background_networking_enabled; }
    void set_background_networking_enabled(bool);
    bool automatic_filter_list_updates_allowed() const { return m_background_networking_enabled && m_filter_list_updates_enabled; }
    bool automatic_update_checks_allowed() const { return m_background_networking_enabled && m_update_checks_enabled; }

    bool content_blocker_enabled() const { return m_content_blocker_enabled; }
    void set_content_blocker_enabled(bool);

    // The sites are as Web::content_blocking_site() returns them.
    HashTable<String> const& content_blocker_disabled_sites() const { return m_content_blocker_disabled_sites; }
    bool content_blocker_enabled_for_site(StringView site) const { return !m_content_blocker_disabled_sites.contains(site); }
    ErrorOr<void> set_content_blocker_enabled_for_site(StringView, bool enabled);

    Vector<ContentBlockerList> const& content_blocker_lists() const { return m_content_blocker_lists; }
    Optional<ContentBlockerList const&> content_blocker_list(StringView identifier) const;
    String add_local_content_blocker_list(String const& name);
    bool remove_content_blocker_list(StringView identifier);
    String const& custom_content_blocker_filters() const { return m_custom_content_blocker_filters; }

    DNSSettings const& dns_settings() const { return m_dns_settings; }
    void set_dns_settings_of_command_line(DNSSettings const&);

    // Domains whose names are looked up with the system resolver instead of a custom DNS server.
    Vector<String> const& dns_exceptions() const { return m_dns_exceptions; }

    bool config_variable_as_bool(ConfigVariableID id) const { return m_config_variables[to_underlying(id)] != 0; }
    // The value fits into the type that the variable is read as, which is always the same one.
    template<Integral T>
    T config_variable_as_integer(ConfigVariableID id) const { return static_cast<T>(m_config_variables[to_underlying(id)]); }
    void set_config_variable(ConfigVariableID, u64);

    // A settings page changes the settings themselves, and then calls did_change().
    FFI::Settings& settings_for_page(Badge<SettingsUI>) { return *m_settings; }
    // Reads the settings anew after a change, and tells everyone else of it.
    void did_change(FFI::SettingsChanges const&);

    void add_observer(Badge<SettingsObserver>, SettingsObserver&);
    void remove_observer(Badge<SettingsObserver>, SettingsObserver&);

private:
    explicit Settings(FFI::Settings*);

    FFI::SettingsChanges change(FFI::SettingsChange const&);
    void set_force_dark_choice(String const& host, Optional<bool> enabled, IsPrivate);
    void read(FFI::SettingsChanges const&);
    void take_values(FFI::SettingsValues const&, FFI::SettingsChanges const&);

    FFI::Settings* m_settings { nullptr };

    bool m_first_run_complete { false };
    ByteString m_last_open_directory;
    String m_devtools_page_state;
    WindowSettings m_window_settings;
    WindowSettings m_devtools_window_settings;
    URL::URL m_new_tab_page_url;
    bool m_restore_previous_session { false };
    Vector<String> m_languages;
    bool m_translation_prefers_higher_quality { false };
    Appearance m_appearance;
    ContentSettings m_content_settings;
    TabSettings m_tab_settings;
    BrowsingBehavior m_browsing_behavior;
    SearchEngineSettings m_search_engine_settings;
    Vector<SearchEngine> m_search_engines;
    AutoplaySiteSetting m_autoplay;
    Array<PermissionPolicy, Web::Permissions::PERMISSION_NAMES.size()> m_permission_policies {};
    GlobalPrivacyControl m_global_privacy_control { GlobalPrivacyControl::No };
    CrashReportSending m_crash_report_sending { CrashReportSending::AskMe };
    bool m_background_networking_enabled { true };
    bool m_filter_list_updates_enabled { false };
    bool m_update_checks_enabled { true };
    bool m_content_blocker_enabled { false };
    HashTable<String> m_content_blocker_disabled_sites;
    Vector<ContentBlockerList> m_content_blocker_lists;
    String m_custom_content_blocker_filters;
    DNSSettings m_dns_settings { SystemDNS() };
    Vector<String> m_dns_exceptions;
    Array<u64, to_underlying(ConfigVariableID::Count)> m_config_variables {};

    HashMap<String, bool> m_private_force_dark_per_host;
    HashMap<String, double> m_private_zoom_per_host;
    ByteString m_private_last_open_directory;
    String m_private_devtools_page_state;

    Vector<SettingsObserver&> m_observers;
};

}
