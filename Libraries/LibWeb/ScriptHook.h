/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

namespace Web {

// A function in a table of hooks that can run script, or update style or layout. Rust has a type of its own for these.
template<typename Function>
using ScriptHook = Function;

}
