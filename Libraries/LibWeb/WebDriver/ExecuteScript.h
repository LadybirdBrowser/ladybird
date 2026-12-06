/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2024, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <AK/String.h>
#include <LibGC/Function.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/WebDriver/Response.h>

namespace Web::WebDriver {

// NB: The steps that complete an execution of a script, given the response: the JSON clone of the value the promise
//     of the script was fulfilled with, an error whose data is the JSON clone of the reason it was rejected with, or a
//     script timeout error once the timer fired.
// NB: The steps get a way to make the response of the execution instead of the response itself, so that an execution
//     whose result nobody waits for anymore never runs the JSON clone of its result, which can run script.
//     make_response is only valid during the steps: they call it or drop it before they return, and never keep it.
using OnScriptComplete = GC::Function<void(Function<Response()> make_response)>;

// NB: The arguments are the cell that json_deserialize_script_arguments() returned.
WEB_API GC::Ref<GC::Timer> execute_script(HTML::BrowsingContext const&, String body, GC::Ref<GC::Cell> arguments, Optional<u64> const& timeout_ms, GC::Ref<OnScriptComplete> on_complete);
WEB_API GC::Ref<GC::Timer> execute_async_script(HTML::BrowsingContext const&, String body, GC::Ref<GC::Cell> arguments, Optional<u64> const& timeout_ms, GC::Ref<OnScriptComplete> on_complete);

}
