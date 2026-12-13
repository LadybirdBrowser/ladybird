/*
 * Copyright (c) 2022-2023, networkException <networkexception@serenityos.org>
 * Copyright (c) 2024, Tim Ledbetter <timledbetter@gmail.com>
 * Copyright (c) 2024, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Fetching scripts, https://html.spec.whatwg.org/multipage/webappapis.html#fetching-scripts, and resolving module
//! specifiers, https://html.spec.whatwg.org/multipage/webappapis.html#resolving-a-module-specifier

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Utf16View, Vm, utf16_formatted};
use liburl_rust::{RustUrl, Url};

use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::{
    CppEnvironmentSettingsObject, current_settings_object, on_url, settings_object_argument,
};
use crate::bindings::realm_data::realm_data;
use crate::domurl::url::parse_url;
use crate::html::environments::add_module_to_resolved_module_set;
use crate::html::import_map::{ImportMap, ModuleSpecifierMap};

unsafe extern "C" {
    /// The settings object of the HTML::Script.
    fn web_html_script_settings_object(script: *mut c_void) -> *mut c_void;

    /// Calls `on_url` with the base URL of the HTML::Script, if it has one.
    fn web_html_script_base_url(
        script: *mut c_void,
        base_url: *mut c_void,
        on_url: unsafe extern "C" fn(*mut c_void, *const RustUrl),
    );
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#settings-object
pub(crate) fn settings_object_of_script(script: NonNull<c_void>) -> CppEnvironmentSettingsObject {
    // SAFETY: The script is live, and keeps its settings object alive.
    unsafe { CppEnvironmentSettingsObject::from_raw(web_html_script_settings_object(script.as_ptr())) }
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#concept-script-base-url
pub(crate) fn base_url_of_script(script: NonNull<c_void>) -> Option<Url> {
    let mut base_url: Option<Url> = None;
    // SAFETY: The script is live, and the base URL outlives the call.
    unsafe { web_html_script_base_url(script.as_ptr(), (&raw mut base_url).cast(), on_url) };
    base_url
}

/// Returns the URL, or the message of the TypeError that the algorithm throws.
/// https://html.spec.whatwg.org/multipage/webappapis.html#resolve-a-module-specifier
pub(crate) fn resolve_a_module_specifier(
    vm: &Vm,
    referring_script: Option<NonNull<c_void>>,
    specifier: Utf16View<'_>,
    world_realm: Option<Gc<Realm>>,
) -> Result<Url, Utf16String> {
    // 1. Let settingsObject and baseURL be null.
    let (settings_object, base_url) = match referring_script {
        // 2. If referringScript is not null, then:
        Some(referring_script) => (
            // 1. Set settingsObject to referringScript's settings object.
            settings_object_of_script(referring_script),
            // 2. Set baseURL to referringScript's base URL.
            base_url_of_script(referring_script).expect("a script that imports modules has a base URL"),
        ),
        // 3. Otherwise:
        None => {
            // 1. Assert: there is a current realm.
            // NB: current_settings_object() asserts this.

            // 2. Set settingsObject to the current settings object.
            let settings_object = current_settings_object(vm);

            // 3. Set baseURL to settingsObject's API base URL.
            let base_url = settings_object.api_base_url();
            (settings_object, base_url)
        }
    };

    // INTEROP: Script of a wrapper world other than the main one, such as the content script of an extension, resolves
    //          its specifiers without the import maps of the page, which only govern the page's own script, and they do
    //          not add to the page's resolved module set.
    let is_of_another_world = world_realm.is_some();

    // 4. Let importMap be an empty import map.
    let empty_import_map = ImportMap::default();

    // 5. If settingsObject's global object implements Window, then set importMap to settingsObject's global object's
    //    import map.
    // NB: Only a Window's import map is ever modified from the initial empty one.
    let data = realm_data(vm, settings_object.realm());
    let import_map_of_global = data.import_map.borrow();
    let import_map = if is_of_another_world {
        &empty_import_map
    } else {
        &*import_map_of_global
    };

    // 6. Let serializedBaseURL be baseURL, serialized.
    let serialized_base_url = Utf16String::from_utf8(base_url.as_str());

    // 7. Let asURL be the result of resolving a URL-like module specifier given specifier and baseURL.
    let as_url = resolve_a_url_like_module_specifier(specifier, &base_url);

    // 8. Let normalizedSpecifier be the serialization of asURL, if asURL is non-null; otherwise, specifier.
    let normalized_specifier = match &as_url {
        Some(as_url) => Utf16String::from_utf8(as_url.as_str()),
        None => specifier.to_utf16_string(),
    };

    // 9. Let result be a URL-or-null, initially null.
    let mut result = None;

    // 10. For each scopePrefix → scopeImports of importMap's scopes:
    for (scope_prefix, scope_imports) in &import_map.scopes {
        // 1. If scopePrefix is serializedBaseURL, or if scopePrefix ends with U+002F (/) and scopePrefix is a code unit
        //    prefix of serializedBaseURL, then:
        if scope_prefix.applies_to(&serialized_base_url) {
            // 1. Let scopeImportsMatch be the result of resolving an imports match given normalizedSpecifier, asURL, and
            //    scopeImports.
            let scope_imports_match = resolve_an_imports_match(&normalized_specifier, as_url.as_ref(), scope_imports)?;

            // 2. If scopeImportsMatch is not null, then set result to scopeImportsMatch, and break.
            if scope_imports_match.is_some() {
                result = scope_imports_match;
                break;
            }
        }
    }

    // 11. If result is null, set result to the result of resolving an imports match given normalizedSpecifier, asURL,
    //     and importMap's imports.
    if result.is_none() {
        result = resolve_an_imports_match(&normalized_specifier, as_url.as_ref(), &import_map.imports)?;
    }

    // 12. If result is null, set it to asURL.
    // NOTE: By this point, if result was null, specifier wasn't remapped to anything by importMap, but it might have
    //       been able to be turned into a URL.
    let result = result.or_else(|| as_url.clone());

    // 13. If result is not null, then:
    if let Some(result) = result {
        // 1. Add module to resolved module set given settingsObject, serializedBaseURL, normalizedSpecifier, and asURL.
        if !is_of_another_world {
            add_module_to_resolved_module_set(
                vm,
                &settings_object,
                serialized_base_url,
                normalized_specifier,
                as_url.as_ref(),
            );
        }

        // 2. Return result.
        return Ok(result);
    }

    // 14. Throw a TypeError indicating that specifier was a bare specifier, but was not remapped to anything by
    //     importMap.
    Err(utf16_formatted(
        "Failed to resolve non relative module specifier '{}' from an import map.",
        &[&specifier],
    ))
}

/// Returns the URL or null, or the message of the TypeError that the algorithm throws.
/// https://html.spec.whatwg.org/multipage/webappapis.html#resolving-an-imports-match
fn resolve_an_imports_match(
    normalized_specifier: &Utf16String,
    as_url: Option<&Url>,
    specifier_map: &ModuleSpecifierMap,
) -> Result<Option<Url>, Utf16String> {
    let normalized_specifier = Utf16View::of_string(normalized_specifier);
    let blocked_by_a_null_entry = |specifier_key: Utf16View<'_>| {
        utf16_formatted(
            "Import resolution of '{}' was blocked by a null entry.",
            &[&specifier_key],
        )
    };

    // 1. For each specifierKey → resolutionResult of specifierMap:
    for (specifier_key, resolution_result) in specifier_map {
        // 1. If specifierKey is normalizedSpecifier, then:
        if specifier_key.view() == normalized_specifier {
            // 1. If resolutionResult is null, then throw a TypeError indicating that resolution of specifierKey was
            //    blocked by a null entry.
            let Some(resolution_result) = resolution_result else {
                return Err(blocked_by_a_null_entry(specifier_key.view()));
            };

            // 2. Assert: resolutionResult is a URL.
            // 3. Return resolutionResult.
            return Ok(Some(resolution_result.clone()));
        }

        // 2. If all of the following are true:
        //    - specifierKey ends with U+002F (/);
        //    - specifierKey is a code unit prefix of normalizedSpecifier; and
        //    - either asURL is null, or asURL is special,
        //    then:
        if specifier_key.ends_with_slash()
            && normalized_specifier.starts_with(specifier_key.view())
            && as_url.is_none_or(Url::is_special)
        {
            // 1. If resolutionResult is null, then throw a TypeError indicating that the resolution of specifierKey was
            //    blocked by a null entry.
            let Some(resolution_result) = resolution_result else {
                return Err(blocked_by_a_null_entry(specifier_key.view()));
            };

            // 2. Assert: resolutionResult is a URL.
            // 3. Let afterPrefix be the portion of normalizedSpecifier after the initial specifierKey prefix.
            // FIXME: Clarify if this is meant by the portion after the initial specifierKey prefix.
            let prefix_length = specifier_key.view().length_in_code_units();
            let after_prefix = normalized_specifier.substring_view(
                prefix_length,
                normalized_specifier.length_in_code_units() - prefix_length,
            );

            // 4. Assert: resolutionResult, serialized, ends with U+002F (/), as enforced during parsing.
            assert!(resolution_result.as_str().ends_with('/'));

            // 5. Let url be the result of URL parsing afterPrefix with resolutionResult.
            // 6. If url is failure, then throw a TypeError indicating that resolution of normalizedSpecifier was
            //    blocked since the afterPrefix portion could not be URL-parsed relative to the resolutionResult mapped
            //    to by the specifierKey prefix.
            // 7. Assert: url is a URL.
            let Some(url) = parse_url(after_prefix, Some(resolution_result)) else {
                return Err(utf16_formatted(
                    "Could not resolve '{}' as the after prefix portion could not be URL-parsed.",
                    &[&normalized_specifier],
                ));
            };

            // 8. If the serialization of resolutionResult is not a code unit prefix of the serialization of url, then
            //    throw a TypeError indicating that the resolution of normalizedSpecifier was blocked due to it
            //    backtracking above its prefix specifierKey.
            if !url.as_str().starts_with(resolution_result.as_str()) {
                return Err(utf16_formatted(
                    "Could not resolve '{}' as it backtracks above its prefix specifierKey.",
                    &[&normalized_specifier],
                ));
            }

            // 9. Return url.
            return Ok(Some(url));
        }
    }

    // 2. Return null.
    Ok(None)
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#resolving-a-url-like-module-specifier
pub(crate) fn resolve_a_url_like_module_specifier(specifier: Utf16View<'_>, base_url: &Url) -> Option<Url> {
    // 1. If specifier starts with "/", "./", or "../", then:
    let starts_with = |prefix: &'static [u8]| specifier.starts_with(Utf16View::Ascii(prefix));
    if starts_with(b"/") || starts_with(b"./") || starts_with(b"../") {
        // 1. Let url be the result of URL parsing specifier with baseURL.
        let url = parse_url(specifier, Some(base_url));

        // 2. If url is failure, then return null.
        let url = url?;

        // 3. Return url.
        return Some(url);
    }

    // 2. Let url be the result of URL parsing specifier (with no base URL).
    let url = parse_url(specifier, None);

    // 3. If url is failure, then return null.
    let url = url?;

    // 4. Return url.
    Some(url)
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#resolving-a-module-integrity-metadata
fn resolve_a_module_integrity_metadata(vm: &Vm, url: &Url, settings_object_realm: Gc<Realm>) -> Utf16String {
    // 1. Let map be settingsObject's global object's import map.
    let data = realm_data(vm, settings_object_realm);
    let map = data.import_map.borrow();

    // 2. If map's integrity[url] does not exist, then return the empty string.
    // 3. Return map's integrity[url].
    map.integrity
        .get(url)
        .cloned()
        .unwrap_or_else(|| Utf16String::from_utf8(""))
}

/// Resolves a module integrity metadata, as a raw AK::Utf16String that the caller owns.
/// https://html.spec.whatwg.org/multipage/webappapis.html#resolving-a-module-integrity-metadata
///
/// # Safety
///
/// `url` must be a valid URL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_resolve_a_module_integrity_metadata(
    url: &RustUrl,
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
) -> usize {
    let (vm, realm) = settings_object_argument(settings_object);
    // SAFETY: The caller lends a valid URL.
    let url = unsafe { url.to_url() };
    resolve_a_module_integrity_metadata(vm, &url, realm).into_raw()
}
