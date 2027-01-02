/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The C ABI through which LibWebView's Settings and SettingsUI reach the settings and the pages that show them.

use std::ffi::c_void;

use serde_json::{Map, Value};

use super::config_variables::{CONFIG_VARIABLE_COUNT, CONFIG_VARIABLES, ConfigVariableId};
use super::page::{Browser, BrowserFacts, ListUpdateTime, SettingsPage, SettingsPageAction, SettingsPageEvent};
use super::{
    Appearance, AutoplayPolicy, BrowsingBehavior, DnsServer, DnsTransport, Environment, ResolvingProxy, Settings,
    SettingsChangeId, SettingsChanges, TabSettings, WindowSettings,
};
use crate::ffi_bytes::{FfiBytes, OnBytes};
use crate::permissions::{PERMISSION_COUNT, PermissionStore};
use crate::rust_panic::abort_on_panic;

#[repr(C)]
pub struct SettingsSource {
    /// The file that the settings are kept in. If it is empty, the settings are a copy of those in the JSON.
    pub path: FfiBytes,
    pub json: FfiBytes,
    pub platform_languages: *const FfiBytes,
    pub platform_language_count: usize,
    pub has_update_check: bool,
    /// The host and port of a proxy that resolves hostnames, or empty.
    pub proxy: FfiBytes,
    pub proxy_resolves_all_hostnames: bool,
}

/// A choice that the user made for a host.
#[repr(C)]
pub struct HostZoom {
    pub host: FfiBytes,
    pub zoom_level: f64,
    pub is_private: bool,
}

#[repr(C)]
pub struct HostForceDark {
    pub host: FfiBytes,
    pub enabled: bool,
    pub is_private: bool,
}

#[repr(C)]
pub struct SiteAutoplayPolicy {
    pub site: FfiBytes,
    pub policy: AutoplayPolicy,
}

#[repr(C)]
pub struct FfiSearchEngine {
    pub name: FfiBytes,
    pub query_url: FfiBytes,
    /// Empty if the engine has no suggestions.
    pub suggestions_url: FfiBytes,
    pub is_in_use: bool,
}

#[repr(C)]
pub struct FfiContentBlockerList {
    pub identifier: FfiBytes,
    pub name: FfiBytes,
    /// Empty for a list that was imported from a file.
    pub url: FfiBytes,
    pub enabled: bool,
}

#[repr(C)]
pub struct FfiDnsServer {
    /// If not, the resolver of the system is asked, and the rest is of no meaning.
    pub is_set: bool,
    pub transport: DnsTransport,
    pub address: FfiBytes,
    pub port: u16,
    pub path: FfiBytes,
    pub validates_dnssec_locally: bool,
}

impl FfiDnsServer {
    fn lend(server: Option<&DnsServer>) -> Self {
        let lend = |text: fn(&DnsServer) -> &String| server.map_or(lend_text(""), |server| lend_text(text(server)));
        Self {
            is_set: server.is_some(),
            transport: server.map_or(DnsTransport::Udp, |server| server.transport),
            address: lend(|server| &server.address),
            port: server.map_or(0, |server| server.port),
            path: lend(|server| &server.path),
            validates_dnssec_locally: server.is_some_and(|server| server.validates_dnssec_locally),
        }
    }
}

/// Everything that the browser reads of the settings, which lives for the callback that gets it.
#[repr(C)]
pub struct SettingsValues {
    pub first_run_complete: bool,
    pub restore_previous_session: bool,
    pub translation_prefers_higher_quality: bool,
    pub enable_force_dark: bool,
    pub search_suggestions: bool,
    pub global_privacy_control: bool,
    pub never_send_crash_reports: bool,
    pub background_networking_enabled: bool,
    pub filter_list_updates_enabled: bool,
    pub update_checks_enabled: bool,
    pub content_blocker_enabled: bool,
    pub autoplay_policy: AutoplayPolicy,
    pub browsing_behavior: BrowsingBehavior,
    /// By `PermissionName`.
    pub blocked_permissions: [bool; PERMISSION_COUNT],
    pub appearance: Appearance,
    pub tabs: TabSettings,
    pub window: WindowSettings,
    pub devtools_window: WindowSettings,
    pub default_zoom_level_factor: f64,
    /// By `ConfigVariableId`. A bool is zero or one.
    pub config_variables: [u64; CONFIG_VARIABLE_COUNT],
    pub last_open_directory: FfiBytes,
    pub private_last_open_directory: FfiBytes,
    pub devtools_page_state: FfiBytes,
    pub private_devtools_page_state: FfiBytes,
    pub new_tab_page_url: FfiBytes,
    pub custom_content_blocker_filters: FfiBytes,
    pub dns_server: FfiDnsServer,

