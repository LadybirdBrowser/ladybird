/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/Invalidation/PseudoClassInvalidator.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>

namespace Web::CSS::Invalidation {

// Only :focus-within needs this walk. The style engine moves :hover with the elements that hold it.
bool descendants_hold_a_propagating_state_source(DOM::Node& node)
{
    auto source = node.document().focused_area();
    return source && source.ptr() != &node && StyleEngineFFI::style_engine_subtree_holds_focus_within_source(&node, source.ptr());
}

bool holds_a_propagating_state_source(DOM::Node& node)
{
    auto source = node.document().focused_area();
    return source && StyleEngineFFI::style_engine_subtree_holds_focus_within_source(&node, source.ptr());
}

static void republish_focus_within(GC::Ptr<DOM::Node> from)
{
    if (from)
        StyleEngineFFI::style_engine_republish_focus_within_chain(from.ptr());
}

// A state that propagates to ancestors is a statement about the subtree below them, so moving a
// subtree that holds one moves the state: the chain above where it was stops holding it and the
// chain above where it landed starts, and no feature of any element in either chain moved to say
// so. The source has not moved relative to itself, so each element is asked its own answer rather
// than being told a transition.
void invalidate_style_after_subtree_place_changed(DOM::Node& subtree, GC::Ptr<DOM::Node> old_parent)
{
    auto source = subtree.document().focused_area();
    if (!source || !StyleEngineFFI::style_engine_subtree_holds_focus_within_source(&subtree, source.ptr()))
        return;
    republish_focus_within(source);
    republish_focus_within(old_parent);
}

// The same for a subtree that has just joined a connected parent from a tree of its own, before any of its nodes is
// connected.
void invalidate_style_after_subtree_connecting(DOM::Node& subtree)
{
    auto source = subtree.document().focused_area();
    if (!source)
        return;
    // OPTIMIZATION: A connected source cannot be in the disconnected subtree. A slot in the subtree
    //               can only take the source if its host is outside the subtree.
    if (source->is_connected() && !subtree.is_connected() && !subtree.root().is_shadow_root())
        return;
    if (StyleEngineFFI::style_engine_subtree_holds_focus_within_source(&subtree, source.ptr()))
        republish_focus_within(source);
}

// Whether the focused element takes keyboard input decides whether it indicates focus, which then moves without focus
// moving, so the element is asked its own answer.
void invalidate_style_after_focused_element_keyboard_input_change(DOM::Document& document)
{
    if (auto* element = as_if<DOM::Element>(document.focused_area().ptr()))
        StyleEngineFFI::style_engine_record_element_state_changed(element, StyleEngineFFI::FfiStateFact::FocusVisible, element->should_indicate_focus());
}

// A slot leaving takes the flat tree chain of the elements assigned to it along, though they stay where they are, so
// that the source stands in no chain through the subtree by the time the subtree has left.
void invalidate_style_after_subtree_holding_a_state_source_left(DOM::Node& subtree, GC::Ptr<DOM::Node> old_parent)
{
    auto source = subtree.document().focused_area();
    if (!source)
        return;
    republish_focus_within(source);
    republish_focus_within(&subtree);
    republish_focus_within(old_parent);
}

}
