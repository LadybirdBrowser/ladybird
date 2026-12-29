/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/ElementLayout.h>
#include <LibWeb/DOM/NodeClassHeadersGenerated.h>

namespace Web::DOM {

// Whether DOM/NodeClasses.json lists T under the class it derives from.
template<typename T>
static constexpr bool is_listed_under_its_base()
{
    if constexpr (IsSame<T, Node>)
        return NodeClassTraits<T>::parent == NodeClassId::NotANode;
    else
        return NodeClassTraits<T>::parent == NodeClassTraits<typename T::Base>::id;
}

// NB: Every class DOM/NodeClasses.json lists is checked here, including those no node is ever constructed as, and
//     GC::CellConstructionHook in DOM/Node.h checks that it lists every class a node is constructed as.
#define __ENUMERATE_NODE_CLASS(T) \
    static_assert(is_listed_under_its_base<T>(), "DOM/NodeClasses.json must list each class of nodes under the class it derives from");
ENUMERATE_NODE_CLASSES(__ENUMERATE_NODE_CLASS)
#undef __ENUMERATE_NODE_CLASS

// The C++ half of the nodes whose objects libweb_rust defines (see Rust/src/dom/node_objects.rs): the vtable pointers
// of their classes, and what C++ does with the members it keeps in the opaque slots of their prefixes.
struct RustNodeObjectHooks {
    static void visit_slot_edges(Node const* node, GCVisitor* visitor)
    {
        const_cast<Node&>(*node).visit_cxx_slot_edges(*reinterpret_cast<GC::Cell::Visitor*>(visitor));
    }

    // NB: libweb_rust calls this for a node of these classes only while it has a node directory slot, which is all
    //     that Node::finalize() frees, so none of them may override finalize().
    template<typename T>
    static constexpr bool keeps_node_finalize = IsSame<decltype(&T::finalize), decltype(&Node::finalize)>;
    static_assert(keeps_node_finalize<Text> && keeps_node_finalize<CDATASection> && keeps_node_finalize<Comment> && keeps_node_finalize<ProcessingInstruction> && keeps_node_finalize<DocumentType> && keeps_node_finalize<Attr> && keeps_node_finalize<DocumentFragment> && keeps_node_finalize<ShadowRoot>);
    static void finalize(Node const* node)
    {
        const_cast<Node&>(*node).finalize();
    }

    static size_t external_memory_size(Node const* node)
    {
        return node->external_memory_size();
    }

    // NB: The destructors of Node and of the classes it derives from destroy the members in the slots, and leave the
    //     fields Rust defines in their prefixes, which are trivially destructible, as they are.
    static_assert(IsTriviallyDestructible<RustFFI::NodeCore> && IsTriviallyDestructible<RustFFI::EventTargetCore> && IsTriviallyDestructible<NodeClassId>);
    // NB: This calls the destructor of a complete Node, which only exists for a class that is not abstract. Clang
    //     emits a trap in its place for an abstract class, and only where it does not make the destructor an alias of
    //     the one for a base class subobject, as on macOS.
    static_assert(!__is_abstract(Node));
    static void destroy_slots(Node const* node)
    {
        const_cast<Node&>(*node).Node::~Node();
    }

    static void visit_edges(Node const* node, GCVisitor* visitor)
    {
        const_cast<Node&>(*node).visit_edges(*reinterpret_cast<GC::Cell::Visitor*>(visitor));
    }

    // NB: libweb_rust releases what the cores of the node's prefixes hold first, and leaves each of them as the
    //     destructors of their classes take it to be.
    static void destroy(Node const* node)
    {
        const_cast<Node&>(*node).~Node();
    }

    // A probe of the class T, which holds nothing that needs destroying, and so is never destroyed.
    template<typename T>
    static T const& probe()
    {
        alignas(T) static u8 storage[sizeof(T)];
        return *new (storage) T(VtableProbe {});
    }

    // The vtable pointer of the object or base class subobject at address, which C++ writes at its start.
    static void const* vtable_pointer_at(void const* address)
    {
        void const* vtable_pointer = nullptr;
        __builtin_memcpy(&vtable_pointer, address, sizeof(vtable_pointer));
        return vtable_pointer;
    }

