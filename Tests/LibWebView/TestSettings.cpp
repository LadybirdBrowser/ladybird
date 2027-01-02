/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonObject.h>
#include <LibCore/StandardPaths.h>
#include <LibTest/TemporaryDirectory.h>
#include <LibTest/TestCase.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/Settings.h>
#include <LibWebView/Utilities.h>

using WebView::IsPrivate;
using WebView::Settings;

// A value other than the default for everything that the settings hold.
static constexpr auto EVERY_SETTING = R"({
    "firstRunComplete": true,
    "lastOpenDirectory": "/home/user/Dokumente ü",
    "devtoolsPageState": "state",
    "newTabPageURL": "https://example.com/start",
    "restorePreviousSession": true,
    "window": {
        "position": {
            "x": -20,
            "y": 40
        },
        "size": {
            "width": 1600,
            "height": 1000
        },
        "maximized": true
    },
    "devtoolsWindow": {
        "position": {
            "x": 300,
            "y": -90
        },
        "size": {
            "width": 960,
            "height": 640
        },
        "maximized": false
    },
    "languages": [
        "fr",
        "de-AT"
    ],
    "translationPrefersHigherQuality": true,
    "appearance": {
        "showAllTabsButton": true,
        "showSidebarButton": false,
        "showHomeButton": true,
        "showMenuBar": true,
        "alwaysShowScrollbars": false,
        "showBookmarksBar": "onHover",
        "interfaceTheme": "dark",
        "websiteColorScheme": "light",
        "colorTheme": "lagoon"
    },
    "content": {
        "defaultZoomLevelFactor": 1.1,
        "zoomPerHost": {
            "b.example": 2,
            "a.example": 0.67
        },
        "enableForceDark": true,
        "forceDarkPerHost": {
            "light.example": false,
            "dark.example": true
        }
    },
    "tabs": {
        "horizontalTabSize": "large",
        "verticalTabsEnabled": true,
        "verticalTabsExpanded": false,
        "verticalTabsExpandOnHover": true,
        "verticalTabsPosition": "right",
        "verticalTabsExpandedWidth": 236,
        "extensionSidePanelWidth": 417,
        "devtoolsSide": "left",
        "devtoolsInWindow": true,
        "devtoolsWidth": 612,
        "devtoolsHeight": 280,
        "everythingInSidebar": true,
        "discardHiddenTabsAfterMinutes": 0,
        "tabProcesses": "perSite",
        "keepSpareWebContentProcess": true
    },
    "browsingBehavior": {
        "enableAutoscroll": false,
        "enablePrimaryPaste": false
    },
    "searchEngine": {
        "custom": [
            {
                "name": "Mine",
                "url": "https://example.com/?q=%s",
                "suggestionsUrl": "https://example.com/suggest?q=%s"
            },
            {
                "name": "Plain",
                "url": "http://example.org/%s"
            }
        ],
        "engine": "Mine",
        "suggestions": true
    },
    "autoplay": {
        "policy": "block-audio-and-video",
        "siteFilters": [
            {
                "filter": "https://z.example",
                "policy": "allow-audio-and-video"
            },
            {
                "filter": "https://a.example",
                "policy": "block-audio"
            }
        ]
    },
    "camera": {
        "policy": "block"
    },
    "geolocation": {
        "policy": "block"
    },
    "microphone": {
        "policy": "block"
    },
    "notifications": {
        "policy": "block"
    },
    "globalPrivacyControl": true,
    "crashReportSending": "never",
    "backgroundNetworking": {
        "enabled": false,
        "features": {
            "contentBlockerSubscriptionUpdates": true,
            "updateChecks": false
        }
    },
    "contentBlockers": {
        "enabled": true,
        "disabledSites": [
            "shop.example",
            "[::1]"
        ],
        "builtInLists": {
            "easyList": true,
            "easyPrivacy": true,
            "ruAdList": true
        },
        "customSubscriptions": [
            {
                "identifier": "list-00000000000000ff",
                "enabled": false,
                "url": "https://example.com/filters.txt"
            }
        ],
        "localLists": [
            {
                "identifier": "list-0000000000000100",
                "enabled": true,
                "name": "my \"own\" filters.txt"
            }
        ],
        "customFilters": "example.com##.ad\n||tracker.example^"
    },
    "dnsSettings": {
        "mode": "custom",
        "server": "dns.example",
        "port": 8443,
        "type": "https",
        "path": "/profile/dns-query",
        "dnssec": true,
        "forciblyEnabled": false,
        "auto": true,
        "exceptions": [
            "corp.example",
            "home.arpa"
        ]
    },
    "configVariables": {
        "debug.process.show_web_content_process_id": true,
        "debug.ui.show_advanced_debug_menu": true,
        "debug.ui.show_tab_performance_monitor": true,
        "ui.toolbar.show_feedback_button": false,
        "ui.window.use_client_side_decorations": false,
        "ui.tabs.vertical_tabs_hover_expand_delay_ms": 0,
        "ui.tabs.vertical_tabs_hover_collapse_delay_ms": 50,
        "ui.tabs.vertical_tabs_hover_expand_animation_duration_ms": 250,
        "network.http_cache.maximum_size_mb": 1024,
        "downloads.maximum_connections_per_download": 8,
        "downloads.split_without_validators": true,
        "downloads.restart_stalled_connections": false,
        "debug.compositor.disable_high_dynamic_range_surfaces": true,
        "extensions.allow_unsigned": true,
        "security.certificates.offer_to_trust_self_signed": true,
        "security.certificates.offer_to_trust_invalid": true,
        "updates.check_interval_minutes": 60
    }
})"sv;

