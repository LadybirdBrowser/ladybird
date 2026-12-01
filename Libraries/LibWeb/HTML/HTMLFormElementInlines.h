/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

// NB: The shell HTMLFormElement.h, which Rust/build.rs generates, ends by including this.

#include <AK/Variant.h>
#include <LibGC/RootVector.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/HTML/UserNavigationInvolvement.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::HTML {

// NB: libweb_rust keeps the state of a form element in the payload of the element and in the class state of its core,
//     and runs its algorithms, see Rust/src/html/form.rs. The functions here are what C++ calls of them.

// The form-associated elements whose form owner is the form and that are in its tree, in tree order, which the caller
// reads while no form owner changes.
// NB: libweb_rust keeps the list, see Rust/src/html/form_owner.rs.
inline ReadonlySpan<GC::Member<DOM::Node>> form_associated_elements_in_tree_order(HTMLFormElement const& form)
{
    size_t count = 0;
    auto const* elements = DOM::RustFFI::rust_html_form_associated_elements(&form, &count);
    return { elements, count };
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#default-button
inline DOM::Node const* form_default_button(HTMLFormElement const& form)
{
    return DOM::RustFFI::rust_html_form_default_button(&form);
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#constructing-entry-list
inline bool form_constructing_entry_list(HTMLFormElement const& form)
{
    return form.class_state() & DOM::RustFFI::FORM_CONSTRUCTING_ENTRY_LIST;
}

inline void set_form_constructing_entry_list(HTMLFormElement& form, bool value)
{
    DOM::RustFFI::rust_html_form_set_constructing_entry_list(&form, value);
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-form-submit
inline void submit_form(HTMLFormElement& form, HTMLElement& submitter, UserNavigationInvolvement user_involvement)
{
    DOM::RustFFI::rust_html_submit_form(&form, &submitter, to_underlying(user_involvement));
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#implicit-submission
inline void implicitly_submit_form(HTMLFormElement& form)
{
    DOM::RustFFI::rust_html_implicitly_submit_form(&form);
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-form-reset
inline void reset_form(HTMLFormElement& form)
{
    DOM::RustFFI::rust_html_reset_form(&form);
}

// Restyles the old and the new default button of the form and the element, whose :default state was was_default.
inline void form_default_button_state_maybe_changed(HTMLFormElement& form, DOM::Element& element, bool was_default)
{
    DOM::RustFFI::rust_html_form_default_button_state_maybe_changed(&form, &element, was_default);
}

// https://html.spec.whatwg.org/multipage/forms.html#dom-form-item
inline DOM::Element* form_item(HTMLFormElement const& form, WebIDL::UnsignedLong index)
{
    return static_cast<DOM::Element*>(const_cast<DOM::Node*>(DOM::RustFFI::rust_html_form_item(&form, index)));
}

RadioButtonGroupRegistry& ensure_radio_button_group_registry(HTMLFormElement&);
GC::RootVector<GC::Ref<DOM::Element>> form_submittable_elements(HTMLFormElement const&);
bool form_has_invalid_associated_element(HTMLFormElement const&);
Variant<Empty, GC::Ref<DOM::Node>, GC::Ref<RadioNodeList>> form_named_item_or_radio_node_list(HTMLFormElement const&, Utf16FlyString const& name);

}
