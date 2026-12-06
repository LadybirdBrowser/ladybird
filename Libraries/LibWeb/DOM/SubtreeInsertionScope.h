/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Noncopyable.h>
#include <AK/Optional.h>
#include <AK/Vector.h>
#include <LibGC/Ptr.h>
#include <LibGC/RootVector.h>
#include <LibWeb/Forward.h>

namespace Web::DOM {

class SubtreeInsertionScope {
    AK_MAKE_NONCOPYABLE(SubtreeInsertionScope);
    AK_MAKE_NONMOVABLE(SubtreeInsertionScope);

public:
    // A scope for the subtrees that join the parent's children in one insertion, which serves the insertion steps of
    // each of them in turn, between enter() and leave().
    explicit SubtreeInsertionScope(Node& parent);

    // The scope serves the insertion steps of the subtree whose root is the node until leave().
    void enter(Node& node);
    void leave();

    Node& parent() const { return m_parent; }
    // The root of the subtree that has joined the parent's children.
    Node& node() const { return *m_node; }
    ReadonlySpan<GC::Ref<Element>> inclusive_fieldset_ancestors_of_parent();
    // The nearest inclusive ancestor of the parent that is a form element, if it has one.
    Element* nearest_inclusive_form_ancestor_of_parent();

private:
    void forget_ancestors_of_parent_if_tree_changed();

    GC::Ref<Node> m_parent;
    GC::Ptr<Node> m_node;
    GC::Ref<Document> m_document;
    SubtreeInsertionScope* m_enclosing_scope { nullptr };
    Optional<GC::RootVector<GC::Ref<Element>>> m_inclusive_fieldset_ancestors_of_parent;
    bool m_has_collected_inclusive_fieldset_ancestors_of_parent { false };
    GC::Ptr<Element> m_nearest_inclusive_form_ancestor_of_parent;
    bool m_has_found_nearest_inclusive_form_ancestor_of_parent { false };
    u64 m_dom_tree_version_of_ancestors_of_parent { 0 };
};

}
