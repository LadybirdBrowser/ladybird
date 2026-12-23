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

    // As create(), for a script that an extension runs in the wrapper world of many documents. The script is compiled
    // once, and kept in the cache of compiled scripts under the partition and the filename.
    static GC::Ref<ClassicScript> create_cached(ByteString filename, Utf16String source, EnvironmentSettingsObject&, URL::URL base_url, Utf16String cache_partition, GC::Cell& world_realm);

    // Runs the script with rethrow errors set to false, and returns whether its evaluation status is a normal
    // completion.
    bool run();

    // Runs the script with rethrow errors set to false, and returns the value of its evaluation status if that is a
    // normal completion whose value is a String.
    Optional<Utf16String> run_for_string_result();

    MutedErrors muted_errors() const { return m_muted_errors; }

private:
    ClassicScript(URL::URL base_url, Utf16String filename, EnvironmentSettingsObject&, MutedErrors);

    virtual bool is_classic_script() const final { return true; }

    MutedErrors m_muted_errors;
};

}

template<>
inline bool Web::HTML::Script::fast_is<Web::HTML::ClassicScript>() const { return is_classic_script(); }
