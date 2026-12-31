/*
 * Copyright (c) 2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <AK/Optional.h>
#include <LibGC/Ptr.h>
#include <LibURL/Origin.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/webappapis.html#windoworworkerglobalscope

// Runs the steps that a worker closes with, given the settings object of its global scope.
WEB_API void run_closing_steps_of_worker(EnvironmentSettingsObject&);

bool has_pending_activity(EnvironmentSettingsObject&, DOM::EventTarget const&);

WEB_API void set_experimental_interfaces_exposed(bool);
bool expose_experimental_interfaces();
bool expose_experimental_interface(EnvironmentSettingsObject const&, StringView name);

}
