/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>
#include <LibCore/Export.h>

extern "C" {
// Returns a number that no other call in the process returns, and never zero. More than one library of a process can
// hold a copy of a Rust crate, with statics of its own, so a crate can't keep this count itself.
CORE_API u64 ladybird_core_process_next_unique_id();
}
