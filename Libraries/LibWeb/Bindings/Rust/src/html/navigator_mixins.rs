/*
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2024, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2024, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2024, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The steps of the mixins that Navigator and WorkerNavigator include: NavigatorID, NavigatorLanguage,
//! NavigatorOnLine, NavigatorConcurrentHardware, NavigatorDeviceMemory, NavigatorStorage, NavigatorLocks, and
//! GlobalPrivacyControl. Navigator, which is implemented in C++, and WorkerNavigator run them on the relevant settings
//! object of the navigator.

use core::cell::RefCell;
use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace, Vm};
use libsnapshot_rust::Snapshot;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::{FrozenArray, WorldArrays};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::{NavigatorCompatibilityMode, Ref, navigator_compatibility_mode};
use crate::bindings::world::{BrandedCallContext, StoredValue};
use crate::html::window_or_worker_global_scope::global_scope_object_in;
use crate::storage_api::storage_manager::StorageManager;
use crate::web_locks::lock_manager::LockManager;

unsafe extern "C" {
    /// The environment default `User-Agent` value of the settings object, as the UTF-8 bytes that LibWeb lends for the
    /// call.
    fn web_html_environment_default_user_agent_value(
        settings: *mut c_void,
        context: *mut c_void,
        on_value: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>),
    );
    /// The platform that the user agent reports, as the bytes that LibWeb lends for the call.
    fn web_html_default_platform(context: *mut c_void, on_value: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>));
    /// The preferred languages of the user, each as the bytes that LibWeb lends for the call.
    fn web_html_preferred_languages(
        context: *mut c_void,
        on_language: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>),
    );
    safe fn web_html_global_privacy_control_enabled() -> bool;
    safe fn web_html_hardware_concurrency() -> u32;
    safe fn web_html_physical_memory_bytes() -> u64;
}

unsafe extern "C" fn on_bytes(bytes: *mut c_void, value: ak::Span<'_, u8>) {
    // SAFETY: bytes is the vector of the caller, and LibWeb lends the value for the call.
    unsafe { (*bytes.cast::<Vec<u8>>()).extend_from_slice(value.as_slice()) };
}

unsafe extern "C" fn on_language(languages: *mut c_void, language: ak::Span<'_, u8>) {
    // SAFETY: languages is the vector of the caller, and LibWeb lends the language for the call.
    unsafe { (*languages.cast::<Vec<Utf16String>>()).push(Utf16String::from_latin1(language.as_slice())) };
}

/// The environment default `User-Agent` value of the settings object, as UTF-8 bytes.
fn environment_default_user_agent_value(settings: &CppEnvironmentSettingsObject) -> Vec<u8> {
    let mut value = Vec::new();
    // SAFETY: The settings object is live, and the value outlives the call.
    unsafe { web_html_environment_default_user_agent_value(settings.as_ptr(), (&raw mut value).cast(), on_bytes) };
    value
}

// https://html.spec.whatwg.org/multipage/system-state.html#dom-navigator-appcodename
pub(crate) fn app_code_name() -> Utf16String {
    Utf16String::from_ascii(b"Mozilla")
}

// https://html.spec.whatwg.org/multipage/system-state.html#dom-navigator-appname
pub(crate) fn app_name() -> Utf16String {
    Utf16String::from_ascii(b"Netscape")
}

// https://html.spec.whatwg.org/multipage/system-state.html#dom-navigator-appversion
pub(crate) fn app_version(settings: &CppEnvironmentSettingsObject) -> Utf16String {
    // 1. Let userAgent be this's relevant settings object's environment default `User-Agent` value.
    let user_agent = environment_default_user_agent_value(settings);

    // 2. If userAgent does not start with `Mozilla/5.0 (`, then return the empty string.
    if !user_agent.starts_with(b"Mozilla/5.0 (") {
        return Utf16String::default();
    }

    // 3. Let trail be the substring of userAgent, isomorphic decoded, that follows the "Mozilla/" prefix.
    let trail = &user_agent[b"Mozilla/".len()..];

    // 4. -> If the navigator compatibility mode is Chrome or WebKit
    match navigator_compatibility_mode() {
        NavigatorCompatibilityMode::Chrome | NavigatorCompatibilityMode::WebKit => {
            // Return trail.
            Utf16String::from_latin1(trail)
        }
        //    -> If the navigator compatibility mode is Gecko
        NavigatorCompatibilityMode::Gecko => {
            // If trail starts with "5.0 (Windows", then return "5.0 (Windows)".
            if trail.starts_with(b"5.0 (Windows") {
                return Utf16String::from_ascii(b"5.0 (Windows)");
            }

            // Otherwise, return the prefix of trail up to but not including the first U+003B (;), concatenated with
            // the character U+0029 RIGHT PARENTHESIS. For example, "5.0 (Macintosh)", "5.0 (Android 10)", or
            // "5.0 (X11)".
            if let Some(index) = trail.iter().position(|byte| *byte == b';') {
                let mut output = trail[..index].to_vec();
                output.push(b')');
                return Utf16String::from_latin1(&output);
            }
            Utf16String::from_latin1(trail)
        }
    }
}

// https://html.spec.whatwg.org/multipage/system-state.html#dom-navigator-platform
pub(crate) fn platform() -> Utf16String {
    // Must return a string representing the platform on which the browser is executing (e.g. "MacIntel", "Win32",
    // "Linux x86_64", "Linux armv81") or, for privacy and compatibility, a string that is commonly returned on another
    // platform.

    // FIXME: Use some portion of the user agent string to make spoofing work 100%
    let mut platform = Vec::new();
    // SAFETY: The platform outlives the call.
    unsafe { web_html_default_platform((&raw mut platform).cast(), on_bytes) };
    Utf16String::from_latin1(&platform)
}

// https://html.spec.whatwg.org/multipage/system-state.html#dom-navigator-product
pub(crate) fn product() -> Utf16String {
    Utf16String::from_ascii(b"Gecko")
}

// https://html.spec.whatwg.org/multipage/system-state.html#dom-navigator-productsub
pub(crate) fn product_sub() -> Utf16String {
    // Must return the appropriate string from the following list:
    match navigator_compatibility_mode() {
        // If the navigator compatibility mode is Chrome or WebKit
        NavigatorCompatibilityMode::Chrome | NavigatorCompatibilityMode::WebKit => {
            // The string "20030107".
            Utf16String::from_ascii(b"20030107")
        }
        // If the navigator compatibility mode is Gecko
        NavigatorCompatibilityMode::Gecko => {
            // The string "20100101".
            Utf16String::from_ascii(b"20100101")
        }
    }
}

// https://html.spec.whatwg.org/multipage/system-state.html#dom-navigator-useragent
pub(crate) fn user_agent(settings: &CppEnvironmentSettingsObject) -> Utf16String {
    // Must return the default `User-Agent` value.
    Utf16String::from_latin1(&environment_default_user_agent_value(settings))
}

// https://html.spec.whatwg.org/multipage/system-state.html#dom-navigator-vendor
pub(crate) fn vendor() -> Utf16String {
    // Must return the appropriate string from the following list:
    match navigator_compatibility_mode() {
        // If the navigator compatibility mode is Chrome
        NavigatorCompatibilityMode::Chrome => {
            // The string "Google Inc.".
            Utf16String::from_ascii(b"Google Inc.")
        }
        // If the navigator compatibility mode is Gecko
        NavigatorCompatibilityMode::Gecko => {
            // The empty string.
            Utf16String::default()
        }
        // If the navigator compatibility mode is WebKit
        NavigatorCompatibilityMode::WebKit => {
            // The string "Apple Computer, Inc.".
            Utf16String::from_ascii(b"Apple Computer, Inc.")
        }
    }
}

// https://html.spec.whatwg.org/multipage/system-state.html#dom-navigator-vendorsub
pub(crate) fn vendor_sub() -> Utf16String {
    Utf16String::default()
}

// https://html.spec.whatwg.org/multipage/system-state.html#dom-navigator-tainted
pub(crate) fn taint_enabled() -> bool {
    // "The taintEnabled() method must return false."
    false
}

// https://html.spec.whatwg.org/multipage/system-state.html#dom-navigator-oscpu
pub(crate) fn oscpu(settings: &CppEnvironmentSettingsObject) -> Utf16String {
    // The oscpu attribute's getter must return either the empty string or a string representing the platform on which
    // the browser is executing, e.g. "Windows NT 10.0; Win64; x64", "Linux x86_64".
    // NB: The platform tokens of the User-Agent string say what it claims to run on: the parenthesized list without the
    //     "Macintosh" and "X11" markers and without the "rv:" version, so "Intel Mac OS X 10.15" or "Linux x86_64".
    let user_agent = environment_default_user_agent_value(settings);
    let user_agent = String::from_utf8_lossy(&user_agent);
    let (Some(open), Some(close)) = (user_agent.find('('), user_agent.find(')')) else {
        return Utf16String::default();
    };
    if close <= open {
        return Utf16String::default();
    }

    let mut output = String::new();
    for token in user_agent[open + 1..close].split(';') {
        let token = token.trim_matches([' ', '\n', '\t', '\r', '\x0b', '\x0c']);
        if token.is_empty() || token == "Macintosh" || token == "X11" || token.starts_with("rv:") {
            continue;
        }
        if !output.is_empty() {
            output.push_str("; ");
        }
        output.push_str(token);
    }
    Utf16String::from_utf8(&output)
}

// NB: The build date every Gecko release reports since its build identifier was frozen.
pub(crate) fn build_id() -> Utf16String {
    Utf16String::from_ascii(b"20181001000000")
}

// https://html.spec.whatwg.org/multipage/system-state.html#dom-navigator-language
// FIXME: Honor WebDriver BiDi emulated language.
pub(crate) fn language() -> Utf16String {
    languages().into_iter().next().unwrap_or_default()
}

#[derive(Default, Trace)]
pub(crate) struct Languages {
    #[gc(untraced)]
    values: RefCell<Vec<Utf16String>>,
    arrays: WorldArrays,
}

impl Languages {
    pub(crate) fn get(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<FrozenArray> {
        let languages = languages();
        if *self.values.borrow() != languages {
            self.arrays.clear(cx.vm());
            self.values.replace(languages.clone());
        }
        self.arrays
            .get_or_create(cx, || FrozenArray::from_values(cx, languages))
    }

    pub(crate) fn saved(&self) -> Option<SavedLanguages> {
        self.arrays.array_of_main_world().map(|array| SavedLanguages {
            values: self.values.borrow().clone(),
            array,
        })
    }

    pub(crate) fn restore(&self, vm: &Vm, realm: Gc<Realm>, languages: SavedLanguages) {
        self.values.replace(languages.values);
        self.arrays.restore_array_of_realm(vm, realm, languages.array);
    }
}

/// What navigator.languages returns until the languages of the user are others.
#[derive(Snapshot)]
pub(crate) struct SavedLanguages {
    #[snapshot("values")]
    values: Vec<Utf16String>,
    #[snapshot("array")]
    array: StoredValue,
}

// https://html.spec.whatwg.org/multipage/system-state.html#dom-navigator-languages
// FIXME: Honor WebDriver BiDi emulated language.
pub(crate) fn languages() -> Vec<Utf16String> {
    let mut languages = Vec::new();
    // SAFETY: The languages outlive the call.
    unsafe { web_html_preferred_languages((&raw mut languages).cast(), on_language) };
    languages
}

// https://html.spec.whatwg.org/multipage/system-state.html#dom-navigator-online
// FIXME: Reflect actual connectivity status.
pub(crate) fn on_line() -> bool {
    true
}

// https://html.spec.whatwg.org/multipage/workers.html#dom-navigator-hardwareconcurrency
pub(crate) fn hardware_concurrency() -> u64 {
    // The navigator.hardwareConcurrency attribute's getter must return a number between 1 and the number of logical
    // processors potentially available to the user agent. If this cannot be determined, the getter must return 1.
    // User agents should err toward exposing the number of logical processors available, using lower values only in
    // cases where there are user-agent specific limits in place (such as a limitation on the number of workers that
    // can be created) or when the user agent desires to limit fingerprinting possibilities.
    let logical_processors = web_html_hardware_concurrency();

    // NB: In WebKit mode, the count is capped the way the claimed engine caps it: 8 on a machine with eight or more
    //     logical processors, and 4 on the rest. The real count would single the navigator out as not that engine.
    //     But the count never exceeds the real one, which the spec's range above forbids.
    if navigator_compatibility_mode() == NavigatorCompatibilityMode::WebKit {
        return u64::from(logical_processors.min(if logical_processors < 8 { 4 } else { 8 }));
    }
    u64::from(logical_processors)
}

// https://www.w3.org/TR/device-memory/#computing-device-memory-value
pub(crate) fn device_memory() -> f64 {
    // The value is calculated by using the actual device memory in MiB then rounding it to the nearest number where
    // only the most significant bit can be set and the rest are zeros (nearest power of two).
    let memory_in_bytes = web_html_physical_memory_bytes();
    let memory_in_mib = memory_in_bytes / (1024 * 1024);
    let required_bits = if memory_in_mib == 0 {
        1
    } else {
        u64::BITS - memory_in_mib.leading_zeros()
    };
    let lower_memory_in_mib = 1u64 << (required_bits - 1);
    let upper_memory_in_mib = 1u64 << required_bits;
    let rounded_memory_in_mib =
        if upper_memory_in_mib.wrapping_sub(memory_in_mib) <= memory_in_mib.wrapping_sub(lower_memory_in_mib) {
            upper_memory_in_mib
        } else {
            lower_memory_in_mib
        };

    // Then dividing that number by 1024.0 to get the value in GiB.
    let memory_in_gib = rounded_memory_in_mib as f64 / 1024.0;

    // An upper bound and a lower bound should be set on the list of values.
    memory_in_gib.clamp(1.0, 4.0)
}

// https://storage.spec.whatwg.org/#dom-navigatorstorage-storage
pub(crate) fn storage(settings: &CppEnvironmentSettingsObject) -> Ref<StorageManager> {
    // The storage getter steps are to return this’s relevant settings object’s StorageManager object.
    let vm = Vm::of_this_thread();
    let realm = settings.realm();
    global_scope_object_in(
        vm,
        realm,
        |objects| &objects.storage_manager,
        || StorageManager::create(vm, realm),
    )
}

// https://w3c.github.io/web-locks/#dom-navigatorlocks-locks
pub(crate) fn locks(settings: &CppEnvironmentSettingsObject) -> Ref<LockManager> {
    // The locks getter’s steps are to return this’s relevant settings object’s LockManager object.
    // NB: The lock manager is created in the principal realm of the settings object, as script of every world shares
    //     it.
    let vm = Vm::of_this_thread();
    let realm = settings.realm();
    global_scope_object_in(
        vm,
        realm,
        |objects| &objects.lock_manager,
        || LockManager::create(vm, realm),
    )
}

// https://w3c.github.io/gpc/#dom-globalprivacycontrol-globalprivacycontrol
pub(crate) fn global_privacy_control() -> bool {
    // The value is false if no Sec-GPC header field would be sent; otherwise, the value is true.
    web_html_global_privacy_control_enabled()
}
