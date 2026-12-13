/*
 * Copyright (c) 2022, networkException <networkexception@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16String.h>
#include <LibWeb/Export.h>
#include <LibWeb/HTML/Scripting/Script.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/webappapis.html#module-script
class WEB_API ModuleScript final : public Script {
    GC_CELL(ModuleScript, Script);
    GC_DECLARE_ALLOCATOR(ModuleScript);

public:
    virtual ~ModuleScript() override;

    enum class PreventErrorReporting {
        Yes,
        No
    };

    GC::Ref<WebIDL::Promise> run(PreventErrorReporting = PreventErrorReporting::No);

private:
    ModuleScript(Optional<URL::URL> base_url, Utf16String filename, EnvironmentSettingsObject&);

    virtual bool is_module_script() const final { return true; }
};

}

template<>
inline bool Web::HTML::Script::fast_is<Web::HTML::ModuleScript>() const { return is_module_script(); }
