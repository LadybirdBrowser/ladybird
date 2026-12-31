/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024-2026, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2024, Tim Ledbetter <tim.ledbetter@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentFragment.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/HTML/HTMLFormElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/HTMLTemplateElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/Page/Page.h>
#include <LibWebCommon/Bindings/CSS.h>

namespace Web::HTML {

// NB: libweb_rust runs the steps of HTML elements, see Rust/src/html/html_element.rs.

// https://html.spec.whatwg.org/multipage/rendering.html#button-layout
// https://html.spec.whatwg.org/multipage/rendering.html#the-button-element-2:button-layout-2
bool uses_button_layout(HTMLElement const& element)
{
    if (auto const* input = as_if<HTMLInputElement>(element))
        return input_has_type_fact(*input, DOM::RustFFI::INPUT_FACT_USES_BUTTON_LAYOUT);
    return element.is_html_button_element();
}

// https://html.spec.whatwg.org/multipage/dom.html#get-the-text-steps
Utf16String get_the_text_steps(HTMLElement const& element)
{
    // NB: libweb_rust runs the steps, see Rust/src/html/inner_text.rs.
    return Utf16String::adopt_raw(DOM::RustFFI::rust_html_get_the_text_steps(&element));
}

void keyboard_scroll_editability_changed(DOM::Node* document)
{
    document->document().page().keyboard_scroll_editability_changed(as<DOM::Document>(*document));
}

// NB: Reports the problems with the constraints of the element to the user, as the report validity steps and the
//     interactive validation of the constraints of a form do.
bool show_validation_message(HTMLElement& element)
{
    auto* validation_anchor = const_cast<DOM::Node*>(DOM::RustFFI::rust_html_face_validation_anchor(&element));
    auto& anchor = validation_anchor ? as<HTMLElement>(*validation_anchor) : element;
    if (!DOM::RustFFI::rust_dom_check_visibility(&anchor))
        return false;
    DOM::RustFFI::rust_html_run_focusing_steps(&anchor, nullptr, DOM::RustFFI::FocusTrigger::Other, DOM::RustFFI::ScrollIntoViewOnFocus::Yes, DOM::RustFFI::RequestedFocusVisibility::Unspecified);
    // A focus handler can hide the anchor. Keep the focus decision, and omit the prompt for the hidden field.
    if (!DOM::RustFFI::rust_dom_check_visibility(&anchor))
        return true;
    DOM::web_dom_scroll_into_view(anchor, Bindings::ScrollBehavior::Instant, Bindings::ScrollLogicalPosition::Nearest, Bindings::ScrollLogicalPosition::Nearest);

    auto& document = anchor.document();
    auto navigable = document.navigable();
    if (!navigable || !document.is_fully_active() || !anchor.is_connected())
        return false;
    auto message = Utf16String::adopt_raw(DOM::RustFFI::rust_html_validation_message_to_show(&element));
    if (message.is_empty())
        return false;
    CSSPixelRect rect;
    DOM::RustFFI::rust_dom_element_bounding_client_rect(&anchor, &rect);
    auto position = navigable->to_page_position(CSSPixelPoint { rect.left(), rect.bottom() });
    document.page().client().page_did_show_validation_message(navigable->local_root()->id(), position, move(message));
    return true;
}

// https://html.spec.whatwg.org/multipage/scripting.html#template-contents
GC::Ref<DOM::DocumentFragment> template_contents(HTMLTemplateElement const& template_element)
{
    return static_cast<DOM::DocumentFragment&>(*DOM::RustFFI::rust_html_template_contents(&template_element));
}

}
