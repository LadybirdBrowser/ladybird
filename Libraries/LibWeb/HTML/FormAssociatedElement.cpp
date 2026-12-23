/*
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024-2026, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2024, Tim Ledbetter <tim.ledbetter@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/FormAssociatedElement.h>
#include <LibWeb/HTML/HTMLFormElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/Page/Page.h>
#include <LibWebCommon/Bindings/CSS.h>

namespace Web::HTML {

// NB: libweb_rust keeps the form owner, see Rust/src/html/form_owner.rs.
HTMLFormElement* FormAssociatedElement::form()
{
    return static_cast<HTMLFormElement*>(const_cast<DOM::Node*>(DOM::RustFFI::rust_html_form_owner(&form_associated_element_to_html_element())));
}

HTMLFormElement const* FormAssociatedElement::form() const
{
    return static_cast<HTMLFormElement const*>(DOM::RustFFI::rust_html_form_owner(&form_associated_element_to_html_element()));
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-disabled
// NB: libweb_rust works out whether a form control is disabled, see Rust/src/html/form_controls.rs.
bool FormAssociatedElement::is_button() const
{
    return DOM::RustFFI::rust_html_is_button(&form_associated_element_to_html_element());
}

Optional<Utf16String> FormAssociatedElement::optional_value_from_rust() const
{
    if (auto raw = DOM::RustFFI::rust_html_optional_value(&form_associated_element_to_html_element()))
        return Utf16String::adopt_raw(raw);
    return {};
}

bool FormAssociatedElement::enabled() const
{
    return !DOM::RustFFI::rust_html_is_disabled_form_control(&form_associated_element_to_html_element());
}

void FormAssociatedElement::reposition_associated_elements_after_move(Badge<DOM::Element>, DOM::Node& moved_subtree_root)
{
    DOM::RustFFI::rust_html_reposition_associated_elements_after_move(&moved_subtree_root);
}

void FormAssociatedElement::submit_button_state_changed()
{
    DOM::RustFFI::rust_html_submit_button_state_changed(&form_associated_element_to_html_element());
}

HTMLElement& FormAssociatedElement::form_associated_element_to_html_element()
{
    return static_cast<HTMLElement&>(*this);
}

Utf16String FormAssociatedElement::form_value() const
{
    return form_associated_element_to_html_element().form_value();
}

void FormAssociatedElement::clear_algorithm()
{
    form_associated_element_to_html_element().clear_algorithm();
}

bool FormAssociatedElement::is_mutable() const
{
    return form_associated_element_to_html_element().is_mutable();
}

// NB: Reports the problems with the constraints of this element to the user, as the report validity steps and the
//     interactive validation of the constraints of a form do.
bool FormAssociatedElement::show_validation_message()
{
    auto& element = form_associated_element_to_html_element();
    auto* validation_anchor = const_cast<DOM::Node*>(DOM::RustFFI::rust_html_face_validation_anchor(&element));
    auto& anchor = validation_anchor ? as<HTMLElement>(*validation_anchor) : element;
    if (!anchor.check_visibility({}))
        return false;
    DOM::RustFFI::rust_html_run_focusing_steps(&anchor, nullptr, DOM::RustFFI::FocusTrigger::Other, DOM::RustFFI::ScrollIntoViewOnFocus::Yes, DOM::RustFFI::RequestedFocusVisibility::Unspecified);
    // A focus handler can hide the anchor. Keep the focus decision, and omit the prompt for the hidden field.
    if (!anchor.check_visibility({}))
        return true;
    DOM::web_dom_scroll_into_view(&anchor, nullptr, Bindings::ScrollBehavior::Instant, Bindings::ScrollLogicalPosition::Nearest, Bindings::ScrollLogicalPosition::Nearest);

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

void set_associated_shadow_host_pseudo_element(DOM::Node* element, DOM::RustFFI::ShadowHostPseudoElement pseudo_element)
{
    auto pseudo = [&] {
        switch (pseudo_element) {
        case DOM::RustFFI::ShadowHostPseudoElement::Placeholder:
            return CSS::PseudoElement::Placeholder;
        case DOM::RustFFI::ShadowHostPseudoElement::WebkitSearchCancelButton:
            return CSS::PseudoElement::WebkitSearchCancelButton;
        case DOM::RustFFI::ShadowHostPseudoElement::WebkitColorSwatchWrapper:
            return CSS::PseudoElement::WebkitColorSwatchWrapper;
        case DOM::RustFFI::ShadowHostPseudoElement::ColorSwatch:
            return CSS::PseudoElement::ColorSwatch;
        case DOM::RustFFI::ShadowHostPseudoElement::SliderTrack:
            return CSS::PseudoElement::SliderTrack;
        case DOM::RustFFI::ShadowHostPseudoElement::SliderFill:
            return CSS::PseudoElement::SliderFill;
        case DOM::RustFFI::ShadowHostPseudoElement::SliderThumb:
            return CSS::PseudoElement::SliderThumb;
        case DOM::RustFFI::ShadowHostPseudoElement::FileSelectorButton:
            return CSS::PseudoElement::FileSelectorButton;
        case DOM::RustFFI::ShadowHostPseudoElement::DetailsContent:
            return CSS::PseudoElement::DetailsContent;
        }
        VERIFY_NOT_REACHED();
    }();
    as<DOM::Element>(*element).set_associated_shadow_host_pseudo_element(pseudo);
}

}
