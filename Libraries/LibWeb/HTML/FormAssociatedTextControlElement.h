/*
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024-2026, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16String.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/TextAffinity.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#selection-direction
enum class SelectionDirection : u8 {
    Forward,
    Backward,
    None,
};

// NB: libweb_rust has these in the same order, see Rust/src/html/text_control.rs.
enum class SelectionSource : u8 {
    UI,
    DOM,
    // The selection moved because the value changed, as when an edit or the value setter moves the cursor.
    ValueChange,
};

// NB: libweb_rust keeps the selection of a text control and runs the APIs of the selection, see
//     Rust/src/html/text_control.rs.
class WEB_API FormAssociatedTextControlElement : public HTMLElement {
    WEB_NON_IDL_WRAPPABLE(FormAssociatedTextControlElement, HTMLElement);
    friend struct DOM::RustElementObjectHooks;

public:
    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-textarea/input-relevant-value
    Utf16String relevant_value() const;

    // NB: Whether the selectionStart and selectionEnd IDL attributes apply to the element.
    bool selection_applies() const;
    bool supports_accessible_text_ranges() const;
    bool can_select_accessible_text(Page const&) const;
    bool can_edit_accessible_text(Page const&) const;

    WebIDL::UnsignedLong selection_start() const { return min(text_control_core().selection_start, text_control_core().selection_end); }
    WebIDL::UnsignedLong selection_end() const { return max(text_control_core().selection_start, text_control_core().selection_end); }
    WebIDL::UnsignedLong selection_focus_offset() const { return text_control_core().selection_end; }
    SelectionDirection selection_direction_state() const { return static_cast<SelectionDirection>(text_control_core().selection_direction); }

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#set-the-selection-range
    void set_the_selection_range(Optional<WebIDL::UnsignedLong> start, Optional<WebIDL::UnsignedLong> end, SelectionDirection direction = SelectionDirection::None, SelectionSource source = SelectionSource::DOM);

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-setselectionrange
    WebIDL::ExceptionOr<void> set_selection_range(Optional<WebIDL::UnsignedLong> start, Optional<WebIDL::UnsignedLong> end, Optional<Utf16String> const& direction);

    // https://w3c.github.io/selection-api/#dfn-has-scheduled-selectionchange-event
    bool has_scheduled_selectionchange_event() const { return has_text_control_flag(DOM::RustFFI::TEXT_CONTROL_HAS_SCHEDULED_SELECTIONCHANGE_EVENT); }
    void set_scheduled_selectionchange_event(bool value) { set_text_control_flag(DOM::RustFFI::TEXT_CONTROL_HAS_SCHEDULED_SELECTIONCHANGE_EVENT, value); }

    // The text node in the shadow tree of the element that shows its value.
    GC::Ptr<DOM::Text> form_associated_element_to_text_node();
    GC::Ptr<DOM::Text const> form_associated_element_to_text_node() const { return const_cast<FormAssociatedTextControlElement&>(*this).form_associated_element_to_text_node(); }

    GC::Ptr<DOM::Position> cursor_position() const;

    // NB: Edits that script makes with execCommand() reveal the cursor in the next rendering update instead of right
    //     away, so that a run of them lays out the text control once instead of after each edit. A pending reveal is
    //     made right away if the control loses focus or script moves its selection before that rendering update.
    void reveal_cursor_if_pending();
    void reveal_cursor_in_control_if_pending();

    // NB: libweb_rust runs these for the element, see Rust/src/dom/hooks.rs.
    void run_text_control_step(DOM::RustFFI::TextControlStep, bool flag, SelectionSource);
    static void will_fire_user_edit_input_event(DOM::Node* control, bool data_changed);
    static void did_fire_user_edit_input_event(DOM::Node* control);

protected:
    explicit FormAssociatedTextControlElement(DOM::RustMadePrefix);
    explicit FormAssociatedTextControlElement(DOM::VtableProbe);
    virtual ~FormAssociatedTextControlElement() override;

    void reveal_cursor_after_edit();

    // NB: libweb_rust keeps the value, the selection and the flags of a text control in its core, see
    //     Rust/src/html/text_control.rs.
    bool has_text_control_flag(u16 flag) const { return text_control_core().flags & flag; }
    void set_text_control_flag(u16 flag, bool value)
    {
        if (value)
            text_control_core().flags |= flag;
        else
            text_control_core().flags &= ~flag;
    }

    DOM::RustFFI::TextControlCore& text_control_core();
    DOM::RustFFI::TextControlCore const& text_control_core() const { return const_cast<FormAssociatedTextControlElement&>(*this).text_control_core(); }

private:
    TextAffinity selection_end_affinity() const { return static_cast<TextAffinity>(text_control_core().selection_end_affinity); }
    void scroll_cursor_into_view();
    void selection_was_changed(SelectionSource);
};

}
