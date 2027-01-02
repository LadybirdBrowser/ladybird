/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The JSON form of the settings, which the file has, and which the Hub, the UI and the settings page send each other.
//! Anything that a setting cannot take leaves it at its default.

use libunicode_rust::idna::{ToAsciiOptions, idna_to_ascii_utf16};
pub use libwebcommon_rust::json::{Members, Named, integer};
use serde_json::{Map, Value, json};

use super::{
    Appearance, AutoplayPolicy, BrowsingBehavior, CONFIG_VARIABLES, ColorTheme, ContentBlockerList, DevToolsSide,
    DnsServer, DnsTransport, DraggedSize, HorizontalTabMinWidthPreset, SearchEngine, ShowBookmarksBar, TabProcesses,
    TabSettings, ThemePreference, Values, VerticalTabsPosition, WindowSettings, canonical_content_blocking_host,
    default_languages, is_locale_available, parse_http_url, parse_url,
};
use crate::permissions::PermissionName;

pub const CONFIG_VARIABLES_KEY: &str = "configVariables";

macro_rules! names {
    ($type:ident { $($choice:ident: $name:literal),* $(,)? }) => {
        impl Named for $type {
            const NAMES: &[(Self, &str)] = &[$((Self::$choice, $name)),*];
        }
    };
}

names!(ShowBookmarksBar {
    Always: "always",
    Never: "never",
    OnHover: "onHover",
    OnNewTabPage: "onNewTabPage"
});
names!(ThemePreference {
    System: "system",
    Light: "light",
    Dark: "dark"
});
names!(ColorTheme {
    Neutral: "neutral",
    Harbor: "harbor",
    Glacier: "glacier",
    Lagoon: "lagoon",
    Moss: "moss",
    Saffron: "saffron",
    Copper: "copper",
    Cherry: "cherry",
    Blossom: "blossom",
    Lavender: "lavender",
});
names!(HorizontalTabMinWidthPreset {
    Small: "small",
    Medium: "medium",
    Large: "large"
});
names!(VerticalTabsPosition {
    Left: "left",
    Right: "right"
});
names!(DevToolsSide {
    Right: "right",
    Bottom: "bottom",
    Left: "left"
});
names!(TabProcesses {
    PerTab: "perTab",
    PerOrigin: "perOrigin",
    PerSite: "perSite"
});
names!(AutoplayPolicy {
    AllowAudioAndVideo: "allow-audio-and-video",
    BlockAudio: "block-audio",
    BlockAudioAndVideo: "block-audio-and-video",
});
names!(DnsTransport {
    Udp: "udp",
    Tls: "tls",
    Https: "https"
});

fn set<T>(setting: &mut T, value: Option<T>) {
    if let Some(value) = value {
        *setting = value;
    }
}

impl WindowSettings {
    fn from_json(json: &Value) -> Self {
        let mut window = Self::default();
        if let Some(position) = json.object("position")
            && let (Some(x), Some(y)) = (position.integer("x"), position.integer("y"))
        {
            (window.has_position, window.x, window.y) = (true, x, y);
        }
        if let Some(size) = json.object("size")
            && let (Some(width @ 1..), Some(height @ 1..)) = (size.integer("width"), size.integer("height"))
        {
            (window.width, window.height) = (width, height);
        }
        set(&mut window.maximized, json.bool("maximized"));
        window
    }

    fn to_json(self) -> Value {
        let mut json = Map::new();
        if self.has_position {
            json.insert("position".to_owned(), json!({ "x": self.x, "y": self.y }));
        }
        json.insert("size".to_owned(), json!({ "width": self.width, "height": self.height }));
        json.insert("maximized".to_owned(), self.maximized.into());
        json.into()
    }
}

impl Appearance {
    pub fn from_json(json: &Value) -> Self {
        let mut appearance = Self::default();
        set(&mut appearance.show_all_tabs_button, json.bool("showAllTabsButton"));
        set(&mut appearance.show_sidebar_button, json.bool("showSidebarButton"));
        set(&mut appearance.show_home_button, json.bool("showHomeButton"));
        set(&mut appearance.show_menu_bar, json.bool("showMenuBar"));
        set(
            &mut appearance.always_show_scrollbars,
            json.bool("alwaysShowScrollbars"),
        );
        set(&mut appearance.show_bookmarks_bar, json.named("showBookmarksBar"));
        set(&mut appearance.interface_theme, json.named("interfaceTheme"));
        set(&mut appearance.website_color_scheme, json.named("websiteColorScheme"));
        set(&mut appearance.color_theme, json.named("colorTheme"));
        appearance
    }

