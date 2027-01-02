/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What answers a page of about:settings or about:welcome. It takes in what happens, and hands out what the browser is
//! to do about it.

use std::collections::VecDeque;

use liburl_rust::url::default_port_for_scheme;
use serde_json::{Map, Value, json};

use super::config_variables::{CONFIG_VARIABLES, ConfigVariable, ConfigVariableDefault, ConfigVariableId};
use super::json::{self, Members, Named, integer};
use super::{
    Appearance, BrowsingBehavior, DEFAULT_NEW_TAB_PAGE_URL, DnsServer, SearchEngine, Settings, SettingsChanges,
    TabSettings, Values, parse_http_url, parse_url, warn,
};
use crate::ffi_bytes::FfiBytes;
use crate::permissions::{PermissionDecision, PermissionName, PermissionStore, SiteOrigin};

const MAXIMUM_CUSTOM_FILTERS_LENGTH: usize = 4 * 1024 * 1024;

/// As in WebView::DefaultBrowserStatus.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DefaultBrowserStatus {
    Unknown,
    Unavailable,
    NotDefault,
    Default,
}

/// When a filter list was last updated, if it ever was.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ListUpdateTime {
    pub is_known: bool,
    pub milliseconds_since_epoch: i64,
}

/// What the page shows of the browser besides its settings.
pub struct Browser<'a> {
    pub facts: BrowserFacts,
    /// By the index of the list in the settings.
    pub list_update_times: &'a [ListUpdateTime],
    pub permissions: &'a PermissionStore,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BrowserFacts {
    pub is_final_release: bool,
    pub supports_system_menu_bar: bool,
    pub supports_primary_paste: bool,
    pub supports_vertical_tabs: bool,
    pub supports_client_side_window_decorations: bool,
    pub supports_geolocation: bool,
    pub autoplay_is_forcibly_enabled: bool,
    pub content_blocker_lists_are_updating: bool,
    pub default_browser: DefaultBrowserStatus,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CrashReportsFolder {
    Shown,
    Failed,
    Unsupported,
}

/// Something that happened, with text that lives for the call.
#[repr(C, u8)]
pub enum SettingsPageEvent {
    /// The page sent a message, whose data is JSON.
    Message {
        name: FfiBytes,
        data: FfiBytes,
    },
    /// Anything that the page shows may be another than before.
    Changed,
    CrashReportsWaiting(u64),
    CrashReportsFolder(CrashReportsFolder),
    /// What the system said of the failure can be empty.
    MadeDefaultBrowser {
        failed: bool,
        system_message: FfiBytes,
    },
    /// The error is empty if the list was imported.
    ImportedContentBlockerList {
        name: FfiBytes,
        error: FfiBytes,
    },
    EstimatedBrowsingDataSizes {
        cache_since_requested_time: u64,
        total_cache: u64,
        site_data_since_requested_time: u64,
        total_site_data: u64,
    },
    ClearedBrowsingData,
    /// The URL of the server is empty if none was found.
    DetectedDnsServer {
        asked: FfiBytes,
        url: FfiBytes,
    },
}

/// Something that the browser is to do, with text that lives until the next call.
#[repr(C, u8)]
#[derive(Clone, Copy)]
pub enum SettingsPageAction {
    /// Nothing more until the next event.
    Nothing,
    /// Sends the page a message, whose data is JSON.
    SendMessage {
        name: FfiBytes,
        data: FfiBytes,
    },
    DidChangeSettings(SettingsChanges),
    SetSiteDecision {
        permission: PermissionName,
        origin: FfiBytes,
        has_decision: bool,
        /// Only of meaning if there is one.
        decision: PermissionDecision,
    },
    DownloadContentBlockerListIfNeeded(FfiBytes),
    UpdateContentBlockerLists,
    RemoveContentBlockerList(FfiBytes),
    ImportContentBlockerList {
        name: FfiBytes,
        contents: FfiBytes,
    },
    MakeDefaultBrowser,
    CountWaitingCrashReports,
    ShowCrashReportsFolder,
    DiscardCrashReports,
    EstimateBrowsingDataSizes {
        since_milliseconds: i64,
    },
    ClearBrowsingData {
        since_milliseconds: i64,
        cached_files: bool,
        history: bool,
        download_history: bool,
        site_data: bool,
    },
    DetectDnsServer {
        server: FfiBytes,
        port: u16,
        asked: FfiBytes,
    },
    LoadPasskeys,
    RemovePasskey(FfiBytes),
    /// Opens the new tab page in place of this one.
    OpenNewTabPage,
}

