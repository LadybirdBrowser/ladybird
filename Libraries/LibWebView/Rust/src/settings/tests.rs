/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::rc::Rc;

use serde_json::{Map, Value, json};

use super::config_variables::{CONFIG_VARIABLES, ConfigVariableId};
use super::json::{apply_changes, changes_between};
use super::page::*;
use super::*;
use crate::ffi_bytes::FfiBytes;
use crate::permissions::{PermissionDecision, PermissionStore, SiteOrigin};
use crate::web_extensions::resource_path::tests::TemporaryDirectory;

fn object(json: Value) -> Map<String, Value> {
    json.as_object().unwrap().clone()
}

fn environment() -> Environment {
    Environment {
        has_update_check: true,
        ..Environment::default()
    }
}

fn load_from(directory: &TemporaryDirectory) -> Settings {
    Settings::load(directory.path.join("Settings.json"), &[], environment())
}

fn load_json(json: &str) -> Settings {
    let directory = TemporaryDirectory::new("settings-json");
    directory.write("Settings.json", json);
    load_from(&directory)
}

fn copy_of(settings: &Settings) -> Settings {
    Settings::copy(&settings.to_json(), environment())
}

fn config_variable(settings: &Settings, id: ConfigVariableId) -> u64 {
    CONFIG_VARIABLES[id as usize].read(&settings.values.config_variables[id as usize])
}

/// Written by the browser before the settings were in Rust, with another value than the default for everything.
const FILE_WITH_EVERY_KEY: &str = r#"{"firstRunComplete":true,"lastOpenDirectory":"/home/user/Dokumente \u00fc","newTabPageURL":"https://example.com/start","restorePreviousSession":true,"window":{"position":{"x":-20,"y":40},"size":{"width":1600,"height":1000},"maximized":true},"languages":["fr","de-AT"],"translationPrefersHigherQuality":true,"appearance":{"showAllTabsButton":false,"showSidebarButton":false,"showHomeButton":true,"showMenuBar":true,"alwaysShowScrollbars":false,"showBookmarksBar":"onHover","interfaceTheme":"dark","websiteColorScheme":"light","colorTheme":"lagoon"},"content":{"defaultZoomLevelFactor":1.1,"zoomPerHost":{"b.example":2,"a.example":0.67},"enableForceDark":true,"forceDarkPerHost":{"light.example":false,"dark.example":true}},"tabs":{"horizontalTabSize":"large","verticalTabsEnabled":true,"verticalTabsExpanded":false,"verticalTabsExpandOnHover":true,"verticalTabsPosition":"right","verticalTabsExpandedWidth":236,"extensionSidePanelWidth":417,"everythingInSidebar":true,"discardHiddenTabsAfterMinutes":0,"tabProcesses":"perSite","keepSpareWebContentProcess":true},"browsingBehavior":{"enableAutoscroll":false,"enablePrimaryPaste":false},"searchEngine":{"custom":[{"name":"Mine","url":"https://example.com/?q=%s","suggestionsUrl":"https://example.com/suggest?q=%s"},{"name":"Plain","url":"http://example.org/%s"}],"engine":"Mine","suggestions":true},"autoplay":{"policy":"block-audio-and-video","siteFilters":[{"filter":"https://z.example","policy":"allow-audio-and-video"},{"filter":"https://a.example","policy":"block-audio"}]},"camera":{"policy":"block"},"geolocation":{"policy":"block"},"microphone":{"policy":"block"},"notifications":{"policy":"block"},"globalPrivacyControl":true,"crashReportSending":"never","backgroundNetworking":{"enabled":false,"features":{"contentBlockerSubscriptionUpdates":true,"updateChecks":false}},"contentBlockers":{"enabled":true,"disabledSites":["shop.example","[::1]"],"builtInLists":{"easyList":true,"easyPrivacy":true,"ruAdList":true},"customSubscriptions":[{"identifier":"list-00000000000000ff","enabled":false,"url":"https://example.com/filters.txt"}],"localLists":[{"identifier":"list-0000000000000100","enabled":true,"name":"my \"own\" filters.txt"}],"customFilters":"example.com##.ad\n||tracker.example^"},"dnsSettings":{"mode":"custom","server":"dns.example","port":8443,"type":"https","path":"/profile/dns-query","dnssec":true,"forciblyEnabled":false,"auto":true,"exceptions":["corp.example","home.arpa"]},"configVariables":{"debug.process.show_web_content_process_id":true,"debug.ui.show_advanced_debug_menu":true,"debug.ui.show_tab_performance_monitor":true,"ui.toolbar.show_feedback_button":false,"ui.window.use_client_side_decorations":false,"ui.tabs.vertical_tabs_hover_expand_delay_ms":0,"ui.tabs.vertical_tabs_hover_expand_animation_duration_ms":250,"network.http_cache.maximum_size_mb":1024,"downloads.maximum_connections_per_download":8,"downloads.split_without_validators":true,"downloads.restart_stalled_connections":false,"debug.compositor.disable_high_dynamic_range_surfaces":true,"extensions.allow_unsigned":true,"security.certificates.offer_to_trust_self_signed":true,"security.certificates.offer_to_trust_invalid":true,"updates.check_interval_minutes":60}}"#;

#[test]
fn a_file_with_every_key_loads_and_is_written_with_every_value_intact() {
    let directory = TemporaryDirectory::new("settings-every-key");
    directory.write("Settings.json", FILE_WITH_EVERY_KEY);
    let mut settings = load_from(&directory);
    assert!(
        settings
            .change(|values| values.restore_previous_session = false)
            .persisted
    );
    assert!(
        settings
            .change(|values| values.restore_previous_session = true)
            .persisted
    );

    let written = std::fs::read(directory.path.join("Settings.json")).unwrap();
    let mut written: Map<String, Value> = serde_json::from_slice(&written).unwrap();
    let mut original: Map<String, Value> = serde_json::from_str(FILE_WITH_EVERY_KEY).unwrap();

    // The sites are a set, the lists that the file leaves out are off, and a zoom level is always a float.
    original["content"]["zoomPerHost"]["b.example"] = json!(2.0);
    original["contentBlockers"]["disabledSites"] = json!(["[::1]", "shop.example"]);
    let lists = written["contentBlockers"]["builtInLists"].as_object_mut().unwrap();
    assert_eq!(lists.len(), 27);
    lists.retain(|_, enabled| *enabled == json!(true));
    if cfg!(target_os = "macos") {
        let variables = written["configVariables"].as_object_mut().unwrap();
        variables.shift_remove("ui.window.ignore_pointer_in_background_windows");
    }
    assert_eq!(written, original);
}

