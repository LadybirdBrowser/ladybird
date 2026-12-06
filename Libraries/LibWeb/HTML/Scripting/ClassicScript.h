/*
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16String.h>
#include <LibJS/Script.h>
#include <LibJS/ScriptCompilation.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/Scripting/Script.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/webappapis.html#classic-script
class WEB_API ClassicScript final : public Script {
    GC_CELL(ClassicScript, Script);
    GC_DECLARE_ALLOCATOR(ClassicScript);

public:
    virtual ~ClassicScript() override;

    enum class MutedErrors {
        No,
        Yes,
    };
    static GC::Ref<ClassicScript> create(ByteString filename, Utf16String source, EnvironmentSettingsObject&, URL::URL base_url, size_t source_line_number = 1, MutedErrors = MutedErrors::No, ScriptRegistry::IsInlineSource = ScriptRegistry::IsInlineSource::No);
    static GC::Ref<ClassicScript> create_from_pre_parsed(ByteString filename, NonnullRefPtr<JS::SourceCode const> source_code, EnvironmentSettingsObject&, URL::URL base_url, JS::ParsedProgram, MutedErrors = MutedErrors::No);
    static GC::Ref<ClassicScript> create_from_pre_compiled(ByteString filename, NonnullRefPtr<JS::SourceCode const> source_code, EnvironmentSettingsObject&, URL::URL base_url, JS::CompiledProgram, MutedErrors = MutedErrors::No);

    GC::Ptr<JS::Script> script_record() { return m_script_record; }
    GC::Ptr<JS::Script const> script_record() const { return m_script_record; }

    // Runs the script with rethrow errors set to false, and returns whether its evaluation status is a normal
    // completion.
    bool run();

    // Runs the script with rethrow errors set to false, and returns the value of its evaluation status if that is a
    // normal completion whose value is a String.
    Optional<Utf16String> run_for_string_result();

    // FIXME: The console handles the value of the evaluation status of its scripts in C++, which it should leave to
    //        the Rust bindings.
    JS::Completion run_with_lexical_environment_override(JS::Environment&);

    MutedErrors muted_errors() const { return m_muted_errors; }

private:
    ClassicScript(URL::URL base_url, ByteString filename, EnvironmentSettingsObject&);
    ClassicScript(URL::URL base_url, ByteString filename, Utf16String display_filename, EnvironmentSettingsObject&);

    virtual bool is_classic_script() const final { return true; }

    virtual void visit_edges(Cell::Visitor&) override;

    GC::Ptr<JS::Script> m_script_record;
    MutedErrors m_muted_errors { MutedErrors::No };
};

}

template<>
inline bool Web::HTML::Script::fast_is<Web::HTML::ClassicScript>() const { return is_classic_script(); }