    fn to_json(self) -> Value {
        json!({
            "showAllTabsButton": self.show_all_tabs_button,
            "showSidebarButton": self.show_sidebar_button,
            "showHomeButton": self.show_home_button,
            "showMenuBar": self.show_menu_bar,
            "alwaysShowScrollbars": self.always_show_scrollbars,
            "showBookmarksBar": self.show_bookmarks_bar.name(),
            "interfaceTheme": self.interface_theme.name(),
            "websiteColorScheme": self.website_color_scheme.name(),
            "colorTheme": self.color_theme.name(),
        })
    }
}

impl TabSettings {
    pub fn from_json(json: &Value) -> Self {
        let dragged_size = |key| {
            json.integer(key)
                .map_or_else(DraggedSize::default, |size| DraggedSize { is_set: true, size })
        };
        let mut tabs = Self {
            vertical_tabs_expanded_width: dragged_size("verticalTabsExpandedWidth"),
            extension_side_panel_width: dragged_size("extensionSidePanelWidth"),
            devtools_width: dragged_size("devtoolsWidth"),
            devtools_height: dragged_size("devtoolsHeight"),
            ..Self::default()
        };
        set(
            &mut tabs.horizontal_tab_min_width_preset,
            json.named("horizontalTabSize"),
        );
        set(&mut tabs.vertical_tabs_enabled, json.bool("verticalTabsEnabled"));
        set(&mut tabs.vertical_tabs_expanded, json.bool("verticalTabsExpanded"));
        set(
            &mut tabs.vertical_tabs_expand_on_hover,
            json.bool("verticalTabsExpandOnHover"),
        );
        set(&mut tabs.vertical_tabs_position, json.named("verticalTabsPosition"));
        set(&mut tabs.everything_in_sidebar, json.bool("everythingInSidebar"));
        set(&mut tabs.devtools_side, json.named("devtoolsSide"));
        set(&mut tabs.devtools_in_window, json.bool("devtoolsInWindow"));
        set(
            &mut tabs.discard_hidden_tabs_after_minutes,
            json.integer("discardHiddenTabsAfterMinutes"),
        );
        set(&mut tabs.tab_processes, json.named("tabProcesses"));
        set(
            &mut tabs.keep_spare_web_content_process,
            json.bool("keepSpareWebContentProcess"),
        );
        tabs
    }

    fn to_json(self) -> Value {
        let mut json = json!({
            "horizontalTabSize": self.horizontal_tab_min_width_preset.name(),
            "verticalTabsEnabled": self.vertical_tabs_enabled,
            "verticalTabsExpanded": self.vertical_tabs_expanded,
            "verticalTabsExpandOnHover": self.vertical_tabs_expand_on_hover,
            "verticalTabsPosition": self.vertical_tabs_position.name(),
            "everythingInSidebar": self.everything_in_sidebar,
            "devtoolsSide": self.devtools_side.name(),
            "devtoolsInWindow": self.devtools_in_window,
            "discardHiddenTabsAfterMinutes": self.discard_hidden_tabs_after_minutes,
            "tabProcesses": self.tab_processes.name(),
            "keepSpareWebContentProcess": self.keep_spare_web_content_process,
        });
        for (key, size) in [
            ("verticalTabsExpandedWidth", self.vertical_tabs_expanded_width),
            ("extensionSidePanelWidth", self.extension_side_panel_width),
            ("devtoolsWidth", self.devtools_width),
            ("devtoolsHeight", self.devtools_height),
        ] {
            if size.is_set {
                json[key] = size.size.into();
            }
        }
        json
    }
}

impl BrowsingBehavior {
    pub fn from_json(json: &Value) -> Self {
        Self {
            enable_autoscroll: json.bool("enableAutoscroll").unwrap_or(true),
            enable_primary_paste: json.bool("enablePrimaryPaste").unwrap_or(true),
        }
    }
}

