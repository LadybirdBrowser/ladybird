/*
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibWeb/CSS/Invalidation/CustomElementInvalidator.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/CustomElements/CustomStateSet.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/custom_state_set.rs.
CustomStateSet* web_rust_custom_state_set_create(JSVM*, DOM::Element*);
bool web_rust_custom_state_set_has_state(CustomStateSet const*, size_t state);
void web_rust_custom_state_set_for_each_state(CustomStateSet const*, void* context, void (*callback)(void*, size_t));

// Called by Bindings/Rust/src/html/custom_state_set.rs.
void web_custom_state_set_invalidate_style(DOM::Element*);
}

void web_custom_state_set_invalidate_style(DOM::Element* element)
{
    CSS::Invalidation::invalidate_style_after_custom_state_set_change(*element);
}

GC::Ref<CustomStateSet> CustomStateSet::create(DOM::Element& element)
{
    return *web_rust_custom_state_set_create(JS::HostABI::vm_to_abi(JS::VM::the()), &element);
}

bool CustomStateSet::has_state(Utf16FlyString const& state) const
{
    return web_rust_custom_state_set_has_state(this, state.raw_identity());
}

void CustomStateSet::for_each_state(Function<void(Utf16FlyString const&)> const& callback) const
{
    web_rust_custom_state_set_for_each_state(this, const_cast<Function<void(Utf16FlyString const&)>*>(&callback), [](void* context, size_t state) {
        (*static_cast<Function<void(Utf16FlyString const&)> const*>(context))(Utf16FlyString::from_raw(state));
    });
}

}
