/*
 * Copyright (c) 2026, Reimar Pihl Browa <mail@reim.ar>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/External.h>

namespace Web::HTML {

// Defined in Bindings/Rust/src/html/external.rs.
extern "C" void* web_rust_external_create();

GC::Ref<External> External::create()
{
    return *static_cast<External*>(web_rust_external_create());
}

}
