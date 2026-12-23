/*
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024-2026, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <AK/Utf16String.h>
#include <AK/Utf16View.h>
#include <LibGC/Weak.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/Bindings/HTMLFormElement.h>
#include <LibWebCommon/HTML/FocusTrigger.h>
#include <LibWebCommon/PixelUnits.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::HTML {

// OPTIMIZATION: HTMLElement is the only subclass, which declares the virtual functions of form-associated elements that
//               its subclasses override, and which this reaches with a static cast. So this has no virtual functions,
//               and adds no vtable pointer to every HTML element.
class WEB_API FormAssociatedElement {
public:
    HTMLFormElement* form();
    HTMLFormElement const* form() const;

    bool enabled() const;

    static void reposition_associated_elements_after_move(Badge<DOM::Element>, DOM::Node& moved_subtree_root);

    // https://html.spec.whatwg.org/multipage/forms.html#concept-button
    // NB: libweb_rust works out whether an element is a button, see Rust/src/html/button.rs.
    bool is_button() const;

    // NB: These call the virtual functions of the same names that HTMLElement declares.
    Utf16String form_value() const;
    void clear_algorithm();
    bool is_mutable() const;

    Optional<Utf16String> optional_value_from_rust() const;

    HTMLElement& form_associated_element_to_html_element();
    HTMLElement const& form_associated_element_to_html_element() const { return const_cast<FormAssociatedElement&>(*this).form_associated_element_to_html_element(); }

    bool show_validation_message();

protected:
    FormAssociatedElement() = default;
    ~FormAssociatedElement() = default;

    void submit_button_state_changed();
};

// NB: libweb_rust makes the elements of the internal shadow trees of form controls the elements of these pseudo-elements
//     of their hosts with this, see Rust/src/dom/hooks.rs.
void set_associated_shadow_host_pseudo_element(DOM::Node* element, DOM::RustFFI::ShadowHostPseudoElement);

}
