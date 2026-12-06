/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/HTML/Scripting/ImportMapParseResult.h>
#include <LibWeb/HTML/Window.h>

namespace Web::HTML {

GC_DEFINE_ALLOCATOR(ImportMapParseResult);

ImportMapParseResult::ImportMapParseResult() = default;

ImportMapParseResult::~ImportMapParseResult() = default;

extern "C" {
// Parses an import map string, https://html.spec.whatwg.org/multipage/webappapis.html#parse-an-import-map-string, in
// the realm of the settings object, given the input, which the call lends, and the base URL, catching any exceptions.
// Sorts and normalizes the imports, the scopes and the integrity of the import map into the maps and returns null, or
// returns the error to rethrow if it threw.
// Defined in Libraries/LibWeb/Bindings/Rust/src/html/import_map.rs.
GC::Cell* web_html_parse_import_map_string(EnvironmentSettingsObject*, FlatPtr input, URL::URL const* base_url, ModuleSpecifierMap* imports, ModuleScopesMap* scopes, ModuleIntegrityMap* integrity);

// Reports the exception given by the error to rethrow of an import map parse result in the realm.
// Defined in Libraries/LibWeb/Bindings/Rust/src/html/import_map.rs.
void web_html_report_import_map_error_to_rethrow(GC::Cell& error_to_rethrow, EnvironmentSettingsObject&);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#create-an-import-map-parse-result
GC::Ref<ImportMapParseResult> ImportMapParseResult::parse(EnvironmentSettingsObject& settings, Utf16String const& input, URL::URL const& base_url)
{
    // 1. Let result be an import map parse result whose import map is null and whose error to rethrow is null.
    auto result = GC::Heap::the().allocate<ImportMapParseResult>();

    // 2. Parse an import map string given input and baseURL, catching any exceptions.
    ModuleSpecifierMap imports;
    ModuleScopesMap scopes;
    ModuleIntegrityMap integrity;
    auto* error_to_rethrow = web_html_parse_import_map_string(&settings, input.raw_identity(), &base_url, &imports, &scopes, &integrity);

    // 2.1. If this threw an exception, then set result's error to rethrow to that exception.
    if (error_to_rethrow) {
        result->m_error_to_rethrow = error_to_rethrow;
    }
    // 2.2. Otherwise, set result's import map to the return value.
    else {
        ImportMap import_map;
        import_map.set_imports(imports);
        import_map.set_scopes(scopes);
        import_map.set_integrity(integrity);
        result->set_import_map(import_map);
    }

    // 3. Return result.
    return result;
}

void ImportMapParseResult::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_error_to_rethrow);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#register-an-import-map
void ImportMapParseResult::register_import_map(Window& global)
{
    // 1. If result's error to rethrow is not null, then report the exception given by result's error to rethrow and return.
    if (m_error_to_rethrow) {
        web_html_report_import_map_error_to_rethrow(*m_error_to_rethrow, global.relevant_settings_object());
        return;
    }

    // 2. Merge existing and new import maps, given global and result's import map.
    VERIFY(m_import_map.has_value());
    merge_existing_and_new_import_maps(global, m_import_map.value());
}

}
