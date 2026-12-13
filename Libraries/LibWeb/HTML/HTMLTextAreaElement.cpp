/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2023, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2024, Bastiaan van der Plaat <bastiaan.v.d.plaat@gmail.com>
 * Copyright (c) 2024-2026, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16StringBuilder.h>
#include <AK/Utf16View.h>
#include <LibGC/Heap.h>
#include <LibWeb/CSS/Invalidation/FormControlInvalidator.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/HTML/HTMLTextAreaElement.h>
#include <LibWeb/HTML/Numbers.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Layout/LayoutRustBridge.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Selection/Selection.h>
#include <LibWeb/UIEvents/InputEvent.h>
#include <LibWebCommon/Infra/Strings.h>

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
    web_authentication_field_received_focus(document().last_focus_trigger());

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
    case DOM::RustFFI::TextAreaStep::AssociatePlaceholderElement:
        as<DOM::Element>(*m_text_area_core.placeholder_element).set_associated_shadow_host_pseudo_element(CSS::PseudoElement::Placeholder);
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
    }
    VERIFY_NOT_REACHED();
}

// https://html.spec.whatwg.org/multipage/form-elements.html#the-textarea-element:concept-fe-value
Utf16String HTMLTextAreaElement::form_value() const
{
    // The element's value is defined to be the element's API value with the textarea wrapping transformation applied.
    // The textarea wrapping transformation is the following algorithm, as applied to a string:

    // 1. If the element's wrap attribute is in the Hard state, insert U+000A LINE FEED (LF) characters into the string
    //    using an implementation-defined algorithm so that each line has no more than character width characters. For
    //    the purposes of this requirement, lines are delimited by the start of the string, the end of the string, and
    //    U+000A LINE FEED (LF) characters.
    auto wrap = get_attribute(HTML::AttributeNames::wrap);
    if (!wrap.has_value() || !wrap->equals_ignoring_ascii_case("hard"sv) || !m_text_node)
        return api_value();

    // AD-HOC: The line feeds go where the rendering wraps the text, rather than after every character width
    //         characters. So, a CSS width decides where they go, and a textarea whose rendering doesn't wrap its text,
    //         or that isn't rendered at all, gets none.
    Layout::ForcedReadScope read { document() };
    const_cast<DOM::Document&>(document()).update_layout_if_needed_for_node(*m_text_node, DOM::UpdateLayoutReason::HTMLTextAreaElementHardWrap);
    auto const* layout_node = m_text_node->layout_node(read);
    if (!layout_node)
        return api_value();

    Vector<Layout::RustFFI::FfiVisualLine> lines;
    Layout::RustFFI::render_state_text_visual_lines(layout_node->document_host(), Layout::Node::slot_id(layout_node), &lines,
        [](void* context, Layout::RustFFI::FfiVisualLine line) {
            static_cast<Vector<Layout::RustFFI::FfiVisualLine>*>(context)->append(line);
        });

    // NB: The text node holds the raw value. A line starts a line of the value itself when a CR or an LF comes between
    //     the end of the line before it and its start, even when the rendering collapsed white space around that line
    //     break. Only the other lines start where the rendering wrapped the text, and the first line follows no wrap.
    auto raw_value = m_text_node->data().utf16_view();
    auto value_length = raw_value.length_in_code_units();
    auto follows_line_break = [&](size_t previous_line_end, size_t line_start) {
        for (auto offset = min(previous_line_end, line_start - 1); offset < line_start; ++offset) {
            auto code_unit = raw_value.code_unit_at(offset);
            if (code_unit == '\r' || code_unit == '\n')
                return true;
        }
        return false;
    };

    Utf16StringBuilder builder { value_length + lines.size() };
    size_t copied_up_to = 0;
    for (size_t i = 1; i < lines.size(); ++i) {
        auto line_start = lines[i].start_offset;
        if (line_start <= copied_up_to || line_start > value_length || follows_line_break(lines[i - 1].end_offset, line_start))
            continue;
        builder.append(raw_value.substring_view(copied_up_to, line_start - copied_up_to));
        builder.append_code_unit('\n');
        copied_up_to = line_start;
    }
    builder.append(raw_value.substring_view(copied_up_to));
    return Infra::normalize_newlines(builder.to_string());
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
