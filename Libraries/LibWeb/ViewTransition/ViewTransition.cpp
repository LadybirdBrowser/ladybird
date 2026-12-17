/*
 * Copyright (c) 2025, Psychpsyo <psychpsyo@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/CSS/StyleValues/StyleValueList.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/RenderingStats.h>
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
void web_dom_document_set_dynamic_view_transition_style_sheet_rules(DOM::Document*, FlatPtr rules);
void web_dom_document_set_rendering_suppression_for_view_transitions(DOM::Document*, bool);
void web_view_transition_document_request_rendering_update(DOM::Document*);
void web_view_transition_document_set_captured_classes(DOM::Document*, FlatPtr const* names, FlatPtr const* classes, size_t count);
void web_view_transition_update_layout_for_capture(DOM::Document*);
void web_view_transition_update_layout_for_pseudo_element_styles(DOM::Document*);
void web_view_transition_snapshot_containing_block_size(HTML::LocalNavigable*, ViewTransitionSize*);
bool web_view_transition_element_is_rendered(DOM::Element*);
bool web_view_transition_element_has_more_than_one_box_fragment(DOM::Element*);
void web_view_transition_element_border_box_size(DOM::Element*, ViewTransitionSize*);
bool web_view_transition_element_document_scoped_view_transition_name(DOM::Element*, FlatPtr* name);
void web_view_transition_element_view_transition_classes(DOM::Element*, void* classes, void (*append)(void*, FlatPtr));
bool web_view_transition_element_skips_its_contents(DOM::Element*);
DOM::Element* web_view_transition_element_flat_tree_parent_element(DOM::Element*);
void web_view_transition_element_set_captured_in_a_view_transition(DOM::Element*, bool);
void web_view_transition_element_computed_values(DOM::Element*, FlatPtr* values);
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

// Takes over the text of the rules.
void web_dom_document_set_dynamic_view_transition_style_sheet_rules(DOM::Document* document, FlatPtr rules)
{
    document->dynamic_view_transition_style_sheet()->replace_rules(Utf16String::adopt_raw(rules));
}

void web_dom_document_set_rendering_suppression_for_view_transitions(DOM::Document* document, bool value)
{
    document->set_rendering_suppression_for_view_transitions(value);
}

void web_view_transition_document_request_rendering_update(DOM::Document* document)
{
    set_rendering_pending(*document, RenderingPendingReason::NeedsRenderingUpdate, 1);
    document->page().client().request_frame_for(*document);
}

// Takes the raw identities of fly strings, which it does not consume: each of `classes` is a class of the captured
// element whose view transition name is at the same index of `names`.
void web_view_transition_document_set_captured_classes(DOM::Document* document, FlatPtr const* names, FlatPtr const* classes, size_t count)
{
    auto& style_engine = document->style_computer().style_engine();
    Vector<CSS::StyleAtomID> name_atoms;
    Vector<CSS::StyleAtomID> class_atoms;
    name_atoms.ensure_capacity(count);
    class_atoms.ensure_capacity(count);
    for (size_t i = 0; i < count; ++i) {
        name_atoms.unchecked_append(style_engine.intern_atom(Utf16FlyString::from_raw(names[i])));
        class_atoms.unchecked_append(style_engine.intern_atom(Utf16FlyString::from_raw(classes[i])));
    }
    auto* document_element = document->document_element();
    style_engine.set_view_transition_classes(document_element ? document_element->style_node_id() : CSS::StyleNodeID {}, name_atoms, class_atoms);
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

// Hands over each class of the computed value of view-transition-class for the element to append.
void web_view_transition_element_view_transition_classes(DOM::Element* element, void* classes, void (*append)(void*, FlatPtr))
{
    auto style = element->computed_style();
    if (!style)
        return;
    auto value = style->computed_style_value(CSS::PropertyID::ViewTransitionClass);
    if (!value)
        return;
    auto append_class = [&](NonnullRefPtr<CSS::StyleValue const> const& class_name) {
        if (class_name->is_custom_ident())
            append(classes, CSS::string_from_style_value(class_name).into_raw());
    };
    if (!value->is_value_list()) {
        append_class(value.release_nonnull());
        return;
    }
    for (auto const& class_name : value->as_value_list().values())
        append_class(class_name);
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

// Hands over the serializations of the computed values for the element of writing-mode, direction, text-orientation,
// mix-blend-mode, backdrop-filter and color-scheme, in that order.
void web_view_transition_element_computed_values(DOM::Element* element, FlatPtr* values)
{
    static constexpr Array properties {
        CSS::PropertyID::WritingMode,
        CSS::PropertyID::Direction,
        CSS::PropertyID::TextOrientation,
        CSS::PropertyID::MixBlendMode,
        CSS::PropertyID::BackdropFilter,
        CSS::PropertyID::ColorScheme,
    };
    auto style = element->computed_style();
    VERIFY(style);
    for (size_t i = 0; i < properties.size(); ++i) {
        auto value = style->computed_style_value(properties[i]);
        VERIFY(value);
        values[i] = Utf16String::from_utf8(value->to_string(CSS::SerializationMode::Normal)).into_raw();
    }
}

}