    pub languages: *const FfiBytes,
    pub language_count: usize,
    pub zoom_per_host: *const HostZoom,
    pub zoom_per_host_count: usize,
    pub force_dark_per_host: *const HostForceDark,
    pub force_dark_per_host_count: usize,
    pub autoplay_policy_per_site: *const SiteAutoplayPolicy,
    pub autoplay_policy_per_site_count: usize,
    /// The built-in ones come first.
    pub search_engines: *const FfiSearchEngine,
    pub search_engine_count: usize,
    pub content_blocker_lists: *const FfiContentBlockerList,
    pub content_blocker_list_count: usize,
    pub content_blocker_disabled_sites: *const FfiBytes,
    pub content_blocker_disabled_site_count: usize,
    pub dns_exceptions: *const FfiBytes,
    pub dns_exception_count: usize,
}

#[repr(u8)]
#[derive(Clone, Copy)]
pub enum ForceDarkChoice {
    /// As for every host.
    Default,
    Disabled,
    Enabled,
}

/// A change that the browser makes to the settings itself, with text that lives for the call. The settings page makes
/// its own.
#[repr(C, u8)]
pub enum SettingsChange {
    CompleteFirstRun,
    ForgetPrivateChoices,
    Appearance(Appearance),
    Tabs(TabSettings),
    Window(WindowSettings),
    DevToolsWindow(WindowSettings),
    TranslationPrefersHigherQuality(bool),
    BackgroundNetworkingEnabled(bool),
    ContentBlockerEnabled(bool),
    /// Refused if the site is none.
    ContentBlockerEnabledForSite {
        site: FfiBytes,
        enabled: bool,
    },
    /// Adds the list as the last one, with an identifier of its own.
    AddLocalContentBlockerList {
        name: FfiBytes,
    },
    /// Refused if there is no such list, or if it is built in.
    RemoveContentBlockerList {
        identifier: FfiBytes,
    },
    LastOpenDirectory {
        directory: FfiBytes,
        is_private: bool,
    },
    DevToolsPageState {
        state: FfiBytes,
        is_private: bool,
    },
    ZoomForHost {
        host: FfiBytes,
        zoom_level: f64,
        is_private: bool,
    },
    ForceDarkForHost {
        host: FfiBytes,
        choice: ForceDarkChoice,
        is_private: bool,
    },
    AddAutoplaySite {
        site: FfiBytes,
        policy: AutoplayPolicy,
    },
    RemoveAutoplaySite {
        site: FfiBytes,
    },
    ConfigVariable {
        id: ConfigVariableId,
        value: u64,
    },
    DnsServerOfCommandLine(FfiDnsServer),
    /// What `webview_settings_take_changes_for_hub()` returned in the UI process.
    ChangesFromUi {
        json: FfiBytes,
    },
    /// The settings of the Hub, with the ID of the last change that they have in them.
    SettingsOfHub {
        json: FfiBytes,
        last_applied_change_id: u64,
    },
}

fn lend_text(text: &str) -> FfiBytes {
    FfiBytes::from_slice(text.as_bytes())
}

fn lend_texts<'a>(texts: impl IntoIterator<Item = &'a String>) -> Vec<FfiBytes> {
    texts.into_iter().map(|text| lend_text(text)).collect()
}

fn environment(source: &SettingsSource, proxy: String) -> Environment {
    Environment {
        has_update_check: source.has_update_check,
        proxy: (!proxy.is_empty()).then_some(ResolvingProxy {
            server: proxy,
            resolves_all_hostnames: source.proxy_resolves_all_hostnames,
        }),
        ..Environment::default()
    }
}

/// None if the bytes are not the JSON of an object.
///
/// # Safety
/// The bytes must live for the call.
unsafe fn parse_object(json: FfiBytes) -> Option<Map<String, Value>> {
    // SAFETY: The caller says so.
    serde_json::from_slice(unsafe { json.as_slice() }).ok()
}

/// # Safety
/// `source` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_settings_create(source: &SettingsSource) -> *mut Settings {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let settings = unsafe {
            let environment = environment(source, source.proxy.to_string_lossy());
            if source.path.length == 0 {
                Settings::copy(&parse_object(source.json).unwrap_or_default(), environment)
            } else {
                let languages = ak::slice_from_raw_parts(source.platform_languages, source.platform_language_count);
                let languages: Vec<_> = languages.iter().map(|language| language.to_string_lossy()).collect();
                Settings::load(source.path.to_path(), &languages, environment)
            }
        };
        Box::into_raw(Box::new(settings))
    })
}

