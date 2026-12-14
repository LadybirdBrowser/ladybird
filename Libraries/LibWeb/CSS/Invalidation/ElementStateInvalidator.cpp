/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/Invalidation/ElementStateInvalidator.h>
#include <LibWeb/CSS/PseudoClass.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/HTMLMediaElement.h>

namespace Web::CSS::Invalidation {

void invalidate_style_after_active_state_change(DOM::Element& element, bool is_active)
{
    StyleEngineFFI::style_engine_record_element_state_changed(&element, StyleEngineFFI::FfiStateFact::Active, is_active);
    // The body's alink colour is a hint on an active link.
    if ((element.matches_link_pseudo_class() || element.matches_visited_pseudo_class()) && element.document().active_link_color().has_value())
        republish_presentational_hints(element);
}

void invalidate_style_after_input_open_state_change(DOM::Element& element, bool is_open)
{
    StyleEngineFFI::style_engine_record_element_state_changed(&element, StyleEngineFFI::FfiStateFact::Open, is_open);
}

void invalidate_style_after_media_muted_state_change(HTML::HTMLMediaElement& element, bool is_muted)
{
    StyleEngineFFI::style_engine_record_element_state_changed(&element, StyleEngineFFI::FfiStateFact::Muted, is_muted);
}

void invalidate_style_after_media_paused_state_change(HTML::HTMLMediaElement& element, bool is_paused)
{
    StyleEngineFFI::style_engine_record_element_state_changed(&element, StyleEngineFFI::FfiStateFact::Paused, is_paused);
    StyleEngineFFI::style_engine_record_element_state_changed(&element, StyleEngineFFI::FfiStateFact::Playing, !is_paused);
}

void invalidate_style_after_media_seeking_state_change(HTML::HTMLMediaElement& element, bool is_seeking)
{
    StyleEngineFFI::style_engine_record_element_state_changed(&element, StyleEngineFFI::FfiStateFact::Seeking, is_seeking);
}

void invalidate_style_after_media_ready_state_change(HTML::HTMLMediaElement& element, bool was_buffering)
{
    auto is_buffering = element.blocked();
    if (was_buffering != is_buffering)
        StyleEngineFFI::style_engine_record_element_state_changed(&element, StyleEngineFFI::FfiStateFact::Buffering, is_buffering);
}

}
