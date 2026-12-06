/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/FragmentDirective.h>

namespace Web::DOM {

// Defined in Bindings/Rust/src/dom/fragment_directive.rs.
extern "C" void* web_rust_fragment_directive_create();

GC::Ref<FragmentDirective> FragmentDirective::create()
{
    return *static_cast<FragmentDirective*>(web_rust_fragment_directive_create());
}

}