#[test]
fn the_values_of_a_file_are_read() {
    let settings = load_json(FILE_WITH_EVERY_KEY);
    let values = &settings.values;
    assert_eq!(values.last_open_directory, "/home/user/Dokumente ü");
    assert_eq!((values.window.x, values.window.y), (-20, 40));
    assert_eq!(values.languages, ["fr", "de-AT"]);
    assert_eq!(values.appearance.color_theme, ColorTheme::Lagoon);
    assert_eq!(values.zoom_per_host["b.example"], 2.0);
    assert_eq!(values.tabs.vertical_tabs_expanded_width.width, 236);
    assert_eq!(values.search_engine.as_deref(), Some("Mine"));
    assert_eq!(values.custom_search_engines().len(), 2);
    assert_eq!(values.dns_server.as_ref().unwrap().path, "/profile/dns-query");
    assert!(values.dns_server_is_automatic);
    assert_eq!(
        config_variable(&settings, ConfigVariableId::MaximumConnectionsPerDownload),
        8
    );
    assert_eq!(config_variable(&settings, ConfigVariableId::UpdateCheckInterval), 60);
}

#[test]
fn any_content_loads() {
    let defaults = Values::new(environment()).to_json();
    for contents in ["", "{", "[]", "null", "\u{0}", "{\"tabs\":1e999}", &"[".repeat(100_000)] {
        assert_eq!(load_json(contents).to_json(), defaults, "{contents:.20}");
    }

    // Every value in the place of every other one, down to the members of the objects.
    let keys = object(serde_json::from_str(FILE_WITH_EVERY_KEY).unwrap());
    let odd_values = [
        json!(null),
        json!(true),
        json!(-1),
        json!(1.5),
        json!(1e300),
        json!(u64::MAX),
        json!(""),
        json!("\u{0}é%s"),
        json!([null, 1, "", {}, []]),
        json!({ "": 1, "a": null }),
    ];
    for odd in &odd_values {
        for (key, value) in &keys {
            let mut json = keys.clone();
            json[key] = odd.clone();
            Settings::copy(&json, environment()).to_json();
            for member in value.as_object().into_iter().flat_map(Map::keys) {
                let mut json = keys.clone();
                json[key][member] = odd.clone();
                let settings = Settings::copy(&json, environment());
                // What is written loads as the same settings.
                assert_eq!(
                    copy_of(&settings).to_json(),
                    settings.to_json(),
                    "{key}.{member}: {odd}"
                );
            }
        }
    }
}