TEST_CASE(every_setting_reaches_its_reader)
{
    auto settings = Settings::create_from_json(EVERY_SETTING);

    EXPECT(settings.first_run_complete());
    EXPECT_EQ(settings.new_tab_page_url().serialize(), "https://example.com/start"sv);
    EXPECT(settings.is_builtin_new_tab_page(Settings::default_new_tab_page_url()));
    EXPECT(!settings.is_builtin_new_tab_page(settings.new_tab_page_url()));
    EXPECT(settings.restore_previous_session());
    EXPECT_EQ(settings.languages(), (Vector<String> { "fr"_string, "de-AT"_string }));
    EXPECT(settings.translation_prefers_higher_quality());

    auto const& window = settings.window_settings();
    EXPECT_EQ(window.position, (Gfx::IntPoint { -20, 40 }));
    EXPECT_EQ(window.size, (Gfx::IntSize { 1600, 1000 }));
    EXPECT(window.maximized);
    EXPECT_EQ(settings.devtools_window_settings().position, (Gfx::IntPoint { 300, -90 }));
    EXPECT_EQ(settings.devtools_window_settings().size, (Gfx::IntSize { 960, 640 }));

    auto const& appearance = settings.appearance();
    EXPECT(appearance.show_all_tabs_button);
    EXPECT(!appearance.show_sidebar_button);
    EXPECT(appearance.show_home_button);
    EXPECT(appearance.show_menu_bar);
    EXPECT(!appearance.always_show_scrollbars);
    EXPECT(appearance.show_bookmarks_bar == WebView::ShowBookmarksBar::OnHover);
    EXPECT(appearance.interface_theme == WebView::ThemePreference::Dark);
    EXPECT(appearance.website_color_scheme == WebView::ThemePreference::Light);
    EXPECT(appearance.color_theme == WebView::ColorTheme::Lagoon);

    auto const& content = settings.content_settings();
    EXPECT_EQ(content.default_zoom_level_factor, 1.1);
    EXPECT_EQ(content.zoom_per_host.size(), 2u);
    EXPECT_EQ(settings.zoom_for_host("a.example"sv, IsPrivate::Yes), 0.67);
    EXPECT_EQ(settings.zoom_for_host("other.example"sv, IsPrivate::No), 1.1);
    EXPECT(content.enable_force_dark);
    EXPECT(!settings.force_dark_for_host("light.example"sv, IsPrivate::Yes));
    EXPECT(settings.force_dark_for_host("other.example"sv, IsPrivate::No));

    auto const& tabs = settings.tab_settings();
    EXPECT(tabs.horizontal_tab_min_width_preset == WebView::HorizontalTabMinWidthPreset::Large);
    EXPECT(tabs.vertical_tabs_enabled);
    EXPECT(!tabs.vertical_tabs_expanded);
    EXPECT(tabs.vertical_tabs_expand_on_hover);
    EXPECT(tabs.vertical_tabs_position == WebView::VerticalTabsPosition::Right);
    EXPECT_EQ(tabs.vertical_tabs_expanded_width, 236);
    EXPECT_EQ(tabs.extension_side_panel_width, 417);
    EXPECT(tabs.devtools_side == WebView::DevToolsSide::Left);
    EXPECT(tabs.devtools_in_window);
    EXPECT_EQ(tabs.devtools_width, 612);
    EXPECT_EQ(tabs.devtools_height, 280);
    EXPECT(tabs.everything_in_sidebar);
    EXPECT_EQ(tabs.discard_hidden_tabs_after_minutes, 0u);
    EXPECT(tabs.tab_processes == WebView::TabProcesses::PerSite);
    EXPECT(tabs.keep_spare_web_content_process);

    EXPECT_EQ(settings.search_engine_settings().engine->name, "Mine"sv);
    EXPECT(settings.search_engine_settings().suggestions);
    EXPECT_EQ(settings.search_engines().first().name, "Bing"sv);
    auto engine = settings.find_search_engine_by_name("Mine"sv);
    EXPECT_EQ(engine->query_url, "https://example.com/?q=%s"sv);
    EXPECT_EQ(engine->suggestions_url, "https://example.com/suggest?q=%s"sv);
    EXPECT(!settings.find_search_engine_by_name("Plain"sv)->suggestions_url.has_value());
    EXPECT(!settings.find_search_engine_by_name("Other"sv).has_value());

    auto const& autoplay = settings.autoplay_settings();
    EXPECT(autoplay.policy == Web::HTML::AutoplayPolicy::BlockAudioAndVideo);
    EXPECT_EQ(autoplay.site_filters.keys(), (Vector<String> { "https://z.example"_string, "https://a.example"_string }));
    EXPECT(autoplay.site_filters.get("https://a.example"sv) == Web::HTML::AutoplayPolicy::BlockAudio);
    for (auto name : Web::Permissions::PERMISSION_NAMES)
        EXPECT(settings.permission_policy(name) == WebView::PermissionPolicy::Block);
    EXPECT(settings.global_privacy_control() == WebView::GlobalPrivacyControl::Yes);
    EXPECT(settings.crash_report_sending() == WebView::CrashReportSending::NeverSend);

    EXPECT(!settings.background_networking_enabled());
    settings.set_background_networking_enabled(true);
    EXPECT(settings.automatic_filter_list_updates_allowed());
    EXPECT(!settings.automatic_update_checks_allowed());

    EXPECT(settings.content_blocker_enabled());
    EXPECT(!settings.content_blocker_enabled_for_site("shop.example"sv));
    EXPECT(settings.content_blocker_enabled_for_site("other.example"sv));
    EXPECT_EQ(settings.content_blocker_lists().size(), 29u);
    EXPECT(settings.content_blocker_list("easyPrivacy"sv)->enabled);
    EXPECT(!settings.content_blocker_list("list-00000000000000ff"sv)->enabled);
    EXPECT_EQ(settings.content_blocker_list("list-00000000000000ff"sv)->url->serialize(), "https://example.com/filters.txt"sv);
    auto local_list = settings.content_blocker_list("list-0000000000000100"sv);
    EXPECT_EQ(local_list->name, "my \"own\" filters.txt"sv);
    EXPECT(!local_list->url.has_value());
    EXPECT_EQ(settings.custom_content_blocker_filters(), "example.com##.ad\n||tracker.example^"sv);

    auto const& dns = settings.dns_settings().get<WebView::DNSOverHTTPS>();
    EXPECT_EQ(dns.server_address, "dns.example"sv);
    EXPECT_EQ(dns.port, 8443);
    EXPECT_EQ(dns.path, "/profile/dns-query"sv);
    EXPECT(dns.validate_dnssec_locally);
    EXPECT_EQ(settings.dns_exceptions(), (Vector<String> { "corp.example"_string, "home.arpa"_string }));

    using enum WebView::ConfigVariableID;
    for (auto id : { ShowWebContentProcessIDInTabTitle, ShowAdvancedDebugMenu, ShowTabPerformanceMonitor, SplitDownloadsWithoutValidators, DisableHighDynamicRangeSurfaces, AllowUnsignedExtensions, OfferToTrustSelfSignedCertificates, OfferToTrustInvalidCertificates })
        EXPECT(settings.config_variable_as_bool(id));
    for (auto id : { ShowFeedbackButton, UseClientSideWindowDecorations, RestartStalledConnections })
        EXPECT(!settings.config_variable_as_bool(id));
    EXPECT_EQ(settings.config_variable_as_integer<u32>(VerticalTabsHoverExpandDelay), 0u);
    EXPECT_EQ(settings.config_variable_as_integer<u32>(VerticalTabsHoverCollapseDelay), 50u);
    EXPECT_EQ(settings.config_variable_as_integer<u32>(VerticalTabsHoverExpandAnimationDuration), 250u);
    EXPECT_EQ(settings.config_variable_as_integer<u32>(MaximumConnectionsPerDownload), 8u);
    EXPECT_EQ(settings.disk_cache_settings().maximum_size, 1 * GiB);
}

