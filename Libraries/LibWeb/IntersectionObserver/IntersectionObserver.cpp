/*
 * Copyright (c) 2021, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Animations/RustFFI.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/IntersectionObserver/IntersectionObserver.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/RenderingStats.h>

// The hooks of the Rust implementation of IntersectionObserver, in Bindings/Rust/src/intersection_observer, for what
// the observers read from CSS, layout and the event loop.

namespace Web::IntersectionObserver {

extern "C" {
// Called by Bindings/Rust/src/intersection_observer.
void web_intersection_observer_did_observe(DOM::Document* document, DOM::Element* target);
u64 web_intersection_observer_first_rendering_update(DOM::Document*);
void web_intersection_observer_observe_layout_in_flight(DOM::Document*);
}

void web_intersection_observer_did_observe(DOM::Document* document, DOM::Element* target)
{
    Animations::RustFFI::animations_flush_throttled_animation_style_update_for_node(target);
    if (!document)
        return;
    set_rendering_pending(*document, RenderingPendingReason::NeedsRenderingUpdate, 1);
    document->page().client().request_frame();
}

u64 web_intersection_observer_first_rendering_update(DOM::Document* document)
{
    if (!document)
        return 0;
    return HTML::main_thread_event_loop().first_rendering_update_to_observe_intersections_of(*document);
}

void web_intersection_observer_observe_layout_in_flight(DOM::Document* document)
{
    if (document)
        HTML::main_thread_event_loop().observe_intersections_in_layout_in_flight_of(*document);
}

DOM::Node* intersection_observation_facts(DOM::Node* node, DOM::Node* observer_document, DOM::RustFFI::IntersectionObservationFacts* facts)
{
    auto& document = as<DOM::Document>(*node);
    auto navigable = document.navigable();
    facts->has_navigable = navigable != nullptr;
    facts->is_rendered = document.has_committed_viewport_box();
    facts->has_paint_state = document.has_paint_state();
    facts->layout_is_up_to_date = document.layout_is_up_to_date();
    facts->is_same_origin_with_observer_document = observer_document && document.origin().is_same_origin(as<DOM::Document>(*observer_document).origin());
    if (facts->is_rendered)
        facts->device_pixels_per_css_pixel = document.page().client().device_pixels_per_css_pixel();
    auto viewport_size = document.viewport_rect().size();
    facts->viewport_width = viewport_size.width().raw_value();
    facts->viewport_height = viewport_size.height().raw_value();
    if (!navigable)
        return nullptr;
    if (auto intersection = navigable->viewport_intersection(); intersection.has_value()) {
        facts->has_viewport_intersection = true;
        facts->viewport_intersection_x = intersection->x().raw_value();
        facts->viewport_intersection_y = intersection->y().raw_value();
        facts->viewport_intersection_width = intersection->width().raw_value();
        facts->viewport_intersection_height = intersection->height().raw_value();
    }
    return navigable->local_root()->active_document().ptr();
}

}
