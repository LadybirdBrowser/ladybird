/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The C ABI through which LibWebView's ExtensionRegistry reaches the crate. Strings cross it as UTF-8 bytes, which
//! the side that passes them lends for the call.

use std::ffi::c_void;

use liburl_rust::url::{ExcludeFragment, ExtensionFlavor};
use libwebcommon_rust::fetch::data_url::process_data_url;
use libwebcommon_rust::fetch::request_body::RequestBody;
use serde_json::{Value, json};

use crate::ffi_bytes::{FfiBytes, path_from_bytes};
use crate::rust_panic::abort_on_panic;

use super::action::{self, ActionState};
use super::alarms::{self, ExtensionAlarms};
use super::api;
use super::bookmarks;
use super::browser_settings;
use super::content_scripts::{ContentScriptInjection, ContentScripts};
use super::cookies::{self, CookieAccess, CookieToSet, JarCookie, JarRules, Outcome};
use super::declarative_net_request::{self, Rules};
use super::dns;
use super::downloads::{self, ExtensionDownloads};
use super::extension_files::FileReader;
use super::history;
use super::installed::InstallPrompt;
use super::management;
use super::manifest::{ContentScriptWorld, RunAt};
use super::menus::{ExtensionMenus, MenuContext, MenuLocation, PageAccess};
use super::parse_url;
use super::permission_text;
use super::permissions;
use super::popup;
use super::proxy::{self, Fallback};
use super::registered_content_scripts::{self, ExtensionFileSource, RegisteredContentScripts, UserScript};
use super::registry::{
    self, ContentScriptFile, Extension, ExtensionRegistry, InstallError, InstalledChange, ProfileOwnership,
    ResourceAccess, ResourceSource, UndeclaredId, new_undeclared_id,
};
use super::resource_path::{self, ResourcePathError};
use super::sessions::{self, SessionIds};
use super::storage::{self, ExtensionStorage};
use super::tabs::{self, TabAccess, web_origin};
use super::toolbar;
use super::ui_text::{MAX_NAME_LENGTH, MAX_TEXT_LENGTH, sanitize_ui_text};
use super::web_accessible_resources::Requester;
use super::web_navigation::{self, Frame, NavigationInfo, WebNavigationListeners};
use super::web_request::{self, DocumentKey, PrimedListeners, RequestInfo, RequestPlace, WebRequestListeners};
use super::window_model::{self, Bounds, Event, Report, WindowModel, WindowState};
use super::windows;

use libhttp_rust::proxy::{Proxy, ProxyType};

type OnString = unsafe extern "C" fn(ctx: *mut c_void, string: FfiBytes);

/// An extension that C++ owns, with what it asks for often.
pub struct FfiExtension {
    extension: Extension,
    base_url: String,
    background_page_url_path: Option<String>,
    action_icon_url_path: Option<String>,
    dark_theme_action_icon_url_path: Option<String>,
    page_action_icon_url_path: Option<String>,
    sidebar_icon_url_path: Option<String>,
    options_url_path: Option<String>,
    storage: Option<ExtensionStorage>,
    rules: Option<Rules>,
    web_requests: Option<WebRequestListeners>,
    alarms: Option<ExtensionAlarms>,
    web_navigation: Option<WebNavigationListeners>,
    tabs: TabAccess,
    content_scripts: ContentScripts,
    registered_content_scripts: Option<RegisteredContentScripts>,
    user_scripts: Option<registered_content_scripts::UserScripts>,
    action: Option<ActionState>,
    page_action: Option<ActionState>,
    sidebar: Option<super::sidebar::Sidebar>,
    /// The items of the context menus, with the menus or contextMenus permission.
    menus: Option<ExtensionMenus>,
    /// The cookies that the extension may see, with the cookies permission.
    cookies: Option<CookieAccess>,
    /// The downloads that the extension started.
    downloads: ExtensionDownloads,
    /// The lookups of dns.resolve() that wait for their answer.
    pending_dns_lookups: usize,
    /// The URL that opens once the user removes the extension, which runtime.setUninstallURL() sets.
    uninstall_url: Option<String>,
    /// The IDs of closed tabs and windows that sessions.getRecentlyClosed() gave the extension.
    session_ids: SessionIds,
}

/// Text that an extension controls, as the browser prints it to the terminal: on one line, without control characters.
fn terminal_text(text: &str) -> String {
    sanitize_ui_text(text, MAX_TEXT_LENGTH)
}

fn report(ctx: *mut c_void, on_string: OnString, string: &str) {
    report_bytes(ctx, on_string, string.as_bytes());
}

/// An empty `uuids_path` keeps the UUIDs in memory.
///
/// # Safety
/// The arguments must lend their bytes for the call, and `ui_locale` must be UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_create(
    uuids_path: FfiBytes,
    ui_locale: FfiBytes,
) -> *mut ExtensionRegistry {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let (uuids_path, ui_locale) = unsafe { (uuids_path.to_path(), ui_locale.to_string_lossy()) };
        let uuids_path = (!uuids_path.as_os_str().is_empty()).then_some(uuids_path.as_path());
        Box::into_raw(Box::new(ExtensionRegistry::new(uuids_path, &ui_locale)))
    })
}

/// # Safety
/// `registry` must be live and exclusively borrowed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_allow_unsigned(registry: &mut ExtensionRegistry, allow: bool) {
    registry.set_allow_unsigned(allow);
}

/// # Safety
/// `registry` must be live, and `on_id` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_disable_blocked_unsigned(
    registry: &mut ExtensionRegistry,
    ctx: *mut c_void,
    on_id: OnString,
) {
    abort_on_panic(|| {
        for id in registry.disable_blocked_unsigned() {
            report(ctx, on_id, &id);
        }
    });
}

/// # Safety
/// `registry` must come from `web_extensions_registry_create()`, and not have been destroyed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_destroy(registry: *mut ExtensionRegistry) {
    abort_on_panic(|| {
        // SAFETY: The caller passes a registry it owns.
        drop(unsafe { Box::from_raw(registry) });
    });
}

/// The caller owns the extension. Returns null after a call of `on_error` if it cannot load.
///
/// # Safety
/// `registry` must be live, `directory` must lend its bytes for the call, and `on_error` must be safe to call with
/// `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_load(
    registry: &mut ExtensionRegistry,
    directory: FfiBytes,
    ctx: *mut c_void,
    on_error: OnString,
) -> *mut FfiExtension {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let directory = unsafe { directory.to_path() };
        match registry.load(&directory) {
            Ok(extension) => ffi_extension_of(registry, extension),
            Err(error) => {
                report(ctx, on_error, &terminal_text(&error.to_string()));
                std::ptr::null_mut()
            }
        }
    })
}

/// As web_extensions_registry_load(), with an ID of its own if the manifest declares none.
///
/// # Safety
/// As for web_extensions_registry_load().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_load_with_new_id_for_testing(
    registry: &mut ExtensionRegistry,
    directory: FfiBytes,
    ctx: *mut c_void,
    on_error: OnString,
) -> *mut FfiExtension {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let directory = unsafe { directory.to_path() };
        let id = new_undeclared_id();
        match registry.load_with(&directory, UndeclaredId::Given(&id)) {
            Ok(extension) => ffi_extension_of(registry, extension),
            Err(error) => {
                report(ctx, on_error, &terminal_text(&error.to_string()));
                std::ptr::null_mut()
            }
        }
    })
}

/// As web_extensions_registry_load().
///
/// # Safety
/// `registry` must be live, `id` must lend its bytes for the call, and `on_error` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_load_again(
    registry: &mut ExtensionRegistry,
    id: FfiBytes,
    ctx: *mut c_void,
    on_error: OnString,
) -> *mut FfiExtension {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let id = unsafe { id.to_string_lossy() };
        match registry.load_again(&id) {
            Ok(extension) => ffi_extension_of(registry, extension),
            Err(error) => {
                report(ctx, on_error, &terminal_text(&error));
                std::ptr::null_mut()
            }
        }
    })
}

/// # Safety
/// `registry` must be live, and `id` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_did_unload(registry: &mut ExtensionRegistry, id: FfiBytes) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let id = unsafe { id.to_string_lossy() };
        registry.did_unload(&id);
    });
}

/// Returns false if the delivery could not be noted, so that the extension is told again as it next loads.
///
/// # Safety
/// `registry` must be live, and `id` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_did_deliver_install_event(
    registry: &mut ExtensionRegistry,
    id: FfiBytes,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let id = unsafe { id.to_string_lossy() };
        registry.did_deliver_install_event(&id).is_ok()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn web_extensions_registry_new_tab_page(registry: &ExtensionRegistry) -> FfiBytes {
    abort_on_panic(|| FfiBytes::from_slice(registry.new_tab_page().unwrap_or_default().as_bytes()))
}

fn ffi_extension_of(registry: &mut ExtensionRegistry, extension: Extension) -> *mut FfiExtension {
    let background_page_url_path = extension.background_page_url_path();
    let base_url = extension.base_url();
    let sidebar_icon_url_path =
        toolbar::sidebar_icon_path(&extension.manifest, toolbar::TOOLBAR_ICON_SIZE).and_then(registry::url_path_of);
    let action_path = |dark_theme| {
        toolbar::action_icon_path(&extension.manifest, toolbar::TOOLBAR_ICON_SIZE, dark_theme)
            .and_then(registry::url_path_of)
    };
    let action_icon_url_path = action_path(false);
    let dark_theme_action_icon_url_path = action_path(true);
    let page_action_icon_url_path =
        toolbar::page_action_icon_path(&extension.manifest, toolbar::TOOLBAR_ICON_SIZE).and_then(registry::url_path_of);
    let options_url_path = extension
        .manifest
        .options_ui
        .as_ref()
        .and_then(|options| popup::popup_file_url_path(&extension, &options.page).ok());
    let mut tabs = TabAccess::new(&extension.manifest, extension.flavor, &extension.uuid);
    tabs.private_browsing_allowed = extension.private_browsing_allowed;
    let content_scripts = ContentScripts::new(extension.content_scripts.iter().map(|script| &script.entry));
    let action = ActionState::new(&extension, false);
    let page_action = ActionState::new(&extension, true);
    let user_scripts = (extension.manifest.manifest_version == 3
        && extension.manifest.optional_permissions.has("userScripts"))
    .then(|| {
        registered_content_scripts::UserScripts::load(
            registry.storage_directory(&extension.uuid),
            &extension.manifest.version,
            registry.ownership(),
            &FilesOfExtension {
                extension: &extension,
                tabs: &tabs,
            },
        )
    });
    if user_scripts.is_none()
        && let Some(directory) = registry.storage_directory(&extension.uuid)
    {
        registered_content_scripts::UserScripts::forget_other_versions(
            &directory,
            &extension.manifest.version,
            registry.ownership(),
        );
    }
    let mut extension = FfiExtension {
        user_scripts,
        extension,
        base_url,
        background_page_url_path,
        action_icon_url_path,
        dark_theme_action_icon_url_path,
        page_action_icon_url_path,
        sidebar_icon_url_path,
        options_url_path,
        storage: None,
        rules: None,
        web_requests: None,
        alarms: None,
        web_navigation: None,
        tabs,
        content_scripts,
        registered_content_scripts: None,
        action,
        page_action,
        sidebar: None,
        menus: None,
        cookies: None,
        downloads: ExtensionDownloads::default(),
        pending_dns_lookups: 0,
        session_ids: SessionIds::default(),
        uninstall_url: None,
    };
    permissions_did_change(registry, &mut extension);
    registry.restore_browser_settings(&extension.extension);
    Box::into_raw(Box::new(extension))
}

/// Makes the parts of the extension's state that its permissions decide match its permissions as they are now, as
/// they were just granted or taken away. A part that the extension may still have keeps what it holds.
fn permissions_did_change(registry: &ExtensionRegistry, ffi_extension: &mut FfiExtension) {
    let extension = &ffi_extension.extension;
    let permissions = &extension.manifest.permissions;
    // NB: An extension that has a part already keeps it as it is, and one that no longer has the permission loses it.
    fn update<T>(part: &mut Option<T>, has_permission: bool, make: impl FnOnce() -> Option<T>) {
        if !has_permission {
            *part = None;
        } else if part.is_none() {
            *part = make();
        }
    }
    update(&mut ffi_extension.storage, permissions.has("storage"), || {
        Some(ExtensionStorage::new(
            registry.storage_directory(&extension.uuid),
            permissions.has("unlimitedStorage"),
        ))
    });
    if let Some(storage) = &mut ffi_extension.storage {
        storage.set_has_unlimited_storage(permissions.has("unlimitedStorage"));
    }
    update(
        &mut ffi_extension.rules,
        declarative_net_request::permitted(permissions),
        || {
            let mut rules = Rules::new(registry.storage_directory(&extension.uuid));
            rules.load_static(extension);
            Some(rules)
        },
    );
    if let Some(rules) = &mut ffi_extension.rules {
        rules.permissions_did_change();
    }
    let has_web_request = match &mut ffi_extension.web_requests {
        Some(listeners) => listeners.permissions_did_change(&extension.manifest),
        None => permissions.has("webRequest") || permissions.has("proxy"),
    };
    update(&mut ffi_extension.web_requests, has_web_request, || {
        WebRequestListeners::new(&extension.manifest, extension.flavor, &extension.uuid)
    });
    update(&mut ffi_extension.alarms, permissions.has("alarms"), || {
        Some(ExtensionAlarms::default())
    });
    update(
        &mut ffi_extension.web_navigation,
        permissions.has("webNavigation"),
        || Some(WebNavigationListeners::default()),
    );
    if permissions.has("sidePanel") || extension.manifest.sidebar_action.is_some() {
        ffi_extension
            .sidebar
            .get_or_insert_with(|| super::sidebar::Sidebar::new(extension));
    }
    ffi_extension.tabs.permissions_did_change(&extension.manifest);
    browser_settings::permissions_did_change(&extension.id, permissions);
    // NB: The scripting API keeps the content scripts that persist across sessions. Those of contentScripts, of
    //     Manifest V2, go away with their pages.
    let has_scripting_permission = permissions.has("scripting");
    // NB: A version that keeps no content scripts still makes those of other versions go away.
    if !has_scripting_permission && let Some(directory) = registry.storage_directory(&extension.uuid) {
        registered_content_scripts::forget_other_versions(
            &directory,
            &extension.manifest.version,
            registry.ownership(),
        );
    }
    let tabs = &ffi_extension.tabs;
    let load = || {
        RegisteredContentScripts::load(
            registry
                .storage_directory(&extension.uuid)
                .filter(|_| has_scripting_permission),
            &extension.manifest.version,
            registry.ownership(),
            &FilesOfExtension { extension, tabs },
        )
    };
    update(
        &mut ffi_extension.registered_content_scripts,
        has_scripting_permission || extension.manifest.manifest_version == 2,
        || Some(load()),
    );
    // NB: Manifest V2 keeps the scripts of contentScripts whether it has the scripting permission or not.
    if let Some(scripts) = &mut ffi_extension.registered_content_scripts
        && scripts.has_scripting() != has_scripting_permission
    {
        scripts.scripting_permission_did_change(has_scripting_permission.then(load));
    }
    let button_context = if extension.manifest.manifest_version >= 3 {
        "action"
    } else {
        "browser_action"
    };
    update(
        &mut ffi_extension.menus,
        permissions.has("menus") || permissions.has("contextMenus"),
        || Some(ExtensionMenus::new(button_context, &extension.uuid, extension.flavor)),
    );
    ffi_extension.cookies = CookieAccess::new(&extension.manifest).map(|mut access| {
        access.private_browsing_allowed = extension.private_browsing_allowed;
        access
    });
    // NB: An extension that loses the downloads permission forgets its downloads, which keep running for the user.
    if !permissions.has("downloads") {
        ffi_extension.downloads = ExtensionDownloads::default();
    }
    ffi_extension.downloads.private_browsing_allowed = extension.private_browsing_allowed;
    ffi_extension.downloads.has_cookies_permission = permissions.has("cookies");
    // NB: An extension that loses the sessions permission loses the session IDs that it was given.
    if !permissions.has("sessions") {
        ffi_extension.session_ids = SessionIds::default();
    }
}

/// Calls `on_prompt` with what the user is asked before the extension gets the permissions, as JSON that
/// permissions.request() made, unless the user need not be asked. Returns false if the JSON is not that.
///
/// # Safety
/// `registry` and `extension` must be live, `permissions_json` must lend its bytes for the call, and `on_prompt` must
/// be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_permission_prompt(
    registry: &ExtensionRegistry,
    extension: &FfiExtension,
    permissions_json: FfiBytes,
    ctx: *mut c_void,
    on_prompt: OnString,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let json = unsafe { permissions_json.to_string_lossy() };
        let Some(asked) = serde_json::from_str(&json)
            .ok()
            .as_ref()
            .and_then(permissions::from_json)
        else {
            return false;
        };
        if !permissions::needs_prompt(&asked) {
            return true;
        }
        // NB: The user knows the extension by the name it was installed with, if it was.
        let name = registry.installed_entry(&extension.extension.id).map_or_else(
            || extension.extension.display_name().to_owned(),
            |entry| entry.name.clone(),
        );
        let prompt = json!({
            "title": format!("Allow \u{201c}{}\u{201d} more access?", sanitize_ui_text(&name, MAX_NAME_LENGTH)),
            "intro": "It will also be able to:",
            "groups": permission_text::groups_json(&permissions::prompt_groups(
                extension.extension.manifest.manifest_version,
                &extension.extension.manifest.permissions,
                &asked
            )),
        });
        report(ctx, on_prompt, &prompt.to_string());
        true
    })
}

/// Grants the extension the permissions, as JSON that permissions.request() made, or takes those away that
/// permissions.remove() made, and keeps that for the extension. Calls `on_changed` with what changed, as the same JSON,
/// unless nothing did. Returns false if the JSON is not that, or if the change could not be kept, which changes nothing.
///
/// # Safety
/// `registry` and `extension` must be live, `permissions_json` must lend its bytes for the call, and `on_changed` must
/// be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_change_granted_permissions(
    registry: &mut ExtensionRegistry,
    extension: &mut FfiExtension,
    permissions_json: FfiBytes,
    is_grant: bool,
    ctx: *mut c_void,
    on_changed: OnString,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let json = unsafe { permissions_json.to_string_lossy() };
        let Some(change) = serde_json::from_str(&json)
            .ok()
            .as_ref()
            .and_then(permissions::from_json)
        else {
            return false;
        };
        if change.is_empty() {
            return true;
        }
        let changed = match registry.change_granted_permissions(&mut extension.extension, &change, is_grant) {
            Ok(changed) => changed,
            Err(error) => {
                eprintln!("Could not keep the permissions of {}: {error}", extension.extension.id);
                return false;
            }
        };
        permissions_did_change(registry, extension);
        if !changed.is_empty() {
            report(ctx, on_changed, &permissions::to_json(&changed).to_string());
        }
        true
    })
}

/// The files of the extension, as the content scripts that it registers name them.
struct FilesOfExtension<'a> {
    extension: &'a Extension,
    tabs: &'a TabAccess,
}

impl ExtensionFileSource for FilesOfExtension<'_> {
    fn url_path_of(&self, text: &str) -> Option<String> {
        match self.tabs.file_of_extension(text)? {
            tabs::InjectionSource::File { path, .. } => Some(path),
            tabs::InjectionSource::Code(_) => None,
        }
    }

    fn read(&self, url_path: &str, max_length: u64) -> Result<String, ResourcePathError> {
        let located = self.extension.locate_resource(url_path, ResourceAccess::All)?;
        let contents = match located.source {
            ResourceSource::File(reader) => reader.read_at_most(max_length.min(resource_path::MAX_RESOURCE_LENGTH))?,
            ResourceSource::Contents(contents) if contents.len() as u64 <= max_length => contents,
            ResourceSource::Contents(_) => return Err(ResourcePathError::TooLarge),
        };
        Ok(String::from_utf8_lossy(&contents).into_owned())
    }
}

/// What became of an installed extension that the user installed, enabled or removed, see InstalledChange.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FfiInstalledChange {
    Failed,
    Nothing,
    AtNextStart,
    LoadNow,
    UnloadNow,
    ReloadNow,
    ReplacementBlocked,
    Done,
}

impl From<InstalledChange> for FfiInstalledChange {
    fn from(change: InstalledChange) -> Self {
        match change {
            InstalledChange::AtNextStart => Self::AtNextStart,
            InstalledChange::LoadNow => Self::LoadNow,
            InstalledChange::UnloadNow => Self::UnloadNow,
            InstalledChange::ReloadNow => Self::ReloadNow,
            InstalledChange::ReplacementBlocked => Self::ReplacementBlocked,
            InstalledChange::Done => Self::Done,
        }
    }
}

fn change_or_report(
    result: Result<InstalledChange, String>,
    ctx: *mut c_void,
    on_error: OnString,
) -> FfiInstalledChange {
    match result {
        Ok(change) => change.into(),
        Err(error) => {
            report(ctx, on_error, &terminal_text(&error));
            FfiInstalledChange::Failed
        }
    }
}

/// # Safety
/// `registry` must be live, and `on_origin` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_take_forgotten_origins(
    registry: &mut ExtensionRegistry,
    ctx: *mut c_void,
    on_origin: OnString,
) {
    abort_on_panic(|| {
        for origin in registry.take_forgotten_origins() {
            report(ctx, on_origin, &origin);
        }
    });
}

/// # Safety
/// `registry` must be live, and `on_origin` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_origins_for_cache_clear(
    registry: &ExtensionRegistry,
    ctx: *mut c_void,
    on_origin: OnString,
) -> bool {
    abort_on_panic(|| {
        let Ok(origins) = registry.origins_for_cache_clear() else {
            return false;
        };
        for origin in origins {
            report(ctx, on_origin, &origin);
        }
        true
    })
}

/// Calls `on_key` with the first storage key that the origins of extensions can have, then with the first storage key
/// after all of theirs, so that a store finds theirs in the range of its index between the two.
///
/// # Safety
/// `on_key` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_storage_key_range(ctx: *mut c_void, on_key: OnString) {
    abort_on_panic(|| {
        let scheme = ExtensionFlavor::Firefox.scheme();
        report(ctx, on_key, &format!("{scheme}://"));
        // NB: '0' is the character after '/', so every key that starts with "<scheme>://" sorts before this one.
        report(ctx, on_key, &format!("{scheme}:/0"));
    });
}

/// # Safety
/// `registry` must be live, and `storage_keys` must point to `count` strings that lend their bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_find_orphaned_origins(
    registry: &mut ExtensionRegistry,
    storage_keys: *const FfiBytes,
    count: usize,
) {
    abort_on_panic(|| {
        // SAFETY: The caller passes `count` strings.
        let storage_keys: &[FfiBytes] = unsafe { ak::slice_from_raw_parts(storage_keys, count) };
        let storage_keys: Vec<String> = storage_keys
            .iter()
            // SAFETY: The caller lends the bytes.
            .map(|storage_key| unsafe { storage_key.to_string_lossy() })
            .collect();
        if let Err(error) = registry.find_orphaned_origins(&storage_keys) {
            eprintln!("Kept the site data of all extension origins at this start: {error}");
        }
    });
}

/// # Safety
/// `registry` must be live, and `on_warning` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_take_installed_warnings(
    registry: &mut ExtensionRegistry,
    ctx: *mut c_void,
    on_warning: OnString,
) {
    abort_on_panic(|| {
        for warning in registry.take_installed_warnings() {
            report(ctx, on_warning, &terminal_text(&warning));
        }
    });
}

/// # Safety
/// `registry` must be live, and the callbacks must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_prepare_installed_for_start(
    registry: &mut ExtensionRegistry,
    owns_profile: bool,
    ctx: *mut c_void,
    on_id: OnString,
    on_warning: OnString,
) {
    abort_on_panic(|| {
        let ownership = if owns_profile {
            ProfileOwnership::Owner
        } else {
            ProfileOwnership::NotOwner
        };
        let (ids, warnings) = registry.prepare_installed_for_start(ownership);
        for warning in warnings {
            report(ctx, on_warning, &terminal_text(&warning));
        }
        for id in ids {
            report(ctx, on_id, &id);
        }
    });
}

/// The caller owns the extension. Returns null after a call of report_install_error() if it cannot load.
///
/// # Safety
/// `registry` must be live, `id` must lend its bytes for the call, and the callbacks must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_load_installed(
    registry: &mut ExtensionRegistry,
    id: FfiBytes,
    ctx: *mut c_void,
    on_error: OnString,
    on_detail: OnString,
) -> *mut FfiExtension {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let id = unsafe { id.to_string_lossy() };
        match registry.load_installed(&id) {
            Ok(extension) => ffi_extension_of(registry, extension),
            Err(error) => {
                report_install_error(ctx, on_error, on_detail, &error);
                std::ptr::null_mut()
            }
        }
    })
}

// Reports what the user is told of the error to `on_error`, and its details, for the terminal, to `on_detail`.
fn report_install_error(ctx: *mut c_void, on_error: OnString, on_detail: OnString, error: &InstallError) {
    report(ctx, on_detail, &terminal_text(&error.to_string()));
    report(ctx, on_error, error.user_message());
}

