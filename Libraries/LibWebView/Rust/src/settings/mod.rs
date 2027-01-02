/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The settings of the browser. The Hub owns them and keeps them in a file. The UI process has a copy, whose changes it
//! sends to the Hub.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use liburl_rust::url::{BasicParseOptions, Url, basic_parse};
use serde_json::{Map, Value};

use crate::json_file;
use crate::permissions::{PERMISSION_COUNT, PermissionName};
use config_variables::{CONFIG_VARIABLE_COUNT, CONFIG_VARIABLES, ConfigVariableId};

pub mod config_variables;
mod content_blocker_lists;
pub mod ffi;
mod json;
pub mod page;

pub const DEFAULT_NEW_TAB_PAGE_URL: &str = "about:newtab";
const MAXIMUM_DEVTOOLS_PAGE_STATE_LENGTH: usize = 1024 * 1024;

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShowBookmarksBar {
    Always,
    Never,
    OnHover,
    OnNewTabPage,
}

/// Whether something follows the system's light or dark appearance, or always uses one of them.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ThemePreference {
    System,
    Light,
    Dark,
}

/// The colors of the browser's own tabs, toolbars and menus.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ColorTheme {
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
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Appearance {
    pub show_all_tabs_button: bool,
    pub show_sidebar_button: bool,
    pub show_home_button: bool,
    pub show_menu_bar: bool,
    pub always_show_scrollbars: bool,
    pub show_bookmarks_bar: ShowBookmarksBar,
    pub interface_theme: ThemePreference,
    pub website_color_scheme: ThemePreference,
    pub color_theme: ColorTheme,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            show_all_tabs_button: false,
            show_sidebar_button: true,
            show_home_button: false,
            show_menu_bar: false,
            always_show_scrollbars: cfg!(not(target_os = "macos")),
            show_bookmarks_bar: ShowBookmarksBar::Never,
            interface_theme: ThemePreference::System,
            website_color_scheme: ThemePreference::System,
            color_theme: ColorTheme::Neutral,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowSettings {
    pub has_position: bool,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub maximized: bool,
}

impl Default for WindowSettings {
    fn default() -> Self {
        Self {
            has_position: false,
            x: 0,
            y: 0,
            width: 1200,
            height: 900,
            maximized: false,
        }
    }
}

/// Which tabs may share a WebContent process.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TabProcesses {
    PerTab,
    PerOrigin,
    PerSite,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VerticalTabsPosition {
    Left,
    Right,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HorizontalTabMinWidthPreset {
    Small,
    Medium,
    Large,
}

/// The side of the page that the developer tools are docked to.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DevToolsSide {
    Right,
    Bottom,
    Left,
}

/// A width or a height that the user dragged something to, if they did.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DraggedSize {
    pub is_set: bool,
    pub size: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TabSettings {
    pub horizontal_tab_min_width_preset: HorizontalTabMinWidthPreset,
    pub vertical_tabs_enabled: bool,
    pub vertical_tabs_expanded: bool,
    pub vertical_tabs_expand_on_hover: bool,
    pub vertical_tabs_position: VerticalTabsPosition,
    pub everything_in_sidebar: bool,
    pub vertical_tabs_expanded_width: DraggedSize,
    pub extension_side_panel_width: DraggedSize,
    pub devtools_side: DevToolsSide,
    /// The side is then where the developer tools go back to.
    pub devtools_in_window: bool,
    pub devtools_width: DraggedSize,
    pub devtools_height: DraggedSize,
    pub discard_hidden_tabs_after_minutes: u32,
    pub tab_processes: TabProcesses,
    pub keep_spare_web_content_process: bool,
}

impl Default for TabSettings {
    fn default() -> Self {
        Self {
            horizontal_tab_min_width_preset: HorizontalTabMinWidthPreset::Small,
            vertical_tabs_enabled: false,
            vertical_tabs_expanded: true,
            vertical_tabs_expand_on_hover: false,
            vertical_tabs_position: VerticalTabsPosition::Left,
            everything_in_sidebar: false,
            vertical_tabs_expanded_width: DraggedSize::default(),
            extension_side_panel_width: DraggedSize::default(),
            devtools_side: DevToolsSide::Bottom,
            devtools_in_window: false,
            devtools_width: DraggedSize::default(),
            devtools_height: DraggedSize::default(),
            discard_hidden_tabs_after_minutes: 120,
            tab_processes: TabProcesses::PerOrigin,
            keep_spare_web_content_process: false,
        }
    }
}

impl TabSettings {
    fn shows_everything_in_sidebar(&self) -> bool {
        self.vertical_tabs_enabled && self.everything_in_sidebar
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BrowsingBehavior {
    pub enable_autoscroll: bool,
    pub enable_primary_paste: bool,
}

/// As in Web::HTML::AutoplayPolicy.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AutoplayPolicy {
    AllowAudioAndVideo,
    BlockAudio,
    BlockAudioAndVideo,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SearchEngine {
    pub name: String,
    pub query_url: String,
    pub suggestions_url: Option<String>,
}

#[rustfmt::skip]
const BUILTIN_SEARCH_ENGINES: [(&str, &str, Option<&str>); 11] = [
    ("Bing", "https://www.bing.com/search?q=%s", Some("https://www.bing.com/osjson.aspx?query=%s")),
    ("Brave", "https://search.brave.com/search?q=%s", Some("https://search.brave.com/api/suggest?q=%s")),
    ("DuckDuckGo", "https://duckduckgo.com/?q=%s", Some("https://duckduckgo.com/ac/?q=%s&type=list")),
    ("Ecosia", "https://ecosia.org/search?q=%s", Some("https://ac.ecosia.org/autocomplete?q=%s&type=list")),
    ("Google", "https://www.google.com/search?q=%s", Some("https://www.google.com/complete/search?client=chrome&q=%s")),
    ("Kagi", "https://kagi.com/search?q=%s", Some("https://kagisuggest.com/api/autosuggest?q=%s")),
    ("Mojeek", "https://www.mojeek.com/search?q=%s", None),
    ("Qwant", "https://www.qwant.com/?q=%s&t=web", Some("https://api.qwant.com/api/suggest/?client=opensearch&q=%s")),
    ("Startpage", "https://startpage.com/search?q=%s", Some("https://www.startpage.com/osuggestions?q=%s")),
    ("Yahoo", "https://search.yahoo.com/search?p=%s", Some("https://search.yahoo.com/sugg/gossip/gossip-us-ura/?output=fxjson&command=%s")),
    ("Yandex", "https://yandex.com/search/?text=%s", Some("https://suggest.yandex.com/suggest-ff.cgi?part=%s&uil=en&v=3")),
];

#[derive(Clone, Debug, PartialEq)]
pub struct ContentBlockerList {
    pub identifier: String,
    pub name: String,
    pub description: &'static str,
    /// None for a list that was imported from a file.
    pub url: Option<String>,
    pub enabled: bool,
    pub built_in: bool,
    pub language_specific: bool,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DnsTransport {
    Udp,
    Tls,
    Https,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DnsServer {
    pub transport: DnsTransport,
    pub address: String,
    pub port: u16,
    /// Where a server that is asked over HTTPS takes queries.
    pub path: String,
    pub validates_dnssec_locally: bool,
}

/// What the settings depend on besides their file. It stays as it is when the settings are replaced.
#[derive(Clone, Default)]
pub struct Environment {
    pub has_update_check: bool,
    pub proxy: Option<ResolvingProxy>,
    dns_server_is_of_command_line: bool,
}

/// A proxy that resolves hostnames, which bypasses the DNS settings.
#[derive(Clone)]
pub struct ResolvingProxy {
    pub server: String,
    pub resolves_all_hostnames: bool,
}

/// What the settings hold, all of which is written to the file.
#[derive(Clone)]
pub struct Values {
    environment: Environment,

    pub first_run_complete: bool,
    pub last_open_directory: String,
    /// What the developer tools keep, such as the sizes of their areas. Only they know what it means.
    pub devtools_page_state: String,
    pub window: WindowSettings,
    /// Has a position once the developer tools were in a window of their own.
    pub devtools_window: WindowSettings,
    pub new_tab_page_url: String,
    pub restore_previous_session: bool,
    pub languages: Vec<String>,
    pub translation_prefers_higher_quality: bool,
    pub appearance: Appearance,
    pub default_zoom_level_factor: f64,
    pub zoom_per_host: BTreeMap<String, f64>,
    pub enable_force_dark: bool,
    pub force_dark_per_host: BTreeMap<String, bool>,
    pub tabs: TabSettings,
    pub browsing_behavior: BrowsingBehavior,

    /// The name of one of the engines.
    pub search_engine: Option<String>,
    pub search_suggestions: bool,
    /// The built-in ones come first.
    pub search_engines: Vec<SearchEngine>,

    pub autoplay_policy: AutoplayPolicy,
    pub autoplay_policy_per_site: Vec<(String, AutoplayPolicy)>,
    pub blocked_permissions: [bool; PERMISSION_COUNT],
    pub global_privacy_control: bool,
    pub never_send_crash_reports: bool,

    pub background_networking_enabled: bool,
    pub filter_list_updates_enabled: bool,
    pub update_checks_enabled: bool,

    pub content_blocker_enabled: bool,
    pub content_blocker_disabled_sites: BTreeSet<String>,
    /// The built-in ones come first.
    pub content_blocker_lists: Vec<ContentBlockerList>,
    pub custom_content_blocker_filters: String,

    /// None for the resolver of the system.
    pub dns_server: Option<DnsServer>,
    /// If the settings page shows the server as one whose transport was found.
    pub dns_server_is_automatic: bool,
    /// Domains whose names are looked up with the resolver of the system instead.
    pub dns_exceptions: Vec<String>,

    config_variables: [Value; CONFIG_VARIABLE_COUNT],
}

impl Values {
    fn new(environment: Environment) -> Self {
        Self {
            environment,
            first_run_complete: false,
            last_open_directory: String::new(),
            devtools_page_state: String::new(),
            window: WindowSettings::default(),
            devtools_window: WindowSettings::default(),
            new_tab_page_url: DEFAULT_NEW_TAB_PAGE_URL.to_owned(),
            restore_previous_session: false,
            languages: default_languages(),
            translation_prefers_higher_quality: false,
            appearance: Appearance::default(),
            default_zoom_level_factor: 1.0,
            zoom_per_host: BTreeMap::new(),
            enable_force_dark: false,
            force_dark_per_host: BTreeMap::new(),
            tabs: TabSettings::default(),
            browsing_behavior: BrowsingBehavior {
                enable_autoscroll: true,
                enable_primary_paste: true,
            },
            search_engine: None,
            search_suggestions: false,
            search_engines: BUILTIN_SEARCH_ENGINES
                .iter()
                .map(|(name, query_url, suggestions_url)| SearchEngine {
                    name: (*name).to_owned(),
                    query_url: (*query_url).to_owned(),
                    suggestions_url: suggestions_url.map(str::to_owned),
                })
                .collect(),
            autoplay_policy: AutoplayPolicy::BlockAudio,
            autoplay_policy_per_site: Vec::new(),
            blocked_permissions: [false; PERMISSION_COUNT],
            global_privacy_control: false,
            never_send_crash_reports: false,
            background_networking_enabled: true,
            filter_list_updates_enabled: false,
            update_checks_enabled: true,
            content_blocker_enabled: false,
            content_blocker_disabled_sites: BTreeSet::new(),
            content_blocker_lists: content_blocker_lists::built_in_lists(),
            custom_content_blocker_filters: String::new(),
            dns_server: None,
            dns_server_is_automatic: false,
            dns_exceptions: Vec::new(),
            config_variables: CONFIG_VARIABLES.map(|variable| variable.default_value()),
        }
    }

    pub fn builtin_search_engines(&self) -> &[SearchEngine] {
        &self.search_engines[..BUILTIN_SEARCH_ENGINES.len()]
    }

    fn custom_search_engines(&self) -> &[SearchEngine] {
        &self.search_engines[BUILTIN_SEARCH_ENGINES.len()..]
    }

    /// The name, if an engine has it.
    pub fn search_engine_name(&self, name: &str) -> Option<String> {
        let engine = self.search_engines.iter().find(|engine| engine.name == name)?;
        Some(engine.name.clone())
    }

    pub fn add_search_engine(&mut self, engine: SearchEngine) {
        if self.search_engine_name(&engine.name).is_none() {
            self.search_engines.push(engine);
        }
    }

    pub fn remove_custom_search_engine(&mut self, name: &str) {
        // NB: A built-in engine stays, but is no longer the one in use.
        if self.search_engine.as_deref() == Some(name) {
            self.search_engine = None;
        }
        let mut index = 0;
        self.search_engines.retain(|engine| {
            index += 1;
            index <= BUILTIN_SEARCH_ENGINES.len() || engine.name != name
        });
    }

    /// Returns the site to the policy for every site if there is none for it.
    pub fn set_autoplay_policy_of_site(&mut self, site: &str, policy: Option<AutoplayPolicy>) {
        let index = self.autoplay_policy_per_site.iter().position(|entry| entry.0 == site);
        match (index, policy) {
            (Some(index), Some(policy)) => self.autoplay_policy_per_site[index].1 = policy,
            (Some(index), None) => drop(self.autoplay_policy_per_site.remove(index)),
            (None, Some(policy)) => self.autoplay_policy_per_site.push((site.to_owned(), policy)),
            (None, None) => {}
        }
    }

    pub fn has_content_blocker_list(&self, identifier: &str) -> bool {
        self.content_blocker_lists
            .iter()
            .any(|list| list.identifier == identifier)
    }

    /// Adds a list with an identifier of its own, which is the last one then.
    pub fn add_content_blocker_list(&mut self, name: String, url: Option<String>) {
        let identifier = loop {
            let mut random = [0; 8];
            ak::fill_with_random(&mut random);
            let identifier = format!("list-{:016x}", u64::from_ne_bytes(random));
            if !self.has_content_blocker_list(&identifier) {
                break identifier;
            }
        };
        self.content_blocker_lists.push(ContentBlockerList {
            identifier,
            name,
            description: "",
            url,
            enabled: true,
            built_in: false,
            language_specific: false,
        });
    }

    pub fn set_tabs(&mut self, mut tabs: TabSettings) {
        // NB: A collapsed sidebar leaves the toolbar across the top of the window, so switching to everything in the
        //     sidebar opens the sidebar to show the choice. It can be collapsed again afterwards.
        if tabs.shows_everything_in_sidebar() && !self.tabs.shows_everything_in_sidebar() {
            tabs.vertical_tabs_expanded = true;
        }
        self.tabs = tabs;
    }

    pub fn set_dns_server(&mut self, server: Option<DnsServer>, is_automatic: bool) {
        self.dns_server_is_automatic = is_automatic && server.is_some();
        self.dns_server = server;
        self.environment.dns_server_is_of_command_line = false;
    }

    /// Leaves the variable as it is if it cannot take the value.
    pub fn set_config_variable(&mut self, id: ConfigVariableId, value: &Value) {
        if let Some(value) = CONFIG_VARIABLES[id as usize].accept(value) {
            self.config_variables[id as usize] = value;
        }
    }
}

fn default_languages() -> Vec<String> {
    vec!["en-US".to_owned(), "en".to_owned()]
}

/// What a call changed, for the owner of the settings to pass on.
#[repr(C)]
#[must_use]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SettingsChanges {
    /// The settings were written, or would have been if they had a file.
    pub persisted: bool,
    pub save_failed: bool,
    /// If saving failed is another answer than before.
    pub save_failure_changed: bool,
    /// The change could not be made at all.
    pub refused: bool,

    pub new_tab_page_url: bool,
    pub restore_previous_session: bool,
    pub languages: bool,
    pub appearance: bool,
    pub content: bool,
    pub tabs: bool,
    pub browsing_behavior: bool,
    pub search_engine: bool,
    pub autoplay: bool,
    pub global_privacy_control: bool,
    pub crash_report_sending: bool,
    pub dns: bool,
    pub background_networking: bool,
    pub content_blockers: bool,
    /// By `PermissionName`.
    pub permissions: [bool; PERMISSION_COUNT],
    /// By `ConfigVariableId`.
    pub config_variables: [bool; CONFIG_VARIABLE_COUNT],
}

/// The part of the settings that the UI process keeps to follow those of the Hub.
#[derive(Default)]
struct HubState {
    /// The last word of the Hub, plus the changes that it has yet to confirm.
    last_known: Map<String, Value>,
    unconfirmed: Vec<(SettingsChangeId, Map<String, Value>)>,
    last_change: SettingsChangeId,
}

#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub struct SettingsChangeId(pub u64);

pub struct Settings {
    values: Values,
    /// None for the copy of the UI process.
    path: Option<PathBuf>,
    last_save_failed: bool,
    hub: HubState,

    // The choices made in private windows, which are never written. They end with the private session.
    private_zoom_per_host: BTreeMap<String, f64>,
    private_force_dark_per_host: BTreeMap<String, bool>,
    private_last_open_directory: String,
    private_devtools_page_state: String,
}

impl Settings {
    /// Loads the settings from the file, which they are kept in from then on. The languages of the platform stand in
    /// for the list of the user until the file has one.
    pub fn load(path: PathBuf, platform_languages: &[String], environment: Environment) -> Self {
        let mut values = Values::new(environment);

        // NB: The first language of the platform, then that language alone (en-US, then en), is the list that a browser
        //     starts with.
        if let Some(first) = platform_languages.iter().find(|language| is_locale_available(language)) {
            let base = first.split_once('-').map(|(base, _)| base);
            values.languages = std::iter::once(first.as_str())
                .chain(base.filter(|base| is_locale_available(base)))
                .map(str::to_owned)
                .collect();
        }

        match read_file(&path) {
            Ok(json) => values.load(&json),
            Err(error) => warn(&format!("Unable to read Ladybird settings: {error}")),
        }
        Self::new(values, Some(path))
    }

    /// A copy of settings that another process owns.
    pub fn copy(json: &Map<String, Value>, environment: Environment) -> Self {
        let mut values = Values::new(environment);
        values.load(json);
        let mut settings = Self::new(values, None);
        settings.hub.last_known = settings.to_json();
        settings
    }

    fn new(values: Values, path: Option<PathBuf>) -> Self {
        Self {
            values,
            path,
            last_save_failed: false,
            hub: HubState::default(),
            private_zoom_per_host: BTreeMap::new(),
            private_force_dark_per_host: BTreeMap::new(),
            private_last_open_directory: String::new(),
            private_devtools_page_state: String::new(),
        }
    }

    pub fn values(&self) -> &Values {
        &self.values
    }

    pub fn last_save_failed(&self) -> bool {
        self.last_save_failed
    }

    pub fn to_json(&self) -> Map<String, Value> {
        self.values.to_json()
    }

    /// Changes the values, and writes them if that made any difference.
    pub fn change(&mut self, change: impl FnOnce(&mut Values)) -> SettingsChanges {
        let previous = self.to_json();
        change(&mut self.values);
        let current = self.to_json();
        let mut changes = SettingsChanges::between(&previous, &current);
        // NB: A change that was made before but could not be written is worth another attempt.
        if previous != current || self.last_save_failed {
            self.persist(&current, &mut changes);
        }
        changes
    }

    /// Fails without a change if the file cannot be written.
    pub fn complete_first_run(&mut self) -> SettingsChanges {
        let was_complete = std::mem::replace(&mut self.values.first_run_complete, true);
        let mut changes = SettingsChanges::default();
        self.persist(&self.to_json(), &mut changes);
        if changes.save_failed || self.path.is_none() {
            self.values.first_run_complete = was_complete;
            changes.refused = true;
        }
        // NB: Nothing in the UI process shows it.
        changes.persisted = false;
        changes
    }

    fn persist(&mut self, json: &Map<String, Value>, changes: &mut SettingsChanges) {
        changes.persisted = true;
        let Some(path) = &self.path else { return };
        let contents = serde_json::to_string(json).expect("a map with string keys can be written");
        let result = json_file::write(path, contents.as_bytes());
        if let Err(error) = &result {
            warn(&format!("Unable to persist Ladybird settings: {error}"));
        }
        changes.save_failed = result.is_err();
        changes.save_failure_changed =
            std::mem::replace(&mut self.last_save_failed, changes.save_failed) != changes.save_failed;
    }

    /// Takes a server that the command line names, which is not written for its own sake.
    pub fn set_dns_server_of_command_line(&mut self, server: DnsServer) -> SettingsChanges {
        let previous = self.to_json();
        self.values.set_dns_server(Some(server), false);
        self.values.environment.dns_server_is_of_command_line = true;
        SettingsChanges::between(&previous, &self.to_json())
    }

    pub fn set_content_blocker_enabled_for_site(&mut self, site: &str, enabled: bool) -> SettingsChanges {
        let Some(host) = canonical_content_blocking_host(site) else {
            return SettingsChanges {
                refused: true,
                ..Default::default()
            };
        };
        self.change(|values| {
            if enabled {
                values.content_blocker_disabled_sites.remove(&host);
            } else {
                values.content_blocker_disabled_sites.insert(host);
            }
        })
    }

    pub fn remove_content_blocker_list(&mut self, identifier: &str) -> SettingsChanges {
        let is_removed = |list: &ContentBlockerList| !list.built_in && list.identifier == identifier;
        if !self.values.content_blocker_lists.iter().any(is_removed) {
            return SettingsChanges {
                refused: true,
                ..Default::default()
            };
        }
        self.change(|values| values.content_blocker_lists.retain(|list| !is_removed(list)))
    }

    pub fn set_zoom_for_host(&mut self, host: &str, zoom_level: f64, is_private: bool) -> SettingsChanges {
        if host.is_empty() {
            return SettingsChanges::default();
        }
        if is_private {
            let previous = self.private_zoom_per_host.insert(host.to_owned(), zoom_level);
            return SettingsChanges::of_content(previous != Some(zoom_level));
        }
        self.change(|values| {
            if zoom_level == values.default_zoom_level_factor {
                values.zoom_per_host.remove(host);
            } else {
                values.zoom_per_host.insert(host.to_owned(), zoom_level);
            }
        })
    }

    /// Returns the host to the choice for every host if there is none for it.
    pub fn set_force_dark_for_host(&mut self, host: &str, choice: Option<bool>, is_private: bool) -> SettingsChanges {
        if host.is_empty() {
            return SettingsChanges::default();
        }
        let set = |choices: &mut BTreeMap<String, bool>| match choice {
            Some(enabled) => choices.insert(host.to_owned(), enabled),
            None => choices.remove(host),
        };
        if is_private {
            return SettingsChanges::of_content(set(&mut self.private_force_dark_per_host) != choice);
        }
        self.change(|values| {
            set(&mut values.force_dark_per_host);
        })
    }

    pub fn set_last_open_directory(&mut self, directory: String, is_private: bool) -> SettingsChanges {
        if is_private {
            self.private_last_open_directory = directory;
            return SettingsChanges::default();
        }
        self.change(|values| values.last_open_directory = directory)
    }

    /// More than the tools would ever keep is refused, as the file with the settings holds it.
    pub fn set_devtools_page_state(&mut self, state: String, is_private: bool) -> SettingsChanges {
        if state.len() > MAXIMUM_DEVTOOLS_PAGE_STATE_LENGTH {
            return SettingsChanges {
                refused: true,
                ..SettingsChanges::default()
            };
        }
        if is_private {
            self.private_devtools_page_state = state;
            return SettingsChanges::default();
        }
        self.change(|values| values.devtools_page_state = state)
    }

    /// The private session has ended, so nothing that shows its choices is left.
    pub fn forget_private_choices(&mut self) {
        self.private_zoom_per_host.clear();
        self.private_force_dark_per_host.clear();
        self.private_last_open_directory.clear();
        self.private_devtools_page_state.clear();
    }

    fn replace(&mut self, json: &Map<String, Value>) {
        // NB: Loading only sets what the JSON has, so what it leaves out must go back to its default first.
        self.values = Values::new(self.values.environment.clone());
        self.values.load(json);
    }

    /// Applies what `take_changes_for_hub()` returned in the UI process. What the UI did not change stays as it is here,
    /// however old its copy is.
    pub fn apply_changes_from_ui(&mut self, changes_from_ui: &Map<String, Value>) -> SettingsChanges {
        let previous = self.to_json();
        let mut json = previous.clone();
        json::apply_changes(&mut json, changes_from_ui);
        self.replace(&json);

        let current = self.to_json();
        let mut changes = SettingsChanges::between(&previous, &current);
        // NB: The UI waits to hear that its change arrived, even if it came to nothing.
        self.persist(&current, &mut changes);
        changes
    }

    /// The changes that were made to the copy of the UI process since the last call, which the Hub is to confirm by the
    /// ID.
    pub fn take_changes_for_hub(&mut self) -> Option<(SettingsChangeId, String)> {
        let current = self.to_json();
        let changes = json::changes_between(&self.hub.last_known, &current);
        if changes.is_empty() {
            return None;
        }
        let json = serde_json::to_string(&changes).expect("a map with string keys can be written");
        self.hub.last_known = current;
        self.hub.last_change.0 += 1;
        self.hub.unconfirmed.push((self.hub.last_change, changes));
        Some((self.hub.last_change, json))
    }

    /// Takes over the settings of the Hub, which has applied the changes up to and with the one with the ID. What it sent
    /// can be older than a change that was made here, which must not go away until the Hub has it.
    pub fn follow_hub(&mut self, mut json: Map<String, Value>, last_applied: SettingsChangeId) -> SettingsChanges {
        self.hub.unconfirmed.retain(|(id, _)| *id > last_applied);
        for (_, changes) in &self.hub.unconfirmed {
            json::apply_changes(&mut json, changes);
        }
        let previous = self.to_json();
        self.replace(&json);
        self.hub.last_known = self.to_json();
        SettingsChanges::between(&previous, &self.hub.last_known)
    }
}

impl SettingsChanges {
    fn between(previous: &Map<String, Value>, current: &Map<String, Value>) -> Self {
        let changed = |key: &str| previous.get(key) != current.get(key);
        let config_variable =
            |settings: &Map<String, Value>, name| settings.get(json::CONFIG_VARIABLES_KEY)?.get(name).cloned();
        Self {
            new_tab_page_url: changed("newTabPageURL"),
            restore_previous_session: changed("restorePreviousSession"),
            languages: changed("languages"),
            appearance: changed("appearance"),
            content: changed("content"),
            tabs: changed("tabs"),
            browsing_behavior: changed("browsingBehavior"),
            search_engine: changed("searchEngine"),
            autoplay: changed("autoplay"),
            global_privacy_control: changed("globalPrivacyControl"),
            crash_report_sending: changed("crashReportSending"),
            dns: changed("dnsSettings"),
            background_networking: changed("backgroundNetworking"),
            content_blockers: changed("contentBlockers"),
            permissions: PermissionName::ALL.map(|name| changed(name.as_str())),
            config_variables: CONFIG_VARIABLES
                .map(|variable| config_variable(previous, variable.name) != config_variable(current, variable.name)),
            ..Self::default()
        }
    }

    fn of_content(content: bool) -> Self {
        Self {
            content,
            ..Self::default()
        }
    }
}

fn read_file(path: &Path) -> std::io::Result<Map<String, Value>> {
    match std::fs::read(path) {
        Ok(contents) => Ok(serde_json::from_slice(&contents)?),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Map::new()),
        Err(error) => Err(error),
    }
}

fn warn(message: &str) {
    // NB: eprintln!() panics if it cannot write.
    writeln!(std::io::stderr(), "{message}").ok();
}

fn parse_url(url: &str) -> Option<Url> {
    basic_parse(url, BasicParseOptions::new())
}

fn parse_http_url(url: &str) -> Option<Url> {
    parse_url(url).filter(|url| matches!(url.scheme(), "http" | "https"))
}

/// The host as content_blocking_site() in LibWebCommon returns it for a URL of the site.
fn canonical_content_blocking_host(host: &str) -> Option<String> {
    let is_ipv6_address = host.starts_with('[') && host.ends_with(']');
    let is_forbidden = |c: char| c.is_ascii_control() || " /\\?#@*%".contains(c);
    if host.is_empty() || (host.contains(':') && !is_ipv6_address) || host.contains(is_forbidden) {
        return None;
    }
    let url = parse_url(&format!("http://{host}/"))?;
    if url.port().is_some() || url.includes_credentials() {
        return None;
    }
    let host = url.serialized_host()?;
    let host = host.strip_suffix('.').unwrap_or(host);
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// Mirrors UnicodeIntlText in LibUnicode/IntlExports.h.
#[repr(C)]
struct UnicodeIntlText {
    latin1: *const u8,
    utf16: *const u16,
    length: usize,
    is_ascii: bool,
}

unsafe extern "C" {
    safe fn unicode_is_locale_available(locale: UnicodeIntlText) -> bool;
}

fn is_locale_available(locale: &str) -> bool {
    locale.is_ascii()
        && unicode_is_locale_available(UnicodeIntlText {
            latin1: locale.as_ptr(),
            utf16: std::ptr::null(),
            length: locale.len(),
            is_ascii: true,
        })
}

#[cfg(test)]
mod tests;
