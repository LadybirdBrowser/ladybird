/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/Color.h>
#include <LibWeb/CSS/CSSStyleProperties.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/Editing/EditingHistory.h>
#include <LibWeb/Editing/VisiblePosition.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLTextAreaElement.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Selection/Selection.h>
#include <LibWeb/UIEvents/EventNames.h>
#include <LibWeb/UIEvents/InputEvent.h>
#include <LibWeb/UIEvents/InputTypes.h>

namespace Web::Editing {

void RustEditingHooks::capture_document_selection(DOM::Node* editing_host, DOM::RustFFI::DocumentSelectionSnapshot* snapshot)
{
    auto selection = editing_host->document().get_selection();
    if (!selection || !selection->range())
        return;

    auto anchor_node = selection->anchor_node();
    auto focus_node = selection->focus_node();
    auto anchor_offset = selection->anchor_offset();
    auto focus_offset = selection->focus_offset();
    if (selection->is_collapsed() && focus_node) {
        // A collapsed selection can have multiple DOM representations for one rendered caret. Store the canonical
        // visible position in history without moving the live selection: replacement still acts at the exact DOM
        // boundary chosen by script, while undo restores the position Chromium exposes after the edit.
        auto visible_position = VisiblePosition::create(editing_host->document(), { *focus_node, static_cast<WebIDL::UnsignedLong>(focus_offset) }, selection->focus_affinity());
        auto deep_equivalent = visible_position.deep_equivalent();
        anchor_node = deep_equivalent.node;
        focus_node = deep_equivalent.node;
        anchor_offset = deep_equivalent.offset;
        focus_offset = deep_equivalent.offset;
    }
    snapshot->anchor_node = anchor_node;
    snapshot->anchor_offset = anchor_offset;
    snapshot->focus_node = focus_node;
    snapshot->focus_offset = focus_offset;
    snapshot->focus_affinity = to_underlying(selection->focus_affinity());
}

void RustEditingHooks::restore_document_selection(DOM::Node* document, DOM::RustFFI::DocumentSelectionSnapshot const* snapshot)
{
    auto selection = as<DOM::Document>(*document).get_selection();
    if (!selection)
        return;
    MUST(selection->set_base_and_extent(*snapshot->anchor_node, snapshot->anchor_offset, *snapshot->focus_node, snapshot->focus_offset));
    selection->set_focus_affinity(static_cast<TextAffinity>(snapshot->focus_affinity));
}

// INTEROP: Chromium fires a non-cancelable input event with inputType "historyUndo" or "historyRedo" at the undo step's
//          editing host after applying it, for both execCommand() and the keyboard shortcuts. Its keyboard undo/redo
//          dispatches a cancelable beforeinput event with the same inputType before touching anything.
bool RustEditingHooks::dispatch_history_input_event(DOM::Node* editing_host, DOM::RustFFI::HistoryAction action, bool before_input)
{
    UIEvents::InputEventOptions event_init;
    event_init.cancelable = before_input;
    event_init.input_type = action == DOM::RustFFI::HistoryAction::Undo ? UIEvents::InputTypes::historyUndo : UIEvents::InputTypes::historyRedo;
    auto event = UIEvents::create_input_event_from_platform_event(before_input ? UIEvents::EventNames::beforeinput : HTML::EventNames::input, event_init);
    return editing_host->dispatch_event(event);
}

void RustEditingHooks::editing_history_state_changed(DOM::Node* document, bool can_undo, bool can_redo)
{
    document->document().page().client().page_did_update_editing_history_state(can_undo, can_redo);
}

void RustEditingHooks::text_area_record_user_edit(DOM::Node* text_area, size_t previous_value)
{
    as<HTML::HTMLTextAreaElement>(*text_area).record_user_edit(Utf16String::from_raw(previous_value));
}

DOM::Node* RustEditingHooks::create_element_named(DOM::Node* document, size_t local_name, DOM::RustFFI::ElementCreation creation)
{
    auto& owner_document = as<DOM::Document>(*document);
    auto name = Utf16FlyString::from_raw(local_name);
    // NB: No custom element definition has the name of an HTML element, so creating one runs no script, and throws
    //     nothing.
    if (creation == DOM::RustFFI::ElementCreation::CreateElementMethod)
        return MUST(owner_document.create_element(name, DOM::Document::ElementCreationOptions {})).ptr();
    return MUST(DOM::create_element(owner_document, name, Namespace::HTML)).ptr();
}

void RustEditingHooks::set_inline_style_property(DOM::Node* element, u16 property, size_t value)
{
    auto& target = as<DOM::Element>(*element);
    auto property_id = static_cast<CSS::PropertyID>(property);
    if (!value) {
        if (auto inline_style = target.inline_style())
            (void)MUST(inline_style->remove_property(property_id));
        return;
    }
    MUST(target.style()->set_property(property_id, Utf16String::from_raw(value)));
}

// https://drafts.csswg.org/css-color/#parse-a-css-color-value
// NB: A system color or currentColor resolves to its value at context, if given.
bool RustEditingHooks::parse_a_css_color(size_t value, DOM::Node* context, u32* rgba, u8* flags)
{
    auto color = parse_css_value(CSS::Parser::ParsingParams {}, Utf16String::from_raw(value), CSS::PropertyID::Color);
    *flags = 0;
    if (!color)
        return false;
    if (color->to_keyword() == CSS::Keyword::Currentcolor)
        *flags |= DOM::RustFFI::CSS_COLOR_IS_CURRENT_COLOR;
    if (color->color_depends_on_context())
        *flags |= DOM::RustFFI::CSS_COLOR_DEPENDS_ON_CONTEXT;
    if (!color->has_color())
        return false;
    CSS::ColorResolutionStyle resolution_style;
    if (context) {
        GC::Ptr<DOM::Element const> element = is<DOM::Element>(*context) ? static_cast<DOM::Element const*>(context) : context->parent_element().ptr();
        if (element)
            resolution_style = CSS::ColorResolutionStyle::for_element(DOM::AbstractElement { *element });
    }
    Optional<Color> resolved_color = color->to_color(resolution_style);
    if (!resolved_color.has_value())
        return false;
    *rgba = resolved_color->value();
    return true;
}

bool RustEditingHooks::css_styling_flag(DOM::Node* document)
{
    return as<DOM::Document>(*document).css_styling_flag();
}

size_t RustEditingHooks::default_single_line_container_name(DOM::Node* document)
{
    return as<DOM::Document>(*document).default_single_line_container_name().raw_identity();
}

void RustEditingHooks::set_command_override(DOM::Node* document, size_t raw_command, DOM::RustFFI::CommandOverrideChange change, size_t value)
{
    auto& target = as<DOM::Document>(*document);
    auto command = Utf16FlyString::from_raw(raw_command);
    switch (change) {
    case DOM::RustFFI::CommandOverrideChange::SetStateFalse:
    case DOM::RustFFI::CommandOverrideChange::SetStateTrue:
        target.set_command_state_override(command, change == DOM::RustFFI::CommandOverrideChange::SetStateTrue);
        return;
    case DOM::RustFFI::CommandOverrideChange::UnsetState:
        target.clear_command_state_override(command);
        return;
    case DOM::RustFFI::CommandOverrideChange::SetValue:
        target.set_command_value_override(command, Utf16String::from_raw(value));
        return;
    case DOM::RustFFI::CommandOverrideChange::UnsetValue:
        target.clear_command_value_override(command);
        return;
    }
    VERIFY_NOT_REACHED();
}

ProxyMutationScope::ProxyMutationScope(DOM::Node& node)
    : m_document(node.document())
    , m_entered(m_document->has_editing_history())
{
    if (m_entered)
        DOM::RustFFI::rust_editing_history_proxy_mutation_scope(m_document.ptr(), true);
}

ProxyMutationScope::~ProxyMutationScope()
{
    if (m_entered)
        DOM::RustFFI::rust_editing_history_proxy_mutation_scope(m_document.ptr(), false);
}

}