pub struct SettingsPage {
    is_welcome_page: bool,
    /// What the page was last sent of the settings, once it asked for them.
    shown: Option<Map<String, Value>>,
    actions: VecDeque<SettingsPageAction>,
    /// The text of the actions.
    texts: Vec<String>,
}

impl SettingsPage {
    pub fn new(is_welcome_page: bool) -> Self {
        Self {
            is_welcome_page,
            shown: None,
            actions: VecDeque::new(),
            texts: Vec::new(),
        }
    }

    pub fn next_action(&mut self) -> SettingsPageAction {
        self.actions.pop_front().unwrap_or_else(|| {
            self.texts.clear();
            SettingsPageAction::Nothing
        })
    }

    fn lend(&mut self, text: impl Into<String>) -> FfiBytes {
        let text = text.into();
        // NB: The bytes stay where they are when the string moves.
        let bytes = FfiBytes::from_slice(text.as_bytes());
        self.texts.push(text);
        bytes
    }

    fn send(&mut self, name: &str, data: Value) {
        let action = SettingsPageAction::SendMessage {
            name: self.lend(name),
            data: self.lend(data.to_string()),
        };
        self.actions.push_back(action);
    }

    fn did_change(&mut self, changes: SettingsChanges) {
        self.actions.push_back(SettingsPageAction::DidChangeSettings(changes));
    }

    fn download_list_if_needed(&mut self, identifier: &str) {
        let identifier = self.lend(identifier);
        self.actions
            .push_back(SettingsPageAction::DownloadContentBlockerListIfNeeded(identifier));
    }

    fn set_site_decision(&mut self, permission: PermissionName, origin: &str, decision: Option<PermissionDecision>) {
        let action = SettingsPageAction::SetSiteDecision {
            permission,
            origin: self.lend(origin),
            has_decision: decision.is_some(),
            decision: decision.unwrap_or(PermissionDecision::Block),
        };
        self.actions.push_back(action);
    }

    /// Sends the page what is another than what it was last sent.
    pub fn send_changes(&mut self, settings: &Settings, browser: &Browser) {
        let Some(shown) = &self.shown else { return };
        let current = settings_shown_on_page(settings, browser);
        let mut changes = Map::new();
        for (key, value) in &current {
            if shown.get(key) != Some(value) {
                changes.insert(key.clone(), value.clone());
            }
        }
        for key in shown.keys().filter(|key| !current.contains_key(*key)) {
            changes.insert(key.clone(), Value::Null);
        }
        self.shown = Some(current);
        if !changes.is_empty() {
            self.send("loadSettings", changes.into());
        }
    }

    pub fn receive_message(&mut self, name: &str, data: &Value, settings: &mut Settings, browser: &Browser) {
        if self
            .receive_message_of_any_page(name, data, settings, browser)
            .is_some()
        {
            return;
        }
        let is_known = if self.is_welcome_page {
            name == "completeFirstRun" && {
                self.complete_first_run(settings);
                true
            }
        } else {
            self.receive_message_of_settings_page(name, data, settings, browser)
        };
        if !is_known {
            warn(&format!(
                "Received message from WebUI for unrecognized interface: {name}"
            ));
        }
    }

