/*
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16String.h>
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
    // NB: A script of world_realm, the realm of a wrapper world other than the main one whose settings object is the
    //     given one, has its record in that realm, and reports its errors to the global object of that realm.
    static GC::Ref<ClassicScript> create(ByteString filename, Utf16String source, EnvironmentSettingsObject&, URL::URL base_url, size_t source_line_number = 1, MutedErrors = MutedErrors::No, ScriptRegistry::IsInlineSource = ScriptRegistry::IsInlineSource::No, GC::Ptr<GC::Cell> world_realm = {});
    static GC::Ref<ClassicScript> create_from_compilation(ByteString filename, ScriptCompilation, EnvironmentSettingsObject&, URL::URL base_url, MutedErrors);

    // Runs the script with rethrow errors set to false, and returns whether its evaluation status is a normal
    // completion.
    bool run();

    // Runs the script with rethrow errors set to false, and returns the value of its evaluation status if that is a
    // normal completion whose value is a String.
    Optional<Utf16String> run_for_string_result();

    MutedErrors muted_errors() const { return m_muted_errors; }

private:
    ClassicScript(URL::URL base_url, ByteString filename, EnvironmentSettingsObject&);
    ClassicScript(URL::URL base_url, ByteString filename, Utf16String display_filename, EnvironmentSettingsObject&);

    virtual bool is_classic_script() const final { return true; }

    MutedErrors m_muted_errors { MutedErrors::No };
};

}

template<>
inline bool Web::HTML::Script::fast_is<Web::HTML::ClassicScript>() const { return is_classic_script(); }
