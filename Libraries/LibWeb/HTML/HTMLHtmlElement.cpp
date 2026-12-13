/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/HTMLBodyElement.h>
#include <LibWeb/HTML/HTMLFrameSetElement.h>
#include <LibWeb/HTML/HTMLHtmlElement.h>
#include <LibWeb/Layout/Node.h>

namespace Web::HTML {

HTMLHtmlElement::HTMLHtmlElement(DOM::VtableProbe probe)
    : HTMLElement(probe)
{
}

void HTMLHtmlElement::children_changed(ChildrenChangedMetadata const& metadata)
{
    Base::children_changed(metadata);
    publish_body_construction_facts();
}

void HTMLHtmlElement::publish_body_construction_facts()
{
    Optional<Layout::ForcedReadScope> read;
    for (auto* child = first_child(); child; child = child->next_sibling()) {
        if (!is<HTMLBodyElement>(*child) && !is<HTMLFrameSetElement>(*child))
            continue;
        auto& element = as<DOM::Element>(*child);
        CSS::StyleEngineFFI::style_engine_record_element_facts(&element, CSS::StyleEngineFFI::ELEMENT_FACTS_CONSTRUCTION);
        // The box of an element that starts or stops being the document's body is built again.
        if (!element.has_layout_box())
            continue;
        if (!read.has_value())
            read.emplace(document());
        auto const* layout_node = element.unsafe_layout_node(*read);
        if (layout_node && layout_node->is_body() != (document().body() == &element))
            element.set_needs_layout_tree_update(true, DOM::SetNeedsLayoutTreeUpdateReason::StyleChange);
    }
}

}
