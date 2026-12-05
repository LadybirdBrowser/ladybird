/*
 * Copyright (c) 2021-2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Debug.h>
#include <LibCore/ElapsedTimer.h>
#include <LibGC/Heap.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/ScriptCompilation.h>
#include <LibWeb/HTML/Scripting/ClassicScript.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/ExceptionReporter.h>

namespace Web::HTML {

// Defined in Libraries/LibWeb/Bindings/Rust/src/html/running_scripts.rs.
extern "C" JSCompletion web_html_run_a_classic_script(JS::VM&, ClassicScript&, bool rethrow_errors, JS::Environment* lexical_environment_override);

GC_DEFINE_ALLOCATOR(ClassicScript);

static void register_source(ClassicScript& script, ScriptRegistry::IsInlineSource is_inline_source, size_t source_line_number)
{
    auto script_record = script.script_record();
    if (!script_record)
        return;

    auto source_code = JS::top_level_source_code(*script_record);
    if (!source_code)
        return;

    register_javascript_source(script, source_code.release_nonnull(), ScriptRegistry::JavaScriptSource::Type::Script, is_inline_source, source_line_number);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#creating-a-classic-script
GC::Ref<ClassicScript> ClassicScript::create(ByteString filename, Utf16String source, EnvironmentSettingsObject& settings, URL::URL base_url, size_t source_line_number, MutedErrors muted_errors, ScriptRegistry::IsInlineSource is_inline_source)
{
    // 1. If mutedErrors is true, then set baseURL to about:blank.
    if (muted_errors == MutedErrors::Yes)
        base_url = URL::about_blank();

    // FIXME: 2. If scripting is disabled for settings and bypassDisabledScripting is false, then set source to the empty string.
    if (is_scripting_disabled(settings))
        source = {};

    // 3. Let script be a new classic script that this algorithm will subsequently initialize.
    // 4. Set script's settings object to settings.
    // 5. Set script's base URL to baseURL.
    auto script = GC::Heap::the().allocate<ClassicScript>(move(base_url), move(filename), settings);

    // 6. Set script's fetch options to options.
    // NB: Callers set the script's fetch options once it has been created.

    // 7. Set script's muted errors to mutedErrors.
    script->m_muted_errors = muted_errors;

    // 8. Set script's parse error and error to rethrow to null.
    script->set_parse_error(JS::js_null());
    script->set_error_to_rethrow(JS::js_null());

    // FIXME: 9. Record classic script creation time given script and sourceURLForWindowScripts.

    // 10. Let result be ParseScript(source, settings's realm, script).
    // Note: Passing script as the last parameter here ensures result.[[HostDefined]] will be script.
    auto parse_timer = Core::ElapsedTimer::start_new();
    auto source_code = JS::SourceCode::create(script->display_filename(), source);
    auto parsed = JS::ParsedProgram::parse(move(source), JS::ProgramType::Script, source_line_number);
    auto result = JS::create_script(move(parsed), move(source_code), settings.realm(), script->filename(), script.ptr());
    dbgln_if(HTML_SCRIPT_DEBUG, "ClassicScript: Parsed {} in {}ms", script->filename(), parse_timer.elapsed_milliseconds());

    // 11. If result is a list of errors:
    if (result.is_error()) {
        auto& parse_error = result.error().first();
        dbgln_if(HTML_SCRIPT_DEBUG, "ClassicScript: Failed to parse: {}", parse_error.to_utf16_string());

        // 1. Set script's parse error and its error to rethrow to result[0].
        script->set_parse_error(JS::SyntaxError::create(settings.realm(), parse_error.to_utf16_string()), parse_error.position);
        script->set_error_to_rethrow(script->parse_error());

        // 2. Return script.
        return script;
    }

    // 12. Set script's record to result.
    script->m_script_record = *result.release_value();
    register_source(*script, is_inline_source, source_line_number);

    // 13. Return script.
    return script;
}

GC::Ref<ClassicScript> ClassicScript::create_from_pre_parsed(ByteString filename, NonnullRefPtr<JS::SourceCode const> source_code, EnvironmentSettingsObject& settings, URL::URL base_url, JS::ParsedProgram parsed, MutedErrors muted_errors)
{
    auto& realm = settings.realm();

    if (muted_errors == MutedErrors::Yes)
        base_url = URL::about_blank();

    auto script = GC::Heap::the().allocate<ClassicScript>(move(base_url), move(filename), settings);

    script->m_muted_errors = muted_errors;
    script->set_parse_error(JS::js_null());
    script->set_error_to_rethrow(JS::js_null());

    auto parse_timer = Core::ElapsedTimer::start_new();
    auto result = JS::create_script(move(parsed), move(source_code), realm, script->filename(), script.ptr());
    dbgln_if(HTML_SCRIPT_DEBUG, "ClassicScript: Compiled pre-parsed {} in {}ms", script->filename(), parse_timer.elapsed_milliseconds());

    if (result.is_error()) {
        auto& parse_error = result.error().first();
        dbgln_if(HTML_SCRIPT_DEBUG, "ClassicScript: Failed to compile: {}", parse_error.to_utf16_string());

        script->set_parse_error(JS::SyntaxError::create(realm, parse_error.to_utf16_string()), parse_error.position);
        script->set_error_to_rethrow(script->parse_error());

        return script;
    }

    script->m_script_record = *result.release_value();
    register_source(*script, ScriptRegistry::IsInlineSource::No, 1);

    return script;
}

GC::Ref<ClassicScript> ClassicScript::create_from_pre_compiled(ByteString filename, NonnullRefPtr<JS::SourceCode const> source_code, EnvironmentSettingsObject& settings, URL::URL base_url, JS::CompiledProgram compiled, MutedErrors muted_errors)
{
    auto& realm = settings.realm();

    if (muted_errors == MutedErrors::Yes)
        base_url = URL::about_blank();

    auto script = GC::Heap::the().allocate<ClassicScript>(move(base_url), move(filename), settings);

    script->m_muted_errors = muted_errors;
    script->set_parse_error(JS::js_null());
    script->set_error_to_rethrow(JS::js_null());

    auto parse_timer = Core::ElapsedTimer::start_new();
    auto result = JS::create_script(move(compiled), move(source_code), realm, script->filename(), script.ptr());
    dbgln_if(HTML_SCRIPT_DEBUG, "ClassicScript: Materialized pre-compiled {} in {}ms", script->filename(), parse_timer.elapsed_milliseconds());

    if (result.is_error()) {
        auto& parse_error = result.error().first();
        dbgln_if(HTML_SCRIPT_DEBUG, "ClassicScript: Failed to materialize: {}", parse_error.to_utf16_string());

        script->set_parse_error(JS::SyntaxError::create(realm, parse_error.to_utf16_string()), parse_error.position);
        script->set_error_to_rethrow(script->parse_error());

        return script;
    }

    script->m_script_record = *result.release_value();
    register_source(*script, ScriptRegistry::IsInlineSource::No, 1);

    return script;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#run-a-classic-script
// NB: The Rust bindings run the script, in Libraries/LibWeb/Bindings/Rust/src/html/running_scripts.rs.
JS::Completion ClassicScript::run(RethrowErrors rethrow_errors, GC::Ptr<JS::Environment> lexical_environment_override)
{
    return JS::HostABI::completion_from_abi<JS::Value>(web_html_run_a_classic_script(vm(), *this, rethrow_errors == RethrowErrors::Yes, lexical_environment_override.ptr()));
}

ClassicScript::ClassicScript(URL::URL base_url, ByteString filename, EnvironmentSettingsObject& settings)
    : Script(move(base_url), move(filename), settings)
{
}

ClassicScript::ClassicScript(URL::URL base_url, ByteString filename, Utf16String display_filename, EnvironmentSettingsObject& settings)
    : Script(move(base_url), move(filename), move(display_filename), settings)
{
}

ClassicScript::~ClassicScript() = default;

void ClassicScript::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_script_record);
}

// Called by the Rust bindings, in Libraries/LibWeb/Bindings/Rust/src/html/promise_rejection_tracking.rs and
// Libraries/LibWeb/Bindings/Rust/src/html/running_scripts.rs.
extern "C" {
bool web_html_classic_script_has_muted_errors(ClassicScript& script);
bool web_html_classic_script_for_running(ClassicScript&, EnvironmentSettingsObject** settings_object, JSValue* error_to_rethrow, void** record, bool* muted_errors);
void web_html_report_an_exception_for_script(Script&, JSValue exception);
}

// Step 2 of https://html.spec.whatwg.org/multipage/webappapis.html#run-a-classic-script, which checks if we can run
// script with the script's settings object, and what running the script reads of it.
bool web_html_classic_script_for_running(ClassicScript& script, EnvironmentSettingsObject** settings_object, JSValue* error_to_rethrow, void** record, bool* muted_errors)
{
    auto& settings = script.settings_object();
    if (can_run_script(settings) == RunScriptDecision::DoNotRun)
        return false;
    *settings_object = &settings;
    *error_to_rethrow = JS::HostABI::value_to_abi(script.error_to_rethrow());
    *record = script.script_record().ptr();
    *muted_errors = script.muted_errors() == ClassicScript::MutedErrors::Yes;
    return true;
}

// Reports the exception for the global object of the script's settings object, with the script as the script that the
// error comes from.
void web_html_report_an_exception_for_script(Script& script, JSValue exception)
{
    report_an_exception(script.settings_object().global_object(), JS::HostABI::value_from_abi(exception), OmitError::No, &script);
}

bool web_html_classic_script_has_muted_errors(ClassicScript& script)
{
    return script.muted_errors() == ClassicScript::MutedErrors::Yes;
}

}
