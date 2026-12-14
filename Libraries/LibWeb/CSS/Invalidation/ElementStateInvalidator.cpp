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
    record_element_state_changed(element, PseudoClass::Active, is_active);
    // The body's alink colour is a hint on an active link.
    if ((element.matches_link_pseudo_class() || element.matches_visited_pseudo_class()) && element.document().active_link_color().has_value())
        republish_presentational_hints(element);
}

void invalidate_style_after_input_open_state_change(DOM::Element& element, bool is_open)
{
    record_element_state_changed(element, PseudoClass::Open, is_open);
}

void invalidate_style_after_indeterminate_state_change(DOM::Element& element, bool)
{
    record_element_state_changed(element, PseudoClass::Indeterminate, StyleEngineFFI::style_engine_element_matches_state(&element, StyleEngineFFI::FfiStateFact::Indeterminate));
}

void invalidate_style_after_default_state_change(DOM::Element& element, bool was_default)
{
    auto is_default = StyleEngineFFI::style_engine_element_matches_state(&element, StyleEngineFFI::FfiStateFact::Default);
    if (was_default == is_default)
        return;
    record_element_state_changed(element, PseudoClass::Default, is_default);
}

void invalidate_style_after_read_write_state_change(DOM::Element& element, bool was_read_write)
{
    auto is_read_write = StyleEngineFFI::style_engine_element_matches_state(&element, StyleEngineFFI::FfiStateFact::ReadWrite);
    if (was_read_write == is_read_write)
        return;
    record_element_state_changed(element, PseudoClass::ReadOnly, !is_read_write);
    record_element_state_changed(element, PseudoClass::ReadWrite, is_read_write);
}

void invalidate_style_after_media_muted_state_change(HTML::HTMLMediaElement& element, bool is_muted)
{
    record_element_state_changed(element, PseudoClass::Muted, is_muted);
}

void invalidate_style_after_media_paused_state_change(HTML::HTMLMediaElement& element, bool is_paused)
{
    record_element_state_changed(element, PseudoClass::Paused, is_paused);
    record_element_state_changed(element, PseudoClass::Playing, !is_paused);
}

void invalidate_style_after_media_seeking_state_change(HTML::HTMLMediaElement& element, bool is_seeking)
{
    record_element_state_changed(element, PseudoClass::Seeking, is_seeking);
}

void invalidate_style_after_media_ready_state_change(HTML::HTMLMediaElement& element, bool was_buffering)
{
    auto is_buffering = element.blocked();
    if (was_buffering != is_buffering)
        record_element_state_changed(element, PseudoClass::Buffering, is_buffering);
}

}