impl SearchEngine {
    pub fn from_json(json: &Value) -> Option<Self> {
        let is_template = |url: &str| url.contains("%s") && parse_http_url(url).is_some();
        let suggestions_url = json.string("suggestionsUrl").filter(|url| !url.is_empty());
        if !suggestions_url.is_none_or(is_template) {
            return None;
        }
        Some(Self {
            name: json.string("name")?.to_owned(),
            query_url: json.string("url").filter(|url| is_template(url))?.to_owned(),
            suggestions_url: suggestions_url.map(str::to_owned),
        })
    }

    fn to_json(&self) -> Value {
        let mut json = json!({ "name": self.name, "url": self.query_url });
        if let Some(suggestions_url) = &self.suggestions_url {
            json["suggestionsUrl"] = suggestions_url.as_str().into();
        }
        json
    }
}

impl DnsServer {
    /// None for the resolver of the system.
    pub fn from_json(json: &Value) -> Option<Self> {
        if json.string("mode") != Some("custom") {
            return None;
        }
        let transport = json.named("type")?;
        // RFC 8484, 4.1. The HTTP Request: the server takes queries at the path of its URI.
        let path = match transport {
            DnsTransport::Https => json.string("path").filter(|path| path.starts_with('/'))?,
            DnsTransport::Udp | DnsTransport::Tls => "",
        };
        Some(Self {
            transport,
            address: json.string("server")?.to_owned(),
            port: json.integer("port")?,
            path: path.to_owned(),
            validates_dnssec_locally: json.bool("dnssec").unwrap_or(false),
        })
    }
}

/// The user's languages that there is a locale for, or the default ones if there is none.
pub fn languages_from_json(json: &Value) -> Vec<String> {
    let languages: Vec<_> = json
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|language| is_locale_available(language))
        .map(str::to_owned)
        .collect();
    if languages.is_empty() {
        default_languages()
    } else {
        languages
    }
}

pub fn dns_exceptions_from_json(json: &Value) -> Vec<String> {
    let mut domains = Vec::new();
    for domain in json.as_array().into_iter().flatten().filter_map(Value::as_str) {
        // NB: "*.example.com", ".example.com" and "example.com." all mean example.com and the names within it.
        let domain = domain.trim_ascii();
        let domain = domain.strip_prefix("*.").unwrap_or(domain).trim_matches('.');

        // NB: A name in another script is looked up by its ASCII form, which is what the resolver compares these to.
        //     Names that hosts have without being hostnames, such as ones with an underscore, are as good here.
        let options = ToAsciiOptions {
            check_hyphens: false,
            check_bidi: true,
            check_joiners: true,
            use_std3_ascii_rules: false,
            transitional_processing: false,
            verify_dns_length: false,
            ignore_invalid_punycode: false,
        };
        let Some(domain) = idna_to_ascii_utf16(&domain.encode_utf16().collect::<Vec<_>>(), options) else {
            continue;
        };
        // NB: Some full stops, such as U+3002, only become ones here.
        let domain = domain.trim_matches('.').to_ascii_lowercase();
        let is_domain = !domain.is_empty()
            && !domain.contains("..")
            && domain.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
        if is_domain && !domains.contains(&domain) {
            domains.push(domain);
        }
    }
    domains
}