    // NB: The generated classes leave out what Rust lays out after their base class.
    static_assert(sizeof(CDATASection) == sizeof(Text) && sizeof(Comment) == sizeof(CharacterData) && sizeof(ProcessingInstruction) == sizeof(CharacterData) && sizeof(DocumentType) == sizeof(Node) && sizeof(Attr) == sizeof(Node) && sizeof(CharacterData) == sizeof(Node) && sizeof(ParentNode) == sizeof(Node) && sizeof(DocumentFragment) == sizeof(ParentNode) && sizeof(ShadowRoot) == sizeof(ParentNode));

    static RustFFI::NodeObjectHooks make()
    {
        return {
            .text_vtable = vtable_pointer_at(&probe<Text>()),
            .cdata_section_vtable = vtable_pointer_at(&probe<CDATASection>()),
            .comment_vtable = vtable_pointer_at(&probe<Comment>()),
            .processing_instruction_vtable = vtable_pointer_at(&probe<ProcessingInstruction>()),
            .document_type_vtable = vtable_pointer_at(&probe<DocumentType>()),
            .attr_vtable = vtable_pointer_at(&probe<Attr>()),
            .document_fragment_vtable = vtable_pointer_at(&probe<DocumentFragment>()),
            .shadow_root_vtable = vtable_pointer_at(&probe<ShadowRoot>()),
            .visit_slot_edges = visit_slot_edges,
            .finalize = finalize,
            .external_memory_size = external_memory_size,
            .destroy_slots = destroy_slots,
            .visit_edges = visit_edges,
            .destroy = destroy,
        };
    }
};

// The layout class of the class T of nodes: the class whose behavior the object libweb_rust lays out for a node of T
// stands for, which is T itself for a class whose objects libweb_rust defines whole, and the layout class of an element
// (see DOM/ElementLayout.h). A document is a ParentNode with a payload.
template<typename T>
struct NodeLayout {
    using Class = T;
};

template<typename T>
requires(IsBaseOf<Element, T>)
struct NodeLayout<T> {
    using Class = typename ElementLayout<T>::Class;
};

template<typename T>
requires(IsBaseOf<Document, T>)
struct NodeLayout<T> {
    using Class = ParentNode;
};

// What libweb_rust needs to know of the class T of nodes (see NodeClassFacts in Rust/src/dom/node_class.rs).
template<typename T>
static constexpr RustFFI::NodeClassFacts facts_of()
{
    using Layout = typename NodeLayout<T>::Class;
    u32 flags = 0;
    if constexpr (!IsSame<T, Layout>) {
        if constexpr (!GC::CellConstructionHook<T>::template adds_nothing_to<Layout>())
            flags = GC::CellConstructionHook<T>::template payload_flags<Layout>();
    }
    return { .cell_size = static_cast<u32>(sizeof(T)), .flags = flags };
}

// NB: An element of a class has a payload exactly where web_dom_construct_element_payload() constructs one.
#define __ENUMERATE_RUST_OWNED_ELEMENT_CLASS(T) \
    static_assert(((facts_of<T>().flags & RustFFI::NODE_OBJECT_HAS_PAYLOAD) != 0) == element_class_has_payload<T>);
ENUMERATE_RUST_OWNED_ELEMENT_CLASSES(__ENUMERATE_RUST_OWNED_ELEMENT_CLASS)
#undef __ENUMERATE_RUST_OWNED_ELEMENT_CLASS

// The facts of each class of nodes, by class id, which libweb_rust reads as it registers the classes.
static consteval Array<RustFFI::NodeClassFacts, node_class_id_count> compute_node_class_facts()
{
    Array<RustFFI::NodeClassFacts, node_class_id_count> facts {};
#define __ENUMERATE_NODE_CLASS(T) \
    facts[to_underlying(NodeClassTraits<T>::id)] = facts_of<T>();
    ENUMERATE_NODE_CLASSES(__ENUMERATE_NODE_CLASS)
#undef __ENUMERATE_NODE_CLASS
    return facts;
}

extern "C" WEB_API Array<RustFFI::NodeClassFacts, node_class_id_count> const ladybird_dom_node_class_facts;
constinit Array<RustFFI::NodeClassFacts, node_class_id_count> const ladybird_dom_node_class_facts = compute_node_class_facts();

static RustFFI::NodeObjectHooks const s_rust_node_object_hooks = RustNodeObjectHooks::make();

static struct RustObjectHooksRegistration {
    RustObjectHooksRegistration()
    {
        RustFFI::rust_dom_register_node_objects(&s_rust_node_object_hooks);
        register_rust_element_object_hooks();
    }
} s_rust_object_hooks_registration;

}
