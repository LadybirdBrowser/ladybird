/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Cell.h>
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

}
