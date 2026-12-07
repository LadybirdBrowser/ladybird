/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Parsing import map strings, https://html.spec.whatwg.org/multipage/webappapis.html#parse-an-import-map-string. The
//! steps that work on URLs, and the maps of import maps that they sort and normalize the parsed value into, stay in
//! LibWeb's C++ code, in Libraries/LibWeb/HTML/Scripting/ImportMap.cpp.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{
    Array, ConsoleLogLevel, EmbedderCell, EmbedderClass, EmbedderValue, ErrorKind, Gc, JSONObject, Object, PropertyKey,
    Realm, Throw, Trace, Utf16View, Value, Vm, utf16_formatted,
};

use crate::bindings::cpp_cell::vm_of_cell;
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::with_temporary_execution_context;
use crate::bindings::lent_string::LentUtf16String;
use crate::html::exception_reporting::report_the_exception;

/// What web_html_import_map_normalize_specifier_map_entry() did.
const SPECIFIER_MAP_ENTRY_SET: u8 = 0;
const SPECIFIER_MAP_ENTRY_EMPTY_SPECIFIER_KEY: u8 = 1;
const SPECIFIER_MAP_ENTRY_ADDRESS_IS_NOT_A_STRING: u8 = 2;
const SPECIFIER_MAP_ENTRY_INVALID_ADDRESS: u8 = 3;
const SPECIFIER_MAP_ENTRY_ADDRESS_DOES_NOT_END_WITH_A_SLASH: u8 = 4;

/// What web_html_import_map_normalize_integrity_map_entry() did.
const INTEGRITY_MAP_ENTRY_SET: u8 = 0;
const INTEGRITY_MAP_ENTRY_KEY_FAILED_TO_RESOLVE: u8 = 1;
const INTEGRITY_MAP_ENTRY_VALUE_IS_NOT_A_STRING: u8 = 2;

unsafe extern "C" {
    /// Steps 2.1 to 2.7 of sorting and normalizing a module specifier map, for the entry of the specifier key, an
    /// AK::Utf16String that the call lends, whose value is the address, one as well, or a value that is not a string if
    /// it is 0. Returns one of SPECIFIER_MAP_ENTRY_*.
    fn web_html_import_map_normalize_specifier_map_entry(
        normalized: *mut c_void,
        specifier_key: usize,
        address: usize,
        base_url: *const c_void,
    ) -> u8;

    /// Steps 2.2 to 2.5 of sorting and normalizing scopes, for the scope prefix, an AK::Utf16String that the call lends.
    /// Returns the module specifier map to sort and normalize potentialSpecifierMap into, or null if the scope prefix URL
    /// was not parseable.
    fn web_html_import_map_normalize_scope(
        normalized: *mut c_void,
        scope_prefix: usize,
        base_url: *const c_void,
    ) -> *mut c_void;

    /// Steps 2.1 to 2.4 of normalizing a module integrity map, for the entry of the key, an AK::Utf16String that the
    /// call lends, whose value is the string, one as well, or a value that is not a string if it is 0. Returns one of
    /// INTEGRITY_MAP_ENTRY_*.
    fn web_html_import_map_normalize_integrity_map_entry(
        normalized: *mut c_void,
        key: usize,
        value: usize,
        base_url: *const c_void,
    ) -> u8;
}

/// The maps of an import map that C++ sorts and normalizes the parsed value into, and the base URL that it resolves the
/// URLs of the value with.
struct ImportMapMaps {
    imports: *mut c_void,
    scopes: *mut c_void,
    integrity: *mut c_void,
    base_url: *const c_void,
}

/// The exception that parsing an import map string threw.
enum ParseError {
    TypeError(Utf16String),
    Threw(Value),
}

impl From<Throw> for ParseError {
    fn from(throw: Throw) -> Self {
        Self::Threw(throw.value())
    }
}

/// Reports a warning to the console of the realm.
/// NB: Each console writes its warnings to the same debug output.
fn report_a_warning(_vm: &Vm, _realm: Gc<Realm>, message: Utf16View<'_>) {
    crate::html::debug_output::output_debug_message(ConsoleLogLevel::Warn, message);
}

/// Whether the JS value is an ordered map, https://infra.spec.whatwg.org/#ordered-map, which a JSON object ({}) was
/// parsed to.
fn value_is_ordered_map(value: Value) -> bool {
    value.is_object() && !value.as_object().is::<Array>()
}

