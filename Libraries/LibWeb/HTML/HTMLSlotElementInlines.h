/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

// NB: The shell HTMLSlotElement.h, which Rust/build.rs generates, ends by including this.

#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/DOM/Text.h>

namespace Web::HTML {

// NB: libweb_rust keeps the state of a slot in the payload of the element, a SlotCore right after its HTMLElement base,
//     see Rust/src/dom/slots.rs.
inline DOM::RustFFI::SlotCore const& slot_core(HTMLSlotElement const& slot)
{
    static_assert(sizeof(HTMLSlotElement) == sizeof(DOM::RustFFI::HTMLElementPrefix));
    return *reinterpret_cast<DOM::RustFFI::SlotCore const*>(reinterpret_cast<u8 const*>(&slot) + sizeof(DOM::RustFFI::HTMLElementPrefix));
}

// https://dom.spec.whatwg.org/#slot-assigned-nodes, which libweb_rust keeps in the slot's core. NB: The list is current
// only once assign_slottables_if_needed() has brought it up to date.
inline ReadonlySpan<GC::Member<DOM::Node>> assigned_nodes_internal(HTMLSlotElement const& slot)
{
    auto const& core = slot_core(slot);
    return { core.assigned_nodes.items, core.assigned_nodes.size };
}

// NB: Brings the assigned nodes of the slots of the shadow tree of the slot up to date, if it is in one.
WEB_API void assign_slottables_if_needed(HTMLSlotElement const&);

}

namespace Web::DOM {

// NB: Only a slot is ever assigned to a slottable.
inline GC::Ptr<HTML::HTMLSlotElement> Element::assigned_slot_internal() const
{
    return static_cast<HTML::HTMLSlotElement*>(assigned_slot_in_core());
}

inline GC::Ptr<HTML::HTMLSlotElement> Text::assigned_slot_internal() const
{
    return static_cast<HTML::HTMLSlotElement*>(assigned_slot_in_core());
}

// NB: Elements keep their assigned slot in their cores, and Text nodes in the cores in their rare data. Ancestor walks
//     ask this of every node they pass, so it is inline and checks the node's flag before finding the core.
inline GC::Ptr<HTML::HTMLSlotElement> assigned_slot_for_node(GC::Ref<Node> node)
{
    if (!node->has_assigned_slot())
        return nullptr;
    if (auto const* element = as_if<Element>(*node))
        return element->assigned_slot_internal();
    if (auto const* text = as_if<Text>(*node))
        return text->assigned_slot_internal();
    return nullptr;
}

}
