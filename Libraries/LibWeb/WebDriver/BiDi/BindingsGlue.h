/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibJS/Console.h>
#include <LibJS/Runtime/ConsoleObject.h>
#include <LibJS/Runtime/Realm.h>
#include <LibWeb/Bindings/Intrinsics.h>
#include <LibWeb/HTML/Scripting/Environments.h>

namespace Web::WebDriver::BiDi::BindingsGlue {

inline HTML::EnvironmentSettingsObject& console_settings(JS::Console& console)
{
    return HTML::principal_realm_settings_object(console.realm());
}

inline JS::Console& console_for(HTML::EnvironmentSettingsObject& settings)
{
    return settings.realm().intrinsics().console_object()->console();
}

}