fn prompt_json(request: u64, prompt: &InstallPrompt) -> String {
    let text = prompt.text();
    serde_json::json!({
        "requestId": request,
        "isUpdate": prompt.installed_version.is_some(),
        "isReapproval": prompt.is_reapproval,
        "title": text.title,
        "versionLine": text.version_line,
        "intro": text.intro,
        "groups": permission_text::groups_json(&prompt.groups),
        "keptIntro": text.kept_intro,
        "keptGroups": permission_text::groups_json(&prompt.kept_groups),
        "notice": text.notice,
        "signed": prompt.signed,
        "replacesFolderCopy": prompt.replaces_folder_copy,
    })
    .to_string()
}

/// Calls `on_prompt` with a JSON object, with the request ID that `web_extensions_registry_answer_install()` takes,
/// or report_install_error().
///
/// # Safety
/// `registry` must be live, `source` must lend its bytes for the call, and the callbacks must be safe to call with
/// `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_begin_install(
    registry: &mut ExtensionRegistry,
    source: FfiBytes,
    is_reapproval: bool,
    ctx: *mut c_void,
    on_prompt: OnString,
    on_error: OnString,
    on_detail: OnString,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes for this call.
        let result = if is_reapproval {
            registry.begin_reapproval(&unsafe { source.to_string_lossy() })
        } else {
            registry.begin_install(&unsafe { source.to_path() })
        };
        match result {
            Ok((request, prompt)) => report(ctx, on_prompt, &prompt_json(request, &prompt)),
            Err(error) => report_install_error(ctx, on_error, on_detail, &error),
        }
    });
}

/// `now` is the time in milliseconds since the epoch.
///
/// # Safety
/// `registry` must be live, and the callbacks must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_answer_install(
    registry: &mut ExtensionRegistry,
    request: u64,
    accepted: bool,
    now: u64,
    ctx: *mut c_void,
    on_id: OnString,
    on_error: OnString,
    on_detail: OnString,
) -> FfiInstalledChange {
    abort_on_panic(|| match registry.answer_install(request, accepted, now) {
        Ok(Some((id, change))) => {
            report(ctx, on_id, &id);
            change.into()
        }
        Ok(None) => FfiInstalledChange::Nothing,
        Err(error) => {
            report_install_error(ctx, on_error, on_detail, &error);
            FfiInstalledChange::Failed
        }
    })
}

/// Calls `on_groups` with a JSON array of groups with their headings and lines.
///
/// # Safety
/// `registry` must be live, `id` must lend its bytes for the call, and the callbacks must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_installed_permissions(
    registry: &ExtensionRegistry,
    id: FfiBytes,
    ctx: *mut c_void,
    on_groups: OnString,
    on_error: OnString,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let id = unsafe { id.to_string_lossy() };
        match registry.installed_permissions(&id) {
            Ok(groups) => report(ctx, on_groups, &permission_text::groups_json(&groups).to_string()),
            Err(error) => report(ctx, on_error, &terminal_text(&error)),
        }
    });
}

/// Calls `on_list` with a JSON array.
///
/// # Safety
/// `registry` must be live, and `on_list` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_installed(
    registry: &ExtensionRegistry,
    ctx: *mut c_void,
    on_list: OnString,
) {
    abort_on_panic(|| {
        let list: Vec<serde_json::Value> = registry
            .installed()
            .iter()
            .map(|state| {
                let extension = &state.extension;
                serde_json::json!({
                    "id": extension.id,
                    "name": extension.name,
                    "version": sanitize_ui_text(&extension.version, MAX_NAME_LENGTH),
                    "enabled": extension.enabled,
                    "removed": extension.removed,
                    "loaded": state.is_loaded,
                    "loadError": registry.installed_load_error(&extension.id),
                    "canReview": registry.can_review(&extension.id),
                    "blocked": registry.is_blocked(extension),
                    "folderCopyLoaded": registry.is_folder_copy_loaded(&extension.id),
                    "updatePending": state.is_update_pending,
                    "removalPending": state.is_removal_pending,
                    "installTime": extension.install_time,
                    "updateTime": extension.update_time,
                    "privateBrowsingAllowed": extension.private_browsing_allowed,
                    "userScriptsAllowed": registry.installed_user_scripts_allowed(extension),
                    "userScriptsWarning": permission_text::USER_SCRIPTS_WARNING,
                    "privateBrowsingRefused": registry.is_installed_private_browsing_refused(&extension.id),
                })
            })
            .collect();
        report(ctx, on_list, &serde_json::Value::Array(list).to_string());
    });
}

/// # Safety
/// `registry` must be live and `id` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_store_user_scripts_allowed(
    registry: &mut ExtensionRegistry,
    id: FfiBytes,
    allowed: bool,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let id = unsafe { id.to_string_lossy() };
        if let Err(error) = registry.store_user_scripts_allowed(&id, allowed) {
            eprintln!("Could not change the userScripts permission of {id}: {error}");
        }
    });
}

/// Calls `on_details` with a JSON object that describes the loaded extension, if it was loaded from a folder.
///
/// # Safety
/// `registry` and `extension` must be live, and `on_details` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_folder_extension(
    registry: &ExtensionRegistry,
    extension: &FfiExtension,
    ctx: *mut c_void,
    on_details: OnString,
) {
    abort_on_panic(|| {
        let extension = &extension.extension;
        if !registry.is_folder_copy_loaded(&extension.id) {
            return;
        }
        let details = json!({
            "id": extension.id,
            "name": extension.display_name(),
            "version": sanitize_ui_text(&extension.manifest.version, MAX_NAME_LENGTH),
            "fromFolder": true,
            "enabled": true,
            "loaded": true,
            "privateBrowsingAllowed": extension.private_browsing_allowed,
            "userScriptsAllowed": (extension.manifest.manifest_version == 3 && extension.manifest.optional_permissions.has("userScripts"))
                .then(|| extension.manifest.permissions.has("userScripts")),
            "userScriptsWarning": permission_text::USER_SCRIPTS_WARNING,
            "privateBrowsingRefused": registry.is_private_browsing_refused(&extension.id),
            "permissions": permission_text::groups_json(&permission_text::describe_permissions(&extension.manifest)),
        });
        report(ctx, on_details, &details.to_string());
    });
}

/// Runs management.getSelf(), getAll() or get() for the extension, which tell of the loaded extensions and of the
/// installed ones, with the arguments as JSON. Calls `on_result` with the result as JSON, or `on_error`.
///
/// # Safety
/// `registry` and `caller` must be live, `extensions` must point to `count` live extensions, the strings must lend their
/// bytes for the call, and the callbacks must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_management_request(
    registry: &ExtensionRegistry,
    caller: &FfiExtension,
    extensions: *const *const FfiExtension,
    count: usize,
    function: FfiBytes,
    arguments_json: FfiBytes,
    ctx: *mut c_void,
    on_result: OnString,
    on_error: OnString,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let (function, arguments_json) = unsafe { (function.to_string_lossy(), arguments_json.to_string_lossy()) };
        // SAFETY: The caller passes `count` live extensions.
        let extensions: &[*const FfiExtension] = unsafe { ak::slice_from_raw_parts(extensions, count) };
        // NB: Every extension may describe itself, as in other browsers.
        let result = if function == "getSelf" || caller.extension.manifest.permissions.has("management") {
            api::read_arguments("management", &function, &arguments_json).and_then(|arguments| {
                let loaded: Vec<management::LoadedExtension> = extensions
                    .iter()
                    // SAFETY: The caller passes live extensions.
                    .map(|extension| unsafe { &**extension })
                    .map(|extension| management::LoadedExtension {
                        extension: &extension.extension,
                        base_url: &extension.base_url,
                        options_url_path: extension.options_url_path.as_deref(),
                        is_installed: registry.is_loaded_from_installed_package(&extension.extension.id),
                    })
                    .collect();
                management::handle(
                    &caller.extension.id,
                    &function,
                    &arguments,
                    &loaded,
                    &registry.installed(),
                )
            })
        } else {
            Err("The extension does not have the management permission".to_owned())
        };
        match result {
            Ok(value) => report(ctx, on_result, &value.to_string()),
            Err(error) => report(ctx, on_error, &error),
        }
    });
}

/// # Safety
/// `registry` must be live, `id` must lend its bytes for the call, and the callbacks must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_set_installed_enabled(
    registry: &mut ExtensionRegistry,
    id: FfiBytes,
    enabled: bool,
    ctx: *mut c_void,
    on_error: OnString,
    on_detail: OnString,
) -> FfiInstalledChange {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let id = unsafe { id.to_string_lossy() };
        match registry.set_installed_enabled(&id, enabled) {
            Ok(change) => change.into(),
            Err(error) => {
                report_install_error(ctx, on_error, on_detail, &error);
                FfiInstalledChange::Failed
            }
        }
    })
}

/// # Safety
/// `registry` must be live, `id` must lend its bytes for the call, and `on_error` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_set_private_browsing_allowed(
    registry: &mut ExtensionRegistry,
    id: FfiBytes,
    allowed: bool,
    ctx: *mut c_void,
    on_error: OnString,
) -> FfiInstalledChange {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let id = unsafe { id.to_string_lossy() };
        change_or_report(registry.set_private_browsing_allowed(&id, allowed), ctx, on_error)
    })
}

/// # Safety
/// `registry` must be live, `id` must lend its bytes for the call, and `on_error` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_set_installed_private_browsing_allowed(
    registry: &mut ExtensionRegistry,
    id: FfiBytes,
    allowed: bool,
    ctx: *mut c_void,
    on_error: OnString,
) -> FfiInstalledChange {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let id = unsafe { id.to_string_lossy() };
        change_or_report(
            registry.set_installed_private_browsing_allowed(&id, allowed),
            ctx,
            on_error,
        )
    })
}

/// # Safety
/// `registry` must be live, `id` must lend its bytes for the call, and `on_error` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_remove_installed(
    registry: &mut ExtensionRegistry,
    id: FfiBytes,
    ctx: *mut c_void,
    on_error: OnString,
) -> FfiInstalledChange {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let id = unsafe { id.to_string_lossy() };
        change_or_report(registry.remove_installed(&id), ctx, on_error)
    })
}

/// # Safety
/// `registry` must be live, `id` must lend its bytes for the call, and `on_error` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_forget(
    registry: &mut ExtensionRegistry,
    id: FfiBytes,
    ctx: *mut c_void,
    on_error: OnString,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let id = unsafe { id.to_string_lossy() };
        match registry.forget(&id) {
            Ok(_) => true,
            Err(error) => {
                report(ctx, on_error, &error);
                false
            }
        }
    })
}

/// # Safety
/// The registry and the shortcut string must be live for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_reserve_shortcut(registry: &mut ExtensionRegistry, key: FfiBytes) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        registry.commands.reserve(&[&unsafe { key.to_string_lossy() }]);
    });
}

/// # Safety
/// The registry must be live and the callback must copy both strings before returning.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_shortcuts(
    registry: &ExtensionRegistry,
    ctx: *mut c_void,
    callback: unsafe extern "C" fn(*mut c_void, FfiBytes, FfiBytes),
) {
    abort_on_panic(|| {
        for (key, id) in registry.commands.shortcuts() {
            // SAFETY: Both strings outlive the callback.
            unsafe {
                callback(
                    ctx,
                    FfiBytes::from_slice(key.as_bytes()),
                    FfiBytes::from_slice(id.as_bytes()),
                );
            }
        }
    });
}

/// # Safety
/// The caller lends the registry and key. The callbacks copy the ID and command name before returning.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_command_target(
    registry: &ExtensionRegistry,
    key: FfiBytes,
    ctx: *mut c_void,
    on_id: OnString,
    on_name: OnString,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let key = unsafe { key.to_string_lossy() };
        let Some((id, name)) = registry.commands.target(&key) else {
            return false;
        };
        report(ctx, on_id, id);
        report(ctx, on_name, name);
        true
    })
}

/// # Safety
/// The caller lends the strings and the registry for the call. Each callback copies its string before returning.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_command_request(
    registry: &mut ExtensionRegistry,
    id: FfiBytes,
    function: FfiBytes,
    arguments: FfiBytes,
    from_settings: bool,
    ctx: *mut c_void,
    on_answer: OnString,
    on_change: OnString,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let (id, function, arguments) = unsafe {
            (
                id.to_string_lossy(),
                function.to_string_lossy(),
                arguments.to_string_lossy(),
            )
        };
        let result = api::read_arguments("commands", &function, &arguments)
            .and_then(|args| registry.commands.request(&id, &function, &args, from_settings));
        match result {
            Ok((answer, change)) => {
                report(ctx, on_answer, &answer.to_string());
                if let Some(change) = change {
                    report(ctx, on_change, &json!([change]).to_string());
                }
                true
            }
            Err(error) => {
                report(ctx, on_answer, &error);
                false
            }
        }
    })
}

/// # Safety
/// `registry` must be live, and `id` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_is_pinned_to_toolbar(
    registry: &ExtensionRegistry,
    id: FfiBytes,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let id = unsafe { id.to_string_lossy() };
        registry.is_pinned_to_toolbar(&id)
    })
}

/// # Safety
/// `registry` must be live, `id` must lend its bytes for the call, and `on_error` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_set_pinned_to_toolbar(
    registry: &mut ExtensionRegistry,
    id: FfiBytes,
    pinned: bool,
    ctx: *mut c_void,
    on_error: OnString,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let id = unsafe { id.to_string_lossy() };
        match registry.set_pinned_to_toolbar(&id, pinned) {
            Ok(()) => true,
            Err(error) => {
                report(ctx, on_error, &error);
                false
            }
        }
    })
}

/// # Safety
/// `registry` must be live, `id` and `uuid` must lend their bytes for the call, and `on_error` must be safe to call
/// with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_pin_uuid_for_testing(
    registry: &mut ExtensionRegistry,
    id: FfiBytes,
    uuid: FfiBytes,
    ctx: *mut c_void,
    on_error: OnString,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let (id, uuid) = unsafe { (id.to_string_lossy(), uuid.to_string_lossy()) };
        match registry.pin_uuid(&id, &uuid) {
            Ok(()) => true,
            Err(error) => {
                report(ctx, on_error, &error);
                false
            }
        }
    })
}

/// # Safety
/// `extension` must come from `web_extensions_registry_load()`, and not have been destroyed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_destroy(extension: *mut FfiExtension) {
    abort_on_panic(|| {
        // SAFETY: The caller passes an extension it owns.
        drop(unsafe { Box::from_raw(extension) });
    });
}

/// What C++ keeps of an extension. The strings live as long as the extension does.
#[repr(C)]
pub struct FfiExtensionInfo {
    pub id: FfiBytes,
    pub uuid: FfiBytes,
    /// The base of the extension's URLs, with the scheme of its flavor, see Extension::base_url().
    pub base_url: FfiBytes,
    pub name: FfiBytes,
    pub version: FfiBytes,
    pub content_security_policy: FfiBytes,
    pub omnibox_keyword: FfiBytes,
    pub has_background: bool,
    pub background_page_url_path: FfiBytes,
    pub has_browser_action: bool,
    pub has_page_action: bool,
    pub has_sidebar_action: bool,
    pub has_side_panel_permission: bool,
    /// The path of the extension URL of the icon that the extension's toolbar button shows, or empty if it has none.
    pub action_icon_url_path: FfiBytes,
    pub dark_theme_action_icon_url_path: FfiBytes,
    pub page_action_icon_url_path: FfiBytes,
    pub sidebar_icon_url_path: FfiBytes,
    /// The path of the extension URL of the options page, or empty if it has none.
    pub options_url_path: FfiBytes,
    pub uses_web_requests: bool,
    pub uses_request_rules: bool,
    pub uses_web_navigation: bool,
    pub is_new_to_profile: bool,
    pub was_updated: bool,
    /// The version that ran before the update, if the extension was updated.
    pub previous_version: FfiBytes,
    pub private_browsing_allowed: bool,
}

/// # Safety
/// `extension` must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_info(extension: &FfiExtension) -> FfiExtensionInfo {
    abort_on_panic(|| {
        let bytes = |string: &str| FfiBytes::from_slice(string.as_bytes());
        let inner = &extension.extension;
        FfiExtensionInfo {
            id: bytes(&inner.id),
            uuid: bytes(&inner.uuid),
            base_url: bytes(&extension.base_url),
            name: bytes(inner.display_name()),
            version: bytes(&inner.manifest.version),
            content_security_policy: bytes(inner.manifest.content_security_policy()),
            omnibox_keyword: bytes(
                inner
                    .manifest_json
                    .get("omnibox")
                    .and_then(|entry| entry.get("keyword"))
                    .and_then(Value::as_str)
                    .filter(|keyword| !keyword.contains(|c: char| c.is_whitespace() || c.is_control()))
                    .unwrap_or_default(),
            ),
            has_background: extension.background_page_url_path.is_some(),
            background_page_url_path: bytes(extension.background_page_url_path.as_deref().unwrap_or("")),
            has_browser_action: inner.manifest.browser_action.is_some(),
            has_page_action: inner.manifest.page_action.is_some(),
            has_sidebar_action: inner.manifest.sidebar_action.is_some(),
            has_side_panel_permission: inner.manifest.permissions.has("sidePanel"),
            action_icon_url_path: bytes(extension.action_icon_url_path.as_deref().unwrap_or("")),
            dark_theme_action_icon_url_path: bytes(extension.dark_theme_action_icon_url_path.as_deref().unwrap_or("")),
            page_action_icon_url_path: bytes(extension.page_action_icon_url_path.as_deref().unwrap_or("")),
            sidebar_icon_url_path: bytes(extension.sidebar_icon_url_path.as_deref().unwrap_or("")),
            options_url_path: bytes(extension.options_url_path.as_deref().unwrap_or("")),
            uses_web_requests: extension.web_requests.is_some(),
            uses_request_rules: extension.rules.is_some(),
            uses_web_navigation: extension.web_navigation.is_some(),
            is_new_to_profile: inner.is_new_to_profile,
            was_updated: inner.previous_version.is_some(),
            previous_version: bytes(inner.previous_version.as_deref().unwrap_or("")),
            private_browsing_allowed: inner.private_browsing_allowed,
        }
    })
}

/// The path has its query and fragment. See popup.rs.
///
/// # Safety
/// `extension` must be live, and the callbacks must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_popup_url_path(
    extension: &FfiExtension,
    page_action: bool,
    ctx: *mut c_void,
    on_path: OnString,
    on_error: OnString,
) -> bool {
    abort_on_panic(|| match popup::popup_url_path(&extension.extension, page_action) {
        Ok(path) => {
            report(ctx, on_path, &path);
            true
        }
        Err(error) => {
            report(ctx, on_error, &error.to_string());
            false
        }
    })
}

/// # Safety
/// `extension` must be live, and `on_warning` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_for_each_warning(
    extension: &FfiExtension,
    ctx: *mut c_void,
    on_warning: OnString,
) {
    abort_on_panic(|| {
        if !extension.extension.signed {
            report(
                ctx,
                on_warning,
                "This extension is unsigned. Only load it if you trust its source.",
            );
        }
        let manifest = &extension.extension.manifest;
        if let Some(error) = &manifest.content_security_policy_error {
            report(
                ctx,
                on_warning,
                &terminal_text(&format!("content_security_policy is not used: {error}")),
            );
        }
        for warning in &manifest.warnings {
            report(ctx, on_warning, &terminal_text(warning));
        }
    });
}

/// What reads a file of an extension, on any thread. See FileReader.
pub struct FfiFileReader {
    reader: FileReader,
}

type OnLocatedResource = unsafe extern "C" fn(
    ctx: *mut c_void,
    file_reader: *mut FfiFileReader,
    contents: FfiBytes,
    relative_path: FfiBytes,
);

/// Who asks for a file of an extension that is not its own. See web_accessible_resources::Requester.
#[repr(C)]
pub struct FfiResourceRequester {
    /// The serialized origin of the document or worker that asks, as "https://example.com" or "null" for an opaque
    /// origin, which is empty if the browser does not know which one does.
    pub origin: FfiBytes,
    /// The ID of the extension whose origin that is, which is empty if it is no extension's.
    pub extension_id: FfiBytes,
}

fn resource_requester(origin: &str, extension_id: Option<String>) -> Requester {
    match origin {
        "" => Requester::Unknown,
        "null" => Requester::OpaqueOrigin,
        origin => match parse_url(origin) {
            Some(url) => Requester::Origin { url, extension_id },
            None => Requester::Unknown,
        },
    }
}

/// Calls `on_located` with a reader of the file, which the callee owns, or with the contents of a resource that the
/// browser makes and a null reader. Returns false if there is no file that the access allows.
///
/// # Safety
/// `extension` must be live, `url_path` and the strings of `requester` must lend their bytes for the call, and
/// `on_located` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_locate_resource(
    extension: &FfiExtension,
    url_path: FfiBytes,
    access: ResourceAccess,
    requester: &FfiResourceRequester,
    ctx: *mut c_void,
    on_located: OnLocatedResource,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let url_path = unsafe { url_path.to_string_lossy() };
        // SAFETY: The caller lends the bytes.
        let (origin, extension_id) = unsafe {
            (
                requester.origin.to_string_lossy(),
                requester.extension_id.to_string_lossy(),
            )
        };
        let requester = resource_requester(&origin, (!extension_id.is_empty()).then_some(extension_id));
        let Ok(located) = extension.extension.locate_resource_for(&url_path, access, &requester) else {
            return false;
        };
        let (file_reader, contents): (*mut FfiFileReader, &[u8]) = match located.source {
            ResourceSource::File(reader) => (Box::into_raw(Box::new(FfiFileReader { reader })), &[]),
            ResourceSource::Contents(ref contents) => (std::ptr::null_mut(), contents),
        };
        // SAFETY: The caller passes a callback for `ctx`.
        unsafe {
            on_located(
                ctx,
                file_reader,
                FfiBytes::from_slice(contents),
                FfiBytes::from_slice(located.relative_path.as_bytes()),
            );
        }
        true
    })
}

/// Returns false if the file is longer than `max_length`. Any thread may call this.
///
/// # Safety
/// `file_reader` must be live, and `on_contents` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_file_reader_read(
    file_reader: &FfiFileReader,
    max_length: u64,
    ctx: *mut c_void,
    on_contents: OnString,
) -> bool {
    abort_on_panic(|| match file_reader.reader.read_at_most(max_length) {
        Ok(contents) => {
            report_bytes(ctx, on_contents, &contents);
            true
        }
        Err(_) => false,
    })
}

/// # Safety
/// `file_reader` must come from web_extensions_extension_locate_resource(), and not have been destroyed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_file_reader_destroy(file_reader: *mut FfiFileReader) {
    abort_on_panic(|| {
        // SAFETY: The caller passes a reader it owns.
        drop(unsafe { Box::from_raw(file_reader) });
    });
}

/// # Safety
/// `extension` must be live, the strings must lend their bytes for the call, and `on_bootstrap` must be safe to call
/// with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_api_bootstrap(
    extension: &FfiExtension,
    browser_name: FfiBytes,
    browser_version: FfiBytes,
    build_id: FfiBytes,
    incognito: bool,
    ctx: *mut c_void,
    on_bootstrap: OnString,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let (name, version, build_id) = unsafe {
            (
                browser_name.to_string_lossy(),
                browser_version.to_string_lossy(),
                build_id.to_string_lossy(),
            )
        };
        let browser = api::BrowserInfo {
            name: &name,
            version: &version,
            build_id: &build_id,
        };
        report(
            ctx,
            on_bootstrap,
            &api::bootstrap(&extension.extension, &extension.base_url, &browser, incognito),
        );
    });
}

/// # Safety
/// The strings must lend their bytes for the call, and `on_error` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_check_api_request(
    namespace: FfiBytes,
    function: FfiBytes,
    arguments_length: usize,
    ctx: *mut c_void,
    on_error: OnString,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let (namespace, function) = unsafe { (namespace.to_string_lossy(), function.to_string_lossy()) };
        match api::check_request(&namespace, &function, arguments_length) {
            Ok(()) => true,
            Err(error) => {
                report(ctx, on_error, &error);
                false
            }
        }
    })
}

/// The process of the pages of the extension is gone, with all of them, as after a crash. The menu items go, as after a
/// reload, but those of a background page that is not persistent outlive it, as in other browsers. Such pages give
/// every item an ID, while the other pages may have items with IDs that the process made, and that a new process
/// makes again.
///
/// # Safety
/// `extension` must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_pages_process_lost(extension: &mut FfiExtension) {
    abort_on_panic(|| {
        use super::manifest::Background;
        let manifest = &extension.extension.manifest;
        let keeps_items = match manifest.background {
            Some(Background::Page { persistent, .. } | Background::Scripts { persistent, .. }) => {
                manifest.manifest_version != 2 || !persistent
            }
            None => false,
        };
        if !keeps_items && let Some(menus) = &mut extension.menus {
            menus.clear();
        }
    });
}

/// 0 if an alarm is due now, or -1 if the extension has no alarm.
///
/// # Safety
/// `extension` must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_milliseconds_until_next_alarm(extension: &FfiExtension) -> i64 {
    abort_on_panic(|| {
        let Some(scheduled_time) = extension.alarms.as_ref().and_then(ExtensionAlarms::next_scheduled_time) else {
            return -1;
        };
        // NB: The cast saturates, and the time is never NaN.
        (scheduled_time - alarms::now()).ceil().max(0.0) as i64
    })
}

/// # Safety
/// `extension` must be live, and `on_alarm` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_take_due_alarms(
    extension: &mut FfiExtension,
    ctx: *mut c_void,
    on_alarm: OnString,
) {
    abort_on_panic(|| {
        let Some(extension_alarms) = extension.alarms.as_mut() else {
            return;
        };
        for alarm in extension_alarms.take_due(alarms::now()) {
            report(ctx, on_alarm, &serde_json::Value::Array(vec![alarm]).to_string());
        }
    });
}

