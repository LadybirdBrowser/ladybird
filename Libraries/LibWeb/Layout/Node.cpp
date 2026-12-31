/*
 * Copyright (c) 2018-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2025, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleValues/CursorStyleValue.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/HTML/NavigableContainer.h>
#include <LibWeb/Layout/LayoutRustBridge.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Layout/NodeArena.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/BoxViews.h>

namespace Web::Layout {

// The build stamps a row out of its node's identity, binds it to the node, and makes the layout node for it here. A row
// stamped for no node at all is an anonymous box.
Node::Node(DOM::Document& document, BindToPreparedArenaSlot, Compositing::RustFFI::NodeSlotId slot)
    : m_arena(document.layout_node_arena())
    , m_slot(slot)
{
    RustFFI::document_host_attach_shell(m_arena->host(), m_slot, this);
}

Node::~Node()
{
    VERIFY(m_arena_is_destroying_shell);
}

void Node::delete_arena_owned_shell(Node& node)
{
    node.m_arena_is_destroying_shell = true;
    delete &node;
}

Compositing::RustFFI::NodeSlotId Node::slot_id(Node const* node)
{
    return node ? node->m_slot : Compositing::RustFFI::NodeSlotId_INVALID;
}

RustFFI::DocumentHost* Node::document_host() const
{
    return m_arena->host();
}

NonnullRefPtr<CSS::CursorStyleValue const> NodeWithStyle::cursor_style_value(size_t index, CSS::ComputedValuesFFI::ComputedCursor const& cursor) const
{
    if (index >= m_cursor_style_values.size())
        m_cursor_style_values.resize(index + 1);
    auto& style_value = m_cursor_style_values[index];
    // NB: The style value keeps the value it was made for alive, so another value can't have the same address.
    if (!style_value || style_value->value().data() != cursor.cursor.pointer)
        style_value = CSS::ComputedValues::InheritedUIValues::cursor_style_value(cursor);
    return *style_value;
}

DOM::Node const* Node::dom_node() const
{
    return const_cast<Node*>(this)->dom_node();
}

DOM::Node* Node::dom_node()
{
    // NB: The document outlives every live row of its arena.
    auto* document = m_arena->document();
    VERIFY(document);
    return dom_node_identity().resolve(*document).ptr();
}

DOM::NodeIdentity Node::dom_node_identity() const
{
    if (is_anonymous())
        return {};
    // The document has no StyleNodeID; its row is the viewport.
    if (kind() == RustFFI::NodeKind::Viewport)
        return DOM::NodeIdentity::of_document();
    // A row kept after its node was removed has a StyleNodeID of 0 and names nothing.
    return DOM::NodeIdentity::of_style_node(style_node_id());
}

static_assert(Node::encode_generated_for(CSS::PseudoElement::After) == RustFFI::GENERATED_FOR_AFTER);
static_assert(Node::encode_generated_for(CSS::PseudoElement::Backdrop) == RustFFI::GENERATED_FOR_BACKDROP);
static_assert(Node::encode_generated_for(CSS::PseudoElement::Before) == RustFFI::GENERATED_FOR_BEFORE);
static_assert(Node::encode_generated_for(CSS::PseudoElement::FirstLetter) == RustFFI::GENERATED_FOR_FIRST_LETTER);
static_assert(Node::encode_generated_for(CSS::PseudoElement::Marker) == RustFFI::GENERATED_FOR_MARKER);
static_assert(Node::encode_generated_for(CSS::first_synthetic_pseudo_element) == RustFFI::GENERATED_FOR_AFTER);
static_assert(Node::encode_generated_for(CSS::last_synthetic_pseudo_element) == RustFFI::GENERATED_FOR_LAST_SYNTHETIC);
static_assert(Node::encode_generated_for(CSS::PseudoElement::Selection) == RustFFI::SELECTION_PSEUDO_KIND + 1);
static_assert(Node::encode_generated_for(CSS::PseudoElement::SearchText) == RustFFI::SEARCH_TEXT_PSEUDO_KIND + 1);
static_assert(Node::encode_generated_for(CSS::PseudoElement::SearchTextCurrent) == RustFFI::SEARCH_TEXT_CURRENT_PSEUDO_KIND + 1);
static_assert(Node::encode_generated_for(CSS::PseudoElement::SpellingError) == RustFFI::SPELLING_ERROR_PSEUDO_KIND + 1);

CSS::StyleNodeID Node::style_node_id() const
{
    return RustFFI::layout_row_style_node(document_host(), m_slot);
}

DOM::Document& Node::document()
{
    VERIFY(m_arena->document());
    return *m_arena->document();
}

DOM::Document const& Node::document() const
{
    VERIFY(m_arena->document());
    return *m_arena->document();
}

}
