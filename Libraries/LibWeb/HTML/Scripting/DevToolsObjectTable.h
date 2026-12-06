/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <AK/JsonValue.h>
#include <AK/Vector.h>
#include <LibGC/Cell.h>
#include <LibGC/Root.h>
#include <LibJS/HostObjectABI.h>
#include <LibWeb/Export.h>
#include <LibWebCommon/WebView/Debugger.h>

namespace Web::HTML {

// The objects that DevTools refers to by ID, along with the previews it shows of them. The objects stay for as long as
// DevTools may ask about them: The table either roots them, or leaves them for its owner to visit.
// NB: The Rust bindings serialize the values, which are given as JS values of the embedding ABI, and the previews, in
//     Bindings/Rust/src/html/devtools_object_table.rs.
class WEB_API DevToolsObjectTable {
public:
    enum class RootObjects : u8 {
        No,
        Yes,
    };

    explicit DevToolsObjectTable(RootObjects root_objects)
        : m_root_objects(root_objects)
    {
    }

    WebView::DebuggerValue serialize_value(JSValue);
    JsonValue serialize_value_as_grip(JSValue);
    ErrorOr<WebView::DebuggerObjectProperties> properties_for_object(u64 object_id);
    bool contains(u64 object_id) const { return m_objects.contains(object_id); }
    void clear();
    void visit_edges(GC::Cell::Visitor&);

    // NB: The arguments of a console.table() message, given the data that the console made of the table.
    Vector<JsonValue> serialize_console_table_arguments(JSValue table_data);

    // NB: For the Rust bindings, which name the objects they serialize by ID.
    u64 id_for_object(GC::Cell&);

private:
    RootObjects m_root_objects { RootObjects::No };
    HashMap<u64, GC::Ref<GC::Cell>> m_objects;
    HashMap<GC::Ptr<GC::Cell>, u64> m_object_ids;
    Vector<GC::Root<GC::Cell>> m_roots;
};

}