/// What C++ does for a request of an extension page, which it gets with the JSON or the message, see api::Answer.
#[repr(u8)]
pub enum FfiAnswerKind {
    Result,
    Error,
    DeliverMessage,
    StorageChanged,
    Connect,
    PostPortMessage,
    DisconnectPort,
    Reload,
    ResolveHost,
    DetectLanguage,
    RemoveBrowsingData,
    Notification,
    Omnibox,
    LaunchWebAuthFlow,
    RequestPermissions,
    RemovePermissions,
    ConnectNative,
}

/// # Safety
/// `extension` must be live and `area` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_storage_area_is_open_to_content_scripts(
    extension: &FfiExtension,
    area: FfiBytes,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let area = unsafe { area.to_string_lossy() };
        match (&extension.storage, storage::AreaName::parse(&area)) {
            (Some(storage), Some(area)) => {
                storage.access_level(area) == storage::AccessLevel::TrustedAndUntrustedContexts
            }
            _ => false,
        }
    })
}

/// The longest JSON of a context menu that the Hub describes, whose URLs may be long data: URLs.
const MAX_MENU_CONTEXT_LENGTH: usize = api::MAX_ARGUMENTS_LENGTH;

/// Reads the JSON of a context menu that the Hub describes: the URL of the page, and if they are there, the URL of the
/// link, the URL and the type of the media, the selected text, whether the menu is for an editable field, and the URL
/// and the ID of the frame of the document that the menu is for, if that is not the page. It also
/// has "documentUrls", the URLs of the documents that the link, the media and the selected text may come from, and
/// "tabId", the ID of the tab of the menu.
fn menu_context<'a>(json: &'a Value, extension: &FfiExtension) -> Option<MenuContext<'a>> {
    let string = |key: &str| json.get(key).and_then(Value::as_str);
    // Only the extension that owns the document gets its URL when it overrides the context.
    let original_view_url = string("originalViewUrl").filter(|url| url.starts_with(&extension.base_url));
    if let Some(id) = string("bookmarkId") {
        return Some(MenuContext {
            location: MenuLocation::Bookmark(id),
            view_type: string("viewType"),
            original_view_url,
            ..Default::default()
        });
    }
    Some(MenuContext {
        location: match string("location") {
            Some("button") => MenuLocation::Button,
            Some("page_action") => MenuLocation::PageAction,
            Some("tab") => MenuLocation::Tab,
            Some("tools") => MenuLocation::Tools,
            _ => MenuLocation::Page,
        },
        view_type: string("viewType"),
        original_view_url,
        page_url: string("pageUrl")?,
        frame_url: string("frameUrl"),
        frame_id: json.get("frameId").and_then(Value::as_u64).unwrap_or(0),
        target_element_id: json
            .get("targetElementId")
            .and_then(Value::as_u64)
            .filter(|_| extension.extension.manifest.permissions.has("menus")),
        link_url: string("linkUrl"),
        link_text: string("linkText"),
        src_url: string("srcUrl"),
        media_type: string("mediaType").filter(|media_type| ["image", "video", "audio"].contains(media_type)),
        selection_text: string("selectionText"),
        editable: json.get("editable").and_then(Value::as_bool).unwrap_or(false),
    })
}

fn offers_items_in(extension: &FfiExtension, context: &MenuContext) -> bool {
    match context.location {
        MenuLocation::Bookmark(_) => extension.extension.manifest.permissions.has("bookmarks"),
        MenuLocation::Page => offers_items_on(extension, context.page_url),
        MenuLocation::PageAction => extension.page_action.is_some(),
        MenuLocation::Button | MenuLocation::Tab | MenuLocation::Tools => true,
    }
}

/// Whether a context menu of the page offers the items of the extension: one of an ordinary page, or of the extension's
/// own pages. Pages of the browser and of other extensions show none.
fn offers_items_on(extension: &FfiExtension, page_url: &str) -> bool {
    if page_url.starts_with(&extension.base_url) {
        return true;
    }
    parse_url(page_url).is_some_and(|url| match url.scheme() {
        "http" | "https" | "file" | "data" | "blob" => true,
        "about" => url.as_str() == "about:blank",
        _ => false,
    })
}

/// What the extension may learn of a context menu, from the JSON of the menu, see menu_context(): the URL of the page
/// with host access to it, and what the documents of the menu hold, its link, media and selected text, with host access
/// to each document that it may come from. The Hub found those from the processes that sent what the menu is for, so
/// that a document of another site in a frame of the page tells nothing to an extension that may see only the page.
/// A click on an extension's item can grant activeTab for the top-level origin. Opening another menu
/// with that grant does not give the extension access to the contents of other origins in the tab.
// NB: A click on an item with URL patterns still tells that the page matched them, which is less than the URL that other
//     browsers tell.
fn access_to_menu(extension: &FfiExtension, json: &Value, context: &MenuContext) -> PageAccess {
    if matches!(context.location, MenuLocation::Bookmark(_)) {
        return PageAccess::default();
    }
    let tab_id = json.get("tabId").and_then(Value::as_u64);
    let document_urls = json.get("documentUrls").and_then(Value::as_array);
    PageAccess {
        page: extension.tabs.sees_page(context.page_url, tab_id),
        active_tab: tab_id.is_some_and(|tab_id| extension.tabs.has_active_tab(tab_id, context.page_url)),
        documents: document_urls.is_some_and(|urls| {
            !urls.is_empty()
                && urls
                    .iter()
                    .all(|url| url.as_str().is_some_and(|url| extension.tabs.sees_page(url, tab_id)))
        }),
    }
}

/// Calls `on_items` with the JSON of the items that a context menu of a page shows, see menus::shown_items(), for the
/// JSON of the menu, see menu_context(). An extension without the permission has none, and no page of the browser or of
/// another extension shows any, see offers_items_on().
/// Also reports the JSON of the event that the extension sees when the menu opens.
///
/// # Safety
/// `extension` must be live, the bytes must be lent for the call, and both callbacks must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_menu_items(
    extension: &FfiExtension,
    context_json: FfiBytes,
    ctx: *mut c_void,
    on_items: OnString,
    on_shown: OnString,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let context_json = unsafe { context_json.to_string_lossy() };
        let items = (context_json.len() <= MAX_MENU_CONTEXT_LENGTH)
            .then(|| serde_json::from_str::<Value>(&context_json).ok())
            .flatten()
            .and_then(|json| {
                let menus = extension.menus.as_ref()?;
                let context = menu_context(&json, extension)?;
                if !offers_items_in(extension, &context) {
                    return None;
                }
                let items = menus.shown_items(&context);
                let info = menus.shown_info(&context, &items, access_to_menu(extension, &json, &context));
                report(ctx, on_shown, &info.to_string());
                Some(items)
            })
            .unwrap_or_else(|| Value::Array(Vec::new()));
        report(ctx, on_items, &items.to_string());
    });
}

/// The user clicked the item with the ID, as JSON, in a context menu, see web_extensions_extension_menu_items(). Calls
/// `on_info` if the item is still there for the menu. The JSON list contains the OnClickData of menus.onClicked,
/// the document whose onclick runs (the two parts of its ID or null), and the action command or null.
/// The tab shows the page with `tab_url` now.
///
/// # Safety
/// `extension` must be live, the bytes must be lent for the call, and `on_info` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_menu_click(
    extension: &mut FfiExtension,
    item_id_json: FfiBytes,
    context_json: FfiBytes,
    tab_url: FfiBytes,
    ctx: *mut c_void,
    on_info: OnString,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let (item_id_json, context_json, tab_url) = unsafe {
            (
                item_id_json.to_string_lossy(),
                context_json.to_string_lossy(),
                tab_url.to_string_lossy(),
            )
        };
        if context_json.len() > MAX_MENU_CONTEXT_LENGTH || item_id_json.len() > MAX_MENU_CONTEXT_LENGTH {
            return;
        }
        let (Ok(item_id), Ok(json)) = (
            serde_json::from_str::<Value>(&item_id_json),
            serde_json::from_str::<Value>(&context_json),
        ) else {
            return;
        };
        let Some(context) = menu_context(&json, extension) else {
            return;
        };
        if !offers_items_in(extension, &context) {
            return;
        }
        if !extension
            .menus
            .as_ref()
            .is_some_and(|menus| menus.can_click(&item_id, &context))
        {
            return;
        }
        // NB: As in other browsers, a click that counts is a user action on the extension for the tab, but only for the
        //     page that the menu was shown for, if the tab still shows a page of its origin.
        //     An extension's own document choosing a tab for the menu cannot confer this grant.
        if let Some(tab_id) = json.get("tabId").and_then(Value::as_u64)
            && json.get("originalViewUrl").is_none()
            && web_origin(&tab_url).is_some_and(|origin| web_origin(context.page_url) == Some(origin))
        {
            extension.grant_active_tab(tab_id, context.page_url);
        }
        let access = access_to_menu(extension, &json, &context);
        let Some(menus) = extension.menus.as_mut() else {
            return;
        };
        let Some(info) = menus.click(&item_id, &context, access) else {
            return;
        };
        let onclick_document = menus.onclick_document(&item_id);
        report(
            ctx,
            on_info,
            &json!([info, onclick_document, menus.command(&item_id)]).to_string(),
        );
    });
}

/// Gives `on_site` the serialized site of the URL, as the cookie jar partitions by it, if it has one.
pub type SiteOf = unsafe extern "C" fn(url: FfiBytes, ctx: *mut c_void, on_site: OnString);

/// The site of the URL, as `site_of` gives it.
fn site_by(site_of: SiteOf, url: &str) -> Option<String> {
    unsafe extern "C" fn on_site(ctx: *mut c_void, site: FfiBytes) {
        // SAFETY: `ctx` is the Option below, and the callback lends the bytes.
        unsafe { *ctx.cast::<Option<String>>() = Some(site.to_string_lossy()) };
    }
    let mut site = None;
    // SAFETY: The URL and the Option outlive the call.
    unsafe { site_of(FfiBytes::from_slice(url.as_bytes()), (&raw mut site).cast(), on_site) };
    site
}

/// Whether a request to the URL goes over a connection that the cookie jar counts as secure.
pub type IsSecureUrl = unsafe extern "C" fn(url: FfiBytes) -> bool;

/// Whether the host gets the cookies of the domain that are not host-only.
pub type CookieDomainMatches = unsafe extern "C" fn(host: FfiBytes, domain: FfiBytes) -> bool;

/// Whether the host gets the cookies of the domain, as `domain_matches` tells.
fn domain_matches_by(domain_matches: CookieDomainMatches, host: &str, domain: &str) -> bool {
    // SAFETY: The callback is safe to call, and the strings outlive the call.
    unsafe {
        domain_matches(
            FfiBytes::from_slice(host.as_bytes()),
            FfiBytes::from_slice(domain.as_bytes()),
        )
    }
}

/// What the Hub does for a call of the cookies API, see cookies::Outcome.
#[repr(u8)]
pub enum FfiCookiesAnswerKind {
    /// The call resolves with the JSON.
    Result,
    /// The call rejects with the message.
    Error,
    /// The Hub sets the cookie of the JSON of cookies::CookieToSet::to_json(), then answers with
    /// web_extensions_extension_cookies_set_result().
    Set,
    /// The Hub removes the cookie of the JSON of `cookie`, and the call resolves with the JSON.
    Remove,
}

/// Runs the function of the cookies API with the arguments, a JSON array, on the cookies of the jars, a JSON list of
/// what cookies::JarCookie::from_json() reads. `tab_ids` are the tabs of the default store, and `private_tab_ids` those
/// of the private one if `has_private_store`, see cookies::Stores. Calls `on_answer` with what the Hub does, a JSON value
/// or an error, and for a cookie to set or remove, its JSON.
///
/// # Safety
/// `extension` must be live, the bytes and the IDs must be lent for the call, and `site_of`, `is_secure`, `domain_matches`
/// and `on_answer` must be safe to call, `on_answer` with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_cookies_request(
    extension: &FfiExtension,
    function: FfiBytes,
    arguments_json: FfiBytes,
    cookies_json: FfiBytes,
    tab_ids: *const u64,
    tab_count: usize,
    has_private_store: bool,
    private_tab_ids: *const u64,
    private_tab_count: usize,
    caller_is_private: bool,
    site_of: SiteOf,
    is_secure: IsSecureUrl,
    domain_matches: CookieDomainMatches,
    ctx: *mut c_void,
    on_answer: unsafe extern "C" fn(ctx: *mut c_void, kind: FfiCookiesAnswerKind, value: FfiBytes, cookie: FfiBytes),
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes and the IDs.
        let (function, arguments_json, cookies_json, tab_ids, private_tab_ids) = unsafe {
            (
                function.to_string_lossy(),
                arguments_json.to_string_lossy(),
                cookies_json.to_string_lossy(),
                ak::slice_from_raw_parts(tab_ids, tab_count),
                ak::slice_from_raw_parts(private_tab_ids, private_tab_count),
            )
        };
        let now = alarms::now();
        let outcome = match (
            &extension.cookies,
            api::read_arguments("cookies", &function, &arguments_json),
        ) {
            (None, _) => Err("The extension does not have the cookies permission".to_owned()),
            (_, Err(error)) => Err(error),
            (Some(access), Ok(arguments)) => cookies::handle(
                access,
                &function,
                &arguments,
                &JarCookie::list_from_json(&cookies_json, now),
                &cookies::Stores {
                    tab_ids,
                    private_tab_ids: has_private_store.then_some(private_tab_ids),
                    caller_is_private,
                },
                now,
                &JarRules {
                    site_of: &|url| site_by(site_of, url),
                    // SAFETY: The caller passes a callback that is safe to call, and the URL outlives the call.
                    is_secure: &|url| unsafe { is_secure(FfiBytes::from_slice(url.as_bytes())) },
                    domain_matches: &|host, domain| domain_matches_by(domain_matches, host, domain),
                },
            ),
        };
        let (kind, value, cookie) = match outcome {
            Ok(Outcome::Result(value)) => (FfiCookiesAnswerKind::Result, value.to_string(), String::new()),
            Ok(Outcome::Set(cookie)) => (FfiCookiesAnswerKind::Set, String::new(), cookie.to_json().to_string()),
            Ok(Outcome::Remove { cookie, result }) => (
                FfiCookiesAnswerKind::Remove,
                result.to_string(),
                cookie.key_json().to_string(),
            ),
            Err(error) => (FfiCookiesAnswerKind::Error, error, String::new()),
        };
        // SAFETY: The caller passes a callback for `ctx`.
        unsafe {
            on_answer(
                ctx,
                kind,
                FfiBytes::from_slice(value.as_bytes()),
                FfiBytes::from_slice(cookie.as_bytes()),
            );
        };
    });
}

/// The answer to cookies.set() once the Hub set the cookie of the JSON that web_extensions_extension_cookies_request()
/// gave, with the cookie that the jar kept, as JSON that cookies::JarCookie::from_json() reads, or empty if the jar
/// refused it: calls `on_answer` with the JSON of the result, or an error.
///
/// # Safety
/// `extension` must be live, the bytes must be lent for the call, and `is_secure`, `domain_matches` and `on_answer` must
/// be safe to call, `on_answer` with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_cookies_set_result(
    extension: &FfiExtension,
    cookie_json: FfiBytes,
    stored_json: FfiBytes,
    is_secure: IsSecureUrl,
    domain_matches: CookieDomainMatches,
    ctx: *mut c_void,
    on_answer: unsafe extern "C" fn(ctx: *mut c_void, is_error: bool, string: FfiBytes),
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let (cookie_json, stored_json) = unsafe { (cookie_json.to_string_lossy(), stored_json.to_string_lossy()) };
        let stored = serde_json::from_str::<Value>(&stored_json)
            .ok()
            .as_ref()
            .and_then(JarCookie::from_json);
        let rules = JarRules {
            site_of: &|_| None,
            // SAFETY: The caller passes a callback that is safe to call, and the URL outlives the call.
            is_secure: &|url| unsafe { is_secure(FfiBytes::from_slice(url.as_bytes())) },
            domain_matches: &|host, domain| domain_matches_by(domain_matches, host, domain),
        };
        let answer = match (&extension.cookies, CookieToSet::from_json(&cookie_json)) {
            (Some(access), Some(cookie)) => {
                cookies::set_result(access, &cookie, stored.as_ref(), alarms::now(), &rules)
                    .map(|value| value.to_string())
            }
            _ => Err("The cookie could not be set".to_owned()),
        };
        let (Ok(string) | Err(string)) = &answer;
        // SAFETY: The caller passes a callback for `ctx`.
        unsafe { on_answer(ctx, answer.is_err(), FfiBytes::from_slice(string.as_bytes())) };
    });
}

/// What the Hub does for a call of the downloads API, see downloads::Outcome.
#[repr(u8)]
pub enum FfiDownloadsAnswerKind {
    /// The call resolves with the JSON.
    Result,
    /// The call rejects with the message.
    Error,
    /// The Hub starts the download of the JSON `{ "url", "filename" }`, the file name being null to name the file
    /// after the URL, and the call resolves with its ID.
    Start,
    Pause,
    Resume,
    /// The Hub cancels the download of the JSON ID, and the call resolves.
    Cancel,
    /// The Hub forgets the downloads of the JSON list of IDs, and the call resolves with it.
    Erase,
}

/// Runs the function of the downloads API with the arguments, a JSON array. `exists` says whether the file at the path
/// is still there. Calls `on_answer` with what the Hub does, and whether the user picks where the file goes.
///
/// # Safety
/// `extension` must be live, the bytes must be lent for the call, and `exists` and `on_answer` must be safe to call
/// with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_downloads_request(
    extension: &mut FfiExtension,
    function: FfiBytes,
    arguments_json: FfiBytes,
    ctx: *mut c_void,
    exists: unsafe extern "C" fn(ctx: *mut c_void, filename: FfiBytes) -> bool,
    on_answer: unsafe extern "C" fn(ctx: *mut c_void, kind: FfiDownloadsAnswerKind, value: FfiBytes, save_as: bool),
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let (function, arguments_json) = unsafe { (function.to_string_lossy(), arguments_json.to_string_lossy()) };
        let outcome = if extension.extension.manifest.permissions.has("downloads") {
            api::read_arguments("downloads", &function, &arguments_json).and_then(|arguments| {
                extension.downloads.handle(&function, &arguments, &|item| {
                    // SAFETY: The caller passes a callback for `ctx`, and the name outlives the call.
                    unsafe { exists(ctx, FfiBytes::from_slice(item.filename.as_bytes())) }
                })
            })
        } else {
            Err("The extension does not have the downloads permission".to_owned())
        };
        let (kind, value, save_as) = match outcome {
            Ok(downloads::Outcome::Result(value)) => (FfiDownloadsAnswerKind::Result, value.to_string(), false),
            Ok(downloads::Outcome::Start(request)) => (
                FfiDownloadsAnswerKind::Start,
                serde_json::json!({
                    "url": request.url,
                    "filename": request.filename,
                    "incognito": request.incognito,
                    "allowHttpErrors": request.allow_http_errors,
                })
                .to_string(),
                request.save_as,
            ),
            Ok(downloads::Outcome::Pause(id)) => (FfiDownloadsAnswerKind::Pause, id.to_string(), false),
            Ok(downloads::Outcome::Resume(id)) => (FfiDownloadsAnswerKind::Resume, id.to_string(), false),
            Ok(downloads::Outcome::Cancel(id)) => (FfiDownloadsAnswerKind::Cancel, id.to_string(), false),
            Ok(downloads::Outcome::Erase(ids)) => (FfiDownloadsAnswerKind::Erase, Value::from(ids).to_string(), false),
            Err(error) => (FfiDownloadsAnswerKind::Error, error, false),
        };
        // SAFETY: The caller passes a callback for `ctx`.
        unsafe { on_answer(ctx, kind, FfiBytes::from_slice(value.as_bytes()), save_as) };
    });
}

/// The extension started the download with the ID, which the Hub writes to `filename`, of `total_bytes` bytes, or of
/// an unknown size if it is negative. Calls `on_json` with the JSON of the item, for downloads.onCreated, and
/// `on_evicted` with the ID of each download that the extension no longer keeps.
///
/// # Safety
/// `extension` must be live, the bytes must be lent for the call, and `on_json` and `on_evicted` must be safe to call
/// with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_downloads_created(
    extension: &mut FfiExtension,
    id: u64,
    url: FfiBytes,
    filename: FfiBytes,
    mime_type: FfiBytes,
    total_bytes: i64,
    private_session: u64,
    ctx: *mut c_void,
    on_json: OnString,
    on_evicted: unsafe extern "C" fn(ctx: *mut c_void, id: u64),
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let (url, filename, mime_type) = unsafe {
            (
                url.to_string_lossy(),
                filename.to_string_lossy(),
                mime_type.to_string_lossy(),
            )
        };
        let total_bytes = u64::try_from(total_bytes).ok();
        let private_session = (private_session != 0).then_some(private_session);
        let (item, evicted) = extension.downloads.created(
            id,
            &url,
            &filename,
            &mime_type,
            total_bytes,
            private_session,
            alarms::now(),
        );
        report(ctx, on_json, &item.to_string());
        for id in evicted {
            // SAFETY: The caller passes a callback for `ctx`.
            unsafe { on_evicted(ctx, id) };
        }
    });
}

/// The state of a download, as the Hub tells it to web_extensions_extension_downloads_changed().
#[repr(u8)]
pub enum FfiDownloadState {
    InProgress,
    Paused,
    Interrupted,
    Complete,
}

/// The download with the ID is in the state now, with the error if it is interrupted. Calls `on_json` with the JSON of
/// the delta for downloads.onChanged, if anything it tells of changed, and returns whether the extension has the
/// download.
///
/// # Safety
/// `extension` must be live, the bytes must be lent for the call, and `on_json` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn web_extensions_extension_downloads_changed(
    extension: &mut FfiExtension,
    id: u64,
    state: FfiDownloadState,
    error: FfiBytes,
    filename: FfiBytes,
    mime_type: FfiBytes,
    redirected_url: FfiBytes,
    bytes_received: u64,
    total_bytes: i64,
    ctx: *mut c_void,
    on_json: OnString,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let (error, filename, mime_type, redirected_url) = unsafe {
            (
                error.to_string_lossy(),
                filename.to_string_lossy(),
                mime_type.to_string_lossy(),
                redirected_url.to_string_lossy(),
            )
        };
        if extension.downloads.item(id).is_none() {
            return false;
        }
        let (state, paused) = match state {
            FfiDownloadState::InProgress => (downloads::State::InProgress, false),
            FfiDownloadState::Paused => (downloads::State::InProgress, true),
            FfiDownloadState::Interrupted => (downloads::State::Interrupted, false),
            FfiDownloadState::Complete => (downloads::State::Complete, false),
        };
        let error = (!error.is_empty()).then_some(error.as_str());
        let total_bytes = u64::try_from(total_bytes).ok();
        let progress = downloads::Progress {
            state,
            paused,
            error,
            filename: &filename,
            bytes_received,
            mime_type: &mime_type,
            redirected_url: (!redirected_url.is_empty()).then_some(redirected_url.as_str()),
            total_bytes,
        };
        if let Some(delta) = extension.downloads.changed(id, &progress, alarms::now()) {
            report(ctx, on_json, &delta.to_string());
        }
        true
    })
}

/// Forgets the download with the ID, and returns whether the extension had it.
///
/// # Safety
/// `extension` must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_downloads_erase(extension: &mut FfiExtension, id: u64) -> bool {
    abort_on_panic(|| extension.downloads.erase(id))
}

/// The private session with the ID ended: forgets its downloads, and calls `on_id` with the ID of each.
///
/// # Safety
/// `extension` must be live, and `on_id` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_downloads_forget_private(
    extension: &mut FfiExtension,
    private_session: u64,
    ctx: *mut c_void,
    on_id: unsafe extern "C" fn(ctx: *mut c_void, id: u64),
) {
    abort_on_panic(|| {
        for id in extension.downloads.forget_private(private_session) {
            // SAFETY: The caller passes a callback for `ctx`.
            unsafe { on_id(ctx, id) };
        }
    });
}

/// The save dialog of a download() with saveAs closed. Returns whether the download may start.
///
/// # Safety
/// `extension` must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_downloads_save_as_ended(extension: &mut FfiExtension) -> bool {
    abort_on_panic(|| extension.downloads.save_as_ended())
}

/// The version of the manifest of the extension.
///
/// # Safety
/// `extension` must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_manifest_version(extension: &FfiExtension) -> u64 {
    extension.extension.manifest.manifest_version
}

/// Whether the extension has the cookies permission, which it needs to hear of changes of cookies.
///
/// # Safety
/// `extension` must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_has_cookie_access(extension: &FfiExtension) -> bool {
    extension.cookies.is_some()
}

