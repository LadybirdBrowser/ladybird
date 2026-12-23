/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2023, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2024, Bastiaan van der Plaat <bastiaan.v.d.plaat@gmail.com>
 * Copyright (c) 2024-2026, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/Invalidation/FormControlInvalidator.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLTextAreaElement.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/UIEvents/InputEvent.h>

namespace Web::DOM {

void RustFFI::web_html_text_area_step(Node* text_area, TextAreaStep step)
{
    auto& element = as<HTML::HTMLTextAreaElement>(*text_area);
    switch (step) {
    case TextAreaStep::InvalidateStyleAfterPlaceholderShownChange:
        CSS::Invalidation::invalidate_style_after_placeholder_shown_change(element);
        return;
    case TextAreaStep::FireClearInputEvent: {
        UIEvents::InputEventOptions input_event_init;
        auto input_event = UIEvents::create_input_event_from_platform_event(HTML::EventNames::input, input_event_init, {}, HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(element)));
        element.dispatch_event(input_event);
        return;
    }
    case TextAreaStep::UpdateLayoutForHardWrap:
        element.document().update_layout_if_needed_for_node(*element.form_associated_element_to_text_node(), UpdateLayoutReason::HTMLTextAreaElementHardWrap);
        return;
    }
    VERIFY_NOT_REACHED();
}

}
