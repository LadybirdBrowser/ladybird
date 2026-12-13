/*
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/CustomElements/CustomStateSet.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/custom_state_set.rs.
CustomStateSet* web_rust_custom_state_set_create(DOM::Element*);
}

GC::Ref<CustomStateSet> CustomStateSet::create(DOM::Element& element)
{
    return *web_rust_custom_state_set_create(&element);
}

}