fn is_valid_content_blocker_list_identifier(identifier: &str) -> bool {
    (1..=128).contains(&identifier.len())
        && identifier
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

impl Values {
    pub fn load(&mut self, json: &Map<String, Value>) {
        set(&mut self.first_run_complete, json.bool("firstRunComplete"));
        set(
            &mut self.last_open_directory,
            json.string("lastOpenDirectory").map(str::to_owned),
        );
        set(
            &mut self.devtools_page_state,
            json.string("devtoolsPageState").map(str::to_owned),
        );
        set(&mut self.window, json.get("window").map(WindowSettings::from_json));
        set(
            &mut self.devtools_window,
            json.get("devtoolsWindow").map(WindowSettings::from_json),
        );
        if let Some(url) = json.string("newTabPageURL").and_then(parse_url) {
            self.new_tab_page_url = url.as_str().to_owned();
        }
        set(&mut self.restore_previous_session, json.bool("restorePreviousSession"));
        set(&mut self.languages, json.get("languages").map(languages_from_json));
        set(
            &mut self.translation_prefers_higher_quality,
            json.bool("translationPrefersHigherQuality"),
        );
        set(&mut self.appearance, json.get("appearance").map(Appearance::from_json));
        if let Some(content) = json.object("content") {
            self.load_content(content);
        }
        set(&mut self.tabs, json.get("tabs").map(TabSettings::from_json));
        set(
            &mut self.browsing_behavior,
            json.get("browsingBehavior").map(BrowsingBehavior::from_json),
        );

        if let Some(search_engine) = json.object("searchEngine") {
            for engine in search_engine.array("custom").filter_map(SearchEngine::from_json) {
                self.add_search_engine(engine);
            }
            self.search_engine = search_engine
                .string("engine")
                .and_then(|name| self.search_engine_name(name));
            set(&mut self.search_suggestions, search_engine.bool("suggestions"));
        }

        if let Some(autoplay) = json.object("autoplay") {
            set(&mut self.autoplay_policy, autoplay.named("policy"));
            for site in autoplay.array("siteFilters") {
                if let Some(filter) = site.string("filter").filter(|filter| !filter.is_empty())
                    && let Some(policy) = site.named("policy")
                {
                    self.set_autoplay_policy_of_site(filter, Some(policy));
                }
            }
        }
        for name in PermissionName::ALL {
            let policy = json.object(name.as_str()).and_then(|setting| setting.string("policy"));
            self.blocked_permissions[name as usize] = policy == Some("block");
        }
        set(&mut self.global_privacy_control, json.bool("globalPrivacyControl"));
        self.never_send_crash_reports = json.string("crashReportSending") == Some("never");

        if let Some(background_networking) = json.object("backgroundNetworking") {
            set(
                &mut self.background_networking_enabled,
                background_networking.bool("enabled"),
            );
            if let Some(features) = background_networking.object("features") {
                set(
                    &mut self.filter_list_updates_enabled,
                    features.bool("contentBlockerSubscriptionUpdates"),
                );
                set(&mut self.update_checks_enabled, features.bool("updateChecks"));
            }
        }
        if let Some(content_blockers) = json.object("contentBlockers") {
            self.load_content_blockers(content_blockers);
        }

        if let Some(dns_settings) = json.get("dnsSettings") {
            self.dns_server = DnsServer::from_json(dns_settings);
            self.dns_server_is_automatic = self.dns_server.is_some() && dns_settings.bool("auto") == Some(true);
            set(
                &mut self.dns_exceptions,
                dns_settings.get("exceptions").map(dns_exceptions_from_json),
            );
        }
        if let Some(config_variables) = json.object(CONFIG_VARIABLES_KEY) {
            for variable in &CONFIG_VARIABLES {
                if let Some(value) = config_variables.get(variable.name) {
                    self.set_config_variable(variable.id, value);
                }
            }
        }
    }

    fn load_content(&mut self, json: &Map<String, Value>) {
        set(
            &mut self.default_zoom_level_factor,
            json.get("defaultZoomLevelFactor").and_then(Value::as_f64),
        );
        set(&mut self.enable_force_dark, json.bool("enableForceDark"));
        for (host, zoom_level) in json.object("zoomPerHost").into_iter().flatten() {
            if let Some(zoom_level) = zoom_level.as_f64() {
                self.zoom_per_host.insert(host.clone(), zoom_level);
            }
        }
        for (host, enabled) in json.object("forceDarkPerHost").into_iter().flatten() {
            if let Some(enabled) = enabled.as_bool().filter(|_| !host.is_empty()) {
                self.force_dark_per_host.insert(host.clone(), enabled);
            }
        }
    }

    fn load_content_blockers(&mut self, json: &Map<String, Value>) {
        set(&mut self.content_blocker_enabled, json.bool("enabled"));
        let sites = json.array("disabledSites").filter_map(Value::as_str);
        self.content_blocker_disabled_sites
            .extend(sites.filter_map(canonical_content_blocking_host));
        if let Some(built_in_lists) = json.object("builtInLists") {
            for list in &mut self.content_blocker_lists {
                set(&mut list.enabled, built_in_lists.bool(&list.identifier));
            }
        }
        let subscriptions = json.array("customSubscriptions").filter_map(|list| {
            let url = parse_http_url(list.string("url")?)?.as_str().to_owned();
            Some((list, list.string("url")?, Some(url)))
        });
        let local_lists = json
            .array("localLists")
            .filter_map(|list| Some((list, list.string("name")?, None)));
        for (list, name, url) in subscriptions.chain(local_lists) {
            if let Some(identifier) = list.string("identifier")
                && let Some(enabled) = list.bool("enabled")
                && is_valid_content_blocker_list_identifier(identifier)
                && !self.has_content_blocker_list(identifier)
            {
                self.content_blocker_lists.push(ContentBlockerList {
                    identifier: identifier.to_owned(),
                    name: name.to_owned(),
                    description: "",
                    url,
                    enabled,
                    built_in: false,
                    language_specific: false,
                });
            }
        }
        set(
            &mut self.custom_content_blocker_filters,
            json.string("customFilters").map(str::to_owned),
        );
    }

    pub fn to_json(&self) -> Map<String, Value> {
        let mut json = Map::new();
        let mut insert = |key: &str, value: Value| drop(json.insert(key.to_owned(), value));
        insert("firstRunComplete", self.first_run_complete.into());
        if !self.last_open_directory.is_empty() {
            insert("lastOpenDirectory", self.last_open_directory.as_str().into());
        }
        if !self.devtools_page_state.is_empty() {
            insert("devtoolsPageState", self.devtools_page_state.as_str().into());
        }
        insert("newTabPageURL", self.new_tab_page_url.as_str().into());
        insert("restorePreviousSession", self.restore_previous_session.into());
        insert("window", self.window.to_json());
        if self.devtools_window.has_position {
            insert("devtoolsWindow", self.devtools_window.to_json());
        }
        insert("languages", json!(self.languages));
        insert(
            "translationPrefersHigherQuality",
            self.translation_prefers_higher_quality.into(),
        );
        insert("appearance", self.appearance.to_json());
        insert(
            "content",
            json!({
                "defaultZoomLevelFactor": self.default_zoom_level_factor,
                "zoomPerHost": self.zoom_per_host,
                "enableForceDark": self.enable_force_dark,
                "forceDarkPerHost": self.force_dark_per_host,
            }),
        );
        insert("tabs", self.tabs.to_json());
        insert(
            "browsingBehavior",
            json!({
                "enableAutoscroll": self.browsing_behavior.enable_autoscroll,
                "enablePrimaryPaste": self.browsing_behavior.enable_primary_paste,
            }),
        );

        let mut search_engine = json!({ "engine": self.search_engine, "suggestions": self.search_suggestions });
        let custom_engines = self.custom_search_engines().iter().map(SearchEngine::to_json);
        if custom_engines.len() > 0 {
            search_engine["custom"] = custom_engines.collect();
        }
        insert("searchEngine", search_engine);

        let sites = self
            .autoplay_policy_per_site
            .iter()
            .map(|(site, policy)| json!({ "filter": site, "policy": policy.name() }));
        insert(
            "autoplay",
            json!({ "policy": self.autoplay_policy.name(), "siteFilters": sites.collect::<Value>() }),
        );
        for name in PermissionName::ALL {
            insert(name.as_str(), json!({ "policy": self.permission_policy_name(name) }));
        }
        insert("globalPrivacyControl", self.global_privacy_control.into());
        let crash_report_sending = if self.never_send_crash_reports { "never" } else { "ask" };
        insert("crashReportSending", crash_report_sending.into());

        let mut features = json!({ "contentBlockerSubscriptionUpdates": self.filter_list_updates_enabled });
        if self.environment.has_update_check {
            features["updateChecks"] = self.update_checks_enabled.into();
        }
        insert(
            "backgroundNetworking",
            json!({ "enabled": self.background_networking_enabled, "features": features }),
        );
        insert("contentBlockers", self.content_blockers_to_json());
        insert("dnsSettings", self.dns_settings_to_json());

        let config_variables = CONFIG_VARIABLES
            .iter()
            .zip(&self.config_variables)
            .filter(|(variable, _)| variable.is_available(self.environment.has_update_check))
            .map(|(variable, value)| (variable.name.to_owned(), value.clone()));
        insert(CONFIG_VARIABLES_KEY, config_variables.collect());
        json
    }

    pub fn permission_policy_name(&self, name: PermissionName) -> &'static str {
        if self.blocked_permissions[name as usize] {
            "block"
        } else {
            "ask"
        }
    }

    fn content_blockers_to_json(&self) -> Value {
        let mut built_in_lists = Map::new();
        let mut subscriptions = Vec::new();
        let mut local_lists = Vec::new();
        for list in &self.content_blocker_lists {
            let (identifier, enabled) = (&list.identifier, list.enabled);
            if list.built_in {
                built_in_lists.insert(identifier.clone(), enabled.into());
            } else if let Some(url) = &list.url {
                subscriptions.push(json!({ "identifier": identifier, "enabled": enabled, "url": url }));
            } else {
                local_lists.push(json!({ "identifier": identifier, "enabled": enabled, "name": list.name }));
            }
        }
        json!({
            "enabled": self.content_blocker_enabled,
            "disabledSites": self.content_blocker_disabled_sites,
            "builtInLists": built_in_lists,
            "customSubscriptions": subscriptions,
            "localLists": local_lists,
            "customFilters": self.custom_content_blocker_filters,
        })
    }

    // dnsSettings :: ({ mode: "system" } | { mode: "custom", server: string, port: u16, type: "udp" | "tls" | "https", path?: string, auto: bool, forciblyEnabled: bool, dnssec: bool })
    //                & { exceptions: [string], proxy?: { server: string, resolvesAllHostnames: bool } }
    // The path is where a server of type "https" takes queries.
    fn dns_settings_to_json(&self) -> Value {
        let mut json = match &self.dns_server {
            None => json!({ "mode": "system" }),
            Some(server) => {
                let mut json = json!({
                    "mode": "custom",
                    "server": server.address,
                    "port": server.port,
                    "type": server.transport.name(),
                    "dnssec": server.validates_dnssec_locally,
                    "forciblyEnabled": self.environment.dns_server_is_of_command_line,
                    "auto": self.dns_server_is_automatic,
                });
                if server.transport == DnsTransport::Https {
                    json["path"] = server.path.as_str().into();
                }
                json
            }
        };
        json["exceptions"] = json!(self.dns_exceptions);
        if let Some(proxy) = &self.environment.proxy {
            json["proxy"] = json!({
                "server": proxy.server,
                "resolvesAllHostnames": proxy.resolves_all_hostnames,
            });
        }
        json
    }
}

