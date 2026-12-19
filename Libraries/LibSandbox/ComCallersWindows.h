/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <LibSandbox/Policy.h>

namespace Sandbox {

// COM only lets a process call an object of another process that the other one admits, and by default a process
// admits no process of less integrity than its own, which every helper is. This admits the helpers of the policy, and
// no other helper, to the objects that this process hands out, such as a capture item, which only a process of medium
// integrity may make. That has COM admit every other process of the user of low integrity as well, as COM cannot tell
// such a process from a helper by what the user is allowed, though such a process still has to be handed an object of
// this process to call it.
//
// COM decides who a process admits once for the whole process, so this has to be called before anything in the process
// uses COM. It puts the calling thread in the multithreaded apartment, whose calls COM serves on threads of its own.
ErrorOr<void> admit_helpers_to_com_objects_of_this_process(Policy const&);

}
