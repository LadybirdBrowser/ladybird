/*
 * Copyright (c) 2022, networkException <networkexception@serenityos.org>
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2024, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Import maps, https://html.spec.whatwg.org/multipage/webappapis.html#import-maps

use core::cmp::Ordering;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::{BTreeMap, HashMap};

use ak::Utf16String;
use libjs_rust::api::{
    Array, ConsoleLogLevel, EmbedderCell, EmbedderClass, EmbedderValue, ErrorKind, Gc, JSONObject, Object, PropertyKey,
    Throw, Trace, Utf16View, Value, Vm, utf16_formatted,
};
use liburl_rust::Url;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::domurl;

use crate::bindings::interface::{
    realm_of_node_document, report_an_exception_to_global_object, with_temporary_execution_context,
};
use crate::bindings::realm_data::{RealmData, realm_data};
use crate::html::debug_output::output_debug_message;
use crate::html::environments::SpecifierResolution;
use crate::html::fetching::resolve_a_url_like_module_specifier;

/// A key of an ordered map, where a key that is code unit less than another is greater than it, so that iterating the
/// map goes over its keys in descending order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DescendingKey(Utf16String);

impl DescendingKey {
    pub(crate) fn view(&self) -> Utf16View<'_> {
        Utf16View::of_string(&self.0)
    }

    pub(crate) fn ends_with_slash(&self) -> bool {
        self.view().ends_with_code_unit(u16::from(b'/'))
    }

    /// Whether the key, a scope prefix, is the serialized base URL, or ends with U+002F (/) and is a code unit prefix of
    /// it.
    pub(crate) fn applies_to(&self, serialized_base_url: &Utf16String) -> bool {
        self.0 == *serialized_base_url
            || (self.ends_with_slash() && Utf16View::of_string(serialized_base_url).starts_with(self.view()))
    }

    /// Whether the key, a specifier of an import map, could have decided what the specifier of the record resolved to.
    fn governs(&self, record: &SpecifierResolution) -> bool {
        self.0 == record.specifier
            || (self.ends_with_slash()
                && Utf16View::of_string(&record.specifier).starts_with(self.view())
                && record.specifier_is_bare_or_url_like_that_is_special)
    }
}

impl Ord for DescendingKey {
    fn cmp(&self, other: &Self) -> Ordering {
        if self.view().is_code_unit_less_than(other.view()) {
            Ordering::Greater
        } else if self == other {
            Ordering::Equal
        } else {
            Ordering::Less
        }
    }
}

impl PartialOrd for DescendingKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl From<Utf16String> for DescendingKey {
    fn from(string: Utf16String) -> Self {
        Self(string)
    }
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#module-specifier-map
pub(crate) type ModuleSpecifierMap = BTreeMap<DescendingKey, Option<Url>>;

/// https://html.spec.whatwg.org/multipage/webappapis.html#import-map
#[derive(Debug, Default)]
pub(crate) struct ImportMap {
    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-import-map-imports
    pub(crate) imports: ModuleSpecifierMap,
    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-import-map-scopes
    pub(crate) scopes: BTreeMap<DescendingKey, ModuleSpecifierMap>,
    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-import-map-integrity
    pub(crate) integrity: HashMap<Url, Utf16String>,
}

impl libsnapshot_rust::field::AtRest for ImportMap {
    fn is_at_rest(&self) -> bool {
        self.imports.is_empty() && self.scopes.is_empty() && self.integrity.is_empty()
    }
}

/// The exception that parsing an import map string threw.
#[derive(Trace)]
pub(crate) enum ParseError {
    /// A TypeError with the message, which is created when the error is reported.
    TypeError(Utf16String),
    Threw(Value),
}

impl From<Throw> for ParseError {
    fn from(throw: Throw) -> Self {
        Self::Threw(throw.value())
    }
}

/// Reports a warning to the console.
/// NB: Each console writes its warnings to the same debug output.
fn report_a_warning(message: &Utf16String) {
    output_debug_message(ConsoleLogLevel::Warn, Utf16View::of_string(message));
}

fn report_an_ignored_rule(specifier: &DescendingKey) {
    report_a_warning(&utf16_formatted(
        "An import map rule for specifier '{}' was ignored as one was already present in the existing import map",
        &[&specifier.view()],
    ));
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

/// The keys of an ordered map that a JSON object was parsed to.
fn keys_of(vm: &Vm, map: Gc<Object>) -> Result<Vec<Utf16String>, ParseError> {
    let keys = map.internal_own_property_keys(vm)?;
    Ok((0..keys.len())
        .map(|index| {
            let key = keys.get(index).expect("the index is in bounds");
            key.as_string().utf16_string()
        })
        .collect())
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#parse-an-import-map-string
fn parse_an_import_map_string(vm: &Vm, input: Utf16View<'_>, base_url: &Url) -> Result<ImportMap, ParseError> {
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
    let mut sorted_and_normalized_imports = ModuleSpecifierMap::new();

    // 4. If parsed["imports"] exists, then:
    let imports_key = const { PropertyKey::from_constant_string("imports") };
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
        sorted_and_normalized_imports = sort_and_normalize_a_module_specifier_map(vm, imports.as_object(), base_url)?;
    }

    // 5. Let sortedAndNormalizedScopes be an empty ordered map.
    let mut sorted_and_normalized_scopes = BTreeMap::new();

    // 6. If parsed["scopes"] exists, then:
    let scopes_key = const { PropertyKey::from_constant_string("scopes") };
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
        sorted_and_normalized_scopes = sort_and_normalize_scopes(vm, scopes.as_object(), base_url)?;
    }

    // 7. Let normalizedIntegrity be an empty ordered map.
    let mut normalized_integrity = HashMap::new();

    // 8. If parsed["integrity"] exists, then:
    let integrity_key = const { PropertyKey::from_constant_string("integrity") };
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
        normalized_integrity = normalize_a_module_integrity_map(vm, integrity.as_object(), base_url)?;
    }

    // 9. If parsed's keys contains any items besides "imports", "scopes", or "integrity", then the user agent should
    //    report a warning to the console indicating that an invalid top-level key was present in the import map.
    for key in keys_of(vm, parsed_object)? {
        if key != "imports" && key != "scopes" && key != "integrity" {
            report_a_warning(&utf16_formatted(
                "An invalid top-level key ({}) was present in the import map",
                &[&key],
            ));
        }
    }

    // 10. Return an import map whose imports are sortedAndNormalizedImports, whose scopes are sortedAndNormalizedScopes,
    //     and whose integrity are normalizedIntegrity.
    Ok(ImportMap {
        imports: sorted_and_normalized_imports,
        scopes: sorted_and_normalized_scopes,
        integrity: normalized_integrity,
    })
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#sorting-and-normalizing-a-module-specifier-map
fn sort_and_normalize_a_module_specifier_map(
    vm: &Vm,
    original_map: Gc<Object>,
    base_url: &Url,
) -> Result<ModuleSpecifierMap, ParseError> {
    // 1. Let normalized be an empty ordered map.
    let mut normalized = ModuleSpecifierMap::new();

    // 2. For each specifierKey → value of originalMap:
    for specifier_key in keys_of(vm, original_map)? {
        let value = original_map.get(vm, &PropertyKey::from(&specifier_key))?;

        // 1. Let normalizedSpecifierKey be the result of normalizing a specifier key given specifierKey and baseURL.
        // 2. If normalizedSpecifierKey is null, then continue.
        let Some(normalized_specifier_key) = normalize_a_specifier_key(&specifier_key, base_url) else {
            continue;
        };

        // 3. If value is not a string, then:
        let Some(value) = string_of(value) else {
            // 1. The user agent may report a warning to the console indicating that addresses need to be strings.
            report_a_warning(&Utf16String::from_ascii(b"Addresses need to be strings"));

            // 2. Set normalized[normalizedSpecifierKey] to null.
            normalized.insert(normalized_specifier_key, None);

            // 3. Continue.
            continue;
        };

        // 4. Let addressURL be the result of resolving a URL-like module specifier given value and baseURL.
        // 5. If addressURL is null, then:
        let Some(address_url) = resolve_a_url_like_module_specifier(Utf16View::of_string(&value), base_url) else {
            // 1. The user agent may report a warning to the console indicating that the address was invalid.
            report_a_warning(&Utf16String::from_ascii(b"Address was invalid"));

            // 2. Set normalized[normalizedSpecifierKey] to null.
            normalized.insert(normalized_specifier_key, None);

            // 3. Continue.
            continue;
        };

        // 6. If specifierKey ends with U+002F (/), and the serialization of addressURL does not end with U+002F (/),
        //    then:
        if Utf16View::of_string(&specifier_key).ends_with_code_unit(u16::from(b'/'))
            && !address_url.as_str().ends_with('/')
        {
            // 1. The user agent may report a warning to the console indicating that an invalid address was given for
            //    the specifier key specifierKey; since specifierKey ends with a slash, the address needs to as well.
            report_a_warning(&utf16_formatted(
                "An invalid address was given for the specifier key ({}); since specifierKey ends with a slash, the address needs to as well",
                &[&specifier_key],
            ));

            // 2. Set normalized[normalizedSpecifierKey] to null.
            normalized.insert(normalized_specifier_key, None);

            // 3. Continue.
            continue;
        }

        // 7. Set normalized[normalizedSpecifierKey] to addressURL.
        normalized.insert(normalized_specifier_key, Some(address_url));
    }

    // 3. Return the result of sorting in descending order normalized, with an entry a being less than an entry b if a's
    //    key is code unit less than b's key.
    Ok(normalized)
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#normalizing-a-specifier-key
fn normalize_a_specifier_key(specifier_key: &Utf16String, base_url: &Url) -> Option<DescendingKey> {
    // 1. If specifierKey is the empty string, then:
    if specifier_key.is_empty() {
        // 1. The user agent may report a warning to the console indicating that specifier keys may not be the empty
        //    string.
        report_a_warning(&Utf16String::from_ascii(b"Specifier keys may not be empty"));

        // 2. Return null.
        return None;
    }

    // 2. Let url be the result of resolving a URL-like module specifier, given specifierKey and baseURL.
    let url = resolve_a_url_like_module_specifier(Utf16View::of_string(specifier_key), base_url);

    // 3. If url is not null, then return the serialization of url.
    if let Some(url) = url {
        return Some(Utf16String::from_utf8(url.as_str()).into());
    }

    // 4. Return specifierKey.
    Some(specifier_key.clone().into())
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#sorting-and-normalizing-scopes
fn sort_and_normalize_scopes(
    vm: &Vm,
    original_map: Gc<Object>,
    base_url: &Url,
) -> Result<BTreeMap<DescendingKey, ModuleSpecifierMap>, ParseError> {
    // 1. Let normalized be an empty ordered map.
    let mut normalized = BTreeMap::new();

    // 2. For each scopePrefix → potentialSpecifierMap of originalMap:
    for scope_prefix in keys_of(vm, original_map)? {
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

        // 2. Let scopePrefixURL be the result of URL parsing scopePrefix with baseURL.
        // 3. If scopePrefixURL is failure, then:
        let Some(scope_prefix_url) = domurl::parse(scope_prefix.as_units(), Some(base_url.as_url_ref()), None) else {
            // 1. The user agent may report a warning to the console that the scope prefix URL was not parseable.
            report_a_warning(&utf16_formatted(
                "The scope prefix URL ({}) was not parseable",
                &[&scope_prefix],
            ));

            // 2. Continue.
            continue;
        };

        // 4. Let normalizedScopePrefix be the serialization of scopePrefixURL.
        let normalized_scope_prefix = Utf16String::from_utf8(scope_prefix_url.as_str());

        // 5. Set normalized[normalizedScopePrefix] to the result of sorting and normalizing a module specifier map
        //    given potentialSpecifierMap and baseURL.
        normalized.insert(
            normalized_scope_prefix.into(),
            sort_and_normalize_a_module_specifier_map(vm, potential_specifier_map.as_object(), base_url)?,
        );
    }

    // 3. Return the result of sorting in descending order normalized, with an entry a being less than an entry b if a's
    //    key is code unit less than b's key.
    Ok(normalized)
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#normalizing-a-module-integrity-map
fn normalize_a_module_integrity_map(
    vm: &Vm,
    original_map: Gc<Object>,
    base_url: &Url,
) -> Result<HashMap<Url, Utf16String>, ParseError> {
    // 1. Let normalized be an empty ordered map.
    let mut normalized = HashMap::new();

    // 2. For each key → value of originalMap:
    for key in keys_of(vm, original_map)? {
        let value = original_map.get(vm, &PropertyKey::from(&key))?;

        // 1. Let resolvedURL be the result of resolving a URL-like module specifier given key and baseURL.
        // 2. If resolvedURL is null, then:
        let Some(resolved_url) = resolve_a_url_like_module_specifier(Utf16View::of_string(&key), base_url) else {
            // 1. The user agent may report a warning to the console indicating that the key failed to resolve.
            report_a_warning(&utf16_formatted("Failed to resolve key ({})", &[&key]));

            // 2. Continue.
            continue;
        };

        // 3. If value is not a string, then:
        let Some(value) = string_of(value) else {
            // 1. The user agent may report a warning to the console indicating that integrity metadata values need to
            //    be strings.
            report_a_warning(&utf16_formatted(
                "Integrity metadata value for '{}' needs to be a string",
                &[&key],
            ));

            // 2. Continue.
            continue;
        };

        // 4. Set normalized[resolvedURL] to value.
        normalized.insert(resolved_url, value);
    }

    // 3. Return normalized.
    Ok(normalized)
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#merge-module-specifier-maps
fn merge_module_specifier_maps(new_map: ModuleSpecifierMap, old_map: &mut ModuleSpecifierMap) {
    // 1. Let mergedMap be a deep copy of oldMap.
    // NB: The entries are added to oldMap, which every caller replaces with mergedMap.

    // 2. For each specifier → url of newMap:
    for (specifier, url) in new_map {
        // 1. If specifier exists in oldMap, then:
        if old_map.contains_key(&specifier) {
            // 1. The user agent may report a warning to the console indicating the ignored rule. They may choose to
            //    avoid reporting if the rule is identical to an existing one.
            report_an_ignored_rule(&specifier);

            // 2. Continue.
            continue;
        }

        // 2. Set mergedMap[specifier] to url.
        // AD-HOC: This inserts in sorted order rather than appending, as resolution relies on the order.
        old_map.insert(specifier, url);
    }

    // 3. Return mergedMap.
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#merge-existing-and-new-import-maps
fn merge_existing_and_new_import_maps(global: &RealmData, new_import_map: &ImportMap) {
    // 1. Let newImportMapScopes be a deep copy of newImportMap's scopes.
    let new_import_map_scopes = new_import_map.scopes.clone();

    // NOTE: We're mutating these copies and removing items from them when they are used to ignore scope-specific rules.
    //       This is true for newImportMapScopes, as well as to newImportMapImports below.

    // 2. Let oldImportMap be global's import map.
    let mut old_import_map = global.import_map.borrow_mut();
    let resolved_module_set = global.resolved_module_set.borrow();

    // 3. Let newImportMapImports be a deep copy of newImportMap's imports.
    let mut new_import_map_imports = new_import_map.imports.clone();

    // 4. For each scopePrefix → scopeImports of newImportMapScopes:
    for (scope_prefix, mut scope_imports) in new_import_map_scopes {
        // 1. For each record of global's resolved module set:
        for record in resolved_module_set.iter() {
            // 1. If scopePrefix is record's serialized base URL, or if scopePrefix ends with U+002F (/) and scopePrefix
            //    is a code unit prefix of record's serialized base URL, then:
            if scope_prefix.applies_to(&record.serialized_base_url) {
                // 1. For each specifierKey → resolutionResult of scopeImports:
                scope_imports.retain(|specifier_key, _| {
                    // 1. If specifierKey is record's specifier, or if all of the following conditions are true:
                    //      * specifierKey ends with U+002F (/);
                    //      * specifierKey is a code unit prefix of record's specifier;
                    //      * either record's specifier as a URL is null or is special,
                    //    then:
                    if specifier_key.governs(record) {
                        // 1. The user agent may report a warning to the console indicating the ignored rule. They
                        //    may choose to avoid reporting if the rule is identical to an existing one.
                        report_an_ignored_rule(specifier_key);

                        // 2. Remove scopeImports[specifierKey].
                        return false;
                    }

                    true
                });
            }
        }

        // 2. If scopePrefix exists in oldImportMap's scopes, then set oldImportMap's scopes[scopePrefix] to the result
        //    of merging module specifier maps, given scopeImports and oldImportMap's scopes[scopePrefix].
        if let Some(old_scope_imports) = old_import_map.scopes.get_mut(&scope_prefix) {
            merge_module_specifier_maps(scope_imports, old_scope_imports);
        }
        // 3. Otherwise, set oldImportMap's scopes[scopePrefix] to scopeImports.
        else {
            // AD-HOC: This inserts in sorted order rather than appending, as resolution relies on the order.
            old_import_map.scopes.insert(scope_prefix, scope_imports);
        }
    }

    // 5. For each url → integrity of newImportMap's integrity:
    for (url, integrity) in &new_import_map.integrity {
        // 1. If url exists in oldImportMap's integrity, then:
        if old_import_map.integrity.contains_key(url) {
            // 1. The user agent may report a warning to the console indicating the ignored rule. They may choose to
            //    avoid reporting if the rule is identical to an existing one.
            report_a_warning(&utf16_formatted(
                "An import map integrity rule for url '{}' was ignored as one was already present in the existing import map",
                &[&url.as_str()],
            ));

            // 2. Continue.
            continue;
        }

        // 2. Set oldImportMap's integrity[url] to integrity.
        old_import_map.integrity.insert(url.clone(), integrity.clone());
    }

    // 6. For each record of global's resolved module set:
    for record in resolved_module_set.iter() {
        // 1. For each specifier → url of newImportMapImports:
        new_import_map_imports.retain(|specifier, _| {
            // 1. If specifier starts with record's specifier, then:
            // AD-HOC: This asks for the conditions of step 4.1.1.1.1 instead. The ones here keep a rule for a prefix of
            //         record's specifier, so importing the same specifier again would give another module.
            //         Spec issue: https://github.com/whatwg/html/issues/11875
            if specifier.governs(record) {
                // 1. The user agent may report a warning to the console indicating the ignored rule. They may choose to
                //    avoid reporting if the rule is identical to an existing one.
                report_an_ignored_rule(specifier);

                // 2. Remove newImportMapImports[specifier].
                return false;
            }

            true
        });
    }

    // 7. Set oldImportMap's imports to the result of merge module specifier maps, given newImportMapImports and
    //    oldImportMap's imports.
    merge_module_specifier_maps(new_import_map_imports, &mut old_import_map.imports);
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#import-map-parse-result
#[derive(Trace)]
pub(crate) enum ImportMapParseResult {
    /// https://html.spec.whatwg.org/multipage/webappapis.html#impr-import-map
    ImportMap(#[gc(untraced)] ImportMap),
    /// https://html.spec.whatwg.org/multipage/webappapis.html#impr-error-to-rethrow
    ErrorToRethrow(ParseError),
}

static IMPORT_MAP_PARSE_RESULT_CLASS: EmbedderClass<ImportMapParseResult> =
    EmbedderClass::new("HTMLImportMapParseResult");

impl EmbedderValue for ImportMapParseResult {
    const CLASS: &'static EmbedderClass<Self> = &IMPORT_MAP_PARSE_RESULT_CLASS;
}

/// Creates an import map parse result given the input and the base URL, in the relevant realm of the element, as an
/// unrooted cell.
/// https://html.spec.whatwg.org/multipage/webappapis.html#create-an-import-map-parse-result
pub(crate) fn create_an_import_map_parse_result(
    element: &NodeCell,
    input: &Utf16String,
    base_url: &Url,
) -> NonNull<c_void> {
    let vm = Vm::of_this_thread();
    let realm = realm_of_node_document(element);

    // 1. Let result be an import map parse result whose import map is null and whose error to rethrow is null.
    // 2. Parse an import map string given input and baseURL, catching any exceptions.
    let result = match with_temporary_execution_context(realm, || {
        parse_an_import_map_string(vm, Utf16View::of_string(input), base_url)
    }) {
        // 1. If this threw an exception, then set result's error to rethrow to that exception.
        Err(exception) => ImportMapParseResult::ErrorToRethrow(exception),
        // 2. Otherwise, set result's import map to the return value.
        Ok(import_map) => ImportMapParseResult::ImportMap(import_map),
    };

    // 3. Return result.
    IMPORT_MAP_PARSE_RESULT_CLASS
        .allocate(vm, |_| result)
        .as_non_null()
        .cast()
}

/// Registers an import map given the relevant global object of the element and the import map parse result.
/// https://html.spec.whatwg.org/multipage/webappapis.html#register-an-import-map
///
/// # Safety
///
/// `result` must be a live import map parse result.
pub(crate) unsafe fn register_an_import_map(element: &NodeCell, result: NonNull<c_void>) {
    let vm = Vm::of_this_thread();
    let realm = realm_of_node_document(element);
    // SAFETY: The caller passes a live import map parse result.
    let result = unsafe { Gc::from_non_null(result.cast::<EmbedderCell<ImportMapParseResult>>()) };

    match &**result {
        // 1. If result's error to rethrow is not null, then report the exception given by result's error to rethrow and
        //    return.
        ImportMapParseResult::ErrorToRethrow(error_to_rethrow) => {
            let exception = match error_to_rethrow {
                ParseError::TypeError(message) => Value::from_object(
                    ErrorKind::TypeError
                        .create(vm, realm, message.clone())
                        .upcast::<Object>(),
                ),
                ParseError::Threw(exception) => *exception,
            };
            with_temporary_execution_context(realm, || report_an_exception_to_global_object(realm, exception));
        }
        // 2. Merge existing and new import maps, given global and result's import map.
        ImportMapParseResult::ImportMap(import_map) => {
            merge_existing_and_new_import_maps(&realm_data(vm, realm), import_map);
        }
    }
}
