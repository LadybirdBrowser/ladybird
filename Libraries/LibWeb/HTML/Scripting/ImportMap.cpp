/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2024, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16String.h>
#include <LibWeb/DOMURL/DOMURL.h>
#include <LibWeb/HTML/Scripting/Fetching.h>
#include <LibWeb/HTML/Scripting/ImportMap.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Infra/SerializedURL.h>
#include <LibWebCommon/Infra/Strings.h>

namespace Web::HTML {

// NB: The Rust bindings parse import map strings, in Libraries/LibWeb/Bindings/Rust/src/html/import_map.rs, and call
//     these for the steps that work on URLs and on the maps of an import map, which stay here.
extern "C" {

// What normalizing an entry of a module specifier map did, for the Rust bindings to report.
enum class SpecifierMapEntryResult : u8 {
    Set,
    EmptySpecifierKey,
    AddressIsNotAString,
    InvalidAddress,
    AddressDoesNotEndWithASlash,
};

// What normalizing an entry of a module integrity map did, for the Rust bindings to report.
enum class IntegrityMapEntryResult : u8 {
    Set,
    KeyFailedToResolve,
    ValueIsNotAString,
};

u8 web_html_import_map_normalize_specifier_map_entry(ModuleSpecifierMap*, FlatPtr specifier_key, FlatPtr address, URL::URL const* base_url);
ModuleSpecifierMap* web_html_import_map_normalize_scope(ModuleScopesMap*, FlatPtr scope_prefix, URL::URL const* base_url);
u8 web_html_import_map_normalize_integrity_map_entry(ModuleIntegrityMap*, FlatPtr key, FlatPtr value, URL::URL const* base_url);

// Defined in Libraries/LibWeb/Bindings/Rust/src/html/import_map.rs.
void web_html_report_an_import_map_warning(EnvironmentSettingsObject*, FlatPtr message);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#normalizing-a-specifier-key
static Optional<Utf16String> normalize_specifier_key(Utf16View specifier_key, URL::URL const& base_url)
{
    // 1. If specifierKey is the empty string, then:
    if (specifier_key.is_empty()) {
        // 1. The user agent may report a warning to the console indicating that specifier keys may not be the empty string.
        // NB: The Rust bindings report the warning.

        // 2. Return null.
        return {};
    }

    // 2. Let url be the result of resolving a URL-like module specifier, given specifierKey and baseURL.
    auto url = resolve_url_like_module_specifier(specifier_key, base_url);

    // 3. If url is not null, then return the serialization of url.
    if (url.has_value())
        return utf16_string_from_url_ascii(url->serialize());

    // 4. Return specifierKey.
    return Utf16String::from_utf16(specifier_key);
}

// Steps 2.1 to 2.7 of sorting and normalizing a module specifier map, for an entry whose value is the address if it is
// not null, or one that is not a string. The Rust bindings report the warnings of the steps.
// https://html.spec.whatwg.org/multipage/webappapis.html#sorting-and-normalizing-a-module-specifier-map
u8 web_html_import_map_normalize_specifier_map_entry(ModuleSpecifierMap* normalized, FlatPtr raw_specifier_key, FlatPtr raw_address, URL::URL const* base_url)
{
    auto specifier_key = Utf16String::from_raw(raw_specifier_key);

    // 1. Let normalizedSpecifierKey be the result of normalizing a specifier key given specifierKey and baseURL.
    auto normalized_specifier_key = normalize_specifier_key(specifier_key, *base_url);

    // 2. If normalizedSpecifierKey is null, then continue.
    if (!normalized_specifier_key.has_value())
        return to_underlying(SpecifierMapEntryResult::EmptySpecifierKey);

    // 3. If value is not a string, then:
    if (!raw_address) {
        // 1. The user agent may report a warning to the console indicating that addresses need to be strings.
        // 2. Set normalized[normalizedSpecifierKey] to null.
        normalized->set(normalized_specifier_key.release_value(), {});

        // 3. Continue.
        return to_underlying(SpecifierMapEntryResult::AddressIsNotAString);
    }

    // 4. Let addressURL be the result of resolving a URL-like module specifier given value and baseURL.
    auto address_url = resolve_url_like_module_specifier(Utf16String::from_raw(raw_address), *base_url);

    // 5. If addressURL is null, then:
    if (!address_url.has_value()) {
        // 1. The user agent may report a warning to the console indicating that the address was invalid.
        // 2. Set normalized[normalizedSpecifierKey] to null.
        normalized->set(normalized_specifier_key.release_value(), {});

        // 3. Continue.
        return to_underlying(SpecifierMapEntryResult::InvalidAddress);
    }

    // 6. If specifierKey ends with U+002F (/), and the serialization of addressURL does not end with U+002F (/), then:
    if (specifier_key.utf16_view().ends_with('/') && !address_url->serialize().ends_with('/')) {
        // 1. The user agent may report a warning to the console indicating that an invalid address was given for the specifier key specifierKey; since specifierKey ends with a slash, the address needs to as well.
        // 2. Set normalized[normalizedSpecifierKey] to null.
        normalized->set(normalized_specifier_key.release_value(), {});

        // 3. Continue.
        return to_underlying(SpecifierMapEntryResult::AddressDoesNotEndWithASlash);
    }

    // 7. Set normalized[normalizedSpecifierKey] to addressURL.
    normalized->set(normalized_specifier_key.release_value(), address_url.release_value());
    return to_underlying(SpecifierMapEntryResult::Set);
}

// Steps 2.2 to 2.5 of sorting and normalizing scopes, which return the module specifier map that the Rust bindings
// sort and normalize potentialSpecifierMap into, or null if the scope prefix URL was not parseable.
// https://html.spec.whatwg.org/multipage/webappapis.html#sorting-and-normalizing-scopes
ModuleSpecifierMap* web_html_import_map_normalize_scope(ModuleScopesMap* normalized, FlatPtr raw_scope_prefix, URL::URL const* base_url)
{
    // 2. Let scopePrefixURL be the result of URL parsing scopePrefix with baseURL.
    auto scope_prefix_url = DOMURL::parse(Utf16String::from_raw(raw_scope_prefix), *base_url);

    // 3. If scopePrefixURL is failure, then:
    if (!scope_prefix_url.has_value()) {
        // 1. The user agent may report a warning to the console that the scope prefix URL was not parseable.
        // 2. Continue.
        return nullptr;
    }

    // 4. Let normalizedScopePrefix be the serialization of scopePrefixURL.
    auto normalized_scope_prefix = utf16_string_from_url_ascii(scope_prefix_url->serialize());

    // 5. Set normalized[normalizedScopePrefix] to the result of sorting and normalizing a module specifier map given potentialSpecifierMap and baseURL.
    // NB: The Rust bindings sort and normalize the map into the entry, which nothing else can change until they are done.
    normalized->set(normalized_scope_prefix, {});
    return normalized->find(normalized_scope_prefix);
}

// Steps 2.1 to 2.4 of normalizing a module integrity map, for an entry whose value is the string if it is not null, or
// one that is not a string. The Rust bindings report the warnings of the steps.
// https://html.spec.whatwg.org/multipage/webappapis.html#normalizing-a-module-integrity-map
u8 web_html_import_map_normalize_integrity_map_entry(ModuleIntegrityMap* normalized, FlatPtr raw_key, FlatPtr raw_value, URL::URL const* base_url)
{
    // 1. Let resolvedURL be the result of resolving a URL-like module specifier given key and baseURL.
    auto resolved_url = resolve_url_like_module_specifier(Utf16String::from_raw(raw_key), *base_url);

    // 2. If resolvedURL is null, then:
    if (!resolved_url.has_value()) {
        // 1. The user agent may report a warning to the console indicating that the key failed to resolve.
        // 2. Continue.
        return to_underlying(IntegrityMapEntryResult::KeyFailedToResolve);
    }

    // 3. If value is not a string, then:
    if (!raw_value) {
        // 1. The user agent may report a warning to the console indicating that integrity metadata values need to be strings.
        // 2. Continue.
        return to_underlying(IntegrityMapEntryResult::ValueIsNotAString);
    }

    // 4. Set normalized[resolvedURL] to value.
    normalized->set(resolved_url.release_value(), Utf16String::from_raw(raw_value));
    return to_underlying(IntegrityMapEntryResult::Set);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#merge-module-specifier-maps
static ModuleSpecifierMap merge_module_specifier_maps(EnvironmentSettingsObject& settings, ModuleSpecifierMap const& new_map, ModuleSpecifierMap const& old_map)
{
    // 1. Let mergedMap be a deep copy of oldMap.
    ModuleSpecifierMap merged_map = old_map;

    // 2. For each specifier → url of newMap:
    for (auto const& [specifier, url] : new_map) {
        // 1. If specifier exists in oldMap, then:
        if (old_map.contains(specifier)) {
            // 1. The user agent may report a warning to the console indicating the ignored rule. They may choose to
            //    avoid reporting if the rule is identical to an existing one.
            web_html_report_an_import_map_warning(&settings,
                Utf16String::formatted("An import map rule for specifier '{}' was ignored as one was already present in the existing import map", specifier).raw_identity());

            // 2. Continue.
            continue;
        }

        // 2. Set mergedMap[specifier] to url.
        // AD-HOC: This inserts in sorted order rather than appending, as resolution relies on the order.
        merged_map.set(specifier, url);
    }

    // 3. Return mergedMap.
    return merged_map;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#merge-existing-and-new-import-maps
void merge_existing_and_new_import_maps(Window& global, ImportMap& new_import_map)
{
    auto& settings = global.relevant_settings_object();

    // 1. Let newImportMapScopes be a deep copy of newImportMap's scopes.
    auto new_import_map_scopes = new_import_map.scopes();

    // NOTE: We're mutating these copies and removing items from them when they are used to ignore scope-specific rules.
    //       This is true for newImportMapScopes, as well as to newImportMapImports below.

    // 2. Let oldImportMap be global's import map.
    auto& old_import_map = global.import_map();

    // 3. Let newImportMapImports be a deep copy of newImportMap's imports.
    auto new_import_map_imports = new_import_map.imports();

    // 4. For each scopePrefix → scopeImports of newImportMapScopes:
    for (auto& [scope_prefix, scope_imports] : new_import_map_scopes) {
        // 1. For each record of global's resolved module set:
        for (auto const& record : global.resolved_module_set()) {
            // 1. If scopePrefix is record's serialized base URL, or if scopePrefix ends with U+002F (/) and scopePrefix is a code unit prefix of record's serialized base URL, then:
            if (record.serialized_base_url.has_value()
                && (scope_prefix == *record.serialized_base_url
                    || (scope_prefix.utf16_view().ends_with('/')
                        && Infra::is_code_unit_prefix(scope_prefix.utf16_view(), record.serialized_base_url->utf16_view())))) {
                // 1. For each specifierKey → resolutionResult of scopeImports:
                scope_imports.remove_all_matching([&](Utf16String const& specifier_key, Optional<URL::URL> const&) {
                    // 1. If specifierKey is record's specifier, or if all of the following conditions are true:
                    //      * specifierKey ends with U+002F (/);
                    //      * specifierKey is a code unit prefix of record's specifier;
                    //      * either record's specifier as a URL is null or is special,
                    //    then:
                    if (specifier_key == record.specifier
                        || (specifier_key.utf16_view().ends_with('/')
                            && Infra::is_code_unit_prefix(specifier_key.utf16_view(), record.specifier.utf16_view())
                            && record.specifier_is_null_or_url_like_that_is_special)) {
                        // 1. The user agent may report a warning to the console indicating the ignored rule. They
                        //    may choose to avoid reporting if the rule is identical to an existing one.
                        web_html_report_an_import_map_warning(&settings,
                            Utf16String::formatted("An import map rule for specifier '{}' was ignored as one was already present in the existing import map", specifier_key).raw_identity());

                        // 2. Remove scopeImports[specifierKey].
                        return true;
                    }

                    return false;
                });
            }
        }

        // 2. If scopePrefix exists in oldImportMap's scopes, then set oldImportMap's scopes[scopePrefix] to the result
        //    of merging module specifier maps, given scopeImports and oldImportMap's scopes[scopePrefix].
        if (auto* old_scope_imports = old_import_map.scopes().find(scope_prefix)) {
            *old_scope_imports = merge_module_specifier_maps(settings, scope_imports, *old_scope_imports);
        }
        // 3. Otherwise, set oldImportMap's scopes[scopePrefix] to scopeImports.
        else {
            // AD-HOC: This inserts in sorted order rather than appending, as resolution relies on the order.
            old_import_map.scopes().set(scope_prefix, scope_imports);
        }
    }

    // 5. For each url → integrity of newImportMap's integrity:
    for (auto const& [url, integrity] : new_import_map.integrity()) {
        // 1. If url exists in oldImportMap's integrity, then:
        if (old_import_map.integrity().contains(url)) {
            // 1. The user agent may report a warning to the console indicating the ignored rule. They may choose to
            //    avoid reporting if the rule is identical to an existing one.
            web_html_report_an_import_map_warning(&settings,
                Utf16String::formatted("An import map integrity rule for url '{}' was ignored as one was already present in the existing import map", url).raw_identity());

            // 2. Continue.
            continue;
        }

        // 2. Set oldImportMap's integrity[url] to integrity.
        old_import_map.integrity().set(url, integrity);
    }

    // 6. For each record of global's resolved module set:
    for (auto const& record : global.resolved_module_set()) {
        // 1. For each specifier → url of newImportMapImports:
        new_import_map_imports.remove_all_matching([&](Utf16String const& specifier, Optional<URL::URL> const&) {
            // 1. If specifier starts with record's specifier, then:
            if (specifier.utf16_view().starts_with(record.specifier.utf16_view())) {
                // 1. The user agent may report a warning to the console indicating the ignored rule. They may choose to
                //    avoid reporting if the rule is identical to an existing one.
                web_html_report_an_import_map_warning(&settings,
                    Utf16String::formatted("An import map rule for specifier '{}' was ignored as one was already present in the existing import map", specifier).raw_identity());

                // 2. Remove newImportMapImports[specifier].
                return true;
            }

            return false;
        });
    }

    // 7. Set oldImportMap's imports to the result of merge module specifier maps, given newImportMapImports and oldImportMap's imports.
    old_import_map.set_imports(merge_module_specifier_maps(settings, new_import_map_imports, old_import_map.imports()));
}

}
