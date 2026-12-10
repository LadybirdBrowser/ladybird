/*
 * Copyright (c) 2021-2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/HTML/Scripting/ClassicScript.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/ScriptCompilation.h>

namespace Web::HTML {

extern "C" {
// Defined in Libraries/LibWeb/Bindings/Rust/src/html/running_scripts.rs.
bool web_html_run_a_classic_script(ClassicScript&);
bool web_html_run_a_classic_script_for_string_result(ClassicScript&, FlatPtr* result);

// Defined in Libraries/LibWeb/Bindings/Rust/src/html/scripts.rs.
void web_html_create_classic_script_record(ClassicScript&, EnvironmentSettingsObject&, FlatPtr display_filename, FlatPtr source, size_t source_line_number, bool is_inline_source, GC::Cell* world_realm);
void web_html_create_classic_script_record_from_compilation(ClassicScript&, EnvironmentSettingsObject&, FlatPtr display_filename, ScriptCompilationState*);
}

GC_DEFINE_ALLOCATOR(ClassicScript);

// https://html.spec.whatwg.org/multipage/webappapis.html#creating-a-classic-script
GC::Ref<ClassicScript> ClassicScript::create(ByteString filename, Utf16String source, EnvironmentSettingsObject& settings, URL::URL base_url, size_t source_line_number, MutedErrors muted_errors, ScriptRegistry::IsInlineSource is_inline_source, GC::Ptr<GC::Cell> world_realm)
{
    // 1. If mutedErrors is true, then set baseURL to about:blank.
    if (muted_errors == MutedErrors::Yes)
        base_url = URL::about_blank();

    // 2. If scripting is disabled for settings and bypassDisabledScripting is false, then set source to the empty string.
    // NB: bypassDisabledScripting is true for a script of a wrapper world other than the main one, see
    //     can_run_script().
    auto bypass_disabled_scripting = world_realm ? BypassDisabledScripting::Yes : BypassDisabledScripting::No;
    if (is_scripting_disabled(settings) && bypass_disabled_scripting == BypassDisabledScripting::No)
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
    // NB: The Rust bindings give the script its parse error and error to rethrow, which start as null.

    // FIXME: 9. Record classic script creation time given script and sourceURLForWindowScripts.

    // NB: The Rust bindings run the remaining steps, which parse the source and set the script's record, or its parse
    //     error and error to rethrow, in Libraries/LibWeb/Bindings/Rust/src/html/scripts.rs.
    web_html_create_classic_script_record(*script, settings, script->display_filename().raw_identity(), move(source).into_raw(), source_line_number, is_inline_source == ScriptRegistry::IsInlineSource::Yes, world_realm.ptr());
    return script;
}

// NB: This creates a classic script from a finished compilation of its source, which the Rust bindings turn into the
//     script's record.
GC::Ref<ClassicScript> ClassicScript::create_from_compilation(ByteString filename, ScriptCompilation compilation, EnvironmentSettingsObject& settings, URL::URL base_url, MutedErrors muted_errors)
{
    if (muted_errors == MutedErrors::Yes)
        base_url = URL::about_blank();

    auto script = GC::Heap::the().allocate<ClassicScript>(move(base_url), move(filename), settings);
    script->m_muted_errors = muted_errors;
    web_html_create_classic_script_record_from_compilation(*script, settings, script->display_filename().raw_identity(), move(compilation).release_to_rust());
    return script;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#run-a-classic-script
// NB: The Rust bindings run the script, in Libraries/LibWeb/Bindings/Rust/src/html/running_scripts.rs.
bool ClassicScript::run()
{
    return web_html_run_a_classic_script(*this);
}

Optional<Utf16String> ClassicScript::run_for_string_result()
{
    FlatPtr result = 0;
    if (!web_html_run_a_classic_script_for_string_result(*this, &result))
        return {};
    return Utf16String::adopt_raw(result);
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

// Called by the Rust bindings, in Libraries/LibWeb/Bindings/Rust/src/html/running_scripts.rs.
extern "C" bool web_html_classic_script_for_running(ClassicScript&, bool bypass_disabled_scripting, EnvironmentSettingsObject** settings_object, bool* muted_errors);

// Step 2 of https://html.spec.whatwg.org/multipage/webappapis.html#run-a-classic-script, which checks if we can run
// script with the script's settings object, and what running the script reads of it. The script bypasses disabled
// scripting if it is of a wrapper world other than the main one.
bool web_html_classic_script_for_running(ClassicScript& script, bool bypass_disabled_scripting, EnvironmentSettingsObject** settings_object, bool* muted_errors)
{
    auto& settings = script.settings_object();
    if (can_run_script(settings, bypass_disabled_scripting ? BypassDisabledScripting::Yes : BypassDisabledScripting::No) == RunScriptDecision::DoNotRun)
        return false;
    *settings_object = &settings;
    *muted_errors = script.muted_errors() == ClassicScript::MutedErrors::Yes;
    return true;
}

}
