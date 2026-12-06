/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/FragmentDirective.h>
#include <LibWeb/Bindings/RustInterface.h>

namespace Web::DOM {

// https://wicg.github.io/scroll-to-text-fragment/#feature-detectability
// FragmentDirective is implemented in Bindings/Rust/src/dom/fragment_directive.rs.
class FragmentDirective final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(FragmentDirective, fragment_directive)

public:
    [[nodiscard]] static GC::Ref<FragmentDirective> create();
};

}
