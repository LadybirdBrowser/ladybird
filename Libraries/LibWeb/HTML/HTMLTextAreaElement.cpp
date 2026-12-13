/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2023, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2024, Bastiaan van der Plaat <bastiaan.v.d.plaat@gmail.com>
 * Copyright (c) 2024-2026, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/CSS/Invalidation/FormControlInvalidator.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/HTML/HTMLTextAreaElement.h>
#include <LibWeb/HTML/Numbers.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Selection/Selection.h>
#include <LibWeb/UIEvents/InputEvent.h>

namespace Web::HTML {

// NB: Keep the element from growing; its state moves to Rust over time.
static_assert(sizeof(HTMLTextAreaElement) == 256);

HTMLTextAreaElement::HTMLTextAreaElement(DOM::RustMadePrefix prefix)
    : HTMLElement(prefix)
{
    // NB: libweb_rust finds the TextControlCore of the element right after its HTMLElement base and the pointer to the
    //     table of virtual functions of its FormAssociatedTextControlElement base, see Rust/src/html/text_control.rs.
#pragma GCC diagnostic push
#pragma GCC diagnostic ignored "-Winvalid-offsetof"
    static_assert(offsetof(HTMLTextAreaElement, m_text_control_core) == sizeof(DOM::RustFFI::HTMLElementPrefix) + sizeof(void*));
    static_assert(offsetof(HTMLTextAreaElement, m_text_node) == sizeof(DOM::RustFFI::HTMLElementPrefix) + sizeof(void*) + sizeof(DOM::RustFFI::TextControlCore));
    static_assert(sizeof(FormAssociatedTextControlElement) == DOM::RustFFI::FORM_ASSOCIATED_TEXT_CONTROL_ELEMENT_SIZE);
    static_assert(offsetof(HTMLTextAreaElement, m_text_area_core) == sizeof(DOM::RustFFI::HTMLElementPrefix) + DOM::RustFFI::FORM_ASSOCIATED_TEXT_CONTROL_ELEMENT_SIZE);
#pragma GCC diagnostic pop
}

HTMLTextAreaElement::~HTMLTextAreaElement() = default;

// `:user-valid` and `:user-invalid` turn on the first time the user has interacted with the
// control, which no attribute and no value says. The style engine is told what the element now
// holds rather than asking.
void HTMLTextAreaElement::set_user_validity(bool flag)
{
    if (has_text_control_flag(DOM::RustFFI::TEXT_CONTROL_USER_VALIDITY) == flag)
        return;
    set_text_control_flag(DOM::RustFFI::TEXT_CONTROL_USER_VALIDITY, flag);
    CSS::Invalidation::invalidate_style_after_validity_change(*this);
}

void HTMLTextAreaElement::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_text_area_core.inner_text_element);
    visitor.visit(m_text_area_core.placeholder_element);
    visitor.visit(m_text_area_core.placeholder_text_node);
    FormAssociatedTextControlElement::visit_edges(visitor);
}

void HTMLTextAreaElement::did_receive_focus()
{
    auto focus_trigger = document().last_focus_trigger();
    DOM::RustFFI::rust_html_web_authentication_field_received_focus(this, focus_trigger == FocusTrigger::Click || focus_trigger == FocusTrigger::Key);

    if (!m_text_node)
        return;
    m_text_node->set_needs_repaint(InvalidateDisplayList::PaintCommands);

    if (auto placeholder_text_node = m_text_area_core.placeholder_text_node)
        placeholder_text_node->set_needs_repaint(InvalidateDisplayList::PaintCommands);

    document().get_selection()->remove_all_ranges();
}

void HTMLTextAreaElement::did_lose_focus()
{
    reveal_cursor_in_control_if_pending();

    if (m_text_node)
        m_text_node->set_needs_repaint(InvalidateDisplayList::PaintCommands);

    if (auto placeholder_text_node = m_text_area_core.placeholder_text_node)
        placeholder_text_node->set_needs_repaint(InvalidateDisplayList::PaintCommands);

    // NB: libweb_rust keeps the user edit that no change event has committed yet, see Rust/src/html/text_area.rs.
    DOM::RustFFI::rust_html_text_area_commit_user_edit(this);
}

// https://html.spec.whatwg.org/multipage/interaction.html#dom-tabindex
i32 HTMLTextAreaElement::default_tab_index_value() const
{
    // See the base function for the spec comments.
    return 0;
}

