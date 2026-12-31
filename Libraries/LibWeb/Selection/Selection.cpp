/*
 * Copyright (c) 2021-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/DOM/Position.h>
#include <LibWeb/DOM/Range.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/Scrolling.h>
#include <LibWeb/Selection/Selection.h>

namespace Web::Selection {

extern "C" {

// Defined in Bindings/Rust/src/selection/selection.rs.
void* web_selection_create(void* document);
void* web_selection_range(Selection const*);
void* web_selection_document(Selection const*);
void* web_selection_anchor_node(Selection const*);
u32 web_selection_anchor_offset(Selection const*);
void* web_selection_focus_node(Selection const*);
u32 web_selection_focus_offset(Selection const*);
bool web_selection_is_collapsed(Selection const*);
void web_selection_collapse(Selection*, void* node, u32 offset);
}

static DOM::Document& document_from_abi(void* document)
{
    return *static_cast<DOM::Document*>(static_cast<GC::Cell*>(document));
}

static GC::Ptr<DOM::Range> range_from_abi(void* range)
{
    return static_cast<DOM::Range*>(range);
}

static GC::Ptr<DOM::Node> node_from_abi(void* node)
{
    return static_cast<DOM::Node*>(static_cast<GC::Cell*>(node));
}

static void* to_abi(DOM::Node& node)
{
    return static_cast<GC::Cell*>(&node);
}

// https://w3c.github.io/selection-api/#dom-selection-modify
GC::Ref<Selection> Selection::create(GC::Ref<DOM::Document> document)
{
    auto* selection = web_selection_create(to_abi(*document));
    return GC::Ref { *static_cast<Selection*>(selection) };
}

GC::Ptr<DOM::Node> Selection::anchor_node() const { return node_from_abi(web_selection_anchor_node(this)); }
unsigned Selection::anchor_offset() const { return web_selection_anchor_offset(this); }
GC::Ptr<DOM::Node> Selection::focus_node() const { return node_from_abi(web_selection_focus_node(this)); }
unsigned Selection::focus_offset() const { return web_selection_focus_offset(this); }
bool Selection::is_collapsed() const { return web_selection_is_collapsed(this); }
void Selection::collapse(DOM::Node& node, unsigned offset) { web_selection_collapse(this, to_abi(node), offset); }
GC::Ptr<DOM::Range> Selection::range() const { return range_from_abi(web_selection_range(this)); }
GC::Ref<DOM::Document> Selection::document() const { return document_from_abi(web_selection_document(this)); }

}