TEST_CASE(what_is_set_is_what_is_read)
{
    auto settings = Settings::create_from_json(EVERY_SETTING);
    auto other = Settings::create_from_json("{}"sv);

    EXPECT(!other.appearance().show_all_tabs_button);
    other.set_appearance(settings.appearance());
    other.set_tab_settings(settings.tab_settings());
    // Showing everything in the sidebar opened it.
    EXPECT(other.tab_settings().vertical_tabs_expanded);
    other.set_tab_settings(settings.tab_settings());
    other.set_window_settings(settings.window_settings());
    other.set_devtools_window_settings(settings.devtools_window_settings());
    auto expected = MUST(JsonValue::from_string(settings.serialized()));
    auto written = MUST(JsonValue::from_string(other.serialized()));
    for (auto section : { "appearance"sv, "tabs"sv, "window"sv, "devtoolsWindow"sv })
        EXPECT_EQ(written.as_object().get(section)->serialized(), expected.as_object().get(section)->serialized());

    other.set_dns_settings_of_command_line(settings.dns_settings());
    EXPECT_EQ(other.dns_settings().get<WebView::DNSOverHTTPS>().path, "/profile/dns-query"sv);
    other.set_dns_settings_of_command_line(WebView::DNSOverTLS { "tls.example", 853, false });
    EXPECT_EQ(other.dns_settings().get<WebView::DNSOverTLS>().server_address, "tls.example"sv);

    other.set_config_variable(WebView::ConfigVariableID::MaximumDiskCacheSize, 100);
    EXPECT_EQ(other.disk_cache_settings().maximum_size, 100 * MiB);
    // There is no such size.
    other.set_config_variable(WebView::ConfigVariableID::MaximumDiskCacheSize, 0);
    EXPECT_EQ(other.disk_cache_settings().maximum_size, 100 * MiB);

    auto identifier = other.add_local_content_blocker_list("local.txt"_string);
    EXPECT_EQ(other.content_blocker_list(identifier)->name, "local.txt"sv);
    EXPECT(other.remove_content_blocker_list(identifier));
    EXPECT(!other.remove_content_blocker_list(identifier));
    EXPECT(other.set_content_blocker_enabled_for_site("not a site"sv, false).is_error());
}

