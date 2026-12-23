/*
 * Copyright (c) 2018-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024-2026, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

// NB: The shell HTMLElement.h, which Rust/build.rs generates, ends by including this.

#include <AK/Array.h>
#include <AK/Utf16String.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::HTML {

// NB: libweb_rust keeps the state of HTML elements and runs their steps, see Rust/src/html/html_element.rs.

// The categories of HTML elements that each class of nodes puts its elements in, by class id, a
// DOM::RustFFI::HTML_ELEMENT_* bit each. See Rust/src/dom/element_kind_facts.rs.
extern "C" WEB_API Array<u8, DOM::node_class_id_count> const ladybird_html_element_categories;

inline bool has_category(HTMLElement const& element, u8 category)
{
    return ladybird_html_element_categories.data()[to_underlying(element.node_class_id())] & category;
}

enum class ContentEditableState : u8 {
    True,
    False,
    PlaintextOnly,
    Inherit,
};

inline ContentEditableState content_editable_state(HTMLElement const& element)
{
    return static_cast<ContentEditableState>(element.html_element_state() & DOM::RustFFI::HTML_ELEMENT_STATE_CONTENT_EDITABLE_MASK);
}

inline bool popover_is_showing(HTMLElement const& element)
{
    return element.html_element_state() & DOM::RustFFI::HTML_ELEMENT_STATE_POPOVER_SHOWING;
}

inline bool is_form_associated_custom_element(HTMLElement const& element)
{
    return element.has_element_core_flag(DOM::RustFFI::ELEMENT_IS_FORM_ASSOCIATED_CUSTOM);
}

inline bool is_form_associated_element(HTMLElement const& element)
{
    return has_category(element, DOM::RustFFI::HTML_ELEMENT_IS_FORM_ASSOCIATED) || is_form_associated_custom_element(element);
}

inline bool is_submittable(HTMLElement const& element)
{
    return has_category(element, DOM::RustFFI::HTML_ELEMENT_IS_SUBMITTABLE) || is_form_associated_custom_element(element);
}

WEB_API void click_element(HTMLElement&);
HTMLFormElement* form_owner(HTMLElement const&);
WEB_API bool is_disabled_form_control(HTMLElement const&);
WEB_API bool is_mutable(HTMLElement const&);
WEB_API Utf16String form_value(HTMLElement const&);
WEB_API void run_clear_algorithm(HTMLElement&);
bool uses_button_layout(HTMLElement const&);
bool is_devolvable_widget(HTMLElement const&);
WEB_API Utf16String get_the_text_steps(HTMLElement&);
GC::Ptr<DOM::Element> scroll_parent(HTMLElement const&);

// NB: libweb_rust calls these, see Rust/src/dom/hooks.rs.
bool show_validation_message(HTMLElement&);
void read_rendered_text_box(void const* read, DOM::Node*, DOM::RustFFI::RenderedTextBox*);
bool run_offset_parent_step(void const* read, DOM::Node*, DOM::RustFFI::OffsetParentStep);
void run_inertness_step(DOM::Node*, DOM::RustFFI::InertnessStep);

WEB_API GC::Ref<DOM::DocumentFragment> template_contents(HTMLTemplateElement const&);

}
