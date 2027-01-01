/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/StdLibExtras.h>
#include <LibWeb/DOM/NodeClassesGenerated.h>

namespace Web::DOM {

// Each class of DOM nodes has a NodeClassId, which DOM/NodeClasses.json gives it: the file lists the classes as a tree,
// which libweb_rust's build script numbers in depth-first order, from 1 for DOM::Node. The classes that descend from a
// class have the ids right after its own, up to NodeClassTraits<T>::last_descendant, so whether a node is of a class T,
// or of a class that descends from it, is whether its class id is in T's range.
//
// A node keeps the id of the class it was constructed as in the header of its cell (see Bindings::Wrappable), where C++
// and libweb_rust (see Rust/src/dom/node_class.rs) read it. libweb_rust writes it before C++ constructs the node, so
// that it is valid throughout the construction. Of the classes the file lists, only Node, Document and Element are
// written by hand. The others are shells that only name the type, which Rust/build.rs generates.
// An event target that is no node has NodeClassId::NotANode.

template<typename T>
concept HasNodeClassId = requires { NodeClassTraits<T>::id; };

// Whether `id` is the id of T, or of a class that descends from T.
template<HasNodeClassId T>
constexpr bool node_class_id_is_a(NodeClassId id)
{
    constexpr auto first = to_underlying(NodeClassTraits<T>::id);
    constexpr auto last = to_underlying(NodeClassTraits<T>::last_descendant);
    // NB: The subtraction wraps for an id below T's, so that one comparison tells both bounds.
    return static_cast<u16>(to_underlying(id) - first) <= last - first;
}

}
