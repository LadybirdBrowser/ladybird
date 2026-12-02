/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/HTML/UserActivation.h>

namespace Web::HTML {

// Defined in Bindings/Rust/src/html/user_activation.rs.
extern "C" void* web_rust_user_activation_create(JSVM*, Window*);

GC::Ref<UserActivation> UserActivation::create(Window& window)
{
    return *static_cast<UserActivation*>(web_rust_user_activation_create(JS::HostABI::vm_to_abi(JS::VM::the()), &window));
}

}
