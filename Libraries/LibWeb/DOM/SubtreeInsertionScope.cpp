/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/SubtreeInsertionScope.h>
#include <LibWeb/HTML/HTMLFieldSetElement.h>

namespace Web::DOM {

SubtreeInsertionScope::SubtreeInsertionScope(Node& parent, Node& node)
    : m_parent(parent)
    , m_node(node)
    , m_document(parent.document())
    , m_enclosing_scope(m_document->subtree_insertion_scope())
{
    m_document->set_subtree_insertion_scope({}, this);
}

SubtreeInsertionScope::~SubtreeInsertionScope()
{
    m_document->set_subtree_insertion_scope({}, m_enclosing_scope);
}

ReadonlySpan<GC::Ref<Element>> SubtreeInsertionScope::inclusive_fieldset_ancestors_of_parent()
{
    if (!m_has_collected_inclusive_fieldset_ancestors_of_parent) {
        m_has_collected_inclusive_fieldset_ancestors_of_parent = true;
        // NB: Most parents have no fieldset ancestor, so the list is rooted only once it has one.
        for (GC::Ptr<Element> element = as_if<Element>(*m_parent); element; element = element->parent_element()) {
            if (!is<HTML::HTMLFieldSetElement>(*element))
                continue;
            if (!m_inclusive_fieldset_ancestors_of_parent.has_value())
                m_inclusive_fieldset_ancestors_of_parent.emplace();
            m_inclusive_fieldset_ancestors_of_parent->append(*element);
        }
    }
    if (!m_inclusive_fieldset_ancestors_of_parent.has_value())
        return {};
    return *m_inclusive_fieldset_ancestors_of_parent;
}

}
