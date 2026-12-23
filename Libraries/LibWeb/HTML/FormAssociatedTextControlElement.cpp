/*
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024-2026, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2024, Tim Ledbetter <tim.ledbetter@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/Invalidation/FormControlInvalidator.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/Position.h>
#include <LibWeb/DOM/SelectionchangeEventDispatching.h>
#include <LibWeb/DOM/StaticRange.h>
#include <LibWeb/Editing/EditingHistory.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/FormAssociatedTextControlElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Page/EventHandler.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWebCommon/Bindings/CSS.h>

namespace Web::HTML {

FormAssociatedTextControlElement::FormAssociatedTextControlElement(DOM::RustMadePrefix prefix)
    : HTMLElement(prefix)
{
}

FormAssociatedTextControlElement::FormAssociatedTextControlElement(DOM::VtableProbe probe)
    : HTMLElement(probe)
{
}

FormAssociatedTextControlElement::~FormAssociatedTextControlElement() = default;

// NB: libweb_rust keeps the selection and runs the APIs of the selection, see Rust/src/html/text_control.rs.
static_assert(to_underlying(SelectionDirection::Forward) == DOM::RustFFI::SELECTION_DIRECTION_FORWARD);
static_assert(to_underlying(SelectionDirection::Backward) == DOM::RustFFI::SELECTION_DIRECTION_BACKWARD);
static_assert(to_underlying(SelectionDirection::None) == DOM::RustFFI::SELECTION_DIRECTION_NONE);
static_assert(to_underlying(TextAffinity::Downstream) == DOM::RustFFI::TEXT_AFFINITY_DOWNSTREAM);
static_assert(to_underlying(SelectionSource::UI) == to_underlying(DOM::RustFFI::SelectionSource::Ui));
static_assert(to_underlying(SelectionSource::DOM) == to_underlying(DOM::RustFFI::SelectionSource::Dom));
static_assert(to_underlying(SelectionSource::ValueChange) == to_underlying(DOM::RustFFI::SelectionSource::ValueChange));

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-textarea/input-relevant-value
Utf16String FormAssociatedTextControlElement::relevant_value() const
{
    return Utf16String::adopt_raw(DOM::RustFFI::rust_html_text_control_relevant_value(this));
}

DOM::RustFFI::TextControlCore& FormAssociatedTextControlElement::text_control_core()
{
    return *DOM::RustFFI::rust_html_text_control_core(this);
}

GC::Ptr<DOM::Text> FormAssociatedTextControlElement::form_associated_element_to_text_node()
{
    return static_cast<DOM::Text*>(text_control_core().text_node.ptr());
}

bool FormAssociatedTextControlElement::selection_applies() const
{
    auto const* input_element = as_if<HTMLInputElement>(*this);
    return !input_element || input_has_type_fact(*input_element, DOM::RustFFI::INPUT_FACT_SELECTION_APPLIES);
}

bool FormAssociatedTextControlElement::supports_accessible_text_ranges() const
{
    auto const* input = as_if<HTMLInputElement>(*this);
    if (!input || input_type_state(*input) == InputTypeState::Email)
        return true;
    return input_has_type_fact(*input, DOM::RustFFI::INPUT_FACT_SELECTION_APPLIES) && input_type_state(*input) != InputTypeState::Password;
}

bool FormAssociatedTextControlElement::can_select_accessible_text(Page const& page) const
{
    return &document().page() == &page && document().is_fully_active() && is_connected()
        && supports_accessible_text_ranges() && !is_actually_disabled()
        && get_attribute("aria-disabled"_utf16_fly_string).value_or({}) != "true"sv;
}

bool FormAssociatedTextControlElement::can_edit_accessible_text(Page const& page) const
{
    return can_select_accessible_text(page) && is_mutable()
        && get_attribute("aria-readonly"_utf16_fly_string).value_or({}) != "true"sv;
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-setselectionrange
WebIDL::ExceptionOr<void> FormAssociatedTextControlElement::set_selection_range(Optional<WebIDL::UnsignedLong> start, Optional<WebIDL::UnsignedLong> end, Optional<Utf16String> const& direction)
{
    // 1. If this element is an input element, and setSelectionRange() does not apply to this
    //    element, throw an "InvalidStateError" DOMException.
    if (!selection_applies())
        return WebIDL::InvalidStateError::create("setSelectionRange does not apply to this input type"_utf16);

    // 2. Set the selection range with start, end, and direction.
    auto selection_direction = SelectionDirection::None;
    if (direction.has_value() && *direction == u"forward"sv)
        selection_direction = SelectionDirection::Forward;
    else if (direction.has_value() && *direction == u"backward"sv)
        selection_direction = SelectionDirection::Backward;
    set_the_selection_range(start, end, selection_direction);
    return {};
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#set-the-selection-range
void FormAssociatedTextControlElement::set_the_selection_range(Optional<WebIDL::UnsignedLong> start, Optional<WebIDL::UnsignedLong> end, SelectionDirection direction, SelectionSource source)
{
    DOM::RustFFI::rust_html_text_control_set_the_selection_range(this, start.has_value(), start.value_or(0), end.has_value(), end.value_or(0), to_underlying(direction), static_cast<DOM::RustFFI::SelectionSource>(source));
}

void FormAssociatedTextControlElement::run_text_control_step(DOM::RustFFI::TextControlStep step, bool flag, SelectionSource source)
{
    switch (step) {
    case DOM::RustFFI::TextControlStep::ScrollCursorIntoView:
        // NB: This flushes the cursor reveal an earlier edit left pending, so it brings the cursor into view around the
        //     text control too.
        reveal_cursor_if_pending();
        return;
    case DOM::RustFFI::TextControlStep::RevealCursorAfterEdit:
        reveal_cursor_after_edit();
        return;
    case DOM::RustFFI::TextControlStep::RevealCursorInControlIfPending:
        reveal_cursor_in_control_if_pending();
        return;
    case DOM::RustFFI::TextControlStep::SelectionWasChanged:
        if (flag) {
            queue_an_element_task(Task::Source::UserInteraction, GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
                auto select_event = DOM::Event::create(
                    EventNames::select,
                    { .bubbles = true },
                    HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(self)));
                self.dispatch_event(select_event);
            }));
        }

        // NB: A selection change ends typing coalescence in the editing history, unless it was
        //     made by the recorded edit itself or by history application.
        if (document().has_editing_history())
            DOM::RustFFI::rust_editing_history_selection_changed(&document());

        selection_was_changed(source);
        return;
    case DOM::RustFFI::TextControlStep::DidFocusWebAuthenticationField:
        document().page().client().page_did_focus_web_authentication_field(document().id());
        return;
    case DOM::RustFFI::TextControlStep::SelectionWasChangedBySource:
        selection_was_changed(source);
        return;
    }
    VERIFY_NOT_REACHED();
}

// NB: libweb_rust calls these around the input event of a user edit of the element, see
//     Rust/src/html/text_control_editing.rs.
void FormAssociatedTextControlElement::will_fire_user_edit_input_event(DOM::Node* node, bool data_changed)
{
    auto& html_element = as<HTMLElement>(*node);
    if (data_changed)
        html_element.document().did_make_user_edit();

    // AD-HOC: Editing the value may change which validity pseudo-classes match.
    CSS::Invalidation::invalidate_style_after_validity_change(html_element);
}

void FormAssociatedTextControlElement::did_fire_user_edit_input_event(DOM::Node* node)
{
    auto& html_element = as<HTMLElement>(*node);
    Editing::did_user_edit_text_control(html_element);
    as<FormAssociatedTextControlElement>(html_element).reveal_cursor_after_edit();
    if (auto* input = as_if<HTMLInputElement>(html_element))
        DOM::RustFFI::rust_html_input_show_data_list_suggestions(input);
}

// INTEROP: Other engines also bring the cursor into view in the scrolling boxes around the text control when the user
//          edits it, as near as it takes and respecting their scroll padding.
static void reveal_cursor_in_scrolling_boxes(HTMLElement& element, DOM::Text* text_node, WebIDL::UnsignedLong selection_end)
{
    // NB: A control that lost focus during the edit leaves the scrolling boxes to the control that took it.
    if (!element.is_focused())
        return;
    if (!text_node || !text_node->is_connected())
        return;
    auto offset = min<WebIDL::UnsignedLong>(selection_end, text_node->length());
    // OPTIMIZATION: A live range would stay registered with the document until it is garbage collected, and every change
    //               to the DOM would have to adjust it until then.
    auto cursor = DOM::StaticRange::create(*text_node, offset, *text_node, offset);
    // NB: A cursor on an empty line has no client rect to bring into view, and the text control already shows it.
    bool cursor_has_rect = false;
    DOM::RustFFI::rust_dom_range_client_rects(cursor.ptr(), &cursor_has_rect, [](void* has_rect, DOM::RustFFI::ClientRect) {
        *static_cast<bool*>(has_rect) = true;
    });
    if (!cursor_has_rect)
        return;
    DOM::web_dom_scroll_into_view(nullptr, cursor.ptr(), Bindings::ScrollBehavior::Instant, Bindings::ScrollLogicalPosition::Nearest, Bindings::ScrollLogicalPosition::Nearest);
}

void FormAssociatedTextControlElement::reveal_cursor_after_edit()
{
    // NB: Only the focused text control reveals its cursor in the rendering update, so a control that lost focus during
    //     the edit reveals it right away.
    if (has_text_control_flag(DOM::RustFFI::TEXT_CONTROL_CURSOR_REVEAL_IN_NEXT_RENDERING_UPDATE) && is_focused()) {
        set_text_control_flag(DOM::RustFFI::TEXT_CONTROL_HAS_PENDING_CURSOR_REVEAL, true);
        return;
    }
    scroll_cursor_into_view();
    reveal_cursor_in_scrolling_boxes(*this, form_associated_element_to_text_node().ptr(), text_control_core().selection_end);
}

void FormAssociatedTextControlElement::reveal_cursor_if_pending()
{
    // NB: Only an edit leaves a cursor reveal pending.
    if (!has_text_control_flag(DOM::RustFFI::TEXT_CONTROL_HAS_PENDING_CURSOR_REVEAL))
        return;
    scroll_cursor_into_view();
    reveal_cursor_in_scrolling_boxes(*this, form_associated_element_to_text_node().ptr(), text_control_core().selection_end);
}

void FormAssociatedTextControlElement::reveal_cursor_in_control_if_pending()
{
    // NB: A control losing focus is still the focused area while it does, so it reveals its cursor in itself only and
    //     leaves the scrolling boxes around it to the control taking focus.
    if (has_text_control_flag(DOM::RustFFI::TEXT_CONTROL_HAS_PENDING_CURSOR_REVEAL))
        scroll_cursor_into_view();
}

void FormAssociatedTextControlElement::scroll_cursor_into_view()
{
    set_text_control_flag(DOM::RustFFI::TEXT_CONTROL_HAS_PENDING_CURSOR_REVEAL, false);

    Layout::ForcedReadScope read { document() };
    document().update_layout(DOM::UpdateLayoutReason::ScrollCursorIntoView);

    auto text_node = form_associated_element_to_text_node();
    if (!text_node)
        return;

    // https://drafts.csswg.org/css-ui-4/#input-rules
    // * The content is clipped in the block direction to the padding edge
    auto scroll_block_direction = is_html_input_element()
        ? Painting::ScrollBlockDirection::No
        : Painting::ScrollBlockDirection::Yes;
    Painting::scroll_text_offset_into_view(read, *text_node, text_control_core().selection_end, selection_end_affinity(), scroll_block_direction);
}

void FormAssociatedTextControlElement::selection_was_changed(SelectionSource source)
{
    schedule_a_selectionchange_event(*this, document());
    if (auto* input_element = as_if<HTMLInputElement>(*this)) {
        auto accepts_multiple_email_addresses = input_type_state(*input_element) == InputTypeState::Email && has_attribute(AttributeNames::multiple);
        if (source == SelectionSource::UI && has_text_control_flag(DOM::RustFFI::INPUT_PICKER_IS_OPEN) && accepts_multiple_email_addresses)
            DOM::RustFFI::rust_html_input_show_data_list_suggestions(input_element);
    }

    if (document().page().accessibility_interested())
        document().page().client().page_did_change_accessibility_tree();

    if (document().editing_follows_caret())
        Editing::queue_editing_tasks(document(), DOM::RustFFI::rust_editing_did_change_selection(&document()));

    // NB: Called during selection change handling, layout may be stale. The render state finds the text's box as it
    //     applies the repaint, so the change reads nothing of it.
    auto text_node = form_associated_element_to_text_node();
    if (!text_node || !text_node->has_layout_box())
        return;

    if (text_control_core().selection_start == text_control_core().selection_end)
        text_node->document().reset_cursor_blink_cycle();
    text_node->set_needs_repaint(InvalidateDisplayList::PaintCommands);

    // AD-HOC: Only scroll the cursor into view for UI-driven selection changes (like keyboard input). Programmatic
    //         changes (input.value, setSelectionRange) do not cause the cursor to scroll into view. This matches the
    //         behavior of other browsers.
    if (source == SelectionSource::UI) {
        auto navigable = this->navigable();
        if (navigable && !navigable->event_handler().is_handling_mouse_selection())
            scroll_cursor_into_view();
    }
}

GC::Ptr<DOM::Position> FormAssociatedTextControlElement::cursor_position() const
{
    auto node = form_associated_element_to_text_node();
    if (!node)
        return nullptr;
    if (text_control_core().selection_start != text_control_core().selection_end)
        return nullptr;
    return DOM::Position::create(const_cast<DOM::Text&>(*node), text_control_core().selection_start, selection_end_affinity());
}

}
