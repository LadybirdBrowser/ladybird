/*
 * Copyright (c) 2025, Psychpsyo <psychpsyo@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/CSS/StyleValues/RustStyleValueHandle.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/NavigableContainer.h>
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

void web_dom_document_ensure_dynamic_view_transition_style_sheet(DOM::Document*);
void web_dom_document_set_rendering_suppression_for_view_transitions(DOM::Document*, bool);
void web_view_transition_document_request_rendering_update(DOM::Document*);
void web_view_transition_document_set_captured_classes(DOM::Document*, FlatPtr const* names, FlatPtr const* classes, size_t count);
void web_view_transition_update_layout_for_capture(DOM::Document*);
void web_view_transition_update_layout_for_pseudo_element_styles(DOM::Document*);
void web_view_transition_snapshot_containing_block_size(HTML::LocalNavigable*, ViewTransitionSize*);
bool web_view_transition_element_is_rendered(DOM::Element*);
bool web_view_transition_element_has_more_than_one_box_fragment(DOM::Element*);
bool web_view_transition_element_document_scoped_view_transition_name(DOM::Element*, FlatPtr* name);
void web_view_transition_element_view_transition_classes(DOM::Element*, void* classes, void (*append)(void*, FlatPtr));
void web_view_transition_element_capture_image(DOM::Element*, bool is_document_element, void* capture);
DOM::Element* web_view_transition_element_flat_tree_parent_element(DOM::Element*);
}

void web_dom_document_ensure_dynamic_view_transition_style_sheet(DOM::Document* document)
{
    document->ensure_dynamic_view_transition_style_sheet();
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
    using StyleValueData = CSS::StyleValueFFI::StyleValueData;
    auto append_class = [&](StyleValueData const& class_name) {
        if (class_name.tag == StyleValueData::Tag::CustomIdent)
            append(classes, CSS::css_string_from_rust(&class_name.custom_ident.custom_ident).into_raw());
    };
    if (value->tag != StyleValueData::Tag::ValueList) {
        append_class(*value);
        return;
    }
    auto const& class_names = value->value_list.values;
    for (size_t i = 0; i < class_names.length(); ++i)
        append_class(*static_cast<StyleValueData const*>(class_names.pointer[i].pointer));
}

// `capture` is a ViewTransitionCapture, of LibWeb/Rust/src/painting/view_transition_image.rs.
void web_view_transition_element_capture_image(DOM::Element* element, bool is_document_element, void* capture)
{
    auto& document = element->document();
    // Only a frame of the compositor draws what the compositor contexts of nested frames show, so an image of an
    // element holds an image of each frame inside it.
    // FIXME: This leaves out the frames that other processes show. Only the compositor can draw those, into an image
    //        that this process cannot read.
    for (auto& child_navigable : document.navigable()->child_navigables()) {
        auto container = child_navigable->container();
        auto child_document = child_navigable->active_document();
        if (!container || !child_document || !child_navigable->has_compositor_context())
            continue;
        auto* child_document_element = child_document->document_element();
        if (!child_document_element)
            continue;
        // NB: The element paints the content slotted into the shadow trees inside it too.
        DOM::Element const* ancestor = container.ptr();
        while (ancestor && ancestor != element)
            ancestor = ancestor->flat_tree_parent_element();
        if (!ancestor)
            continue;
        child_document->update_layout(DOM::UpdateLayoutReason::ViewTransitionCapture);
        auto* frame_capture = Layout::RustFFI::view_transition_capture_add_frame(capture, child_navigable->compositor_context().id().value());
        web_view_transition_element_capture_image(child_document_element, true, frame_capture);
    }
    document.capture_view_transition_image(*element, is_document_element, capture);
}

DOM::Element* web_view_transition_element_flat_tree_parent_element(DOM::Element* element)
{
    return element->flat_tree_parent_element();
}

}