TEST_CASE(dns_exceptions_are_stored_as_ascii_domains)
{
    auto settings = Settings::create_from_json(R"({"dnsSettings":{"exceptions":["Büro.Example","wiki。corp。example。","*.home.arpa"]}})"sv);
    EXPECT_EQ(settings.dns_exceptions(), (Vector<String> { "xn--bro-hoa.example"_string, "wiki.corp.example"_string, "home.arpa"_string }));
}

TEST_CASE(languages_that_are_not_available_are_left_out)
{
    auto settings = Settings::create_from_json(R"({"languages":["not a language","sv-SE"]})"sv);
    EXPECT_EQ(settings.languages(), (Vector<String> { "sv-SE"_string }));
}

TEST_CASE(the_file_picker_opens_in_the_last_directory_that_still_exists)
{
    Test::TemporaryDirectory directory { "TestSettings"sv };
    auto settings = Settings::create_from_json("{}"sv);
    auto home = Core::StandardPaths::home_directory();
    EXPECT_EQ(settings.last_open_directory(IsPrivate::No), home);

    settings.set_last_open_directory(directory.path().string(), IsPrivate::Yes);
    EXPECT_EQ(settings.last_open_directory(IsPrivate::Yes), directory.path().string());
    EXPECT_EQ(settings.last_open_directory(IsPrivate::No), home);
    settings.set_last_open_directory(directory.path().append("missing"sv).string(), IsPrivate::No);
    EXPECT_EQ(settings.last_open_directory(IsPrivate::No), home);
}