#[test]
fn a_file_that_does_not_exist_gives_the_defaults_and_the_languages_of_the_platform() {
    let directory = TemporaryDirectory::new("settings-languages");
    let path = directory.path.join("Settings.json");
    let languages_for = |platform: &[&str]| {
        let platform: Vec<_> = platform.iter().map(|language| (*language).to_owned()).collect();
        Settings::load(path.clone(), &platform, Environment::default())
            .values
            .languages
    };
    assert_eq!(languages_for(&[]), ["en-US", "en"]);
    assert_eq!(languages_for(&["xx"]), ["en-US", "en"]);
    assert_eq!(languages_for(&["xx", "de-AT", "fr"]), ["de-AT", "de"]);
    assert_eq!(languages_for(&["fr"]), ["fr"]);

    directory.write("Settings.json", r#"{"languages":["xx","fr",1]}"#);
    assert_eq!(languages_for(&["de-AT"]), ["fr"]);
    directory.write("Settings.json", r#"{"languages":["xx"]}"#);
    assert_eq!(languages_for(&["de-AT"]), ["en-US", "en"]);
}

#[test]
fn restoring_the_previous_session_is_off_unless_saved_as_on() {
    assert!(!load_json("{}").values.restore_previous_session);
    assert!(
        !load_json(r#"{"restorePreviousSession":"yes"}"#)
            .values
            .restore_previous_session
    );
    assert!(
        load_json(r#"{"restorePreviousSession":true}"#)
            .values
            .restore_previous_session
    );
}

#[test]
fn scrollbars_are_always_shown_by_platform_unless_a_boolean_says_otherwise() {
    let default = cfg!(not(target_os = "macos"));
    for json in [
        "{}",
        r#"{"appearance":{"alwaysShowScrollbars":"true"}}"#,
        r#"{"appearance":1}"#,
    ] {
        assert_eq!(load_json(json).values.appearance.always_show_scrollbars, default);
    }
    let directory = TemporaryDirectory::new("settings-scrollbars");
    let mut settings = load_from(&directory);
    let changes = settings.change(|values| values.appearance.always_show_scrollbars = !default);
    assert!(changes.appearance && changes.persisted);
    assert_eq!(load_from(&directory).values.appearance.always_show_scrollbars, !default);
}

#[test]
fn autoscroll_is_enabled_by_platform_unless_the_user_chose_otherwise() {
    let default = cfg!(not(target_os = "linux"));
    let is_enabled = |settings: &Settings| settings.values.browsing_behavior.enable_autoscroll;
    for json in [
        "{}",
        r#"{"browsingBehavior":{"enableAutoscroll":true,"enablePrimaryPaste":true}}"#,
        r#"{"browsingBehavior":{"enableAutoscroll":"false"}}"#,
        r#"{"browsingBehavior":{"enableAutoscroll":true,"autoscrollChosenByUser":1}}"#,
        r#"{"browsingBehavior":1}"#,
    ] {
        assert_eq!(is_enabled(&load_json(json)), default, "{json}");
    }
    for enabled in [false, true] {
        let json = format!(r#"{{"browsingBehavior":{{"enableAutoscroll":{enabled},"autoscrollChosenByUser":true}}}}"#);
        assert_eq!(is_enabled(&load_json(&json)), enabled);
    }

    // A file that disables autoscroll keeps doing so, without a mark that the user chose that.
    let directory = TemporaryDirectory::new("settings-autoscroll-disabled");
    directory.write("Settings.json", r#"{"browsingBehavior":{"enableAutoscroll":false}}"#);
    let mut settings = load_from(&directory);
    assert!(settings.change(|values| values.enable_force_dark = true).persisted);
    assert!(!is_enabled(&load_from(&directory)));
}

#[test]
fn a_choice_of_autoscroll_survives_other_changes_and_the_hub() {
    let directory = TemporaryDirectory::new("settings-autoscroll-choice");
    let mut hub = load_from(&directory);
    let mut ui = copy_of(&hub);
    let default = ui.values.browsing_behavior;

    let mut send_to_hub = |ui: &mut Settings| {
        let (id, changes) = ui.take_changes_for_hub().unwrap();
        let _ = hub.apply_changes_from_ui(&serde_json::from_str(&changes).unwrap());
        assert_eq!(ui.follow_hub(hub.to_json(), id), SettingsChanges::default());
        load_from(&directory)
    };

    let _ = ui.change(|values| {
        values.set_browsing_behavior(BrowsingBehavior {
            enable_primary_paste: false,
            ..default
        });
    });
    assert!(!send_to_hub(&mut ui).values.is_autoscroll_chosen_by_user);

    for enable_autoscroll in [!default.enable_autoscroll, default.enable_autoscroll] {
        let behavior = BrowsingBehavior {
            enable_autoscroll,
            ..default
        };
        assert!(
            ui.change(|values| values.set_browsing_behavior(behavior))
                .browsing_behavior
        );
        let _ = ui.change(|values| values.restore_previous_session = enable_autoscroll);
        let saved = send_to_hub(&mut ui);
        assert_eq!(saved.values.browsing_behavior, behavior);
        assert!(saved.values.is_autoscroll_chosen_by_user);
    }
}

#[test]
fn a_change_tells_what_it_changed_and_nothing_else() {
    let mut settings = load_json("{}");
    let changes = settings.change(|values| values.tabs.vertical_tabs_enabled = true);
    let expected = SettingsChanges {
        persisted: true,
        tabs: true,
        ..Default::default()
    };
    assert_eq!(changes, expected);
    assert_eq!(
        settings.change(|values| values.tabs.vertical_tabs_enabled = true),
        SettingsChanges::default()
    );

    let changes = settings.change(|values| {
        values.blocked_permissions[PermissionName::Camera as usize] = true;
        values.set_config_variable(ConfigVariableId::AllowUnsignedExtensions, &json!(true));
        values.first_run_complete = true;
    });
    let mut expected = SettingsChanges {
        persisted: true,
        ..Default::default()
    };
    expected.permissions[PermissionName::Camera as usize] = true;
    expected.config_variables[ConfigVariableId::AllowUnsignedExtensions as usize] = true;
    assert_eq!(changes, expected);
}

#[test]
fn the_same_change_retries_a_failed_save_only() {
    let directory = TemporaryDirectory::new("settings-failure");
    let path = directory.path.join("Settings.json");
    let mut settings = load_from(&directory);
    std::fs::create_dir(&path).unwrap();
    let changes = settings.set_last_open_directory("/downloads".to_owned(), false);
    assert!(changes.save_failed && changes.save_failure_changed && settings.last_save_failed());
    let changes = settings.complete_first_run();
    assert!(changes.refused && changes.save_failed && !changes.save_failure_changed);
    assert!(!settings.values.first_run_complete);

    std::fs::remove_dir(&path).unwrap();
    let changes = settings.set_last_open_directory("/downloads".to_owned(), false);
    assert!(changes.persisted && !changes.save_failed && changes.save_failure_changed);
    assert_eq!(load_from(&directory).values.last_open_directory, "/downloads");
    assert!(
        !settings
            .set_last_open_directory("/downloads".to_owned(), false)
            .persisted
    );

    assert!(!settings.complete_first_run().refused);
    assert!(load_from(&directory).values.first_run_complete);
    assert!(copy_of(&settings).complete_first_run().refused);
}

#[cfg(unix)]
#[test]
fn saving_goes_through_a_symlink_and_never_replaces_a_file_that_is_read_only() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let directory = TemporaryDirectory::new("settings-symlink");
    let (target, link) = (directory.path.join("target.json"), directory.path.join("Settings.json"));
    symlink("target.json", &link).unwrap();
    let mut settings = load_from(&directory);
    assert!(
        settings
            .change(|values| values.restore_previous_session = true)
            .persisted
    );
    assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
    let saved = std::fs::read(&target).unwrap();

    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o400)).unwrap();
    // The superuser can write to it all the same.
    if std::fs::OpenOptions::new().write(true).open(&target).is_err() {
        assert!(
            settings
                .change(|values| values.restore_previous_session = false)
                .save_failed
        );
        assert_eq!(std::fs::read(&target).unwrap(), saved);
    }
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(
        !settings
            .change(|values| values.background_networking_enabled = false)
            .save_failed
    );
    assert_ne!(std::fs::read(&target).unwrap(), saved);
}

#[test]
fn private_choices_stay_in_memory_until_the_private_session_ends() {
    let mut settings = load_json("{}");
    assert!(settings.set_zoom_for_host("saved.example", 1.5, false).content);
    let changes = settings.set_zoom_for_host("saved.example", 1.0, true);
    assert_eq!(changes, SettingsChanges::of_content(true));
    assert!(!settings.set_zoom_for_host("saved.example", 1.0, true).content);
    assert!(!settings.set_zoom_for_host("", 2.0, true).content);
    assert!(
        settings
            .set_force_dark_for_host("private.example", Some(true), true)
            .content
    );
    assert!(
        !settings
            .set_force_dark_for_host("private.example", Some(true), true)
            .content
    );
    assert!(!settings.set_force_dark_for_host("other.example", None, true).content);
    assert!(settings.set_force_dark_for_host("private.example", None, true).content);
    assert!(
        settings
            .set_force_dark_for_host("private.example", Some(false), true)
            .content
    );
    assert_eq!(
        settings.set_last_open_directory("/private".to_owned(), true),
        SettingsChanges::default()
    );
    assert_eq!(
        settings.values.zoom_per_host,
        BTreeMap::from([("saved.example".to_owned(), 1.5)])
    );
    assert!(settings.values.force_dark_per_host.is_empty());

    // Settings of the other process leave them alone.
    let hub = object(json!({ "lastOpenDirectory": "/other" }));
    let _ = settings.follow_hub(hub, SettingsChangeId(0));
    assert_eq!(settings.values.last_open_directory, "/other");
    assert_eq!(settings.private_last_open_directory, "/private");
    assert_eq!(settings.private_zoom_per_host.len(), 1);

    settings.forget_private_choices();
    assert!(settings.private_zoom_per_host.is_empty() && settings.private_force_dark_per_host.is_empty());
    assert!(settings.private_last_open_directory.is_empty());
}

#[test]
fn a_host_has_a_zoom_level_only_if_it_is_not_the_default_one() {
    let mut settings = load_json(r#"{"content":{"defaultZoomLevelFactor":1.5}}"#);
    assert!(!settings.set_zoom_for_host("example.com", 1.5, false).persisted);
    assert!(settings.set_zoom_for_host("example.com", 1.0, false).content);
    assert!(settings.set_zoom_for_host("example.com", 1.5, false).content);
    assert!(settings.values.zoom_per_host.is_empty());
}

#[test]
fn force_dark_choices_are_saved_booleans_for_a_host() {
    let mut settings = load_json(
        r#"{"content":{"enableForceDark":true,"forceDarkPerHost":{"on.example":true,"off.example":false,"string.example":"false","number.example":1,"null.example":null,"":false}}}"#,
    );
    let choices = |settings: &Settings| {
        settings
            .values
            .force_dark_per_host
            .clone()
            .into_iter()
            .collect::<Vec<_>>()
    };
    let (off, on) = (("off.example".to_owned(), false), ("on.example".to_owned(), true));
    assert_eq!(choices(&settings), [off, on.clone()]);
    assert!(
        !settings
            .set_force_dark_for_host("on.example", Some(true), false)
            .persisted
    );
    assert!(!settings.set_force_dark_for_host("", Some(true), false).persisted);
    assert!(
        !settings
            .set_force_dark_for_host("missing.example", None, false)
            .persisted
    );
    assert!(settings.set_force_dark_for_host("off.example", None, false).content);
    assert_eq!(choices(&settings), [on]);
}

#[test]
fn showing_everything_in_the_sidebar_opens_it() {
    let mut settings = load_json(r#"{"tabs":{"verticalTabsEnabled":true,"verticalTabsExpanded":false}}"#);
    let mut tabs = settings.values.tabs;
    tabs.everything_in_sidebar = true;
    let _ = settings.change(|values| values.set_tabs(tabs));
    assert!(settings.values.tabs.vertical_tabs_expanded);
    tabs.vertical_tabs_expanded = false;
    let _ = settings.change(|values| values.set_tabs(tabs));
    assert!(!settings.values.tabs.vertical_tabs_expanded);
}

#[test]
fn a_config_variable_only_takes_values_that_it_can_have() {
    let mut settings = load_json("{}");
    let mut set = |id: ConfigVariableId, value: Value| {
        let changes = settings.change(|values| values.set_config_variable(id, &value));
        (changes.config_variables[id as usize], config_variable(&settings, id))
    };
    use ConfigVariableId::*;
    assert_eq!(set(UpdateCheckInterval, json!(4)), (false, 240));
    assert_eq!(set(UpdateCheckInterval, json!(5.5)), (false, 240));
    assert_eq!(set(UpdateCheckInterval, json!(5.0)), (true, 5));
    assert_eq!(set(UpdateCheckInterval, json!(5)), (false, 5));
    assert_eq!(set(VerticalTabsHoverExpandDelay, json!(-1)), (false, 100));
    assert_eq!(set(VerticalTabsHoverExpandDelay, json!(0)), (true, 0));
    assert_eq!(set(MaximumDiskCacheSize, json!(0)), (false, 5120));
    assert_eq!(set(MaximumDiskCacheSize, json!(u64::MAX)), (false, 5120));
    assert_eq!(set(MaximumDiskCacheSize, json!("1")), (false, 5120));
    assert_eq!(set(MaximumConnectionsPerDownload, json!(2.5)), (true, 4));
    assert_eq!(set(MaximumConnectionsPerDownload, json!(1)), (true, 1));
    assert_eq!(set(AllowUnsignedExtensions, json!(1)), (false, 0));
    assert_eq!(set(AllowUnsignedExtensions, json!(true)), (true, 1));
}

#[test]
fn config_variables_are_in_the_order_of_their_ids() {
    for (index, variable) in CONFIG_VARIABLES.iter().enumerate() {
        assert_eq!(variable.id as usize, index);
    }
}

#[test]
fn built_in_content_blocker_lists_are_off_and_have_what_the_page_shows() {
    let settings = load_json("{}");
    let lists = &settings.values.content_blocker_lists;
    assert_eq!(lists.len(), 27);
    for list in lists {
        assert!(!list.enabled && list.built_in);
        assert!(!list.identifier.is_empty() && !list.name.is_empty() && !list.description.is_empty());
        assert!(list.url.as_ref().unwrap().starts_with("https://"));
        assert_eq!(
            lists.iter().filter(|other| other.identifier == list.identifier).count(),
            1
        );
    }
}

#[test]
fn content_blocker_lists_are_persistent_and_only_added_ones_can_be_removed() {
    let directory = TemporaryDirectory::new("settings-lists");
    let mut settings = load_from(&directory);
    let _ = settings.change(|values| {
        values.content_blocker_lists[1].enabled = true;
        let url = "https://example.com/filters.txt".to_owned();
        values.add_content_blocker_list(url.clone(), Some(url));
        values.add_content_blocker_list("my-filters.txt".to_owned(), None);
    });

    let mut reloaded = load_from(&directory);
    assert_eq!(
        reloaded.values.content_blocker_lists,
        settings.values.content_blocker_lists
    );
    for identifier in ["easyList", "unknown"] {
        let changes = reloaded.remove_content_blocker_list(identifier);
        assert!(changes.refused && !changes.persisted);
    }
    let added = settings.values.content_blocker_lists[27..].iter();
    for list in added {
        assert!(reloaded.remove_content_blocker_list(&list.identifier).content_blockers);
    }
    assert_eq!(reloaded.values.content_blocker_lists.len(), 27);
}

#[test]
fn saved_content_blocker_lists_cannot_take_the_identifier_of_another() {
    let settings = load_json(
        r#"{"contentBlockers":{
            "customSubscriptions":[
                {"identifier":"easyList","url":"https://example.com/reserved.txt","enabled":true},
                {"identifier":"../custom","url":"https://example.com/custom.txt","enabled":true},
                {"identifier":"file-list","url":"file:///list.txt","enabled":true},
                {"identifier":"custom-list","url":"https://example.com/custom.txt","enabled":true}
            ],
            "localLists":[
                {"identifier":"easyPrivacy","name":"reserved.txt","enabled":true},
                {"identifier":"custom-list","name":"twice.txt","enabled":true},
                {"identifier":"local-list","name":"local.txt","enabled":true}
            ]
        }}"#,
    );
    let lists = &settings.values.content_blocker_lists[27..];
    let identifiers: Vec<_> = lists.iter().map(|list| list.identifier.as_str()).collect();
    assert_eq!(identifiers, ["custom-list", "local-list"]);
}

#[test]
fn content_blocking_is_turned_off_for_the_host_of_a_site() {
    for (site, host) in [
        ("Example.COM.", Some("example.com")),
        ("[::1]", Some("[::1]")),
        ("127.1", Some("127.0.0.1")),
        ("", None),
        (".", None),
        ("example.com:80", None),
        ("user@example.com", None),
        ("example.com/path", None),
        ("a b", None),
        ("[::1", None),
        ("[::1]:80", None),
    ] {
        assert_eq!(canonical_content_blocking_host(site).as_deref(), host, "{site}");
    }
    let mut settings = load_json("{}");
    assert!(settings.set_content_blocker_enabled_for_site("a b", false).refused);
    assert!(
        settings
            .set_content_blocker_enabled_for_site("Example.com", false)
            .content_blockers
    );
    assert!(
        !settings
            .set_content_blocker_enabled_for_site("example.com.", false)
            .persisted
    );
    assert!(
        settings
            .set_content_blocker_enabled_for_site("example.com", true)
            .content_blockers
    );
}

#[test]
fn a_dns_server_asked_over_https_needs_a_path() {
    let server = |transport: &str, path: Value| {
        DnsServer::from_json(&json!({
            "mode": "custom", "type": transport, "server": "dns.example", "port": 443, "path": path,
        }))
    };
    assert_eq!(server("https", json!("/dns-query")).unwrap().path, "/dns-query");
    assert_eq!(server("https", json!(null)), None);
    assert_eq!(server("https", json!("dns-query")), None);
    // The path of a server that is asked another way is of no consequence.
    assert_eq!(server("udp", json!("/dns-query")).unwrap().path, "");
    assert_eq!(server("tls", json!(null)).unwrap().transport, DnsTransport::Tls);
    assert_eq!(server("other", json!(null)), None);
}

#[test]
fn a_dns_server_of_the_command_line_is_not_written_and_survives_new_settings() {
    let mut settings = load_json("{}");
    let server = DnsServer {
        transport: DnsTransport::Tls,
        address: "dns.example".to_owned(),
        port: 853,
        path: String::new(),
        validates_dnssec_locally: false,
    };
    let changes = settings.set_dns_server_of_command_line(server.clone());
    assert!(changes.dns && !changes.persisted);
    let _ = settings.apply_changes_from_ui(&object(json!({ "restorePreviousSession": true })));
    assert_eq!(settings.values.dns_server, Some(server));
    assert_eq!(settings.to_json()["dnsSettings"]["forciblyEnabled"], json!(true));
    let _ = settings.change(|values| values.set_dns_server(None, true));
    assert_eq!(
        settings.to_json()["dnsSettings"],
        json!({ "mode": "system", "exceptions": [] })
    );
}

#[test]
fn dns_exceptions_are_normalized() {
    let entered = json!([
        " Corp.Example ",
        "*.intranet.example",
        ".home.arpa.",
        "corp.example",
        "not a domain",
        "a..b",
        "",
        42,
        "_srv.example",
    ]);
    let expected = ["corp.example", "intranet.example", "home.arpa", "_srv.example"];
    assert_eq!(json::dns_exceptions_from_json(&entered), expected);
    assert!(json::dns_exceptions_from_json(&json!("corp.example")).is_empty());
}

#[test]
fn changes_go_down_into_objects() {
    let from = object(json!({ "a": 1, "b": { "x": 1, "y": 2 }, "c": [1], "d": 4 }));
    let to = object(json!({ "a": 1, "b": { "x": 1, "z": 3 }, "c": [2], "e": { "n": null, "o": 1 } }));
    let changes = changes_between(&from, &to);
    let expected = json!({ "b": { "z": 3, "y": null }, "c": [2], "e": { "n": null, "o": 1 }, "d": null });
    assert_eq!(Value::from(changes.clone()), expected);

    let mut settings = object(json!({ "a": 5, "b": { "x": 7, "y": 2 }, "d": 4 }));
    apply_changes(&mut settings, &changes);
    let expected = json!({ "a": 5, "b": { "x": 7, "z": 3 }, "c": [2], "e": { "o": 1 } });
    assert_eq!(Value::from(settings), expected);
}

#[test]
fn the_ui_and_the_hub_agree_after_changes_on_both_sides() {
    let mut hub = load_json("{}");
    let mut ui = copy_of(&hub);
    assert!(ui.take_changes_for_hub().is_none());

    assert!(ui.set_zoom_for_host("ui.example", 2.0, false).persisted);
    let (first, first_changes) = ui.take_changes_for_hub().unwrap();
    assert!(ui.set_last_open_directory("/ui".to_owned(), false).persisted);
    let (second, second_changes) = ui.take_changes_for_hub().unwrap();
    assert!(first < second);
    assert!(ui.take_changes_for_hub().is_none());

    assert!(hub.set_zoom_for_host("hub.example", 0.5, false).persisted);
    let changes = hub.apply_changes_from_ui(&serde_json::from_str(&first_changes).unwrap());
    assert!(changes.persisted && changes.content && !changes.tabs);

    // The Hub does not have the second change yet, which stays.
    assert!(ui.follow_hub(hub.to_json(), first).content);
    assert_eq!(ui.values.last_open_directory, "/ui");
    assert_eq!(ui.values.zoom_per_host.len(), 2);
    assert!(ui.take_changes_for_hub().is_none());

    let _ = hub.apply_changes_from_ui(&serde_json::from_str(&second_changes).unwrap());
    assert_eq!(ui.follow_hub(hub.to_json(), second), SettingsChanges::default());
    assert_eq!(ui.to_json(), hub.to_json());

    // A change of nothing is confirmed all the same.
    assert!(hub.apply_changes_from_ui(&Map::new()).persisted);
}

/// A settings page with what it reads and changes.
struct TestPage {
    page: SettingsPage,
    settings: Settings,
    permissions: Rc<PermissionStore>,
    facts: BrowserFacts,
    directory: TemporaryDirectory,
}

fn text(bytes: FfiBytes) -> String {
    // SAFETY: The page lends its text until the next call.
    unsafe { bytes.to_string_lossy() }
}

fn describe(action: SettingsPageAction) -> Value {
    use SettingsPageAction::*;
    let parse = |data| serde_json::from_str::<Value>(&text(data)).unwrap();
    match action {
        Nothing => json!(null),
        SendMessage { name, data } => json!([text(name), parse(data)]),
        DidChangeSettings(changes) => json!(if changes.refused { "refused" } else { "changed" }),
        SetSiteDecision {
            permission,
            origin,
            has_decision,
            decision,
        } => {
            let decision = has_decision.then(|| format!("{decision:?}"));
            json!(["decide", permission.as_str(), text(origin), decision])
        }
        DownloadContentBlockerListIfNeeded(identifier) => json!(["download", text(identifier)]),
        UpdateContentBlockerLists => json!("update"),
        RemoveContentBlockerList(identifier) => json!(["remove", text(identifier)]),
        ImportContentBlockerList { name, contents } => json!(["import", text(name), text(contents)]),
        MakeDefaultBrowser => json!("make-default"),
        CountWaitingCrashReports => json!("count-reports"),
        ShowCrashReportsFolder => json!("show-reports"),
        DiscardCrashReports => json!("discard-reports"),
        EstimateBrowsingDataSizes { since_milliseconds } => json!(["estimate", since_milliseconds]),
        ClearBrowsingData {
            since_milliseconds,
            cached_files,
            history,
            download_history,
            site_data,
        } => {
            json!([
                "clear",
                since_milliseconds,
                cached_files,
                history,
                download_history,
                site_data
            ])
        }
        DetectDnsServer { server, port, asked } => json!(["detect", text(server), port, parse(asked)]),
        LoadPasskeys => json!("load-passkeys"),
        RemovePasskey(id) => json!(["remove-passkey", text(id)]),
    }
}

impl TestPage {
    fn new(is_welcome_page: bool) -> Self {
        let directory = TemporaryDirectory::new("settings-page");
        Self {
            page: SettingsPage::new(is_welcome_page),
            settings: load_from(&directory),
            permissions: PermissionStore::for_ordinary_session(directory.path.join("Permissions.json")),
            facts: BrowserFacts {
                is_final_release: false,
                supports_system_menu_bar: true,
                supports_primary_paste: true,
                supports_vertical_tabs: true,
                supports_client_side_window_decorations: false,
                supports_geolocation: false,
                autoplay_is_forcibly_enabled: false,
                content_blocker_lists_are_updating: false,
                default_browser: DefaultBrowserStatus::Unknown,
            },
            directory,
        }
    }

    fn actions(&mut self) -> Vec<Value> {
        std::iter::from_fn(|| Some(describe(self.page.next_action())).filter(|action| !action.is_null())).collect()
    }

    fn send(&mut self, name: &str, data: Value) -> Vec<Value> {
        let browser = Browser {
            facts: self.facts,
            list_update_times: &[],
            permissions: &self.permissions,
        };
        self.page.receive_message(name, &data, &mut self.settings, &browser);
        self.actions()
    }

    fn changes(&mut self) -> Vec<Value> {
        let time = ListUpdateTime {
            is_known: true,
            milliseconds_since_epoch: 1234,
        };
        let browser = Browser {
            facts: self.facts,
            list_update_times: &[time],
            permissions: &self.permissions,
        };
        self.page.send_changes(&self.settings, &browser);
        self.actions()
    }
}

#[test]
fn a_page_gets_the_settings_and_then_only_what_changed() {
    let mut page = TestPage::new(false);
    assert!(page.changes().is_empty());

    let messages = page.send("loadCurrentSettings", json!(null));
    let shown = &messages[0][1];
    assert_eq!(messages[0][0], "loadSettings");
    assert_eq!(shown["defaultNewTabPageURL"], "about:newtab");
    assert_eq!(shown["saveFailed"], false);
    assert_eq!(shown["contentBlockerLists"][0]["lastUpdatedAt"], json!(null));
    assert_eq!(shown["siteSettings"]["autoplay"], shown["autoplay"]);
    assert!(shown.get("defaultBrowser").is_none() && shown.get("lastOpenDirectory").is_none());
    let variables = shown["configVariableDefinitions"].as_array().unwrap();
    let names: Vec<_> = variables
        .iter()
        .map(|variable| variable["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"ui.toolbar.show_feedback_button"));
    assert!(!names.contains(&"ui.window.use_client_side_decorations"));
    assert!(!names.contains(&"debug.ui.show_tab_performance_monitor"));
    let last = variables
        .iter()
        .find(|variable| variable.get("dependsOn").is_some())
        .unwrap();
    assert_eq!(last["dependsOn"], "security.certificates.offer_to_trust_self_signed");

    // The first list has been updated by now.
    let messages = page.changes();
    assert_eq!(messages[0][1].as_object().unwrap().len(), 1);
    assert_eq!(messages[0][1]["contentBlockerLists"][0]["lastUpdatedAt"], 1234);
    assert!(page.changes().is_empty());

    page.facts.default_browser = DefaultBrowserStatus::NotDefault;
    assert_eq!(
        page.changes(),
        [json!(["loadSettings", { "defaultBrowser": "not-default" }])]
    );
    page.facts.default_browser = DefaultBrowserStatus::Unknown;
    assert_eq!(page.changes(), [json!(["loadSettings", { "defaultBrowser": null }])]);

    assert_eq!(page.send("setGlobalPrivacyControl", json!(true)), ["changed"]);
    assert_eq!(
        page.changes(),
        [json!(["loadSettings", { "globalPrivacyControl": true }])]
    );
    assert!(page.send("setGlobalPrivacyControl", json!("no")).is_empty());

    let origin = SiteOrigin::from_serialized("https://example.com");
    let _ = page
        .permissions
        .set_decision(PermissionName::Camera, origin.as_ref(), Some(PermissionDecision::Allow));
    let shown = &page.changes()[0][1]["siteSettings"]["camera"];
    let expected = json!({ "policy": "ask", "siteFilters": [{ "filter": "https://example.com", "policy": "allow" }] });
    assert_eq!(*shown, expected);
}

#[test]
fn a_page_leaves_alone_what_it_does_not_control() {
    let mut page = TestPage::new(false);
    let _ = page.settings.change(|values| {
        values.tabs.vertical_tabs_expanded = false;
        values.tabs.extension_side_panel_width = DraggedWidth {
            is_set: true,
            width: 417,
        };
        values.zoom_per_host.insert("example.com".to_owned(), 2.0);
    });
    page.send(
        "setTabSettings",
        json!({ "verticalTabsEnabled": true, "extensionSidePanelWidth": 1 }),
    );
    let tabs = page.settings.values.tabs;
    assert!(tabs.vertical_tabs_enabled && !tabs.vertical_tabs_expanded);
    assert_eq!(tabs.extension_side_panel_width.width, 417);

    page.send(
        "setContentSettings",
        json!({ "defaultZoomLevelFactor": 1.5, "zoomPerHost": {} }),
    );
    assert_eq!(page.settings.values.default_zoom_level_factor, 1.5);
    assert_eq!(page.settings.values.zoom_per_host.len(), 1);
    page.send("resetHostSetting", json!({ "setting": "zoom", "host": 1 }));
    page.send(
        "resetHostSetting",
        json!({ "setting": "zoom", "host": "other.example" }),
    );
    assert_eq!(page.settings.values.zoom_per_host.len(), 1);
    page.send("resetHostSetting", json!({ "setting": "zoom" }));
    assert!(page.settings.values.zoom_per_host.is_empty());

    let mut browsing_behavior = page.settings.to_json()["browsingBehavior"].clone();
    browsing_behavior["enablePrimaryPaste"] = false.into();
    page.send("setBrowsingBehavior", browsing_behavior.clone());
    assert!(!page.settings.values.browsing_behavior.enable_primary_paste);
    assert!(!page.settings.values.is_autoscroll_chosen_by_user);
    let enable_autoscroll = !page.settings.values.browsing_behavior.enable_autoscroll;
    browsing_behavior["enableAutoscroll"] = enable_autoscroll.into();
    page.send("setBrowsingBehavior", browsing_behavior);
    assert_eq!(
        page.settings.values.browsing_behavior.enable_autoscroll,
        enable_autoscroll
    );
    assert!(page.settings.values.is_autoscroll_chosen_by_user);
}

#[test]
fn the_welcome_page_completes_the_first_run_and_opens_the_sidebar() {
    let mut page = TestPage::new(true);
    let _ = page
        .settings
        .change(|values| values.tabs.vertical_tabs_expanded = false);
    page.send("setTabSettings", json!({ "verticalTabsEnabled": true }));
    assert!(page.settings.values.tabs.vertical_tabs_expanded);
    assert!(page.send("setGlobalPrivacyControl", json!(true)).is_empty());

    let path = page.directory.path.join("Settings.json");
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    let error = json!(["firstRunError", "Could not save your settings. Please try again."]);
    assert_eq!(page.send("completeFirstRun", json!(null)), [json!("refused"), error]);
    std::fs::remove_dir(&path).unwrap();
    let completed = json!(["firstRunCompleted", "about:newtab"]);
    assert_eq!(
        page.send("completeFirstRun", json!(null)),
        [json!("changed"), completed]
    );
    assert!(TestPage::new(false).send("completeFirstRun", json!(null)).is_empty());
}

#[test]
fn search_engines_are_added_chosen_and_removed() {
    let mut page = TestPage::new(false);
    let engine = |name: &str, url: &str| json!({ "name": name, "url": url });
    assert!(
        page.send("addCustomSearchEngine", engine("Mine", "https://example.com/"))
            .is_empty()
    );
    assert!(
        page.send("addCustomSearchEngine", engine("Mine", "file:///%s"))
            .is_empty()
    );
    page.send("addCustomSearchEngine", engine("Google", "https://example.com/%s"));
    assert!(page.settings.values.custom_search_engines().is_empty());
    let mine = engine("Mine", "https://example.com/%s");
    page.send("addCustomSearchEngine", mine.clone());
    assert_eq!(page.settings.values.custom_search_engines().len(), 1);

    page.send(
        "setSearchEngineSettings",
        json!({ "engine": "Mine", "suggestions": true }),
    );
    assert_eq!(page.settings.values.search_engine.as_deref(), Some("Mine"));
    assert!(
        page.send("setSearchEngineSettings", json!({ "engine": 1, "suggestions": true }))
            .is_empty()
    );
    page.send("removeCustomSearchEngine", mine);
    assert_eq!(page.settings.values.search_engine, None);
    assert_eq!(page.settings.values.search_engines.len(), BUILTIN_SEARCH_ENGINES.len());
}

#[test]
fn site_settings_go_to_autoplay_or_the_permissions() {
    let mut page = TestPage::new(false);
    let filter = |setting: &str, policy: &str| json!({ "setting": setting, "filter": " https://Example.com/path ", "policy": policy });
    page.send("addSiteSettingFilter", filter("autoplay", "block-audio"));
    let expected = [("https://example.com".to_owned(), AutoplayPolicy::BlockAudio)];
    assert_eq!(page.settings.values.autoplay_policy_per_site, expected);
    assert!(
        page.send("addSiteSettingFilter", filter("autoplay", "allow"))
            .is_empty()
    );
    page.send("removeSiteSettingFilter", filter("autoplay", ""));
    assert!(page.settings.values.autoplay_policy_per_site.is_empty());

    let decision = json!(["decide", "camera", "https://example.com", "Allow"]);
    assert_eq!(page.send("addSiteSettingFilter", filter("camera", "allow")), [decision]);
    assert!(page.send("addSiteSettingFilter", filter("camera", "ask")).is_empty());
    let opaque = json!({ "setting": "camera", "filter": "data:text/html,", "policy": "allow" });
    assert!(page.send("addSiteSettingFilter", opaque).is_empty());

    let origin = SiteOrigin::from_serialized("https://example.com");
    let _ = page
        .permissions
        .set_decision(PermissionName::Camera, origin.as_ref(), Some(PermissionDecision::Block));
    let reset = json!(["decide", "camera", "https://example.com", null]);
    assert_eq!(
        page.send("removeAllSiteSettingFilters", json!({ "setting": "camera" })),
        [reset]
    );

    page.send(
        "setSiteSettingPolicy",
        json!({ "setting": "camera", "policy": "block" }),
    );
    page.send(
        "setSiteSettingPolicy",
        json!({ "setting": "autoplay", "policy": "allow-audio-and-video" }),
    );
    page.send(
        "setSiteSettingPolicy",
        json!({ "setting": "autoplay", "policy": "block" }),
    );
    assert!(page.settings.values.blocked_permissions[PermissionName::Camera as usize]);
    assert_eq!(page.settings.values.autoplay_policy, AutoplayPolicy::AllowAudioAndVideo);
}

#[test]
fn content_blocker_lists_are_downloaded_once_they_are_in_use() {
    let mut page = TestPage::new(false);
    let enable = json!({ "identifier": "easyList", "enabled": true });
    assert_eq!(page.send("setContentBlockerListEnabled", enable.clone()), ["changed"]);
    let download = json!(["download", "easyList"]);
    assert_eq!(
        page.send("setContentBlockerEnabled", json!(true)),
        [json!("changed"), download.clone()]
    );
    assert_eq!(
        page.send("setContentBlockerListEnabled", enable),
        [json!("changed"), download]
    );

    let result = |operation: &str, message: &str| json!(["contentBlockerResult", { "operation": operation, "message": message }]);
    let subscribe = "addCustomContentBlockerSubscription";
    let actions = page.send(subscribe, json!("https://example.com/list"));
    let identifier = &page.settings.values.content_blocker_lists.last().unwrap().identifier;
    let added = result("subscription", "Subscription added.");
    assert_eq!(actions, [json!("changed"), json!(["download", identifier]), added]);
    let twice = result("subscription", "Subscription already added.");
    assert_eq!(page.send(subscribe, json!("https://example.com/list")), [twice]);
    let invalid = result("subscription", "Enter an HTTP or HTTPS URL.");
    assert_eq!(page.send(subscribe, json!("file:///list")), [invalid]);

    let import = json!({ "name": "mine", "contents": "||a.example^" });
    let action = json!(["import", "mine", "||a.example^"]);
    assert_eq!(page.send("importLocalContentBlockerList", import), [action]);
    page.page.did_import_content_blocker_list("mine", "");
    page.page.did_import_content_blocker_list("mine", "too large");
    let expected = [
        result("import", "mine imported."),
        result("import", "Unable to import list: too large"),
    ];
    assert_eq!(page.actions(), expected);
}

#[test]
fn a_page_always_hears_what_dns_server_was_detected() {
    let mut page = TestPage::new(false);
    let asked = json!({ "server": "dns.example", "port": 0 });
    let detect = json!(["detect", "dns.example", 0, asked]);
    assert_eq!(page.send("detectDNSServer", asked.clone()), [detect]);
    let nothing = json!(["loadDetectedDNSServer", { "asked": { "server": 1 } }]);
    assert_eq!(page.send("detectDNSServer", json!({ "server": 1 })), [nothing]);
    assert!(page.send("detectDNSServer", json!(null)).is_empty());

    let mut detected = |url: &str| {
        page.page.did_detect_dns_server(asked.clone(), url);
        page.actions()[0][1]["detected"].clone()
    };
    let https = json!({ "type": "https", "server": "dns.example", "port": 443, "path": "/dns-query" });
    assert_eq!(detected("https://dns.example/dns-query"), https);
    let tls = json!({ "type": "tls", "server": "2001:db8::1", "port": 853 });
    assert_eq!(detected("tls://[2001:db8::1]:853"), tls);
    assert_eq!(detected("ftp://dns.example"), json!(null));
    assert_eq!(detected(""), json!(null));
}

#[test]
fn other_messages_ask_the_browser_to_act() {
    let mut page = TestPage::new(false);
    assert_eq!(
        page.send("setCrashReportSending", json!("never")),
        ["changed", "discard-reports"]
    );
    assert_eq!(page.send("setCrashReportSending", json!("ask")), ["changed"]);
    let clear = json!(["clear", 5, true, false, false, false]);
    assert_eq!(
        page.send("clearBrowsingData", json!({ "since": 5, "cachedFiles": true })),
        [clear]
    );
    assert_eq!(
        page.send("estimateBrowsingDataSizes", json!({})),
        [json!(["estimate", i64::MIN])]
    );
    assert!(page.send("clearBrowsingData", json!(1)).is_empty());
    assert_eq!(
        page.send("removePasskey", json!("id")),
        [json!(["remove-passkey", "id"])]
    );
    assert_eq!(page.send("makeDefaultBrowser", json!(null)), ["make-default"]);
    page.page.did_make_default_browser(false, "");
    page.page.did_make_default_browser(true, "no");
    let message = "Could not make Ladybird the default browser. The system reported: no";
    let expected = [
        json!(["defaultBrowserResult", null]),
        json!(["defaultBrowserResult", message]),
    ];
    assert_eq!(page.actions(), expected);
    assert!(
        page.send("setCustomContentBlockerFilters", json!("a".repeat(4 * 1024 * 1024 + 1)))
            .is_empty()
    );
    assert!(page.send("unknown", json!(null)).is_empty());
}
