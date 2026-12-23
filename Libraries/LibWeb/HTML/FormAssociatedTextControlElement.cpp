/*
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024-2026, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2024, Tim Ledbetter <tim.ledbetter@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Position.h>
#include <LibWeb/DOM/StaticRange.h>
#include <LibWeb/HTML/FormAssociatedTextControlElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Page/EventHandler.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/Scrolling.h>
#include <LibWeb/TextAffinity.h>
#include <LibWebCommon/Bindings/CSS.h>

namespace Web::HTML {

static_assert(to_underlying(TextAffinity::Downstream) == DOM::RustFFI::TEXT_AFFINITY_DOWNSTREAM);

DOM::RustFFI::TextControlCore& text_control_core(FormAssociatedTextControlElement const& text_control)
{
    return *DOM::RustFFI::rust_html_text_control_core(&text_control);
}

Utf16String text_control_relevant_value(FormAssociatedTextControlElement const& text_control)
{
    return Utf16String::adopt_raw(DOM::RustFFI::rust_html_text_control_relevant_value(&text_control));
}

GC::Ptr<DOM::Text> text_control_text_node(FormAssociatedTextControlElement const& text_control)
{
    return static_cast<DOM::Text*>(text_control_core(text_control).text_node.ptr());
}

TextControlSelection text_control_selection(FormAssociatedTextControlElement const& text_control)
{
    auto const& core = text_control_core(text_control);
    return {
        .start = min(core.selection_start, core.selection_end),
        .end = max(core.selection_start, core.selection_end),
        .direction = static_cast<SelectionDirection>(core.selection_direction),
    };
}

bool text_control_selection_applies(FormAssociatedTextControlElement const& text_control)
{
    auto const* input = as_if<HTMLInputElement>(text_control);
    return !input || input_has_type_fact(*input, DOM::RustFFI::INPUT_FACT_SELECTION_APPLIES);
}

void text_control_set_the_selection_range(FormAssociatedTextControlElement& text_control, Optional<WebIDL::UnsignedLong> start, Optional<WebIDL::UnsignedLong> end, SelectionDirection direction, DOM::RustFFI::SelectionSource source)
{
    DOM::RustFFI::rust_html_text_control_set_the_selection_range(&text_control, start.has_value(), start.value_or(0), end.has_value(), end.value_or(0), to_underlying(direction), source);
}

GC::Ptr<DOM::Position> text_control_cursor_position(FormAssociatedTextControlElement const& text_control)
{
    auto text_node = text_control_text_node(text_control);
    if (!text_node)
        return nullptr;
    auto const& core = text_control_core(text_control);
    if (core.selection_start != core.selection_end)
        return nullptr;
    return DOM::Position::create(*text_node, core.selection_start, static_cast<TextAffinity>(core.selection_end_affinity));
}

static bool supports_accessible_text_ranges(FormAssociatedTextControlElement const& text_control)
{
    auto const* input = as_if<HTMLInputElement>(text_control);
    if (!input || input_type_state(*input) == InputTypeState::Email)
        return true;
    return text_control_selection_applies(text_control) && input_type_state(*input) != InputTypeState::Password;
}

bool can_select_accessible_text(FormAssociatedTextControlElement const& text_control, Page const& page)
{
    auto const& document = text_control.document();
    return &document.page() == &page && document.is_fully_active() && text_control.is_connected()
        && supports_accessible_text_ranges(text_control) && !text_control.is_actually_disabled()
        && text_control.get_attribute("aria-disabled"_utf16_fly_string).value_or({}) != "true"sv;
}

bool can_edit_accessible_text(FormAssociatedTextControlElement const& text_control, Page const& page)
{
    return can_select_accessible_text(text_control, page) && text_control.is_mutable()
        && text_control.get_attribute("aria-readonly"_utf16_fly_string).value_or({}) != "true"sv;
}

static void scroll_cursor_into_view(FormAssociatedTextControlElement& text_control)
{
    Layout::ForcedReadScope read { text_control.document() };
    text_control.document().update_layout(DOM::UpdateLayoutReason::ScrollCursorIntoView);

    auto text_node = text_control_text_node(text_control);
    if (!text_node)
        return;

    // https://drafts.csswg.org/css-ui-4/#input-rules
    // * The content is clipped in the block direction to the padding edge
    auto scroll_block_direction = text_control.is_html_input_element()
        ? Painting::ScrollBlockDirection::No
        : Painting::ScrollBlockDirection::Yes;
    auto const& core = text_control_core(text_control);
    Painting::scroll_text_offset_into_view(read, *text_node, core.selection_end, static_cast<TextAffinity>(core.selection_end_affinity), scroll_block_direction);
}

static void scroll_cursor_into_view_in_scrolling_boxes(DOM::Text& text_node, WebIDL::UnsignedLong selection_end)
{
    auto offset = min<WebIDL::UnsignedLong>(selection_end, text_node.length());
    // OPTIMIZATION: A live range would stay registered with the document until it is garbage collected, and every change
    //               to the DOM would have to adjust it until then.
    auto cursor = DOM::StaticRange::create(text_node, offset, text_node, offset);
    // NB: A cursor on an empty line has no client rect to bring into view, and the text control already shows it.
    bool cursor_has_rect = false;
    DOM::RustFFI::rust_dom_range_client_rects(cursor.ptr(), &cursor_has_rect, [](void* has_rect, DOM::RustFFI::ClientRect) {
        *static_cast<bool*>(has_rect) = true;
    });
    if (!cursor_has_rect)
        return;
    DOM::web_dom_scroll_into_view(nullptr, cursor.ptr(), Bindings::ScrollBehavior::Instant, Bindings::ScrollLogicalPosition::Nearest, Bindings::ScrollLogicalPosition::Nearest);
}

bool run_text_control_step(FormAssociatedTextControlElement& text_control, DOM::RustFFI::TextControlStep step)
{
    auto& document = text_control.document();
    switch (step) {
    case DOM::RustFFI::TextControlStep::ScrollCursorIntoView:
        scroll_cursor_into_view(text_control);
        return false;
    case DOM::RustFFI::TextControlStep::ScrollCursorIntoViewInScrollingBoxes:
        scroll_cursor_into_view_in_scrolling_boxes(*text_control_text_node(text_control), text_control_core(text_control).selection_end);
        return false;
    case DOM::RustFFI::TextControlStep::UserSelectionScrollsCursorIntoView: {
        auto navigable = text_control.navigable();
        return navigable && !navigable->event_handler().is_handling_mouse_selection();
    }
    case DOM::RustFFI::TextControlStep::DidFocusWebAuthenticationField:
        document.page().client().page_did_focus_web_authentication_field(document.id());
        return false;
    }
    VERIFY_NOT_REACHED();
}

}
