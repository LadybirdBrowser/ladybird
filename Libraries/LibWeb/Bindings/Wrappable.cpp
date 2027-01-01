/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/WeakInlines.h>
#include <LibWeb/Bindings/Wrappable.h>

namespace Web::Bindings {

Wrappable::Wrappable() = default;

Wrappable::Wrappable(EmbedderTypeIdIsWritten tag)
    : GC::Cell(tag)
{
}

void Wrappable::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
}

}