    /// Returns None for a message that only one of the pages sends, or none.
    fn receive_message_of_any_page(
        &mut self,
        name: &str,
        data: &Value,
        settings: &mut Settings,
        browser: &Browser,
    ) -> Option<()> {
        match name {
            "loadFeatures" => self.send(
                "loadFeatures",
                json!({
                    "menuBar": browser.facts.supports_system_menu_bar,
                    "primaryPaste": browser.facts.supports_primary_paste,
                    "verticalTabs": browser.facts.supports_vertical_tabs,
                    "geolocation": browser.facts.supports_geolocation,
                }),
            ),
            "loadCurrentSettings" => {
                let current = settings_shown_on_page(settings, browser);
                self.send("loadSettings", current.clone().into());
                self.shown = Some(current);
            }
            "refreshSettings" => self.send_changes(settings, browser),
            "loadAvailableEngines" => {
                let engines = settings.values().builtin_search_engines().iter();
                let engines = engines.map(
                    |engine| json!({ "name": engine.name, "supportsSuggestions": engine.suggestions_url.is_some() }),
                );
                self.send("loadEngines", json!({ "search": engines.collect::<Value>() }));
            }
            "setTabSettings" => {
                let is_welcome_page = self.is_welcome_page;
                self.did_change(settings.change(|values| {
                    let current = values.tabs;
                    let mut tabs = TabSettings::from_json(data);
                    // NB: The page does not control these. A sidebar layout picked on the welcome page opens expanded,
                    //     so the choice shows in the window at once.
                    tabs.vertical_tabs_expanded =
                        current.vertical_tabs_expanded || (is_welcome_page && tabs.vertical_tabs_enabled);
                    tabs.vertical_tabs_expanded_width = current.vertical_tabs_expanded_width;
                    tabs.extension_side_panel_width = current.extension_side_panel_width;
                    tabs.devtools_side = current.devtools_side;
                    tabs.devtools_in_window = current.devtools_in_window;
                    tabs.devtools_width = current.devtools_width;
                    tabs.devtools_height = current.devtools_height;
                    values.set_tabs(tabs);
                }));
            }
            "setSearchEngineSettings" => {
                let engine = data
                    .member("engine")
                    .filter(|engine| engine.is_null() || engine.is_string());
                if let (Some(engine), Some(suggestions)) = (engine, data.bool("suggestions")) {
                    self.did_change(settings.change(|values| {
                        values.search_engine = engine.as_str().and_then(|name| values.search_engine_name(name));
                        values.search_suggestions = suggestions;
                    }));
                }
            }
            "setContentBlockerEnabled" => {
                self.set_bool(settings, data, |values, enabled| {
                    values.content_blocker_enabled = enabled;
                });
                if data.as_bool() == Some(true) {
                    for list in settings
                        .values()
                        .content_blocker_lists
                        .iter()
                        .filter(|list| list.enabled)
                    {
                        self.download_list_if_needed(&list.identifier);
                    }
                }
            }
            "setContentBlockerEnabledForSite" => {
                if let (Some(site), Some(enabled)) = (data.string("site"), data.bool("enabled")) {
                    self.did_change(settings.set_content_blocker_enabled_for_site(site, enabled));
                }
            }
            "setContentBlockerListEnabled" => {
                if let (Some(identifier), Some(enabled)) = (data.string("identifier"), data.bool("enabled")) {
                    self.did_change(settings.change(|values| {
                        let mut lists = values.content_blocker_lists.iter_mut();
                        if let Some(list) = lists.find(|list| list.identifier == identifier) {
                            list.enabled = enabled;
                        }
                    }));
                    if enabled && settings.values().content_blocker_enabled {
                        self.download_list_if_needed(identifier);
                    }
                }
            }
            "setFilterListUpdatesEnabled" => {
                self.set_bool(settings, data, |values, enabled| {
                    values.filter_list_updates_enabled = enabled;
                });
            }
            "setUpdateChecksEnabled" => {
                self.set_bool(settings, data, |values, enabled| values.update_checks_enabled = enabled);
            }
            "setAppearance" => {
                self.did_change(settings.change(|values| values.appearance = Appearance::from_json(data)));
            }
            "makeDefaultBrowser" => self.actions.push_back(SettingsPageAction::MakeDefaultBrowser),
            _ => return None,
        }
        Some(())
    }

