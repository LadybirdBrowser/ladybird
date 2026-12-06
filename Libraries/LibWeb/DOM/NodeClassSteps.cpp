/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Node.h>
#include <LibWeb/DOM/NodeClassHeadersGenerated.h>
#include <LibWeb/DOM/NodeClassId.h>
#include <LibWeb/HTML/AttributeNames.h>

namespace Web::DOM {

// Whether every name that T lists in own_attribute_change_step_names, if it does, see GC::CellConstructionHook in
// DOM/Node.h, is one that HTML/AttributeNames.h lists, so that a misspelled one fails to compile rather than leave out
// a name.
template<typename T>
static constexpr bool lists_only_html_attribute_names()
{
    if constexpr (requires { T::own_attribute_change_step_names; }) {
        constexpr auto names = T::own_attribute_change_step_names;
        for (size_t i = 0; i < names.size(); ++i) {
            bool is_html_attribute_name = false;
#define __ENUMERATE_HTML_ATTRIBUTE(name, attribute) \
    if (names.data()[i] == attribute##sv)           \
        is_html_attribute_name = true;
            ENUMERATE_HTML_ATTRIBUTES
#undef __ENUMERATE_HTML_ATTRIBUTE
            if (!is_html_attribute_name)
                return false;
        }
    }
    return true;
}

// Whether T lists neither the id nor the class attribute in own_attribute_change_step_names, if it does. libweb_rust
// takes a class that lists names to have no attribute change steps of its own for either, only those of every element,
// see has_own_cxx_attribute_change_steps() in Rust/src/dom/attributes.rs.
template<typename T>
static constexpr bool lists_neither_id_nor_class()
{
    if constexpr (requires { T::own_attribute_change_step_names; }) {
        constexpr auto names = T::own_attribute_change_step_names;
        for (size_t i = 0; i < names.size(); ++i) {
            if (names.data()[i] == "id"sv || names.data()[i] == "class"sv)
                return false;
        }
    }
    return true;
}

// Whether DOM/NodeClasses.json lists T under the class it derives from.
template<typename T>
static constexpr bool is_listed_under_its_base()
{
    if constexpr (IsSame<T, Node>)
        return NodeClassTraits<T>::parent == NodeClassId::NotANode;
    else
        return NodeClassTraits<T>::parent == NodeClassTraits<typename T::Base>::id;
}

static constexpr u16 tree_steps = RustFFI::NODE_CLASS_HAS_INSERTION_STEPS | RustFFI::NODE_CLASS_HAS_REMOVING_STEPS
    | RustFFI::NODE_CLASS_HAS_MOVING_STEPS | RustFFI::NODE_CLASS_HAS_POST_CONNECTION_STEPS;

// NB: Every class DOM/NodeClasses.json lists is checked here, including those no node is ever constructed as, and
//     GC::CellConstructionHook in DOM/Node.h checks that it lists every class a node is constructed as. libweb_rust
//     takes the tree steps of character data and doctypes to be those of every node, and creates the wrapper of a node
//     without asking it for an object of an interface implemented in Rust that owns it (see create_wrapper() in
//     Bindings/Rust/src/bindings/wrapper.rs).
#define __ENUMERATE_NODE_CLASS(T)                                                                                                                 \
    static_assert(is_listed_under_its_base<T>(), "DOM/NodeClasses.json must list each class of nodes under the class it derives from");           \
    static_assert(!(IsBaseOf<CharacterData, T> || IsBaseOf<DocumentType, T>) || !(GC::CellConstructionHook<T>::node_class_steps() & tree_steps)); \
    static_assert(lists_only_html_attribute_names<T>(), "A class can only list HTML attribute names as those its attribute change steps act on"); \
    static_assert(lists_neither_id_nor_class<T>(), "A class cannot list the id or class attribute as one its attribute change steps act on");     \
    static_assert(IsSame<decltype(&T::rust_interface_owner), decltype(&Bindings::Wrappable::rust_interface_owner)>, "A class of nodes cannot have a Rust interface owner");
ENUMERATE_NODE_CLASSES(__ENUMERATE_NODE_CLASS)
#undef __ENUMERATE_NODE_CLASS

static consteval Array<u16, node_class_id_count> compute_node_class_steps()
{
    Array<u16, node_class_id_count> steps {};
#define __ENUMERATE_NODE_CLASS(T) \
    steps[to_underlying(NodeClassTraits<T>::id)] = GC::CellConstructionHook<T>::node_class_steps();
    ENUMERATE_NODE_CLASSES(__ENUMERATE_NODE_CLASS)
#undef __ENUMERATE_NODE_CLASS
    return steps;
}

constinit Array<u16, node_class_id_count> const ladybird_dom_node_class_steps = compute_node_class_steps();

static consteval Array<u64, node_class_id_count> compute_node_class_attribute_change_name_masks()
{
    Array<u64, node_class_id_count> masks {};
#define __ENUMERATE_NODE_CLASS(T) \
    masks[to_underlying(NodeClassTraits<T>::id)] = GC::CellConstructionHook<T>::attribute_change_name_mask();
    ENUMERATE_NODE_CLASSES(__ENUMERATE_NODE_CLASS)
#undef __ENUMERATE_NODE_CLASS
    return masks;
}

// The subtree name filter bits of the local names that the attribute change steps of each class of nodes act on, by
// class id, which libweb_rust reads (see Rust/src/dom/node_class.rs). See GC::CellConstructionHook in DOM/Node.h.
extern "C" WEB_API Array<u64, node_class_id_count> const ladybird_dom_node_class_attribute_change_name_masks;
constinit Array<u64, node_class_id_count> const ladybird_dom_node_class_attribute_change_name_masks = compute_node_class_attribute_change_name_masks();

}
