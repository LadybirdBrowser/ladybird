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
#include <LibWeb/CSS/CSSStyleProperties.h>
#include <LibWeb/CSS/Invalidation/FormControlInvalidator.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/StyleValues/DisplayStyleValue.h>
#include <LibWeb/CSS/StyleValues/LengthStyleValue.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/Editing/EditingHistory.h>
#include <LibWeb/HTML/HTMLTextAreaElement.h>
#include <LibWeb/HTML/Numbers.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Layout/LayoutRustBridge.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Selection/Selection.h>
#include <LibWeb/UIEvents/InputEvent.h>
#include <LibWebCommon/Infra/Strings.h>

namespace Web::HTML {

// NB: Keep the element from growing; its state moves to Rust over time.
static_assert(sizeof(HTMLTextAreaElement) <= 432);

HTMLTextAreaElement::HTMLTextAreaElement(DOM::RustMadePrefix prefix)
    : HTMLElement(prefix)
{
    // NB: libweb_rust finds the TextControlCore of the element right after its HTMLElement base and the pointer to the
    //     table of virtual functions of its FormAssociatedTextControlElement base, see Rust/src/html/text_control.rs.
#pragma GCC diagnostic push
#pragma GCC diagnostic ignored "-Winvalid-offsetof"
    static_assert(offsetof(HTMLTextAreaElement, m_text_control_core) == sizeof(DOM::RustFFI::HTMLElementPrefix) + sizeof(void*));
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
    visitor.visit(m_placeholder_element);
    visitor.visit(m_placeholder_text_node);
    visitor.visit(m_inner_text_element);
    visitor.visit(m_text_node);
}

void HTMLTextAreaElement::did_receive_focus()
{
    web_authentication_field_received_focus(document().last_focus_trigger());

    if (!m_text_node)
        return;
    m_text_node->set_needs_repaint(InvalidateDisplayList::PaintCommands);

    if (m_placeholder_text_node)
        m_placeholder_text_node->set_needs_repaint(InvalidateDisplayList::PaintCommands);

    document().get_selection()->remove_all_ranges();
}

void HTMLTextAreaElement::did_lose_focus()
{
    reveal_cursor_if_pending();

    if (m_text_node)
        m_text_node->set_needs_repaint(InvalidateDisplayList::PaintCommands);

    if (m_placeholder_text_node)
        m_placeholder_text_node->set_needs_repaint(InvalidateDisplayList::PaintCommands);

    // NB: Consume the pending edit before dispatch, including removal, so reentrant focus changes cannot commit it again.
    if (!m_value_before_first_user_edit.has_value())
        return;
    auto value_before_first_user_edit = m_value_before_first_user_edit.release_value();
    if (!is_connected() || value_before_first_user_edit == api_value())
        return;

    // The change event fires when the value is committed, if that makes sense for the control,
    // or else when the control loses focus
    auto change_event = DOM::Event::create(
        HTML::EventNames::change,
        HighResolutionTime::current_high_resolution_time(relevant_global_object(*this)));
    change_event->set_bubbles(true);
    dispatch_event(change_event);
}

// https://html.spec.whatwg.org/multipage/interaction.html#dom-tabindex
i32 HTMLTextAreaElement::default_tab_index_value() const
{
    // See the base function for the spec comments.
    return 0;
}

// https://html.spec.whatwg.org/multipage/form-elements.html#the-textarea-element:concept-form-reset-control
void HTMLTextAreaElement::reset_algorithm()
{
    // The reset algorithm for textarea elements is to set the user validity to false, the dirty value flag back to false,
    set_text_control_flag(DOM::RustFFI::TEXT_CONTROL_USER_VALIDITY, false);
    set_text_control_flag(DOM::RustFFI::TEXT_CONTROL_DIRTY_VALUE, false);
    set_value_was_last_changed_by_user_edit(false);
    m_value_before_first_user_edit.clear();
    // and the raw value to its child text content.
    set_raw_value(child_text_content());

    // AD-HOC: Resetting may change the value and the user validity, affecting which validity pseudo-classes match.
    CSS::Invalidation::invalidate_style_after_validity_change(*this);

    if (m_text_node) {
        MUST(m_text_node->replace_data(0, m_text_node->length_in_utf16_code_units(), m_text_control_core.value));
        update_placeholder_visibility();
    }
}

// https://w3c.github.io/webdriver/#dfn-clear-algorithm
void HTMLTextAreaElement::clear_algorithm()
{
    // The clear algorithm for textarea elements is to set the dirty value flag back to false,
    set_text_control_flag(DOM::RustFFI::TEXT_CONTROL_DIRTY_VALUE, false);

    // and set the raw value of element to an empty string.
    if (!m_value_before_first_user_edit.has_value())
        m_value_before_first_user_edit = api_value();
    set_raw_value({});
    if (*m_value_before_first_user_edit == api_value())
        m_value_before_first_user_edit.clear();

    if (m_text_node) {
        MUST(m_text_node->replace_data(0, m_text_node->length_in_utf16_code_units(), m_text_control_core.value));
        update_placeholder_visibility();
    }

    // Unlike their associated reset algorithms, changes made to form controls as part of these algorithms do count as
    // changes caused by the user (and thus, e.g. do cause input events to fire).
    UIEvents::InputEventInit input_event_init;
    input_event_init.bubbles = true;
    input_event_init.composed = true;
    auto input_event = UIEvents::InputEvent::create_from_platform_event(HTML::EventNames::input, input_event_init, {}, HighResolutionTime::current_high_resolution_time(relevant_global_object(*this)));
    dispatch_event(input_event);
}

// https://html.spec.whatwg.org/multipage/forms.html#the-textarea-element:concept-node-clone-ext
WebIDL::ExceptionOr<void> HTMLTextAreaElement::cloned(DOM::Node& copy, bool subtree) const
{
    TRY(Base::cloned(copy, subtree));

    // The cloning steps for textarea elements given node, copy, and subtree are to propagate the raw value and dirty value flag from node to copy.
    auto& textarea_copy = as<HTMLTextAreaElement>(copy);
    textarea_copy.m_text_control_core.value = m_text_control_core.value;
    textarea_copy.set_text_control_flag(DOM::RustFFI::TEXT_CONTROL_DIRTY_VALUE, has_text_control_flag(DOM::RustFFI::TEXT_CONTROL_DIRTY_VALUE));
    textarea_copy.set_value_was_last_changed_by_user_edit(value_was_last_changed_by_user_edit());

    return {};
}

void HTMLTextAreaElement::inserted()
{
    Base::inserted();
    create_shadow_tree_if_needed();

    // Whether the placeholder shows is decided by the control's value, which the element keeps in the shadow tree
    // that was just built. The state published as the element connected was read before that existed.
    CSS::Invalidation::invalidate_style_after_placeholder_shown_change(*this);
}

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-defaultvalue
Utf16String HTMLTextAreaElement::default_value() const
{
    // The defaultValue attribute's getter must return the element's child text content.
    return child_text_content();
}

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-defaultvalue
void HTMLTextAreaElement::set_default_value(Utf16View default_value)
{
    // The defaultValue attribute's setter must string replace all with the given value within this element.
    string_replace_all(default_value);
}

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-value
Utf16String HTMLTextAreaElement::value() const
{
    // The value IDL attribute must, on getting, return the element's API value.
    return api_value();
}

void HTMLTextAreaElement::set_value_binding(Utf16View value)
{
    // INTEROP: Browsers forget the undo history of a text control when a script sets its value.
    if (auto history = document().editing_history_if_exists())
        history->forget_steps_for(*this);
    set_value(value);
}

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-value
void HTMLTextAreaElement::set_value(Utf16View value)
{
    // 1. Let oldAPIValue be this element's API value.
    // 2. Set this element's raw value to the new value.
    // 3. Set this element's dirty value flag to true.
    set_value_was_last_changed_by_user_edit(false);
    if (!replace_value(value))
        return;

    // 4. If the new API value is different from oldAPIValue, then move the text entry cursor position to the end of
    //    the text control, unselecting any selected text and resetting the selection direction to "none".
    // NB: A textarea without a text node still has a selection, so this also applies to it.
    auto end_of_text_control = m_text_node ? m_text_node->length() : api_value().length_in_code_units();
    set_the_selection_range(end_of_text_control, end_of_text_control, SelectionDirection::None, SelectionSource::ValueChange);
}

// The value setter's steps but the last: set the raw value and the dirty value flag, and update the text node. Returns
// whether the API value changed.
bool HTMLTextAreaElement::replace_value(Utf16View value)
{
    auto old_api_value = api_value();
    set_raw_value(Utf16String::from_utf16(value));
    set_text_control_flag(DOM::RustFFI::TEXT_CONTROL_DIRTY_VALUE, true);
    if (api_value() == old_api_value)
        return false;

    // AD-HOC: Changing the value may change which validity pseudo-classes match.
    CSS::Invalidation::invalidate_style_after_validity_change(*this);

    if (m_text_node) {
        MUST(m_text_node->replace_data(0, m_text_node->length_in_utf16_code_units(), m_text_control_core.value));
        update_placeholder_visibility();
    }

    CSS::Invalidation::invalidate_style_after_placeholder_shown_change(*this);
    return true;
}

void HTMLTextAreaElement::set_raw_value(Utf16String value)
{
    auto old_raw_value = move(m_text_control_core.value);
    m_text_control_core.value = move(value);
    m_api_value.clear();

    if (m_text_control_core.value != old_raw_value)
        relevant_value_was_changed();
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
Utf16String HTMLTextAreaElement::api_value() const
{
    // The algorithm for obtaining the element's API value is to return the element's raw value, with newlines normalized.
    return m_api_value.ensure([&] { return Infra::normalize_newlines(m_text_control_core.value); });
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-textarea/input-relevant-value
WebIDL::ExceptionOr<void> HTMLTextAreaElement::set_relevant_value(Utf16View value)
{
    // NB: Whoever sets the relevant value (setRangeText(), an edit) sets the selection afterward, so this doesn't move
    //     the cursor to the end, as the value setter does.
    replace_value(value);
    return {};
}

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-textlength
u32 HTMLTextAreaElement::text_length() const
{
    // The textLength IDL attribute must return the length of the element's API value.
    return api_value().length_in_code_units();
}

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-maxlength
WebIDL::Long HTMLTextAreaElement::max_length() const
{
    // The maxLength IDL attribute must reflect the maxlength content attribute, limited to only non-negative numbers.
    if (auto maxlength_string = get_attribute(HTML::AttributeNames::maxlength); maxlength_string.has_value()) {
        if (auto maxlength = parse_non_negative_integer(*maxlength_string); maxlength.has_value() && *maxlength <= 2147483647)
            return *maxlength;
    }
    return -1;
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#setting-minimum-input-length-requirements:-the-minlength-attribute
bool HTMLTextAreaElement::suffering_from_being_too_short() const
{
    // Constraint validation: If an element has a minimum allowed value length, its dirty value flag is true, its value
    // was last changed by a user edit (as opposed to a change made by a script), its value is not the empty string, and
    // the length of the element's API value is less than the element's minimum allowed value length, then the element
    // is suffering from being too short.
    auto minimum_length = min_length();
    if (minimum_length < 0 || !has_text_control_flag(DOM::RustFFI::TEXT_CONTROL_DIRTY_VALUE) || !value_was_last_changed_by_user_edit())
        return false;
    auto value = api_value();
    return !value.is_empty() && value.length_in_code_units() < static_cast<size_t>(minimum_length);
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#limiting-user-input-length:-the-maxlength-attribute
bool HTMLTextAreaElement::suffering_from_being_too_long() const
{
    // Constraint validation: If an element has a maximum allowed value length, its dirty value flag is true, its value
    // was last changed by a user edit (as opposed to a change made by a script), and the length of the element's API
    // value is greater than the element's maximum allowed value length, then the element is suffering from being too
    // long.
    auto maximum_length = max_length();
    return maximum_length >= 0 && has_text_control_flag(DOM::RustFFI::TEXT_CONTROL_DIRTY_VALUE) && value_was_last_changed_by_user_edit()
        && api_value().length_in_code_units() > static_cast<size_t>(maximum_length);
}

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-minlength
WebIDL::Long HTMLTextAreaElement::min_length() const
{
    // The minLength IDL attribute must reflect the minlength content attribute, limited to only non-negative numbers.
    if (auto minlength_string = get_attribute(HTML::AttributeNames::minlength); minlength_string.has_value()) {
        if (auto minlength = parse_non_negative_integer(*minlength_string); minlength.has_value() && *minlength <= 2147483647)
            return *minlength;
    }
    return -1;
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

WebIDL::UnsignedLong HTMLTextAreaElement::selection_start_binding() const
{
    return FormAssociatedTextControlElement::selection_start_binding().value();
}

WebIDL::ExceptionOr<void> HTMLTextAreaElement::set_selection_start_binding(WebIDL::UnsignedLong const& value)
{
    return FormAssociatedTextControlElement::set_selection_start_binding(value);
}

WebIDL::UnsignedLong HTMLTextAreaElement::selection_end_binding() const
{
    return FormAssociatedTextControlElement::selection_end_binding().value();
}

WebIDL::ExceptionOr<void> HTMLTextAreaElement::set_selection_end_binding(WebIDL::UnsignedLong const& value)
{
    return FormAssociatedTextControlElement::set_selection_end_binding(value);
}

Utf16FlyString HTMLTextAreaElement::selection_direction_binding() const
{
    return selection_direction().value();
}

void HTMLTextAreaElement::set_selection_direction_binding(Utf16View direction)
{
    // NOTE: The selectionDirection setter never returns an error for textarea elements.
    MUST(static_cast<FormAssociatedTextControlElement&>(*this).set_selection_direction_binding(direction));
}

void HTMLTextAreaElement::create_shadow_tree_if_needed()
{
    if (shadow_root())
        return;

    auto shadow_root = DOM::ShadowRoot::create(document(), *this, Web::DOM::ShadowRootMode::Closed);
    shadow_root->set_user_agent_internal(true);
    set_shadow_root(shadow_root);

    auto element = MUST(DOM::create_element(document(), HTML::TagNames::div, Namespace::HTML));
    {
        static auto& style = *new GC::Root<CSS::CSSStyleProperties>;
        if (!style) {
            style = CSS::CSSStyleProperties::create({}, {});
            style->set_declarations_from_text(u"display: flex;"sv);
        }
        set_own_inline_style(*element, *style);
    }
    MUST(shadow_root->append_child(element));

    m_inner_text_element = MUST(DOM::create_element(document(), HTML::TagNames::div, Namespace::HTML));
    {
        static auto& style = *new GC::Root<CSS::CSSStyleProperties>;
        if (!style) {
            style = CSS::CSSStyleProperties::create({}, {});
            style->set_declarations_from_text(u"width: 100%;"sv);
        }
        set_own_inline_style(*m_inner_text_element, *style);
    }
    MUST(element->append_child(*m_inner_text_element));

    // NOTE: If `children_changed()` was called before now, the raw value will hold the text content.
    //       Otherwise, it will get filled in whenever that does get called.
    m_text_node = DOM::Text::create(document(), m_text_control_core.value);
    handle_maxlength_attribute();
    MUST(m_inner_text_element->append_child(*m_text_node));

    m_placeholder_element = MUST(DOM::create_element(document(), HTML::TagNames::div, Namespace::HTML));
    MUST(element->append_child(*m_placeholder_element));
    m_placeholder_element->set_associated_shadow_host_pseudo_element(CSS::PseudoElement::Placeholder);

    m_placeholder_text_node = DOM::Text::create(document(), get_attribute_value(HTML::AttributeNames::placeholder));
    MUST(m_placeholder_element->append_child(*m_placeholder_text_node));

    update_placeholder_visibility();
}

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-maxlength
void HTMLTextAreaElement::handle_maxlength_attribute()
{
    if (m_text_node) {
        auto max_length = this->max_length();
        if (max_length >= 0) {
            m_text_node->set_max_length(max_length);
        } else {
            m_text_node->set_max_length({});
        }
    }
}

static GC::Ref<CSS::CSSStyleProperties> placeholder_style_when_visible()
{
    static auto& style = *new GC::Root<CSS::CSSStyleProperties>;
    if (!style) {
        style = CSS::CSSStyleProperties::create({}, {});
        style->set_declarations_from_text(uR"~~~(
                display: block;
                width: 100%;
                overflow: hidden;
                margin-inline-start: -100%;
                pointer-events: none;
                user-select: none;
            )~~~"sv);
    }
    return *style;
}

static GC::Ref<CSS::CSSStyleProperties> placeholder_style_when_hidden()
{
    static auto& style = *new GC::Root<CSS::CSSStyleProperties>;
    if (!style) {
        style = CSS::CSSStyleProperties::create({}, {});
        style->set_declarations_from_text(u"display: none;"sv);
    }
    return *style;
}

void HTMLTextAreaElement::update_placeholder_visibility()
{
    if (!m_placeholder_element)
        return;
    if (!m_text_node)
        return;
    auto placeholder_text = get_attribute(AttributeNames::placeholder);
    if (placeholder_text.has_value() && m_text_node->data().is_empty())
        set_own_inline_style(*m_placeholder_element, placeholder_style_when_visible());
    else
        set_own_inline_style(*m_placeholder_element, placeholder_style_when_hidden());
}

// https://html.spec.whatwg.org/multipage/form-elements.html#the-textarea-element:children-changed-steps
void HTMLTextAreaElement::children_changed(ChildrenChangedMetadata const& metadata)
{
    Base::children_changed(metadata);

    // The children changed steps for textarea elements must, if the element's dirty value flag is false,
    // set the element's raw value to its child text content.
    if (!has_text_control_flag(DOM::RustFFI::TEXT_CONTROL_DIRTY_VALUE)) {
        set_raw_value(child_text_content());
        if (m_text_node)
            m_text_node->set_data(m_text_control_core.value);
        update_placeholder_visibility();
        CSS::Invalidation::invalidate_style_after_placeholder_shown_change(*this);
    }
}

void HTMLTextAreaElement::attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_)
{
    Base::attribute_changed(name, old_value, value, namespace_);
    if (namespace_.has_value())
        return;

    if (name == HTML::AttributeNames::placeholder) {
        if (m_placeholder_text_node)
            m_placeholder_text_node->set_data(value.has_value() ? value->utf16_view() : u""sv);
        update_placeholder_visibility();
    } else if (name == HTML::AttributeNames::maxlength) {
        handle_maxlength_attribute();
    } else if (first_is_one_of(name, HTML::AttributeNames::rows, HTML::AttributeNames::cols)) {
        // rows and cols feed the element's default preferred size, which reaches layout
        // only through the replaced-content facts; nothing else schedules a relayout.
        if (old_value != value)
            set_needs_layout_update(DOM::SetNeedsLayoutReason::DefaultPreferredSizeAttributeChange);
    }

    // AD-HOC: A change to any of these attributes can change whether the element satisfies its constraints, and
    //         therefore which validity pseudo-classes match.
    if (first_is_one_of(name, HTML::AttributeNames::required, HTML::AttributeNames::maxlength, HTML::AttributeNames::minlength))
        CSS::Invalidation::invalidate_style_after_validity_change(*this);
}

void HTMLTextAreaElement::record_user_edit(Utf16View previous_value)
{
    // NB: set_range_text() already updated the raw value, so callers supply the pre-edit value.
    if (!m_value_before_first_user_edit.has_value())
        m_value_before_first_user_edit = Utf16String::from_utf16(previous_value);
    if (*m_value_before_first_user_edit == api_value())
        m_value_before_first_user_edit.clear();
}

void HTMLTextAreaElement::did_edit_text_node(Utf16FlyString const& input_type, Optional<Utf16String> const& data, Utf16View previous_value)
{
    VERIFY(m_text_node);
    set_raw_value(m_text_node->data());
    record_user_edit(previous_value);

    // A textarea element's dirty value flag must be set to true whenever the user interacts with the control in a way that changes the raw value.
    set_text_control_flag(DOM::RustFFI::TEXT_CONTROL_DIRTY_VALUE, true);
    if (api_value() != previous_value)
        set_value_was_last_changed_by_user_edit(true);

    // AD-HOC: Editing the value may change which validity pseudo-classes match.
    CSS::Invalidation::invalidate_style_after_validity_change(*this);

    // Any time the user causes the element's raw value to change, the user agent must queue an element task on the user
    // interaction task source given the textarea element to fire an event named input at the textarea element, with the
    // bubbles and composed attributes initialized to true.
    UIEvents::InputEventInit input_event_init;
    input_event_init.bubbles = true;
    input_event_init.composed = true;
    input_event_init.input_type = input_type;
    input_event_init.data = data;
    // https://w3c.github.io/uievents/#dom-inputevent-iscomposing
    input_event_init.is_composing = document().is_input_method_composing();
    auto input_event = UIEvents::InputEvent::create_from_platform_event(HTML::EventNames::input, input_event_init, {}, HighResolutionTime::current_high_resolution_time(relevant_global_object(*this)));
    dispatch_event(input_event);

    update_placeholder_visibility();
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

// https://html.spec.whatwg.org/multipage/form-elements.html#the-textarea-element%3Asuffering-from-being-missing
bool HTMLTextAreaElement::suffering_from_being_missing() const
{
    // If the element has its required attribute specified, and the element is mutable, and the element's value is the empty string, then the element is suffering from
    // being missing.
    return has_attribute(HTML::AttributeNames::required) && is_mutable() && value().is_empty();
}

// https://html.spec.whatwg.org/multipage/form-elements.html#the-textarea-element:concept-fe-mutable
bool HTMLTextAreaElement::is_mutable() const
{
    // A textarea element is mutable if it is neither disabled nor has a readonly attribute specified.
    return enabled() && !has_attribute(AttributeNames::readonly);
}

// https://html.spec.whatwg.org/multipage/form-elements.html#attr-textarea-placeholder
Optional<Utf16String> HTMLTextAreaElement::placeholder_value() const
{
    if (!m_text_node || !m_text_node->data().is_empty())
        return {};
    if (!has_attribute(HTML::AttributeNames::placeholder))
        return {};
    return get_attribute_value(HTML::AttributeNames::placeholder);
}

}
