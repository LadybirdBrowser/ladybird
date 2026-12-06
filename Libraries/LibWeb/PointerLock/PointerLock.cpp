/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Page/EventHandler.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/PointerLock/PointerLock.h>

namespace Web::PointerLock {

extern "C" {

DOM::Element* web_rust_pointer_lock_target(u64 page_id);
void web_rust_pointer_lock_release(u64 page_id);
void web_rust_pointer_lock_handle_response(u64 page_id, u8 response);
void web_rust_pointer_lock_lost(u64 page_id);
void web_rust_pointer_lock_removing_steps(u64 page_id);
void web_rust_pointer_lock_unloading_cleanup_steps(u64 page_id, DOM::Document*);
DOM::Element* web_rust_pointer_lock_locked_pointer(u64 page_id, double* screen_x, double* screen_y, double* visual_viewport_x, double* visual_viewport_y);

u64 web_pointer_lock_page_id(DOM::Document*);
void web_pointer_lock_mouse_position(DOM::Document*, double* visual_viewport_x, double* visual_viewport_y, double* screen_x, double* screen_y);
void web_pointer_lock_request(DOM::Document*, bool has_transient_activation);
void web_pointer_lock_release(DOM::Document*, bool released_by_document);
void web_pointer_lock_did_lock(DOM::Document*);
void web_pointer_lock_did_unlock(DOM::Document*);

// The hooks that the Rust steps call.

u64 web_pointer_lock_page_id(DOM::Document* document)
{
    return document->page().client().id().value();
}

void web_pointer_lock_mouse_position(DOM::Document* document, double* visual_viewport_x, double* visual_viewport_y, double* screen_x, double* screen_y)
{
    auto navigable = document->navigable();
    VERIFY(navigable);
    auto position = navigable->event_handler().last_known_mouse_position();
    // NB: Every navigable hears of the screen position, but the root of the process hears of each move.
    auto screen_position = navigable->local_root()->event_handler().last_known_mouse_position().screen_position;
    *visual_viewport_x = position.visual_viewport_position.x().to_double();
    *visual_viewport_y = position.visual_viewport_position.y().to_double();
    *screen_x = screen_position.x().to_double();
    *screen_y = screen_position.y().to_double();
}

void web_pointer_lock_request(DOM::Document* document, bool has_transient_activation)
{
    document->page().client().page_did_request_pointer_lock(document->id(), has_transient_activation);
}

void web_pointer_lock_release(DOM::Document* document, bool released_by_document)
{
    // NB: A document that lost its navigable still tells of the end of its lock, so the chrome lets go of the pointer.
    document->page().client().page_did_release_pointer_lock(released_by_document);
}

void web_pointer_lock_did_lock(DOM::Document* document)
{
    document->page().did_lock_pointer(*document);
}

void web_pointer_lock_did_unlock(DOM::Document* document)
{
    document->page().did_unlock_pointer(*document);
}
}

static u64 page_id_of(Page const& page)
{
    return page.client().id().value();
}

GC::Ptr<DOM::Element> pointer_lock_target(Page const& page)
{
    return web_rust_pointer_lock_target(page_id_of(page));
}

void release_pointer_lock(Page& page)
{
    web_rust_pointer_lock_release(page_id_of(page));
}

void handle_lock_request_response(Page& page, PointerLockResponse response)
{
    web_rust_pointer_lock_handle_response(page_id_of(page), to_underlying(response));
}

// NB: The activation that the user gave before taking the lock away does not lock the pointer again.
void lose_pointer_lock(Page& page)
{
    if (auto locked = locked_pointer(page); locked.has_value()) {
        if (auto window = locked->target->document().window())
            window->consume_user_activation();
    }
    web_rust_pointer_lock_lost(page_id_of(page));
}

void removing_steps(DOM::Element& element)
{
    web_rust_pointer_lock_removing_steps(page_id_of(element.document().page()));
}

void unloading_cleanup_steps(DOM::Document& document)
{
    web_rust_pointer_lock_unloading_cleanup_steps(page_id_of(document.page()), &document);
}

Optional<LockedPointer> locked_pointer(Page const& page)
{
    double screen_x = 0;
    double screen_y = 0;
    double visual_viewport_x = 0;
    double visual_viewport_y = 0;
    auto* target = web_rust_pointer_lock_locked_pointer(page_id_of(page), &screen_x, &screen_y, &visual_viewport_x, &visual_viewport_y);
    if (!target)
        return {};
    return LockedPointer { *target, { screen_x, screen_y }, { visual_viewport_x, visual_viewport_y } };
}

}
