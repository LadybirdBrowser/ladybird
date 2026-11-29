/*
 * Copyright (c) 2018-2021, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/CSS/ElementBoxKind.h>
#include <LibWeb/CSS/StyleValues/DisplayStyleValue.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/HTMLBRElement.h>
#include <LibWeb/Layout/Box.h>
#include <LibWeb/Layout/LayoutRustBridge.h>

namespace Web::HTML {

HTMLBRElement::HTMLBRElement(DOM::VtableProbe probe)
    : HTMLElement(probe)
{
}

CSS::ElementBoxKind HTMLBRElement::box_kind() const
{
    return CSS::ElementBoxKind::Break;
}

bool HTMLBRElement::represents_empty_line(Layout::BegunRead const& read) const
{
    auto const* layout_node = this->layout_node(read);
    if (!layout_node || !layout_node->containing_block())
        return false;
    return Layout::RustFFI::layout_script_forced_break_ends_empty_line(layout_node->document_host(),
        Layout::Node::slot_id(layout_node->containing_block()), Layout::Node::slot_id(layout_node));
}

}
