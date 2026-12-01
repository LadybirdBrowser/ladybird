/*
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024-2026, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/OwnPtr.h>
#include <AK/Utf16FlyString.h>
#include <AK/Utf16String.h>
#include <AK/Utf16View.h>
#include <LibGC/RootVector.h>
#include <LibGC/Weak.h>
#include <LibWeb/Bindings/ElementInternals.h>
#include <LibWeb/Bindings/HTMLFormElement.h>
#include <LibWeb/DOM/InputEventsTarget.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/XHR/FormDataEntry.h>
#include <LibWebCommon/PixelUnits.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#selection-direction
enum class SelectionDirection : u8 {
    Forward,
    Backward,
    None,
};

using SelectionMode = Bindings::SelectionMode;

class WEB_API FormAssociatedElement {
public:
    // NB: FACE stands for form-associated custom element.
    using FACESubmissionValue = Variant<GC::Ref<FileAPI::File>, Utf16String, GC::RootVector<XHR::FormDataEntry>, Empty>;

    // https://html.spec.whatwg.org/multipage/forms.html#form-associated-element
    bool is_form_associated_element() const;

    HTMLFormElement* form();
    HTMLFormElement const* form() const;

    bool enabled() const;

    static void reposition_associated_elements_after_move(Badge<DOM::Element>, DOM::Node& moved_subtree_root);

    // https://html.spec.whatwg.org/multipage/forms.html#category-listed
    bool is_listed() const;

    // https://html.spec.whatwg.org/multipage/forms.html#category-submit
    bool is_submittable() const;

    // https://html.spec.whatwg.org/multipage/forms.html#category-reset
    bool is_resettable() const;

    // https://html.spec.whatwg.org/multipage/forms.html#category-autocapitalize
    bool is_autocapitalize_and_autocorrect_inheriting() const;

    // https://html.spec.whatwg.org/multipage/forms.html#concept-button
    // NB: libweb_rust works out whether an element is a button, see Rust/src/html/button.rs.
    bool is_button() const;

    // https://html.spec.whatwg.org/multipage/forms.html#concept-submit-button
    // NB: libweb_rust works out whether an element is a submit button, see Rust/src/html/form_controls.rs.
    bool is_submit_button() const;

    // NB: libweb_rust runs the constraint validation of submittable elements, see Rust/src/html/constraint_validation.rs.
    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#check-validity-steps
    bool check_validity_steps();

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#report-validity-steps
    bool report_validity_steps();

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#candidate-for-constraint-validation
    bool is_candidate_for_constraint_validation() const;

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fv-valid
    bool satisfies_its_constraints() const;

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-value
    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-optional-value
    // NB: libweb_rust works out the value of the elements of a class whose C++ class does not override these, see
    //     form_value in Rust/src/dom/element_steps.rs.
    virtual Utf16String form_value() const { return optional_value_from_rust().value_or({}); }
    virtual Optional<Utf16String> optional_value() const { return optional_value_from_rust(); }

    Optional<Utf16String> optional_value_from_rust() const;

    virtual HTMLElement& form_associated_element_to_html_element() = 0;
    HTMLElement const& form_associated_element_to_html_element() const { return const_cast<FormAssociatedElement&>(*this).form_associated_element_to_html_element(); }

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-form-reset-control
    // NB: libweb_rust invokes the reset algorithm of an element, and calls this only for an element whose class
    //     overrides it, see Rust/src/html/form_controls.rs.
    virtual void reset_algorithm() { VERIFY_NOT_REACHED(); }

    virtual void clear_algorithm();

    Utf16String form_action() const;
    void set_form_action(Utf16View);

    bool show_validation_message();

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#mutability
    virtual bool is_mutable() const { return true; }

    Utf16String face_validation_message() const;

    void set_face_validation_anchor(Badge<ElementInternals>, GC::Ptr<HTMLElement> value);

    FACESubmissionValue const& face_submission_value() const;
    void set_face_submission_value(Badge<ElementInternals>, FACESubmissionValue const& value);

    void set_face_state(Badge<ElementInternals>, FACESubmissionValue const& value);

protected:
    FormAssociatedElement() = default;
    virtual ~FormAssociatedElement() = default;

    void submit_button_state_changed();

    struct FACERareData {
        AK_ALLOC_WITH_KMALLOC;

        // NB: libweb_rust keeps the validity flags and the validation message, see
        //     Rust/src/html/constraint_validation.rs.

        // https://html.spec.whatwg.org/multipage/custom-elements.html#face-validation-anchor
        // Each form-associated custom element has a validation anchor element. It is null initially.
        GC::Weak<HTMLElement> validation_anchor;

        // https://html.spec.whatwg.org/multipage/custom-elements.html#face-submission-value
        // Each form-associated custom element has submission value. It is used to provide one or more entries on form
        // submission. The initial value is null, and it can be null, a string, a File, or a list of entries.
        FACESubmissionValue submission_value;

        // https://html.spec.whatwg.org/multipage/custom-elements.html#face-state
        // Each form-associated custom element has state. The initial value is null, and it can be null, a string, a File,
        // or a list of entries.
        FACESubmissionValue state;
    };

    // NB: libweb_rust keeps the form owner, the parser inserted flag and the custom validity error message, see
    //     Rust/src/html/form_owner.rs and Rust/src/html/constraint_validation.rs.
    struct RareData {
        void visit_edges(JS::Cell::Visitor&);

        // State used only by form-associated custom elements.
        OwnPtr<FACERareData> face_rare_data;
    };

    virtual RareData* form_associated_rare_data() = 0;
    virtual RareData const* form_associated_rare_data() const = 0;
    virtual RareData& ensure_form_associated_rare_data() = 0;

private:
    FACERareData const& face_rare_data() const;
    FACERareData& ensure_face_rare_data();
};

// NB: libweb_rust has these in the same order, see Rust/src/html/text_control.rs.
enum class SelectionSource : u8 {
    UI,
    DOM,
    // The selection moved because the value changed, as when an edit or the value setter moves the cursor.
    ValueChange,
};

// NB: libweb_rust keeps the selection of a text control and runs the APIs of the selection, see
//     Rust/src/html/text_control.rs. C++ keeps the user interface of the selection: its cursor movement, its rendering
//     and its events.
class WEB_API FormAssociatedTextControlElement
    : public InputEventsTarget {
public:
    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-textarea/input-relevant-value
    Utf16String relevant_value() const;
    Optional<Utf16String> selected_text_for_stringifier() const;

    // NB: Whether the selectionStart and selectionEnd IDL attributes apply to the element.
    bool selection_applies() const;

    WebIDL::UnsignedLong selection_start() const { return min(m_text_control_core.selection_start, m_text_control_core.selection_end); }
    WebIDL::UnsignedLong selection_end() const { return max(m_text_control_core.selection_start, m_text_control_core.selection_end); }
    SelectionDirection selection_direction_state() const { return static_cast<SelectionDirection>(m_text_control_core.selection_direction); }

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-setrangetext
    // NB: From step 2 on.
    WebIDL::ExceptionOr<void> set_range_text(Utf16View replacement, WebIDL::UnsignedLong start, WebIDL::UnsignedLong end, Bindings::SelectionMode = Bindings::SelectionMode::Preserve, SelectionSource = SelectionSource::DOM);

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#set-the-selection-range
    void set_the_selection_range(Optional<WebIDL::UnsignedLong> start, Optional<WebIDL::UnsignedLong> end, SelectionDirection direction = SelectionDirection::None, SelectionSource source = SelectionSource::DOM);

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-setselectionrange
    WebIDL::ExceptionOr<void> set_selection_range(Optional<WebIDL::UnsignedLong> start, Optional<WebIDL::UnsignedLong> end, Optional<Utf16String> const& direction);

    // https://w3c.github.io/selection-api/#dfn-has-scheduled-selectionchange-event
    bool has_scheduled_selectionchange_event() const { return has_text_control_flag(DOM::RustFFI::TEXT_CONTROL_HAS_SCHEDULED_SELECTIONCHANGE_EVENT); }
    void set_scheduled_selectionchange_event(bool value) { set_text_control_flag(DOM::RustFFI::TEXT_CONTROL_HAS_SCHEDULED_SELECTIONCHANGE_EVENT, value); }

    virtual HTMLElement& text_control_to_html_element() = 0;
    HTMLElement const& text_control_to_html_element() const { return const_cast<FormAssociatedTextControlElement&>(*this).text_control_to_html_element(); }

    virtual void did_edit_text_node(Utf16FlyString const& input_type, Optional<Utf16String> const& data, Utf16View previous_value) = 0;

    GC::Ptr<DOM::Text> form_associated_element_to_text_node() { return m_text_node; }
    GC::Ptr<DOM::Text const> form_associated_element_to_text_node() const { return m_text_node; }

    virtual GC::Ptr<DOM::Element> text_control_scroll_container() = 0;

    virtual void handle_insert(Utf16FlyString const& input_type, Utf16View) override;
    virtual GC::Ptr<DOM::StaticRange> deletion_target_range(Utf16FlyString const& input_type) override;
    virtual void handle_delete(Utf16FlyString const& input_type, DispatchInputEvent = DispatchInputEvent::Yes) override;
    virtual GC::Ptr<DOM::Node> mouse_selection_scope() override;
    virtual void select_all() override;
    virtual void set_selection_anchor(GC::Ref<DOM::Node>, size_t offset, TextAffinity = TextAffinity::Downstream) override;
    virtual void set_selection_focus(GC::Ref<DOM::Node>, size_t offset, TextAffinity = TextAffinity::Downstream) override;
    virtual void move_cursor_to_start(CollapseSelection) override;
    virtual void move_cursor_to_end(CollapseSelection) override;
    virtual void move_cursor_to_start_of_current_line(CollapseSelection) override;
    virtual void move_cursor_to_end_of_current_line(CollapseSelection) override;
    virtual void move_cursor_to_start_of_paragraph(CollapseSelection) override;
    virtual void move_cursor_to_end_of_paragraph(CollapseSelection) override;
    virtual void move_cursor_to_physical_line_boundary(bool left, CollapseSelection) override;
    virtual void move_cursor_to_previous_page(CollapseSelection collapse) override { move_cursor_by_page(false, collapse); }
    virtual void move_cursor_to_next_page(CollapseSelection collapse) override { move_cursor_by_page(true, collapse); }
    virtual void increment_cursor_position_offset(CollapseSelection) override;
    virtual void decrement_cursor_position_offset(CollapseSelection) override;
    virtual void increment_cursor_position_to_next_word(CollapseSelection) override;
    virtual void decrement_cursor_position_to_previous_word(CollapseSelection) override;
    virtual void increment_cursor_position_to_next_line(CollapseSelection) override;
    virtual void decrement_cursor_position_to_previous_line(CollapseSelection) override;

    GC::Ptr<DOM::Position> cursor_position() const;

    // NB: Edits that script makes with execCommand() reveal the cursor in the next rendering update instead of right
    //     away, so that a run of them lays out the text control once instead of after each edit. A pending reveal is
    //     made right away if the control loses focus or script moves its selection before that rendering update.
    enum class CursorRevealAfterEdit : u8 {
        Immediately,
        InNextRenderingUpdate,
    };
    void set_cursor_reveal_after_edit(CursorRevealAfterEdit reveal) { set_text_control_flag(DOM::RustFFI::TEXT_CONTROL_CURSOR_REVEAL_IN_NEXT_RENDERING_UPDATE, reveal == CursorRevealAfterEdit::InNextRenderingUpdate); }
    void reveal_cursor_if_pending();

    // NB: libweb_rust runs these for the element, see Rust/src/dom/hooks.rs.
    void run_text_control_step(DOM::RustFFI::TextControlStep, bool flag, SelectionSource);

protected:
    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-textarea/input-relevant-value
    void relevant_value_was_changed();

    // NB: The minlength and maxlength constraints apply only to a value that a user edit changed last, as opposed to a
    //     change made by a script.
    bool value_was_last_changed_by_user_edit() const { return has_text_control_flag(DOM::RustFFI::TEXT_CONTROL_VALUE_WAS_LAST_CHANGED_BY_USER_EDIT); }
    void set_value_was_last_changed_by_user_edit(bool);

    // NB: libweb_rust keeps the value, the selection and the flags of a text control in its core, see
    //     Rust/src/html/text_control.rs.
    bool has_text_control_flag(u16 flag) const { return m_text_control_core.flags & flag; }
    void set_text_control_flag(u16 flag, bool value)
    {
        if (value)
            m_text_control_core.flags |= flag;
        else
            m_text_control_core.flags &= ~flag;
    }

    // NB: This is the first member, so that it starts right after the pointer to the table of virtual functions, where
    //     libweb_rust finds it.
    DOM::RustFFI::TextControlCore m_text_control_core {
        .value = {},
        .flags = 0,
        .selection_direction = DOM::RustFFI::SELECTION_DIRECTION_NONE,
        .selection_end_affinity = DOM::RustFFI::TEXT_AFFINITY_DOWNSTREAM,
        .selection_start = 0,
        .selection_end = 0,
        .line_move_inline_coordinate = 0,
    };

    void visit_edges(JS::Cell::Visitor&);

    // NB: libweb_rust finds this right after the core, see Rust/src/html/text_control.rs.
    GC::Ptr<DOM::Text> m_text_node;

private:
    virtual GC::Ref<JS::Cell> as_cell() override;

    TextAffinity selection_end_affinity() const { return static_cast<TextAffinity>(m_text_control_core.selection_end_affinity); }
    Optional<CSSPixels> line_move_inline_coordinate() const;
    void set_line_move_inline_coordinate(Optional<CSSPixels>);

    void collapse_selection_to_offset(size_t, TextAffinity = TextAffinity::Downstream);
    void move_selection_end_to(size_t offset, TextAffinity, CollapseSelection);
    void move_cursor_by_page(bool forward, CollapseSelection);
    void move_cursor_on_lines(Layout::RustFFI::FfiTextCaretMovement, CollapseSelection, CSSPixels page_distance = 0);
    void scroll_cursor_into_view();
    void reveal_cursor_after_edit();
    void selection_was_changed(SelectionSource);
};

}

namespace Web::DOM {

template<>
inline bool Node::fast_is<HTML::FormAssociatedTextControlElement>() const { return is_html_input_element() || is_html_textarea_element(); }

template<>
WEB_API HTML::FormAssociatedTextControlElement* Node::fast_as<HTML::FormAssociatedTextControlElement>();
template<>
WEB_API HTML::FormAssociatedTextControlElement const* Node::fast_as<HTML::FormAssociatedTextControlElement>() const;

}