/// A cookie of the jar, as JSON that cookies::JarCookie::from_json() reads, changed: it was removed, or added, for the
/// cause, one of those of cookies.onChanged. Calls `on_event` with the JSON of the arguments of the event, if the
/// extension sees the cookie.
///
/// # Safety
/// `extension` must be live, the bytes must be lent for the call, and `is_secure`, `domain_matches` and `on_event` must be
/// safe to call, `on_event` with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_cookie_changed(
    extension: &FfiExtension,
    cookie_json: FfiBytes,
    removed: bool,
    cause: FfiBytes,
    is_secure: IsSecureUrl,
    domain_matches: CookieDomainMatches,
    ctx: *mut c_void,
    on_event: OnString,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let (cookie_json, cause) = unsafe { (cookie_json.to_string_lossy(), cause.to_string_lossy()) };
        let Some(access) = &extension.cookies else {
            return;
        };
        let Some(cookie) = serde_json::from_str::<Value>(&cookie_json)
            .ok()
            .as_ref()
            .and_then(JarCookie::from_json)
        else {
            return;
        };
        let rules = JarRules {
            site_of: &|_| None,
            // SAFETY: The caller passes a callback that is safe to call, and the URL outlives the call.
            is_secure: &|url| unsafe { is_secure(FfiBytes::from_slice(url.as_bytes())) },
            domain_matches: &|host, domain| domain_matches_by(domain_matches, host, domain),
        };
        if let Some(arguments) = access.changed_event(&cookie, removed, &cause, &rules) {
            report(ctx, on_event, &arguments);
        }
    });
}

/// Calls `on_setting` with each setting, as "namespace.name", whose controlling extension or value changed since the
/// last call, see browser_settings::take_changed().
///
/// # Safety
/// The settings, URL and owner ID must lend their bytes for the call, and `on_setting` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_take_changed_settings(
    settings: FfiUserSettings,
    page: FfiBytes,
    owner: FfiBytes,
    ctx: *mut c_void,
    on_setting: OnString,
) {
    abort_on_panic(|| {
        let user = browser_settings::UserSettings {
            content_blocking: settings.content_blocking,
            global_privacy_control: settings.global_privacy_control,
            // SAFETY: The caller lends the bytes of both settings.
            homepage: unsafe { settings.homepage.to_string_lossy() },
            vertical_tabs: settings.vertical_tabs,
            color_scheme: unsafe { settings.color_scheme.to_string_lossy() },
            cache_enabled: settings.cache_enabled,
        };
        for setting in browser_settings::update_user_settings(user) {
            report(ctx, on_setting, &setting);
        }
        // SAFETY: The caller lends the URL and extension ID for the call.
        let (page, owner) = unsafe { (page.to_string_lossy(), owner.to_string_lossy()) };
        if browser_settings::update_new_tab_page(page, owner) {
            report(ctx, on_setting, "browserSettings.newTabPageOverride");
        }
        for setting in browser_settings::take_changed() {
            report(ctx, on_setting, &setting);
        }
    });
}

/// Calls `on_event` with the arguments of the onChange event of the setting for the extension, if it may read it.
///
/// # Safety
/// The setting must lend its bytes for the call, and `on_event` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_setting_change_event(
    extension: &FfiExtension,
    setting: FfiBytes,
    ctx: *mut c_void,
    on_event: OnString,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let setting = unsafe { setting.to_string_lossy() };
        let permissions = &extension.extension.manifest.permissions;
        if let Some(arguments) = browser_settings::change_event(&extension.extension.id, permissions, &setting) {
            report(ctx, on_event, &arguments);
        }
    });
}

/// Whether the browser may connect and look up ahead, see browser_settings::network_prediction_enabled().
#[unsafe(no_mangle)]
pub extern "C" fn web_extensions_network_prediction_enabled() -> bool {
    abort_on_panic(browser_settings::network_prediction_enabled)
}

/// Whether WebRTC may connect without a proxy, see browser_settings::webrtc_may_bypass_proxies().
#[unsafe(no_mangle)]
pub extern "C" fn web_extensions_webrtc_may_bypass_proxies() -> bool {
    abort_on_panic(browser_settings::webrtc_may_bypass_proxies)
}

/// Calls `on_proxy` with the proxy for http URLs and the one for https URLs, and `on_excluded_host` with each entry that
/// goes without one, of the configuration that an extension set. Returns false if none did, see
/// browser_settings::proxy_configuration().
///
/// # Safety
/// The callbacks must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_proxy_configuration(
    ctx: *mut c_void,
    on_proxy: unsafe extern "C" fn(ctx: *mut c_void, is_for_https: bool, proxy: &FfiProxyInfo),
    on_excluded_host: OnString,
) -> bool {
    abort_on_panic(|| {
        let Some(configuration) = browser_settings::proxy_configuration() else {
            return false;
        };
        for (is_for_https, proxy) in [(false, &configuration.http_proxy), (true, &configuration.https_proxy)] {
            if let Some(proxy) = proxy {
                // SAFETY: The caller passes a callback for `ctx`.
                unsafe { on_proxy(ctx, is_for_https, &ffi_proxy_info(proxy, None, None)) };
            }
        }
        for entry in &configuration.no_proxy {
            report(ctx, on_excluded_host, &String::from_utf8_lossy(entry));
        }
        true
    })
}

/// Keeps the values that the loaded extensions gave settings of the browser for their next start. Returns false if they
/// could not be written.
#[unsafe(no_mangle)]
pub extern "C" fn web_extensions_registry_keep_browser_settings(registry: &mut ExtensionRegistry) -> bool {
    abort_on_panic(|| registry.keep_browser_settings().is_ok())
}

/// The settings of the browser that the privacy and browserSettings APIs tell, see browser_settings::UserSettings.
#[repr(C)]
pub struct FfiUserSettings {
    pub content_blocking: bool,
    pub global_privacy_control: bool,
    pub homepage: FfiBytes,
    pub vertical_tabs: bool,
    pub color_scheme: FfiBytes,
    pub cache_enabled: bool,
}

/// Runs a request of a page of the extension, see api::handle_request(), and calls `on_answer` with what to do.
///
/// # Safety
/// `extension` must be live, the strings must lend their bytes for the call, and `on_answer` must be safe to call with
/// `ctx`. A StorageChanged answer has no bytes if nothing changed. The port ID is that of PostPortMessage and
/// DisconnectPort, and 0 for any other answer. `is_content_script` says whether the request comes from a content script,
/// in the process of a web page, as the Hub knows from the process that sent it. `native_messaging_directories` has
/// the paths of the directories with the manifests of native messaging hosts, with a NUL after each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_handle_api_request(
    extension: &mut FfiExtension,
    document_namespace_id: u64,
    document_local_id: u64,
    is_content_script: bool,
    namespace: FfiBytes,
    function: FfiBytes,
    arguments_json: FfiBytes,
    system_languages: FfiBytes,
    native_messaging_directories: FfiBytes,
    ctx: *mut c_void,
    on_answer: unsafe extern "C" fn(ctx: *mut c_void, kind: FfiAnswerKind, port_id: u64, string: FfiBytes),
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let native_messaging_directories: Vec<_> = unsafe { native_messaging_directories.as_slice() }
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .map(path_from_bytes)
            .collect();
        // SAFETY: The caller lends the bytes.
        let (namespace, function, arguments_json, system_languages) = unsafe {
            (
                namespace.to_string_lossy(),
                function.to_string_lossy(),
                arguments_json.to_string_lossy(),
                system_languages.to_string_lossy(),
            )
        };
        let files = FilesOfExtension {
            extension: &extension.extension,
            tabs: &extension.tabs,
        };
        let context = api::Context {
            extension_id: &extension.extension.id,
            document: (document_namespace_id, document_local_id),
            is_content_script,
            storage: extension.storage.as_mut(),
            rules: extension.rules.as_mut().map(|rules| (rules, &extension.extension)),
            web_requests: extension.web_requests.as_mut(),
            alarms: extension.alarms.as_mut(),
            menus: extension.menus.as_mut(),
            web_navigation: extension.web_navigation.as_mut(),
            user_scripts: extension
                .user_scripts
                .as_mut()
                .map(|scripts| (scripts, &files as &dyn ExtensionFileSource)),
            registered_content_scripts: extension
                .registered_content_scripts
                .as_mut()
                .map(|scripts| (scripts, &files as &dyn ExtensionFileSource)),
            manifest_version: extension.extension.manifest.manifest_version,
            has_user_scripts_key: extension.extension.manifest.user_scripts.is_some(),
            permissions: &extension.extension.manifest.permissions,
            optional_permissions: &extension.extension.manifest.optional_permissions,
            granted_optional_permissions: &extension.extension.granted_optional_permissions,
            is_private_browsing_allowed: extension.extension.private_browsing_allowed,
            system_languages: &system_languages,
            uninstall_url: Some(&mut extension.uninstall_url),
            native_messaging_directories: &native_messaging_directories,
        };
        let answer = api::handle_request(context, &namespace, &function, &arguments_json);
        let (kind, port_id, string) = match answer {
            api::Answer::Result(json) => (FfiAnswerKind::Result, 0, json),
            api::Answer::Error(message) => (FfiAnswerKind::Error, 0, message),
            api::Answer::SendMessage(json) => (FfiAnswerKind::DeliverMessage, 0, json),
            api::Answer::StorageChanged(event_arguments) => {
                (FfiAnswerKind::StorageChanged, 0, event_arguments.unwrap_or_default())
            }
            api::Answer::Connect(name_json) => (FfiAnswerKind::Connect, 0, name_json),
            api::Answer::PostPortMessage { port_id, message_json } => {
                (FfiAnswerKind::PostPortMessage, port_id, message_json)
            }
            api::Answer::DisconnectPort(port_id) => (FfiAnswerKind::DisconnectPort, port_id, String::new()),
            api::Answer::Reload => (FfiAnswerKind::Reload, 0, String::new()),
            api::Answer::DetectLanguage(text) => (FfiAnswerKind::DetectLanguage, 0, text),
            api::Answer::RemoveBrowsingData(json) => (FfiAnswerKind::RemoveBrowsingData, 0, json),
            api::Answer::Notification(json) => (FfiAnswerKind::Notification, 0, json),
            api::Answer::Omnibox(text) => (FfiAnswerKind::Omnibox, 0, text),
            // NB: Each lookup that starts ends with a call of web_extensions_extension_dns_record().
            api::Answer::ResolveHost(_) if extension.pending_dns_lookups >= dns::MAX_PENDING_LOOKUPS => (
                FfiAnswerKind::Error,
                0,
                "Too many lookups of dns.resolve() wait for their answer".to_owned(),
            ),
            api::Answer::ResolveHost(host) => {
                extension.pending_dns_lookups += 1;
                (FfiAnswerKind::ResolveHost, 0, host)
            }
            api::Answer::LaunchWebAuthFlow(json) => (FfiAnswerKind::LaunchWebAuthFlow, 0, json),
            api::Answer::RequestPermissions(json) => (FfiAnswerKind::RequestPermissions, 0, json),
            api::Answer::RemovePermissions(json) => (FfiAnswerKind::RemovePermissions, 0, json),
            api::Answer::ConnectNative(json) => (FfiAnswerKind::ConnectNative, 0, json),
        };
        // SAFETY: The caller passes a callback for `ctx`.
        unsafe { on_answer(ctx, kind, port_id, FfiBytes::from_slice(string.as_bytes())) };
    });
}

/// Calls `on_url` with the URL that runtime.setUninstallURL() set, if there is one.
///
/// # Safety
/// `extension` must be live, and `on_url` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_uninstall_url(
    extension: &FfiExtension,
    ctx: *mut c_void,
    on_url: OnString,
) {
    abort_on_panic(|| {
        if let Some(url) = &extension.uninstall_url {
            report(ctx, on_url, url);
        }
    });
}

/// # Safety
/// `extension` must be live, the strings must lend their bytes for the call, and `on_answer` must be safe to call with
/// `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_dns_record(
    extension: &mut FfiExtension,
    arguments_json: FfiBytes,
    addresses: FfiBytes,
    canonical_name: FfiBytes,
    ctx: *mut c_void,
    on_answer: unsafe extern "C" fn(ctx: *mut c_void, is_error: bool, string: FfiBytes),
) {
    abort_on_panic(|| {
        extension.pending_dns_lookups = extension.pending_dns_lookups.saturating_sub(1);
        // SAFETY: The caller lends the bytes.
        let (arguments_json, addresses, canonical_name) = unsafe {
            (
                arguments_json.to_string_lossy(),
                addresses.to_string_lossy(),
                canonical_name.to_string_lossy(),
            )
        };
        let answer = dns::record(&arguments_json, &addresses, &canonical_name);
        let (Ok(string) | Err(string)) = &answer;
        // SAFETY: The caller passes a callback for `ctx`.
        unsafe { on_answer(ctx, answer.is_err(), FfiBytes::from_slice(string.as_bytes())) };
    });
}

/// A navigation, or a change of a frame's document, as the Hub describes it to webNavigation listeners.
#[repr(C)]
pub struct FfiNavigation {
    pub tab_id: u64,
    pub frame_id: u64,
    pub parent_frame_id: i64,
    pub document_id: FfiBytes,
    pub parent_document_id: FfiBytes,
    pub url: FfiBytes,
    /// Empty if the event has no transition.
    pub transition_type: FfiBytes,
    pub is_forward_back: bool,
    pub is_server_redirect: bool,
    /// Empty if the event has no error.
    pub error: FfiBytes,
    /// The tab that opened the tab, or -1 if the event does not tell of one, with the frame that opened it.
    pub source_tab_id: i64,
    pub source_frame_id: u64,
}

/// `documents` are the active documents of the extension, as pairs of the parts of their IDs; the listeners of any
/// other are forgotten.
///
/// # Safety
/// `extension` must be live, the strings must lend their bytes for the call, `documents` must point to
/// `document_count` pairs, and `on_recipient` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_web_navigation_recipients(
    extension: &mut FfiExtension,
    event: FfiBytes,
    navigation: &FfiNavigation,
    documents: *const u64,
    document_count: usize,
    ctx: *mut c_void,
    on_recipient: unsafe extern "C" fn(
        ctx: *mut c_void,
        document_namespace_id: u64,
        document_local_id: u64,
        arguments_json: FfiBytes,
    ),
) {
    abort_on_panic(|| {
        let Some(web_navigation) = extension.web_navigation.as_mut() else {
            return;
        };
        // SAFETY: The caller lends the bytes and the pairs.
        let (event, url, document_id, parent_document_id, transition_type, error, documents) = unsafe {
            (
                event.to_string_lossy(),
                navigation.url.to_string_lossy(),
                navigation.document_id.to_string_lossy(),
                navigation.parent_document_id.to_string_lossy(),
                navigation.transition_type.to_string_lossy(),
                navigation.error.to_string_lossy(),
                ak::slice_from_raw_parts(documents, document_count.saturating_mul(2)),
            )
        };
        let documents: Vec<DocumentKey> = documents
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&[namespace_id, local_id]| (namespace_id, local_id))
            .collect();
        web_navigation.retain_documents(&documents);
        let qualifiers: &[&str] = match (navigation.is_server_redirect, navigation.is_forward_back) {
            (true, true) => &["server_redirect", "forward_back"],
            (true, false) => &["server_redirect"],
            (false, true) => &["forward_back"],
            (false, false) => &[],
        };
        let info = NavigationInfo {
            tab_id: navigation.tab_id,
            frame_id: navigation.frame_id,
            parent_frame_id: navigation.parent_frame_id,
            document_id: (!document_id.is_empty()).then_some(document_id.as_str()),
            parent_document_id: (!parent_document_id.is_empty()).then_some(parent_document_id.as_str()),
            url: &url,
            transition: (!transition_type.is_empty()).then_some((transition_type.as_str(), qualifiers)),
            error: (!error.is_empty()).then_some(error.as_str()),
            source: u64::try_from(navigation.source_tab_id)
                .ok()
                .map(|source_tab_id| (source_tab_id, navigation.source_frame_id)),
        };
        for ((namespace_id, local_id), arguments_json) in web_navigation.recipients(&event, &info) {
            let arguments = FfiBytes::from_slice(arguments_json.as_bytes());
            // SAFETY: The caller passes a callback for `ctx`.
            unsafe { on_recipient(ctx, namespace_id, local_id, arguments) };
        }
    });
}

/// Whether the parser start of the document of a navigation of the tab to the URL waits for the onCommitted listeners
/// of the extension, see web_navigation::holds_parser_start(). An empty `principal_url` is none. `documents` are as for
/// web_extensions_extension_web_navigation_recipients().
///
/// # Safety
/// `extension` must be live, the URL must lend its bytes for the call, and `documents` must point to `document_count`
/// pairs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_holds_parser_start(
    extension: &mut FfiExtension,
    url: FfiBytes,
    principal_url: FfiBytes,
    tab_id: u64,
    documents: *const u64,
    document_count: usize,
) -> bool {
    abort_on_panic(|| {
        let Some(web_navigation) = extension.web_navigation.as_mut() else {
            return false;
        };
        // SAFETY: The caller lends the bytes and the pairs.
        let (url, principal_url, documents) = unsafe {
            (
                url.to_string_lossy(),
                principal_url.to_string_lossy(),
                ak::slice_from_raw_parts(documents, document_count.saturating_mul(2)),
            )
        };
        let principal_url = (!principal_url.is_empty()).then_some(principal_url.as_str());
        let documents: Vec<DocumentKey> = documents
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&[namespace_id, local_id]| (namespace_id, local_id))
            .collect();
        web_navigation.retain_documents(&documents);
        let tabs = &extension.tabs;
        // NB: A listener may inject into an about:blank or about:srcdoc document through the document that it
        //     inherits its origin from, with matchAboutBlank.
        super::web_navigation::holds_parser_start(web_navigation, &url, || {
            tabs.may_inject_into(&url, principal_url, true, Some(tab_id))
        })
    })
}

/// A frame of a tab, for webNavigation.getFrame() and webNavigation.getAllFrames().
#[repr(C)]
pub struct FfiFrame {
    pub tab_id: u64,
    pub frame_id: u64,
    pub parent_frame_id: i64,
    pub document_id: FfiBytes,
    pub parent_document_id: FfiBytes,
    pub url: FfiBytes,
    pub error_occurred: bool,
}

/// # Safety
/// `extension` must be live, the strings must lend their bytes for the call, `frames` must point to `frame_count`
/// frames that lend their bytes for the call, and `on_answer` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_web_navigation_frames_request(
    extension: &FfiExtension,
    function: FfiBytes,
    arguments_json: FfiBytes,
    frames: *const FfiFrame,
    frame_count: usize,
    ctx: *mut c_void,
    on_answer: unsafe extern "C" fn(ctx: *mut c_void, is_error: bool, string: FfiBytes),
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes and the frames.
        let (function, arguments_json, frames) = unsafe {
            (
                function.to_string_lossy(),
                arguments_json.to_string_lossy(),
                ak::slice_from_raw_parts(frames, frame_count),
            )
        };
        let frames: Vec<Frame> = frames
            .iter()
            // SAFETY: The caller lends the bytes of each URL and document ID.
            .map(|frame| unsafe {
                Frame {
                    tab_id: frame.tab_id,
                    frame_id: frame.frame_id,
                    parent_frame_id: frame.parent_frame_id,
                    document_id: frame.document_id.to_string_lossy(),
                    parent_document_id: (frame.parent_document_id.length != 0)
                        .then(|| frame.parent_document_id.to_string_lossy()),
                    url: frame.url.to_string_lossy(),
                    error_occurred: frame.error_occurred,
                }
            })
            .collect();
        let answer = if extension.web_navigation.is_none() {
            Err("The extension does not have the webNavigation permission".to_owned())
        } else {
            api::read_arguments("webNavigation", &function, &arguments_json)
                .and_then(|arguments| web_navigation::handle_frames_request(&function, &arguments, &frames))
        };
        let (is_error, string) = match answer {
            Ok(json) => (false, json),
            Err(error) => (true, error),
        };
        // SAFETY: The caller passes a callback for `ctx`.
        unsafe { on_answer(ctx, is_error, FfiBytes::from_slice(string.as_bytes())) };
    });
}

/// A request that RequestServer is about to make, as the Hub describes it to webRequest listeners.
#[repr(C)]
pub struct FfiWebRequest {
    pub web_request_id: u64,
    pub url: FfiBytes,
    pub method: FfiBytes,
    pub resource_type: FfiBytes,
    /// Empty if the request is for no document.
    pub document_url: FfiBytes,
    pub parent_document_url: FfiBytes,
    /// The headers of the request, for onBeforeSendHeaders, as `request_header_count` names and values each.
    pub request_headers: *const FfiHeader,
    pub request_header_count: usize,
    /// The status code of the response, for onHeadersReceived, or 0.
    pub status_code: u32,
    pub status_line: FfiBytes,
    pub ip: FfiBytes,
    /// The headers of the response, for onHeadersReceived, as `response_header_count` names and values each.
    pub response_headers: *const FfiHeader,
    pub response_header_count: usize,
    /// The headers that the server sent with a response that asks for authentication, as `challenge_header_count`
    /// names and values each, if listeners of onHeadersReceived changed them.
    pub has_challenge_headers: bool,
    pub challenge_headers: *const FfiHeader,
    pub challenge_header_count: usize,
    /// Whether the response is one that the HTTP cache stored.
    pub from_cache: bool,
    /// The ID of the tab that the request is for, or -1.
    pub tab_id: i64,
    /// The ID of the window of that tab, or -1.
    pub window_id: i64,
    /// The URL that the response redirects to, for onBeforeRedirect, or empty.
    pub redirect_url: FfiBytes,
    /// The error that the request failed with, for onErrorOccurred, or empty.
    pub error: FfiBytes,
    /// The frame that the request is for, and its parent, or -1.
    pub frame_id: i64,
    pub parent_frame_id: i64,
    /// The body of the request, for onBeforeRequest: the names and values of a form in turn,
    /// `request_body_form_data_count` of them; or the first bytes of the body, of `request_body_size` in all; or why
    /// the form could not be read, or empty.
    pub has_request_body_form_data: bool,
    pub request_body_form_data: *const FfiBytes,
    pub request_body_form_data_count: usize,
    pub has_request_body_bytes: bool,
    pub request_body_bytes: FfiBytes,
    pub request_body_size: u64,
    pub request_body_error: FfiBytes,
    pub incognito: bool,
}

/// A header of a request or a response.
#[repr(C)]
pub struct FfiHeader {
    pub name: FfiBytes,
    pub value: FfiBytes,
}

/// The headers that the C++ side lends.
///
/// # Safety
/// `headers` must point to `count` headers that lend their bytes for as long as the result lives.
unsafe fn headers_of(headers: *const FfiHeader, count: usize) -> Vec<web_request::Header> {
    // SAFETY: The caller lends the headers.
    let headers = unsafe { ak::slice_from_raw_parts(headers, count) };
    headers
        .iter()
        // SAFETY: The caller lends the bytes of each header.
        .map(|header| unsafe { (header.name.as_slice().to_vec(), header.value.as_slice().to_vec()) })
        .collect()
}

/// # Safety
/// Each of the `count` extension pointers and the bytes and headers are live through the call. Both callbacks take `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_evaluate_rules(
    extensions: *const *const FfiExtension,
    count: usize,
    event: FfiBytes,
    url: FfiBytes,
    method: FfiBytes,
    resource_type: FfiBytes,
    initiator: FfiBytes,
    tab_id: i64,
    headers: *const FfiHeader,
    header_count: usize,
    ctx: *mut c_void,
    on_header: unsafe extern "C" fn(ctx: *mut c_void, name: FfiBytes, value: FfiBytes),
    on_response: unsafe extern "C" fn(ctx: *mut c_void, cancel: bool, redirect_url: FfiBytes, has_headers: bool),
) {
    use declarative_net_request::{Action, Evaluation, Request};
    abort_on_panic(|| {
        // SAFETY: The caller lends the pointers and bytes.
        let (extensions, event, url, method, kind, initiator) = unsafe {
            (
                ak::slice_from_raw_parts(extensions, count),
                event.to_string_lossy(),
                url.to_string_lossy(),
                method.to_string_lossy(),
                resource_type.to_string_lossy(),
                initiator.to_string_lossy(),
            )
        };
        let Some(request) = Request::new(
            &url,
            &method,
            &kind,
            (!initiator.is_empty()).then_some(initiator.as_str()),
            tab_id,
        ) else {
            return;
        };
        let mut result = if event == "onBeforeRequest" {
            Evaluation::default()
        } else {
            // SAFETY: The caller lends the headers.
            Evaluation::with_headers(
                unsafe { headers_of(headers, header_count) },
                event == "onHeadersReceived",
            )
        };
        let tab_id = u64::try_from(tab_id).ok();
        for &pointer in extensions.iter().rev() {
            // SAFETY: The registry keeps the extension alive until evaluation finishes.
            let extension = unsafe { &*pointer };
            let Some(rules) = &extension.rules else { continue };
            let base = &extension.base_url;
            let own = initiator == base.trim_end_matches('/') || initiator.starts_with(base);
            if !own
                && request
                    .initiator
                    .as_ref()
                    .is_some_and(|url| liburl_rust::url::is_extension_scheme(url.scheme()))
            {
                continue;
            }
            let can_modify = extension.tabs.has_host_access(&request.url, tab_id)
                && (matches!(kind.as_str(), "main_frame" | "sub_frame")
                    || own
                    || initiator.is_empty()
                    || request
                        .initiator
                        .as_ref()
                        .is_some_and(|source| extension.tabs.has_host_access(source, tab_id)));
            let can_block = extension.extension.manifest.permissions.has("declarativeNetRequest");
            let had_action = result.action.is_some();
            rules.evaluate(&request, can_block, can_modify, &mut result);
            if !had_action && let Some(Action::Redirect(target)) = &mut result.action {
                if target.starts_with('/') {
                    target.insert_str(0, extension.base_url.trim_end_matches('/'));
                }
                let allowed = parse_url(target).is_some_and(|url| {
                    if matches!(url.scheme(), "http" | "https") {
                        return url.as_str() != request.url.as_str();
                    }
                    let requester = request.initiator.as_ref().map_or(Requester::Unknown, |initiator| {
                        resource_requester(
                            &initiator.origin().serialize(),
                            own.then(|| extension.extension.id.clone()),
                        )
                    });
                    url.scheme() == extension.extension.flavor.scheme()
                        && url.serialized_host() == Some(extension.extension.uuid.as_str())
                        && extension
                            .extension
                            .locate_resource_for(url.serialize_path(), ResourceAccess::WebAccessibleOnly, &requester)
                            .is_ok()
                });
                if !allowed {
                    result.action = Some(Action::Block);
                }
            }
        }
        let mut cancel = false;
        let mut redirect = "";
        if event == "onBeforeRequest" {
            match &result.action {
                Some(Action::Block) => cancel = true,
                Some(Action::Redirect(target)) => redirect = target,
                None => return,
            }
        } else if result.changed {
            for (name, value) in result.final_headers() {
                // SAFETY: The callback copies each header during the call.
                unsafe { on_header(ctx, FfiBytes::from_slice(name), FfiBytes::from_slice(value)) };
            }
        } else {
            return;
        }
        // SAFETY: The callback copies the URL during the call.
        unsafe { on_response(ctx, cancel, FfiBytes::from_slice(redirect.as_bytes()), result.changed) };
    });
}

