/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/StandardPaths.h>
#include <LibFileSystem/FileSystem.h>
#include <LibURL/InternalURLs.h>
#include <LibURL/Parser.h>
#include <LibWebView/Application.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/Settings.h>
#include <LibWebView/StringFFI.h>

namespace WebView {

using Tag = FFI::SettingsChange::Tag;

static String to_string(FFI::FfiBytes bytes)
{
    return MUST(String::from_utf8(string_view(bytes)));
}

static Vector<String> to_strings(FFI::FfiBytes const* strings, size_t count)
{
    Vector<String> result;
    result.ensure_capacity(count);
    for (auto string : ReadonlySpan<FFI::FfiBytes> { strings, count })
        result.unchecked_append(to_string(string));
    return result;
}

static FFI::Settings* create_settings(FFI::SettingsSource source)
{
#if defined(LADYBIRD_HAS_UPDATE_CHECK)
    source.has_update_check = true;
#endif

    // Proxy-side resolution bypasses our DNS server and DNSSEC settings.
    // Settings exist without an application in tests, which have no proxies to speak of.
    ByteString proxy_server;
    if (Application::is_initialized()) {
        auto const& proxies = Application::request_server_options().proxy_configuration;
        auto resolves_hostnames = [](auto const& proxy) { return proxy.has_value() && proxy->resolves_hostnames(); };
        auto const& proxy = resolves_hostnames(proxies.https_proxy()) ? proxies.https_proxy() : proxies.http_proxy();
        if (resolves_hostnames(proxy)) {
            proxy_server = ByteString::formatted(proxy->host.contains(':') ? "[{}]:{}"sv : "{}:{}"sv, proxy->host, proxy->port);
            source.proxy_resolves_all_hostnames = resolves_hostnames(proxies.http_proxy()) && resolves_hostnames(proxies.https_proxy());
        }
    }
    source.proxy = ffi_bytes(proxy_server);
    return FFI::webview_settings_create(&source);
}

Settings Settings::create(ByteString const& settings_path, Vector<String> const& platform_languages)
{
    VERIFY(!settings_path.is_empty());
    Vector<FFI::FfiBytes> languages;
    for (auto const& language : platform_languages)
        languages.append(ffi_bytes(language));

    FFI::SettingsSource source {};
    source.path = ffi_bytes(settings_path);
    source.platform_languages = languages.data();
    source.platform_language_count = languages.size();
    return Settings { create_settings(source) };
}

Settings Settings::create_from_json(StringView json)
{
    FFI::SettingsSource source {};
    source.json = ffi_bytes(json);
    return Settings { create_settings(source) };
}

Settings::Settings(FFI::Settings* settings)
    : m_settings(settings)
{
    FFI::SettingsChanges everything {};
    everything.languages = everything.content = everything.search_engine = everything.autoplay = everything.dns = everything.content_blockers = true;
    read(everything);
}

Settings::~Settings()
{
    FFI::webview_settings_destroy(m_settings);
}

void Settings::read(FFI::SettingsChanges const& changes)
{
    struct Context {
        Settings& settings;
        FFI::SettingsChanges const& changes;
    } context { *this, changes };
    FFI::webview_settings_read(m_settings, &context, [](void* context, FFI::SettingsValues const* values) {
        auto& [settings, changes] = *static_cast<Context*>(context);
        settings.take_values(*values, changes);
    });
}

static Optional<u16> dragged_size(FFI::DraggedSize size)
{
    return size.is_set ? size.size : Optional<u16> {};
}

static FFI::DraggedSize dragged_size(Optional<u16> size)
{
    return { .is_set = size.has_value(), .size = size.value_or(0) };
}

static WindowSettings window_settings_from(FFI::WindowSettings const& window)
{
    return {
        .position = window.has_position ? Gfx::IntPoint { window.x, window.y } : Optional<Gfx::IntPoint> {},
        .size = { window.width, window.height },
        .maximized = window.maximized,
    };
}

static FFI::WindowSettings window_settings_for_rust(WindowSettings const& settings)
{
    auto position = settings.position.value_or({});
    return { settings.position.has_value(), position.x(), position.y(), settings.size.width(), settings.size.height(), settings.maximized };
}

static DNSSettings dns_settings_from(FFI::FfiDnsServer const& server)
{
    if (!server.is_set)
        return SystemDNS {};
    ByteString address = string_view(server.address);
    switch (server.transport) {
    case FFI::DnsTransport::Udp:
        return DNSOverUDP { move(address), server.port, server.validates_dnssec_locally };
    case FFI::DnsTransport::Tls:
        return DNSOverTLS { move(address), server.port, server.validates_dnssec_locally };
    case FFI::DnsTransport::Https:
        return DNSOverHTTPS { move(address), server.port, string_view(server.path), server.validates_dnssec_locally };
    }
    VERIFY_NOT_REACHED();
}

void Settings::take_values(FFI::SettingsValues const& values, FFI::SettingsChanges const& changes)
{
    m_first_run_complete = values.first_run_complete;
    m_restore_previous_session = values.restore_previous_session;
    m_translation_prefers_higher_quality = values.translation_prefers_higher_quality;
    m_global_privacy_control = values.global_privacy_control ? GlobalPrivacyControl::Yes : GlobalPrivacyControl::No;
    m_crash_report_sending = values.never_send_crash_reports ? CrashReportSending::NeverSend : CrashReportSending::AskMe;
    m_background_networking_enabled = values.background_networking_enabled;
    m_filter_list_updates_enabled = values.filter_list_updates_enabled;
    m_update_checks_enabled = values.update_checks_enabled;
    m_content_blocker_enabled = values.content_blocker_enabled;
    m_browsing_behavior = { values.browsing_behavior.enable_autoscroll, values.browsing_behavior.enable_primary_paste };
    for (size_t i = 0; i < m_permission_policies.size(); ++i)
        m_permission_policies[i] = values.blocked_permissions[i] ? PermissionPolicy::Block : PermissionPolicy::Ask;
    for (size_t i = 0; i < m_config_variables.size(); ++i)
        m_config_variables[i] = values.config_variables[i];
    m_last_open_directory = string_view(values.last_open_directory);
    m_private_last_open_directory = string_view(values.private_last_open_directory);
    m_devtools_page_state = to_string(values.devtools_page_state);
    m_private_devtools_page_state = to_string(values.private_devtools_page_state);
    m_new_tab_page_url = URL::Parser::basic_parse(string_view(values.new_tab_page_url)).release_value();

    m_appearance = {
        .show_all_tabs_button = values.appearance.show_all_tabs_button,
        .show_sidebar_button = values.appearance.show_sidebar_button,
        .show_home_button = values.appearance.show_home_button,
        .show_menu_bar = values.appearance.show_menu_bar,
        .always_show_scrollbars = values.appearance.always_show_scrollbars,
        .show_bookmarks_bar = static_cast<ShowBookmarksBar>(values.appearance.show_bookmarks_bar),
        .interface_theme = static_cast<ThemePreference>(values.appearance.interface_theme),
        .website_color_scheme = static_cast<ThemePreference>(values.appearance.website_color_scheme),
        .color_theme = static_cast<ColorTheme>(values.appearance.color_theme),
    };
    m_tab_settings = {
        .horizontal_tab_min_width_preset = static_cast<HorizontalTabMinWidthPreset>(values.tabs.horizontal_tab_min_width_preset),
        .vertical_tabs_enabled = values.tabs.vertical_tabs_enabled,
        .vertical_tabs_expanded = values.tabs.vertical_tabs_expanded,
        .vertical_tabs_expand_on_hover = values.tabs.vertical_tabs_expand_on_hover,
        .vertical_tabs_position = static_cast<VerticalTabsPosition>(values.tabs.vertical_tabs_position),
        .everything_in_sidebar = values.tabs.everything_in_sidebar,
        .vertical_tabs_expanded_width = dragged_size(values.tabs.vertical_tabs_expanded_width),
        .extension_side_panel_width = dragged_size(values.tabs.extension_side_panel_width),
        .devtools_side = static_cast<DevToolsSide>(values.tabs.devtools_side),
        .devtools_in_window = values.tabs.devtools_in_window,
        .devtools_width = dragged_size(values.tabs.devtools_width),
        .devtools_height = dragged_size(values.tabs.devtools_height),
        .discard_hidden_tabs_after_minutes = values.tabs.discard_hidden_tabs_after_minutes,
        .tab_processes = static_cast<TabProcesses>(values.tabs.tab_processes),
        .keep_spare_web_content_process = values.tabs.keep_spare_web_content_process,
    };
    m_window_settings = window_settings_from(values.window);
    m_devtools_window_settings = window_settings_from(values.devtools_window);

    // NB: What did not change stays in place for those who hold on to it.
    if (changes.languages)
        m_languages = to_strings(values.languages, values.language_count);
    if (changes.content) {
        m_content_settings = {};
        m_content_settings.default_zoom_level_factor = values.default_zoom_level_factor;
        m_content_settings.enable_force_dark = values.enable_force_dark;
        m_private_zoom_per_host.clear();
        m_private_force_dark_per_host.clear();
        for (auto const& choice : ReadonlySpan<FFI::HostZoom> { values.zoom_per_host, values.zoom_per_host_count })
            (choice.is_private ? m_private_zoom_per_host : m_content_settings.zoom_per_host).set(to_string(choice.host), choice.zoom_level);
        for (auto const& choice : ReadonlySpan<FFI::HostForceDark> { values.force_dark_per_host, values.force_dark_per_host_count })
            (choice.is_private ? m_private_force_dark_per_host : m_content_settings.force_dark_per_host).set(to_string(choice.host), choice.enabled);
    }
    if (changes.search_engine) {
        m_search_engine_settings = { .engine = {}, .suggestions = values.search_suggestions };
        m_search_engines.clear();
        for (auto const& engine : ReadonlySpan<FFI::FfiSearchEngine> { values.search_engines, values.search_engine_count }) {
            auto suggestions_url = engine.suggestions_url.length > 0 ? to_string(engine.suggestions_url) : Optional<String> {};
            m_search_engines.append({ to_string(engine.name), to_string(engine.query_url), move(suggestions_url) });
            if (engine.is_in_use)
                m_search_engine_settings.engine = m_search_engines.last();
        }
    }
    if (changes.autoplay) {
        m_autoplay = { .policy = static_cast<Web::HTML::AutoplayPolicy>(values.autoplay_policy), .site_filters = {} };
        for (auto const& entry : ReadonlySpan<FFI::SiteAutoplayPolicy> { values.autoplay_policy_per_site, values.autoplay_policy_per_site_count })
            m_autoplay.site_filters.set(to_string(entry.site), static_cast<Web::HTML::AutoplayPolicy>(entry.policy));
    }
    if (changes.content_blockers) {
        m_content_blocker_disabled_sites.clear();
        for (auto site : ReadonlySpan<FFI::FfiBytes> { values.content_blocker_disabled_sites, values.content_blocker_disabled_site_count })
            m_content_blocker_disabled_sites.set(to_string(site));
        m_content_blocker_lists.clear();
        for (auto const& list : ReadonlySpan<FFI::FfiContentBlockerList> { values.content_blocker_lists, values.content_blocker_list_count })
            m_content_blocker_lists.append({ to_string(list.identifier), to_string(list.name), URL::Parser::basic_parse(string_view(list.url)), list.enabled });
        m_custom_content_blocker_filters = to_string(values.custom_content_blocker_filters);
    }
    if (changes.dns) {
        m_dns_settings = dns_settings_from(values.dns_server);
        m_dns_exceptions = to_strings(values.dns_exceptions, values.dns_exception_count);
    }
}

FFI::SettingsChanges Settings::change(FFI::SettingsChange const& change)
{
    auto changes = FFI::webview_settings_change(m_settings, &change);
    did_change(changes);
    return changes;
}

void Settings::did_change(FFI::SettingsChanges const& changes)
{
    read(changes);

    if (changes.save_failure_changed) {
        for (auto& observer : m_observers)
            observer.save_failure_changed();
    }
    if (changes.persisted && on_persist)
        on_persist();
    for (auto& observer : m_observers)
        observer.settings_changed(changes);
}

ByteString Settings::serialized() const
{
    ByteString json;
    FFI::webview_settings_serialize(m_settings, &json, set_byte_string);
    return json;
}

Optional<Settings::ChangesForHub> Settings::take_changes_for_hub()
{
    ChangesForHub changes;
    changes.id = FFI::webview_settings_take_changes_for_hub(m_settings, &changes.json, set_byte_string);
    if (changes.id == 0)
        return {};
    return changes;
}

void Settings::apply_changes(StringView json)
{
    change({ .tag = Tag::ChangesFromUi, .changes_from_ui = { .json = ffi_bytes(json) } });
}

void Settings::follow_hub(StringView json, u64 last_applied_change_id)
{
    change({ .tag = Tag::SettingsOfHub, .settings_of_hub = { .json = ffi_bytes(json), .last_applied_change_id = last_applied_change_id } });
}

ErrorOr<void> Settings::complete_first_run()
{
    if (change({ Tag::CompleteFirstRun, {} }).refused)
        return Error::from_string_literal("Unable to save the settings");
    return {};
}

ByteString Settings::last_open_directory(IsPrivate is_private) const
{
    auto const& directory = is_private == IsPrivate::Yes && !m_private_last_open_directory.is_empty()
        ? m_private_last_open_directory
        : m_last_open_directory;
    if (directory.is_empty() || !FileSystem::is_directory(directory))
        return Core::StandardPaths::home_directory();
    return directory;
}

void Settings::set_last_open_directory(StringView directory, IsPrivate is_private)
{
    change({ .tag = Tag::LastOpenDirectory, .last_open_directory = { .directory = ffi_bytes(directory), .is_private = is_private == IsPrivate::Yes } });
}

String const& Settings::devtools_page_state(IsPrivate is_private) const
{
    return is_private == IsPrivate::Yes && !m_private_devtools_page_state.is_empty() ? m_private_devtools_page_state : m_devtools_page_state;
}

void Settings::set_devtools_page_state(StringView state, IsPrivate is_private)
{
    change({ .tag = Tag::DevToolsPageState, .dev_tools_page_state = { .state = ffi_bytes(state), .is_private = is_private == IsPrivate::Yes } });
}

void Settings::set_window_settings(WindowSettings const& settings)
{
    change({ .tag = Tag::Window, .window = { window_settings_for_rust(settings) } });
}

void Settings::set_devtools_window_settings(WindowSettings const& settings)
{
    change({ .tag = Tag::DevToolsWindow, .dev_tools_window = { window_settings_for_rust(settings) } });
}

URL::URL const& Settings::default_new_tab_page_url()
{
    return URL::about_newtab();
}

bool Settings::allows_new_tab_page_override(IsPrivate is_private, URL::URL const& configured_url)
{
    return is_private == IsPrivate::No && configured_url == default_new_tab_page_url();
}

bool Settings::is_builtin_new_tab_page(URL::URL const& url) const
{
    if (url.scheme() != "about"sv)
        return false;
    if (url == URL::about_newtab())
        return true;
    // Web content can write into about:blank and about:srcdoc, so a page there may not be empty, even when one of them
    // is chosen as the new tab page.
    if (url.serialize_path().is_one_of("blank"sv, "srcdoc"sv))
        return false;
    return url == m_new_tab_page_url;
}

void Settings::set_translation_prefers_higher_quality(bool prefers_higher_quality)
{
    change({ .tag = Tag::TranslationPrefersHigherQuality, .translation_prefers_higher_quality = { prefers_higher_quality } });
}

void Settings::set_appearance(Appearance const& appearance)
{
    change({ .tag = Tag::Appearance, .appearance = { {
                                         .show_all_tabs_button = appearance.show_all_tabs_button,
                                         .show_sidebar_button = appearance.show_sidebar_button,
                                         .show_home_button = appearance.show_home_button,
                                         .show_menu_bar = appearance.show_menu_bar,
                                         .always_show_scrollbars = appearance.always_show_scrollbars,
                                         .show_bookmarks_bar = static_cast<FFI::ShowBookmarksBar>(appearance.show_bookmarks_bar),
                                         .interface_theme = static_cast<FFI::ThemePreference>(appearance.interface_theme),
                                         .website_color_scheme = static_cast<FFI::ThemePreference>(appearance.website_color_scheme),
                                         .color_theme = static_cast<FFI::ColorTheme>(appearance.color_theme),
                                     } } });
}

void Settings::set_tab_settings(TabSettings const& tabs)
{
    change({ .tag = Tag::Tabs, .tabs = { {
                                   .horizontal_tab_min_width_preset = static_cast<FFI::HorizontalTabMinWidthPreset>(tabs.horizontal_tab_min_width_preset),
                                   .vertical_tabs_enabled = tabs.vertical_tabs_enabled,
                                   .vertical_tabs_expanded = tabs.vertical_tabs_expanded,
                                   .vertical_tabs_expand_on_hover = tabs.vertical_tabs_expand_on_hover,
                                   .vertical_tabs_position = static_cast<FFI::VerticalTabsPosition>(tabs.vertical_tabs_position),
                                   .everything_in_sidebar = tabs.everything_in_sidebar,
                                   .vertical_tabs_expanded_width = dragged_size(tabs.vertical_tabs_expanded_width),
                                   .extension_side_panel_width = dragged_size(tabs.extension_side_panel_width),
                                   .devtools_side = static_cast<FFI::DevToolsSide>(tabs.devtools_side),
                                   .devtools_in_window = tabs.devtools_in_window,
                                   .devtools_width = dragged_size(tabs.devtools_width),
                                   .devtools_height = dragged_size(tabs.devtools_height),
                                   .discard_hidden_tabs_after_minutes = tabs.discard_hidden_tabs_after_minutes,
                                   .tab_processes = static_cast<FFI::TabProcesses>(tabs.tab_processes),
                                   .keep_spare_web_content_process = tabs.keep_spare_web_content_process,
                               } } });
}

bool Settings::force_dark_for_host(StringView host, IsPrivate is_private) const
{
    Optional<bool> choice;
    if (is_private == IsPrivate::Yes)
        choice = m_private_force_dark_per_host.get(host);
    if (!choice.has_value() && !host.is_empty())
        choice = m_content_settings.force_dark_per_host.get(host);
    return choice.value_or(m_content_settings.enable_force_dark);
}

void Settings::set_force_dark_for_host(String const& host, bool enabled, IsPrivate is_private)
{
    set_force_dark_choice(host, enabled, is_private);
}

void Settings::reset_force_dark_for_host(String const& host, IsPrivate is_private)
{
    set_force_dark_choice(host, {}, is_private);
}

void Settings::set_force_dark_choice(String const& host, Optional<bool> enabled, IsPrivate is_private)
{
    auto choice = !enabled.has_value() ? FFI::ForceDarkChoice::Default
        : *enabled                     ? FFI::ForceDarkChoice::Enabled
                                       : FFI::ForceDarkChoice::Disabled;
    auto changes = change({ .tag = Tag::ForceDarkForHost, .force_dark_for_host = { .host = ffi_bytes(host), .choice = choice, .is_private = is_private == IsPrivate::Yes } });
    if (changes.content && is_private == IsPrivate::Yes && on_private_force_dark_change)
        on_private_force_dark_change(host, enabled);
}

HashMap<String, bool> Settings::force_dark_per_host(IsPrivate is_private) const
{
    auto per_host = m_content_settings.force_dark_per_host;
    if (is_private == IsPrivate::Yes) {
        for (auto const& [host, enabled] : m_private_force_dark_per_host)
            per_host.set(host, enabled);
    }
    return per_host;
}

double Settings::zoom_for_host(StringView host) const
{
    if (host.is_empty())
        return m_content_settings.default_zoom_level_factor;
    return m_content_settings.zoom_per_host.get(host).value_or(m_content_settings.default_zoom_level_factor);
}

double Settings::zoom_for_host(StringView host, IsPrivate is_private) const
{
    if (is_private == IsPrivate::Yes) {
        if (auto choice = m_private_zoom_per_host.get(host); choice.has_value())
            return *choice;
    }
    return zoom_for_host(host);
}

void Settings::set_zoom_for_host(String const& host, double zoom_level, IsPrivate is_private)
{
    change({ .tag = Tag::ZoomForHost, .zoom_for_host = { .host = ffi_bytes(host), .zoom_level = zoom_level, .is_private = is_private == IsPrivate::Yes } });
}

void Settings::forget_private_host_settings()
{
    change({ Tag::ForgetPrivateChoices, {} });
    m_private_force_dark_per_host.clear();
    m_private_zoom_per_host.clear();
    if (on_private_host_settings_forgotten)
        on_private_host_settings_forgotten();
}

BrowsingBehavior Settings::browsing_behavior() const
{
    auto browsing_behavior = m_browsing_behavior;

    // Override browsing behaviors depending on what the system supports. We do this here, rather than persisting the
    // setting override, so that we don't persist unsupported behavior when headless mode is used.
    browsing_behavior.enable_primary_paste &= Application::the().supports_clipboard_type(Application::ClipboardType::Selection);

    return browsing_behavior;
}

Optional<SearchEngine> Settings::find_search_engine_by_name(StringView name) const
{
    return m_search_engines.first_matching([&](auto const& engine) { return engine.name == name; }).copy();
}

void Settings::add_autoplay_site_filter(String const& site, Web::HTML::AutoplayPolicy policy)
{
    change({ .tag = Tag::AddAutoplaySite, .add_autoplay_site = { .site = ffi_bytes(site), .policy = static_cast<FFI::AutoplayPolicy>(policy) } });
}

void Settings::remove_autoplay_site_filter(String const& site)
{
    change({ .tag = Tag::RemoveAutoplaySite, .remove_autoplay_site = { .site = ffi_bytes(site) } });
}

HTTP::DiskCacheSettings Settings::disk_cache_settings() const
{
    return { .maximum_size = config_variable_as_integer<u64>(ConfigVariableID::MaximumDiskCacheSize) * MiB };
}

void Settings::set_background_networking_enabled(bool enabled)
{
    change({ .tag = Tag::BackgroundNetworkingEnabled, .background_networking_enabled = { enabled } });
}

void Settings::set_content_blocker_enabled(bool enabled)
{
    change({ .tag = Tag::ContentBlockerEnabled, .content_blocker_enabled = { enabled } });
}

ErrorOr<void> Settings::set_content_blocker_enabled_for_site(StringView site, bool enabled)
{
    if (change({ .tag = Tag::ContentBlockerEnabledForSite, .content_blocker_enabled_for_site = { .site = ffi_bytes(site), .enabled = enabled } }).refused)
        return Error::from_string_literal("Invalid site hostname");
    return {};
}

Optional<ContentBlockerList const&> Settings::content_blocker_list(StringView identifier) const
{
    return m_content_blocker_lists.first_matching([&](auto const& list) { return list.identifier == identifier; });
}

String Settings::add_local_content_blocker_list(String const& name)
{
    change({ .tag = Tag::AddLocalContentBlockerList, .add_local_content_blocker_list = { .name = ffi_bytes(name) } });
    return m_content_blocker_lists.last().identifier;
}

bool Settings::remove_content_blocker_list(StringView identifier)
{
    return !change({ .tag = Tag::RemoveContentBlockerList, .remove_content_blocker_list = { .identifier = ffi_bytes(identifier) } }).refused;
}

void Settings::set_dns_settings_of_command_line(DNSSettings const& settings)
{
    auto server = settings.visit(
        [](SystemDNS const&) { return FFI::FfiDnsServer {}; },
        [](DNSOverTLS const& server) { return FFI::FfiDnsServer { true, FFI::DnsTransport::Tls, ffi_bytes(server.server_address), server.port, {}, server.validate_dnssec_locally }; },
        [](DNSOverUDP const& server) { return FFI::FfiDnsServer { true, FFI::DnsTransport::Udp, ffi_bytes(server.server_address), server.port, {}, server.validate_dnssec_locally }; },
        [](DNSOverHTTPS const& server) { return FFI::FfiDnsServer { true, FFI::DnsTransport::Https, ffi_bytes(server.server_address), server.port, ffi_bytes(server.path), server.validate_dnssec_locally }; });
    if (server.is_set)
        change({ .tag = Tag::DnsServerOfCommandLine, .dns_server_of_command_line = { server } });
}

void Settings::set_config_variable(ConfigVariableID id, u64 value)
{
    change({ .tag = Tag::ConfigVariable, .config_variable = { .id = static_cast<FFI::ConfigVariableId>(id), .value = value } });
}

void Settings::add_observer(Badge<SettingsObserver>, SettingsObserver& observer)
{
    m_observers.append(observer);
}

void Settings::remove_observer(Badge<SettingsObserver>, SettingsObserver& observer)
{
    auto was_removed = m_observers.remove_first_matching([&](auto const& candidate) {
        return &candidate == &observer;
    });
    VERIFY(was_removed);
}

SettingsObserver::SettingsObserver()
    : SettingsObserver(Application::settings())
{
}

SettingsObserver::SettingsObserver(Settings& settings)
    : m_settings(settings)
{
    m_settings->add_observer({}, *this);
}

SettingsObserver::~SettingsObserver()
{
    if (m_settings)
        m_settings->remove_observer({}, *this);
}

// NB: Observers can do a lot of work, such as reloading the content blocker lists or reconfiguring DNS, so they only hear
//     of what changed.
void SettingsObserver::settings_changed(FFI::SettingsChanges const& changes)
{
    if (changes.new_tab_page_url)
        new_tab_page_url_changed();
    if (changes.restore_previous_session)
        restore_previous_session_changed();
    if (changes.languages)
        languages_changed();
    if (changes.appearance)
        appearance_changed();
    if (changes.content)
        content_settings_changed();
    if (changes.tabs)
        tab_settings_changed();
    if (changes.browsing_behavior)
        browsing_behavior_changed();
    if (changes.search_engine)
        search_engine_settings_changed();
    if (changes.autoplay)
        autoplay_settings_changed();
    for (auto name : Web::Permissions::PERMISSION_NAMES) {
        if (changes.permissions[to_underlying(name)])
            permission_settings_changed(name);
    }
    if (changes.global_privacy_control)
        global_privacy_control_changed();
    if (changes.crash_report_sending)
        crash_report_sending_changed();
    if (changes.dns)
        dns_settings_changed();
    if (changes.background_networking)
        background_networking_settings_changed();
    if (changes.content_blockers)
        content_blocker_settings_changed();
    for (size_t i = 0; i < to_underlying(ConfigVariableID::Count); ++i) {
        if (changes.config_variables[i])
            config_variable_changed(static_cast<ConfigVariableID>(i));
    }
}

}
