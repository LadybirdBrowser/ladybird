/*
 * Copyright (c) 2024, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/HTML/ValidityState.h>

namespace Web::HTML {

// Defined in Bindings/Rust/src/html/validity_state.rs.
extern "C" void* web_validity_state_create(JSVM*, DOM::Node const* element);

GC::Ref<ValidityState> ValidityState::create(HTMLElement const& element)
{
    return GC::Ref { *static_cast<ValidityState*>(web_validity_state_create(JS::HostABI::vm_to_abi(JS::VM::the()), &element)) };
}

}
