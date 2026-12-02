/*
 * Copyright (c) 2026, Reimar Pihl Browa <mail@reim.ar>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/HTML/External.h>

namespace Web::HTML {

// Defined in Bindings/Rust/src/html/external.rs.
extern "C" void* web_rust_external_create(JSVM*);

GC::Ref<External> External::create()
{
    return *static_cast<External*>(web_rust_external_create(JS::HostABI::vm_to_abi(JS::VM::the())));
}

}
