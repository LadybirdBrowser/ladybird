/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>

namespace Web::DOM {

// NB: Rust/build.rs generates the other classes that DOM/NodeClasses.json lists from it.
static_assert(NodeClassTraits<Document>::parent == NodeClassTraits<Document::Base>::id);
static_assert(NodeClassTraits<Element>::parent == NodeClassTraits<Element::Base>::id);

// What C++ does for the nodes, whose objects libweb_rust defines (see Rust/src/dom/node_objects.rs), with the members
// it keeps in the opaque slots of their prefixes, and in the payload of a document.
struct RustNodeObjectHooks {
    static void visit_slot_edges(Node const* node, GCVisitor* visitor)
    {
        const_cast<Node&>(*node).visit_cxx_slot_edges(*reinterpret_cast<GC::Cell::Visitor*>(visitor));
    }

    static void visit_edges(Node const* node, GCVisitor* visitor)
    {
        const_cast<Node&>(*node).visit_edges(*reinterpret_cast<GC::Cell::Visitor*>(visitor));
    }

    static void finalize(Node const* node)
    {
        const_cast<Node&>(*node).finalize();
    }

    static size_t external_memory_size(Node const* node)
    {
        return node->external_memory_size();
    }

    // NB: libweb_rust releases what the cores of the node's prefixes hold first, and leaves each of them as the
    //     destructors of their classes take it to be.
    static_assert(IsTriviallyDestructible<RustFFI::NodeCore> && IsTriviallyDestructible<RustFFI::EventTargetCore> && IsTriviallyDestructible<NodeClassId>);
    static void destroy(Node const* node)
    {
        const_cast<Node&>(*node).~Node();
    }

    // The vtable pointer that C++ writes at the start of an object of T. The object it is read from holds nothing that
    // needs destroying, and so is never destroyed.
    template<typename T>
    static void const* vtable_pointer_of()
    {
        alignas(T) static u8 storage[sizeof(T)];
        void const* object = new (storage) T(RustMadePrefix {});
        void const* vtable_pointer = nullptr;
        __builtin_memcpy(&vtable_pointer, object, sizeof(vtable_pointer));
        return vtable_pointer;
    }

    static RustFFI::NodeObjectHooks make()
    {
        return {
            .node_vtable = vtable_pointer_of<Node>(),
            .element_vtable = vtable_pointer_of<Element>(),
            .document_size = sizeof(Document),
            .visit_slot_edges = visit_slot_edges,
            .visit_edges = visit_edges,
            .finalize = finalize,
            .external_memory_size = external_memory_size,
            .destroy = destroy,
        };
    }
};

static RustFFI::NodeObjectHooks const s_rust_node_object_hooks = RustNodeObjectHooks::make();

static struct RustObjectHooksRegistration {
    RustObjectHooksRegistration() { RustFFI::rust_dom_register_node_objects(&s_rust_node_object_hooks); }
} s_rust_object_hooks_registration;

}
