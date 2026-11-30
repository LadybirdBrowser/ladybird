/*
 * Copyright (c) 2020, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/HTMLFieldSetElement.h>
#include <LibWeb/HTML/HTMLLegendElement.h>

namespace Web::HTML {

HTMLFieldSetElement::HTMLFieldSetElement(DOM::RustMadePrefix prefix)
    : HTMLElement(prefix)
{
}

HTMLFieldSetElement::~HTMLFieldSetElement() = default;

void HTMLFieldSetElement::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_elements);
}

// https://html.spec.whatwg.org/multipage/form-elements.html#concept-fieldset-disabled
// NB: libweb_rust works out whether a fieldset is disabled, see Rust/src/html/form_controls.rs.
bool HTMLFieldSetElement::is_disabled() const
{
    return DOM::RustFFI::rust_html_is_disabled_field_set(this);
}

void HTMLFieldSetElement::inserted()
{
    Base::inserted();

    if (is_connected())
        document().set_has_form_or_fieldset_element();
}

void HTMLFieldSetElement::attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_)
{
    Base::attribute_changed(name, old_value, value, namespace_);

    if (name == HTML::AttributeNames::disabled)
        DOM::RustFFI::rust_html_refresh_disabled_state_of_descendant_form_controls(this);
}

void HTMLFieldSetElement::children_changed(ChildrenChangedMetadata const& metadata)
{
    Base::children_changed(metadata);

    if (metadata.type == ChildrenChangedMetadata::Type::Removal && is<HTMLLegendElement>(*metadata.node) && has_attribute(HTML::AttributeNames::disabled))
        DOM::RustFFI::rust_html_refresh_disabled_state_of_descendant_form_controls(this);
}

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-fieldset-elements
GC::Ptr<DOM::HTMLCollection> const& HTMLFieldSetElement::elements()
{
    // The elements IDL attribute must return an HTMLCollection rooted at the fieldset element, whose filter matches listed elements.
    if (!m_elements) {
        auto filter = GC::create_function(heap(), [](DOM::Element const& element) {
            if (auto const* form_associated_element = as_if<FormAssociatedElement>(element); form_associated_element && form_associated_element->is_listed())
                return true;

            return false;
        });
        m_elements = DOM::HTMLCollection::create(*this, DOM::HTMLCollection::Scope::Descendants, filter, DOM::HTMLCollection::AttributeInvalidationType::FormControls, DOM::HTMLCollection::Kind::FormControls);
    }
    return m_elements;
}

}
