/*
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>

// The hooks that the Rust implementation of ResizeObserver, in Bindings/Rust/src/resize_observer, calls for what it
// reads from the event loop, and for the cells that documents and elements hold for it.

namespace Web::ResizeObserver {

extern "C" {
// Called by Bindings/Rust/src/resize_observer.
u64 web_resize_observer_first_rendering_update_to_gather(DOM::Document*);
}

u64 web_resize_observer_first_rendering_update_to_gather(DOM::Document* document)
{
    return HTML::main_thread_event_loop().first_rendering_update_to_observe_targets_of(*document);
}

}
