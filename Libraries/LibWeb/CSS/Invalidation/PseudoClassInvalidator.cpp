/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashTable.h>
#include <AK/StdLibExtras.h>
#include <AK/Vector.h>
#include <LibWeb/CSS/Invalidation/AncestorTraversal.h>
#include <LibWeb/CSS/Invalidation/PseudoClassInvalidator.h>
#include <LibWeb/CSS/SelectorMatching.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/ShadowRoot.h>

namespace Web::CSS::Invalidation {

static bool pseudo_class_propagates_to_ancestors(CSS::PseudoClass pseudo_class)
{
    return pseudo_class == CSS::PseudoClass::FocusWithin;
}

static AncestorTraversal ancestor_traversal_for_pseudo_class(CSS::PseudoClass pseudo_class)
{
    switch (pseudo_class) {
    case CSS::PseudoClass::FocusWithin:
        return AncestorTraversal::FlatTree;
    default:
        return AncestorTraversal::ShadowIncluding;
    }
}

void invalidate_style_after_pseudo_class_state_change(CSS::PseudoClass pseudo_class, GC::Ptr<DOM::Node> old_state, GC::Ptr<DOM::Node> new_state)
{
    if (!old_state && !new_state)
        return;

    // NB: The shadow hosts whose shadow trees contain the focused area have the focus too.
    if (pseudo_class == CSS::PseudoClass::Focus) {
        auto old_elements = SelectorMatching::elements_that_have_the_focus(old_state);
        auto new_elements = SelectorMatching::elements_that_have_the_focus(new_state);
        for (auto const& element : old_elements) {
            if (!new_elements.contains_slow(element))
                record_element_state_changed(*element, pseudo_class, false);
        }
        for (auto const& element : new_elements) {
            if (!old_elements.contains_slow(element))
                record_element_state_changed(*element, pseudo_class, true);
        }
        return;
    }

    bool const propagates = pseudo_class_propagates_to_ancestors(pseudo_class);
    auto traversal = ancestor_traversal_for_pseudo_class(pseudo_class);

    auto build_chain = [&](GC::Ptr<DOM::Node> start) {
        GC::RootHashTable<DOM::Element const*> chain;
        if (!start)
            return chain;
        if (propagates) {
            for_each_inclusive_ancestor_element(*start, traversal, [&](DOM::Element& element) {
                chain.set(&element);
                return element.rendered_in_top_layer() ? TraversalDecision::Break : TraversalDecision::Continue;
            });
        } else if (auto* element = as_if<DOM::Element>(*start)) {
            chain.set(element);
        }
        return chain;
    };

    auto old_chain = build_chain(old_state);
    auto new_chain = build_chain(new_state);

    // Walk start's ancestor chain (inclusive) and invalidate each element whose pseudo-class
    // state changes. Elements in both chains have unchanged state and are skipped; once we
    // reach one, all further ancestors are also in both chains so we stop.
    auto walk_and_invalidate = [&](GC::Ptr<DOM::Node> start, HashTable<DOM::Element const*> const& other_chain, bool new_value) {
        if (!start)
            return;
        // This walk visits exactly the elements whose state changed, which is exactly the set
        // StyleEngine has to hear a state fact for.
        auto visit = [&](DOM::Element& element) {
            // `:focus-visible` is not focus. It is focus the user agent has decided to indicate,
            // which the element answers for itself, so a focus move publishes what the element says
            // rather than the move. Publishing the move lights up every element script focuses.
            auto value = new_value;
            if (pseudo_class == CSS::PseudoClass::FocusVisible)
                value = value && element.should_indicate_focus();
            record_element_state_changed(element, pseudo_class, value);
        };
        if (propagates) {
            for_each_inclusive_ancestor_element(*start, traversal, [&](DOM::Element& element) {
                if (other_chain.contains(&element))
                    return TraversalDecision::Break;
                visit(element);
                return element.rendered_in_top_layer() ? TraversalDecision::Break : TraversalDecision::Continue;
            });
        } else if (auto* element = as_if<DOM::Element>(*start)) {
            if (!other_chain.contains(element))
                visit(*element);
        }
    };

    walk_and_invalidate(old_state, new_chain, false);
    walk_and_invalidate(new_state, old_chain, true);
}

struct PropagatingState {
    CSS::PseudoClass pseudo_class;
    GC::Ptr<DOM::Node> source;
};

// The style engine moves `:hover` with the elements that hold it itself (see `record_subtree_disconnecting()`).
static Array<PropagatingState, 1> propagating_states(DOM::Document& document)
{
    return { {
        { CSS::PseudoClass::FocusWithin, document.focused_area() },
    } };
}

static bool subtree_holds_propagating_state_source(DOM::Node const& subtree, CSS::PseudoClass pseudo_class, DOM::Node const& source)
{
    if (ancestor_traversal_for_pseudo_class(pseudo_class) == AncestorTraversal::FlatTree) {
        for (auto const* node = &source; node; node = node->flat_tree_parent()) {
            if (node == &subtree)
                return true;
            if (is<DOM::ShadowRoot>(subtree) && node->parent() == &subtree)
                return true;
            if (auto const* element = as_if<DOM::Element>(*node); element && element->rendered_in_top_layer())
                break;
        }
        return false;
    }
    return subtree.is_shadow_including_inclusive_ancestor_of(source);
}

bool descendants_hold_a_propagating_state_source(DOM::Node& node)
{
    for (auto const& [pseudo_class, source] : propagating_states(node.document())) {
        if (source && source.ptr() != &node && subtree_holds_propagating_state_source(node, pseudo_class, *source))
            return true;
    }
    return false;
}

bool holds_a_propagating_state_source(DOM::Node& node)
{
    for (auto const& [pseudo_class, source] : propagating_states(node.document())) {
        if (source && subtree_holds_propagating_state_source(node, pseudo_class, *source))
            return true;
    }
    return false;
}

static void republish_propagating_state(CSS::PseudoClass pseudo_class, GC::Ptr<DOM::Node> from)
{
    if (!from)
        return;
    for_each_inclusive_ancestor_element(*from, ancestor_traversal_for_pseudo_class(pseudo_class), [&](DOM::Element& element) {
        record_element_state_changed(element, pseudo_class, element.matches_focus_within_pseudo_class());
        return element.rendered_in_top_layer() ? TraversalDecision::Break : TraversalDecision::Continue;
    });
}

// A state that propagates to ancestors is a statement about the subtree below them, so moving a
// subtree that holds one moves the state: the chain above where it was stops holding it and the
// chain above where it landed starts, and no feature of any element in either chain moved to say
// so. The source has not moved relative to itself, so each element is asked its own answer rather
// than being told a transition.
void invalidate_style_after_subtree_place_changed(DOM::Node& subtree, GC::Ptr<DOM::Node> old_parent)
{
    for (auto const& [pseudo_class, source] : propagating_states(subtree.document())) {
        if (!source || !subtree_holds_propagating_state_source(subtree, pseudo_class, *source))
            continue;
        republish_propagating_state(pseudo_class, source);
        republish_propagating_state(pseudo_class, old_parent);
    }
}

// The same for a subtree that has just joined a connected parent from a tree of its own, before any of its nodes is
// connected.
void invalidate_style_after_subtree_connecting(DOM::Node& subtree)
{
    for (auto const& [pseudo_class, source] : propagating_states(subtree.document())) {
        if (!source)
            continue;
        // OPTIMIZATION: A connected source is none of the subtree's nodes, which are not connected yet. Nor can a slot
        //               of the subtree take it, unless the subtree is in a shadow tree whose host is outside of it, as
        //               a slot only takes children of its shadow root's host. So no chain of the source passes through
        //               the subtree, which spares the walk up from the source for each subtree.
        if (source->is_connected() && !subtree.is_connected() && !subtree.root().is_shadow_root())
            continue;
        if (!subtree_holds_propagating_state_source(subtree, pseudo_class, *source))
            continue;
        republish_propagating_state(pseudo_class, source);
    }
}

// A slot's assigned nodes and its fallback content stand in the flat tree below it by turns, so what it is assigned moves
// the chain of a source among either of them.
void invalidate_style_after_slot_assignment_changed(DOM::Element& slot)
{
    for (auto const& [pseudo_class, source] : propagating_states(slot.document())) {
        if (!source)
            continue;
        republish_propagating_state(pseudo_class, source);
        republish_propagating_state(pseudo_class, &slot);
    }
}

// Whether the focused element takes keyboard input decides whether it indicates focus, which then moves without focus
// moving, so the element is asked its own answer.
void invalidate_style_after_focused_element_keyboard_input_change(DOM::Document& document)
{
    if (auto* element = as_if<DOM::Element>(document.focused_area().ptr()))
        record_element_state_changed(*element, CSS::PseudoClass::FocusVisible, element->should_indicate_focus());
}

// A slot leaving takes the flat tree chain of the elements assigned to it along, though they stay where they are, so
// that the source stands in no chain through the subtree by the time the subtree has left.
void invalidate_style_after_subtree_holding_a_state_source_left(DOM::Node& subtree, GC::Ptr<DOM::Node> old_parent)
{
    for (auto const& [pseudo_class, source] : propagating_states(subtree.document())) {
        if (!source)
            continue;
        republish_propagating_state(pseudo_class, source);
        republish_propagating_state(pseudo_class, &subtree);
        republish_propagating_state(pseudo_class, old_parent);
    }
}

}
