/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Cell.h>
#include <LibWeb/Animations/RustFFI.h>
#include <LibWeb/Forward.h>

namespace Web::Animations {

// Visits a GC cell an animation record names, as a holder of the record the GC traces does.
void visit_host_cell(void* visitor, void* cell, RustFFI::HostCellKind);

}
