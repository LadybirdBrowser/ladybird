/*
 * Copyright (c) 2020-2022, the SerenityOS developers.
 * Copyright (c) 2022, MacDue <macdue@dueutil.tech>
 * Copyright (c) 2023, Bastiaan van der Plaat <bastiaan.v.d.plaat@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/CSSStyleProperties.h>
#include <LibWeb/CSS/PropertyID.h>
#include <LibWeb/CSS/StyleValues/DisplayStyleValue.h>
#include <LibWeb/CSS/StyleValues/KeywordStyleValue.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/HTML/HTMLProgressElement.h>
#include <LibWeb/HTML/Numbers.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Page/Page.h>

namespace Web::HTML {

HTMLProgressElement::HTMLProgressElement(DOM::RustMadePrefix prefix)
    : HTMLElement(prefix)
{
}

HTMLProgressElement::~HTMLProgressElement() = default;

void HTMLProgressElement::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_progress_bar_element);
    visitor.visit(m_progress_value_element);
}

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-progress-value
double HTMLProgressElement::value() const
{
    if (auto value_string = get_attribute(HTML::AttributeNames::value); value_string.has_value()) {
        if (auto value = parse_floating_point_number(*value_string); value.has_value())
            return clamp(*value, 0, max());
    }
    return 0;
}

void HTMLProgressElement::set_value(double value)
{
    if (value < 0)
        value = 0;

    set_attribute_value(HTML::AttributeNames::value, Utf16String::number(value));
}

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-progress-max
WebIDL::Double HTMLProgressElement::max() const
{
    if (auto max_string = get_attribute(HTML::AttributeNames::max); max_string.has_value()) {
        if (auto max = parse_floating_point_number(*max_string); max.has_value())
            if (*max > 0)
                return *max;
    }
    return 1;
}

void HTMLProgressElement::set_max(double value)
{
    if (value <= 0)
        return;

    set_attribute_value(HTML::AttributeNames::max, Utf16String::number(value));
}

double HTMLProgressElement::position() const
{
    if (!is_determinate())
        return -1;

    return value() / max();
}

void HTMLProgressElement::attribute_changed(Utf16FlyString const& local_name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_)
{
    Base::attribute_changed(local_name, old_value, value, namespace_);

    if (namespace_.has_value())
        return;

    if (local_name == HTML::AttributeNames::value || local_name == HTML::AttributeNames::max)
        update_progress_value_element();
}

void HTMLProgressElement::inserted()
{
    Base::inserted();
    create_shadow_tree_if_needed();
}

void HTMLProgressElement::create_shadow_tree_if_needed()
{
    if (shadow_root())
        return;

    auto shadow_root = DOM::ShadowRoot::create(document(), *this, Web::DOM::ShadowRootMode::Closed);
    shadow_root->set_user_agent_internal(true);
    set_shadow_root(shadow_root);

    m_progress_bar_element = MUST(DOM::create_element(document(), HTML::TagNames::div, Namespace::HTML));
    MUST(shadow_root->append_child(*m_progress_bar_element));
    m_progress_bar_element->set_associated_shadow_host_pseudo_element(CSS::PseudoElement::SliderTrack);

    m_progress_value_element = MUST(DOM::create_element(document(), HTML::TagNames::div, Namespace::HTML));
    MUST(m_progress_bar_element->append_child(*m_progress_value_element));
    m_progress_value_element->set_associated_shadow_host_pseudo_element(CSS::PseudoElement::SliderFill);
    update_progress_value_element();
}

void HTMLProgressElement::update_progress_value_element()
{
    if (!m_progress_value_element)
        return;

    // NB: An indeterminate progress bar takes the width of its animated fill from the UA style sheet.
    if (!is_determinate()) {
        (void)MUST(m_progress_value_element->style()->remove_property(CSS::PropertyID::Width));
        return;
    }

    auto width = Utf16String::formatted("{}%", position() * 100);
    MUST(m_progress_value_element->style()->set_property(CSS::PropertyID::Width, width.utf16_view()));
}

void HTMLProgressElement::computed_properties_changed()
{
    if (m_progress_bar_element)
        update_slider_track_style(*m_progress_bar_element);
}

}
