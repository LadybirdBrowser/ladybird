/*
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Math.h>
#include <LibWeb/CSS/Zoom.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/RenderingStats.h>
#include <LibWeb/Painting/BoxViews.h>

// The hooks that the Rust implementation of ResizeObserver, in Bindings/Rust/src/resize_observer, calls for what it
// reads from layout and the event loop, and for the cells that documents and elements hold for it.

namespace Web::ResizeObserver {

// Bindings::ResizeObserverBoxOptions, as ResizeObserverBoxOptions in resize_observer.rs numbers it.
enum class ObservedBox : u8 {
    BorderBox,
    ContentBox,
    DevicePixelContentBox,
};

// RawSize in resize_observation.rs.
struct RawSize {
    double inline_size { 0 };
    double block_size { 0 };
};

// EntryGeometry in resize_observer_entry.rs.
struct EntryGeometry {
    RawSize border_box_size;
    RawSize content_box_size;
    RawSize device_pixel_content_box_size;
    double content_rect_x { 0 };
    double content_rect_y { 0 };
    double content_rect_width { 0 };
    double content_rect_height { 0 };
};

extern "C" {
// Called by Bindings/Rust/src/resize_observer.
void web_resize_observer_compute_box_size(DOM::Element*, u8 observed_box, RawSize*);
void web_resize_observer_entry_geometry(Layout::BegunRead const*, DOM::Element*, EntryGeometry*);
u64 web_resize_observer_first_rendering_update_to_gather(DOM::Document*);
void web_resize_observer_request_rendering_update(DOM::Document*);
GC::ForeignCell* web_dom_document_resize_observers(DOM::Document*);
void web_dom_document_set_resize_observers(DOM::Document*, GC::ForeignCell*);
GC::ForeignCell* web_dom_element_resize_observer_registrations(DOM::Element*);
void web_dom_element_set_resize_observer_registrations(DOM::Element*, GC::ForeignCell*);
}

// https://drafts.csswg.org/resize-observer-1/#calculate-box-size
static RawSize compute_box_size(DOM::Element& target, ObservedBox observed_box)
{
    Layout::ForcedReadScope read { target.document() };
    RawSize size;

    // FIXME: If target is an SVGGraphicsElement that does not have an associated CSS layout box:
    // Otherwise:
    // NB: Layout was up to date when observations were gathered, but a previous
    //     observer's callback may have invalidated it before we get here.
    //     This matches the behavior of all major browsers.
    auto const* layout_node = target.unsafe_layout_node(read);
    // INTEROP: Non-replaced inline boxes have no content area to observe, so they are reported with a size of 0x0.
    if (layout_node && !layout_node->is_inline_node() && Painting::has_committed_box(*layout_node)) {
        double width = 0;
        double height = 0;
        // https://drafts.csswg.org/css-viewport/#zoom-om
        // All other APIs related to element geometries must return unscaled lengths (except as detailed below).
        // NB: The device pixel content box is measured in device pixels, so it stays scaled.
        auto const zoom = CSS::effective_zoom(*layout_node);
        switch (observed_box) {
        // -> If observedBox is "border-box"
        case ObservedBox::BorderBox:
            // 1. Set computedSize's inlineSize attribute to target's border area inline length.
            // 2. Set computedSize's blockSize attribute to target's border area block length.
            width = CSS::unscaled(Painting::border_box_width(*layout_node).to_double(), zoom);
            height = CSS::unscaled(Painting::border_box_height(*layout_node).to_double(), zoom);
            break;
        // -> If observedBox is "content-box"
        case ObservedBox::ContentBox:
            // 1. Set computedSize's inlineSize attribute to target's content area inline length.
            // 2. Set computedSize's blockSize attribute to target's content area block length.
            width = CSS::unscaled(Painting::content_width(*layout_node).to_double(), zoom);
            height = CSS::unscaled(Painting::content_height(*layout_node).to_double(), zoom);
            break;
        // -> If observedBox is "device-pixel-content-box"
        case ObservedBox::DevicePixelContentBox: {
            // 1. Set computedSize's inlineSize attribute to target's content area inline length, in integral device
            //    pixels.
            // 2. Set computedSize's blockSize attribute to target's content area block length, in integral device
            //    pixels.
            auto device_pixel_ratio = target.document().window()->device_pixel_ratio();
            width = AK::round(Painting::content_width(*layout_node).to_double() * device_pixel_ratio);
            height = AK::round(Painting::content_height(*layout_node).to_double() * device_pixel_ratio);
            break;
        }
        }

        // NB: The inline and block lengths follow the writing mode of the target.
        if (layout_node->writing_mode() == CSS::WritingMode::HorizontalTb) {
            size.inline_size = width;
            size.block_size = height;
        } else {
            size.inline_size = height;
            size.block_size = width;
        }
    }

    return size;
}

void web_resize_observer_compute_box_size(DOM::Element* target, u8 observed_box, RawSize* size)
{
    *size = compute_box_size(*target, static_cast<ObservedBox>(observed_box));
}

// https://drafts.csswg.org/resize-observer-1/#create-and-populate-resizeobserverentry-h
void web_resize_observer_entry_geometry(Layout::BegunRead const* read, DOM::Element* target, EntryGeometry* geometry)
{
    // 3. Set this.borderBoxSize slot to result of calculating box size given target and observedBox of "border-box".
    geometry->border_box_size = compute_box_size(*target, ObservedBox::BorderBox);

    // 4. Set this.contentBoxSize slot to result of calculating box size given target and observedBox of "content-box".
    geometry->content_box_size = compute_box_size(*target, ObservedBox::ContentBox);

    // 5. Set this.devicePixelContentBoxSize slot to result of calculating box size given target and observedBox of "device-pixel-content-box".
    geometry->device_pixel_content_box_size = compute_box_size(*target, ObservedBox::DevicePixelContentBox);

    // 6. Set this.contentRect to logical this.contentBoxSize given target and observedBox of "content-box".
    // NB: The contentRect is in physical coordinates, so the logical sizes are mapped back to a width and a height.
    double x = 0;
    double y = 0;
    double width = geometry->content_box_size.inline_size;
    double height = geometry->content_box_size.block_size;

    // NB: Layout was up to date when observations were gathered, but a previous
    //     observer's callback may have invalidated it before we get here.
    //     This matches the behavior of all major browsers.
    auto const* layout_node = target->unsafe_layout_node(*read);
    if (layout_node && layout_node->writing_mode() != CSS::WritingMode::HorizontalTb)
        swap(width, height);

    // 7. If target is not an SVG element or target is an SVG element with an associated CSS layout box do these steps:
    if (!target->is_svg_element() && layout_node && !layout_node->is_inline_node() && Painting::has_committed_box(*layout_node)) {
        auto box_model = Painting::box_model(*layout_node);
        // NB: The padding is unscaled, as the sizes are.
        //     https://drafts.csswg.org/css-viewport/#zoom-om
        auto const zoom = CSS::effective_zoom(*layout_node);
        // Set this.contentRect.top to target.padding top.
        y = CSS::unscaled(box_model.padding.top.to_double(), zoom);
        // Set this.contentRect.left to target.padding left.
        x = CSS::unscaled(box_model.padding.left.to_double(), zoom);
    } else if (target->is_svg_element() && layout_node && Painting::has_committed_box(*layout_node)) {
        // 8. If target is an SVG element without an associated CSS layout box do these steps:
        // Set this.contentRect.top and this.contentRect.left to 0.
        // NOTE: This is already done by the default constructor.
    }
    geometry->content_rect_x = x;
    geometry->content_rect_y = y;
    geometry->content_rect_width = width;
    geometry->content_rect_height = height;
}

u64 web_resize_observer_first_rendering_update_to_gather(DOM::Document* document)
{
    return HTML::main_thread_event_loop().first_rendering_update_to_gather_resize_observations_of(*document);
}

void web_resize_observer_request_rendering_update(DOM::Document* document)
{
    set_rendering_pending(*document, RenderingPendingReason::NeedsRenderingUpdate, 1);
    document->page().client().request_frame();
}

GC::ForeignCell* web_dom_document_resize_observers(DOM::Document* document)
{
    return document->resize_observers().ptr();
}

void web_dom_document_set_resize_observers(DOM::Document* document, GC::ForeignCell* resize_observers)
{
    document->set_resize_observers(*resize_observers);
}

GC::ForeignCell* web_dom_element_resize_observer_registrations(DOM::Element* element)
{
    return element->resize_observer_registrations().ptr();
}

void web_dom_element_set_resize_observer_registrations(DOM::Element* element, GC::ForeignCell* registrations)
{
    element->set_resize_observer_registrations(*registrations);
}

}
