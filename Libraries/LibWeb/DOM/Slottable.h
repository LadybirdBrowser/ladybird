/*
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <AK/Variant.h>
#include <LibGC/Ptr.h>
#include <LibGC/RootVector.h>
#include <LibJS/Heap/Cell.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::DOM {

// https://dom.spec.whatwg.org/#concept-slotable
using Slottable = Variant<GC::Ref<Element>, GC::Ref<Text>>;

// https://dom.spec.whatwg.org/#mixin-slotable
// OPTIMIZATION: Elements and Text nodes, the slottables, do not derive from this. They reach its steps through its
//               static functions, which take the slottable as a node, so that it adds no vtable pointer to them.
class WEB_API SlottableMixin {
public:
    static GC::Ptr<HTML::HTMLSlotElement> assigned_slot(Node& slottable);

    static void set_assigned_slot(Node& slottable, GC::Ptr<HTML::HTMLSlotElement> assigned_slot);

    static GC::Ptr<HTML::HTMLSlotElement> manual_slot_assignment(Node& slottable);
    static void set_manual_slot_assignment(Node& slottable, GC::Ptr<HTML::HTMLSlotElement> manual_slot_assignment);

    struct RareData {
        void visit_edges(JS::Cell::Visitor&);

        // https://dom.spec.whatwg.org/#slottable-manual-slot-assignment
        GC::Ptr<HTML::HTMLSlotElement> manual_slot_assignment;
    };

private:
    static RareData* slottable_rare_data(Node& slottable);
    static RareData& ensure_slottable_rare_data(Node& slottable);
};

// Defined in HTML/HTMLSlotElement.h.
inline GC::Ptr<HTML::HTMLSlotElement> assigned_slot_for_node(GC::Ref<Node>);

}