void HTMLTextAreaElement::inserted()
{
    Base::inserted();
    DOM::RustFFI::rust_dom_run_class_insertion_steps(this);
}

void HTMLTextAreaElement::children_changed(ChildrenChangedMetadata const& metadata)
{
    Base::children_changed(metadata);
    DOM::RustFFI::rust_dom_run_class_children_changed_steps(this, static_cast<DOM::RustFFI::ChildrenChangeKind>(metadata.type), metadata.type == ChildrenChangedMetadata::Type::Removal ? metadata.node.ptr() : nullptr);
}

void HTMLTextAreaElement::run_text_area_step(DOM::RustFFI::TextAreaStep step)
{
    switch (step) {
    case DOM::RustFFI::TextAreaStep::InvalidateStyleAfterPlaceholderShownChange:
        CSS::Invalidation::invalidate_style_after_placeholder_shown_change(*this);
        return;
    case DOM::RustFFI::TextAreaStep::DefaultPreferredSizeAttributeChanged:
        set_needs_layout_update(DOM::SetNeedsLayoutReason::DefaultPreferredSizeAttributeChange);
        return;
    case DOM::RustFFI::TextAreaStep::FireClearInputEvent: {
        UIEvents::InputEventOptions input_event_init;
        auto input_event = UIEvents::create_input_event_from_platform_event(HTML::EventNames::input, input_event_init, {}, HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*this)));
        dispatch_event(input_event);
        return;
    }
    case DOM::RustFFI::TextAreaStep::ForgetUndoHistory:
        if (document().has_editing_history())
            DOM::RustFFI::rust_editing_history_forget_steps_for(this);
        return;
    case DOM::RustFFI::TextAreaStep::UpdateLayoutForHardWrap:
        document().update_layout_if_needed_for_node(*m_text_node, DOM::UpdateLayoutReason::HTMLTextAreaElementHardWrap);
        return;
    }
    VERIFY_NOT_REACHED();
}

// https://html.spec.whatwg.org/multipage/form-elements.html#the-textarea-element:concept-fe-api-value-3
// NB: libweb_rust keeps the API value, see Rust/src/html/text_area.rs.
Utf16String HTMLTextAreaElement::api_value() const
{
    return Utf16String::adopt_raw(DOM::RustFFI::rust_html_text_area_api_value(this));
}

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-cols
WebIDL::UnsignedLong HTMLTextAreaElement::cols() const
{
    // The cols and rows attributes are limited to only positive numbers with fallback. The cols IDL attribute's default value is 20.
    if (auto cols_string = get_attribute(HTML::AttributeNames::cols); cols_string.has_value()) {
        if (auto cols = parse_non_negative_integer(*cols_string); cols.has_value() && *cols > 0 && *cols <= 2147483647)
            return *cols;
    }
    return 20;
}

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-rows
WebIDL::UnsignedLong HTMLTextAreaElement::rows() const
{
    // The cols and rows attributes are limited to only positive numbers with fallback. The rows IDL attribute's default value is 2.
    if (auto rows_string = get_attribute(HTML::AttributeNames::rows); rows_string.has_value()) {
        if (auto rows = parse_non_negative_integer(*rows_string); rows.has_value() && *rows > 0 && *rows <= 2147483647)
            return *rows;
    }
    return 2;
}

EventResult HTMLTextAreaElement::handle_return_key(Utf16FlyString const& input_type)
{
    handle_insert(input_type, Utf16String::from_code_point(0x0A)); // Avoid the platform codepoint
    return EventResult::Handled;
}

bool HTMLTextAreaElement::is_focusable() const
{
    return enabled() && meets_focusable_area_rendering_requirements();
}

// https://html.spec.whatwg.org/multipage/form-elements.html#the-textarea-element:concept-fe-mutable
bool HTMLTextAreaElement::is_mutable() const
{
    // A textarea element is mutable if it is neither disabled nor has a readonly attribute specified.
    return enabled() && !has_attribute(AttributeNames::readonly);
}

// https://html.spec.whatwg.org/multipage/form-elements.html#attr-textarea-placeholder
bool HTMLTextAreaElement::shows_placeholder() const
{
    if (!m_text_node || !m_text_node->data().is_empty())
        return false;
    return has_attribute(HTML::AttributeNames::placeholder);
}

}
