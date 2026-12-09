/*
 * Copyright (c) 2021-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/DOM/Position.h>
#include <LibWeb/DOM/Range.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/Editing/ClipboardSerializer.h>
#include <LibWeb/Editing/EditingHistory.h>
#include <LibWeb/HTML/FormAssociatedElement.h>
#include <LibWeb/Layout/Box.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Selection/Selection.h>
#include <LibWeb/Selection/SelectionModifier.h>

namespace Web::Selection {

// The exception that a method of a selection throws, see SelectionException in Bindings/Rust/src/selection/selection.rs.
enum class SelectionException : u8 {
    None,
    CollapseDocumentType,
    CollapseOffsetOutOfRange,
    CollapseToStartOfEmpty,
    CollapseToEndOfEmpty,
    ExtendEmpty,
    AnchorOffsetOutOfRange,
    FocusOffsetOutOfRange,
    SelectAllChildrenDocumentType,
    Range,
};

struct SelectionOutcome {
    SelectionException exception;
    DOM::RustFFI::RangeException range_exception;
    u32 argument;
};

extern "C" {

// Defined in Bindings/Rust/src/selection/selection.rs.
void* web_selection_create(void* document);
void* web_selection_range(Selection const*);
void* web_selection_document(Selection const*);
void* web_selection_anchor_node(Selection const*);
u32 web_selection_anchor_offset(Selection const*);
void* web_selection_focus_node(Selection const*);
u32 web_selection_focus_offset(Selection const*);
bool web_selection_is_collapsed(Selection const*);
void web_selection_add_range(Selection*, void* range);
void web_selection_remove_all_ranges(Selection*);
SelectionOutcome web_selection_collapse(Selection*, void* node, u32 offset);
SelectionOutcome web_selection_collapse_to(Selection*, bool to_start);
SelectionOutcome web_selection_extend(Selection*, void* node, u32 offset);
SelectionOutcome web_selection_set_base_and_extent(Selection*, void* anchor_node, u32 anchor_offset, void* focus_node, u32 focus_offset);
SelectionOutcome web_selection_select_all_children(Selection*, void* node);
bool web_selection_contains_node(Selection const*, void* node, bool allow_partial_containment);
size_t web_selection_to_string(Selection const*);
u8 web_selection_focus_affinity(Selection const*);
void web_selection_set_focus_affinity(Selection*, u8 affinity);
bool web_selection_preferred_inline_coordinate(Selection const*, i32* coordinate);
void web_selection_set_preferred_inline_coordinate(Selection*, bool has_coordinate, i32 coordinate);

// Called by Bindings/Rust/src/selection/selection.rs.
void* web_selection_create_range(void* document);
void web_selection_range_will_change(void* old_range);
void web_selection_range_did_change(Selection* selection, void* document, void* old_range, void* new_range);
size_t web_selection_stringify(void* document, void* range);
void web_selection_modify(Selection* selection, bool move_selection, u8 direction, u8 granularity);
}

static DOM::Document& document_from_abi(void* document)
{
    return *static_cast<DOM::Document*>(static_cast<GC::Cell*>(document));
}

static GC::Ptr<DOM::Range> range_from_abi(void* range)
{
    return static_cast<DOM::Range*>(static_cast<GC::Cell*>(range));
}

static GC::Ptr<DOM::Node> node_from_abi(void* node)
{
    return static_cast<DOM::Node*>(static_cast<GC::Cell*>(node));
}

static void* to_abi(DOM::Node& node)
{
    return static_cast<GC::Cell*>(&node);
}

void* web_selection_create_range(void* document)
{
    return static_cast<GC::Cell*>(DOM::Range::create(document_from_abi(document)).ptr());
}

void web_selection_range_will_change(void* old_range)
{
    range_from_abi(old_range)->set_associated_selection(nullptr);
}

void web_selection_range_did_change(Selection* selection, void* document_pointer, void* old_range_pointer, void* new_range_pointer)
{
    auto& document = document_from_abi(document_pointer);
    auto old_range = range_from_abi(old_range_pointer);
    auto range = range_from_abi(new_range_pointer);

    document.page().clear_find_in_page_active_match();

    if (range)
        range->set_associated_selection(selection);

    // https://w3c.github.io/editing/docs/execCommand/#state-override
    // Whenever the number of ranges in the selection changes to something different, and whenever a boundary point of
    // the range at a given index in the selection changes to something different, the state override and value override
    // must be unset for every command.
    if (((old_range == nullptr) != (range == nullptr)) || (old_range && *old_range != *range)) {
        document.reset_command_state_overrides();
        document.reset_command_value_overrides();
    }

    // NB: Removing the selection ends typing coalescence in the editing history; changes to an associated range are
    //     handled in Range::update_associated_selection().
    if (!range) {
        if (auto history = document.editing_history_if_exists())
            history->selection_changed();
    }

    // https://developer.mozilla.org/en-US/docs/Web/API/Selection#behavior_of_selection_api_in_terms_of_editing_host_focus_changes
    // AD-HOC: Focus editing host if the previous selection was outside of it. There seems to be no spec for this.
    if (range && range->start_container()->is_editable_or_editing_host()) {
        GC::Ref new_editing_host = *range->start_container()->editing_host();
        if (document.focused_area() != new_editing_host) {
            // FIXME: Determine and propagate the right focus trigger.
            DOM::RustFFI::rust_html_run_focusing_steps(new_editing_host.ptr(), nullptr, DOM::RustFFI::FocusTrigger::Other, DOM::RustFFI::ScrollIntoViewOnFocus::Yes, DOM::RustFFI::RequestedFocusVisibility::Unspecified);
        }
    }
}

static Optional<Utf16String> form_control_selected_text_for_stringifier(DOM::Document const& document)
{
    // FIXME: According to https://bugzilla.mozilla.org/show_bug.cgi?id=85686#c69,
    // sometimes you want the selection from a previously focused form text, probably
    // when a button or context menu has temporarily stolen focus but page scripts
    // still expect window.getSelection() to have the goodies.

    auto const* form_element = as_if<HTML::FormAssociatedTextControlElement>(document.active_element());
    if (!form_element)
        return {};
    return form_element->selected_text_for_stringifier();
}

size_t web_selection_stringify(void* document, void* range_pointer)
{
    auto range = range_from_abi(range_pointer);

    // https://w3c.github.io/selection-api/#dom-selection-stringifier
    // If the selection is within a textarea or input element, it must return the
    // selected substring in its value.
    if (auto form_text = form_control_selected_text_for_stringifier(document_from_abi(document)); form_text.has_value())
        return form_text.release_value().into_raw();

    if (!range || range->collapsed())
        return Utf16String {}.into_raw();
    return Editing::serialize_selection_as_plain_text(*range).into_raw();
}

// https://w3c.github.io/selection-api/#dom-selection-modify
void web_selection_modify(Selection* selection, bool move_selection, u8 direction, u8 granularity)
{
    // NB: Steps 1 to 4 ran in Rust, which passes the index of the direction among "forward", "backward", "left" and
    //     "right", and that of the granularity among "character", "word", "line" and "lineboundary".
    auto focus = selection->focus_node();
    VERIFY(focus);

    // 5. Let effectiveDirection be backwards.
    auto effective_direction = DOM::RustFFI::SelectionDirection::Backward;

    // 6. If direction is ASCII case-insensitive match with "forward", set effectiveDirection to forwards.
    if (direction == 0)
        effective_direction = DOM::RustFFI::SelectionDirection::Forward;

    // Inline base direction of this selection's focus.
    auto focus_directionality = DOM::Element::Directionality::Ltr;
    if (auto* text = as_if<DOM::Text>(*focus)) {
        if (auto text_directionality = text->directionality(); text_directionality.has_value())
            focus_directionality = *text_directionality;
    } else if (auto* element = as_if<DOM::Element>(*focus)) {
        focus_directionality = element->directionality();
    }

    // 7. If direction is ASCII case-insensitive match with "right" and inline base direction of this selection's focus is ltr, set effectiveDirection to forwards.
    if (direction == 3 && focus_directionality == DOM::Element::Directionality::Ltr)
        effective_direction = DOM::RustFFI::SelectionDirection::Forward;

    // 8. If direction is ASCII case-insensitive match with "left" and inline base direction of this selection's focus is rtl, set effectiveDirection to forwards.
    if (direction == 2 && focus_directionality == DOM::Element::Directionality::Rtl)
        effective_direction = DOM::RustFFI::SelectionDirection::Forward;

    // 9. Set this selection's direction to effectiveDirection.
    // NOTE: This is handled by calls to move_offset_to_* later on

    // 10. If alter is ASCII case-insensitive match with "extend", set this selection's focus to the location as if the user had requested to extend selection by granularity.
    // 11. Otherwise, set this selection's focus and anchor to the location as if the user had requested to move selection by granularity.
    auto alteration = move_selection ? DOM::RustFFI::SelectionAlteration::Move : DOM::RustFFI::SelectionAlteration::Extend;
    static constexpr Array granularities { DOM::RustFFI::SelectionGranularity::Character, DOM::RustFFI::SelectionGranularity::Word, DOM::RustFFI::SelectionGranularity::Line, DOM::RustFFI::SelectionGranularity::LineBoundary };
    SelectionModifier(*selection).modify(alteration, effective_direction, granularities[granularity]);
}

GC::Ref<Selection> Selection::create(GC::Ref<DOM::Document> document)
{
    auto* selection = web_selection_create(to_abi(*document));
    return GC::Ref { *static_cast<Selection*>(selection) };
}

static WebIDL::ExceptionOr<void> throw_selection_exception(SelectionOutcome outcome)
{
    switch (outcome.exception) {
    case SelectionException::None:
        return {};
    case SelectionException::CollapseDocumentType:
        return WebIDL::InvalidNodeTypeError::create("Selection.collapse() with DocumentType node"_utf16);
    case SelectionException::CollapseOffsetOutOfRange:
        return WebIDL::IndexSizeError::create("Selection.collapse() with offset longer than node's length"_utf16);
    case SelectionException::CollapseToStartOfEmpty:
        return WebIDL::InvalidStateError::create("Selection.collapse_to_start() on empty range"_utf16);
    case SelectionException::CollapseToEndOfEmpty:
        return WebIDL::InvalidStateError::create("Selection.collapse_to_end() on empty range"_utf16);
    case SelectionException::ExtendEmpty:
        return WebIDL::InvalidStateError::create("Selection.extend() on empty range"_utf16);
    case SelectionException::AnchorOffsetOutOfRange:
        return WebIDL::IndexSizeError::create("Anchor offset points outside of the anchor node"_utf16);
    case SelectionException::FocusOffsetOutOfRange:
        return WebIDL::IndexSizeError::create("Focus offset points outside of the focus node"_utf16);
    case SelectionException::SelectAllChildrenDocumentType:
        return WebIDL::InvalidNodeTypeError::create("Selection.selectAllChildren() with DocumentType node"_utf16);
    case SelectionException::Range:
        return DOM::throw_range_exception(outcome.range_exception, outcome.argument);
    }
    VERIFY_NOT_REACHED();
}

GC::Ptr<DOM::Node> Selection::anchor_node() const { return node_from_abi(web_selection_anchor_node(this)); }
unsigned Selection::anchor_offset() const { return web_selection_anchor_offset(this); }
GC::Ptr<DOM::Node> Selection::focus_node() const { return node_from_abi(web_selection_focus_node(this)); }
unsigned Selection::focus_offset() const { return web_selection_focus_offset(this); }
bool Selection::is_collapsed() const { return web_selection_is_collapsed(this); }
void Selection::add_range(GC::Ref<DOM::Range> range) { web_selection_add_range(this, static_cast<GC::Cell*>(range.ptr())); }
void Selection::remove_all_ranges() { web_selection_remove_all_ranges(this); }
WebIDL::ExceptionOr<void> Selection::collapse(GC::Ptr<DOM::Node> node, unsigned offset) { return throw_selection_exception(web_selection_collapse(this, node ? to_abi(*node) : nullptr, offset)); }
WebIDL::ExceptionOr<void> Selection::collapse_to_start() { return throw_selection_exception(web_selection_collapse_to(this, true)); }
WebIDL::ExceptionOr<void> Selection::collapse_to_end() { return throw_selection_exception(web_selection_collapse_to(this, false)); }
WebIDL::ExceptionOr<void> Selection::extend(GC::Ref<DOM::Node> node, unsigned offset) { return throw_selection_exception(web_selection_extend(this, to_abi(*node), offset)); }
WebIDL::ExceptionOr<void> Selection::select_all_children(GC::Ref<DOM::Node> node) { return throw_selection_exception(web_selection_select_all_children(this, to_abi(*node))); }
bool Selection::contains_node(GC::Ref<DOM::Node> node, bool allow_partial_containment) const { return web_selection_contains_node(this, to_abi(*node), allow_partial_containment); }
Utf16String Selection::to_string() const { return Utf16String::adopt_raw(web_selection_to_string(this)); }
GC::Ptr<DOM::Range> Selection::range() const { return range_from_abi(web_selection_range(this)); }
GC::Ref<DOM::Document> Selection::document() const { return document_from_abi(web_selection_document(this)); }
TextAffinity Selection::focus_affinity() const { return static_cast<TextAffinity>(web_selection_focus_affinity(this)); }
void Selection::set_focus_affinity(TextAffinity affinity) { web_selection_set_focus_affinity(this, to_underlying(affinity)); }

WebIDL::ExceptionOr<void> Selection::set_base_and_extent(GC::Ref<DOM::Node> anchor_node, unsigned anchor_offset, GC::Ref<DOM::Node> focus_node, unsigned focus_offset)
{
    return throw_selection_exception(web_selection_set_base_and_extent(this, to_abi(*anchor_node), anchor_offset, to_abi(*focus_node), focus_offset));
}

Optional<CSSPixels> Selection::preferred_inline_coordinate() const
{
    i32 coordinate = 0;
    if (!web_selection_preferred_inline_coordinate(this, &coordinate))
        return {};
    return CSSPixels::from_raw(coordinate);
}

void Selection::set_preferred_inline_coordinate(Optional<CSSPixels> coordinate)
{
    web_selection_set_preferred_inline_coordinate(this, coordinate.has_value(), coordinate.has_value() ? coordinate->raw_value() : 0);
}

Optional<Utf16String> Selection::try_form_control_selected_text_for_stringifier() const
{
    return form_control_selected_text_for_stringifier(document());
}

GC::Ptr<DOM::Position> Selection::cursor_position() const
{
    auto range = this->range();
    if (!range || !is_collapsed())
        return nullptr;

    return DOM::Position::create(*range->start_container(), range->start_offset(), focus_affinity());
}

void Selection::move_offset_to_next_character(bool collapse_selection)
{
    SelectionModifier(*this).modify(collapse_selection ? DOM::RustFFI::SelectionAlteration::Move : DOM::RustFFI::SelectionAlteration::Extend, DOM::RustFFI::SelectionDirection::Forward, DOM::RustFFI::SelectionGranularity::Character);
}

void Selection::move_offset_to_previous_character(bool collapse_selection)
{
    SelectionModifier(*this).modify(collapse_selection ? DOM::RustFFI::SelectionAlteration::Move : DOM::RustFFI::SelectionAlteration::Extend, DOM::RustFFI::SelectionDirection::Backward, DOM::RustFFI::SelectionGranularity::Character);
}

void Selection::move_offset_to_next_word(bool collapse_selection)
{
    SelectionModifier(*this).modify(collapse_selection ? DOM::RustFFI::SelectionAlteration::Move : DOM::RustFFI::SelectionAlteration::Extend, DOM::RustFFI::SelectionDirection::Forward, DOM::RustFFI::SelectionGranularity::Word);
}

void Selection::move_offset_to_previous_word(bool collapse_selection)
{
    SelectionModifier(*this).modify(collapse_selection ? DOM::RustFFI::SelectionAlteration::Move : DOM::RustFFI::SelectionAlteration::Extend, DOM::RustFFI::SelectionDirection::Backward, DOM::RustFFI::SelectionGranularity::Word);
}

void Selection::move_offset_to_next_line(bool collapse_selection)
{
    SelectionModifier(*this).modify(collapse_selection ? DOM::RustFFI::SelectionAlteration::Move : DOM::RustFFI::SelectionAlteration::Extend, DOM::RustFFI::SelectionDirection::Forward, DOM::RustFFI::SelectionGranularity::Line);
}

void Selection::move_offset_to_previous_line(bool collapse_selection)
{
    SelectionModifier(*this).modify(collapse_selection ? DOM::RustFFI::SelectionAlteration::Move : DOM::RustFFI::SelectionAlteration::Extend, DOM::RustFFI::SelectionDirection::Backward, DOM::RustFFI::SelectionGranularity::Line);
}

void Selection::scroll_focus_into_view()
{
    auto focus = focus_node();
    if (!focus)
        return;

    auto document = this->document();
    Layout::ForcedReadScope read { *document };
    document->update_layout(DOM::UpdateLayoutReason::ScrollCursorIntoView);

    if (auto* text = as_if<DOM::Text>(*focus))
        Painting::scroll_text_offset_into_view(read, *text, focus_offset(), focus_affinity());
}

}
