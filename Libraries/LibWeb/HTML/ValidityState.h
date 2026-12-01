/*
 * Copyright (c) 2024, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/ValidityState.h>
#include <LibWeb/Forward.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#validitystate
// NB: The Rust bindings implement ValidityState, see Bindings/Rust/src/html/validity_state.rs.
class ValidityState final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(ValidityState, validity_state)

public:
    static GC::Ref<ValidityState> create(HTMLElement const&);
};

}