    fn receive_message_of_settings_page(
        &mut self,
        name: &str,
        data: &Value,
        settings: &mut Settings,
        browser: &Browser,
    ) -> bool {
        match name {
            "loadCrashReportsWaiting" => self.actions.push_back(SettingsPageAction::CountWaitingCrashReports),
            "showCrashReports" => self.actions.push_back(SettingsPageAction::ShowCrashReportsFolder),
            "setNewTabPageURL" => {
                if let Some(url) = data.as_str().and_then(parse_url) {
                    self.did_change(settings.change(|values| values.new_tab_page_url = url.as_str().to_owned()));
                }
            }
            "setRestorePreviousSession" => {
                self.set_bool(settings, data, |values, restore| {
                    values.restore_previous_session = restore;
                });
            }
            "setLanguages" => {
                self.did_change(settings.change(|values| values.languages = json::languages_from_json(data)));
            }
            "resetHostSetting" => {
                let host = data.string("host");
                // NB: Leaving out the host resets every host.
                if host.is_some() || data.member("host").is_none() {
                    self.reset_host_setting(settings, data.string("setting"), host);
                }
            }
            "setContentSettings" => self.did_change(settings.change(|values| {
                // NB: The choices for hosts change through their own controls, independently of edits to the default.
                values.default_zoom_level_factor = data
                    .member("defaultZoomLevelFactor")
                    .and_then(Value::as_f64)
                    .unwrap_or(1.0);
                values.enable_force_dark = data.bool("enableForceDark").unwrap_or(false);
            })),
            "setBrowsingBehavior" => {
                self.did_change(settings.change(|values| values.browsing_behavior = BrowsingBehavior::from_json(data)));
            }
            "setConfigVariable" => {
                if let (Some(name), Some(value)) = (data.string("name"), data.member("value"))
                    && let Some(variable) = CONFIG_VARIABLES.iter().find(|variable| variable.name == name)
                {
                    self.did_change(settings.change(|values| values.set_config_variable(variable.id, value)));
                }
            }
            "addCustomSearchEngine" => {
                if let Some(engine) = SearchEngine::from_json(data) {
                    self.did_change(settings.change(|values| values.add_search_engine(engine)));
                }
            }
            "removeCustomSearchEngine" => {
                if let Some(engine) = SearchEngine::from_json(data) {
                    self.did_change(settings.change(|values| values.remove_custom_search_engine(&engine.name)));
                }
            }
            "loadForciblyEnabledSiteSettings" => {
                let forcibly_enabled: &[&str] = if browser.facts.autoplay_is_forcibly_enabled {
                    &["autoplay"]
                } else {
                    &[]
                };
                self.send("forciblyEnableSiteSettings", json!(forcibly_enabled));
            }
            "setSiteSettingPolicy" => self.set_site_setting_policy(data, settings),
            "addSiteSettingFilter" | "removeSiteSettingFilter" => {
                self.set_site_setting_filter(data, name == "addSiteSettingFilter", settings);
            }
            "removeAllSiteSettingFilters" => match data.string("setting") {
                Some("autoplay") => {
                    self.did_change(settings.change(|values| values.autoplay_policy_per_site.clear()));
                }
                setting => {
                    if let Some(name) = setting.and_then(permission_name) {
                        for (origin, _) in browser.permissions.site_decisions(name) {
                            self.set_site_decision(name, origin.as_str(), None);
                        }
                    }
                }
            },
            "estimateBrowsingDataSizes" if data.is_object() => {
                self.actions.push_back(SettingsPageAction::EstimateBrowsingDataSizes {
                    since_milliseconds: since_milliseconds(data),
                });
            }
            "clearBrowsingData" if data.is_object() => {
                self.actions.push_back(SettingsPageAction::ClearBrowsingData {
                    since_milliseconds: since_milliseconds(data),
                    cached_files: data.bool("cachedFiles") == Some(true),
                    history: data.bool("history") == Some(true),
                    download_history: data.bool("downloadHistory") == Some(true),
                    site_data: data.bool("siteData") == Some(true),
                });
            }
            "loadPasskeys" => self.actions.push_back(SettingsPageAction::LoadPasskeys),
            "removePasskey" => {
                if let Some(id) = data.as_str() {
                    let id = self.lend(id);
                    self.actions.push_back(SettingsPageAction::RemovePasskey(id));
                }
            }
            "setGlobalPrivacyControl" => {
                self.set_bool(settings, data, |values, enabled| {
                    values.global_privacy_control = enabled;
                });
            }
            "setCrashReportSending" => {
                if let Some(sending) = data.as_str() {
                    let never = sending == "never";
                    self.did_change(settings.change(|values| values.never_send_crash_reports = never));
                    if never {
                        self.actions.push_back(SettingsPageAction::DiscardCrashReports);
                    }
                }
            }
            "setServicesNetworkAccessEnabled" => {
                self.set_bool(settings, data, |values, enabled| {
                    values.background_networking_enabled = enabled;
                });
            }
            "updateContentBlockerLists" => self.actions.push_back(SettingsPageAction::UpdateContentBlockerLists),
            "addCustomContentBlockerSubscription" => {
                if let Some(url) = data.as_str() {
                    let result = self.add_content_blocker_subscription(url, settings);
                    self.report_content_blocker_result("subscription", result);
                }
            }
            "removeContentBlockerList" => {
                if let Some(identifier) = data.as_str() {
                    let identifier = self.lend(identifier);
                    self.actions
                        .push_back(SettingsPageAction::RemoveContentBlockerList(identifier));
                }
            }
            "importLocalContentBlockerList" => {
                let name = data.string("name").filter(|name| !name.is_empty());
                if let (Some(name), Some(contents)) = (name, data.string("contents")) {
                    let action = SettingsPageAction::ImportContentBlockerList {
                        name: self.lend(name),
                        contents: self.lend(contents),
                    };
                    self.actions.push_back(action);
                }
            }
            "setCustomContentBlockerFilters" => {
                if let Some(filters) = data
                    .as_str()
                    .filter(|filters| filters.len() <= MAXIMUM_CUSTOM_FILTERS_LENGTH)
                {
                    self.did_change(
                        settings.change(|values| values.custom_content_blocker_filters = filters.to_owned()),
                    );
                }
            }
            "setDNSSettings" => {
                let is_automatic = data.bool("auto") == Some(true);
                let server = DnsServer::from_json(data);
                self.did_change(settings.change(|values| values.set_dns_server(server, is_automatic)));
            }
            "setDNSExceptions" => {
                self.did_change(settings.change(|values| values.dns_exceptions = json::dns_exceptions_from_json(data)));
            }
            "detectDNSServer" if data.is_object() => match (data.string("server"), data.integer("port")) {
                (Some(server), Some(port)) => {
                    let action = SettingsPageAction::DetectDnsServer {
                        server: self.lend(server),
                        port,
                        asked: self.lend(data.to_string()),
                    };
                    self.actions.push_back(action);
                }
                // NB: The page waits for an answer, so it gets one whatever happens.
                _ => self.did_detect_dns_server(data.clone(), ""),
            },
            "estimateBrowsingDataSizes" | "clearBrowsingData" | "detectDNSServer" => {}
            _ => return false,
        }
        true
    }