/// The string that a value is, if it is one.
fn string_of(value: Value) -> Option<Utf16String> {
    value.is_string().then(|| value.as_string().utf16_string())
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#parse-an-import-map-string
fn parse_an_import_map_string(
    vm: &Vm,
    realm: Gc<Realm>,
    input: Utf16View<'_>,
    maps: &ImportMapMaps,
) -> Result<(), ParseError> {
    // 1. Let parsed be the result of parsing a JSON string to an Infra value given input.
    let parsed = JSONObject::parse_json(vm, input, None)?;

    // 2. If parsed is not an ordered map, then throw a TypeError indicating that the top-level value needs to be a JSON
    //    object.
    if !value_is_ordered_map(parsed) {
        return Err(ParseError::TypeError(Utf16String::from_ascii(
            b"The top-level value of an importmap needs to be a JSON object.",
        )));
    }
    let parsed_object = parsed.as_object();

    // 3. Let sortedAndNormalizedImports be an empty ordered map.
    // NB: C++ passes it, as maps.imports.

    // 4. If parsed["imports"] exists, then:
    let imports_key = PropertyKey::from_utf8("imports");
    if parsed_object.has_property(vm, &imports_key)? {
        let imports = parsed_object.get(vm, &imports_key)?;

        // 1. If parsed["imports"] is not an ordered map, then throw a TypeError indicating that the value for the
        //    "imports" top-level key needs to be a JSON object.
        if !value_is_ordered_map(imports) {
            return Err(ParseError::TypeError(Utf16String::from_ascii(
                b"The 'imports' top-level value of an importmap needs to be a JSON object.",
            )));
        }

        // 2. Set sortedAndNormalizedImports to the result of sorting and normalizing a module specifier map given
        //    parsed["imports"] and baseURL.
        sort_and_normalize_a_module_specifier_map(vm, realm, imports.as_object(), maps.imports, maps.base_url)?;
    }

    // 5. Let sortedAndNormalizedScopes be an empty ordered map.
    // NB: C++ passes it, as maps.scopes.

    // 6. If parsed["scopes"] exists, then:
    let scopes_key = PropertyKey::from_utf8("scopes");
    if parsed_object.has_property(vm, &scopes_key)? {
        let scopes = parsed_object.get(vm, &scopes_key)?;

        // 1. If parsed["scopes"] is not an ordered map, then throw a TypeError indicating that the value for the
        //    "scopes" top-level key needs to be a JSON object.
        if !value_is_ordered_map(scopes) {
            return Err(ParseError::TypeError(Utf16String::from_ascii(
                b"The 'scopes' top-level value of an importmap needs to be a JSON object.",
            )));
        }

        // 2. Set sortedAndNormalizedScopes to the result of sorting and normalizing scopes given parsed["scopes"] and
        //    baseURL.
        sort_and_normalize_scopes(vm, realm, scopes.as_object(), maps)?;
    }

    // 7. Let normalizedIntegrity be an empty ordered map.
    // NB: C++ passes it, as maps.integrity.

    // 8. If parsed["integrity"] exists, then:
    let integrity_key = PropertyKey::from_utf8("integrity");
    if parsed_object.has_property(vm, &integrity_key)? {
        let integrity = parsed_object.get(vm, &integrity_key)?;

        // 1. If parsed["integrity"] is not an ordered map, then throw a TypeError indicating that the value for the
        //    "integrity" top-level key needs to be a JSON object.
        if !value_is_ordered_map(integrity) {
            return Err(ParseError::TypeError(Utf16String::from_ascii(
                b"The 'integrity' top-level value of an importmap needs to be a JSON object.",
            )));
        }

        // 2. Set normalizedIntegrity to the result of normalizing a module integrity map given parsed["integrity"] and
        //    baseURL.
        normalize_a_module_integrity_map(vm, realm, integrity.as_object(), maps)?;
    }

    // 9. If parsed's keys contains any items besides "imports", "scopes", or "integrity", then the user agent should
    //    report a warning to the console indicating that an invalid top-level key was present in the import map.
    let parsed_keys = parsed_object.internal_own_property_keys(vm)?;
    for index in 0..parsed_keys.len() {
        let key = parsed_keys
            .get(index)
            .expect("the index is in bounds")
            .as_string()
            .utf16_string();
        if key == "imports" || key == "scopes" || key == "integrity" {
            continue;
        }
        let message = utf16_formatted("An invalid top-level key ({}) was present in the import map", &[&key]);
        report_a_warning(vm, realm, Utf16View::of_string(&message));
    }

    // 10. Return an import map whose imports are sortedAndNormalizedImports, whose scopes are sortedAndNormalizedScopes,
    //     and whose integrity are normalizedIntegrity.
    // NB: C++ creates it from the maps that it passed.
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#sorting-and-normalizing-a-module-specifier-map
fn sort_and_normalize_a_module_specifier_map(
    vm: &Vm,
    realm: Gc<Realm>,
    original_map: Gc<Object>,
    normalized: *mut c_void,
    base_url: *const c_void,
) -> Result<(), ParseError> {
    // 1. Let normalized be an empty ordered map.
    // NB: The caller passes it.

    // 2. For each specifierKey → value of originalMap:
    let specifier_keys = original_map.internal_own_property_keys(vm)?;
    for index in 0..specifier_keys.len() {
        let specifier_key = specifier_keys
            .get(index)
            .expect("the index is in bounds")
            .as_string()
            .utf16_string();
        let value = original_map.get(vm, &PropertyKey::from(&specifier_key))?;
        let address = string_of(value);

        // NB: C++ runs steps 1 to 7, and the warnings of those that report one are reported here.
        // SAFETY: The map and the base URL are those that C++ passed, and the strings are lent for the call.
        let result = unsafe {
            web_html_import_map_normalize_specifier_map_entry(
                normalized,
                specifier_key.raw_identity(),
                address.as_ref().map_or(0, Utf16String::raw_identity),
                base_url,
            )
        };
        match result {
            SPECIFIER_MAP_ENTRY_SET => {}
            // 1. The user agent may report a warning to the console indicating that specifier keys may not be the empty
            //    string.
            SPECIFIER_MAP_ENTRY_EMPTY_SPECIFIER_KEY => {
                report_a_warning(
                    vm,
                    realm,
                    Utf16View::of_string(&Utf16String::from_ascii(b"Specifier keys may not be empty")),
                );
            }
            // 1. The user agent may report a warning to the console indicating that addresses need to be strings.
            SPECIFIER_MAP_ENTRY_ADDRESS_IS_NOT_A_STRING => {
                report_a_warning(
                    vm,
                    realm,
                    Utf16View::of_string(&Utf16String::from_ascii(b"Addresses need to be strings")),
                );
            }
            // 1. The user agent may report a warning to the console indicating that the address was invalid.
            SPECIFIER_MAP_ENTRY_INVALID_ADDRESS => {
                report_a_warning(
                    vm,
                    realm,
                    Utf16View::of_string(&Utf16String::from_ascii(b"Address was invalid")),
                );
            }
            // 1. The user agent may report a warning to the console indicating that an invalid address was given for
            //    the specifier key specifierKey; since specifierKey ends with a slash, the address needs to as well.
            SPECIFIER_MAP_ENTRY_ADDRESS_DOES_NOT_END_WITH_A_SLASH => {
                let message = utf16_formatted(
                    "An invalid address was given for the specifier key ({}); since specifierKey ends with a slash, the address needs to as well",
                    &[&specifier_key],
                );
                report_a_warning(vm, realm, Utf16View::of_string(&message));
            }
            _ => unreachable!("LibWeb returns what normalizing the entry did"),
        }
    }

    // 3. Return the result of sorting in descending order normalized, with an entry a being less than an entry b if a's
    //    key is code unit less than b's key.
    // NB: C++ keeps normalized in this order.
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#sorting-and-normalizing-scopes
fn sort_and_normalize_scopes(
    vm: &Vm,
    realm: Gc<Realm>,
    original_map: Gc<Object>,
    maps: &ImportMapMaps,
) -> Result<(), ParseError> {
    // 1. Let normalized be an empty ordered map.
    // NB: C++ passes it, as maps.scopes.

    // 2. For each scopePrefix → potentialSpecifierMap of originalMap:
    let scope_prefixes = original_map.internal_own_property_keys(vm)?;
    for index in 0..scope_prefixes.len() {
        let scope_prefix = scope_prefixes
            .get(index)
            .expect("the index is in bounds")
            .as_string()
            .utf16_string();
        let potential_specifier_map = original_map.get(vm, &PropertyKey::from(&scope_prefix))?;

        // 1. If potentialSpecifierMap is not an ordered map, then throw a TypeError indicating that the value of the
        //    scope with prefix scopePrefix needs to be a JSON object.
        // FIXME: An array passes this check, but it is not an ordered map.
        if !potential_specifier_map.is_object() {
            return Err(ParseError::TypeError(utf16_formatted(
                "The value of the scope with the prefix '{}' needs to be a JSON object.",
                &[&scope_prefix],
            )));
        }

        // NB: C++ runs steps 2 to 4, and the start of step 5.
        // SAFETY: The map and the base URL are those that C++ passed, and the string is lent for the call.
        let scope_imports =
            unsafe { web_html_import_map_normalize_scope(maps.scopes, scope_prefix.raw_identity(), maps.base_url) };

        // 3. If scopePrefixURL is failure, then:
        if scope_imports.is_null() {
            // 1. The user agent may report a warning to the console that the scope prefix URL was not parseable.
            let message = utf16_formatted("The scope prefix URL ({}) was not parseable", &[&scope_prefix]);
            report_a_warning(vm, realm, Utf16View::of_string(&message));

            // 2. Continue.
            continue;
        }

        // 5. Set normalized[normalizedScopePrefix] to the result of sorting and normalizing a module specifier map
        //    given potentialSpecifierMap and baseURL.
        sort_and_normalize_a_module_specifier_map(
            vm,
            realm,
            potential_specifier_map.as_object(),
            scope_imports,
            maps.base_url,
        )?;
    }

    // 3. Return the result of sorting in descending order normalized, with an entry a being less than an entry b if a's
    //    key is code unit less than b's key.
    // NB: C++ keeps normalized in this order.
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#normalizing-a-module-integrity-map
fn normalize_a_module_integrity_map(
    vm: &Vm,
    realm: Gc<Realm>,
    original_map: Gc<Object>,
    maps: &ImportMapMaps,
) -> Result<(), ParseError> {
    // 1. Let normalized be an empty ordered map.
    // NB: C++ passes it, as maps.integrity.

    // 2. For each key → value of originalMap:
    let keys = original_map.internal_own_property_keys(vm)?;
    for index in 0..keys.len() {
        let key = keys
            .get(index)
            .expect("the index is in bounds")
            .as_string()
            .utf16_string();
        let value = string_of(original_map.get(vm, &PropertyKey::from(&key))?);

        // NB: C++ runs steps 1 to 4, and the warnings of those that report one are reported here.
        // SAFETY: The map and the base URL are those that C++ passed, and the strings are lent for the call.
        let result = unsafe {
            web_html_import_map_normalize_integrity_map_entry(
                maps.integrity,
                key.raw_identity(),
                value.as_ref().map_or(0, Utf16String::raw_identity),
                maps.base_url,
            )
        };
        match result {
            INTEGRITY_MAP_ENTRY_SET => {}
            // 1. The user agent may report a warning to the console indicating that the key failed to resolve.
            INTEGRITY_MAP_ENTRY_KEY_FAILED_TO_RESOLVE => {
                let message = utf16_formatted("Failed to resolve key ({})", &[&key]);
                report_a_warning(vm, realm, Utf16View::of_string(&message));
            }
            // 1. The user agent may report a warning to the console indicating that integrity metadata values need to
            //    be strings.
            INTEGRITY_MAP_ENTRY_VALUE_IS_NOT_A_STRING => {
                let message = utf16_formatted("Integrity metadata value for '{}' needs to be a string", &[&key]);
                report_a_warning(vm, realm, Utf16View::of_string(&message));
            }
            _ => unreachable!("LibWeb returns what normalizing the entry did"),
        }
    }

    // 3. Return normalized.
    Ok(())
}

/// The error to rethrow of an import map parse result,
/// https://html.spec.whatwg.org/multipage/webappapis.html#impr-error-to-rethrow, which C++ holds as an opaque cell.
#[derive(Trace)]
pub(crate) enum ImportMapErrorToRethrow {
    /// A TypeError with the message, which is created when the error is reported.
    TypeError(Utf16String),
    /// The exception that parsing threw.
    Exception(Value),
}

static IMPORT_MAP_ERROR_TO_RETHROW_CLASS: EmbedderClass<ImportMapErrorToRethrow> =
    EmbedderClass::new("HTMLImportMapErrorToRethrow");

impl EmbedderValue for ImportMapErrorToRethrow {
    const CLASS: &'static EmbedderClass<Self> = &IMPORT_MAP_ERROR_TO_RETHROW_CLASS;
}

/// Step 2 of https://html.spec.whatwg.org/multipage/webappapis.html#create-an-import-map-parse-result, which parses an
/// import map string in the realm of the settings object, as an HTML::TemporaryExecutionContext of the realm does,
/// given the input and the base URL, a URL::URL that C++ lends, catching any exceptions. Sorts and normalizes the
/// imports, the scopes and the integrity of the import map into the maps that C++ passes and returns null, or returns
/// the error to rethrow if parsing threw, as an unrooted cell.
///
/// # Safety
///
/// The settings object, the URL and the maps must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_parse_import_map_string(
    settings_object: *mut c_void,
    input: LentUtf16String<'_>,
    base_url: *const c_void,
    imports: *mut c_void,
    scopes: *mut c_void,
    integrity: *mut c_void,
) -> *mut c_void {
    // SAFETY: The caller passes the live settings object.
    let vm = unsafe { vm_of_cell(settings_object) };
    // SAFETY: As above.
    let realm = unsafe { CppEnvironmentSettingsObject::from_raw(settings_object) }.realm();
    let input = input.to_utf16_string();
    let maps = ImportMapMaps {
        imports,
        scopes,
        integrity,
        base_url,
    };
    let result = with_temporary_execution_context(realm, || {
        parse_an_import_map_string(vm, realm, Utf16View::of_string(&input), &maps)
    });
    let error_to_rethrow = match result {
        Ok(()) => return core::ptr::null_mut(),
        Err(ParseError::TypeError(message)) => ImportMapErrorToRethrow::TypeError(message),
        Err(ParseError::Threw(value)) => ImportMapErrorToRethrow::Exception(value),
    };
    IMPORT_MAP_ERROR_TO_RETHROW_CLASS
        .allocate(vm, |_| error_to_rethrow)
        .as_ptr()
        .cast()
}

/// Step 1 of https://html.spec.whatwg.org/multipage/webappapis.html#register-an-import-map, given the error to rethrow
/// of the import map parse result, which is not null, and the relevant settings object of global: reports the exception
/// given by the error to rethrow in the realm of the settings object.
///
/// # Safety
///
/// The error to rethrow and the settings object must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_report_import_map_error_to_rethrow(
    error_to_rethrow: NonNull<c_void>,
    settings_object: *mut c_void,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes the live settings object.
    let realm = unsafe { CppEnvironmentSettingsObject::from_raw(settings_object) }.realm();
    // SAFETY: The caller passes a live error to rethrow, which is an ImportMapErrorToRethrow cell.
    let error_to_rethrow =
        unsafe { Gc::from_non_null(error_to_rethrow.cast::<EmbedderCell<ImportMapErrorToRethrow>>()) };
    let exception = match &**error_to_rethrow {
        ImportMapErrorToRethrow::TypeError(message) => Value::from_object(
            ErrorKind::TypeError
                .create(vm, realm, message.clone())
                .upcast::<Object>(),
        ),
        ImportMapErrorToRethrow::Exception(value) => *value,
    };
    report_the_exception(vm, exception, realm);
}

/// Reports a warning about merging import maps to the console of the realm of the settings object, given the message,
/// an AK::Utf16String that the call lends.
///
/// # Safety
///
/// The settings object must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_report_an_import_map_warning(
    settings_object: *mut c_void,
    message: LentUtf16String<'_>,
) {
    // SAFETY: The caller passes the live settings object.
    let vm = unsafe { vm_of_cell(settings_object) };
    // SAFETY: As above.
    let realm = unsafe { CppEnvironmentSettingsObject::from_raw(settings_object) }.realm();
    let message = message.to_utf16_string();
    report_a_warning(vm, realm, Utf16View::of_string(&message));
}