/// # Safety
/// `settings` must come from `webview_settings_create()`, and not be used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_settings_destroy(settings: *mut Settings) {
    // SAFETY: The caller gives back what Box::into_raw() returned.
    abort_on_panic(|| drop(unsafe { Box::from_raw(settings) }));
}

/// # Safety
/// `on_values` must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_settings_read(
    settings: &Settings,
    context: *mut c_void,
    on_values: unsafe extern "C" fn(context: *mut c_void, values: &SettingsValues),
) {
    abort_on_panic(|| {
        let values = settings.values();
        let languages = lend_texts(&values.languages);
        let disabled_sites = lend_texts(&values.content_blocker_disabled_sites);
        let dns_exceptions = lend_texts(&values.dns_exceptions);

        let choices = [(&values.zoom_per_host, false), (&settings.private_zoom_per_host, true)];
        let zoom_per_host: Vec<_> = choices
            .into_iter()
            .flat_map(|(choices, is_private)| {
                choices.iter().map(move |(host, zoom_level)| HostZoom {
                    host: lend_text(host),
                    zoom_level: *zoom_level,
                    is_private,
                })
            })
            .collect();
        let choices = [
            (&values.force_dark_per_host, false),
            (&settings.private_force_dark_per_host, true),
        ];
        let force_dark_per_host: Vec<_> = choices
            .into_iter()
            .flat_map(|(choices, is_private)| {
                choices.iter().map(move |(host, enabled)| HostForceDark {
                    host: lend_text(host),
                    enabled: *enabled,
                    is_private,
                })
            })
            .collect();
        let autoplay_policy_per_site: Vec<_> = values
            .autoplay_policy_per_site
            .iter()
            .map(|(site, policy)| SiteAutoplayPolicy {
                site: lend_text(site),
                policy: *policy,
            })
            .collect();
        let search_engines: Vec<_> = values
            .search_engines
            .iter()
            .map(|engine| FfiSearchEngine {
                name: lend_text(&engine.name),
                query_url: lend_text(&engine.query_url),
                suggestions_url: lend_text(engine.suggestions_url.as_deref().unwrap_or_default()),
                is_in_use: values.search_engine.as_ref() == Some(&engine.name),
            })
            .collect();
        let content_blocker_lists: Vec<_> = values
            .content_blocker_lists
            .iter()
            .map(|list| FfiContentBlockerList {
                identifier: lend_text(&list.identifier),
                name: lend_text(&list.name),
                url: lend_text(list.url.as_deref().unwrap_or_default()),
                enabled: list.enabled,
            })
            .collect();

        let lent = SettingsValues {
            first_run_complete: values.first_run_complete,
            restore_previous_session: values.restore_previous_session,
            translation_prefers_higher_quality: values.translation_prefers_higher_quality,
            enable_force_dark: values.enable_force_dark,
            search_suggestions: values.search_suggestions,
            global_privacy_control: values.global_privacy_control,
            never_send_crash_reports: values.never_send_crash_reports,
            background_networking_enabled: values.background_networking_enabled,
            filter_list_updates_enabled: values.filter_list_updates_enabled,
            update_checks_enabled: values.update_checks_enabled,
            content_blocker_enabled: values.content_blocker_enabled,
            autoplay_policy: values.autoplay_policy,
            browsing_behavior: values.browsing_behavior,
            blocked_permissions: values.blocked_permissions,
            appearance: values.appearance,
            tabs: values.tabs,
            window: values.window,
            devtools_window: values.devtools_window,
            default_zoom_level_factor: values.default_zoom_level_factor,
            config_variables: std::array::from_fn(|id| CONFIG_VARIABLES[id].read(&values.config_variables[id])),
            last_open_directory: lend_text(&values.last_open_directory),
            private_last_open_directory: lend_text(&settings.private_last_open_directory),
            devtools_page_state: lend_text(&values.devtools_page_state),
            private_devtools_page_state: lend_text(&settings.private_devtools_page_state),
            new_tab_page_url: lend_text(&values.new_tab_page_url),
            custom_content_blocker_filters: lend_text(&values.custom_content_blocker_filters),
            dns_server: FfiDnsServer::lend(values.dns_server.as_ref()),
            languages: languages.as_ptr(),
            language_count: languages.len(),
            zoom_per_host: zoom_per_host.as_ptr(),
            zoom_per_host_count: zoom_per_host.len(),
            force_dark_per_host: force_dark_per_host.as_ptr(),
            force_dark_per_host_count: force_dark_per_host.len(),
            autoplay_policy_per_site: autoplay_policy_per_site.as_ptr(),
            autoplay_policy_per_site_count: autoplay_policy_per_site.len(),
            search_engines: search_engines.as_ptr(),
            search_engine_count: search_engines.len(),
            content_blocker_lists: content_blocker_lists.as_ptr(),
            content_blocker_list_count: content_blocker_lists.len(),
            content_blocker_disabled_sites: disabled_sites.as_ptr(),
            content_blocker_disabled_site_count: disabled_sites.len(),
            dns_exceptions: dns_exceptions.as_ptr(),
            dns_exception_count: dns_exceptions.len(),
        };
        // SAFETY: The caller gives a callback that takes the context.
        unsafe { on_values(context, &lent) };
    });
}

