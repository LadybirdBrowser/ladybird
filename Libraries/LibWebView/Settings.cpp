/*
 * Copyright (c) 2025-2026, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteString.h>
#include <AK/CharacterTypes.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <AK/NumericLimits.h>
#include <AK/Random.h>
#include <AK/Utf16String.h>
#include <LibCore/GeolocationProvider.h>
#include <LibCore/StandardPaths.h>
#include <LibFileSystem/FileSystem.h>
#include <LibURL/InternalURLs.h>
#include <LibURL/Parser.h>
#include <LibUnicode/IDNA.h>
#include <LibUnicode/Locale.h>
#include <LibWebCommon/Loader/ContentBlocking.h>
#include <LibWebCommon/Loader/UserAgent.h>
#include <LibWebView/Application.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/Settings.h>
#include <LibWebView/Utilities.h>

namespace WebView {

static constexpr auto FIRST_RUN_COMPLETE_KEY = "firstRunComplete"sv;
static constexpr auto LAST_OPEN_DIRECTORY_KEY = "lastOpenDirectory"sv;
static constexpr auto NEW_TAB_PAGE_URL_KEY = "newTabPageURL"sv;
static constexpr auto RESTORE_PREVIOUS_SESSION_KEY = "restorePreviousSession"sv;

static constexpr auto LANGUAGES_KEY = "languages"sv;
static constexpr auto TRANSLATION_PREFERS_HIGHER_QUALITY_KEY = "translationPrefersHigherQuality"sv;

static constexpr auto APPEARANCE_KEY = "appearance"sv;
static constexpr auto SHOW_ALL_TABS_BUTTON_KEY = "showAllTabsButton"sv;
static constexpr auto SHOW_SIDEBAR_BUTTON_KEY = "showSidebarButton"sv;
static constexpr auto SHOW_HOME_BUTTON_KEY = "showHomeButton"sv;
static constexpr auto SHOW_MENU_BAR_KEY = "showMenuBar"sv;
static constexpr auto ALWAYS_SHOW_SCROLLBARS_KEY = "alwaysShowScrollbars"sv;
static constexpr auto SHOW_BOOKMARKS_BAR_KEY = "showBookmarksBar"sv;
static constexpr auto INTERFACE_THEME_KEY = "interfaceTheme"sv;
static constexpr auto WEBSITE_COLOR_SCHEME_KEY = "websiteColorScheme"sv;
static constexpr auto COLOR_THEME_KEY = "colorTheme"sv;

static constexpr auto WINDOW_SETTINGS_KEY = "window"sv;
static constexpr auto WINDOW_POSITION_KEY = "position"sv;
static constexpr auto WINDOW_X_KEY = "x"sv;
static constexpr auto WINDOW_Y_KEY = "y"sv;
static constexpr auto WINDOW_SIZE_KEY = "size"sv;
static constexpr auto WINDOW_WIDTH_KEY = "width"sv;
static constexpr auto WINDOW_HEIGHT_KEY = "height"sv;
static constexpr auto WINDOW_MAXIMIZED_KEY = "maximized"sv;

static constexpr auto CONTENT_SETTINGS_KEY = "content"sv;
static constexpr auto DEFAULT_ZOOM_LEVEL_FACTOR_KEY = "defaultZoomLevelFactor"sv;
static constexpr auto FORCE_DARK_PER_HOST_KEY = "forceDarkPerHost"sv;
static constexpr auto ZOOM_PER_HOST_KEY = "zoomPerHost"sv;
static constexpr auto ENABLE_FORCE_DARK_KEY = "enableForceDark"sv;

static constexpr auto TAB_SETTINGS_KEY = "tabs"sv;
static constexpr auto HORIZONTAL_TAB_MIN_WIDTH_PRESET_KEY = "horizontalTabSize"sv;
static constexpr auto VERTICAL_TABS_ENABLED_KEY = "verticalTabsEnabled"sv;
static constexpr auto VERTICAL_TABS_EXPANDED_KEY = "verticalTabsExpanded"sv;
static constexpr auto VERTICAL_TABS_EXPAND_ON_HOVER_KEY = "verticalTabsExpandOnHover"sv;
static constexpr auto VERTICAL_TABS_POSITION_KEY = "verticalTabsPosition"sv;
static constexpr auto EXTENSION_SIDE_PANEL_WIDTH_KEY = "extensionSidePanelWidth"sv;
static constexpr auto VERTICAL_TABS_EXPANDED_WIDTH_KEY = "verticalTabsExpandedWidth"sv;
static constexpr auto EVERYTHING_IN_SIDEBAR_KEY = "everythingInSidebar"sv;
static constexpr auto DISCARD_HIDDEN_TABS_AFTER_MINUTES_KEY = "discardHiddenTabsAfterMinutes"sv;
static constexpr auto TAB_PROCESSES_KEY = "tabProcesses"sv;
static constexpr auto KEEP_SPARE_WEB_CONTENT_PROCESS_KEY = "keepSpareWebContentProcess"sv;

static constexpr auto BROWSING_BEHAVIOR_KEY = "browsingBehavior"sv;
static constexpr auto ENABLE_AUTOSCROLL_KEY = "enableAutoscroll"sv;
static constexpr auto ENABLE_PRIMARY_PASTE_KEY = "enablePrimaryPaste"sv;

static constexpr auto SEARCH_ENGINE_KEY = "searchEngine"sv;
static constexpr auto SEARCH_ENGINE_CUSTOM_KEY = "custom"sv;
static constexpr auto SEARCH_ENGINE_NAME_KEY = "name"sv;
static constexpr auto SEARCH_ENGINE_URL_KEY = "url"sv;

static constexpr auto SEARCH_ENGINE_SELECTION_KEY = "engine"sv;
static constexpr auto SEARCH_SUGGESTIONS_ENABLED_KEY = "suggestions"sv;
static constexpr auto SEARCH_SUGGESTIONS_URL_KEY = "suggestionsUrl"sv;

static constexpr auto SITE_SETTING_FILTER_KEY = "filter"sv;
static constexpr auto SITE_SETTING_POLICY_KEY = "policy"sv;
static constexpr auto SITE_SETTING_SITE_FILTERS_KEY = "siteFilters"sv;

static constexpr auto AUTOPLAY_KEY = "autoplay"sv;

static constexpr auto GLOBAL_PRIVACY_CONTROL_KEY = "globalPrivacyControl"sv;
static constexpr auto CRASH_REPORT_SENDING_KEY = "crashReportSending"sv;

static constexpr auto BACKGROUND_NETWORKING_KEY = "backgroundNetworking"sv;
static constexpr auto BACKGROUND_NETWORKING_ENABLED_KEY = "enabled"sv;
static constexpr auto BACKGROUND_NETWORKING_FEATURES_KEY = "features"sv;
#if defined(LADYBIRD_HAS_UPDATE_CHECK)
static constexpr auto UPDATE_CHECKS_KEY = "updateChecks"sv;
#endif

static constexpr auto CONTENT_BLOCKERS_KEY = "contentBlockers"sv;
static constexpr auto CONTENT_BLOCKER_SUBSCRIPTION_UPDATES_KEY = "contentBlockerSubscriptionUpdates"sv;
static constexpr auto CONTENT_BLOCKER_DISABLED_SITES_KEY = "disabledSites"sv;
static constexpr auto CONTENT_BLOCKER_BUILT_IN_LISTS_KEY = "builtInLists"sv;
static constexpr auto CONTENT_BLOCKER_CUSTOM_SUBSCRIPTIONS_KEY = "customSubscriptions"sv;
static constexpr auto CONTENT_BLOCKER_LOCAL_LISTS_KEY = "localLists"sv;
static constexpr auto CONTENT_BLOCKER_CUSTOM_FILTERS_KEY = "customFilters"sv;
static constexpr auto CONTENT_BLOCKER_IDENTIFIER_KEY = "identifier"sv;
static constexpr auto CONTENT_BLOCKER_URL_KEY = "url"sv;
static constexpr auto CONTENT_BLOCKER_NAME_KEY = "name"sv;
static constexpr auto CONTENT_BLOCKER_ENABLED_KEY = "enabled"sv;

static constexpr auto DNS_SETTINGS_KEY = "dnsSettings"sv;

static constexpr auto CONFIG_VARIABLES_KEY = "configVariables"sv;

static bool is_valid_content_blocker_list_identifier(StringView identifier)
{
    return !identifier.is_empty() && identifier.length() <= 128
        && all_of(identifier.bytes(), [](u8 byte) { return is_ascii_alphanumeric(byte) || byte == '-'; });
}

static auto const& CONFIG_VARIABLE_DEFINITIONS = *new Array<ConfigVariableDefinition, static_cast<size_t>(ConfigVariableID::Count)> { {
    {
        .id = ConfigVariableID::ShowWebContentProcessIDInTabTitle,
        .name = "debug.process.show_web_content_process_id"sv,
        .title = "Show WebContent process ID in tab titles"sv,
        .description = "Append the active WebContent process ID to each tab title and tooltip."sv,
        .default_value = false,
        .array_element_type = {},
    },
    {
        .id = ConfigVariableID::ShowAdvancedDebugMenu,
        .name = "debug.ui.show_advanced_debug_menu"sv,
        .title = "Show Debug menu"sv,
        .description = "Show the Debug menu, with tools for inspecting Ladybird itself."sv,
        .default_value = false,
        .array_element_type = {},
    },
    {
        .id = ConfigVariableID::ShowTabPerformanceMonitor,
        .name = "debug.ui.show_tab_performance_monitor"sv,
        .title = "Show tab performance monitor"sv,
        .description = "Show per-tab CPU, estimated owned memory, network rates and compositor frame rate in the toolbar."sv,
        .default_value = false,
        .array_element_type = {},
    },
    {
        .id = ConfigVariableID::ShowFeedbackButton,
        .name = "ui.toolbar.show_feedback_button"sv,
        .title = "Show feedback button"sv,
        .description = "Show the button for sending feedback at the end of the toolbar."sv,
        .default_value = true,
        .array_element_type = {},
    },
    {
        .id = ConfigVariableID::UseClientSideWindowDecorations,
        .name = "ui.window.use_client_side_decorations"sv,
        .title = "Use client-side window decorations"sv,
        .description = "Use custom title bar and window controls instead of the system window frame."sv,
        .default_value = true,
        .array_element_type = {},
    },
    {
        .id = ConfigVariableID::VerticalTabsHoverExpandDelay,
        .name = "ui.tabs.vertical_tabs_hover_expand_delay_ms"sv,
        .title = "Vertical tab hover expansion delay"sv,
        .description = "Delay in milliseconds before collapsed vertical tabs begin expanding on hover. Set to 0 to expand immediately."sv,
        .default_value = 100,
        .array_element_type = {},
    },
    {
        .id = ConfigVariableID::VerticalTabsHoverExpandAnimationDuration,
        .name = "ui.tabs.vertical_tabs_hover_expand_animation_duration_ms"sv,
        .title = "Vertical tab hover expansion animation duration"sv,
        .description = "Duration in milliseconds of the vertical tab hover expansion animation. Set to 0 to disable the animation."sv,
        .default_value = 100,
        .array_element_type = {},
    },
    {
        .id = ConfigVariableID::MaximumDiskCacheSize,
        .name = "network.http_cache.maximum_size_mb"sv,
        .title = "Maximum disk cache size"sv,
        .description = "Limit the space used for the HTTP disk cache, in MiB."sv,
        .default_value = HTTP::DEFAULT_MAXIMUM_DISK_CACHE_SIZE / MiB,
        .array_element_type = {},
    },
    {
        .id = ConfigVariableID::MaximumConnectionsPerDownload,
        .name = "downloads.maximum_connections_per_download"sv,
        .title = "Maximum connections per download"sv,
        .description = "Download a file over up to this many parallel connections when the server supports byte ranges. Set to 1 to always download over a single connection."sv,
        .default_value = 4,
        .array_element_type = {},
    },
    {
        .id = ConfigVariableID::SplitDownloadsWithoutValidators,
        .name = "downloads.split_without_validators"sv,
        .title = "Split downloads without server validators"sv,
        .description = "Allow multi-connection downloads even when the server sends no ETag or Last-Modified header, without which the browser cannot verify that every connection is being served the same file."sv,
        .default_value = false,
        .array_element_type = {},
    },
    {
        .id = ConfigVariableID::RestartStalledConnections,
        .name = "downloads.restart_stalled_connections"sv,
        .title = "Restart stalled download connections"sv,
        .description = "When one connection of a multi-connection download stops receiving data, drop it and request the rest of its byte range over a new connection."sv,
        .default_value = true,
        .array_element_type = {},
    },
    {
        .id = ConfigVariableID::DisableHighDynamicRangeSurfaces,
        .name = "debug.compositor.disable_high_dynamic_range_surfaces"sv,
        .title = "Disable HDR surfaces"sv,
        .description = "Draw HDR content into the page tone-mapped to SDR, instead of letting the window server show it in high dynamic range."sv,
        .default_value = false,
        .array_element_type = {},
    },
    {
        .id = ConfigVariableID::AllowUnsignedExtensions,
        .name = "extensions.allow_unsigned"sv,
        .title = "Allow unsigned extensions"sv,
        .description = "You’ll need to confirm each installation. Turning this off disables unsigned extensions."sv,
        .default_value = false,
        .array_element_type = {},
    },
    {
        .id = ConfigVariableID::OfferToTrustSelfSignedCertificates,
        .name = "security.certificates.offer_to_trust_self_signed"sv,
        .title = "Offer to trust self-signed certificates"sv,
        .description = "When a site presents a self-signed certificate, ask whether to trust it until Ladybird is closed, instead of refusing to connect. Meant for local and development servers: on a public site, a self-signed certificate may mean someone is intercepting the connection."sv,
        .default_value = false,
        .array_element_type = {},
    },
    {
        .id = ConfigVariableID::OfferToTrustInvalidCertificates,
        .name = "security.certificates.offer_to_trust_invalid"sv,
        .title = "Offer to trust any certificate that fails verification"sv,
        .description = "Also ask for certificates that fail verification for any other reason, such as one that has expired, was issued for another site, or comes from an issuer Ladybird doesn't trust. Any of these may mean someone is intercepting the connection."sv,
        .default_value = false,
        .array_element_type = {},
        .depends_on = ConfigVariableID::OfferToTrustSelfSignedCertificates,
    },
#if defined(AK_OS_MACOS)
    {
        .id = ConfigVariableID::IgnorePointerInBackgroundWindows,
        .name = "ui.window.ignore_pointer_in_background_windows"sv,
        .title = "Ignore the pointer in background windows"sv,
        .description = "Stops background windows showing changes to hovered elements when the cursor moves, and prevents clicks that bring the window forward from activating anything. Disable this to allow interaction with windows in the background."sv,
        .default_value = true,
        .array_element_type = {},
    },
#endif
#if defined(LADYBIRD_HAS_UPDATE_CHECK)
    {
        .id = ConfigVariableID::UpdateCheckInterval,
        .name = "updates.check_interval_minutes"sv,
        .title = "Update check interval"sv,
        .description = "Minutes between update checks after the one at startup, at least 5."sv,
        .default_value = 4 * 60,
        .array_element_type = {},
    },
#endif
} };

ReadonlySpan<ConfigVariableDefinition> config_variable_definitions()
{
    return CONFIG_VARIABLE_DEFINITIONS;
}

ConfigVariableDefinition const& config_variable_definition(ConfigVariableID id)
{
    return config_variable_definitions()[static_cast<size_t>(id)];
}

Optional<ConfigVariableID> config_variable_id_from_name(StringView name)
{
    for (auto const& variable : config_variable_definitions()) {
        if (variable.name == name)
            return variable.id;
    }

    return {};
}

CrashReportSending crash_report_sending_from_string(StringView string)
{
    if (string == "never"sv)
        return CrashReportSending::NeverSend;
    return CrashReportSending::AskMe;
}

StringView crash_report_sending_to_string(CrashReportSending crash_report_sending)
{
    switch (crash_report_sending) {
    case CrashReportSending::AskMe:
        return "ask"sv;
    case CrashReportSending::NeverSend:
        return "never"sv;
    }
    VERIFY_NOT_REACHED();
}

static constexpr StringView show_bookmarks_bar_to_string(ShowBookmarksBar show_bookmarks_bar)
{
    switch (show_bookmarks_bar) {
    case ShowBookmarksBar::Always:
        return "always"sv;
    case ShowBookmarksBar::Never:
        return "never"sv;
    case ShowBookmarksBar::OnHover:
        return "onHover"sv;
    case ShowBookmarksBar::OnNewTabPage:
        return "onNewTabPage"sv;
    }
    VERIFY_NOT_REACHED();
}

static constexpr Optional<ShowBookmarksBar> bookmarks_bar_position_from_string(StringView show_bookmarks_bar)
{
    if (show_bookmarks_bar == "always"sv)
        return ShowBookmarksBar::Always;
    if (show_bookmarks_bar == "never"sv)
        return ShowBookmarksBar::Never;
    if (show_bookmarks_bar == "onHover"sv)
        return ShowBookmarksBar::OnHover;
    if (show_bookmarks_bar == "onNewTabPage"sv)
        return ShowBookmarksBar::OnNewTabPage;
    return {};
}

static constexpr StringView theme_preference_to_string(ThemePreference preference)
{
    switch (preference) {
    case ThemePreference::System:
        return "system"sv;
    case ThemePreference::Light:
        return "light"sv;
    case ThemePreference::Dark:
        return "dark"sv;
    }
    VERIFY_NOT_REACHED();
}

static constexpr Optional<ThemePreference> theme_preference_from_string(StringView preference)
{
    if (preference == "system"sv)
        return ThemePreference::System;
    if (preference == "light"sv)
        return ThemePreference::Light;
    if (preference == "dark"sv)
        return ThemePreference::Dark;
    return {};
}

static constexpr StringView color_theme_to_string(ColorTheme theme)
{
    switch (theme) {
#define __ENUMERATE_COLOR_THEME(name, string) \
    case ColorTheme::name:                    \
        return string##sv;
        ENUMERATE_COLOR_THEMES(__ENUMERATE_COLOR_THEME)
#undef __ENUMERATE_COLOR_THEME
    }
    VERIFY_NOT_REACHED();
}

static constexpr Optional<ColorTheme> color_theme_from_string(StringView theme)
{
#define __ENUMERATE_COLOR_THEME(name, string) \
    if (theme == string##sv)                  \
        return ColorTheme::name;
    ENUMERATE_COLOR_THEMES(__ENUMERATE_COLOR_THEME)
#undef __ENUMERATE_COLOR_THEME
    return {};
}

static constexpr StringView horizontal_tab_min_width_preset_to_string(HorizontalTabMinWidthPreset preset)
{
    switch (preset) {
    case HorizontalTabMinWidthPreset::Small:
        return "small"sv;
    case HorizontalTabMinWidthPreset::Medium:
        return "medium"sv;
    case HorizontalTabMinWidthPreset::Large:
        return "large"sv;
    }
    VERIFY_NOT_REACHED();
}

static constexpr Optional<HorizontalTabMinWidthPreset> horizontal_tab_min_width_preset_from_string(StringView name)
{
    if (name == "small"sv)
        return HorizontalTabMinWidthPreset::Small;
    if (name == "medium"sv)
        return HorizontalTabMinWidthPreset::Medium;
    if (name == "large"sv)
        return HorizontalTabMinWidthPreset::Large;
    return {};
}

static constexpr StringView vertical_tabs_position_to_string(VerticalTabsPosition position)
{
    switch (position) {
    case VerticalTabsPosition::Left:
        return "left"sv;
    case VerticalTabsPosition::Right:
        return "right"sv;
    }
    VERIFY_NOT_REACHED();
}

static constexpr Optional<VerticalTabsPosition> vertical_tabs_position_from_string(StringView position)
{
    if (position == "left"sv)
        return VerticalTabsPosition::Left;
    if (position == "right"sv)
        return VerticalTabsPosition::Right;
    return {};
}

static constexpr StringView tab_processes_to_string(TabProcesses tab_processes)
{
    switch (tab_processes) {
    case TabProcesses::PerTab:
        return "perTab"sv;
    case TabProcesses::PerOrigin:
        return "perOrigin"sv;
    case TabProcesses::PerSite:
        return "perSite"sv;
    case TabProcesses::PerTabWithoutSiteIsolation:
        break;
    }
    VERIFY_NOT_REACHED();
}

static constexpr Optional<TabProcesses> tab_processes_from_string(StringView tab_processes)
{
    if (tab_processes == "perTab"sv)
        return TabProcesses::PerTab;
    if (tab_processes == "perOrigin"sv)
        return TabProcesses::PerOrigin;
    if (tab_processes == "perSite"sv)
        return TabProcesses::PerSite;
    return {};
}

static bool json_value_matches_type(JsonValue const& value, JsonValue::Type type)
{
    switch (type) {
    case JsonValue::Type::Null:
        return value.is_null();
    case JsonValue::Type::Bool:
        return value.is_bool();
    case JsonValue::Type::Number:
        return value.is_number();
    case JsonValue::Type::String:
        return value.is_string();
    case JsonValue::Type::Array:
        return value.is_array();
    case JsonValue::Type::Object:
        return value.is_object();
    }

    VERIFY_NOT_REACHED();
}

static bool json_array_contains_only_type(JsonArray const& array, JsonValue::Type type)
{
    bool contains_only_type = true;

    array.for_each([&](JsonValue const& value) {
        if (!json_value_matches_type(value, type))
            contains_only_type = false;
    });

    return contains_only_type;
}

static bool config_variable_value_is_valid(ConfigVariableDefinition const& variable, JsonValue const& value)
{
    if (!json_value_matches_type(value, variable.default_value.type()))
        return false;

    if (variable.id == ConfigVariableID::VerticalTabsHoverExpandDelay || variable.id == ConfigVariableID::VerticalTabsHoverExpandAnimationDuration) {
        auto milliseconds = value.get_int();
        return milliseconds.has_value() && *milliseconds >= 0 && value.get_double_with_precision_loss().value() == *milliseconds;
    }

#if defined(LADYBIRD_HAS_UPDATE_CHECK)
    if (variable.id == ConfigVariableID::UpdateCheckInterval) {
        auto minutes = value.get_integer<u32>();
        return minutes.has_value() && *minutes >= 5 && value.get_double_with_precision_loss() == minutes;
    }
#endif

    if (variable.id == ConfigVariableID::MaximumDiskCacheSize) {
        auto size = value.get_integer<u64>();
        return size.has_value() && *size > 0 && *size <= NumericLimits<i64>::max() / MiB
            && value.get_double_with_precision_loss() == size;
    }

    if (variable.default_value.is_array() && variable.array_element_type.has_value())
        return json_array_contains_only_type(value.as_array(), *variable.array_element_type);

    return true;
}

void Settings::load_from_json(JsonValue const& json_value)
{
    auto const& json = json_value.as_object();
    m_first_run_complete = json.get_bool(FIRST_RUN_COMPLETE_KEY).value_or(false);
    if (auto directory = json.get_string(LAST_OPEN_DIRECTORY_KEY); directory.has_value())
        m_last_open_directory = directory->to_byte_string();

    if (auto window_settings = json.get(WINDOW_SETTINGS_KEY); window_settings.has_value())
        m_window_settings = parse_window_settings(*window_settings);

    if (auto new_tab_page_url = json.get_string(NEW_TAB_PAGE_URL_KEY); new_tab_page_url.has_value()) {
        if (auto parsed_new_tab_page_url = URL::Parser::basic_parse(*new_tab_page_url); parsed_new_tab_page_url.has_value())
            m_new_tab_page_url = parsed_new_tab_page_url.release_value();
    }

    m_restore_previous_session = json.get_bool(RESTORE_PREVIOUS_SESSION_KEY).value_or(false);

    if (auto languages = json.get(LANGUAGES_KEY); languages.has_value())
        m_languages = parse_json_languages(*languages);

    m_translation_prefers_higher_quality = json.get_bool(TRANSLATION_PREFERS_HIGHER_QUALITY_KEY).value_or(false);

    if (auto appearance = json.get(APPEARANCE_KEY); appearance.has_value())
        m_appearance = parse_appearance(*appearance);

    if (auto content_settings = json.get(CONTENT_SETTINGS_KEY); content_settings.has_value())
        m_content_settings = parse_content_settings(*content_settings);

    if (auto tab_settings = json.get(TAB_SETTINGS_KEY); tab_settings.has_value())
        m_tab_settings = parse_tab_settings(*tab_settings);

    if (auto browsing_behavior = json.get(BROWSING_BEHAVIOR_KEY); browsing_behavior.has_value())
        m_browsing_behavior = parse_browsing_behavior(*browsing_behavior);

    if (auto search_engine = json.get_object(SEARCH_ENGINE_KEY); search_engine.has_value()) {
        if (auto custom_engines = search_engine->get_array(SEARCH_ENGINE_CUSTOM_KEY); custom_engines.has_value()) {
            custom_engines->for_each([&](JsonValue const& engine) {
                auto custom_engine = parse_custom_search_engine(engine);
                if (!custom_engine.has_value() || find_search_engine_by_name(custom_engine->name).has_value())
                    return;

                m_custom_search_engines.append(custom_engine.release_value());
            });
        }

        if (auto search_engine_name = search_engine->get_string(SEARCH_ENGINE_SELECTION_KEY); search_engine_name.has_value())
            m_search_engine_settings.engine = find_search_engine_by_name(*search_engine_name);

        m_search_engine_settings.suggestions = search_engine->get_bool(SEARCH_SUGGESTIONS_ENABLED_KEY).value_or(false);
    }

    auto load_site_setting = [&](AutoplaySiteSetting& site_setting, StringView key) {
        auto saved_settings = json.get_object(key);
        if (!saved_settings.has_value())
            return;

        if (auto policy = saved_settings->get_string(SITE_SETTING_POLICY_KEY); policy.has_value() && policy->is_ascii()) {
            auto policy_utf16 = Utf16View::from_ascii(*policy);
            if (auto parsed = Web::HTML::autoplay_policy_from_string(policy_utf16); parsed.has_value())
                site_setting.policy = *parsed;
        }

        if (auto site_filters = saved_settings->get_array(SITE_SETTING_SITE_FILTERS_KEY); site_filters.has_value()) {
            site_setting.site_filters.clear();

            site_filters->for_each([&](JsonValue const& site_filter) {
                if (!site_filter.is_object())
                    return;

                auto filter = site_filter.as_object().get_string(SITE_SETTING_FILTER_KEY);
                auto policy = site_filter.as_object().get_string(SITE_SETTING_POLICY_KEY);
                if (!filter.has_value() || filter->is_empty() || !policy.has_value() || !policy->is_ascii())
                    return;

                auto policy_utf16 = Utf16View::from_ascii(*policy);
                if (auto parsed = Web::HTML::autoplay_policy_from_string(policy_utf16); parsed.has_value())
                    site_setting.site_filters.set(*filter, *parsed);
            });
        }
    };

    load_site_setting(m_autoplay, AUTOPLAY_KEY);

    for (auto name : Web::Permissions::PERMISSION_NAMES) {
        if (auto setting = json.get_object(Web::Permissions::to_string(name)); setting.has_value()) {
            if (auto policy = setting->get_string(SITE_SETTING_POLICY_KEY); policy == "ask"sv)
                m_permission_policies.set(name, PermissionPolicy::Ask);
            else if (policy == "block"sv)
                m_permission_policies.set(name, PermissionPolicy::Block);
        }
    }

    if (auto global_privacy_control = json.get_bool(GLOBAL_PRIVACY_CONTROL_KEY); global_privacy_control.has_value())
        m_global_privacy_control = *global_privacy_control ? GlobalPrivacyControl::Yes : GlobalPrivacyControl::No;

    if (auto crash_report_sending = json.get_string(CRASH_REPORT_SENDING_KEY); crash_report_sending.has_value())
        m_crash_report_sending = crash_report_sending_from_string(*crash_report_sending);

    if (auto background_networking = json.get_object(BACKGROUND_NETWORKING_KEY); background_networking.has_value()) {
        if (auto enabled = background_networking->get_bool(BACKGROUND_NETWORKING_ENABLED_KEY); enabled.has_value())
            m_background_networking_enabled = *enabled;

        if (auto features = background_networking->get_object(BACKGROUND_NETWORKING_FEATURES_KEY); features.has_value()) {
            if (auto filter_list_updates_enabled = features->get_bool(CONTENT_BLOCKER_SUBSCRIPTION_UPDATES_KEY); filter_list_updates_enabled.has_value())
                m_filter_list_updates_enabled = *filter_list_updates_enabled;
#if defined(LADYBIRD_HAS_UPDATE_CHECK)
            if (auto update_checks_enabled = features->get_bool(UPDATE_CHECKS_KEY); update_checks_enabled.has_value())
                m_update_checks_enabled = *update_checks_enabled;
#endif
        }
    }

    if (auto content_blockers = json.get_object(CONTENT_BLOCKERS_KEY); content_blockers.has_value()) {
        if (auto content_blocker_enabled = content_blockers->get_bool(CONTENT_BLOCKER_ENABLED_KEY); content_blocker_enabled.has_value())
            m_content_blocker_enabled = *content_blocker_enabled;

        if (auto sites = content_blockers->get_array(CONTENT_BLOCKER_DISABLED_SITES_KEY); sites.has_value()) {
            sites->for_each([&](JsonValue const& entry) {
                if (!entry.is_string())
                    return;
                if (auto host = Web::canonical_content_blocking_host(entry.as_string()); host.has_value())
                    m_content_blocker_disabled_sites.set(host.release_value());
            });
        }

        if (auto built_in_lists = content_blockers->get_object(CONTENT_BLOCKER_BUILT_IN_LISTS_KEY); built_in_lists.has_value()) {
            for (auto& list : m_content_blocker_lists)
                list.enabled = built_in_lists->get_bool(list.identifier).value_or(list.enabled);
        }

        for (auto key : { CONTENT_BLOCKER_CUSTOM_SUBSCRIPTIONS_KEY, CONTENT_BLOCKER_LOCAL_LISTS_KEY }) {
            auto lists = content_blockers->get_array(key);
            if (!lists.has_value())
                continue;
            for (auto const& value : lists->values()) {
                if (!value.is_object())
                    continue;
                auto identifier = value.as_object().get_string(CONTENT_BLOCKER_IDENTIFIER_KEY);
                auto enabled = value.as_object().get_bool(CONTENT_BLOCKER_ENABLED_KEY);
                auto source = value.as_object().get_string(key == CONTENT_BLOCKER_CUSTOM_SUBSCRIPTIONS_KEY ? CONTENT_BLOCKER_URL_KEY : CONTENT_BLOCKER_NAME_KEY);
                if (!identifier.has_value() || !is_valid_content_blocker_list_identifier(*identifier) || !enabled.has_value() || !source.has_value() || content_blocker_list(*identifier).has_value())
                    continue;
                Optional<URL::URL> url;
                if (key == CONTENT_BLOCKER_CUSTOM_SUBSCRIPTIONS_KEY) {
                    url = URL::Parser::basic_parse(*source);
                    if (!url.has_value() || !(url->scheme() == "http"sv || url->scheme() == "https"sv))
                        continue;
                }
                m_content_blocker_lists.append({ *identifier, *source, move(url), *enabled });
            }
        }

        if (auto filters = content_blockers->get_string(CONTENT_BLOCKER_CUSTOM_FILTERS_KEY); filters.has_value())
            m_custom_content_blocker_filters = *filters;
    }

    if (auto dns_settings = json.get(DNS_SETTINGS_KEY); dns_settings.has_value()) {
        m_dns_settings = parse_dns_settings(*dns_settings);
        if (dns_settings->is_object()) {
            m_dns_settings_are_automatic = !m_dns_settings.has<SystemDNS>() && dns_settings->as_object().get_bool("auto"sv).value_or(false);
            if (auto exceptions = dns_settings->as_object().get("exceptions"sv); exceptions.has_value())
                m_dns_exceptions = parse_dns_exceptions(*exceptions);
        }
    }

    if (auto config_variables = json.get_object(CONFIG_VARIABLES_KEY); config_variables.has_value()) {
        for (auto const& variable : config_variable_definitions()) {
            if (auto value = config_variables->get(variable.name); value.has_value()) {
                if (config_variable_value_is_valid(variable, *value))
                    m_config_variables[static_cast<size_t>(variable.id)] = *value;
            }
        }
    }
}

Settings Settings::create_from_json(JsonValue const& json)
{
    Settings settings { {} };
    settings.load_from_json(json);
    return settings;
}

void Settings::replace_with_json(JsonValue const& json, PersistChange persist_change)
{
    auto previous_config_variables = m_config_variables;
    auto previous_settings = serialize_json();

    // NB: Loading only sets what the JSON has, so what it leaves out must go back to its default first.
    reset_to_defaults();
    load_from_json(json);
    if (persist_change == PersistChange::Yes)
        persist_settings();

    // NB: Observers can do a lot of work, such as reloading the content blocker lists or reconfiguring DNS, so they only
    //     hear of what changed.
    auto current_settings = serialize_json();
    auto changed = [&](StringView key) {
        auto previous = previous_settings.as_object().get(key);
        auto current = current_settings.as_object().get(key);
        if (previous.has_value() != current.has_value())
            return true;
        return previous.has_value() && !previous->equals(*current);
    };
    auto new_tab_page_url_changed = changed(NEW_TAB_PAGE_URL_KEY);
    auto restore_previous_session_changed = changed(RESTORE_PREVIOUS_SESSION_KEY);
    auto languages_changed = changed(LANGUAGES_KEY);
    auto appearance_changed = changed(APPEARANCE_KEY);
    auto content_settings_changed = changed(CONTENT_SETTINGS_KEY);
    auto tab_settings_changed = changed(TAB_SETTINGS_KEY);
    auto browsing_behavior_changed = changed(BROWSING_BEHAVIOR_KEY);
    auto search_engine_settings_changed = changed(SEARCH_ENGINE_KEY);
    auto autoplay_settings_changed = changed(AUTOPLAY_KEY);
    auto global_privacy_control_changed = changed(GLOBAL_PRIVACY_CONTROL_KEY);
    auto crash_report_sending_changed = changed(CRASH_REPORT_SENDING_KEY);
    auto dns_settings_changed = changed(DNS_SETTINGS_KEY);
    auto background_networking_settings_changed = changed(BACKGROUND_NETWORKING_KEY);
    auto content_blocker_settings_changed = changed(CONTENT_BLOCKERS_KEY);

    Vector<Web::Permissions::PermissionName> changed_site_permissions;
    for (auto name : Web::Permissions::PERMISSION_NAMES) {
        if (changed(Web::Permissions::to_string(name)))
            changed_site_permissions.append(name);
    }

    for (auto& observer : m_observers) {
        if (new_tab_page_url_changed)
            observer.new_tab_page_url_changed();
        if (restore_previous_session_changed)
            observer.restore_previous_session_changed();
        if (languages_changed)
            observer.languages_changed();
        if (appearance_changed)
            observer.appearance_changed();
        if (content_settings_changed)
            observer.content_settings_changed();
        if (tab_settings_changed)
            observer.tab_settings_changed();
        if (browsing_behavior_changed)
            observer.browsing_behavior_changed();
        if (search_engine_settings_changed)
            observer.search_engine_settings_changed();
        if (autoplay_settings_changed)
            observer.autoplay_settings_changed();
        for (auto name : changed_site_permissions)
            observer.permission_settings_changed(name);
        if (global_privacy_control_changed)
            observer.global_privacy_control_changed();
        if (crash_report_sending_changed)
            observer.crash_report_sending_changed();
        if (dns_settings_changed)
            observer.dns_settings_changed();
        if (background_networking_settings_changed)
            observer.background_networking_settings_changed();
        if (content_blocker_settings_changed)
            observer.content_blocker_settings_changed();
    }

    for (auto const& variable : config_variable_definitions()) {
        auto index = static_cast<size_t>(variable.id);
        if (m_config_variables[index].equals(previous_config_variables[index]))
            continue;
        for (auto& observer : m_observers)
            observer.config_variable_changed(variable.id);
    }
}

// NB: Changes go down into objects, so that two processes that change different members of one object, like the zoom
//     and the forced dark mode of different sites, do not undo each other.
JsonObject Settings::changes_between(JsonObject const& from, JsonObject const& to)
{
    JsonObject changes;
    to.for_each_member([&](auto const& key, auto const& value) {
        auto previous = from.get(key);
        if (previous.has_value() && previous->equals(value))
            return;
        if (previous.has_value() && previous->is_object() && value.is_object())
            changes.set(key, changes_between(previous->as_object(), value.as_object()));
        else
            changes.set(key, value);
    });
    from.for_each_member([&](auto const& key, auto const&) {
        if (!to.has(key))
            changes.set(key, JsonValue {});
    });
    return changes;
}

void Settings::apply_changes(JsonObject& settings, JsonObject const& changes)
{
    changes.for_each_member([&](auto const& key, auto const& value) {
        if (value.is_null()) {
            settings.remove(key);
            return;
        }
        if (value.is_object()) {
            // NB: A change to an object that is not here yet still carries no removed members into it.
            if (!settings.get_object(key).has_value())
                settings.set(key, JsonObject {});
            apply_changes(*settings.get_object(key), value.as_object());
            return;
        }
        settings.set(key, value);
    });
}

Settings Settings::create(ByteString settings_path, Vector<String> platform_languages)
{
    Settings settings { move(settings_path) };

    // The user's first platform language, then that language alone (en-US, then en): the list a browser starts with.
    platform_languages.remove_all_matching([](auto const& language) { return !Unicode::is_locale_available(language); });
    if (!platform_languages.is_empty()) {
        Vector<String> languages { platform_languages.first() };
        if (auto separator = languages.first().find_byte_offset('-'); separator.has_value()) {
            auto language = MUST(languages.first().substring_from_byte_offset(0, *separator));
            if (Unicode::is_locale_available(language))
                languages.append(move(language));
        }
        settings.m_languages = move(languages);
    }

    auto settings_json = read_json_file(settings.m_settings_path);
    if (settings_json.is_error()) {
        warnln("Unable to read Ladybird settings: {}", settings_json.error());
        return settings;
    }

    settings.load_from_json(settings_json.value());

    return settings;
}

Settings::Settings(ByteString settings_path)
    : m_settings_path(move(settings_path))
{
    reset_to_defaults();
}

void Settings::reset_to_defaults()
{
    static_cast<SettingsData&>(*this) = SettingsData();

    m_new_tab_page_url = default_new_tab_page_url();
    m_languages = Web::default_preferred_languages();

    for (auto const& variable : config_variable_definitions()) {
        m_config_variables[static_cast<size_t>(variable.id)] = variable.default_value;
    }

    enum class ListCategory {
        General,
        Language,
    };
    auto add_list = [&](StringView identifier, StringView name, StringView description, StringView url, ListCategory category = ListCategory::General) {
        m_content_blocker_lists.append({ MUST(String::from_utf8(identifier)), MUST(String::from_utf8(name)),
            URL::Parser::basic_parse(url), false, true, category == ListCategory::Language, MUST(String::from_utf8(description)) });
    };
    add_list("easyList"sv, "EasyList"sv, "Blocks advertising on English-language websites."sv, "https://easylist.to/easylist/easylist.txt"sv);
    add_list("easyPrivacy"sv, "EasyPrivacy"sv, "Blocks tracking scripts, pixels, and other tracking requests."sv, "https://easylist.to/easylist/easyprivacy.txt"sv);
    add_list("easyListCookie"sv, "EasyList Cookie List"sv, "Blocks cookie banners and other cookie notices."sv, "https://secure.fanboy.co.nz/fanboy-cookiemonster.txt"sv);
    add_list("fanboyAnnoyances"sv, "Fanboy's Annoyance List"sv, "Blocks pop-ups, social widgets, newsletters, and other annoyances."sv, "https://secure.fanboy.co.nz/fanboy-annoyance.txt"sv);
    add_list("fanboySocial"sv, "Fanboy's Social Blocking List"sv, "Blocks social media widgets and other social content."sv, "https://easylist.to/easylist/fanboy-social.txt"sv);
    add_list("adblockWarningRemoval"sv, "Adblock Warning Removal List"sv, "Blocks warnings aimed at people who use a content blocker."sv, "https://easylist-downloads.adblockplus.org/antiadblockfilters.txt"sv);
    add_list("abpindo"sv, "ABPindo"sv, "Blocks advertising on Indonesian and Malaysian websites."sv, "https://raw.githubusercontent.com/heradhis/indonesianadblockrules/master/subscriptions/abpindo.txt"sv, ListCategory::Language);
    add_list("abpvn"sv, "ABPVN List"sv, "Blocks advertising on Vietnamese websites."sv, "https://abpvn.com/filter/abpvn-IPl6HE.txt"sv, ListCategory::Language);
    add_list("bulgarianList"sv, "Bulgarian list"sv, "Blocks advertising on Bulgarian websites."sv, "https://stanev.org/abp/adblock_bg.txt"sv, ListCategory::Language);
    add_list("nordicFilters"sv, "Dandelion Sprout's Nordic Filters"sv, "Blocks advertising on Nordic-language websites."sv, "https://raw.githubusercontent.com/DandelionSprout/adfilt/master/NorwegianExperimentalList%20alternate%20versions/NordicFiltersABP-Inclusion.txt"sv, ListCategory::Language);
    add_list("easyListChina"sv, "EasyList China"sv, "Blocks advertising on Chinese websites."sv, "https://easylist-downloads.adblockplus.org/easylistchina.txt"sv, ListCategory::Language);
    add_list("easyListCzechAndSlovak"sv, "EasyList Czech and Slovak"sv, "Blocks advertising on Czech and Slovak websites."sv, "https://raw.githubusercontent.com/tomasko126/easylistczechandslovak/master/filters.txt"sv, ListCategory::Language);
    add_list("easyListDutch"sv, "EasyList Dutch"sv, "Blocks advertising on Dutch websites."sv, "https://easylist-downloads.adblockplus.org/easylistdutch.txt"sv, ListCategory::Language);
    add_list("easyListGermany"sv, "EasyList Germany"sv, "Blocks advertising on German websites."sv, "https://easylist.to/easylistgermany/easylistgermany.txt"sv, ListCategory::Language);
    add_list("easyListHebrew"sv, "EasyList Hebrew"sv, "Blocks advertising on Hebrew-language websites."sv, "https://raw.githubusercontent.com/easylist/EasyListHebrew/master/EasyListHebrew.txt"sv, ListCategory::Language);
    add_list("easyListItaly"sv, "EasyList Italy"sv, "Blocks advertising on Italian websites."sv, "https://easylist-downloads.adblockplus.org/easylistitaly.txt"sv, ListCategory::Language);
    add_list("easyListLithuania"sv, "EasyList Lithuania"sv, "Blocks advertising on Lithuanian websites."sv, "https://raw.githubusercontent.com/EasyList-Lithuania/easylist_lithuania/master/easylistlithuania.txt"sv, ListCategory::Language);
    add_list("easyListPolish"sv, "EasyList Polish"sv, "Blocks advertising on Polish websites."sv, "https://easylist-downloads.adblockplus.org/easylistpolish.txt"sv, ListCategory::Language);
    add_list("easyListPortuguese"sv, "EasyList Portuguese"sv, "Blocks advertising on Portuguese-language websites."sv, "https://easylist-downloads.adblockplus.org/easylistportuguese.txt"sv, ListCategory::Language);
    add_list("easyListSpanish"sv, "EasyList Spanish"sv, "Blocks advertising on Spanish-language websites."sv, "https://easylist-downloads.adblockplus.org/easylistspanish.txt"sv, ListCategory::Language);
    add_list("indianList"sv, "IndianList"sv, "Blocks advertising on websites in languages of India and Sri Lanka."sv, "https://easylist-downloads.adblockplus.org/indianlist.txt"sv, ListCategory::Language);
    add_list("koreanList"sv, "KoreanList"sv, "Blocks advertising on Korean websites."sv, "https://easylist-downloads.adblockplus.org/koreanlist.txt"sv, ListCategory::Language);
    add_list("latvianList"sv, "Latvian List"sv, "Blocks advertising on Latvian websites."sv, "https://raw.githubusercontent.com/Latvian-List/adblock-latvian/master/lists/latvian-list.txt"sv, ListCategory::Language);
    add_list("listeAR"sv, "Liste AR"sv, "Blocks advertising on Arabic websites."sv, "https://easylist-downloads.adblockplus.org/liste_ar.txt"sv, ListCategory::Language);
    add_list("listeFR"sv, "Liste FR"sv, "Blocks advertising on French websites."sv, "https://easylist-downloads.adblockplus.org/liste_fr.txt"sv, ListCategory::Language);
    add_list("roList"sv, "ROList"sv, "Blocks advertising on Romanian websites."sv, "https://zoso.ro/pages/rolist.txt"sv, ListCategory::Language);
    add_list("ruAdList"sv, "RU AdList"sv, "Blocks advertising on Russian and Ukrainian websites."sv, "https://easylist-downloads.adblockplus.org/ruadlist.txt"sv, ListCategory::Language);
}

JsonValue Settings::serialize_json(SerializationTarget target) const
{
    JsonObject settings;
    settings.set(FIRST_RUN_COMPLETE_KEY, m_first_run_complete);
    if (target == SerializationTarget::Profile && !m_last_open_directory.is_empty())
        settings.set(LAST_OPEN_DIRECTORY_KEY, m_last_open_directory.view());
    settings.set(NEW_TAB_PAGE_URL_KEY, m_new_tab_page_url.serialize());
    settings.set(RESTORE_PREVIOUS_SESSION_KEY, m_restore_previous_session);

    JsonObject window_settings;
    if (m_window_settings.position.has_value()) {
        JsonObject position;
        position.set(WINDOW_X_KEY, m_window_settings.position->x());
        position.set(WINDOW_Y_KEY, m_window_settings.position->y());
        window_settings.set(WINDOW_POSITION_KEY, move(position));
    }

    JsonObject window_size;
    window_size.set(WINDOW_WIDTH_KEY, m_window_settings.size.width());
    window_size.set(WINDOW_HEIGHT_KEY, m_window_settings.size.height());
    window_settings.set(WINDOW_SIZE_KEY, move(window_size));
    window_settings.set(WINDOW_MAXIMIZED_KEY, m_window_settings.maximized);
    settings.set(WINDOW_SETTINGS_KEY, move(window_settings));

    JsonArray languages;
    languages.ensure_capacity(m_languages.size());
    for (auto const& language : m_languages)
        languages.must_append(language);
    settings.set(LANGUAGES_KEY, move(languages));
    settings.set(TRANSLATION_PREFERS_HIGHER_QUALITY_KEY, m_translation_prefers_higher_quality);

    JsonObject appearance;
    appearance.set(SHOW_ALL_TABS_BUTTON_KEY, m_appearance.show_all_tabs_button);
    appearance.set(SHOW_SIDEBAR_BUTTON_KEY, m_appearance.show_sidebar_button);
    appearance.set(SHOW_HOME_BUTTON_KEY, m_appearance.show_home_button);
    appearance.set(SHOW_MENU_BAR_KEY, m_appearance.show_menu_bar);
    appearance.set(ALWAYS_SHOW_SCROLLBARS_KEY, m_appearance.always_show_scrollbars);
    appearance.set(SHOW_BOOKMARKS_BAR_KEY, show_bookmarks_bar_to_string(m_appearance.show_bookmarks_bar));
    appearance.set(INTERFACE_THEME_KEY, theme_preference_to_string(m_appearance.interface_theme));
    appearance.set(WEBSITE_COLOR_SCHEME_KEY, theme_preference_to_string(m_appearance.website_color_scheme));
    appearance.set(COLOR_THEME_KEY, color_theme_to_string(m_appearance.color_theme));
    settings.set(APPEARANCE_KEY, move(appearance));

    JsonObject zoom_per_host;
    for (auto const& [host, zoom_level] : m_content_settings.zoom_per_host)
        zoom_per_host.set(host, zoom_level);

    JsonObject content_settings;
    content_settings.set(DEFAULT_ZOOM_LEVEL_FACTOR_KEY, m_content_settings.default_zoom_level_factor);
    content_settings.set(ZOOM_PER_HOST_KEY, move(zoom_per_host));
    content_settings.set(ENABLE_FORCE_DARK_KEY, m_content_settings.enable_force_dark);
    JsonObject force_dark_per_host;
    for (auto const& [host, enabled] : m_content_settings.force_dark_per_host)
        force_dark_per_host.set(host, enabled);
    content_settings.set(FORCE_DARK_PER_HOST_KEY, move(force_dark_per_host));
    settings.set(CONTENT_SETTINGS_KEY, move(content_settings));

    JsonObject tab_settings;
    tab_settings.set(HORIZONTAL_TAB_MIN_WIDTH_PRESET_KEY, horizontal_tab_min_width_preset_to_string(m_tab_settings.horizontal_tab_min_width_preset));
    tab_settings.set(VERTICAL_TABS_ENABLED_KEY, m_tab_settings.vertical_tabs_enabled);
    tab_settings.set(VERTICAL_TABS_EXPANDED_KEY, m_tab_settings.vertical_tabs_expanded);
    tab_settings.set(VERTICAL_TABS_EXPAND_ON_HOVER_KEY, m_tab_settings.vertical_tabs_expand_on_hover);
    tab_settings.set(VERTICAL_TABS_POSITION_KEY, vertical_tabs_position_to_string(m_tab_settings.vertical_tabs_position));
    if (m_tab_settings.vertical_tabs_expanded_width.has_value())
        tab_settings.set(VERTICAL_TABS_EXPANDED_WIDTH_KEY, *m_tab_settings.vertical_tabs_expanded_width);
    if (m_tab_settings.extension_side_panel_width.has_value())
        tab_settings.set(EXTENSION_SIDE_PANEL_WIDTH_KEY, *m_tab_settings.extension_side_panel_width);
    tab_settings.set(EVERYTHING_IN_SIDEBAR_KEY, m_tab_settings.everything_in_sidebar);
    tab_settings.set(DISCARD_HIDDEN_TABS_AFTER_MINUTES_KEY, m_tab_settings.discard_hidden_tabs_after_minutes);
    tab_settings.set(TAB_PROCESSES_KEY, tab_processes_to_string(m_tab_settings.tab_processes));
    tab_settings.set(KEEP_SPARE_WEB_CONTENT_PROCESS_KEY, m_tab_settings.keep_spare_web_content_process);
    settings.set(TAB_SETTINGS_KEY, move(tab_settings));

    JsonObject browsing_behavior;
    browsing_behavior.set(ENABLE_AUTOSCROLL_KEY, m_browsing_behavior.enable_autoscroll);
    browsing_behavior.set(ENABLE_PRIMARY_PASTE_KEY, m_browsing_behavior.enable_primary_paste);
    settings.set(BROWSING_BEHAVIOR_KEY, move(browsing_behavior));

    JsonArray custom_search_engines;
    custom_search_engines.ensure_capacity(m_custom_search_engines.size());

    for (auto const& engine : m_custom_search_engines) {
        JsonObject search_engine;
        search_engine.set(SEARCH_ENGINE_NAME_KEY, engine.name);
        search_engine.set(SEARCH_ENGINE_URL_KEY, engine.query_url);
        if (engine.suggestions_url.has_value())
            search_engine.set(SEARCH_SUGGESTIONS_URL_KEY, *engine.suggestions_url);

        custom_search_engines.must_append(move(search_engine));
    }

    JsonObject search_engine;
    if (!custom_search_engines.is_empty())
        search_engine.set(SEARCH_ENGINE_CUSTOM_KEY, move(custom_search_engines));
    search_engine.set(SEARCH_ENGINE_SELECTION_KEY, m_search_engine_settings.engine.has_value() ? JsonValue(m_search_engine_settings.engine->name) : JsonValue {});

    search_engine.set(SEARCH_SUGGESTIONS_ENABLED_KEY, m_search_engine_settings.suggestions);
    settings.set(SEARCH_ENGINE_KEY, move(search_engine));

    auto save_site_setting = [&](AutoplaySiteSetting const& site_setting, StringView key) {
        JsonArray site_filters;
        site_filters.ensure_capacity(site_setting.site_filters.size());

        for (auto const& [filter, policy] : site_setting.site_filters) {
            JsonObject site_filter;
            site_filter.set(SITE_SETTING_FILTER_KEY, filter);
            site_filter.set(SITE_SETTING_POLICY_KEY, MUST(Web::HTML::autoplay_policy_to_string(policy).to_utf8()));
            site_filters.must_append(move(site_filter));
        }

        JsonObject setting;
        setting.set(SITE_SETTING_POLICY_KEY, MUST(Web::HTML::autoplay_policy_to_string(site_setting.policy).to_utf8()));
        setting.set(SITE_SETTING_SITE_FILTERS_KEY, move(site_filters));

        settings.set(key, move(setting));
    };

    save_site_setting(m_autoplay, AUTOPLAY_KEY);

    for (auto name : Web::Permissions::PERMISSION_NAMES) {
        JsonObject setting;
        setting.set(SITE_SETTING_POLICY_KEY, permission_policy(name) == PermissionPolicy::Block ? "block"_string : "ask"_string);
        settings.set(Web::Permissions::to_string(name), move(setting));
    }

    settings.set(GLOBAL_PRIVACY_CONTROL_KEY, m_global_privacy_control == GlobalPrivacyControl::Yes);
    settings.set(CRASH_REPORT_SENDING_KEY, crash_report_sending_to_string(m_crash_report_sending));

    JsonObject background_network_features;
    background_network_features.set(CONTENT_BLOCKER_SUBSCRIPTION_UPDATES_KEY, m_filter_list_updates_enabled);
#if defined(LADYBIRD_HAS_UPDATE_CHECK)
    background_network_features.set(UPDATE_CHECKS_KEY, m_update_checks_enabled);
#endif

    JsonObject background_networking;
    background_networking.set(BACKGROUND_NETWORKING_ENABLED_KEY, m_background_networking_enabled);
    background_networking.set(BACKGROUND_NETWORKING_FEATURES_KEY, move(background_network_features));
    settings.set(BACKGROUND_NETWORKING_KEY, move(background_networking));

    JsonArray disabled_sites;
    disabled_sites.ensure_capacity(m_content_blocker_disabled_sites.size());
    for (auto const& host : m_content_blocker_disabled_sites)
        disabled_sites.must_append(host);

    JsonObject built_in_content_blocker_lists;
    JsonArray custom_content_blocker_subscriptions;
    JsonArray local_content_blocker_lists;
    for (auto const& list : m_content_blocker_lists) {
        if (list.built_in) {
            built_in_content_blocker_lists.set(list.identifier, list.enabled);
            continue;
        }
        JsonObject object;
        object.set(CONTENT_BLOCKER_IDENTIFIER_KEY, list.identifier);
        object.set(CONTENT_BLOCKER_ENABLED_KEY, list.enabled);
        if (list.url.has_value()) {
            object.set(CONTENT_BLOCKER_URL_KEY, list.url->serialize());
            custom_content_blocker_subscriptions.must_append(move(object));
        } else {
            object.set(CONTENT_BLOCKER_NAME_KEY, list.name);
            local_content_blocker_lists.must_append(move(object));
        }
    }

    JsonObject content_blockers;
    content_blockers.set(CONTENT_BLOCKER_ENABLED_KEY, m_content_blocker_enabled);
    content_blockers.set(CONTENT_BLOCKER_DISABLED_SITES_KEY, move(disabled_sites));
    content_blockers.set(CONTENT_BLOCKER_BUILT_IN_LISTS_KEY, move(built_in_content_blocker_lists));
    content_blockers.set(CONTENT_BLOCKER_CUSTOM_SUBSCRIPTIONS_KEY, move(custom_content_blocker_subscriptions));
    content_blockers.set(CONTENT_BLOCKER_LOCAL_LISTS_KEY, move(local_content_blocker_lists));
    content_blockers.set(CONTENT_BLOCKER_CUSTOM_FILTERS_KEY, m_custom_content_blocker_filters);
    settings.set(CONTENT_BLOCKERS_KEY, move(content_blockers));

    // dnsSettings :: ({ mode: "system" } | { mode: "custom", server: string, port: u16, type: "udp" | "tls" | "https", path?: string, auto: bool, forciblyEnabled: bool, dnssec: bool })
    //                & { exceptions: [string], proxy?: { server: string, resolvesAllHostnames: bool } }
    // The path is where a server of type "https" takes queries.
    JsonObject dns_settings;
    m_dns_settings.visit(
        [&](SystemDNS) {
            dns_settings.set("mode"sv, "system"sv);
        },
        [&](DNSOverTLS const& dot) {
            dns_settings.set("mode"sv, "custom"sv);
            dns_settings.set("server"sv, dot.server_address.view());
            dns_settings.set("port"sv, dot.port);
            dns_settings.set("type"sv, "tls"sv);
            dns_settings.set("dnssec"sv, dot.validate_dnssec_locally);
            dns_settings.set("forciblyEnabled"sv, m_dns_override_by_command_line);
        },
        [&](DNSOverUDP const& dns) {
            dns_settings.set("mode"sv, "custom"sv);
            dns_settings.set("server"sv, dns.server_address.view());
            dns_settings.set("port"sv, dns.port);
            dns_settings.set("type"sv, "udp"sv);
            dns_settings.set("dnssec"sv, dns.validate_dnssec_locally);
            dns_settings.set("forciblyEnabled"sv, m_dns_override_by_command_line);
        },
        [&](DNSOverHTTPS const& doh) {
            dns_settings.set("mode"sv, "custom"sv);
            dns_settings.set("server"sv, doh.server_address.view());
            dns_settings.set("port"sv, doh.port);
            dns_settings.set("type"sv, "https"sv);
            dns_settings.set("path"sv, doh.path.view());
            dns_settings.set("dnssec"sv, doh.validate_dnssec_locally);
            dns_settings.set("forciblyEnabled"sv, m_dns_override_by_command_line);
        });

    if (!m_dns_settings.has<SystemDNS>())
        dns_settings.set("auto"sv, m_dns_settings_are_automatic);

    JsonArray dns_exceptions;
    for (auto const& domain : m_dns_exceptions)
        dns_exceptions.must_append(domain);
    dns_settings.set("exceptions"sv, move(dns_exceptions));

    // Proxy-side resolution bypasses our DNS server and DNSSEC settings.
    // Settings exist without an application in tests, which have no proxies to speak of.
    HTTP::ProxyConfiguration proxy_configuration;
    if (Application::is_initialized())
        proxy_configuration = Application::request_server_options().proxy_configuration;
    auto resolves_hostnames = [](Optional<HTTP::Proxy> const& proxy) { return proxy.has_value() && proxy->resolves_hostnames(); };
    if (resolves_hostnames(proxy_configuration.http_proxy()) || resolves_hostnames(proxy_configuration.https_proxy())) {
        auto const& proxy = resolves_hostnames(proxy_configuration.https_proxy()) ? *proxy_configuration.https_proxy() : *proxy_configuration.http_proxy();

        JsonObject proxy_settings;
        proxy_settings.set("server"sv, MUST(proxy.host.contains(':') ? String::formatted("[{}]:{}", proxy.host, proxy.port) : String::formatted("{}:{}", proxy.host, proxy.port)));
        proxy_settings.set("resolvesAllHostnames"sv, resolves_hostnames(proxy_configuration.http_proxy()) && resolves_hostnames(proxy_configuration.https_proxy()));
        dns_settings.set("proxy"sv, move(proxy_settings));
    }

    settings.set(DNS_SETTINGS_KEY, move(dns_settings));

    JsonObject config_variables;
    for (auto const& variable : config_variable_definitions())
        config_variables.set(variable.name, m_config_variables[static_cast<size_t>(variable.id)]);
    settings.set(CONFIG_VARIABLES_KEY, move(config_variables));

    return settings;
}

ErrorOr<void> Settings::complete_first_run()
{
    auto was_complete = m_first_run_complete;
    m_first_run_complete = true;
    auto result = write_settings_file(serialize_json());
    if (result.is_error()) {
        m_first_run_complete = was_complete;
        return result.release_error();
    }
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

void Settings::set_last_open_directory(ByteString directory, IsPrivate is_private)
{
    if (is_private == IsPrivate::Yes) {
        m_private_last_open_directory = move(directory);
        return;
    }

    if (directory == m_last_open_directory && !m_last_save_failed)
        return;
    m_last_open_directory = move(directory);
    persist_settings();
}

WindowSettings Settings::parse_window_settings(JsonValue const& settings)
{
    if (!settings.is_object())
        return {};

    WindowSettings window_settings;

    if (auto position = settings.as_object().get_object(WINDOW_POSITION_KEY); position.has_value()) {
        auto x = position->get_integer<i32>(WINDOW_X_KEY);
        auto y = position->get_integer<i32>(WINDOW_Y_KEY);
        if (x.has_value() && y.has_value())
            window_settings.position = Gfx::IntPoint { *x, *y };
    }

    if (auto size = settings.as_object().get_object(WINDOW_SIZE_KEY); size.has_value()) {
        auto width = size->get_integer<i32>(WINDOW_WIDTH_KEY);
        auto height = size->get_integer<i32>(WINDOW_HEIGHT_KEY);
        if (width.has_value() && height.has_value() && *width > 0 && *height > 0)
            window_settings.size = Gfx::IntSize { *width, *height };
    }

    if (auto maximized = settings.as_object().get_bool(WINDOW_MAXIMIZED_KEY); maximized.has_value())
        window_settings.maximized = *maximized;

    return window_settings;
}

void Settings::set_window_settings(WindowSettings window_settings)
{
    m_window_settings = move(window_settings);
    persist_settings();
}

URL::URL const& Settings::default_new_tab_page_url()
{
    return URL::about_newtab();
}

void Settings::set_new_tab_page_url(URL::URL new_tab_page_url)
{
    m_new_tab_page_url = move(new_tab_page_url);
    persist_settings();

    for (auto& observer : m_observers)
        observer.new_tab_page_url_changed();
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

void Settings::set_restore_previous_session(bool restore_previous_session)
{
    m_restore_previous_session = restore_previous_session;
    persist_settings();

    for (auto& observer : m_observers)
        observer.restore_previous_session_changed();
}

Vector<String> Settings::parse_json_languages(JsonValue const& languages)
{
    if (!languages.is_array())
        return Web::default_preferred_languages();

    Vector<String> parsed_languages;
    parsed_languages.ensure_capacity(languages.as_array().size());

    languages.as_array().for_each([&](JsonValue const& language) {
        if (language.is_string() && Unicode::is_locale_available(language.as_string()))
            parsed_languages.append(language.as_string());
    });

    if (parsed_languages.is_empty())
        return Web::default_preferred_languages();

    return parsed_languages;
}

void Settings::set_languages(Vector<String> languages)
{
    m_languages = move(languages);
    persist_settings();

    for (auto& observer : m_observers)
        observer.languages_changed();
}

void Settings::set_translation_prefers_higher_quality(bool translation_prefers_higher_quality)
{
    m_translation_prefers_higher_quality = translation_prefers_higher_quality;
    persist_settings();
}

Appearance Settings::parse_appearance(JsonValue const& settings)
{
    if (!settings.is_object())
        return {};

    Appearance appearance;

    if (auto show_all_tabs_button = settings.as_object().get_bool(SHOW_ALL_TABS_BUTTON_KEY); show_all_tabs_button.has_value())
        appearance.show_all_tabs_button = *show_all_tabs_button;
    if (auto show_sidebar_button = settings.as_object().get_bool(SHOW_SIDEBAR_BUTTON_KEY); show_sidebar_button.has_value())
        appearance.show_sidebar_button = *show_sidebar_button;
    if (auto show_home_button = settings.as_object().get_bool(SHOW_HOME_BUTTON_KEY); show_home_button.has_value())
        appearance.show_home_button = *show_home_button;
    if (auto show_menu_bar = settings.as_object().get_bool(SHOW_MENU_BAR_KEY); show_menu_bar.has_value())
        appearance.show_menu_bar = *show_menu_bar;
    if (auto always_show_scrollbars = settings.as_object().get_bool(ALWAYS_SHOW_SCROLLBARS_KEY); always_show_scrollbars.has_value())
        appearance.always_show_scrollbars = *always_show_scrollbars;

    if (auto show_bookmarks_bar = settings.as_object().get_string(SHOW_BOOKMARKS_BAR_KEY); show_bookmarks_bar.has_value()) {
        if (auto parsed = bookmarks_bar_position_from_string(*show_bookmarks_bar); parsed.has_value())
            appearance.show_bookmarks_bar = *parsed;
    }
    if (auto interface_theme = settings.as_object().get_string(INTERFACE_THEME_KEY); interface_theme.has_value()) {
        if (auto parsed = theme_preference_from_string(*interface_theme); parsed.has_value())
            appearance.interface_theme = *parsed;
    }
    if (auto website_color_scheme = settings.as_object().get_string(WEBSITE_COLOR_SCHEME_KEY); website_color_scheme.has_value()) {
        if (auto parsed = theme_preference_from_string(*website_color_scheme); parsed.has_value())
            appearance.website_color_scheme = *parsed;
    }
    if (auto color_theme = settings.as_object().get_string(COLOR_THEME_KEY); color_theme.has_value()) {
        if (auto parsed = color_theme_from_string(*color_theme); parsed.has_value())
            appearance.color_theme = *parsed;
    }

    return appearance;
}

void Settings::set_appearance(Appearance appearance)
{
    m_appearance = appearance;
    persist_settings();

    for (auto& observer : m_observers)
        observer.appearance_changed();
}

ContentSettings Settings::parse_content_settings(JsonValue const& settings)
{
    if (!settings.is_object())
        return {};

    ContentSettings content_settings;

    if (auto default_zoom_level_factor = settings.as_object().get_double_with_precision_loss(DEFAULT_ZOOM_LEVEL_FACTOR_KEY); default_zoom_level_factor.has_value())
        content_settings.default_zoom_level_factor = *default_zoom_level_factor;
    if (auto zoom_per_host = settings.as_object().get_object(ZOOM_PER_HOST_KEY); zoom_per_host.has_value()) {
        zoom_per_host->for_each_member([&](auto const& host, JsonValue const& value) {
            if (auto zoom_level = value.get_double_with_precision_loss(); zoom_level.has_value())
                content_settings.zoom_per_host.set(host, *zoom_level);
        });
    }
    if (auto enable_force_dark = settings.as_object().get_bool(ENABLE_FORCE_DARK_KEY); enable_force_dark.has_value())
        content_settings.enable_force_dark = *enable_force_dark;

    if (auto per_host = settings.as_object().get_object(FORCE_DARK_PER_HOST_KEY); per_host.has_value()) {
        per_host->for_each_member([&](auto const& host, JsonValue const& value) {
            if (!host.is_empty() && value.is_bool())
                content_settings.force_dark_per_host.set(host, value.as_bool());
        });
    }

    return content_settings;
}

void Settings::set_content_settings(ContentSettings content_settings)
{
    m_content_settings = move(content_settings);
    persist_settings();

    for (auto& observer : m_observers)
        observer.content_settings_changed();
}

bool Settings::force_dark_for_host(StringView host) const
{
    if (host.is_empty())
        return m_content_settings.enable_force_dark;
    return m_content_settings.force_dark_per_host.get(host).value_or(m_content_settings.enable_force_dark);
}

void Settings::set_force_dark_for_host(String const& host, bool enabled)
{
    if (host.is_empty() || m_content_settings.force_dark_per_host.get(host) == enabled)
        return;
    m_content_settings.force_dark_per_host.set(host, enabled);
    persist_settings();
    for (auto& observer : m_observers)
        observer.content_settings_changed();
}

bool Settings::force_dark_for_host(StringView host, IsPrivate is_private) const
{
    if (is_private == IsPrivate::Yes) {
        if (auto enabled = m_private_force_dark_per_host.get(host); enabled.has_value())
            return *enabled;
    }
    return force_dark_for_host(host);
}

void Settings::set_force_dark_for_host(String const& host, bool enabled, IsPrivate is_private)
{
    if (is_private == IsPrivate::No) {
        set_force_dark_for_host(host, enabled);
        return;
    }
    if (host.is_empty() || m_private_force_dark_per_host.get(host) == enabled)
        return;
    m_private_force_dark_per_host.set(host, enabled);
    if (on_private_force_dark_change)
        on_private_force_dark_change(host, enabled);
    for (auto& observer : m_observers)
        observer.content_settings_changed();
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

void Settings::reset_private_force_dark_for_host(StringView host)
{
    if (!m_private_force_dark_per_host.remove(host))
        return;
    if (on_private_force_dark_change)
        on_private_force_dark_change(MUST(String::from_utf8(host)), {});
    for (auto& observer : m_observers)
        observer.content_settings_changed();
}

double Settings::zoom_for_host(StringView host, IsPrivate is_private) const
{
    if (is_private == IsPrivate::Yes) {
        if (auto zoom_level = m_private_zoom_per_host.get(host); zoom_level.has_value())
            return *zoom_level;
    }
    return zoom_for_host(host);
}

void Settings::set_zoom_for_host(String const& host, double zoom_level, IsPrivate is_private)
{
    if (is_private == IsPrivate::No) {
        set_zoom_for_host(host, zoom_level);
        return;
    }
    if (host.is_empty() || m_private_zoom_per_host.get(host) == zoom_level)
        return;
    m_private_zoom_per_host.set(host, zoom_level);
    for (auto& observer : m_observers)
        observer.content_settings_changed();
}

void Settings::forget_private_host_settings()
{
    m_private_force_dark_per_host.clear();
    m_private_zoom_per_host.clear();
    m_private_last_open_directory = {};
    if (on_private_host_settings_forgotten)
        on_private_host_settings_forgotten();
}

void Settings::reset_host_setting(HostSetting setting, Optional<StringView> host)
{
    auto reset = [&](auto& overrides) {
        if (host.has_value())
            return overrides.remove(*host);
        if (overrides.is_empty())
            return false;
        overrides.clear();
        return true;
    };

    auto changed = [&]() {
        switch (setting) {
        case HostSetting::Zoom:
            return reset(m_content_settings.zoom_per_host);
        case HostSetting::ForceDark:
            return reset(m_content_settings.force_dark_per_host);
        }
        VERIFY_NOT_REACHED();
    }();
    if (!changed)
        return;

    persist_settings();

    for (auto& observer : m_observers)
        observer.content_settings_changed();
}

double Settings::zoom_for_host(StringView host) const
{
    auto default_zoom_level_factor = m_content_settings.default_zoom_level_factor;
    if (host.is_empty())
        return default_zoom_level_factor;
    return m_content_settings.zoom_per_host.get(host).value_or(default_zoom_level_factor);
}

void Settings::set_zoom_for_host(String const& host, double zoom_level)
{
    if (host.is_empty())
        return;

    if (zoom_level == m_content_settings.default_zoom_level_factor) {
        if (!m_content_settings.zoom_per_host.remove(host))
            return;
    } else {
        if (m_content_settings.zoom_per_host.get(host) == zoom_level)
            return;
        m_content_settings.zoom_per_host.set(host, zoom_level);
    }

    persist_settings();

    for (auto& observer : m_observers)
        observer.content_settings_changed();
}

TabSettings Settings::parse_tab_settings(JsonValue const& settings)
{
    if (!settings.is_object())
        return {};

    TabSettings tab_settings;

    if (auto preset_name = settings.as_object().get_string(HORIZONTAL_TAB_MIN_WIDTH_PRESET_KEY); preset_name.has_value()) {
        if (auto preset = horizontal_tab_min_width_preset_from_string(*preset_name); preset.has_value())
            tab_settings.horizontal_tab_min_width_preset = *preset;
    }
    if (auto vertical_tabs_enabled = settings.as_object().get_bool(VERTICAL_TABS_ENABLED_KEY); vertical_tabs_enabled.has_value())
        tab_settings.vertical_tabs_enabled = *vertical_tabs_enabled;
    if (auto vertical_tabs_expanded = settings.as_object().get_bool(VERTICAL_TABS_EXPANDED_KEY); vertical_tabs_expanded.has_value())
        tab_settings.vertical_tabs_expanded = *vertical_tabs_expanded;
    if (auto vertical_tabs_expand_on_hover = settings.as_object().get_bool(VERTICAL_TABS_EXPAND_ON_HOVER_KEY); vertical_tabs_expand_on_hover.has_value())
        tab_settings.vertical_tabs_expand_on_hover = *vertical_tabs_expand_on_hover;
    if (auto vertical_tabs_position = settings.as_object().get_string(VERTICAL_TABS_POSITION_KEY); vertical_tabs_position.has_value()) {
        if (auto parsed_position = vertical_tabs_position_from_string(*vertical_tabs_position); parsed_position.has_value())
            tab_settings.vertical_tabs_position = *parsed_position;
    }
    if (auto vertical_tabs_expanded_width = settings.as_object().get_integer<u16>(VERTICAL_TABS_EXPANDED_WIDTH_KEY); vertical_tabs_expanded_width.has_value())
        tab_settings.vertical_tabs_expanded_width = *vertical_tabs_expanded_width;
    tab_settings.extension_side_panel_width = settings.as_object().get_integer<u16>(EXTENSION_SIDE_PANEL_WIDTH_KEY);
    if (auto everything_in_sidebar = settings.as_object().get_bool(EVERYTHING_IN_SIDEBAR_KEY); everything_in_sidebar.has_value())
        tab_settings.everything_in_sidebar = *everything_in_sidebar;
    if (auto minutes = settings.as_object().get_integer<u32>(DISCARD_HIDDEN_TABS_AFTER_MINUTES_KEY); minutes.has_value())
        tab_settings.discard_hidden_tabs_after_minutes = *minutes;
    if (auto tab_processes = settings.as_object().get_string(TAB_PROCESSES_KEY); tab_processes.has_value()) {
        if (auto parsed_tab_processes = tab_processes_from_string(*tab_processes); parsed_tab_processes.has_value())
            tab_settings.tab_processes = *parsed_tab_processes;
    }
    if (auto keep_spare_web_content_process = settings.as_object().get_bool(KEEP_SPARE_WEB_CONTENT_PROCESS_KEY); keep_spare_web_content_process.has_value())
        tab_settings.keep_spare_web_content_process = *keep_spare_web_content_process;

    return tab_settings;
}

void Settings::set_tab_settings(TabSettings tab_settings)
{
    // A collapsed sidebar leaves the toolbar across the top of the window, so switching to everything in the sidebar
    // opens the sidebar to show the choice. It can be collapsed again afterwards.
    auto everything_in_sidebar = [](TabSettings const& settings) {
        return settings.vertical_tabs_enabled && settings.everything_in_sidebar;
    };
    if (everything_in_sidebar(tab_settings) && !everything_in_sidebar(m_tab_settings))
        tab_settings.vertical_tabs_expanded = true;

    m_tab_settings = tab_settings;
    persist_settings();

    for (auto& observer : m_observers)
        observer.tab_settings_changed();
}

BrowsingBehavior Settings::parse_browsing_behavior(JsonValue const& settings)
{
    if (!settings.is_object())
        return {};

    BrowsingBehavior browsing_behavior;

    if (auto enable_autoscroll = settings.as_object().get_bool(ENABLE_AUTOSCROLL_KEY); enable_autoscroll.has_value())
        browsing_behavior.enable_autoscroll = *enable_autoscroll;
    if (auto enable_primary_paste = settings.as_object().get_bool(ENABLE_PRIMARY_PASTE_KEY); enable_primary_paste.has_value())
        browsing_behavior.enable_primary_paste = *enable_primary_paste;

    return browsing_behavior;
}

BrowsingBehavior Settings::browsing_behavior() const
{
    auto browsing_behavior = m_browsing_behavior;

    // Override browsing behaviors depending on what the system supports. We do this here, rather than persisting the
    // setting override, so that we don't persist unsupported behavior when headless mode is used.
    browsing_behavior.enable_primary_paste &= Application::the().supports_clipboard_type(Application::ClipboardType::Selection);

    return browsing_behavior;
}

void Settings::set_browsing_behavior(BrowsingBehavior browsing_behavior)
{
    m_browsing_behavior = browsing_behavior;
    persist_settings();

    for (auto& observer : m_observers)
        observer.browsing_behavior_changed();
}

void Settings::set_search_engine_settings(SearchEngineSettings search_engine_settings)
{
    m_search_engine_settings = move(search_engine_settings);

    persist_settings();

    for (auto& observer : m_observers)
        observer.search_engine_settings_changed();
}

Optional<SearchEngine> Settings::parse_custom_search_engine(JsonValue const& search_engine)
{

    auto validate_url = [](StringView url) {
        if (!url.contains("%s"sv))
            return false;

        auto parsed_url = URL::Parser::basic_parse(url);
        if (!parsed_url.has_value())
            return false;
        if (!parsed_url->scheme().is_one_of("http"sv, "https"sv))
            return false;

        return true;
    };

    if (!search_engine.is_object())
        return {};

    auto name = search_engine.as_object().get_string(SEARCH_ENGINE_NAME_KEY);
    if (!name.has_value())
        return {};

    auto url = search_engine.as_object().get_string(SEARCH_ENGINE_URL_KEY);
    if (!url.has_value() || !validate_url(*url))
        return {};

    auto suggestions_url = search_engine.as_object().get_string(SEARCH_SUGGESTIONS_URL_KEY).map([&](auto value) { return value; });
    if (suggestions_url.has_value() && suggestions_url->is_empty())
        suggestions_url.clear();
    if (suggestions_url.has_value() && !validate_url(*suggestions_url))
        return {};

    return SearchEngine {
        .name = name.release_value(),
        .query_url = url.release_value(),
        .suggestions_url = move(suggestions_url),
    };
}

void Settings::add_custom_search_engine(SearchEngine search_engine)
{
    if (find_search_engine_by_name(search_engine.name).has_value())
        return;

    m_custom_search_engines.append(move(search_engine));
    persist_settings();

    for (auto& observer : m_observers)
        observer.search_engine_settings_changed();
}

void Settings::remove_custom_search_engine(SearchEngine const& search_engine)
{
    auto reset_default_search_engine = m_search_engine_settings.engine.has_value() && m_search_engine_settings.engine->name == search_engine.name;
    if (reset_default_search_engine)
        m_search_engine_settings.engine.clear();

    m_custom_search_engines.remove_all_matching([&](auto const& engine) {
        return engine.name == search_engine.name;
    });

    persist_settings();

    for (auto& observer : m_observers)
        observer.search_engine_settings_changed();
}

Optional<SearchEngine> Settings::find_search_engine_by_name(StringView name) const
{
    auto comparator = [&](auto const& engine) { return engine.name == name; };

    if (auto result = find_value(builtin_search_engines(), comparator); result.has_value())
        return result.copy();
    if (auto result = find_value(m_custom_search_engines, comparator); result.has_value())
        return result.copy();

    return {};
}

void Settings::set_autoplay_policy(Web::HTML::AutoplayPolicy policy)
{
    m_autoplay.policy = policy;
    persist_settings();

    for (auto& observer : m_observers)
        observer.autoplay_settings_changed();
}

void Settings::add_autoplay_site_filter(String const& site_filter, Web::HTML::AutoplayPolicy policy)
{
    auto trimmed_site_filter = MUST(site_filter.trim_whitespace());
    if (trimmed_site_filter.is_empty())
        return;

    m_autoplay.site_filters.set(move(trimmed_site_filter), policy);
    persist_settings();

    for (auto& observer : m_observers)
        observer.autoplay_settings_changed();
}

void Settings::remove_autoplay_site_filter(String const& site_filter)
{
    m_autoplay.site_filters.remove(site_filter);
    persist_settings();

    for (auto& observer : m_observers)
        observer.autoplay_settings_changed();
}

void Settings::remove_all_autoplay_site_filters()
{
    m_autoplay.site_filters.clear();
    persist_settings();

    for (auto& observer : m_observers)
        observer.autoplay_settings_changed();
}

PermissionPolicy Settings::permission_policy(Web::Permissions::PermissionName name) const
{
    return m_permission_policies.get(name).value_or(PermissionPolicy::Ask);
}

void Settings::set_permission_policy(Web::Permissions::PermissionName name, PermissionPolicy policy)
{
    if (permission_policy(name) == policy)
        return;

    m_permission_policies.set(name, policy);
    persist_settings();

    for (auto& observer : m_observers)
        observer.permission_settings_changed(name);
}

HTTP::DiskCacheSettings Settings::disk_cache_settings() const
{
    return { .maximum_size = config_variable_as_integer<u64>(ConfigVariableID::MaximumDiskCacheSize) * MiB };
}

void Settings::set_global_privacy_control(GlobalPrivacyControl global_privacy_control)
{
    m_global_privacy_control = global_privacy_control;
    persist_settings();

    for (auto& observer : m_observers)
        observer.global_privacy_control_changed();
}

void Settings::set_crash_report_sending(CrashReportSending crash_report_sending)
{
    m_crash_report_sending = crash_report_sending;
    persist_settings();

    for (auto& observer : m_observers)
        observer.crash_report_sending_changed();
}

DNSSettings Settings::parse_dns_settings(JsonValue const& dns_settings)
{
    if (!dns_settings.is_object())
        return SystemDNS {};

    auto const& dns_settings_object = dns_settings.as_object();

    if (auto mode = dns_settings_object.get_string("mode"sv); mode.has_value()) {
        if (*mode == "system"sv)
            return SystemDNS {};

        if (*mode == "custom"sv) {
            auto server = dns_settings_object.get_string("server"sv);
            auto port = dns_settings_object.get_u16("port"sv);
            auto type = dns_settings_object.get_string("type"sv);
            auto validate_dnssec_locally = dns_settings_object.get_bool("dnssec"sv);

            if (server.has_value() && port.has_value() && type.has_value()) {
                if (*type == "tls"sv)
                    return DNSOverTLS { .server_address = server->to_byte_string(), .port = *port, .validate_dnssec_locally = validate_dnssec_locally.value_or(false) };
                if (*type == "udp"sv)
                    return DNSOverUDP { .server_address = server->to_byte_string(), .port = *port, .validate_dnssec_locally = validate_dnssec_locally.value_or(false) };
                // RFC 8484, 4.1. The HTTP Request: the server takes queries at the path of its URI.
                if (auto path = dns_settings_object.get_string("path"sv); *type == "https"sv && path.has_value() && path->starts_with('/'))
                    return DNSOverHTTPS { .server_address = server->to_byte_string(), .port = *port, .path = path->to_byte_string(), .validate_dnssec_locally = validate_dnssec_locally.value_or(false) };
            }
        }
    }

    dbgln("Invalid DNS settings in parse_dns_settings, falling back to system DNS");
    return SystemDNS {};
}

void Settings::set_background_networking_enabled(bool enabled)
{
    if (m_background_networking_enabled == enabled)
        return;

    m_background_networking_enabled = enabled;
    persist_settings();

    for (auto& observer : m_observers)
        observer.background_networking_settings_changed();
}

void Settings::set_filter_list_updates_enabled(bool enabled)
{
    if (m_filter_list_updates_enabled == enabled)
        return;

    m_filter_list_updates_enabled = enabled;
    persist_settings();

    for (auto& observer : m_observers)
        observer.background_networking_settings_changed();
}

#if defined(LADYBIRD_HAS_UPDATE_CHECK)
void Settings::set_update_checks_enabled(bool enabled)
{
    if (m_update_checks_enabled == enabled)
        return;

    m_update_checks_enabled = enabled;
    persist_settings();

    for (auto& observer : m_observers)
        observer.background_networking_settings_changed();
}
#endif

Optional<ContentBlockerList const&> Settings::content_blocker_list(StringView identifier) const
{
    for (auto const& list : m_content_blocker_lists) {
        if (list.identifier == identifier)
            return list;
    }
    return {};
}

bool Settings::content_blocker_enabled_for_site(StringView site) const
{
    auto host = Web::canonical_content_blocking_host(site);
    return !host.has_value() || !m_content_blocker_disabled_sites.contains(*host);
}

ErrorOr<void> Settings::set_content_blocker_enabled_for_site(StringView site, bool enabled)
{
    auto host = Web::canonical_content_blocking_host(site);
    if (!host.has_value())
        return Error::from_string_literal("Invalid site hostname");

    auto changed = enabled
        ? m_content_blocker_disabled_sites.remove(*host)
        : m_content_blocker_disabled_sites.set(*host) == HashSetResult::InsertedNewEntry;
    if (!changed)
        return {};

    // FIXME: persist_settings should return an error so we can propagate to the UI.
    persist_settings();

    for (auto& observer : m_observers)
        observer.content_blocker_settings_changed();
    return {};
}

void Settings::set_content_blocker_enabled(bool enabled)
{
    if (m_content_blocker_enabled == enabled)
        return;
    m_content_blocker_enabled = enabled;
    persist_settings();
    for (auto& observer : m_observers)
        observer.content_blocker_settings_changed();
}

void Settings::set_content_blocker_list_enabled(StringView identifier, bool enabled)
{
    for (auto& list : m_content_blocker_lists) {
        if (list.identifier != identifier || list.enabled == enabled)
            continue;
        list.enabled = enabled;
        persist_settings();
        for (auto& observer : m_observers)
            observer.content_blocker_settings_changed();
        return;
    }
}

String Settings::add_content_blocker_list(String name, Optional<URL::URL> url)
{
    String identifier;
    do {
        identifier = MUST(String::formatted("list-{:016x}", get_random<u64>()));
    } while (content_blocker_list(identifier).has_value());
    m_content_blocker_lists.append({ identifier, move(name), move(url) });
    persist_settings();
    for (auto& observer : m_observers)
        observer.content_blocker_settings_changed();
    return identifier;
}

bool Settings::remove_content_blocker_list(StringView identifier)
{
    auto removed = m_content_blocker_lists.remove_all_matching([&](auto const& list) { return !list.built_in && list.identifier == identifier; });
    if (!removed)
        return false;
    persist_settings();
    for (auto& observer : m_observers)
        observer.content_blocker_settings_changed();
    return true;
}

void Settings::set_custom_content_blocker_filters(String filters)
{
    if (m_custom_content_blocker_filters == filters)
        return;
    m_custom_content_blocker_filters = move(filters);
    persist_settings();
    for (auto& observer : m_observers)
        observer.content_blocker_settings_changed();
}

Vector<String> Settings::parse_dns_exceptions(JsonValue const& exceptions)
{
    Vector<String> domains;
    if (!exceptions.is_array())
        return domains;

    exceptions.as_array().for_each([&](JsonValue const& exception) {
        if (!exception.is_string())
            return;

        // "*.example.com", ".example.com" and "example.com." all mean example.com and the names within it.
        auto domain = exception.as_string().bytes_as_string_view().trim_whitespace();
        if (domain.starts_with("*."sv))
            domain = domain.substring_view(2);
        domain = domain.trim("."sv);

        // A name in another script is looked up by its ASCII form, which is what the resolver compares these to.
        // NB: Names that hosts have without being hostnames, such as ones with an underscore, are as good here.
        auto ascii_domain = Unicode::IDNA::to_ascii(Utf8View { domain }, { .check_hyphens = Unicode::IDNA::CheckHyphens::No, .verify_dns_length = Unicode::IDNA::VerifyDnsLength::No });
        if (ascii_domain.is_error())
            return;
        // NB: Some full stops, such as U+3002, only become ones here.
        domain = ascii_domain.value().bytes_as_string_view().trim("."sv);

        auto is_domain = !domain.is_empty() && all_of(domain, [](char c) { return is_ascii_alphanumeric(c) || c == '-' || c == '_' || c == '.'; }) && !domain.contains(".."sv);
        if (!is_domain)
            return;

        auto lowercase_domain = domain.to_ascii_lowercase_string();
        if (!domains.contains_slow(lowercase_domain))
            domains.append(move(lowercase_domain));
    });
    return domains;
}

void Settings::set_dns_exceptions(Vector<String> exceptions)
{
    if (m_dns_exceptions == exceptions)
        return;
    m_dns_exceptions = move(exceptions);
    persist_settings();

    for (auto& observer : m_observers)
        observer.dns_settings_changed();
}

void Settings::set_dns_settings(DNSSettings const& dns_settings, bool override_by_command_line, bool is_automatic)
{
    m_dns_settings = dns_settings;
    m_dns_settings_are_automatic = is_automatic && !dns_settings.has<SystemDNS>();
    m_dns_override_by_command_line = override_by_command_line;

    if (!override_by_command_line)
        persist_settings();

    for (auto& observer : m_observers)
        observer.dns_settings_changed();
}

JsonValue const& Settings::config_variable(ConfigVariableID id) const
{
    return m_config_variables[static_cast<size_t>(id)];
}

bool Settings::config_variable_as_bool(ConfigVariableID id) const
{
    auto const& variable = config_variable_definition(id);
    VERIFY(variable.default_value.is_bool());

    auto value = config_variable(id).get_bool();
    VERIFY(value.has_value());
    return *value;
}

void Settings::set_config_variable(ConfigVariableID id, JsonValue value)
{
    auto const& variable = config_variable_definition(id);
    if (!config_variable_value_is_valid(variable, value))
        return;

    if (m_config_variables[static_cast<size_t>(id)].equals(value))
        return;

    m_config_variables[static_cast<size_t>(id)] = move(value);
    persist_settings();

    for (auto& observer : m_observers)
        observer.config_variable_changed(id);
}

void Settings::set_config_variable(StringView name, JsonValue const& value)
{
    auto id = config_variable_id_from_name(name);
    if (!id.has_value())
        return;

    set_config_variable(*id, value);
}

void Settings::persist_settings()
{
    auto settings = serialize_json();

    if (!m_settings_path.is_empty()) {
        if (auto result = write_settings_file(settings); result.is_error())
            warnln("Unable to persist Ladybird settings: {}", result.error());
    }

    if (on_persist)
        on_persist(settings);
}

ErrorOr<void> Settings::write_settings_file(JsonValue const& settings)
{
    auto result = write_json_file(m_settings_path, settings);

    if (m_last_save_failed != result.is_error()) {
        m_last_save_failed = result.is_error();
        for (auto& observer : m_observers)
            observer.save_failure_changed();
    }

    return result;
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

}
