/*
 * Copyright (c) 2025, Psychpsyo <psychpsyo@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/NavigableContainer.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/RenderingStats.h>

namespace Web::ViewTransition {

extern "C" {
// Called by Bindings/Rust/src/view_transition.
struct ViewTransitionSize {
    double width;
    double height;
};

void web_dom_document_set_rendering_suppression_for_view_transitions(DOM::Document*, bool);
void web_view_transition_document_request_rendering_update(DOM::Document*);
void web_view_transition_snapshot_containing_block_size(HTML::LocalNavigable*, ViewTransitionSize*);
void web_view_transition_element_capture_image(DOM::Element*, bool is_document_element, void* capture);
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

void web_view_transition_snapshot_containing_block_size(HTML::LocalNavigable* navigable, ViewTransitionSize* size)
{
    auto snapshot_containing_block_size = navigable->snapshot_containing_block_size();
    *size = { snapshot_containing_block_size.width().to_double(), snapshot_containing_block_size.height().to_double() };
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

}
