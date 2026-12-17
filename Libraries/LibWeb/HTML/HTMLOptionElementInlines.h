/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

// NB: The shell HTMLOptionElement.h, which Rust/build.rs generates, ends by including this.

#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Export.h>

namespace Web::HTML {

// NB: libweb_rust keeps the state of an option element in the class state of its core, and in the payload of the
//     element, an OptionCore right after its HTMLElement base, see Rust/src/html/option.rs.
static_assert(sizeof(HTMLOptionElement) == sizeof(DOM::RustFFI::HTMLElementPrefix));

// https://html.spec.whatwg.org/multipage/form-elements.html#concept-option-selectedness
inline bool option_selectedness(HTMLOptionElement const& option)
{
    return option.class_state() & DOM::RustFFI::OPTION_SELECTEDNESS;
}

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-selected
// NB: This one is not inline, since code outside of LibWeb calls it, and LibWeb does not export the functions of
//     libweb_rust.
WEB_API void option_set_selected(HTMLOptionElement&, bool selected);

}
