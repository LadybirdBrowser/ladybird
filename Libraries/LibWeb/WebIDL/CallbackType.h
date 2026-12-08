/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Cell.h>
#include <LibGC/Function.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::WebIDL {

// https://webidl.spec.whatwg.org/#idl-callback-interface
// NB: A callback function value or a callback interface value, which the Rust bindings create and invoke, see
//     Bindings/Rust/src/bindings/callback.rs. It holds the object and the callback context.
class CallbackType final : public GC::ForeignCell {
public:
    // https://webidl.spec.whatwg.org/#dfn-callback-context
    WEB_API HTML::EnvironmentSettingsObject& callback_context() const;
};

// NB: A callback for the event listeners and the observers that LibWeb creates for itself, whose object is a built-in
//     function in the realm of the settings object, which is its callback context. The Rust bindings create it, see
//     Bindings/Rust/src/webidl/callback_type.rs. When called, the function runs the steps with the event that its first
//     argument is the wrapper of, or with null if it is not one.
using NativeCallbackSteps = GC::Function<void(DOM::Event*)>;
WEB_API GC::Ref<CallbackType> create_native_callback(HTML::EnvironmentSettingsObject&, GC::Ref<NativeCallbackSteps>);

}