    fn set_bool(&mut self, settings: &mut Settings, data: &Value, set: impl FnOnce(&mut Values, bool)) {
        if let Some(value) = data.as_bool() {
            self.did_change(settings.change(|values| set(values, value)));
        }
    }

    fn complete_first_run(&mut self, settings: &mut Settings) {
        let changes = settings.complete_first_run();
        self.did_change(changes);
        if changes.refused {
            self.send(
                "firstRunError",
                json!("Could not save your settings. Please try again."),
            );
        } else {
            self.actions.push_back(SettingsPageAction::OpenNewTabPage);
        }
    }

    fn reset_host_setting(&mut self, settings: &mut Settings, setting: Option<&str>, host: Option<&str>) {
        let is_kept = |other: &String| host.is_some_and(|host| host != other);
        let changes = match setting {
            Some("zoom") => settings.change(|values| values.zoom_per_host.retain(|other, _| is_kept(other))),
            Some("force-dark") => {
                settings.change(|values| values.force_dark_per_host.retain(|other, _| is_kept(other)))
            }
            _ => return,
        };
        self.did_change(changes);
    }

    fn set_site_setting_policy(&mut self, data: &Value, settings: &mut Settings) {
        let (Some(setting), Some(policy)) = (data.string("setting"), data.string("policy")) else {
            return;
        };
        if setting == "autoplay" {
            if let Some(policy) = Named::from_name(policy) {
                self.did_change(settings.change(|values| values.autoplay_policy = policy));
            }
        } else if let (Some(name), "ask" | "block") = (permission_name(setting), policy) {
            self.did_change(settings.change(|values| values.blocked_permissions[name as usize] = policy == "block"));
        }
    }

    fn set_site_setting_filter(&mut self, data: &Value, adds: bool, settings: &mut Settings) {
        let origin = data
            .string("filter")
            .and_then(|filter| SiteOrigin::from_serialized(&parse_url(filter)?.origin().serialize()));
        let (Some(origin), Some(setting)) = (origin, data.string("setting")) else {
            return;
        };
        let policy = data.string("policy");
        if setting == "autoplay" {
            let policy = policy.filter(|_| adds).and_then(Named::from_name);
            if policy.is_some() == adds {
                self.did_change(settings.change(|values| values.set_autoplay_policy_of_site(origin.as_str(), policy)));
            }
        } else if let Some(name) = permission_name(setting) {
            let decision = match policy {
                _ if !adds => None,
                Some("allow") => Some(PermissionDecision::Allow),
                Some("block") => Some(PermissionDecision::Block),
                _ => return,
            };
            self.set_site_decision(name, origin.as_str(), decision);
        }
    }

