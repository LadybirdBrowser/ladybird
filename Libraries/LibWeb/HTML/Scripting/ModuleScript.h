/*
 * Copyright (c) 2022, networkException <networkexception@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Utf16String.h>
#include <LibWeb/Export.h>
#include <LibWeb/HTML/Scripting/Script.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/webappapis.html#module-script
class WEB_API ModuleScript : public Script {
    GC_CELL(ModuleScript, Script);
    GC_DECLARE_ALLOCATOR(ModuleScript);

public:
    virtual ~ModuleScript() override;

    // NB: world_realm is the realm of a wrapper world other than the main one that the script is of, if not null.
    static GC::Ref<ModuleScript> create_from_compilation(ByteString const& filename, ScriptCompilation, EnvironmentSettingsObject&, URL::URL base_url, GC::Ptr<GC::Cell> world_realm = {});
    static GC::Ref<ModuleScript> create_a_javascript_module_script(ByteString const& filename, Utf16String source, EnvironmentSettingsObject&, URL::URL base_url, size_t source_line_number = 1, ScriptRegistry::IsInlineSource = ScriptRegistry::IsInlineSource::No);
    static GC::Ref<ModuleScript> create_a_css_module_script(ByteString const& filename, Utf16String const& source, EnvironmentSettingsObject&, GC::Ptr<GC::Cell> world_realm = {});
    static GC::Ref<ModuleScript> create_a_json_module_script(ByteString const& filename, Utf16String const& source, EnvironmentSettingsObject&, GC::Ptr<GC::Cell> world_realm = {});
    static GC::Ref<ModuleScript> create_a_text_module_script(ByteString const& filename, Utf16String const& text, EnvironmentSettingsObject&, GC::Ptr<GC::Cell> world_realm = {});
    static GC::Ref<ModuleScript> create_a_webassembly_module_script(ByteString const& filename, ByteBuffer body_bytes, EnvironmentSettingsObject&, URL::URL base_url, GC::Ptr<GC::Cell> world_realm = {});

    enum class PreventErrorReporting {
        Yes,
        No
    };

    GC::Ref<WebIDL::Promise> run(PreventErrorReporting = PreventErrorReporting::No);

protected:
    ModuleScript(Optional<URL::URL> base_url, ByteString filename, EnvironmentSettingsObject&);
    ModuleScript(Optional<URL::URL> base_url, ByteString filename, Utf16String display_filename, EnvironmentSettingsObject&);

private:
    static GC::Ref<ModuleScript> create_internal(Optional<URL::URL> base_url, ByteString const& filename, EnvironmentSettingsObject&);

    virtual bool is_module_script() const final { return true; }

    size_t m_fetch_internal_request_count { 0 };
    size_t m_completed_fetch_internal_request_count { 0 };

    Function<void(ModuleScript const*)> m_completed_fetch_internal_callback;
};

}

template<>
inline bool Web::HTML::Script::fast_is<Web::HTML::ModuleScript>() const { return is_module_script(); }