/// # Safety
/// `change` must lend its text for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_settings_change(settings: &mut Settings, change: &SettingsChange) -> SettingsChanges {
    // SAFETY: The caller lends the text.
    let text = |bytes: FfiBytes| unsafe { bytes.to_string_lossy() };
    // SAFETY: As above.
    let object = |json| unsafe { parse_object(json) };
    abort_on_panic(|| match *change {
        SettingsChange::CompleteFirstRun => settings.complete_first_run(),
        SettingsChange::ForgetPrivateChoices => {
            settings.forget_private_choices();
            SettingsChanges::default()
        }
        SettingsChange::Appearance(appearance) => settings.change(|values| values.appearance = appearance),
        SettingsChange::Tabs(tabs) => settings.change(|values| values.set_tabs(tabs)),
        SettingsChange::Window(window) => settings.change(|values| values.window = window),
        SettingsChange::DevToolsWindow(window) => settings.change(|values| values.devtools_window = window),
        SettingsChange::TranslationPrefersHigherQuality(prefers) => {
            settings.change(|values| values.translation_prefers_higher_quality = prefers)
        }
        SettingsChange::BackgroundNetworkingEnabled(enabled) => {
            settings.change(|values| values.background_networking_enabled = enabled)
        }
        SettingsChange::ContentBlockerEnabled(enabled) => {
            settings.change(|values| values.content_blocker_enabled = enabled)
        }
        SettingsChange::ContentBlockerEnabledForSite { site, enabled } => {
            settings.set_content_blocker_enabled_for_site(&text(site), enabled)
        }
        SettingsChange::AddLocalContentBlockerList { name } => {
            settings.change(|values| values.add_content_blocker_list(text(name), None))
        }
        SettingsChange::RemoveContentBlockerList { identifier } => {
            settings.remove_content_blocker_list(&text(identifier))
        }
        SettingsChange::LastOpenDirectory { directory, is_private } => {
            settings.set_last_open_directory(text(directory), is_private)
        }
        SettingsChange::DevToolsPageState { state, is_private } => {
            settings.set_devtools_page_state(text(state), is_private)
        }
        SettingsChange::ZoomForHost {
            host,
            zoom_level,
            is_private,
        } => settings.set_zoom_for_host(&text(host), zoom_level, is_private),
        SettingsChange::ForceDarkForHost {
            host,
            choice,
            is_private,
        } => {
            let choice = match choice {
                ForceDarkChoice::Default => None,
                ForceDarkChoice::Disabled => Some(false),
                ForceDarkChoice::Enabled => Some(true),
            };
            settings.set_force_dark_for_host(&text(host), choice, is_private)
        }
        SettingsChange::AddAutoplaySite { site, policy } => {
            settings.change(|values| values.set_autoplay_policy_of_site(&text(site), Some(policy)))
        }
        SettingsChange::RemoveAutoplaySite { site } => {
            settings.change(|values| values.set_autoplay_policy_of_site(&text(site), None))
        }
        SettingsChange::ConfigVariable { id, value } => {
            let value = CONFIG_VARIABLES[id as usize].value_to_keep(value);
            settings.change(|values| values.set_config_variable(id, &value))
        }
        SettingsChange::DnsServerOfCommandLine(ref server) => settings.set_dns_server_of_command_line(DnsServer {
            transport: server.transport,
            address: text(server.address),
            port: server.port,
            path: text(server.path),
            validates_dnssec_locally: server.validates_dnssec_locally,
        }),
        SettingsChange::ChangesFromUi { json } => object(json)
            .map(|changes| settings.apply_changes_from_ui(&changes))
            .unwrap_or_default(),
        SettingsChange::SettingsOfHub {
            json,
            last_applied_change_id,
        } => object(json)
            .map(|json| settings.follow_hub(json, SettingsChangeId(last_applied_change_id)))
            .unwrap_or_default(),
    })
}

