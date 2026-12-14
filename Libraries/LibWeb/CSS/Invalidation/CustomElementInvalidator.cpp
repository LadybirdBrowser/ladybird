/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/Invalidation/CustomElementInvalidator.h>
#include <LibWeb/CSS/Invalidation/FormControlInvalidator.h>
#include <LibWeb/CSS/Selector.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/DOM/Element.h>

namespace Web::CSS::Invalidation {

void invalidate_style_after_custom_element_state_change(DOM::Element& element)
{
    if (element.style_node_id() == 0)
        return;

    record_element_state_changed(element, PseudoClass::Defined, element.is_defined());
    record_element_state_changed(element, PseudoClass::Enabled, StyleEngineFFI::style_engine_element_matches_state(&element, StyleEngineFFI::FfiStateFact::Enabled));
    record_element_state_changed(element, PseudoClass::Disabled, StyleEngineFFI::style_engine_element_matches_state(&element, StyleEngineFFI::FfiStateFact::Disabled));
    invalidate_style_after_validity_change(element);
}

}
