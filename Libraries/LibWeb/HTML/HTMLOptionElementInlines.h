/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

// NB: The shell HTMLOptionElement.h, which Rust/build.rs generates, ends by including this.

#include <AK/Utf16String.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Export.h>

namespace Web::HTML {

// NB: libweb_rust keeps the state of an option element in the class state of its core, and in the payload of the
//     element, an OptionCore right after its HTMLElement base, see Rust/src/html/option.rs.
inline DOM::RustFFI::OptionCore& option_core(HTMLOptionElement const& option)
{
    static_assert(sizeof(HTMLOptionElement) == sizeof(DOM::RustFFI::HTMLElementPrefix));
    return *reinterpret_cast<DOM::RustFFI::OptionCore*>(reinterpret_cast<u8*>(const_cast<HTMLOptionElement*>(&option)) + sizeof(DOM::RustFFI::HTMLElementPrefix));
}

// https://html.spec.whatwg.org/multipage/form-elements.html#concept-option-selectedness
inline bool option_selectedness(HTMLOptionElement const& option)
{
    return option.class_state() & DOM::RustFFI::OPTION_SELECTEDNESS;
}

// https://html.spec.whatwg.org/multipage/form-elements.html#cached-nearest-ancestor-select-element
inline DOM::Node* option_cached_nearest_ancestor_select(HTMLOptionElement const& option)
{
    return option_core(option).cached_nearest_ancestor_select.ptr();
}

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-text
inline Utf16String option_text(HTMLOptionElement const& option)
{
    return Utf16String::adopt_raw(DOM::RustFFI::rust_html_option_string(&option, DOM::RustFFI::OptionString::Text));
}

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-text
inline void option_set_text(HTMLOptionElement& option, Utf16String const& text)
{
    DOM::RustFFI::rust_html_option_set_text(&option, text.raw_identity());
}

// https://html.spec.whatwg.org/multipage/form-elements.html#concept-option-label
inline Utf16String option_label(HTMLOptionElement const& option)
{
    return Utf16String::adopt_raw(DOM::RustFFI::rust_html_option_string(&option, DOM::RustFFI::OptionString::Label));
}

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-label
inline Utf16String option_idl_label(HTMLOptionElement const& option)
{
    return Utf16String::adopt_raw(DOM::RustFFI::rust_html_option_string(&option, DOM::RustFFI::OptionString::IdlLabel));
}

// https://html.spec.whatwg.org/multipage/form-elements.html#concept-option-value
inline Utf16String option_value(HTMLOptionElement const& option)
{
    return Utf16String::adopt_raw(DOM::RustFFI::rust_html_option_string(&option, DOM::RustFFI::OptionString::Value));
}

// https://html.spec.whatwg.org/multipage/form-elements.html#concept-option-disabled
inline bool option_is_disabled(HTMLOptionElement const& option)
{
    return DOM::RustFFI::rust_html_option_is_disabled(&option);
}

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-selected
// NB: This one is not inline, since code outside of LibWeb calls it, and LibWeb does not export the functions of
//     libweb_rust.
WEB_API void option_set_selected(HTMLOptionElement&, bool selected);

}
