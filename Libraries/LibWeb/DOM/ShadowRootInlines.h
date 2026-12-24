/*
 * Copyright (c) 2020, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

// NB: The shell ShadowRoot.h, which Rust/build.rs generates, ends by including this.

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/RustFFI.h>

namespace Web::DOM {

inline RustFFI::ShadowRootCore& shadow_root_core(ShadowRoot& shadow_root)
{
    return reinterpret_cast<RustFFI::ShadowRootPrefix&>(shadow_root).core;
}

inline RustFFI::ShadowRootCore const& shadow_root_core(ShadowRoot const& shadow_root)
{
    return reinterpret_cast<RustFFI::ShadowRootPrefix const&>(shadow_root).core;
}

inline bool is_closed(ShadowRoot const& shadow_root)
{
    return reinterpret_cast<RustFFI::NodePrefix const&>(shadow_root).core.flags & RustFFI::NODE_IS_CLOSED_SHADOW_ROOT;
}

inline bool is_user_agent_internal(ShadowRoot const& shadow_root)
{
    return shadow_root_core(shadow_root).flags & RustFFI::SHADOW_ROOT_IS_USER_AGENT_INTERNAL;
}

// https://dom.spec.whatwg.org/#concept-shadow-including-tree-order
// In shadow-including tree order is shadow-including preorder, depth-first traversal of a node tree.
// Shadow-including preorder, depth-first traversal of a node tree tree is preorder, depth-first traversal
// of tree, with for each shadow host encountered in tree, shadow-including preorder, depth-first traversal
// of that element’s shadow root’s node tree just after it is encountered.

// https://dom.spec.whatwg.org/#concept-shadow-including-descendant
// An object A is a shadow-including descendant of an object B, if A is a descendant of B, or A’s root is a
// shadow root and A’s root’s host is a shadow-including inclusive descendant of B.

// https://dom.spec.whatwg.org/#concept-shadow-including-inclusive-descendant
// A shadow-including inclusive descendant is an object or one of its shadow-including descendants.

template<typename Callback>
inline TraversalDecision Node::for_each_shadow_including_inclusive_descendant(Callback callback)
{
    auto decision = callback(*this);
    if (decision == TraversalDecision::Break)
        return TraversalDecision::Break;
    if (decision == TraversalDecision::SkipChildrenAndContinue)
        return TraversalDecision::Continue;

    if (this->for_each_shadow_including_descendant(callback) == TraversalDecision::Break)
        return TraversalDecision::Break;

    return TraversalDecision::Continue;
}

template<typename Callback>
inline TraversalDecision Node::for_each_shadow_including_descendant(Callback callback)
{
    if (is_element()) {
        if (auto shadow_root = static_cast<Element*>(this)->shadow_root()) {
            if (shadow_root->for_each_shadow_including_inclusive_descendant(callback) == TraversalDecision::Break)
                return TraversalDecision::Break;
        }
    }

    for (auto* child = first_child(); child; child = child->next_sibling()) {
        if (child->for_each_shadow_including_inclusive_descendant(callback) == TraversalDecision::Break)
            return TraversalDecision::Break;
    }

    return TraversalDecision::Continue;
}

}
