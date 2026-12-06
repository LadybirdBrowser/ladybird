/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>

namespace Web {

// The answer of the chrome to a page that asks for the pointer lock,
// https://w3c.github.io/pointerlock/#dom-element-requestpointerlock.
enum class PointerLockResponse : u8 {
    Granted,
    // The page has no transient activation, and the document did not release its own last lock.
    DeniedWithoutActivation,
    // The document is sandboxed from locking the pointer.
    DeniedAsSandboxed,
    // A document that another page hosts has the pointer lock.
    DeniedAsLockedByAnotherDocument,
    Denied,
};

}
