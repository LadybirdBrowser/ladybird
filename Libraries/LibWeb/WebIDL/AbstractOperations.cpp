/*
 * Copyright (c) 2021-2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2021-2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2023, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/WebIDL/CallbackType.h>

namespace Web::WebIDL {

extern "C" {
// Defined in Bindings/Rust/src/webidl/callback_type.rs.
CallbackType* web_webidl_create_native_callback(HTML::EnvironmentSettingsObject&, NativeCallbackSteps&);

// Called by Bindings/Rust/src/webidl/callback_type.rs.
void web_webidl_run_native_callback_steps(NativeCallbackSteps&, DOM::Event*);
}

GC::Ref<CallbackType> create_native_callback(HTML::EnvironmentSettingsObject& settings_object, GC::Ref<NativeCallbackSteps> steps)
{
    return *web_webidl_create_native_callback(settings_object, *steps);
}

void web_webidl_run_native_callback_steps(NativeCallbackSteps& steps, DOM::Event* event)
{
    steps.function()(event);
}

}