/// # Safety
/// `extension` must be live, and `event` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_has_web_request_listeners(
    extension: &FfiExtension,
    event: FfiBytes,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let event = unsafe { event.to_string_lossy() };
        extension
            .rule_observations()
            .is_some_and(|rules| rules.observes(&event))
            || extension
                .web_requests
                .as_ref()
                .is_some_and(|web_requests| web_requests.has_listeners(&event))
    })
}

/// `documents` are pairs of the parts of the IDs of the active documents.
///
/// # Safety
/// `extension` must be live, and `documents` must point to `document_count` pairs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_retain_documents(
    extension: &mut FfiExtension,
    documents: *const u64,
    document_count: usize,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the pairs.
        let documents = unsafe { ak::slice_from_raw_parts(documents, document_count.saturating_mul(2)) };
        let documents: Vec<DocumentKey> = documents
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&[namespace_id, local_id]| (namespace_id, local_id))
            .collect();
        if let Some(web_requests) = extension.web_requests.as_mut() {
            web_requests.retain_documents(&documents);
        }
        if let Some(registered_content_scripts) = extension.registered_content_scripts.as_mut() {
            registered_content_scripts.retain_owners(&documents);
        }
    });
}

/// # Safety
/// `extension` must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_keeps_state_of_documents(extension: &FfiExtension) -> bool {
    abort_on_panic(|| {
        extension
            .web_requests
            .as_ref()
            .is_some_and(WebRequestListeners::has_any_listeners)
            || extension
                .registered_content_scripts
                .as_ref()
                .is_some_and(RegisteredContentScripts::has_scripts_of_pages)
    })
}

/// Holds the requests that the blocking webRequest listeners of the extension's background page in its last session
/// match, until web_extensions_extension_clear_primed_web_request_listeners().
///
/// # Safety
/// `registry` and `extension` must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_prime_web_request_listeners(
    registry: &ExtensionRegistry,
    extension: &mut FfiExtension,
    which: PrimedListeners,
) {
    abort_on_panic(|| {
        let Some(web_requests) = extension.web_requests.as_mut() else {
            return;
        };
        if let Some(recorded) = registry.blocking_listeners(&extension.extension.id) {
            web_requests.prime(&recorded, which);
        }
    });
}

/// Returns whether recorded listeners held requests. Those that choose proxies stay if the background page failed to
/// start.
///
/// # Safety
/// `extension` must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_clear_primed_web_request_listeners(
    extension: &mut FfiExtension,
    keep_those_of_proxies: bool,
) -> bool {
    abort_on_panic(|| {
        extension.web_requests.as_mut().is_some_and(if keep_those_of_proxies {
            WebRequestListeners::clear_primed_except_proxies
        } else {
            WebRequestListeners::clear_primed
        })
    })
}

/// Keeps the blocking webRequest listeners of the document, the extension's background page, for its next start.
/// Returns false if they could not be kept.
///
/// # Safety
/// `registry` and `extension` must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_registry_record_blocking_listeners(
    registry: &mut ExtensionRegistry,
    extension: &FfiExtension,
    document_namespace_id: u64,
    document_local_id: u64,
) -> bool {
    abort_on_panic(|| {
        let Some(web_requests) = extension.web_requests.as_ref() else {
            return true;
        };
        let listeners = web_requests.blocking_listeners_of((document_namespace_id, document_local_id));
        registry
            .set_blocking_listeners(&extension.extension.id, &extension.extension.uuid, &listeners)
            .is_ok()
    })
}

/// Whether webRequest.filterResponseData() of the extension may filter the response to the request to the URL, of the
/// type, of the document (empty for none).
///
/// # Safety
/// `extension` must be live, and the strings must lend their bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_may_filter_response(
    extension: &FfiExtension,
    url: FfiBytes,
    resource_type: FfiBytes,
    document_url: FfiBytes,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let (url, resource_type, document_url) = unsafe {
            (
                url.to_string_lossy(),
                resource_type.to_string_lossy(),
                document_url.to_string_lossy(),
            )
        };
        extension.web_requests.as_ref().is_some_and(|web_requests| {
            web_requests.may_filter_response(
                &url,
                &resource_type,
                (!document_url.is_empty()).then_some(document_url.as_str()),
            )
        })
    })
}

/// Whether a blocking listener of the last session matches the event of the request to the URL, of the type, of a
/// private session or not.
///
/// # Safety
/// `extension` must be live, and the strings must lend their bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_web_request_holds_at_start(
    extension: &FfiExtension,
    event: FfiBytes,
    url: FfiBytes,
    resource_type: FfiBytes,
    incognito: bool,
) -> bool {
    abort_on_panic(|| {
        let Some(web_requests) = extension.web_requests.as_ref() else {
            return false;
        };
        // SAFETY: The caller lends the bytes.
        let (event, url, resource_type) = unsafe {
            (
                event.to_string_lossy(),
                url.to_string_lossy(),
                resource_type.to_string_lossy(),
            )
        };
        web_requests.holds_at_start(&event, &url, &resource_type, incognito)
    })
}

/// Whether a listener of the last session that chooses proxies still holds requests.
#[unsafe(no_mangle)]
pub extern "C" fn web_extensions_extension_awaits_proxy_listeners(extension: &FfiExtension) -> bool {
    abort_on_panic(|| {
        extension
            .web_requests
            .as_ref()
            .is_some_and(WebRequestListeners::awaits_proxies)
    })
}

/// Whether the event of the request to the URL, of the type, of the document (empty for none), in the tab and the window,
/// goes to any listener of the extension.
///
/// # Safety
/// `extension` must be live, and the strings must lend their bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_has_web_request_recipients(
    extension: &FfiExtension,
    event: FfiBytes,
    url: FfiBytes,
    resource_type: FfiBytes,
    document_url: FfiBytes,
    tab_id: i64,
    window_id: i64,
    incognito: bool,
) -> bool {
    abort_on_panic(|| {
        let Some(web_requests) = extension.web_requests.as_ref() else {
            return false;
        };
        // SAFETY: The caller lends the bytes.
        let (event, url, resource_type, document_url) = unsafe {
            (
                event.to_string_lossy(),
                url.to_string_lossy(),
                resource_type.to_string_lossy(),
                document_url.to_string_lossy(),
            )
        };
        web_requests.has_recipients(
            &event,
            &url,
            &resource_type,
            (!document_url.is_empty()).then_some(document_url.as_str()),
            RequestPlace {
                tab_id,
                window_id,
                incognito,
            },
        )
    })
}

/// Whether a blocking listener of the extension may still answer the event of the request to the URL, of the type, of
/// the document (empty for none), as its permissions are now.
///
/// # Safety
/// `extension` must be live, and the strings must lend their bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_web_request_may_block(
    extension: &FfiExtension,
    event: FfiBytes,
    url: FfiBytes,
    resource_type: FfiBytes,
    document_url: FfiBytes,
) -> bool {
    abort_on_panic(|| {
        let Some(web_requests) = extension.web_requests.as_ref() else {
            return false;
        };
        // SAFETY: The caller lends the bytes.
        let (event, url, resource_type, document_url) = unsafe {
            (
                event.to_string_lossy(),
                url.to_string_lossy(),
                resource_type.to_string_lossy(),
                document_url.to_string_lossy(),
            )
        };
        web_requests.may_block_request(
            &event,
            &url,
            &resource_type,
            (!document_url.is_empty()).then_some(document_url.as_str()),
        )
    })
}

/// # Safety
/// `extension` must be live, and `on_pattern` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_web_request_url_patterns(
    extension: &FfiExtension,
    ctx: *mut c_void,
    on_pattern: OnString,
) {
    abort_on_panic(|| {
        if let Some(observed) = extension.rule_observations() {
            for pattern in &observed.patterns {
                report(ctx, on_pattern, pattern);
            }
        }
        let Some(web_requests) = extension.web_requests.as_ref() else {
            return;
        };
        for pattern in web_requests.observed_url_patterns() {
            report(ctx, on_pattern, &pattern);
        }
    });
}

/// # Safety
/// `extension` must be live, and `on_pattern` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_web_request_body_url_patterns(
    extension: &FfiExtension,
    ctx: *mut c_void,
    on_pattern: OnString,
) {
    abort_on_panic(|| {
        let Some(web_requests) = extension.web_requests.as_ref() else {
            return;
        };
        for pattern in web_requests.request_body_url_patterns() {
            report(ctx, on_pattern, &pattern);
        }
    });
}

/// # Safety
/// `extension` must be live, and `on_pattern` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_proxy_url_patterns(
    extension: &FfiExtension,
    ctx: *mut c_void,
    on_pattern: OnString,
) {
    abort_on_panic(|| {
        for pattern in extension
            .web_requests
            .iter()
            .flat_map(WebRequestListeners::proxy_url_patterns)
        {
            report(ctx, on_pattern, &pattern);
        }
    });
}

#[repr(u8)]
#[derive(Clone, Copy)]
pub enum FfiProxyType {
    Http,
    Https,
    Socks4,
    Socks4a,
    Socks5,
    Socks5Hostname,
}

/// A proxy that an extension chose.
#[repr(C)]
pub struct FfiProxyInfo {
    pub proxy_type: FfiProxyType,
    pub host: FfiBytes,
    pub port: u16,
    pub userinfo: FfiBytes,
    pub has_authorization_header: bool,
    pub authorization_header: FfiBytes,
    pub has_connection_isolation_key: bool,
    pub connection_isolation_key: FfiBytes,
}

/// The proxy, which lends its bytes.
fn ffi_proxy_info(
    proxy: &Proxy,
    authorization_header: Option<&str>,
    connection_isolation_key: Option<&str>,
) -> FfiProxyInfo {
    let bytes_of = |string: Option<&str>| FfiBytes::from_slice(string.unwrap_or_default().as_bytes());
    FfiProxyInfo {
        proxy_type: match proxy.kind {
            ProxyType::Http => FfiProxyType::Http,
            ProxyType::Https => FfiProxyType::Https,
            ProxyType::Socks4 => FfiProxyType::Socks4,
            ProxyType::Socks4a => FfiProxyType::Socks4a,
            ProxyType::Socks5 => FfiProxyType::Socks5,
            ProxyType::Socks5Hostname => FfiProxyType::Socks5Hostname,
        },
        host: FfiBytes::from_slice(&proxy.host),
        port: proxy.port,
        userinfo: FfiBytes::from_slice(&proxy.userinfo),
        has_authorization_header: authorization_header.is_some(),
        authorization_header: bytes_of(authorization_header),
        has_connection_isolation_key: connection_isolation_key.is_some(),
        connection_isolation_key: bytes_of(connection_isolation_key),
    }
}

/// What follows the proxies of an answer, see proxy::Fallback.
#[repr(u8)]
#[derive(Clone, Copy)]
pub enum FfiProxyFallback {
    DefaultProxy,
    DefaultProxyOrDirect,
    Direct,
}

/// Reads the JSON of the list of what the listeners of proxy.onRequest of a page answered with. For each answer, calls
/// `on_proxy` with each proxy in order and then `on_answer`, or `on_error` if the answer is not valid. See
/// proxy::parse_answer().
///
/// # Safety
/// `json` must lend its bytes for the call, and the callbacks must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_parse_proxy_answers(
    json: FfiBytes,
    ctx: *mut c_void,
    on_proxy: unsafe extern "C" fn(ctx: *mut c_void, proxy: &FfiProxyInfo),
    on_answer: unsafe extern "C" fn(ctx: *mut c_void, fallback: FfiProxyFallback),
    on_error: OnString,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let json = unsafe { json.to_string_lossy() };
        let Ok(answers) = serde_json::from_str::<Vec<Value>>(&json) else {
            report(ctx, on_error, "ProxyInfoData: The answer is not valid");
            return;
        };
        for answer in &answers {
            let answer = match proxy::parse_answer(answer) {
                Ok(answer) => answer,
                Err(error) => {
                    report(ctx, on_error, &error);
                    continue;
                }
            };
            for info in &answer.proxies {
                let proxy = ffi_proxy_info(
                    &info.proxy,
                    info.authorization_header.as_deref(),
                    info.connection_isolation_key.as_deref(),
                );
                // SAFETY: The caller passes a callback for `ctx`.
                unsafe { on_proxy(ctx, &proxy) };
            }
            let fallback = match answer.fallback {
                Fallback::DefaultProxy => FfiProxyFallback::DefaultProxy,
                Fallback::DefaultProxyOrDirect => FfiProxyFallback::DefaultProxyOrDirect,
                Fallback::Direct => FfiProxyFallback::Direct,
            };
            // SAFETY: The caller passes a callback for `ctx`.
            unsafe { on_answer(ctx, fallback) };
        }
    });
}

/// The body of the request, as RequestServer described it, if it did so within the bounds that it keeps to.
///
/// # Safety
/// The request must lend its bytes for the call.
unsafe fn request_body_of(request: &FfiWebRequest) -> Option<RequestBody> {
    // SAFETY: The caller lends the bytes.
    let (form_data, bytes, error) = unsafe {
        (
            ak::slice_from_raw_parts(request.request_body_form_data, request.request_body_form_data_count)
                .iter()
                .map(|bytes| bytes.as_slice())
                .collect::<Vec<_>>(),
            request.request_body_bytes.as_slice(),
            request.request_body_error.as_slice(),
        )
    };
    if !request.has_request_body_form_data && !request.has_request_body_bytes && error.is_empty() {
        return None;
    }
    RequestBody::from_parts(
        request.has_request_body_form_data.then_some(form_data.as_slice()),
        request.has_request_body_bytes.then_some(bytes),
        request.request_body_size,
        (!error.is_empty()).then_some(error),
    )
}

/// As web_extensions_extension_web_navigation_recipients(). Returns whether the extension forgot the listeners of a
/// document that is not one of the documents.
///
/// # Safety
/// `extension` must be live, the strings must lend their bytes for the call, `documents` must point to
/// `document_count` pairs, and `on_recipient` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_web_request_recipients(
    extension: &mut FfiExtension,
    event: FfiBytes,
    request: &FfiWebRequest,
    documents: *const u64,
    document_count: usize,
    ctx: *mut c_void,
    on_recipient: unsafe extern "C" fn(
        ctx: *mut c_void,
        document_namespace_id: u64,
        document_local_id: u64,
        blocking: bool,
        arguments_json: FfiBytes,
    ),
) -> bool {
    abort_on_panic(|| {
        let Some(web_requests) = extension.web_requests.as_mut() else {
            return false;
        };
        // SAFETY: The caller lends the bytes and the pairs.
        let (
            event,
            url,
            method,
            resource_type,
            document_url,
            parent_document_url,
            status_line,
            ip,
            redirect_url,
            error,
            documents,
        ) = unsafe {
            (
                event.to_string_lossy(),
                request.url.to_string_lossy(),
                request.method.to_string_lossy(),
                request.resource_type.to_string_lossy(),
                request.document_url.to_string_lossy(),
                request.parent_document_url.to_string_lossy(),
                request.status_line.to_string_lossy(),
                request.ip.to_string_lossy(),
                request.redirect_url.to_string_lossy(),
                request.error.to_string_lossy(),
                ak::slice_from_raw_parts(documents, document_count.saturating_mul(2)),
            )
        };
        let documents: Vec<DocumentKey> = documents
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&[namespace_id, local_id]| (namespace_id, local_id))
            .collect();
        let forgot_listeners = web_requests.retain_documents(&documents);
        // SAFETY: The caller lends the headers.
        let (request_headers, response_headers, challenge_headers) = unsafe {
            (
                headers_of(request.request_headers, request.request_header_count),
                headers_of(request.response_headers, request.response_header_count),
                headers_of(request.challenge_headers, request.challenge_header_count),
            )
        };
        // SAFETY: The caller lends the bytes.
        let request_body = unsafe { request_body_of(request) }
            .as_ref()
            .map(web_request::request_body_json);
        let request = RequestInfo {
            web_request_id: request.web_request_id,
            url: &url,
            method: &method,
            resource_type: &resource_type,
            document_url: (!document_url.is_empty()).then_some(document_url.as_str()),
            parent_document_url: (!parent_document_url.is_empty()).then_some(parent_document_url.as_str()),
            request_headers: &request_headers,
            status_code: (request.status_code != 0).then_some(request.status_code),
            status_line: &status_line,
            ip: &ip,
            from_cache: request.from_cache,
            response_headers: &response_headers,
            challenge_headers: request.has_challenge_headers.then_some(challenge_headers.as_slice()),
            tab_id: request.tab_id,
            window_id: request.window_id,
            frame_id: request.frame_id,
            parent_frame_id: request.parent_frame_id,
            redirect_url: (!redirect_url.is_empty()).then_some(redirect_url.as_str()),
            error: (!error.is_empty()).then_some(error.as_str()),
            request_body: request_body.as_ref(),
            incognito: request.incognito,
        };
        for recipient in web_requests.recipients(&event, &request) {
            let (namespace_id, local_id) = recipient.document;
            let arguments = FfiBytes::from_slice(recipient.arguments_json.as_bytes());
            // SAFETY: The caller passes a callback for `ctx`.
            unsafe { on_recipient(ctx, namespace_id, local_id, recipient.blocking, arguments) };
        }
        forgot_listeners
    })
}

/// Calls `on_header` with each header that replaces those of the request, `on_credentials` with the credentials that
/// answer onAuthRequired, if any, and then `on_response`. See
/// web_request::parse_blocking_response().
///
/// # Safety
/// `extension` must be live, the strings must lend their bytes for the call, and the callbacks must be safe to call
/// with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_parse_blocking_response(
    extension: &FfiExtension,
    json: FfiBytes,
    event: FfiBytes,
    request_url: FfiBytes,
    resource_type: FfiBytes,
    document_url: FfiBytes,
    ctx: *mut c_void,
    on_header: unsafe extern "C" fn(ctx: *mut c_void, name: FfiBytes, value: FfiBytes),
    on_data_response: unsafe extern "C" fn(ctx: *mut c_void, mime_type: FfiBytes, body: FfiBytes),
    on_refused_data_redirect: unsafe extern "C" fn(ctx: *mut c_void, reason: FfiBytes, resource_type: FfiBytes),
    on_credentials: unsafe extern "C" fn(ctx: *mut c_void, username: FfiBytes, password: FfiBytes),
    on_response: unsafe extern "C" fn(ctx: *mut c_void, cancel: bool, redirect_url: FfiBytes, has_headers: bool),
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let (json, event, request_url, resource_type, document_url) = unsafe {
            (
                json.to_string_lossy(),
                event.to_string_lossy(),
                request_url.to_string_lossy(),
                resource_type.to_string_lossy(),
                document_url.to_string_lossy(),
            )
        };
        let may_redirect_to_data_url = extension.web_requests.as_ref().is_some_and(|web_requests| {
            web_requests.may_answer_with_data_url(
                &request_url,
                &resource_type,
                (!document_url.is_empty()).then_some(document_url.as_str()),
            )
        });
        let extension = &extension.extension;
        let may_redirect_to_extension_url = |url: &liburl_rust::Url| {
            url.serialized_host() == Some(extension.uuid.as_str())
                && extension
                    .locate_resource(url.serialize_path(), ResourceAccess::WebAccessibleOnly)
                    .is_ok()
        };
        let decode_data_url = |url: &liburl_rust::Url| {
            let data_url = process_data_url(url.serialize(ExcludeFragment::Yes))?;
            Some((data_url.mime_type.serialize(), data_url.body))
        };
        let response = web_request::parse_blocking_response(
            &json,
            &event,
            &request_url,
            &may_redirect_to_extension_url,
            may_redirect_to_data_url.then_some(&decode_data_url),
        );
        for (name, value) in response.headers.iter().flatten() {
            // SAFETY: The caller passes a callback for `ctx`.
            unsafe { on_header(ctx, FfiBytes::from_slice(name), FfiBytes::from_slice(value)) };
        }
        if let Some((mime_type, body)) = &response.data_response {
            // SAFETY: The caller passes a callback for `ctx`.
            unsafe {
                on_data_response(
                    ctx,
                    FfiBytes::from_slice(mime_type.as_bytes()),
                    FfiBytes::from_slice(body),
                );
            }
        }
        // NB: The type is one that the API names, whatever the process of the page called it.
        let known_type = web_request::RESOURCE_TYPES
            .iter()
            .find(|known| **known == resource_type)
            .unwrap_or(&"other");
        for reason in &response.refused_data_redirects {
            // SAFETY: The caller passes a callback for `ctx`.
            unsafe {
                on_refused_data_redirect(
                    ctx,
                    FfiBytes::from_slice(reason.as_bytes()),
                    FfiBytes::from_slice(known_type.as_bytes()),
                );
            }
        }
        if let Some(credentials) = &response.credentials {
            // SAFETY: The caller passes a callback for `ctx`.
            unsafe {
                on_credentials(
                    ctx,
                    FfiBytes::from_slice(credentials.username.as_bytes()),
                    FfiBytes::from_slice(credentials.password.as_bytes()),
                );
            }
        }
        let redirect_url = response.redirect_url.unwrap_or_default();
        // SAFETY: The caller passes a callback for `ctx`.
        unsafe {
            on_response(
                ctx,
                response.cancel,
                FfiBytes::from_slice(redirect_url.as_bytes()),
                response.headers.is_some(),
            );
        };
    });
}

/// # Safety
/// `json` must lend its bytes for the call, and `on_error` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_message_response_error(json: FfiBytes, ctx: *mut c_void, on_error: OnString) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let error = match std::str::from_utf8(unsafe { json.as_slice() }) {
            Ok(json) => api::response_error(json),
            Err(_) => Some("The response is not UTF-8".to_owned()),
        };
        if let Some(error) = error {
            report(ctx, on_error, &error);
        }
    });
}

fn report_bytes(ctx: *mut c_void, on_bytes: OnString, bytes: &[u8]) {
    // SAFETY: The caller of the function that reports passes a callback for `ctx`.
    unsafe { on_bytes(ctx, FfiBytes::from_slice(bytes)) };
}

/// What a tab shares of the user's screen, see tabs::SharedScreen.
#[repr(u8)]
#[derive(Clone, Copy)]
pub enum FfiSharedScreen {
    None,
    Screen,
    Window,
}

impl FfiSharedScreen {
    fn shared_screen(self) -> Option<tabs::SharedScreen> {
        match self {
            Self::None => None,
            Self::Screen => Some(tabs::SharedScreen::Screen),
            Self::Window => Some(tabs::SharedScreen::Window),
        }
    }
}

/// A tab, as the Hub describes it to the tabs API, see tabs::Tab.
#[repr(C)]
pub struct FfiTab {
    pub id: u64,
    pub successor_tab_id: u64,
    pub opener_tab_id: u64,
    pub index: u32,
    pub window_id: u64,
    pub active: bool,
    pub focused: bool,
    pub pinned: bool,
    pub audible: bool,
    pub muted: bool,
    pub discarded: bool,
    pub auto_discardable: bool,
    pub has_mute_reason: bool,
    pub mute_extension_id: FfiBytes,
    pub camera: bool,
    pub microphone: bool,
    pub screen: FfiSharedScreen,
    pub loading: bool,
    pub zoom: f64,
    pub default_zoom: f64,
    pub zoom_is_per_tab: bool,
    pub last_accessed: i64,
    pub width: i32,
    pub height: i32,
    pub url: FfiBytes,
    pub title: FfiBytes,
    /// Empty if the tab has no favicon.
    pub fav_icon_url: FfiBytes,
    pub incognito: bool,
}

/// The strings of a tab that the C++ side lends.
struct TabStrings {
    mute_extension_id: String,
    url: String,
    title: String,
    fav_icon_url: String,
}

impl FfiTab {
    /// # Safety
    /// The strings of the tab must lend their bytes for the call.
    unsafe fn strings(&self) -> TabStrings {
        // SAFETY: The caller lends the bytes.
        unsafe {
            TabStrings {
                mute_extension_id: self.mute_extension_id.to_string_lossy(),
                url: self.url.to_string_lossy(),
                title: tabs::bounded_title(&self.title.to_string_lossy()).to_owned(),
                fav_icon_url: self.fav_icon_url.to_string_lossy(),
            }
        }
    }

