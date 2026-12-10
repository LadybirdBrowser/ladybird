/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/Editing/EditingHistory.h>
#include <LibWeb/Editing/VisiblePosition.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLTextAreaElement.h>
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
