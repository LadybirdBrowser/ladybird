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
#include <LibWeb/MathML/TagNames.h>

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
    if (!namespace_.has_value() && local_name.view().starts_with(u"on"sv)) {
#undef __ENUMERATE
#define __ENUMERATE(attribute_name, event_name)                     \
    if (local_name == HTML::AttributeNames::attribute_name) {       \
        element_event_handler_attribute_changed(local_name, value); \
    }
        ENUMERATE_GLOBAL_EVENT_HANDLERS(__ENUMERATE)
#undef __ENUMERATE
    }

    // NB: These attributes are read by the layout of the element's box.
    if (old_value != value && !namespace_.has_value()
        && local_name.is_one_of(AttributeNames::width, AttributeNames::height, AttributeNames::depth, AttributeNames::lspace, AttributeNames::rspace,
            AttributeNames::voffset, AttributeNames::linethickness, AttributeNames::minsize, AttributeNames::maxsize, AttributeNames::form,
            AttributeNames::stretchy, AttributeNames::symmetric, AttributeNames::largeop, AttributeNames::movablelimits, AttributeNames::accent,
            AttributeNames::accentunder)) {
        if (style_node_id() != 0)
            DOM::RustFFI::rust_mathml_publish_attribute_facts(document().layout_node_arena().host(), this);
        set_needs_layout_update(DOM::SetNeedsLayoutReason::MathMLAttributeChange);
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

Optional<ARIA::Role> MathMLElement::default_role() const
{
    // https://www.w3.org/TR/html-aria/#el-math
    if (local_name() == TagNames::math)
        return ARIA::Role::math;
    return {};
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
