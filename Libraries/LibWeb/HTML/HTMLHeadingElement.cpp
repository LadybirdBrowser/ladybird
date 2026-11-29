/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/HTMLHeadingElement.h>

namespace Web::HTML {

HTMLHeadingElement::HTMLHeadingElement(DOM::RustMadePrefix prefix)
    : HTMLElement(prefix)
{
}

HTMLHeadingElement::~HTMLHeadingElement() = default;

// https://html.spec.whatwg.org/multipage/sections.html#heading-level
WebIDL::UnsignedLong HTMLHeadingElement::heading_level() const
{
    // h1–h6 elements have a heading level, which is given by getting the element's computed heading level.
    if (m_dom_tree_version_for_cached_heading_level != dom_tree_version()) {
        m_dom_tree_version_for_cached_heading_level = dom_tree_version();
        m_cached_heading_level = computed_heading_level();
    }
    return m_cached_heading_level;
}

}