    fn tab<'a>(&self, strings: &'a TabStrings) -> tabs::Tab<'a> {
        tabs::Tab {
            id: self.id,
            successor_tab_id: (self.successor_tab_id != 0).then_some(self.successor_tab_id),
            opener_tab_id: (self.opener_tab_id != 0).then_some(self.opener_tab_id),
            index: self.index,
            window_id: self.window_id,
            active: self.active,
            focused: self.focused,
            pinned: self.pinned,
            audible: self.audible,
            muted: self.muted,
            discarded: self.discarded,
            auto_discardable: self.auto_discardable,
            mute_reason: match (self.has_mute_reason, strings.mute_extension_id.as_str()) {
                (false, _) => None,
                (true, "") => Some(tabs::MuteReason::User),
                (true, id) => Some(tabs::MuteReason::Extension(id)),
            },
            camera: self.camera,
            microphone: self.microphone,
            screen: self.screen.shared_screen(),
            loading: self.loading,
            zoom: self.zoom,
            default_zoom: self.default_zoom,
            zoom_is_per_tab: self.zoom_is_per_tab,
            last_accessed: self.last_accessed,
            width: self.width,
            height: self.height,
            url: &strings.url,
            title: &strings.title,
            fav_icon_url: (!strings.fav_icon_url.is_empty()).then_some(strings.fav_icon_url.as_str()),
            incognito: self.incognito,
        }
    }
}

/// The most tabs of a window that the UI reports, see window_model::MAX_TABS_PER_REPORT.
pub const WINDOW_REPORT_MAX_TABS: usize = 10_000;
const _: () = assert!(WINDOW_REPORT_MAX_TABS == window_model::MAX_TABS_PER_REPORT);

/// What the UI reports of one of its windows, see window_model::Report.
#[repr(C)]
pub struct FfiWindowReport {
    pub key: u64,
    pub is_popup: bool,
    /// A window_model::WindowState.
    pub state: u8,
    pub focused: bool,
    pub closing: bool,
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    /// The views of the tabs in the order of the tab strip, where 0 is a tab that shows no page.
    pub view_ids: *const u64,
    pub view_count: usize,
    /// The position of the current tab in the views, or -1.
    pub current: i64,
    /// The view of the tab that the user moved, or 0.
    pub moved_view_id: u64,
    pub is_private: bool,
    pub title_preface: FfiBytes,
}

/// Where a tab is, see window_model::Placement.
#[repr(C)]
#[derive(Default)]
pub struct FfiPlacement {
    pub window_id: u64,
    pub successor_tab_id: u64,
    pub opener_tab_id: u64,
    pub last_accessed: i64,
    pub index: u32,
    pub active: bool,
}

/// What changed, see window_model::Event.
#[repr(u8)]
#[derive(Clone, Copy)]
pub enum FfiPlacementEventKind {
    WindowCreated,
    WindowBoundsChanged,
    TabCreated,
    TabRemoved,
    TabDetached,
    TabAttached,
    TabMoved,
    TabActivated,
    WindowRemoved,
    FocusChanged,
}

/// An event of tabs and windows, with the IDs and the positions that its kind has, or 0.
#[repr(C)]
pub struct FfiPlacementEvent {
    pub kind: FfiPlacementEventKind,
    pub tab_id: u64,
    /// The window that the event is of: the window that a tab was removed from, is attached to, moved or became
    /// active in, the window that was created or removed, or that has the focus now.
    pub window_id: u64,
    /// The window that a tab was detached from, or the tab that was active before.
    pub other_id: u64,
    /// The position that a tab was detached from, attached at or moved from.
    pub position: u32,
    /// The position that a tab moved to.
    pub to_index: u32,
    pub is_window_closing: bool,
    /// Whether the event is of a private tab or window, which only extensions that run in private windows hear of.
    pub is_private: bool,
}

impl FfiPlacementEvent {
    fn new(kind: FfiPlacementEventKind) -> Self {
        Self {
            kind,
            tab_id: 0,
            window_id: 0,
            other_id: 0,
            position: 0,
            to_index: 0,
            is_window_closing: false,
            is_private: false,
        }
    }

    fn from_event(event: &Event) -> Self {
        use FfiPlacementEventKind as Kind;
        match *event {
            Event::WindowCreated(id) => Self {
                window_id: id,
                ..Self::new(Kind::WindowCreated)
            },
            Event::WindowBoundsChanged(id) => Self {
                window_id: id,
                ..Self::new(Kind::WindowBoundsChanged)
            },
            Event::TabCreated(id) => Self {
                tab_id: id,
                ..Self::new(Kind::TabCreated)
            },
            Event::TabRemoved {
                tab_id,
                window_id,
                is_window_closing,
            } => Self {
                tab_id,
                window_id,
                is_window_closing,
                ..Self::new(Kind::TabRemoved)
            },
            Event::TabDetached {
                tab_id,
                old_window_id,
                old_position,
            } => Self {
                tab_id,
                other_id: old_window_id,
                position: old_position,
                ..Self::new(Kind::TabDetached)
            },
            Event::TabAttached {
                tab_id,
                new_window_id,
                new_position,
            } => Self {
                tab_id,
                window_id: new_window_id,
                position: new_position,
                ..Self::new(Kind::TabAttached)
            },
            Event::TabMoved {
                tab_id,
                window_id,
                from_index,
                to_index,
            } => Self {
                tab_id,
                window_id,
                position: from_index,
                to_index,
                ..Self::new(Kind::TabMoved)
            },
            Event::TabActivated {
                tab_id,
                previous_tab_id,
                window_id,
            } => Self {
                tab_id,
                window_id,
                other_id: previous_tab_id.unwrap_or(0),
                ..Self::new(Kind::TabActivated)
            },
            Event::WindowRemoved(id) => Self {
                window_id: id,
                ..Self::new(Kind::WindowRemoved)
            },
            Event::FocusChanged(id) => Self {
                window_id: id.unwrap_or(0),
                ..Self::new(Kind::FocusChanged)
            },
        }
    }

    fn event(&self) -> Event {
        use FfiPlacementEventKind as Kind;
        let nonzero = |id: u64| (id != 0).then_some(id);
        match self.kind {
            Kind::WindowCreated => Event::WindowCreated(self.window_id),
            Kind::WindowBoundsChanged => Event::WindowBoundsChanged(self.window_id),
            Kind::TabCreated => Event::TabCreated(self.tab_id),
            Kind::TabRemoved => Event::TabRemoved {
                tab_id: self.tab_id,
                window_id: self.window_id,
                is_window_closing: self.is_window_closing,
            },
            Kind::TabDetached => Event::TabDetached {
                tab_id: self.tab_id,
                old_window_id: self.other_id,
                old_position: self.position,
            },
            Kind::TabAttached => Event::TabAttached {
                tab_id: self.tab_id,
                new_window_id: self.window_id,
                new_position: self.position,
            },
            Kind::TabMoved => Event::TabMoved {
                tab_id: self.tab_id,
                window_id: self.window_id,
                from_index: self.position,
                to_index: self.to_index,
            },
            Kind::TabActivated => Event::TabActivated {
                tab_id: self.tab_id,
                previous_tab_id: nonzero(self.other_id),
                window_id: self.window_id,
            },
            Kind::WindowRemoved => Event::WindowRemoved(self.window_id),
            Kind::FocusChanged => Event::FocusChanged(nonzero(self.window_id)),
        }
    }
}

type OnPlacementEvent = unsafe extern "C" fn(ctx: *mut c_void, event: &FfiPlacementEvent);

fn report_placement_events(model: &WindowModel, ctx: *mut c_void, on_event: OnPlacementEvent, events: &[Event]) {
    for event in events {
        let ffi_event = FfiPlacementEvent {
            is_private: model.is_private_event(event),
            ..FfiPlacementEvent::from_event(event)
        };
        // SAFETY: The caller of the function that reports passes a callback for `ctx`.
        unsafe { on_event(ctx, &ffi_event) };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_extensions_window_model_create() -> *mut WindowModel {
    abort_on_panic(|| Box::into_raw(Box::new(WindowModel::new())))
}

/// Returns whether the model took the report.
///
/// # Safety
/// The report must lend its views and title prefix for the call, and `on_event` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_window_model_report(
    model: &mut WindowModel,
    report: &FfiWindowReport,
    has_ui: bool,
    now: u64,
    ctx: *mut c_void,
    on_event: OnPlacementEvent,
) -> bool {
    abort_on_panic(|| {
        let state = match report.state {
            0 => WindowState::Normal,
            1 => WindowState::Minimized,
            2 => WindowState::Maximized,
            3 => WindowState::Fullscreen,
            _ => return false,
        };
        // NB: Of a report that is too long, the model keeps the tabs that come first, and sees that there were more.
        let view_count = report.view_count.min(window_model::MAX_TABS_PER_REPORT + 1);
        // SAFETY: The caller lends the views, of which this reads no more than it has.
        let view_ids = unsafe { ak::slice_from_raw_parts(report.view_ids, view_count) };
        let report = Report {
            key: report.key,
            is_popup: report.is_popup,
            state,
            focused: report.focused,
            closing: report.closing,
            bounds: Bounds {
                left: report.left,
                top: report.top,
                width: report.width,
                height: report.height,
            },
            slots: view_ids.iter().map(|id| (*id != 0).then_some(*id)).collect(),
            current: usize::try_from(report.current).ok(),
            moved: (report.moved_view_id != 0).then_some(report.moved_view_id),
            is_private: report.is_private,
            // SAFETY: The caller lends the prefix for the call.
            title_preface: unsafe { report.title_preface.to_string_lossy() },
        };
        let Some(events) = model.report(report, has_ui, now) else {
            return false;
        };
        report_placement_events(model, ctx, on_event, &events);
        true
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn web_extensions_window_model_takes_reports_of(model: &WindowModel, key: u64) -> bool {
    abort_on_panic(|| model.takes_reports_of(key))
}

/// # Safety
/// `on_event` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_window_model_tab_opened(
    model: &mut WindowModel,
    tab_id: u64,
    is_private: bool,
    has_ui: bool,
    now: u64,
    ctx: *mut c_void,
    on_event: OnPlacementEvent,
) {
    abort_on_panic(|| {
        let events = model.tab_opened(tab_id, is_private, has_ui, now);
        report_placement_events(model, ctx, on_event, &events);
    });
}

/// # Safety
/// `on_event` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_window_model_tab_closed(
    model: &mut WindowModel,
    tab_id: u64,
    has_ui: bool,
    now: u64,
    ctx: *mut c_void,
    on_event: OnPlacementEvent,
) {
    abort_on_panic(|| {
        let events = model.tab_closed(tab_id, has_ui, now);
        report_placement_events(model, ctx, on_event, &events);
    });
}

/// # Safety
/// `on_event` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_window_model_tick(
    model: &mut WindowModel,
    has_ui: bool,
    now: u64,
    ctx: *mut c_void,
    on_event: OnPlacementEvent,
) {
    abort_on_panic(|| {
        let events = model.tick(has_ui, now);
        report_placement_events(model, ctx, on_event, &events);
    });
}

/// # Safety
/// `on_event` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_window_model_forget_window(
    model: &mut WindowModel,
    key: u64,
    has_ui: bool,
    now: u64,
    ctx: *mut c_void,
    on_event: OnPlacementEvent,
) {
    abort_on_panic(|| {
        let events = model.forget_window(key, has_ui, now);
        report_placement_events(model, ctx, on_event, &events);
    });
}

/// 0 if the model needs no tick.
#[unsafe(no_mangle)]
pub extern "C" fn web_extensions_window_model_next_deadline(model: &WindowModel) -> u64 {
    abort_on_panic(|| model.next_deadline().unwrap_or(0))
}

/// # Safety
/// The URLs and title must lend their bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_window_model_keep_closed_tab(
    model: &mut WindowModel,
    source: u64,
    page_url: FfiBytes,
    title: FfiBytes,
    icon_url: FfiBytes,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends all three strings for the call.
        let (page, title, icon) = unsafe { (page_url.as_slice(), title.as_slice(), icon_url.as_slice()) };
        model.keep_closed_tab(source, page, title, icon);
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn web_extensions_window_model_release_closed_tab(model: &mut WindowModel, source: u64) {
    abort_on_panic(|| model.release_closed_tab(source));
}

#[unsafe(no_mangle)]
pub extern "C" fn web_extensions_window_model_set_opener(model: &mut WindowModel, tab_id: u64, opener: u64) -> bool {
    abort_on_panic(|| model.set_opener(tab_id, (opener != 0).then_some(opener)))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_extensions_window_model_wait_for_window_report(model: &mut WindowModel, tab_id: u64) {
    abort_on_panic(|| model.wait_for_window_report(tab_id));
}

#[unsafe(no_mangle)]
pub extern "C" fn web_extensions_window_model_keep_tab_links(model: &mut WindowModel, tab_id: u64) {
    abort_on_panic(|| model.keep_tab_links(tab_id));
}

#[unsafe(no_mangle)]
pub extern "C" fn web_extensions_window_model_release_tab_links(model: &mut WindowModel, old: u64, replacement: u64) {
    abort_on_panic(|| model.release_tab_links(old, (replacement != 0).then_some(replacement)));
}

/// # Safety
/// `on_change` must be safe to call with `ctx` without reentering the window model.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_window_model_take_opener_changes(
    model: &mut WindowModel,
    ctx: *mut c_void,
    on_change: unsafe extern "C" fn(ctx: *mut c_void, tab_id: u64),
) {
    abort_on_panic(|| {
        for tab_id in model.take_opener_changes() {
            // SAFETY: The caller supplies the callback and its context.
            unsafe { on_change(ctx, tab_id) };
        }
    });
}