TEST_CASE(private_choices_go_over_the_saved_ones_and_are_told_of)
{
    auto settings = Settings::create_from_json(R"({"content":{"zoomPerHost":{"a.example":2},"forceDarkPerHost":{"a.example":true}}})"sv);

    struct Observer final : public WebView::SettingsObserver {
        using SettingsObserver::SettingsObserver;
        virtual void content_settings_changed() override { ++content_changes; }
        size_t content_changes { 0 };
    } observer { settings };
    size_t persisted = 0;
    settings.on_persist = [&] { ++persisted; };
    Vector<Optional<bool>> private_choices;
    settings.on_private_force_dark_change = [&](String const& host, Optional<bool> enabled) {
        EXPECT_EQ(host, "a.example"sv);
        private_choices.append(enabled);
    };
    bool forgotten = false;
    settings.on_private_host_settings_forgotten = [&] { forgotten = true; };

    settings.set_force_dark_for_host("a.example"_string, false, IsPrivate::Yes);
    settings.set_force_dark_for_host("a.example"_string, false, IsPrivate::Yes);
    EXPECT(settings.has_private_force_dark_for_host("a.example"sv));
    EXPECT(!settings.force_dark_for_host("a.example"sv, IsPrivate::Yes));
    EXPECT(settings.force_dark_for_host("a.example"sv, IsPrivate::No));
    EXPECT_EQ(settings.force_dark_per_host(IsPrivate::Yes).get("a.example"sv), false);
    EXPECT_EQ(observer.content_changes, 1u);
    settings.reset_force_dark_for_host("a.example"_string, IsPrivate::Yes);
    EXPECT(settings.force_dark_for_host("a.example"sv, IsPrivate::Yes));
    EXPECT_EQ(private_choices, (Vector<Optional<bool>> { false, {} }));

    settings.set_zoom_for_host("a.example"_string, 1.5, IsPrivate::Yes);
    EXPECT_EQ(settings.zoom_for_host("a.example"sv, IsPrivate::Yes), 1.5);
    EXPECT_EQ(settings.zoom_for_host("a.example"sv, IsPrivate::No), 2.0);
    EXPECT_EQ(observer.content_changes, 3u);
    EXPECT_EQ(persisted, 0u);

    settings.forget_private_host_settings();
    EXPECT(forgotten);
    EXPECT_EQ(settings.zoom_for_host("a.example"sv, IsPrivate::Yes), 2.0);

    settings.reset_force_dark_for_host("a.example"_string, IsPrivate::No);
    EXPECT_EQ(observer.content_changes, 4u);
    EXPECT_EQ(persisted, 1u);
    EXPECT_EQ(private_choices.size(), 2u);
}

TEST_CASE(the_ui_keeps_its_changes_until_the_hub_has_them)
{
    auto hub = Settings::create_from_json("{}"sv);
    auto ui = Settings::create_from_json(hub.serialized());
    EXPECT(!ui.take_changes_for_hub().has_value());

    ui.set_background_networking_enabled(false);
    auto changes = ui.take_changes_for_hub();
    ui.follow_hub(hub.serialized(), 0);
    EXPECT(!ui.background_networking_enabled());

    hub.apply_changes(changes->json);
    EXPECT(!hub.background_networking_enabled());
    ui.follow_hub(hub.serialized(), changes->id);
    EXPECT_EQ(ui.serialized(), hub.serialized());
}