    /// Returns what to tell the user.
    fn add_content_blocker_subscription(&mut self, url: &str, settings: &mut Settings) -> &'static str {
        let Some(url) = parse_http_url(url) else {
            return "Enter an HTTP or HTTPS URL.";
        };
        let url = Some(url.as_str().to_owned());
        let mut lists = settings.values().content_blocker_lists.iter();
        if lists.any(|list| !list.built_in && list.url == url) {
            return "Subscription already added.";
        }
        self.did_change(
            settings.change(|values| values.add_content_blocker_list(url.clone().unwrap_or_default(), url)),
        );
        if let Some(list) = settings.values().content_blocker_lists.last() {
            self.download_list_if_needed(&list.identifier);
        }
        "Subscription added."
    }

    fn report_content_blocker_result(&mut self, operation: &str, message: &str) {
        self.send(
            "contentBlockerResult",
            json!({ "operation": operation, "message": message }),
        );
    }

    pub fn did_import_content_blocker_list(&mut self, name: &str, error: &str) {
        let message = if error.is_empty() {
            format!("{name} imported.")
        } else {
            format!("Unable to import list: {error}")
        };
        self.report_content_blocker_result("import", &message);
    }

    pub fn did_make_default_browser(&mut self, failed: bool, system_message: &str) {
        let failure = match (failed, system_message) {
            (false, _) => Value::Null,
            (true, "") => {
                json!("Could not make Ladybird the default browser. Choose it in your system settings instead.")
            }
            (true, message) => json!(format!(
                "Could not make Ladybird the default browser. The system reported: {message}"
            )),
        };
        self.send("defaultBrowserResult", failure);
    }

    pub fn did_show_crash_reports_folder(&mut self, folder: CrashReportsFolder) {
        let status = match folder {
            CrashReportsFolder::Shown => "",
            CrashReportsFolder::Failed => "Could not open the crash reports folder.",
            CrashReportsFolder::Unsupported => "Crash reporting is not available on this platform yet.",
        };
        self.send("crashReportsStatus", json!(status));
    }

    pub fn did_count_waiting_crash_reports(&mut self, count: u64) {
        self.send("crashReportsWaiting", json!(count));
    }

    pub fn did_estimate_browsing_data_sizes(&mut self, cache: [u64; 2], site_data: [u64; 2]) {
        self.send(
            "estimatedBrowsingDataSizes",
            json!({
                "cacheSizeSinceRequestedTime": cache[0],
                "totalCacheSize": cache[1],
                "siteDataSizeSinceRequestedTime": site_data[0],
                "totalSiteDataSize": site_data[1],
            }),
        );
    }

    pub fn did_clear_browsing_data(&mut self) {
        self.send("clearedBrowsingData", Value::Null);
    }

    /// Tells the page what the preferred way to ask the server that it named is, if any:
    /// { asked: { server, port }, detected?: { type: "udp" | "tls" | "https", server: string, port: u16, path?: string } }
    pub fn did_detect_dns_server(&mut self, asked: Value, url: &str) {
        let mut result = json!({ "asked": asked });
        if let Some(url) = parse_url(url).filter(|url| matches!(url.scheme(), "udp" | "tls" | "https")) {
            let host = url.serialized_host().unwrap_or_default();
            let address = host.strip_prefix('[').and_then(|host| host.strip_suffix(']'));
            result["detected"] = json!({
                "type": url.scheme(),
                "server": address.unwrap_or(host),
                "port": url.port().or(default_port_for_scheme(url.scheme())).unwrap_or(0),
            });
            if url.scheme() == "https" {
                result["detected"]["path"] = url.serialize_path().into();
            }
        }
        self.send("loadDetectedDNSServer", result);
    }
}

fn permission_name(name: &str) -> Option<PermissionName> {
    PermissionName::ALL
        .into_iter()
        .find(|permission| permission.as_str() == name)
}

/// The time that the page names, or the earliest one.
fn since_milliseconds(data: &Value) -> i64 {
    data.member("since").and_then(integer).unwrap_or(i64::MIN)
}

