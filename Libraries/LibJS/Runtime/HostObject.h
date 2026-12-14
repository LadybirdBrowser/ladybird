/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibJS/Export.h>
#include <LibJS/HostObjectABI.h>
#include <LibJS/Runtime/Object.h>

namespace JS {

// An object whose internal methods come from a JSHostClass of kind JS_HOST_CLASS_OBJECT. It carries two cells for the
// embedder: the implementation object it wraps, at the fixed offset that direct getter functions read, and a companion
// cell with any other per-object state. LibJS/HostObjectABI.h fixes where the object keeps its class and both cells.
class JS_API HostObject : public Object {
public:
    static GC::Ref<HostObject> create(Realm&, JSHostClass const&, GC::Ptr<Object> prototype, GC::Ptr<GC::Cell> wrappable = {}, GC::Ptr<GC::Cell> host_data = {});
};

}
