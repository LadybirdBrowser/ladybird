/*
 * Copyright (c) 2023, Jonah Shafran <jonahshafran@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/HTML/AttributeNames.h>
#include <LibWeb/Layout/NodeArena.h>
#include <LibWeb/MathML/AttributeNames.h>
#include <LibWeb/MathML/MathMLElement.h>

namespace Web::MathML {

MathMLElement::~MathMLElement() = default;

MathMLElement::MathMLElement(DOM::VtableProbe probe)
    : DOM::Element(probe)
{
}

MathMLElement::MathMLElement(DOM::RustMadePrefix prefix)
    : DOM::Element(prefix)
{
}

void MathMLElement::attribute_changed(Utf16FlyString const& local_name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_)
{
    Base::attribute_changed(local_name, old_value, value, namespace_);
    HTMLOrSVGOrMathMLElement::attribute_changed(local_name, old_value, value, namespace_);

    // https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-attributes:concept-element-attributes-change-ext
    // 1. If namespace is not null, or localName is not the name of an event handler content attribute on element, then return.
    if (!namespace_.has_value() && local_name.view().starts_with(u"on"sv))
        element_event_handler_attribute_changed(local_name, value);

    // NB: These attributes are read by the layout of the element's box.
    if (old_value != value && !namespace_.has_value()) {
        switch (local_name.raw_identity()) {
        case AttributeNames::width.raw_identity():
        case AttributeNames::height.raw_identity():
        case AttributeNames::depth.raw_identity():
        case AttributeNames::lspace.raw_identity():
        case AttributeNames::rspace.raw_identity():
        case AttributeNames::voffset.raw_identity():
        case AttributeNames::linethickness.raw_identity():
        case AttributeNames::minsize.raw_identity():
        case AttributeNames::maxsize.raw_identity():
        case AttributeNames::form.raw_identity():
        case AttributeNames::stretchy.raw_identity():
        case AttributeNames::symmetric.raw_identity():
        case AttributeNames::largeop.raw_identity():
        case AttributeNames::movablelimits.raw_identity():
        case AttributeNames::accent.raw_identity():
        case AttributeNames::accentunder.raw_identity():
            if (style_node_id() != 0)
                DOM::RustFFI::rust_mathml_publish_attribute_facts(document().layout_node_arena().host(), this);
            set_needs_layout_update(DOM::SetNeedsLayoutReason::MathMLAttributeChange);
            break;
        }
    }

    // NB: libweb_rust keeps the url of a MathML a element, see Rust/src/html/hyperlink.rs.
    if (is_mathml_anchor_element() && local_name == AttributeNames::href && !namespace_.has_value())
        DOM::RustFFI::rust_html_hyperlink_href_attribute_changed(this);
}

WebIDL::ExceptionOr<void> MathMLElement::cloned(DOM::Node& node, bool clone_children) const
{
    TRY(Base::cloned(node, clone_children));
    TRY(HTMLOrSVGOrMathMLElement::cloned(node, clone_children));
    return {};
}

void MathMLElement::inserted()
{
    Base::inserted();
    HTMLOrSVGOrMathMLElement::inserted();
}

bool MathMLElement::is_focusable() const
{
    // https://html.spec.whatwg.org/multipage/interaction.html#the-tabindex-attribute
    // NB: A MathML a element with an href attribute is focusable, as an HTML a element with one is.
    if (is_mathml_anchor_element())
        return (Base::is_focusable() || has_attribute(AttributeNames::href)) && meets_focusable_area_rendering_requirements();
    return Base::is_focusable();
}

}
