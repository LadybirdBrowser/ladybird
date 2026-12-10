/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

// NB: The shell HTMLSelectElement.h, which Rust/build.rs generates, ends by including this.

#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/HTML/HTMLOptionElement.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::HTML {

// NB: libweb_rust keeps the state of a select element in the payload of the element, a SelectCore right after its
//     HTMLElement base, and renders it, see Rust/src/html/select.rs and Rust/src/html/select_rendering.rs.
inline DOM::RustFFI::SelectCore const& select_core(HTMLSelectElement const& select)
{
    static_assert(sizeof(HTMLSelectElement) == sizeof(DOM::RustFFI::HTMLElementPrefix));
    return *reinterpret_cast<DOM::RustFFI::SelectCore const*>(reinterpret_cast<u8 const*>(&select) + sizeof(DOM::RustFFI::HTMLElementPrefix));
}

// Whether the drop-down box of the select element is open.
inline bool select_is_open(HTMLSelectElement const& select)
{
    return select_core(select).flags & DOM::RustFFI::SELECT_IS_OPEN;
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#user-validity
inline bool select_user_validity(HTMLSelectElement const& select)
{
    return select_core(select).flags & DOM::RustFFI::SELECT_USER_VALIDITY;
}

// Forgets the keys typed into the type-ahead search of the select element, as it loses focus.
void forget_select_type_ahead(HTMLSelectElement const&);

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-item
// NB: The bindings of the indexed properties of a select element call this, see Rust/src/html/options_collection.rs.
inline HTMLOptionElement* select_item(HTMLSelectElement const& select, WebIDL::UnsignedLong index)
{
    return static_cast<HTMLOptionElement*>(const_cast<DOM::Node*>(DOM::RustFFI::rust_html_select_item(&select, index)));
}

}
