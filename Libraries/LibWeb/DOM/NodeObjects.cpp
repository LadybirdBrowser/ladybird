/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>

namespace Web::DOM {

// NB: Rust/build.rs generates the other classes that DOM/NodeClasses.json lists from it.
static_assert(NodeClassTraits<Document>::parent == NodeClassTraits<Document::Base>::id);
static_assert(NodeClassTraits<Element>::parent == NodeClassTraits<Element::Base>::id);

// What C++ does for the nodes, whose objects libweb_rust defines (see Rust/src/dom/node_objects.rs): it says what their
// vtable pointers are, and visits, forgets and destroys the payload of a document.
struct RustNodeObjectHooks {
    static void visit_document_edges(Node const* document, GCVisitor* visitor)
    {
        const_cast<Document&>(static_cast<Document const&>(*document)).visit_edges(*reinterpret_cast<GC::Cell::Visitor*>(visitor));
    }

    static void finalize_document(Node const* document)
    {
        HTML::main_thread_event_loop().unregister_document(const_cast<Document&>(static_cast<Document const&>(*document)));
    }

    static void destroy_document(Node const* document)
    {
        const_cast<Node&>(*document).~Node();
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
            .visit_document_edges = visit_document_edges,
            .finalize_document = finalize_document,
            .destroy_document = destroy_document,
        };
    }
};

void register_rust_node_object_hooks()
{
    static RustFFI::NodeObjectHooks const hooks = RustNodeObjectHooks::make();
    RustFFI::rust_dom_register_node_objects(&hooks);
}

}
