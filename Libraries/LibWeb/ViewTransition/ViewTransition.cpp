/*
 * Copyright (c) 2025, Psychpsyo <psychpsyo@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Painting/BoxViews.h>

namespace Web::ViewTransition {

extern "C" {
// Called by Bindings/Rust/src/view_transition.
struct ViewTransitionSize {
    double width;
    double height;
};

GC::ForeignCell* web_dom_document_view_transitions(DOM::Document*);
void web_dom_document_set_view_transitions(DOM::Document*, GC::ForeignCell*);
void web_dom_document_ensure_dynamic_view_transition_style_sheet(DOM::Document*);
CSS::CSSStyleSheet* web_dom_document_dynamic_view_transition_style_sheet(DOM::Document*);
void web_dom_document_set_rendering_suppression_for_view_transitions(DOM::Document*, bool);
void web_view_transition_update_layout_for_capture(DOM::Document*);
void web_view_transition_update_layout_for_pseudo_element_styles(DOM::Document*);
void web_view_transition_snapshot_containing_block_size(HTML::LocalNavigable*, ViewTransitionSize*);
bool web_view_transition_element_is_rendered(DOM::Element*);
bool web_view_transition_element_has_more_than_one_box_fragment(DOM::Element*);
void web_view_transition_element_border_box_size(DOM::Element*, ViewTransitionSize*);
bool web_view_transition_element_document_scoped_view_transition_name(DOM::Element*, FlatPtr* name);
bool web_view_transition_element_skips_its_contents(DOM::Element*);
DOM::Element* web_view_transition_element_flat_tree_parent_element(DOM::Element*);
void web_view_transition_element_set_captured_in_a_view_transition(DOM::Element*, bool);
}

GC::ForeignCell* web_dom_document_view_transitions(DOM::Document* document)
{
    return document->view_transitions().ptr();
}

void web_dom_document_set_view_transitions(DOM::Document* document, GC::ForeignCell* view_transitions)
{
    document->set_view_transitions(*view_transitions);
}

void web_dom_document_ensure_dynamic_view_transition_style_sheet(DOM::Document* document)
{
    document->ensure_dynamic_view_transition_style_sheet();
}

CSS::CSSStyleSheet* web_dom_document_dynamic_view_transition_style_sheet(DOM::Document* document)
{
    return &document->dynamic_view_transition_style_sheet()->cssom_sheet();
}

void web_dom_document_set_rendering_suppression_for_view_transitions(DOM::Document* document, bool value)
{
    document->set_rendering_suppression_for_view_transitions(value);
}

void web_view_transition_update_layout_for_capture(DOM::Document* document)
{
    document->update_layout(DOM::UpdateLayoutReason::ViewTransitionCapture);
}

void web_view_transition_update_layout_for_pseudo_element_styles(DOM::Document* document)
{
    document->update_layout(DOM::UpdateLayoutReason::ViewTransitionPseudoElementStyles);
}

void web_view_transition_snapshot_containing_block_size(HTML::LocalNavigable* navigable, ViewTransitionSize* size)
{
    auto snapshot_containing_block_size = navigable->snapshot_containing_block_size();
    *size = { snapshot_containing_block_size.width().to_double(), snapshot_containing_block_size.height().to_double() };
}

bool web_view_transition_element_is_rendered(DOM::Element* element)
{
    Layout::ForcedReadScope read { element->document() };
    return !element->not_rendered(read);
}

bool web_view_transition_element_has_more_than_one_box_fragment(DOM::Element* element)
{
    Layout::ForcedReadScope read { element->document() };
    auto const* layout_node = element->layout_node(read);
    return layout_node && Painting::has_committed_box(*layout_node) && Layout::RustFFI::layout_script_paintable_box_fragment_count(layout_node->document_host(), Layout::Node::slot_id(layout_node)) > 1;
}

void web_view_transition_element_border_box_size(DOM::Element* element, ViewTransitionSize* size)
{
    Layout::ForcedReadScope read { element->document() };
    auto const* layout_node = element->layout_node(read);
    VERIFY(layout_node && Painting::has_committed_box(*layout_node));
    auto border_box = Painting::absolute_border_box_rect(*layout_node);
    *size = { border_box.width().to_double(), border_box.height().to_double() };
}

// Hands over the name, if the element has one.
bool web_view_transition_element_document_scoped_view_transition_name(DOM::Element* element, FlatPtr* name)
{
    auto view_transition_name = element->document_scoped_view_transition_name();
    if (!view_transition_name.has_value())
        return false;
    *name = view_transition_name.release_value().into_raw();
    return true;
}

bool web_view_transition_element_skips_its_contents(DOM::Element* element)
{
    return element->skips_its_contents();
}

DOM::Element* web_view_transition_element_flat_tree_parent_element(DOM::Element* element)
{
    return element->flat_tree_parent_element();
}

void web_view_transition_element_set_captured_in_a_view_transition(DOM::Element* element, bool value)
{
    element->set_captured_in_a_view_transition(value);
}

}
