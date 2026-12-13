/*
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/CustomStateSet.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/custom-elements.html#customstateset
// CustomStateSet is implemented in Bindings/Rust/src/html/custom_state_set.rs, and the element keeps its set entries,
// see Rust/src/html/custom_states.rs.
class WEB_API CustomStateSet final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(CustomStateSet, custom_state_set)

public:
    [[nodiscard]] static GC::Ref<CustomStateSet> create(DOM::Element&);
};

}
