/*
 * Copyright (c) 2021-2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/HTML/Scripting/ClassicScript.h>
#include <LibWeb/HTML/Scripting/Environments.h>

namespace Web::HTML {

extern "C" {
// Defined in Libraries/LibWeb/Bindings/Rust/src/html/running_scripts.rs.
bool web_html_run_a_classic_script(ClassicScript&);
bool web_html_run_a_classic_script_for_string_result(ClassicScript&, FlatPtr* result);

// Defined in Libraries/LibWeb/Bindings/Rust/src/html/scripts.rs.
ClassicScript* web_html_create_a_classic_script(EnvironmentSettingsObject&, FlatPtr filename, FlatPtr source, URL::FFI::RustUrl const& base_url, size_t source_line_number, bool muted_errors, bool is_inline_source, GC::Cell* world_realm);

ClassicScript* web_html_create_a_cached_classic_script_of_world(EnvironmentSettingsObject&, FlatPtr filename, FlatPtr source, URL::FFI::RustUrl const& base_url, FlatPtr cache_partition, GC::Cell* world_realm);

// Called by Libraries/LibWeb/Bindings/Rust/src/html/scripts.rs.
ClassicScript* web_html_allocate_a_classic_script(EnvironmentSettingsObject&, URL::FFI::RustUrl const& base_url, FlatPtr filename, bool muted_errors);
}

GC_DEFINE_ALLOCATOR(ClassicScript);

// https://html.spec.whatwg.org/multipage/webappapis.html#creating-a-classic-script
// NB: The Rust bindings create the script, in Libraries/LibWeb/Bindings/Rust/src/html/scripts.rs.
GC::Ref<ClassicScript> ClassicScript::create(ByteString filename, Utf16String source, EnvironmentSettingsObject& settings, URL::URL base_url, size_t source_line_number, MutedErrors muted_errors, ScriptRegistry::IsInlineSource is_inline_source, GC::Ptr<GC::Cell> world_realm)
{
    auto rust_base_url = base_url.to_rust();
    return *web_html_create_a_classic_script(settings, Utf16String::from_utf8(filename).into_raw(), move(source).into_raw(), rust_base_url, source_line_number, muted_errors == MutedErrors::Yes, is_inline_source == ScriptRegistry::IsInlineSource::Yes, world_realm.ptr());
}

GC::Ref<ClassicScript> ClassicScript::create_cached(ByteString filename, Utf16String source, EnvironmentSettingsObject& settings, URL::URL base_url, Utf16String cache_partition, GC::Cell& world_realm)
{
    auto rust_base_url = base_url.to_rust();
    return *web_html_create_a_cached_classic_script_of_world(settings, Utf16String::from_utf8(filename).into_raw(), move(source).into_raw(), rust_base_url, move(cache_partition).into_raw(), &world_realm);
}

ClassicScript* web_html_allocate_a_classic_script(EnvironmentSettingsObject& settings, URL::FFI::RustUrl const& rust_base_url, FlatPtr filename, bool muted_errors)
{
    URL::URL base_url;
    base_url.set_from_rust(rust_base_url);
    return GC::Heap::the().allocate<ClassicScript>(move(base_url), Utf16String::from_raw(filename), settings, muted_errors ? ClassicScript::MutedErrors::Yes : ClassicScript::MutedErrors::No).ptr();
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

ClassicScript::ClassicScript(URL::URL base_url, Utf16String filename, EnvironmentSettingsObject& settings, MutedErrors muted_errors)
    : Script(move(base_url), move(filename), settings)
    , m_muted_errors(muted_errors)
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
