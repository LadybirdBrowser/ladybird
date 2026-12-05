/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/Completion.h>
#include <LibWeb/HTML/Scripting/ExceptionReporter.h>
#include <LibWeb/HTML/Scripting/ImportMapParseResult.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/WebIDL/DOMException.h>
#include <LibWeb/WebIDL/ExceptionOrUtils.h>

namespace Web::HTML {

GC_DEFINE_ALLOCATOR(ImportMapParseResult);

ImportMapParseResult::ImportMapParseResult() = default;

ImportMapParseResult::~ImportMapParseResult() = default;

// What parsing an import map string did.
enum class ImportMapParseStatus : u8 {
    Parsed,
    ThrewTypeError,
    Threw,
};

// Parses an import map string, https://html.spec.whatwg.org/multipage/webappapis.html#parse-an-import-map-string, in
// the realm of the settings object, given the input, which the call lends, and the base URL. Sorts and normalizes the
// imports, the scopes and the integrity of the import map into the maps, or writes the message of the TypeError that it
// threw, as an AK::Utf16String that the caller owns, or the exception that it threw otherwise.
// Defined in Libraries/LibWeb/Bindings/Rust/src/html/import_map.rs.
extern "C" u8 web_html_parse_import_map_string(EnvironmentSettingsObject*, FlatPtr input, URL::URL const* base_url, ModuleSpecifierMap* imports, ModuleScopesMap* scopes, ModuleIntegrityMap* integrity, FlatPtr* type_error_message, JSValue* exception);

// https://html.spec.whatwg.org/multipage/webappapis.html#create-an-import-map-parse-result
GC::Ref<ImportMapParseResult> ImportMapParseResult::parse(EnvironmentSettingsObject& settings, Utf16String const& input, URL::URL const& base_url)
{
    // 1. Let result be an import map parse result whose import map is null and whose error to rethrow is null.
    auto result = GC::Heap::the().allocate<ImportMapParseResult>();

    // 2. Parse an import map string given input and baseURL, catching any exceptions.
    ModuleSpecifierMap imports;
    ModuleScopesMap scopes;
    ModuleIntegrityMap integrity;
    FlatPtr type_error_message = 0;
    JSValue exception {};
    auto status = static_cast<ImportMapParseStatus>(web_html_parse_import_map_string(&settings, input.raw_identity(), &base_url, &imports, &scopes, &integrity, &type_error_message, &exception));

    switch (status) {
    // 2.1. If this threw an exception, then set result's error to rethrow to that exception.
    case ImportMapParseStatus::ThrewTypeError:
        result->set_error_to_rethrow(WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, Utf16String::adopt_raw(type_error_message) });
        break;
    case ImportMapParseStatus::Threw:
        result->set_error_to_rethrow(JS::Completion { JS::Completion::Type::Throw, JS::HostABI::value_from_abi(exception) });
        break;

    // 2.2. Otherwise, set result's import map to the return value.
    case ImportMapParseStatus::Parsed: {
        ImportMap import_map;
        import_map.set_imports(imports);
        import_map.set_scopes(scopes);
        import_map.set_integrity(integrity);
        result->set_import_map(import_map);
        break;
    }
    }

    // 3. Return result.
    return result;
}

void ImportMapParseResult::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    if (m_error_to_rethrow.has_value()) {
        m_error_to_rethrow.value().visit(
            [&](WebIDL::SimpleException const&) {
                // ignore
            },
            [&](GC::Ref<WebIDL::DOMException> exception) {
                visitor.visit(exception);
            },
            [&](JS::Completion const& completion) {
                visitor.visit(completion.value());
            });
    }
}

// https://html.spec.whatwg.org/multipage/webappapis.html#register-an-import-map
void ImportMapParseResult::register_import_map(Window& global)
{
    // 1. If result's error to rethrow is not null, then report the exception given by result's error to rethrow and return.
    if (m_error_to_rethrow.has_value()) {
        auto completion = WebIDL::exception_to_throw_completion(global.vm(), global.principal_realm(), m_error_to_rethrow.value());
        web_html_report_the_exception(&global.principal_realm(), JS::HostABI::value_to_abi(completion.value()));
        return;
    }

    // 2. Merge existing and new import maps, given global and result's import map.
    VERIFY(m_import_map.has_value());
    merge_existing_and_new_import_maps(global, m_import_map.value());
}

}
