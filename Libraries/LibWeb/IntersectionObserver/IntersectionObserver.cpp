/*
 * Copyright (c) 2021, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/IntersectionObserver/IntersectionObserver.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/RenderingStats.h>
#include <LibWeb/WebIDL/CallbackType.h>

// The C++ side of the Rust implementation of IntersectionObserver, in Bindings/Rust/src/intersection_observer: what the
// observers that a document creates for itself are asked, and the hooks for what the observers read from CSS, layout
// and the event loop, and for the cells that documents and elements hold for them.

namespace Web::IntersectionObserver {

extern "C" {
// Defined in Bindings/Rust/src/intersection_observer.
void* web_intersection_observer_create_internal(void* document, void* callback, size_t root_margin, size_t scroll_margin);
void web_intersection_observer_observe(void* observer, void* target);
void web_intersection_observer_unobserve(void* observer, void* target);
bool web_intersection_observer_target_is_intersecting(void* observer, void* target);
void* web_intersection_observer_create_lazy_load_callback(DOM::Document&, HTML::EnvironmentSettingsObject&);

// Called by Bindings/Rust/src/intersection_observer.
void web_dom_document_process_lazy_load_intersection_observer_entry(DOM::Document*, DOM::Element*, bool is_intersecting);
DOM::Document* web_intersection_observer_implicit_root_document(DOM::Document* associated_document);
void web_intersection_observer_did_observe(DOM::Document* document, DOM::Element* target);
HTML::EnvironmentSettingsObject* web_intersection_observer_document_settings_object(DOM::Document*);
GC::ForeignCell* web_dom_document_intersection_observers(DOM::Document*);
void web_dom_document_set_intersection_observers(DOM::Document*, GC::ForeignCell*);
GC::ForeignCell* web_dom_element_intersection_observer_registrations(DOM::Element*);
void web_dom_element_set_intersection_observer_registrations(DOM::Element*, GC::ForeignCell*);
}

GC::Ref<IntersectionObserver> IntersectionObserver::create_internal(DOM::Document& document, GC::Ref<WebIDL::CallbackType> callback, Utf16String root_margin, Utf16String scroll_margin)
{
    auto* observer = web_intersection_observer_create_internal(static_cast<GC::Cell*>(&document), callback.ptr(), move(root_margin).into_raw(), move(scroll_margin).into_raw());
    return GC::Ref { *static_cast<IntersectionObserver*>(observer) };
}

void IntersectionObserver::observe(DOM::Element& target)
{
    web_intersection_observer_observe(this, static_cast<GC::Cell*>(&target));
}

void IntersectionObserver::unobserve(DOM::Element& target)
{
    web_intersection_observer_unobserve(this, static_cast<GC::Cell*>(&target));
}

bool IntersectionObserver::target_is_intersecting(DOM::Element& target) const
{
    return web_intersection_observer_target_is_intersecting(const_cast<IntersectionObserver*>(this), static_cast<GC::Cell*>(&target));
}

GC::Ref<WebIDL::CallbackType> create_lazy_load_intersection_observer_callback(DOM::Document& document)
{
    return *static_cast<WebIDL::CallbackType*>(web_intersection_observer_create_lazy_load_callback(document, document.relevant_settings_object()));
}

void web_dom_document_process_lazy_load_intersection_observer_entry(DOM::Document* document, DOM::Element* target, bool is_intersecting)
{
    document->process_lazy_load_intersection_observer_entry(*target, is_intersecting);
}

DOM::Document* web_intersection_observer_implicit_root_document(DOM::Document* associated_document)
{
    // The implicit root is the top-level browsing context's document.
    // A window whose browsing context is gone (a removed iframe's) has no top-level browsing context either, so its own
    // document stands in.
    GC::Ptr<DOM::Document> implicit_root_document = associated_document;
    if (auto navigable = associated_document->navigable())
        implicit_root_document = navigable->local_root()->active_document();
    VERIFY(implicit_root_document);
    return implicit_root_document.ptr();
}

void web_intersection_observer_did_observe(DOM::Document* document, DOM::Element* target)
{
    target->document().flush_throttled_animation_style_update_for_node(*target);
    if (!document)
        return;
    set_rendering_pending(*document, RenderingPendingReason::NeedsRenderingUpdate, 1);
    document->page().client().request_frame();
}

HTML::EnvironmentSettingsObject* web_intersection_observer_document_settings_object(DOM::Document* document)
{
    auto window = document->window();
    if (!window)
        return nullptr;
    return &HTML::relevant_settings_object(*window);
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

GC::ForeignCell* web_dom_document_intersection_observers(DOM::Document* document)
{
    return document->intersection_observers().ptr();
}

void web_dom_document_set_intersection_observers(DOM::Document* document, GC::ForeignCell* intersection_observers)
{
    document->set_intersection_observers(*intersection_observers);
}

GC::ForeignCell* web_dom_element_intersection_observer_registrations(DOM::Element* element)
{
    return element->intersection_observer_registrations().ptr();
}

void web_dom_element_set_intersection_observer_registrations(DOM::Element* element, GC::ForeignCell* registrations)
{
    element->set_intersection_observer_registrations(*registrations);
}

}
