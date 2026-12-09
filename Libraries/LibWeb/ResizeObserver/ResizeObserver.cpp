/*
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/RenderingStats.h>

// The hooks that the Rust implementation of ResizeObserver, in Bindings/Rust/src/resize_observer, calls for what it
// reads from the event loop, and for the cells that documents and elements hold for it.

namespace Web::ResizeObserver {

extern "C" {
// Called by Bindings/Rust/src/resize_observer.
u64 web_resize_observer_first_rendering_update_to_gather(DOM::Document*);
void web_resize_observer_request_rendering_update(DOM::Document*);
GC::ForeignCell* web_dom_document_resize_observers(DOM::Document*);
void web_dom_document_set_resize_observers(DOM::Document*, GC::ForeignCell*);
GC::ForeignCell* web_dom_element_resize_observer_registrations(DOM::Element*);
void web_dom_element_set_resize_observer_registrations(DOM::Element*, GC::ForeignCell*);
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