/// Hands `on_json` the settings as they are in the file.
///
/// # Safety
/// `on_json` must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_settings_serialize(settings: &Settings, context: *mut c_void, on_json: OnBytes) {
    let json = abort_on_panic(|| Value::from(settings.to_json()).to_string());
    // SAFETY: The caller gives a callback that takes the context.
    unsafe { on_json(context, lend_text(&json)) };
}

/// Hands `on_json` what changed in the settings of the UI process since the last call, and returns the ID that the Hub
/// is to confirm it by. Returns zero if nothing did.
///
/// # Safety
/// `on_json` must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_settings_take_changes_for_hub(
    settings: &mut Settings,
    context: *mut c_void,
    on_json: OnBytes,
) -> u64 {
    abort_on_panic(|| settings.take_changes_for_hub()).map_or(0, |(id, json)| {
        // SAFETY: The caller gives a callback that takes the context.
        unsafe { on_json(context, lend_text(&json)) };
        id.0
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn webview_settings_page_create(is_welcome_page: bool) -> *mut SettingsPage {
    abort_on_panic(|| Box::into_raw(Box::new(SettingsPage::new(is_welcome_page))))
}

/// # Safety
/// `page` must come from `webview_settings_page_create()`, and not be used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_settings_page_destroy(page: *mut SettingsPage) {
    // SAFETY: The caller gives back what Box::into_raw() returned.
    abort_on_panic(|| drop(unsafe { Box::from_raw(page) }));
}

/// Takes in what happened. `webview_settings_page_next_action()` returns what to do about it.
///
/// # Safety
/// `event` must lend its text for the call, and `list_update_times` must point to `list_update_time_count` times.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_settings_page_receive(
    page: &mut SettingsPage,
    event: &SettingsPageEvent,
    settings: &mut Settings,
    permissions: &PermissionStore,
    facts: BrowserFacts,
    list_update_times: *const ListUpdateTime,
    list_update_time_count: usize,
) {
    // SAFETY: The caller lends the text.
    let text = |bytes: FfiBytes| unsafe { bytes.to_string_lossy() };
    // SAFETY: As above.
    let json = |bytes: FfiBytes| serde_json::from_slice(unsafe { bytes.as_slice() }).unwrap_or(Value::Null);
    abort_on_panic(|| {
        let browser = Browser {
            facts,
            // SAFETY: The caller lends the times.
            list_update_times: unsafe { ak::slice_from_raw_parts(list_update_times, list_update_time_count) },
            permissions,
        };
        match *event {
            SettingsPageEvent::Message { name, data } => {
                page.receive_message(&text(name), &json(data), settings, &browser);
            }
            SettingsPageEvent::Changed => page.send_changes(settings, &browser),
            SettingsPageEvent::CrashReportsWaiting(count) => page.did_count_waiting_crash_reports(count),
            SettingsPageEvent::CrashReportsFolder(folder) => page.did_show_crash_reports_folder(folder),
            SettingsPageEvent::MadeDefaultBrowser { failed, system_message } => {
                page.did_make_default_browser(failed, &text(system_message));
            }
            SettingsPageEvent::ImportedContentBlockerList { name, error } => {
                page.did_import_content_blocker_list(&text(name), &text(error));
            }
            SettingsPageEvent::EstimatedBrowsingDataSizes {
                cache_since_requested_time,
                total_cache,
                site_data_since_requested_time,
                total_site_data,
            } => page.did_estimate_browsing_data_sizes(
                [cache_since_requested_time, total_cache],
                [site_data_since_requested_time, total_site_data],
            ),
            SettingsPageEvent::ClearedBrowsingData => page.did_clear_browsing_data(),
            SettingsPageEvent::DetectedDnsServer { asked, url } => {
                page.did_detect_dns_server(json(asked), &text(url));
            }
        }
    });
}

/// What the browser is to do next, once it did what this returned before.
#[unsafe(no_mangle)]
pub extern "C" fn webview_settings_page_next_action(page: &mut SettingsPage) -> SettingsPageAction {
    abort_on_panic(|| page.next_action())
}
