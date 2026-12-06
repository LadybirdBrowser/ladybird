/*
 * Copyright (c) 2022, networkException <networkexception@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibJS/SourceCode.h>
#include <LibWeb/CSS/CSSStyleSheet.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/ModuleScript.h>

namespace Web::HTML {

extern "C" {
// Defined in Libraries/LibWeb/Bindings/Rust/src/html/running_scripts.rs.
void web_html_run_a_module_script(ModuleScript&, bool prevent_error_reporting);

// Defined in Libraries/LibWeb/Bindings/Rust/src/html/scripts.rs.
void web_html_create_javascript_module_script_record(ModuleScript&, EnvironmentSettingsObject&, FlatPtr display_filename, FlatPtr source, size_t source_line_number, bool is_inline_source);
void web_html_create_javascript_module_script_record_from_program(ModuleScript&, EnvironmentSettingsObject&, FlatPtr display_filename, void* parsed, void* compiled, JS::SourceCode const&);
void web_html_create_css_module_script_record(ModuleScript&, EnvironmentSettingsObject&, FlatPtr display_filename, FlatPtr source);
void web_html_create_json_module_script_record(ModuleScript&, EnvironmentSettingsObject&, FlatPtr display_filename, FlatPtr source);
void web_html_create_text_module_script_record(ModuleScript&, EnvironmentSettingsObject&, FlatPtr display_filename, FlatPtr text);
void web_html_create_webassembly_module_script_record(ModuleScript&, EnvironmentSettingsObject&, FlatPtr display_filename, u8 const* body_bytes, size_t length);

// Called by Libraries/LibWeb/Bindings/Rust/src/html/running_scripts.rs.
bool web_html_module_script_for_running(ModuleScript&, EnvironmentSettingsObject** settings_object);

// Called by Libraries/LibWeb/Bindings/Rust/src/html/scripts.rs.
CSS::CSSStyleSheet* web_html_create_css_module_script_style_sheet(EnvironmentSettingsObject&, FlatPtr source);
}

GC_DEFINE_ALLOCATOR(ModuleScript);

ModuleScript::~ModuleScript() = default;

ModuleScript::ModuleScript(Optional<URL::URL> base_url, ByteString filename, EnvironmentSettingsObject& settings)
    : Script(move(base_url), move(filename), settings)
{
}

GC::Ref<ModuleScript> ModuleScript::create_internal(Optional<URL::URL> base_url, ByteString const& filename, EnvironmentSettingsObject& settings)
{
    return settings.realm().create<ModuleScript>(move(base_url), filename, settings);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#creating-a-javascript-module-script
GC::Ref<ModuleScript> ModuleScript::create_a_javascript_module_script(ByteString const& filename, Utf16String source, EnvironmentSettingsObject& settings, URL::URL base_url, size_t source_line_number, ScriptRegistry::IsInlineSource is_inline_source)
{
    // 1. If scripting is disabled for settings, then set source to the empty string.
    if (HTML::is_scripting_disabled(settings))
        source = {};

    // 2. Let script be a new module script that this algorithm will subsequently initialize.
    // 3. Set script's settings object to settings.
    // 4. Set script's base URL to baseURL.
    auto script = create_internal(move(base_url), filename, settings);

    // 5. Set script's fetch options to options.
    // NB: Callers set the script's fetch options once it has been created.

    // 6. Set script's parse error and error to rethrow to null.
    // NB: The Rust bindings give the script its parse error and error to rethrow, which start as null.

    // NB: The Rust bindings run the remaining steps, which parse the source and set the script's record or its parse
    //     error, in Libraries/LibWeb/Bindings/Rust/src/html/scripts.rs.
    web_html_create_javascript_module_script_record(*script, settings, script->display_filename().raw_identity(), move(source).into_raw(), source_line_number, is_inline_source == ScriptRegistry::IsInlineSource::Yes);
    return script;
}

// NB: These create a JavaScript module script from a program that was parsed or compiled off the main thread, which
//     the Rust bindings turn into the script's record.
GC::Ref<ModuleScript> ModuleScript::create_from_pre_parsed(ByteString const& filename, JS::SourceCode const& source_code, EnvironmentSettingsObject& settings, URL::URL base_url, JS::ParsedProgram parsed)
{
    auto script = create_internal(move(base_url), filename, settings);
    web_html_create_javascript_module_script_record_from_program(*script, settings, script->display_filename().raw_identity(), move(parsed).release_to_rust(), nullptr, source_code);
    return script;
}

GC::Ref<ModuleScript> ModuleScript::create_from_pre_compiled(ByteString const& filename, JS::SourceCode const& source_code, EnvironmentSettingsObject& settings, URL::URL base_url, JS::CompiledProgram compiled)
{
    auto script = create_internal(move(base_url), filename, settings);
    web_html_create_javascript_module_script_record_from_program(*script, settings, script->display_filename().raw_identity(), nullptr, move(compiled).release_to_rust(), source_code);
    return script;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#creating-a-css-module-script
GC::Ref<ModuleScript> ModuleScript::create_a_css_module_script(ByteString const& filename, Utf16String const& source, EnvironmentSettingsObject& settings)
{
    // 1. Let script be a new module script that this algorithm will subsequently initialize.
    // 2. Set script's settings object to settings.
    // 3. Set script's base URL and fetch options to null.
    auto script = create_internal(Optional<URL::URL> {}, filename, settings);

    // 4. Set script's parse error and error to rethrow to null.
    // NB: The Rust bindings give the script its parse error and error to rethrow, which start as null.

    // NB: The Rust bindings run the remaining steps, which create the style sheet and the script's record, in
    //     Libraries/LibWeb/Bindings/Rust/src/html/scripts.rs.
    web_html_create_css_module_script_record(*script, settings, script->display_filename().raw_identity(), source.raw_identity());
    return script;
}

// Steps 5 and 6 of https://html.spec.whatwg.org/multipage/webappapis.html#creating-a-css-module-script, given
// settings and source, which the caller lends.
CSS::CSSStyleSheet* web_html_create_css_module_script_style_sheet(EnvironmentSettingsObject& settings, FlatPtr source)
{
    // 5. Let sheet be the result of running the steps to create a constructed CSSStyleSheet with an empty dictionary as
    //    the argument.
    auto sheet = CSS::StyleSheetState::create_constructed(*settings.responsible_document()).release_value_but_fixme_should_propagate_errors();

    // 6. Run the steps to synchronously replace the rules of a CSSStyleSheet on sheet given source.
    //    If this throws an exception, catch it, and set script's parse error to that exception, and return script.
    // NB: A new constructed sheet has the constructed flag and not the disallow modification flag, so this cannot throw.
    auto source_text = Utf16String::from_raw(source);
    sheet->replace_rules(source_text.utf16_view());

    return &sheet->cssom_sheet();
}

// https://html.spec.whatwg.org/multipage/webappapis.html#creating-a-json-module-script
GC::Ref<ModuleScript> ModuleScript::create_a_json_module_script(ByteString const& filename, Utf16String const& source, EnvironmentSettingsObject& settings)
{
    // 1. Let script be a new module script that this algorithm will subsequently initialize.
    // 2. Set script's settings object to settings.
    // 3. Set script's base URL and fetch options to null.
    //    FIXME: Set options.
    auto script = create_internal(Optional<URL::URL> {}, filename, settings);

    // 4. Set script's parse error and error to rethrow to null.
    // NB: The Rust bindings give the script its parse error and error to rethrow, which start as null.

    // NB: The Rust bindings run the remaining steps, which parse the source and set the script's record or its parse
    //     error, in Libraries/LibWeb/Bindings/Rust/src/html/scripts.rs.
    web_html_create_json_module_script_record(*script, settings, script->display_filename().raw_identity(), source.raw_identity());
    return script;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#creating-a-text-module-script
GC::Ref<ModuleScript> ModuleScript::create_a_text_module_script(ByteString const& filename, Utf16String const& text, EnvironmentSettingsObject& settings)
{
    // 1. Let script be a new module script that this algorithm will subsequently initialize.
    // 2. Set script's settings object to settings.
    // 3. Set script's base URL and fetch options to null.
    auto script = create_internal(Optional<URL::URL> {}, filename, settings);

    // 4. Set script's parse error and error to rethrow to null.
    // NB: The Rust bindings give the script its parse error and error to rethrow, which start as null.

    // NB: The Rust bindings run the remaining steps, which create the script's record, in
    //     Libraries/LibWeb/Bindings/Rust/src/html/scripts.rs.
    web_html_create_text_module_script_record(*script, settings, script->display_filename().raw_identity(), text.raw_identity());
    return script;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#creating-a-webassembly-module-script
GC::Ref<ModuleScript> ModuleScript::create_a_webassembly_module_script(ByteString const& filename, ByteBuffer body_bytes, EnvironmentSettingsObject& settings, URL::URL base_url)
{
    // 1. If scripting is disabled for settings, then set bodyBytes to the byte sequence 0x00 0x61 0x73 0x6D 0x01 0x00 0x00 0x00.
    // NOTE: This byte sequence corresponds to an empty WebAssembly module with only the magic bytes and version number provided.
    if (HTML::is_scripting_disabled(settings)) {
        auto byte_sequence = "\x00\x61\x73\x6d\x01\x00\x00\x00"sv.bytes();
        body_bytes = MUST(ByteBuffer::create_uninitialized(byte_sequence.size()));
        byte_sequence.copy_to(body_bytes);
    }

    // 2. Let script be a new module script that this algorithm will subsequently initialize.
    // 3. Set script's settings object to settings.
    // 4. Set script's base URL to baseURL.
    // 5. Set script's fetch options to options.
    // NB: Callers set the script's fetch options once it has been created.
    auto script = create_internal(move(base_url), filename, settings);

    // 6. Set script's parse error and error to rethrow to null.
    // NB: The Rust bindings give the script its parse error and error to rethrow, which start as null.

    // NB: The Rust bindings run the remaining steps, which parse the module and set the script's record or its parse
    //     error, in Libraries/LibWeb/Bindings/Rust/src/html/scripts.rs.
    web_html_create_webassembly_module_script_record(*script, settings, script->display_filename().raw_identity(), body_bytes.data(), body_bytes.size());
    return script;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#run-a-module-script
// NB: The Rust bindings run the script, in Libraries/LibWeb/Bindings/Rust/src/html/running_scripts.rs.
void ModuleScript::run(PreventErrorReporting prevent_error_reporting)
{
    web_html_run_a_module_script(*this, prevent_error_reporting == PreventErrorReporting::Yes);
}

// Step 2 of https://html.spec.whatwg.org/multipage/webappapis.html#run-a-module-script, which checks if we can run
// script with the script's settings object, and what running the script reads of it.
bool web_html_module_script_for_running(ModuleScript& script, EnvironmentSettingsObject** settings_object)
{
    auto& settings = script.settings_object();
    *settings_object = &settings;
    return can_run_script(settings) != RunScriptDecision::DoNotRun;
}

}
