/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/Page/PointerLockResponse.h>
#include <LibWebCommon/PixelUnits.h>

// The pointer lock state and the steps of the Pointer Lock API live in Rust, see
// Libraries/LibWeb/Bindings/Rust/src/pointer_lock/. These are the entry points of the C++ code that hears of the
// chrome's answers, and of the input and tree changes that the state follows.
//
// NB: The chrome decides who holds the pointer. A page asks it for the lock, and enters the pointer lock state once it
//     grants it. The chrome takes the lock away as the user lets go of the pointer, and hears of each lock that the
//     page ends itself.
namespace Web::PointerLock {

// https://w3c.github.io/pointerlock/#dfn-pointer-lock-target
GC::Ptr<DOM::Element> pointer_lock_target(Page const&);

// https://w3c.github.io/pointerlock/#dfn-exit-pointer-lock, with the user agent's pointer-lock target, as the page
// closes. A pending lock request is forgotten.
WEB_API void release_pointer_lock(Page&);

// The chrome answered the page's lock request.
WEB_API void handle_lock_request_response(Page&, PointerLockResponse);

// The chrome took the page's pointer lock away, as the user let go of the pointer.
WEB_API void lose_pointer_lock(Page&);

// Pointer lock must be exited if the pointer-lock target becomes disconnected.
void removing_steps(DOM::Element&);
void unloading_cleanup_steps(DOM::Document&);

// When pointer lock is enabled clientX, clientY, screenX, and screenY must hold constant values as if the pointer did not
// move at all once pointer lock was entered.
struct LockedPointer {
    GC::Ref<DOM::Element> target;
    CSSPixelPoint screen_position;
    // The position in the viewport of the target's document.
    CSSPixelPoint visual_viewport_position;
};
Optional<LockedPointer> locked_pointer(Page const&);

}
