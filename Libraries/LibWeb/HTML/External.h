/*
 * Copyright (c) 2026, Reimar Pihl Browa <mail@reim.ar>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/External.h>
#include <LibWeb/Bindings/RustInterface.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/obsolete.html#external
// External is implemented in Bindings/Rust/src/html/external.rs.
class External final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(External, external)

public:
    [[nodiscard]] static GC::Ref<External> create();
};

}