fn should_show_config_variable(variable: &ConfigVariable, settings: &Settings, facts: &BrowserFacts) -> bool {
    variable.is_available(settings.values().environment.has_update_check)
        && match variable.id {
            // NB: The Debug menu has the toggle for this one.
            ConfigVariableId::ShowTabPerformanceMonitor => false,
            ConfigVariableId::ShowFeedbackButton => !facts.is_final_release,
            ConfigVariableId::UseClientSideWindowDecorations => facts.supports_client_side_window_decorations,
            ConfigVariableId::VerticalTabsHoverExpandDelay
            | ConfigVariableId::VerticalTabsHoverCollapseDelay
            | ConfigVariableId::VerticalTabsHoverExpandAnimationDuration => facts.supports_vertical_tabs,
            _ => true,
        }
}

fn config_variable_shown_on_page(variable: &ConfigVariable, values: &Values) -> Value {
    let mut json = json!({
        "name": variable.name,
        "title": variable.title,
        "description": variable.description,
        "type": match variable.default {
            ConfigVariableDefault::Bool(_) => "boolean",
            ConfigVariableDefault::Integer(..) | ConfigVariableDefault::Number(_) => "number",
        },
        "defaultValue": variable.default_value(),
        "value": values.config_variables[variable.id as usize],
    });
    if let Some(depends_on) = variable.depends_on {
        json["dependsOn"] = CONFIG_VARIABLES[depends_on as usize].name.into();
    }
    json
}

fn settings_shown_on_page(settings: &Settings, browser: &Browser) -> Map<String, Value> {
    let values = settings.values();
    let mut json = settings.to_json();
    json.shift_remove("lastOpenDirectory");
    json.shift_remove("devtoolsPageState");
    json.shift_remove("devtoolsWindow");
    let mut insert = |key: &str, value: Value| drop(json.insert(key.to_owned(), value));

    insert("defaultNewTabPageURL", DEFAULT_NEW_TAB_PAGE_URL.into());
    insert("saveFailed", settings.last_save_failed().into());
    match browser.facts.default_browser {
        DefaultBrowserStatus::Unknown => {}
        DefaultBrowserStatus::Unavailable => insert("defaultBrowser", "unavailable".into()),
        DefaultBrowserStatus::NotDefault => insert("defaultBrowser", "not-default".into()),
        DefaultBrowserStatus::Default => insert("defaultBrowser", "default".into()),
    }

    let config_variables = CONFIG_VARIABLES
        .iter()
        .filter(|variable| should_show_config_variable(variable, settings, &browser.facts))
        .map(|variable| config_variable_shown_on_page(variable, values));
    insert("configVariableDefinitions", config_variables.collect());

    let update_times = browser.list_update_times.iter().copied();
    let lists = values
        .content_blocker_lists
        .iter()
        .zip(update_times.chain(std::iter::repeat(ListUpdateTime::default())))
        .map(|(list, updated)| {
            json!({
                "identifier": list.identifier,
                "name": list.name,
                "description": list.description,
                "url": list.url,
                "builtIn": list.built_in,
                "languageSpecific": list.language_specific,
                "enabled": list.enabled,
                "lastUpdatedAt": updated.is_known.then_some(updated.milliseconds_since_epoch),
            })
        });
    insert("contentBlockerLists", lists.collect());
    insert(
        "contentBlockerListUpdateInProgress",
        browser.facts.content_blocker_lists_are_updating.into(),
    );

    // The sites that the user allowed or blocked, for each permission.
    let mut site_settings = Map::new();
    site_settings.extend(
        json.get("autoplay")
            .map(|autoplay| ("autoplay".to_owned(), autoplay.clone())),
    );
    for name in PermissionName::ALL {
        let sites = browser
            .permissions
            .site_decisions(name)
            .into_iter()
            .map(|(origin, decision)| {
                let policy = match decision {
                    PermissionDecision::Allow => "allow",
                    PermissionDecision::AllowOnce => "allow-once",
                    PermissionDecision::Block => "block",
                };
                json!({ "filter": origin.as_str(), "policy": policy })
            });
        let setting = json!({ "policy": values.permission_policy_name(name), "siteFilters": sites.collect::<Value>() });
        site_settings.insert(name.as_str().to_owned(), setting);
    }
    json.insert("siteSettings".to_owned(), site_settings.into());
    json
}