/// What turns one set of settings into another, by member. A member that is gone has the value null.
///
/// NB: Changes go down into objects, so that two processes that change different members of one object, like the zoom and
///     the forced dark mode of different sites, do not undo each other.
pub fn changes_between(from: &Map<String, Value>, to: &Map<String, Value>) -> Map<String, Value> {
    let mut changes = Map::new();
    for (key, value) in to {
        match (from.get(key), value) {
            (Some(previous), value) if previous == value => {}
            (Some(Value::Object(previous)), Value::Object(value)) => {
                changes.insert(key.clone(), changes_between(previous, value).into());
            }
            _ => drop(changes.insert(key.clone(), value.clone())),
        }
    }
    let gone = from.keys().filter(|key| !to.contains_key(*key));
    changes.extend(gone.map(|key| (key.clone(), Value::Null)));
    changes
}

pub fn apply_changes(settings: &mut Map<String, Value>, changes: &Map<String, Value>) {
    for (key, change) in changes {
        match change {
            Value::Null => drop(settings.shift_remove(key)),
            Value::Object(changes) => {
                // NB: A change to an object that is not here yet still carries no removed members into it.
                let setting = settings.entry(key).or_insert(Value::Null);
                if !setting.is_object() {
                    *setting = Map::new().into();
                }
                apply_changes(setting.as_object_mut().expect("it is an object now"), changes);
            }
            _ => drop(settings.insert(key.clone(), change.clone())),
        }
    }
}
