/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

// NB: The shell HTMLSelectElement.h, which Rust/build.rs generates, ends by including this.

#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/RustFFI.h>

namespace Web::HTML {

// NB: libweb_rust keeps the state of a select element in the payload of the element, a SelectCore right after its
//     HTMLElement base, and renders it, see Rust/src/html/select.rs and Rust/src/html/select_rendering.rs.
inline DOM::RustFFI::SelectCore const& select_core(HTMLSelectElement const& select)
{
    static_assert(sizeof(HTMLSelectElement) == sizeof(DOM::RustFFI::HTMLElementPrefix));
    return *reinterpret_cast<DOM::RustFFI::SelectCore const*>(reinterpret_cast<u8 const*>(&select) + sizeof(DOM::RustFFI::HTMLElementPrefix));
}

// Forgets the keys typed into the type-ahead search of the select element, as it loses focus.
void forget_select_type_ahead(HTMLSelectElement const&);

}
