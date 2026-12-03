/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16String.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/HTMLElement.h>

// NB: The engine functions that the Rust bindings of the members of Element and HTMLElement that query the layout
//     call, see Bindings/Rust/src/css/css.rs and Bindings/Rust/src/html/html_element.rs.

namespace Web::DOM {

// The metrics of an element that web_dom_element_metric() reads.
enum class ElementMetric : u8 {
    ScrollTop,
    ScrollLeft,
    ScrollWidth,
    ScrollHeight,
    ClientTop,
    ClientLeft,
    ClientWidth,
    ClientHeight,
    CurrentCSSZoom,
    OffsetTop,
    OffsetLeft,
    OffsetWidth,
    OffsetHeight,
};

extern "C" {

// Called by Bindings/Rust/src/css/css.rs and Bindings/Rust/src/html/html_element.rs.
double web_dom_element_metric(Element*, ElementMetric);
void web_dom_element_set_scroll_position(Element*, bool is_left, double);
Element* web_html_element_layout_parent(HTML::HTMLElement*, bool is_scroll_parent);
FlatPtr web_html_element_get_the_text(HTML::HTMLElement*);

double web_dom_element_metric(Element* element, ElementMetric metric)
{
    switch (metric) {
    case ElementMetric::ScrollTop:
        return element->scroll_top();
    case ElementMetric::ScrollLeft:
        return element->scroll_left();
    case ElementMetric::ScrollWidth:
        return element->scroll_width();
    case ElementMetric::ScrollHeight:
        return element->scroll_height();
    case ElementMetric::ClientTop:
        return element->client_top();
    case ElementMetric::ClientLeft:
        return element->client_left();
    case ElementMetric::ClientWidth:
        return element->client_width();
    case ElementMetric::ClientHeight:
        return element->client_height();
    case ElementMetric::CurrentCSSZoom:
        return element->current_css_zoom();
    case ElementMetric::OffsetTop:
        return as<HTML::HTMLElement>(*element).offset_top();
    case ElementMetric::OffsetLeft:
        return as<HTML::HTMLElement>(*element).offset_left();
    case ElementMetric::OffsetWidth:
        return as<HTML::HTMLElement>(*element).offset_width();
    case ElementMetric::OffsetHeight:
        return as<HTML::HTMLElement>(*element).offset_height();
    }
    VERIFY_NOT_REACHED();
}

void web_dom_element_set_scroll_position(Element* element, bool is_left, double value)
{
    if (is_left)
        element->set_scroll_left(value);
    else
        element->set_scroll_top(value);
}

Element* web_html_element_layout_parent(HTML::HTMLElement* element, bool is_scroll_parent)
{
    return (is_scroll_parent ? element->scroll_parent() : element->offset_parent()).ptr();
}

FlatPtr web_html_element_get_the_text(HTML::HTMLElement* element)
{
    return element->inner_text().to_raw_leaked();
}
}

}