/// Gives the UI the changes to the successor of each tab. A successor ID of zero clears it.
///
/// # Safety
/// `on_change` must be safe to call without reentering the window model.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_window_model_take_successor_changes(
    model: &mut WindowModel,
    on_change: unsafe extern "C" fn(tab_id: u64, successor: u64),
) {
    abort_on_panic(|| {
        for (tab_id, successor) in model.take_successor_changes() {
            // SAFETY: The caller supplies the callback.
            unsafe { on_change(tab_id, successor.unwrap_or(0)) };
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn web_extensions_window_model_placement(
    model: &WindowModel,
    tab_id: u64,
    placement: &mut FfiPlacement,
) -> bool {
    abort_on_panic(|| {
        let Some(found) = model.placement_of(tab_id) else {
            return false;
        };
        *placement = FfiPlacement {
            window_id: found.window_id,
            successor_tab_id: model.successor_of(tab_id).unwrap_or(0),
            opener_tab_id: model.opener_of(tab_id).unwrap_or(0),
            last_accessed: model.last_accessed(tab_id).milliseconds_since_epoch(),
            index: found.index,
            active: found.active,
        };
        true
    })
}

/// The position in the strip of the UI of the window with the key that the tab moves to, for the index among the tabs
/// of that window that extensions see.
#[unsafe(no_mangle)]
pub extern "C" fn web_extensions_window_model_strip_position(
    model: &WindowModel,
    tab_id: u64,
    window_key: u64,
    index: u32,
) -> u32 {
    abort_on_panic(|| {
        let mut moves = [tabs::TabMove {
            tab_id,
            from_key: window_key,
            to_key: window_key,
            index,
        }];
        model.to_strip_positions(&mut moves);
        moves[0].index
    })
}

/// 0 if there is none.
#[unsafe(no_mangle)]
pub extern "C" fn web_extensions_window_model_key_of(model: &WindowModel, window_id: u64) -> u64 {
    abort_on_panic(|| model.key_of(window_id).unwrap_or(0))
}

/// The UI's key for a window visible to an extension, or 0 if there is none.
#[unsafe(no_mangle)]
pub extern "C" fn web_extensions_window_model_visible_key_of(
    model: &WindowModel,
    window_id: u64,
    private_browsing_allowed: bool,
) -> u64 {
    abort_on_panic(|| windows::key_of(window_id, &model.windows_for(private_browsing_allowed)).unwrap_or(0))
}

/// 0 if there is none.
#[unsafe(no_mangle)]
pub extern "C" fn web_extensions_window_model_window_with_key(model: &WindowModel, key: u64) -> u64 {
    abort_on_panic(|| model.window_with_key(key).map_or(0, |window| window.id))
}

/// 0 if there is none.
#[unsafe(no_mangle)]
pub extern "C" fn web_extensions_window_model_focused_window(model: &WindowModel) -> u64 {
    abort_on_panic(|| {
        model
            .windows()
            .iter()
            .find(|window| window.focused)
            .map_or(0, |window| window.id)
    })
}

/// The window that had the focus last of those that an extension sees, see WindowModel::windows_for(). 0 if there is none.
#[unsafe(no_mangle)]
pub extern "C" fn web_extensions_window_model_last_focused_window(
    model: &WindowModel,
    private_browsing_allowed: bool,
) -> u64 {
    abort_on_panic(|| windows::last_focused_window_id(&model.windows_for(private_browsing_allowed)).unwrap_or(0))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_extensions_window_model_last_focused_window_for_testing(
    model: &WindowModel,
    test_view_id: u64,
    private_browsing_allowed: bool,
    owns: extern "C" fn(u64, u64) -> bool,
) -> u64 {
    abort_on_panic(|| {
        model
            .last_focused_window_in(private_browsing_allowed, |key| owns(test_view_id, key))
            .unwrap_or(0)
    })
}

/// What C++ does for a request of the tabs API, see tabs::Action.
#[repr(u8)]
pub enum FfiTabsActionKind {
    Result,
    Error,
    Create,
    Update,
    Remove,
    Discard,
    Reload,
    DeliverMessage,
    DetectLanguage,
    Capture,
    ExecuteScript,
    InsertCss,
    RemoveCss,
    Connect,
    GoBack,
    GoForward,
    SetZoom,
    SetZoomScope,
    MoveTabs,
    ActivateTab,
    OpenWindow,
    ChangeWindow,
    RemoveWindow,
    Search,
    ListSearchEngines,
}

/// A move of a tab that the UI does, see tabs::TabMove.
#[repr(C)]
pub struct FfiTabMove {
    pub tab_id: u64,
    pub from_key: u64,
    pub to_key: u64,
    pub index: u32,
}

/// A request of the tabs API, as C++ does it.
#[repr(C)]
pub struct FfiTabsAction {
    pub kind: FfiTabsActionKind,
    /// The tab that Update, Reload and DeliverMessage act on, and that Create copies, or 0.
    pub tab_id: u64,
    /// Whether Create or Update sets the opener. An opener_tab_id of 0 clears it.
    pub set_opener: bool,
    pub opener_tab_id: u64,
    /// The frame that DeliverMessage sends to, or -1 for every frame.
    pub frame_id: i64,
    /// Pairs of namespace and local IDs. DeliverMessage and Connect may name one specific document.
    /// An injection may name several.
    pub document_ids: *const u64,
    pub document_id_count: usize,
    /// The URL that Create and Update load, or empty.
    pub url: FfiBytes,
    /// Whether Create and Update make the tab active: 1 if so, 0 if not, and -1 if Update leaves it as it is.
    pub active: i8,
    /// Whether Update mutes the tab, as for `active`.
    pub muted: i8,
    pub discarded_title: FfiBytes,
    pub auto_discardable: i8,
    /// The zoom factor that SetZoom sets, or 0 for the default one.
    pub zoom: f64,
    /// 0..=100 for JPEG, -1 for PNG.
    pub jpeg_quality: i8,
    /// The area in CSS pixels, or all zeroes for the viewport. A scale of zero is the default.
    pub capture_rect: [i32; 4],
    pub capture_scale: f64,
    pub zoom_is_per_tab: bool,
    pub bypass_cache: bool,
    pub load_replace: bool,
    /// The tabs that Remove closes, or that an Error names as ones that the Hub does not know.
    pub tab_ids: *const u64,
    pub tab_id_count: usize,
    /// The JSON of a Result, the message of an Error, the JSON of the message that DeliverMessage sends, or the text
    /// that Search searches for.
    pub string: FfiBytes,
    /// The name of the search engine that Search uses, or empty for the default one.
    pub search_engine: FfiBytes,
    /// The scripts or the style sheets of ExecuteScript, InsertCss and RemoveCss, and the frames that they go into,
    /// see tabs::Injection.
    pub files: *const FfiInjectionFile,
    pub file_count: usize,
    pub frame_ids: *const u64,
    pub frame_id_count: usize,
    pub all_frames: bool,
    pub match_about_blank: bool,
    pub run_at: ContentScriptInjection,
    pub is_in_main_world: bool,
    pub is_user_style_sheet: bool,
    pub is_of_scripting_api: bool,
    pub clone_result: bool,
    /// Whether Create resolves with the window of the tab, as windows.create() does from a window that no UI reported, or
    /// Search opens a new window from such a window.
    pub opens_window: bool,
    pub allow_scripts_to_close: bool,
    /// Whether Update has the UI pin the tab, as for `active`.
    pub pinned: i8,
    /// The key of the window that the request is of: the window of the tab that Update pins, of the tab that
    /// ActivateTab shows, the window that ChangeWindow and RemoveWindow change, and that OpenWindow is asked from.
    pub window_key: u64,
    /// The ID of the window that ActivateTab and ChangeWindow resolve with.
    pub window_id: u64,
    /// The moves of MoveTabs.
    pub moves: *const FfiTabMove,
    pub move_count: usize,
    /// The URLs that OpenWindow opens.
    pub urls: *const FfiBytes,
    pub url_count: usize,
    /// Whether OpenWindow and ChangeWindow focus the window, as for `active`.
    pub focused: i8,
    /// The window_model::WindowState that OpenWindow and ChangeWindow give the window, or -1 for none.
    pub window_state: i8,
    pub is_popup: bool,
    /// Whether OpenWindow opens a private window.
    pub is_private: bool,
    /// The left, top, width and height of the window, of which those whose bits in `bounds_given` are set are given.
    pub bounds: [i32; 4],
    pub bounds_given: u8,
    pub draw_attention: bool,
    /// OpenWindow and ChangeWindow can set a prefix, including the empty string to clear it.
    pub set_title_preface: bool,
    pub title_preface: FfiBytes,
    /// Whether ActivateTab resolves with the tabs of the window.
    pub populate: bool,
}

/// A script or a style sheet of an injection: the URL of its file, or empty for code, and its text.
#[repr(C)]
pub struct FfiInjectionFile {
    pub url: FfiBytes,
    pub source: FfiBytes,
}

/// The most bytes of the files that one injection reads.
const MAX_INJECTION_LENGTH: u64 = resource_path::MAX_RESOURCE_LENGTH;

/// The tabs that C++ lends, with their strings.
fn tabs_of<'a>(ffi_tabs: &[FfiTab], strings: &'a [TabStrings]) -> Vec<tabs::Tab<'a>> {
    ffi_tabs
        .iter()
        .zip(strings)
        .map(|(tab, strings)| tab.tab(strings))
        .collect()
}

/// # Safety
/// Each tab must lend its bytes for the call.
unsafe fn strings_of(ffi_tabs: &[FfiTab]) -> Vec<TabStrings> {
    // SAFETY: The caller lends the bytes of each tab.
    ffi_tabs.iter().map(|tab| unsafe { tab.strings() }).collect()
}

/// # Safety
/// `extension` must be live, `tabs` must point to `tab_count` tabs that lend their bytes for the call, and `on_event`
/// must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_placement_event(
    extension: &FfiExtension,
    event: &FfiPlacementEvent,
    tabs: *const FfiTab,
    tab_count: usize,
    model: &WindowModel,
    ctx: *mut c_void,
    on_event: unsafe extern "C" fn(ctx: *mut c_void, name: FfiBytes, arguments: FfiBytes),
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the tabs and their bytes.
        let (ffi_tabs, strings) = unsafe {
            let ffi_tabs = ak::slice_from_raw_parts(tabs, tab_count);
            (ffi_tabs, strings_of(ffi_tabs))
        };
        let tabs = tabs_of(ffi_tabs, &strings);
        for (name, arguments) in extension.tabs.placement_event_arguments(
            &event.event(),
            &tabs,
            &model.windows_for(extension.extension.private_browsing_allowed),
        ) {
            // SAFETY: The caller passes a callback for `ctx`.
            unsafe {
                on_event(
                    ctx,
                    FfiBytes::from_slice(name.as_bytes()),
                    FfiBytes::from_slice(arguments.as_bytes()),
                );
            }
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn web_extensions_extension_duplicate_tab_values(
    extension: &mut FfiExtension,
    source: u64,
    destination: u64,
) {
    abort_on_panic(|| {
        if let Some(values) = &mut extension.tabs.session_values {
            values.duplicate_tab(source, destination);
        }
    });
}

/// Keep the session values until the UI restores the entry or drops it from the recently closed list.
#[unsafe(no_mangle)]
pub extern "C" fn web_extensions_extension_keep_session_values(
    extension: &mut FfiExtension,
    model: &WindowModel,
    source: u64,
    is_window: bool,
) {
    abort_on_panic(|| {
        let Some(values) = &mut extension.tabs.session_values else {
            return;
        };
        if is_window {
            if let Some(id) = model.reported_window_id(source) {
                values.transfer(sessions::Target::Window(id), sessions::Target::ClosedWindow(source));
            }
        } else {
            values.transfer(sessions::Target::Tab(source), sessions::Target::ClosedTab(source));
        }
    });
}

/// A destination of zero means the entry won't be reopened.
#[unsafe(no_mangle)]
pub extern "C" fn web_extensions_extension_release_session_values(
    extension: &mut FfiExtension,
    model: &WindowModel,
    source: u64,
    is_window: bool,
    destination: u64,
) {
    abort_on_panic(|| {
        let Some(values) = &mut extension.tabs.session_values else {
            return;
        };
        let (from, to) = if is_window {
            (
                sessions::Target::ClosedWindow(source),
                model.reported_window_id(destination).map(sessions::Target::Window),
            )
        } else {
            (
                sessions::Target::ClosedTab(source),
                (destination != 0).then_some(sessions::Target::Tab(destination)),
            )
        };
        if let Some(to) = to {
            values.transfer(from, to);
        } else {
            values.forget(from);
        }
    });
}

/// Forget the values of a tab or window that went away, even if the extension listens for no events.
/// Return whether a tab left or became active in a window with its own toolbar button values.
#[unsafe(no_mangle)]
pub extern "C" fn web_extensions_extension_did_change_placement(
    extension: &mut FfiExtension,
    event: &FfiPlacementEvent,
) -> bool {
    abort_on_panic(|| {
        let has_window_values = |id| {
            extension
                .action
                .as_ref()
                .is_some_and(|action| action.has_window_values(id))
                || extension
                    .sidebar
                    .as_ref()
                    .is_some_and(|sidebar| sidebar.has_window_values(id))
        };
        let target = match event.kind {
            FfiPlacementEventKind::TabRemoved => sessions::Target::Tab(event.tab_id),
            FfiPlacementEventKind::WindowRemoved => {
                if let Some(action) = &mut extension.action {
                    action.clear_window(event.window_id);
                }
                if let Some(sidebar) = &mut extension.sidebar {
                    sidebar.clear_window(event.window_id);
                }
                sessions::Target::Window(event.window_id)
            }
            FfiPlacementEventKind::TabDetached => return has_window_values(event.other_id),
            FfiPlacementEventKind::TabActivated => return has_window_values(event.window_id),
            _ => return false,
        };
        if let Some(values) = &mut extension.tabs.session_values {
            values.forget(target);
        }
        false
    })
}

/// `sender_tab_id` and `sender_window_id` are 0 for none. See tabs::TabAccess::handle().
///
/// # Safety
/// `extension` must be live, the strings must lend their bytes for the call, `tabs` must point to `tab_count` tabs that
/// lend their bytes for the call, and `on_action` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_handle_tabs_request(
    extension: &mut FfiExtension,
    function: FfiBytes,
    arguments_json: FfiBytes,
    tabs: *const FfiTab,
    tab_count: usize,
    model: &mut WindowModel,
    sender_tab_id: u64,
    sender_window_id: u64,
    ctx: *mut c_void,
    on_action: unsafe extern "C" fn(ctx: *mut c_void, action: &FfiTabsAction),
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes and the tabs.
        let (function, arguments_json, ffi_tabs) = unsafe {
            (
                function.to_string_lossy(),
                arguments_json.to_string_lossy(),
                ak::slice_from_raw_parts(tabs, tab_count),
            )
        };
        // SAFETY: The caller lends the bytes of each tab.
        let strings = unsafe { strings_of(ffi_tabs) };
        let tabs = tabs_of(ffi_tabs, &strings);
        let caller = tabs::Caller {
            tab: (sender_tab_id != 0).then_some(sender_tab_id),
            window: (sender_window_id != 0).then_some(sender_window_id),
        };
        let (mut answer, unknown_tab_ids) = match extension.tabs.handle_request(
            &function,
            &arguments_json,
            &tabs,
            &model.windows_for(extension.extension.private_browsing_allowed),
            caller,
        ) {
            Ok(action) => (Ok(action), Vec::new()),
            Err(error) => (Err(error.message), error.unknown_tab_ids),
        };
        if let Ok(tabs::Action::Ui(tabs::UiRequest::MoveTabs(moves))) = &mut answer {
            model.to_strip_positions(moves);
        }
        // NB: The files of an injection are read here, as the Hub does it.
        let mut file_contents = Vec::new();
        if let Ok(tabs::Action::Inject { injection, .. }) = &answer {
            let mut length = 0u64;
            for source in &injection.sources {
                let tabs::InjectionSource::File { url, path } = source else {
                    file_contents.push(String::new());
                    continue;
                };
                let Ok(resource) = extension.extension.read_resource(path, ResourceAccess::All) else {
                    answer = Err(format!("The file {url} could not be read"));
                    break;
                };
                length = length.saturating_add(resource.contents.len() as u64);
                if length > MAX_INJECTION_LENGTH {
                    answer = Err("The files are too long".to_owned());
                    break;
                }
                file_contents.push(String::from_utf8_lossy(&resource.contents).into_owned());
            }
        }
        let files: Vec<FfiInjectionFile> = match &answer {
            Ok(tabs::Action::Inject { injection, .. }) => injection
                .sources
                .iter()
                .zip(&file_contents)
                .map(|(source, contents)| match source {
                    tabs::InjectionSource::Code(code) => FfiInjectionFile {
                        url: FfiBytes::from_slice(&[]),
                        source: FfiBytes::from_slice(code.as_bytes()),
                    },
                    tabs::InjectionSource::File { url, .. } => FfiInjectionFile {
                        url: FfiBytes::from_slice(url.as_bytes()),
                        source: FfiBytes::from_slice(contents.as_bytes()),
                    },
                })
                .collect(),
            _ => Vec::new(),
        };
        let mut action = FfiTabsAction {
            kind: FfiTabsActionKind::Result,
            tab_id: 0,
            set_opener: false,
            opener_tab_id: 0,
            frame_id: -1,
            document_ids: std::ptr::null(),
            document_id_count: 0,
            url: FfiBytes::from_slice(&[]),
            active: -1,
            muted: -1,
            discarded_title: FfiBytes::from_slice(&[]),
            auto_discardable: -1,
            zoom: 0.0,
            zoom_is_per_tab: false,
            jpeg_quality: -1,
            capture_rect: [0; 4],
            capture_scale: 0.0,
            bypass_cache: false,
            load_replace: false,
            tab_ids: std::ptr::null(),
            tab_id_count: 0,
            string: FfiBytes::from_slice(&[]),
            search_engine: FfiBytes::from_slice(&[]),
            files: std::ptr::null(),
            file_count: 0,
            frame_ids: std::ptr::null(),
            frame_id_count: 0,
            all_frames: false,
            match_about_blank: false,
            run_at: ContentScriptInjection::DocumentIdle,
            is_in_main_world: false,
            is_user_style_sheet: false,
            is_of_scripting_api: false,
            clone_result: false,
            opens_window: false,
            allow_scripts_to_close: false,
            pinned: -1,
            window_key: 0,
            window_id: 0,
            moves: std::ptr::null(),
            move_count: 0,
            urls: std::ptr::null(),
            url_count: 0,
            focused: -1,
            window_state: -1,
            is_popup: false,
            is_private: false,
            bounds: [0; 4],
            bounds_given: 0,
            draw_attention: false,
            set_title_preface: false,
            title_preface: FfiBytes::from_slice(&[]),
            populate: false,
        };
        let active_of = |active: Option<bool>| active.map_or(-1, i8::from);
        let moves: Vec<FfiTabMove> = match &answer {
            Ok(tabs::Action::Ui(tabs::UiRequest::MoveTabs(moves))) => moves
                .iter()
                .map(|step| FfiTabMove {
                    tab_id: step.tab_id,
                    from_key: step.from_key,
                    to_key: step.to_key,
                    index: step.index,
                })
                .collect(),
            // NB: A move of tab 0 is that of the tab that Create opens. Its index counts the tabs that extensions see, as
            //     that of tabs.move() does. It becomes a position in the strip of the UI once the tab is open, with
            //     web_extensions_window_model_strip_position(), as the strip may change before.
            Ok(tabs::Action::Create {
                placement: Some(placement),
                ..
            }) => placement
                .index
                .map(|index| FfiTabMove {
                    tab_id: 0,
                    from_key: placement.window_key,
                    to_key: placement.window_key,
                    index,
                })
                .into_iter()
                .collect(),
            _ => Vec::new(),
        };
        let urls: Vec<FfiBytes> = match &answer {
            Ok(tabs::Action::Ui(tabs::UiRequest::OpenWindow { urls, .. })) => {
                urls.iter().map(|url| FfiBytes::from_slice(url.as_bytes())).collect()
            }
            _ => Vec::new(),
        };
        let set_window = |action: &mut FfiTabsAction,
                          state: Option<WindowState>,
                          bounds: &tabs::PartialBounds,
                          title_preface: &Option<String>| {
            if let Some(prefix) = title_preface {
                action.set_title_preface = true;
                action.title_preface = FfiBytes::from_slice(prefix.as_bytes());
            }
            action.window_state = state.map_or(-1, |state| state as i8);
            for (index, bound) in bounds.iter().enumerate() {
                if let Some(bound) = bound {
                    action.bounds[index] = *bound;
                    action.bounds_given |= 1 << index;
                }
            }
        };
        match &answer {
            Ok(tabs::Action::Result(json)) => action.string = FfiBytes::from_slice(json.as_bytes()),
            Ok(tabs::Action::MoveInSuccession {
                tab_ids,
                reference,
                append,
                insert,
            }) => {
                model.move_in_succession(tab_ids, *reference, *append, *insert);
                action.string = FfiBytes::from_slice(b"null");
            }
            Err(message) => {
                action.kind = FfiTabsActionKind::Error;
                action.string = FfiBytes::from_slice(message.as_bytes());
                action.tab_ids = unknown_tab_ids.as_ptr();
                action.tab_id_count = unknown_tab_ids.len();
            }
            Ok(tabs::Action::Create {
                url,
                active,
                muted,
                source_tab,
                opens_window,
                discarded_title,
                allow_scripts_to_close,
                placement,
            }) => {
                action.kind = FfiTabsActionKind::Create;
                action.allow_scripts_to_close = *allow_scripts_to_close;
                action.discarded_title =
                    FfiBytes::from_slice(discarded_title.as_deref().unwrap_or_default().as_bytes());
                match source_tab {
                    Some(tabs::SourceTab::Opener(id)) => {
                        action.tab_id = *id;
                        action.set_opener = true;
                        action.opener_tab_id = *id;
                    }
                    Some(tabs::SourceTab::Related(id)) => action.tab_id = *id,
                    None => {}
                }
                action.url = FfiBytes::from_slice(url.as_deref().unwrap_or_default().as_bytes());
                action.active = i8::from(*active);
                action.muted = i8::from(*muted);
                action.opens_window = *opens_window;
                if let Some(placement) = placement {
                    action.window_key = placement.window_key;
                    if placement.pinned {
                        action.pinned = 1;
                    }
                    action.moves = moves.as_ptr();
                    action.move_count = moves.len();
                }
            }
            Ok(tabs::Action::Update {
                tab_id,
                url,
                active,
                load_replace,
                muted,
                auto_discardable,
                opener,
                successor,
                pinned,
            }) => {
                action.kind = FfiTabsActionKind::Update;
                action.load_replace = *load_replace;
                action.tab_id = *tab_id;
                action.url = FfiBytes::from_slice(url.as_deref().unwrap_or_default().as_bytes());
                action.active = active_of(*active);
                action.muted = active_of(*muted);
                action.auto_discardable = active_of(*auto_discardable);
                if let Some(successor) = successor {
                    let id = match successor {
                        tabs::RelatedTabChange::Set(id) => Some(*id),
                        tabs::RelatedTabChange::Clear => None,
                    };
                    model.set_successor(*tab_id, id);
                }
                if let Some(opener) = opener {
                    action.set_opener = true;
                    action.opener_tab_id = match opener {
                        tabs::RelatedTabChange::Set(id) => *id,
                        tabs::RelatedTabChange::Clear => 0,
                    };
                }
                if let Some((pinned, key)) = pinned {
                    action.pinned = i8::from(*pinned);
                    action.window_key = *key;
                }
            }
            Ok(tabs::Action::Search {
                text,
                engine,
                tab_id,
                opens_window,
                window_key,
            }) => {
                action.kind = FfiTabsActionKind::Search;
                action.opens_window = *opens_window;
                action.string = FfiBytes::from_slice(text.as_bytes());
                action.search_engine = FfiBytes::from_slice(engine.as_deref().unwrap_or_default().as_bytes());
                action.tab_id = tab_id.unwrap_or(0);
                action.window_key = window_key.unwrap_or(0);
            }
            Ok(tabs::Action::ListSearchEngines) => action.kind = FfiTabsActionKind::ListSearchEngines,
            Ok(tabs::Action::Ui(request)) => match request {
                tabs::UiRequest::MoveTabs(_) => {
                    action.kind = FfiTabsActionKind::MoveTabs;
                    action.moves = moves.as_ptr();
                    action.move_count = moves.len();
                }
                tabs::UiRequest::ActivateTab {
                    tab_id,
                    window_key,
                    window_id,
                    populate,
                } => {
                    action.kind = FfiTabsActionKind::ActivateTab;
                    action.tab_id = *tab_id;
                    action.window_key = *window_key;
                    action.window_id = *window_id;
                    action.populate = *populate;
                }
                tabs::UiRequest::OpenWindow {
                    from_key,
                    allow_scripts_to_close,
                    title_preface,
                    tab_id,
                    state,
                    is_popup,
                    bounds,
                    is_private,
                    ..
                } => {
                    action.kind = FfiTabsActionKind::OpenWindow;
                    action.allow_scripts_to_close = *allow_scripts_to_close;
                    action.is_private = *is_private;
                    action.window_key = *from_key;
                    action.tab_id = tab_id.unwrap_or(0);
                    action.urls = urls.as_ptr();
                    action.url_count = urls.len();
                    action.is_popup = *is_popup;
                    set_window(&mut action, *state, bounds, title_preface);
                }
                tabs::UiRequest::ChangeWindow {
                    window_key,
                    title_preface,
                    window_id,
                    focused,
                    state,
                    bounds,
                    draw_attention,
                } => {
                    action.kind = FfiTabsActionKind::ChangeWindow;
                    action.window_key = *window_key;
                    action.window_id = *window_id;
                    action.focused = i8::from(*focused);
                    action.draw_attention = *draw_attention;
                    set_window(&mut action, *state, bounds, title_preface);
                }
                tabs::UiRequest::RemoveWindow { window_key } => {
                    action.kind = FfiTabsActionKind::RemoveWindow;
                    action.window_key = *window_key;
                }
            },
            Ok(tabs::Action::Discard(tab_ids)) => {
                action.kind = FfiTabsActionKind::Discard;
                action.tab_ids = tab_ids.as_ptr();
                action.tab_id_count = tab_ids.len();
            }
            Ok(tabs::Action::Remove(tab_ids)) => {
                action.kind = FfiTabsActionKind::Remove;
                action.tab_ids = tab_ids.as_ptr();
                action.tab_id_count = tab_ids.len();
            }
            Ok(tabs::Action::Traverse { tab_id, delta }) => {
                action.kind = if *delta < 0 {
                    FfiTabsActionKind::GoBack
                } else {
                    FfiTabsActionKind::GoForward
                };
                action.tab_id = *tab_id;
            }
            Ok(tabs::Action::SetZoomScope { tab_id, per_tab }) => {
                action.kind = FfiTabsActionKind::SetZoomScope;
                action.tab_id = *tab_id;
                action.zoom_is_per_tab = *per_tab;
            }
            Ok(tabs::Action::SetZoom { tab_id, zoom }) => {
                action.kind = FfiTabsActionKind::SetZoom;
                action.tab_id = *tab_id;
                action.zoom = *zoom;
            }
            Ok(tabs::Action::Capture {
                tab_id,
                jpeg_quality,
                rect,
                scale,
            }) => {
                action.kind = FfiTabsActionKind::Capture;
                action.tab_id = *tab_id;
                action.jpeg_quality = jpeg_quality.map_or(-1, |quality| quality as i8);
                action.capture_rect = rect.unwrap_or_default();
                action.capture_scale = *scale;
            }
            Ok(tabs::Action::DetectLanguage(tab_id)) => {
                action.kind = FfiTabsActionKind::DetectLanguage;
                action.tab_id = *tab_id;
            }
            Ok(tabs::Action::Reload { tab_id, bypass_cache }) => {
                action.kind = FfiTabsActionKind::Reload;
                action.tab_id = *tab_id;
                action.bypass_cache = *bypass_cache;
            }
            Ok(tabs::Action::SendMessage {
                tab_id,
                frame_id,
                document_id,
                message_json,
            }) => {
                action.kind = FfiTabsActionKind::DeliverMessage;
                action.tab_id = *tab_id;
                action.frame_id = frame_id.map_or(-1, |id| id as i64);
                action.document_ids = document_id.as_slice().as_flattened().as_ptr();
                action.document_id_count = document_id.as_slice().len();
                action.string = FfiBytes::from_slice(message_json.as_bytes());
            }
            Ok(tabs::Action::Connect {
                tab_id,
                frame_id,
                document_id,
                name_json,
            }) => {
                action.kind = FfiTabsActionKind::Connect;
                action.tab_id = *tab_id;
                action.frame_id = frame_id.map_or(-1, |id| id as i64);
                action.document_ids = document_id.as_slice().as_flattened().as_ptr();
                action.document_id_count = document_id.as_slice().len();
                action.string = FfiBytes::from_slice(name_json.as_bytes());
            }
            Ok(tabs::Action::Inject { tab_id, injection }) => {
                action.kind = match injection.kind {
                    tabs::InjectionKind::Script => FfiTabsActionKind::ExecuteScript,
                    tabs::InjectionKind::InsertStyleSheet => FfiTabsActionKind::InsertCss,
                    tabs::InjectionKind::RemoveStyleSheet => FfiTabsActionKind::RemoveCss,
                };
                action.tab_id = *tab_id;
                action.files = files.as_ptr();
                action.file_count = files.len();
                action.frame_ids = injection.frame_ids.as_ptr();
                action.frame_id_count = injection.frame_ids.len();
                action.document_ids = injection.document_ids.as_flattened().as_ptr();
                action.document_id_count = injection.document_ids.len();
                action.all_frames = injection.all_frames;
                action.match_about_blank = injection.match_about_blank;
                action.run_at = match injection.run_at {
                    RunAt::DocumentStart => ContentScriptInjection::DocumentStart,
                    RunAt::DocumentEnd => ContentScriptInjection::DocumentEnd,
                    RunAt::DocumentIdle => ContentScriptInjection::DocumentIdle,
                };
                action.is_in_main_world = injection.world == ContentScriptWorld::Main;
                action.is_user_style_sheet = injection.is_user_style_sheet;
                action.is_of_scripting_api = injection.is_of_scripting_api;
                action.clone_result = injection.clone_result;
            }
        }
        // SAFETY: The caller passes a callback for `ctx`.
        unsafe { on_action(ctx, &action) };
    });
}

/// # Safety
/// `extension` must be live, the tab must lend its bytes for the call, and `on_json` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_tab_json(
    extension: &FfiExtension,
    tab: &FfiTab,
    ctx: *mut c_void,
    on_json: OnString,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let strings = unsafe { tab.strings() };
        report(ctx, on_json, &extension.tabs.tab_json(&tab.tab(&strings)).to_string());
    });
}

/// # Safety
/// `extension` must be live, the tab must lend its bytes for the call, and `on_arguments` must be safe to call with
/// `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_tab_updated_event(
    extension: &FfiExtension,
    tab: &FfiTab,
    status: bool,
    url: bool,
    title: bool,
    fav_icon_url: bool,
    pinned: bool,
    audible: bool,
    muted: bool,
    discarded: bool,
    auto_discardable: bool,
    opener: bool,
    sharing_state: bool,
    ctx: *mut c_void,
    on_arguments: OnString,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let strings = unsafe { tab.strings() };
        let changes = tabs::Changes {
            status,
            url,
            title,
            fav_icon_url,
            pinned,
            audible,
            muted,
            discarded,
            auto_discardable,
            opener,
            sharing_state,
        };
        if let Some(arguments) = extension.tabs.updated_event_arguments(&tab.tab(&strings), changes) {
            report(ctx, on_arguments, &arguments);
        }
    });
}

/// # Safety
/// The URL must lend its bytes for the call, and the callbacks must accept the context and borrow their arguments.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_user_scripts_of_document(
    extension: &FfiExtension,
    url: FfiBytes,
    is_top_level: bool,
    ctx: *mut c_void,
    on_world: OnString,
    on_file: unsafe extern "C" fn(
        ctx: *mut c_void,
        injection: ContentScriptInjection,
        main: bool,
        path: FfiBytes,
        contents: FfiBytes,
    ),
) -> bool {
    abort_on_panic(|| {
        let Some(scripts) = &extension.user_scripts else {
            return false;
        };
        // SAFETY: The caller lends the URL.
        let url = unsafe { url.to_string_lossy() };
        if !extension.extension.manifest.permissions.has("userScripts")
            || !extension.tabs.may_inject_into(&url, None, false, None)
        {
            return false;
        }
        let mut shared = false;
        scripts.for_each_file_of_document(&url, is_top_level, |injection, world, file| {
            let main = world == ContentScriptWorld::Main;
            shared |= !main;
            // SAFETY: The files live throughout the call.
            unsafe {
                on_file(
                    ctx,
                    injection,
                    main,
                    FfiBytes::from_slice(file.path.as_bytes()),
                    FfiBytes::from_slice(file.contents.as_bytes()),
                );
            };
        });
        if !shared {
            return false;
        }
        report(
            ctx,
            on_world,
            &json!({
                "id":extension.extension.id, "manifest":{"manifest_version":3}, "messages":{},
                "userScriptWorld": scripts.world,
            })
            .to_string(),
        );
        scripts.world["messaging"] == true
    })
}

/// An empty `principal_url` is none. A file of a user script has the number of its registration, which is not 0, and the
/// JSON of its metadata, and the API script of the user scripts, if any go into the document, comes last.
///
/// # Safety
/// `extension` must be live, the strings must lend their bytes for the call, and `on_file` must be safe to call with
/// `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_content_scripts_of_document(
    extension: &FfiExtension,
    url: FfiBytes,
    principal_url: FfiBytes,
    fallback_url: FfiBytes,
    is_top_level: bool,
    ctx: *mut c_void,
    on_file: unsafe extern "C" fn(
        ctx: *mut c_void,
        injection: ContentScriptInjection,
        is_in_main_world: bool,
        user_script_number: u64,
        user_script_metadata_json: FfiBytes,
        path: FfiBytes,
        contents: FfiBytes,
    ),
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let (url, principal_url, fallback_url) = unsafe {
            (
                url.to_string_lossy(),
                principal_url.to_string_lossy(),
                fallback_url.to_string_lossy(),
            )
        };
        let principal_url = (!principal_url.is_empty()).then_some(principal_url.as_str());
        let fallback_url = (!fallback_url.is_empty()).then_some(fallback_url.as_str());
        let has_user_scripts = core::cell::Cell::new(false);
        // NB: The files of a user script come one after another, and only the first one has its metadata, so that it
        //     is sent once.
        let last_user_script_number = core::cell::Cell::new(0);
        let mut report_file = |injection: ContentScriptInjection,
                               world: ContentScriptWorld,
                               user_script: Option<&UserScript>,
                               file: &ContentScriptFile| {
            if user_script.is_some() {
                has_user_scripts.set(true);
            }
            let (path, contents) = (
                FfiBytes::from_slice(file.path.as_bytes()),
                FfiBytes::from_slice(file.contents.as_bytes()),
            );
            let (number, metadata_json) = user_script.map_or((0, FfiBytes::from_slice(&[])), |user_script| {
                let is_first_file = last_user_script_number.replace(user_script.number) != user_script.number;
                let metadata_json = if is_first_file {
                    user_script.metadata_json.as_bytes()
                } else {
                    &[]
                };
                (user_script.number, FfiBytes::from_slice(metadata_json))
            });
            // SAFETY: The caller passes a callback for `ctx`.
            unsafe {
                on_file(
                    ctx,
                    injection,
                    world == ContentScriptWorld::Main,
                    number,
                    metadata_json,
                    path,
                    contents,
                );
            };
        };
        extension.content_scripts.for_each_file_of_document(
            &extension.extension.content_scripts,
            &url,
            principal_url,
            fallback_url,
            is_top_level,
            |injection, world, file| report_file(injection, world, None, file),
        );
        if let Some(registered) = &extension.registered_content_scripts {
            registered.for_each_file_of_document(
                &url,
                principal_url,
                fallback_url,
                is_top_level,
                |effective_url, match_about_blank| {
                    extension
                        .tabs
                        .may_inject_into(effective_url, principal_url, match_about_blank, None)
                },
                &mut report_file,
            );
        }
        if has_user_scripts.get()
            && let Some(api_script) = &extension.extension.user_script_api_script
        {
            report_file(
                ContentScriptInjection::UserScriptApiScript,
                ContentScriptWorld::Isolated,
                None,
                api_script,
            );
        }
    });
}

/// An empty `principal_url` is none.
///
/// # Safety
/// `extension` must be live, and the strings must lend their bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_content_scripts_run_in_document(
    extension: &FfiExtension,
    url: FfiBytes,
    principal_url: FfiBytes,
    is_top_level: bool,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let (url, principal_url) = unsafe { (url.to_string_lossy(), principal_url.to_string_lossy()) };
        let principal_url = (!principal_url.is_empty()).then_some(principal_url.as_str());
        extension
            .content_scripts
            .run_in_document(&url, principal_url, is_top_level)
    })
}

