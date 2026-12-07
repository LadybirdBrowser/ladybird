/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/Invalidation/FormControlInvalidator.h>
#include <LibWeb/CSS/Selector.h>
#include <LibWeb/CSS/SelectorMatching.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/SubtreeInsertionScope.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/HTML/HTMLFieldSetElement.h>
#include <LibWeb/HTML/HTMLFormElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>

namespace Web::CSS::Invalidation {

void invalidate_style_after_checked_state_change(DOM::Element& element)
{
    record_element_state_changed(element, PseudoClass::Checked, element.matches_checked_pseudo_class());
    record_element_state_changed(element, PseudoClass::Unchecked, element.matches_unchecked_pseudo_class());
}

// A control's value decides whether its placeholder shows, and a value can move without an
// attribute moving with it: a textarea with no dirty value flag takes its value from its children,
// and script and the user both edit values in place. Only the attribute path published this state,
// so `:placeholder-shown` was left to whatever the structural invalidation happened to reach.
void invalidate_style_after_placeholder_shown_change(DOM::Element& element)
{
    if (!can_record_element_state_change(element))
        return;
    record_element_state_changed(element, PseudoClass::PlaceholderShown, element.matches_placeholder_shown_pseudo_class());
}

// A control's validity is also its form's and its ancestor fieldsets': `:invalid` on a form is a
// statement about the controls under it. Each element whose truth can have moved hears the state it
// now has, which is what lets a change that moved nothing publish nothing.
void record_validity_states(DOM::Element& element)
{
    // An element whose initial features are pending will publish its current state when those
    // features are recorded. Computing that state here would be discarded by the style engine.
    if (!can_record_element_state_change(element))
        return;
    // OPTIMIZATION: Checking a control's constraints is the cost of this, which a value set by script pays each time.
    if (element_validity_is_withheld(element))
        return;

    auto validity = SelectorMatching::element_validity_state(element);
    record_element_state_changed(element, PseudoClass::Valid, validity == SelectorMatching::ValidityState::Valid);
    record_element_state_changed(element, PseudoClass::Invalid, validity == SelectorMatching::ValidityState::Invalid);

    auto user_validity = SelectorMatching::element_user_validity_state(element);
    record_element_state_changed(element, PseudoClass::UserValid, user_validity == SelectorMatching::ValidityState::Valid);
    record_element_state_changed(element, PseudoClass::UserInvalid, user_validity == SelectorMatching::ValidityState::Invalid);

    if (is<HTML::HTMLInputElement>(element)) {
        auto range = SelectorMatching::element_range_state(element);
        record_element_state_changed(element, PseudoClass::InRange, range == SelectorMatching::RangeState::InRange);
        record_element_state_changed(element, PseudoClass::OutOfRange, range == SelectorMatching::RangeState::OutOfRange);
    }
}

void invalidate_style_after_form_control_left(DOM::Node& old_ancestor)
{
    for (GC::Ptr<DOM::Element> ancestor = as_if<DOM::Element>(old_ancestor); ancestor; ancestor = ancestor->parent_element()) {
        if (is<HTML::HTMLFormElement>(*ancestor) || is<HTML::HTMLFieldSetElement>(*ancestor))
            record_validity_states(*ancestor);
    }
}

void invalidate_style_after_validity_change(DOM::Element& element)
{
    auto visit = [&](DOM::Element& element_to_invalidate) {
        record_validity_states(element_to_invalidate);
    };

    visit(element);

    if (auto* html_element = as_if<HTML::HTMLElement>(element)) {
        if (auto form = html_element->form())
            visit(*form);
    }

    // OPTIMIZATION: The ancestors of an element that is not connected are not connected either, and so none of them
    //               can record a state.
    if (!element.is_connected())
        return;

    // OPTIMIZATION: A connected fieldset element tells its node document that it has one as it connects, which it does
    //               before the insertion steps reach its descendants, so the ancestors of an element in a document
    //               without one hold no fieldset element.
    if (!element.document().has_form_or_fieldset_element())
        return;

    auto* subtree_insertion_scope = element.document().subtree_insertion_scope();
    for (auto ancestor = element.parent_element(); ancestor; ancestor = ancestor->parent_element()) {
        if (subtree_insertion_scope && ancestor.ptr() == &subtree_insertion_scope->parent()) {
            for (auto const& fieldset : subtree_insertion_scope->inclusive_fieldset_ancestors_of_parent())
                visit(fieldset);
            return;
        }
        if (is<HTML::HTMLFieldSetElement>(*ancestor))
            visit(*ancestor);
    }
}

}
