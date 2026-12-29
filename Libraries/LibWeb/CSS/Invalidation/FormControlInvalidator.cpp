/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/Invalidation/FormControlInvalidator.h>
#include <LibWeb/CSS/Selector.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>

namespace Web::CSS::Invalidation {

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

    StyleEngineFFI::style_engine_record_validity_state_facts(&element);
}

}

namespace Web::CSS {

void StyleEngineFFI::web_css_record_validity_states(DOM::Node const* element)
{
    Invalidation::record_validity_states(const_cast<DOM::Element&>(as<DOM::Element>(*element)));
}

void StyleEngineFFI::web_css_defer_validity_states(DOM::Node const* element)
{
    defer_validity_states(const_cast<DOM::Element&>(as<DOM::Element>(*element)));
}

}