/// An empty `principal_url` is none.
///
/// # Safety
/// `extension` must be live, and the strings must lend their bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_may_inject_into(
    extension: &FfiExtension,
    url: FfiBytes,
    principal_url: FfiBytes,
    match_about_blank: bool,
    tab_id: u64,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let (url, principal_url) = unsafe { (url.to_string_lossy(), principal_url.to_string_lossy()) };
        let principal_url = (!principal_url.is_empty()).then_some(principal_url.as_str());
        extension
            .tabs
            .may_inject_into(&url, principal_url, match_about_blank, Some(tab_id))
    })
}

impl FfiExtension {
    fn action_state(&self, page_action: bool) -> Option<&ActionState> {
        if page_action {
            self.page_action.as_ref()
        } else {
            self.action.as_ref()
        }
    }

    fn rule_observations(&self) -> Option<&declarative_net_request::Observations> {
        let rules = self.rules.as_ref()?;
        Some(rules.observations(&self.extension.manifest.permissions, self.tabs.active_tab_origins()))
    }

    fn grant_active_tab(&mut self, tab_id: u64, url: &str) -> bool {
        if !self.tabs.grant_active_tab(tab_id, url) {
            return false;
        }
        if let Some(rules) = &mut self.rules {
            rules.permissions_did_change();
        }
        true
    }
}

/// The user acted on the UI of the extension for the tab, which shows a page with the URL, see
/// TabAccess::grant_active_tab(). Returns whether the extension got host access to the tab.
///
/// # Safety
/// `extension` must be live, and the bytes must be lent for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_grant_active_tab(
    extension: &mut FfiExtension,
    tab_id: u64,
    url: FfiBytes,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let url = unsafe { url.to_string_lossy() };
        extension.grant_active_tab(tab_id, &url)
    })
}

#[repr(C)]
pub struct FfiTabChanges {
    pub revoked: bool,
    pub page_action_changed: bool,
}

/// The tab shows a page with the URL now, or is gone if `is_gone`, see TabAccess::tab_did_change().
///
/// # Safety
/// `extension` must be live, and the bytes must be lent for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_tab_did_change(
    extension: &mut FfiExtension,
    tab_id: u64,
    url: FfiBytes,
    is_gone: bool,
) -> FfiTabChanges {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let url = unsafe { url.to_string_lossy() };
        let url = (!is_gone).then_some(url.as_str());
        if is_gone && let Some(sidebar) = &mut extension.sidebar {
            sidebar.clear_tab(tab_id);
        }
        let page_action_changed = extension
            .page_action
            .as_mut()
            .is_some_and(|state| state.tab_url_changed(&extension.extension.manifest, tab_id, url));
        let revoked = extension.tabs.tab_did_change(tab_id, url);
        if revoked && let Some(rules) = &mut extension.rules {
            rules.permissions_did_change();
        }
        FfiTabChanges {
            revoked,
            page_action_changed,
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn web_extensions_extension_has_side_panel(
    extension: &FfiExtension,
    has_tab: bool,
    tab_id: u64,
) -> bool {
    abort_on_panic(|| {
        extension
            .sidebar
            .as_ref()
            .is_some_and(|sidebar| sidebar.has_panel(has_tab.then_some(tab_id)))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn web_extensions_extension_opens_sidebar_on_click(extension: &FfiExtension) -> bool {
    abort_on_panic(|| extension.sidebar.as_ref().is_some_and(|sidebar| sidebar.open_on_click))
}

/// # Safety
/// The caller lends the extension and accepts the title and path for the duration of the callback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_sidebar_state(
    extension: &FfiExtension,
    model: &WindowModel,
    window_id: u64,
    has_tab: bool,
    tab_id: u64,
    ctx: *mut c_void,
    on_state: unsafe extern "C" fn(
        ctx: *mut c_void,
        title: FfiBytes,
        path: FfiBytes,
        serial: u64,
        width: u32,
        height: u32,
        pixels: FfiBytes,
    ),
) {
    abort_on_panic(|| {
        let Some(sidebar) = &extension.sidebar else { return };
        let tab = has_tab.then_some(tab_id);
        if !sidebar.enabled(tab) {
            return;
        }
        // sidePanel.open({windowId}) uses that window's values without the active tab's overrides.
        let target = if window_id == 0 {
            action::Target::for_tab(tab, model)
        } else {
            action::Target {
                tab,
                window: Some(window_id),
            }
        };
        let Some(path) = sidebar.path(target) else { return };
        let title = sidebar.shown_title(target);
        let icon = sidebar.icon(target);
        // SAFETY: The caller accepts the strings and pixels for the call.
        unsafe {
            on_state(
                ctx,
                FfiBytes::from_slice(title.as_bytes()),
                FfiBytes::from_slice(path.as_bytes()),
                icon.map_or(0, |i| i.serial),
                icon.map_or(0, |i| i.width),
                icon.map_or(0, |i| i.height),
                FfiBytes::from_slice(icon.map_or(&[], |i| i.rgba.as_slice())),
            );
        };
    });
}

/// What the toolbar button of an extension shows for a tab, see action::ActionState::resolved(). Its texts are as the UI
/// may show them, and its icon is the one that the extension set, if it set one, as pixels of RGBA, four bytes each.
#[repr(C)]
pub struct FfiActionState {
    pub title: FfiBytes,
    pub badge_text: FfiBytes,
    /// The colors of the badge, which are the browser's own unless the extension set them.
    pub badge_background_color: [u8; 4],
    pub badge_background_color_is_set: bool,
    pub badge_text_color: [u8; 4],
    pub badge_text_color_is_set: bool,
    pub enabled: bool,
    pub opens_sidebar: bool,
    /// Empty if a click on the button opens no popup.
    pub popup_url_path: FfiBytes,
    /// Whether the popup is one that the extension set, rather than that of the manifest.
    pub popup_is_set: bool,
    /// 0 if the extension set no icon.
    pub icon_serial: u64,
    pub icon_width: u32,
    pub icon_height: u32,
    pub icon_rgba: FfiBytes,
}

/// # Safety
/// `extension` must be live, the strings must lend their bytes for the call, `tab_ids` must point to `tab_count` IDs,
/// and `on_answer` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_handle_action_request(
    extension: &mut FfiExtension,
    namespace: FfiBytes,
    function: FfiBytes,
    arguments_json: FfiBytes,
    tab_ids: *const u64,
    tab_count: usize,
    model: &WindowModel,
    current_window: u64,
    ctx: *mut c_void,
    on_answer: unsafe extern "C" fn(ctx: *mut c_void, is_error: bool, changed: bool, string: FfiBytes),
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes and the IDs.
        let (namespace, function, arguments_json, tab_ids) = unsafe {
            (
                namespace.to_string_lossy(),
                function.to_string_lossy(),
                arguments_json.to_string_lossy(),
                ak::slice_from_raw_parts(tab_ids, tab_count),
            )
        };
        let outcome = api::read_arguments(&namespace, &function, &arguments_json).and_then(|arguments| {
            let request = action::Request {
                namespace: &namespace,
                function: &function,
                arguments: &arguments,
                tab_ids,
                model,
                current_window: (current_window != 0).then_some(current_window),
            };
            let unavailable = || format!("The extension has no {namespace} API");
            if namespace == "sidebarAction" || namespace == "sidePanel" {
                extension
                    .sidebar
                    .as_mut()
                    .ok_or_else(unavailable)?
                    .handle(&extension.extension, request)
            } else {
                let action = if namespace == "pageAction" {
                    &mut extension.page_action
                } else {
                    &mut extension.action
                };
                action
                    .as_mut()
                    .ok_or_else(unavailable)?
                    .handle(&extension.extension, request)
            }
        });
        let (is_error, changed, string) = match outcome {
            Ok(outcome) => (false, outcome.changed, outcome.result.to_string()),
            Err(error) => (true, false, error),
        };
        // SAFETY: The caller passes a callback for `ctx`.
        unsafe { on_answer(ctx, is_error, changed, FfiBytes::from_slice(string.as_bytes())) };
    });
}

/// Without `has_tab`, the state for a tab without values of its own.
///
/// # Safety
/// `extension` must be live, and `on_state` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_action_state(
    extension: &FfiExtension,
    model: &WindowModel,
    page_action: bool,
    has_tab: bool,
    tab_id: u64,
    ctx: *mut c_void,
    on_state: unsafe extern "C" fn(ctx: *mut c_void, state: &FfiActionState),
) {
    abort_on_panic(|| {
        let Some(state) = extension.action_state(page_action) else {
            return;
        };
        let tab_id = has_tab.then_some(tab_id);
        let target = action::Target::for_tab(tab_id, model);
        let resolved = state.resolved(target);
        let shown = state.shown(&resolved);
        let icon = resolved.icon;
        let opens_sidebar = !page_action
            && extension.sidebar.as_ref().is_some_and(|sidebar| {
                sidebar.open_on_click && sidebar.enabled(tab_id) && sidebar.path(target).is_some()
            });
        let ffi_state = FfiActionState {
            title: FfiBytes::from_slice(shown.title.as_bytes()),
            badge_text: FfiBytes::from_slice(shown.badge_text.as_bytes()),
            badge_background_color: resolved.badge_background_color.unwrap_or_default(),
            badge_background_color_is_set: resolved.badge_background_color.is_some(),
            badge_text_color: resolved.badge_text_color.unwrap_or_default(),
            badge_text_color_is_set: resolved.badge_text_color.is_some(),
            enabled: resolved.enabled,
            opens_sidebar,
            popup_url_path: FfiBytes::from_slice(resolved.popup_url_path.unwrap_or_default().as_bytes()),
            popup_is_set: resolved.popup_is_set,
            icon_serial: icon.map_or(0, |icon| icon.serial),
            icon_width: icon.map_or(0, |icon| icon.width),
            icon_height: icon.map_or(0, |icon| icon.height),
            icon_rgba: FfiBytes::from_slice(icon.map_or(&[][..], |icon| &icon.rgba)),
        };
        // SAFETY: The caller passes a callback for `ctx`.
        unsafe { on_state(ctx, &ffi_state) };
    });
}

/// # Safety
/// `extension` must be live, and `on_namespace` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_action_namespace(
    extension: &FfiExtension,
    ctx: *mut c_void,
    on_namespace: OnString,
) {
    abort_on_panic(|| {
        if let Some(state) = &extension.action {
            report(ctx, on_namespace, state.namespace());
        }
    });
}

/// # Safety
/// `extension` must be live, and `on_tab` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_action_tabs(
    extension: &FfiExtension,
    model: &WindowModel,
    page_action: bool,
    ctx: *mut c_void,
    on_tab: unsafe extern "C" fn(ctx: *mut c_void, tab_id: u64),
) {
    abort_on_panic(|| {
        let Some(state) = extension.action_state(page_action) else {
            return;
        };
        for tab_id in state.tabs_with_values(model) {
            // SAFETY: The caller passes a callback for `ctx`.
            unsafe { on_tab(ctx, tab_id) };
        }
    });
}

/// # Safety
/// `extension` must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_clear_action_tab(extension: &mut FfiExtension, tab_id: u64) -> bool {
    abort_on_panic(|| {
        let action_changed = extension.action.as_mut().is_some_and(|state| state.clear_tab(tab_id));
        let page_action_changed = extension
            .page_action
            .as_mut()
            .is_some_and(|state| state.clear_tab(tab_id));
        action_changed || page_action_changed
    })
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    #[test]
    fn a_directory_that_is_not_utf8_fails_to_load() {
        use super::*;

        unsafe extern "C" fn record_error(ctx: *mut c_void, string: FfiBytes) {
            // SAFETY: The test passes a String for `ctx`, and lends the bytes for the call.
            unsafe { *(ctx as *mut String) = string.to_string_lossy() };
        }

        let mut registry = ExtensionRegistry::new(None, "en-US");
        let mut error = String::new();
        let directory = b"/nonexistent/\xff\xfe";
        // SAFETY: The registry is live, the bytes outlive the call, and the callback takes a String.
        let extension = unsafe {
            web_extensions_registry_load(
                &mut registry,
                FfiBytes::from_slice(directory),
                &mut error as *mut String as *mut c_void,
                record_error,
            )
        };
        assert!(extension.is_null());
        assert!(
            error.contains("is neither a directory nor a packed extension"),
            "{error}"
        );
    }

    #[test]
    fn text_of_extensions_reaches_the_terminal_without_control_characters() {
        assert_eq!(super::terminal_text("bad\u{1b}[2Jname\nnext"), "bad[2Jname next");
    }
}

/// Whether the manifest of the extension grants it the API permission with the name.
///
/// # Safety
/// `extension` must be live, and the name must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_has_api_permission(extension: &FfiExtension, name: FfiBytes) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let name = unsafe { name.to_string_lossy() };
        extension.extension.manifest.permissions.has(&name)
    })
}

fn arguments_of(arguments_json: &str) -> Result<Vec<Value>, String> {
    match serde_json::from_str::<Value>(arguments_json) {
        Ok(Value::Array(arguments)) => Ok(arguments),
        _ => Err("The arguments are not an array".to_owned()),
    }
}

/// What history.search() asks the UI for, see history::Search.
type OnHistorySearch =
    unsafe extern "C" fn(ctx: *mut c_void, text: FfiBytes, start_time: i64, end_time: i64, max_results: u32);

/// Reads a call of history.search() with the arguments, a JSON array, at the time `now`, in milliseconds since the
/// epoch. Calls `on_search` with what to ask the UI for, or `on_error` with the error of the call.
///
/// # Safety
/// `extension` must be live, the arguments must lend their bytes for the call, and the callbacks must be safe to call
/// with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_history_search(
    extension: &FfiExtension,
    arguments_json: FfiBytes,
    now: i64,
    ctx: *mut c_void,
    on_search: OnHistorySearch,
    on_error: OnString,
) {
    abort_on_panic(|| {
        if !extension.extension.manifest.permissions.has("history") {
            report(ctx, on_error, "The extension does not have the history permission");
            return;
        }
        // SAFETY: The caller lends the bytes.
        let arguments_json = unsafe { arguments_json.to_string_lossy() };
        match arguments_of(&arguments_json).and_then(|arguments| history::search(&arguments, now)) {
            // SAFETY: The caller passes a callback that is safe to call with `ctx`, and the text outlives the call.
            Ok(search) => unsafe {
                on_search(
                    ctx,
                    FfiBytes::from_slice(search.text.as_bytes()),
                    search.start_time,
                    search.end_time,
                    search.max_results,
                );
            },
            Err(error) => report(ctx, on_error, &error),
        }
    });
}

type OnHistoryVisit = unsafe extern "C" fn(
    ctx: *mut c_void,
    url: FfiBytes,
    title: FfiBytes,
    time: i64,
    transition: history::HistoryTransition,
);

/// Reads a call of history.addUrl() and passes the visit to the Hub.
///
/// # Safety
/// `extension` must be live, the arguments must lend their bytes for the call, and the callbacks must be safe to
/// call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_history_visit(
    extension: &FfiExtension,
    arguments_json: FfiBytes,
    now: i64,
    ctx: *mut c_void,
    on_visit: OnHistoryVisit,
    on_error: OnString,
) {
    abort_on_panic(|| {
        if !extension.extension.manifest.permissions.has("history") {
            report(ctx, on_error, "The extension does not have the history permission");
            return;
        }
        // SAFETY: The caller lends the bytes.
        let arguments_json = unsafe { arguments_json.to_string_lossy() };
        let result = arguments_of(&arguments_json).and_then(|arguments| {
            let visit = history::visit(&arguments, now)?;
            // SAFETY: The caller supplies the callback and the strings outlive the call.
            unsafe {
                on_visit(
                    ctx,
                    FfiBytes::from_slice(visit.url.as_bytes()),
                    FfiBytes::from_slice(visit.title.as_bytes()),
                    visit.time,
                    visit.transition,
                );
            }
            Ok(())
        });
        if let Err(error) = result {
            report(ctx, on_error, &error);
        }
    });
}

/// Calls `on_result` with the result of history.search(), see history::search_result().
///
/// # Safety
/// The pages must lend their bytes for the call, and `on_result` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_history_search_result(
    pages_json: FfiBytes,
    max_results: u32,
    ctx: *mut c_void,
    on_result: OnString,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let pages_json = unsafe { pages_json.to_string_lossy() };
        report(ctx, on_result, &history::search_result(&pages_json, max_results));
    });
}

/// Calls `on_event` with the arguments of history.onVisited, see history::visited_event(), if there are any.
///
/// # Safety
/// The page must lend its bytes for the call, and `on_event` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_history_visited_event(
    page_json: FfiBytes,
    ctx: *mut c_void,
    on_event: OnString,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let page_json = unsafe { page_json.to_string_lossy() };
        if let Some(arguments) = history::visited_event(&page_json) {
            report(ctx, on_event, &arguments);
        }
    });
}

/// Calls `on_event` with the arguments of history.onTitleChanged.
///
/// # Safety
/// Both strings must lend their bytes for the call, and `on_event` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_history_title_changed_event(
    url: FfiBytes,
    title: FfiBytes,
    ctx: *mut c_void,
    on_event: OnString,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends both strings.
        let (url, title) = unsafe { (url.to_string_lossy(), title.to_string_lossy()) };
        report(ctx, on_event, &history::title_changed_event(&url, &title));
    });
}

/// Calls `on_event` with the arguments of history.onVisitRemoved, see history::visit_removed_event(), for the URLs,
/// a JSON array of strings.
///
/// # Safety
/// The URLs must lend their bytes for the call, and `on_event` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_history_visit_removed_event(
    all_history: bool,
    urls_json: FfiBytes,
    ctx: *mut c_void,
    on_event: OnString,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let urls_json = unsafe { urls_json.to_string_lossy() };
        let urls: Vec<String> = serde_json::from_str(&urls_json).unwrap_or_default();
        report(ctx, on_event, &history::visit_removed_event(all_history, &urls));
    });
}

/// Reports the events of an edit to the bookmarks, as the name and the JSON of the arguments of each.
///
/// # Safety
/// The UI lends the JSON for the call, and `on_event` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_bookmark_events(
    change_json: FfiBytes,
    ctx: *mut c_void,
    on_event: unsafe extern "C" fn(ctx: *mut c_void, name: FfiBytes, arguments: FfiBytes),
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let change_json = unsafe { change_json.to_string_lossy() };
        bookmarks::events(&change_json, |name, arguments| {
            // SAFETY: The caller accepts the strings, which outlive the callback.
            unsafe {
                on_event(
                    ctx,
                    FfiBytes::from_slice(name.as_bytes()),
                    FfiBytes::from_slice(arguments.as_bytes()),
                );
            };
        });
    });
}

/// Checks a call of the function of the bookmarks API with the arguments, a JSON array, before the Hub asks the UI for
/// the bookmarks. Calls `on_edit` with the edit to make for a write, or `on_error` on failure.
///
/// # Safety
/// `extension` must be live, the strings must lend their bytes for the call, and the callbacks must be safe with
/// `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_bookmarks_request(
    extension: &FfiExtension,
    function: FfiBytes,
    arguments_json: FfiBytes,
    ctx: *mut c_void,
    on_edit: OnString,
    on_error: OnString,
) {
    abort_on_panic(|| {
        if !extension.extension.manifest.permissions.has("bookmarks") {
            report(ctx, on_error, "The extension does not have the bookmarks permission");
            return;
        }
        // SAFETY: The caller lends the bytes.
        let (function, arguments_json) = unsafe { (function.to_string_lossy(), arguments_json.to_string_lossy()) };
        match arguments_of(&arguments_json).and_then(|arguments| bookmarks::request(&function, &arguments)) {
            Ok(Some(edit)) => report(ctx, on_edit, &edit.to_string()),
            Ok(None) => {}
            Err(error) => report(ctx, on_error, &error),
        }
    });
}

/// Runs a call of the function of the bookmarks API with the arguments, a JSON array, on the bookmarks that the UI
/// gave, see bookmarks::handle(). Calls `on_answer` with the JSON of the result, or with the error of the call.
///
/// # Safety
/// The strings must lend their bytes for the call, and `on_answer` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_bookmarks_result(
    function: FfiBytes,
    arguments_json: FfiBytes,
    items_json: FfiBytes,
    ctx: *mut c_void,
    on_answer: unsafe extern "C" fn(ctx: *mut c_void, is_error: bool, string: FfiBytes),
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let (function, arguments_json) = unsafe { (function.to_string_lossy(), arguments_json.to_string_lossy()) };
        // NB: The bookmarks are bounded before they are read.
        if items_json.length > bookmarks::MAX_TREE_JSON_LENGTH {
            let message = "The bookmarks cannot be read";
            // SAFETY: The caller passes a callback that is safe to call with `ctx`.
            unsafe { on_answer(ctx, true, FfiBytes::from_slice(message.as_bytes())) };
            return;
        }
        // SAFETY: The caller lends the bytes.
        let items_json = unsafe { items_json.to_string_lossy() };
        let answer = arguments_of(&arguments_json)
            .and_then(|arguments| bookmarks::handle(&function, &arguments, &items_json))
            .map(|result| result.to_string());
        let (is_error, string) = match &answer {
            Ok(json) => (false, json),
            Err(error) => (true, error),
        };
        // SAFETY: The caller passes a callback that is safe to call with `ctx`, and the string outlives the call.
        unsafe { on_answer(ctx, is_error, FfiBytes::from_slice(string.as_bytes())) };
    });
}

/// Whether the extension can capture the document that the tab displays.
///
/// # Safety
/// `url` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_may_capture_tab(
    extension: &FfiExtension,
    tab_id: u64,
    url: FfiBytes,
    visible_only: bool,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let url = unsafe { url.to_string_lossy() };
        extension.tabs.may_capture_tab(tab_id, &url, visible_only)
    })
}

/// Whether a host permission of the extension grants the host of the URL.
///
/// # Safety
/// `url` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_has_host_permission(extension: &FfiExtension, url: FfiBytes) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let url = unsafe { url.to_string_lossy() };
        parse_url(&url).is_some_and(|url| extension.tabs.has_host_access(&url, None))
    })
}

/// Requests a list, a restore, or removal of a closed tab or window. A restore without a session ID
/// is for the last session closed.
///
/// # Safety
/// The strings must lend their bytes for the call, and the callbacks must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_sessions_request(
    extension: &FfiExtension,
    function: FfiBytes,
    arguments_json: FfiBytes,
    ctx: *mut c_void,
    on_list: unsafe extern "C" fn(ctx: *mut c_void, max_results: u64),
    on_restore: unsafe extern "C" fn(ctx: *mut c_void, closed_session_id: u64, has_closed_session_id: bool),
    on_forget: unsafe extern "C" fn(ctx: *mut c_void, window_id: i64, closed_session_id: u64, is_window: bool),
    on_error: OnString,
) {
    abort_on_panic(|| {
        if !extension.extension.manifest.permissions.has("sessions") {
            report(ctx, on_error, "The extension does not have the sessions permission");
            return;
        }
        // SAFETY: The caller lends the bytes.
        let (function, arguments_json) = unsafe { (function.to_string_lossy(), arguments_json.to_string_lossy()) };
        let request = arguments_of(&arguments_json)
            .and_then(|arguments| sessions::request(&function, &arguments, &extension.session_ids));
        // SAFETY: The caller passes callbacks that are safe to call with `ctx`.
        match request {
            Ok(sessions::Request::GetRecentlyClosed { max_results }) => unsafe { on_list(ctx, max_results) },
            Ok(sessions::Request::Restore { closed_session_id }) => unsafe {
                on_restore(ctx, closed_session_id.unwrap_or(0), closed_session_id.is_some());
            },
            Ok(sessions::Request::ForgetClosedTab {
                window_id,
                closed_session_id,
            }) => unsafe { on_forget(ctx, window_id, closed_session_id, false) },
            Ok(sessions::Request::ForgetClosedWindow { closed_session_id }) => unsafe {
                on_forget(ctx, 0, closed_session_id, true);
            },
            Err(error) => report(ctx, on_error, &error),
        }
    });
}

/// Calls `on_answer` with the answer of sessions.getRecentlyClosed() from the UI's list of closed sessions,
/// see sessions::recently_closed_result(), or with its error.
///
/// # Safety
/// The strings must lend their bytes for the call, and `on_answer` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_extension_sessions_recently_closed_result(
    extension: &mut FfiExtension,
    model: &WindowModel,
    closed_sessions_json: FfiBytes,
    max_results: u64,
    ctx: *mut c_void,
    on_answer: unsafe extern "C" fn(ctx: *mut c_void, is_error: bool, string: FfiBytes),
) {
    abort_on_panic(|| {
        let answer = if closed_sessions_json.length > sessions::MAX_CLOSED_SESSIONS_JSON_LENGTH {
            Err("The closed sessions are not available".to_owned())
        } else {
            // SAFETY: The caller lends the bytes.
            let closed_sessions_json = unsafe { closed_sessions_json.to_string_lossy() };
            let FfiExtension { tabs, session_ids, .. } = extension;
            sessions::recently_closed_result(&closed_sessions_json, max_results, session_ids, model, |url| {
                tabs.sees_closed_tab_url(url)
            })
            .map(|result| result.to_string())
        };
        let (is_error, string) = match &answer {
            Ok(json) => (false, json),
            Err(error) => (true, error),
        };
        // SAFETY: The caller passes a callback that is safe to call with `ctx`, and the string outlives the call.
        unsafe { on_answer(ctx, is_error, FfiBytes::from_slice(string.as_bytes())) };
    });
}
