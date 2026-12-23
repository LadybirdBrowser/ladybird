/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/SubtreeInsertionScope.h>
#include <LibWeb/HTML/HTMLFieldSetElement.h>
#include <LibWeb/HTML/HTMLFormElement.h>

namespace Web::DOM {

SubtreeInsertionScope::SubtreeInsertionScope(Node& parent)
    : m_parent(parent)
    , m_document(parent.document())
    , m_dom_tree_version_of_ancestors_of_parent(parent.dom_tree_version())
{
}

void SubtreeInsertionScope::enter(Node& node)
{
    m_node = node;
    m_enclosing_scope = m_document->subtree_insertion_scope();
    m_document->set_subtree_insertion_scope({}, this);
}

void SubtreeInsertionScope::leave()
{
    VERIFY(m_document->subtree_insertion_scope() == this);
    m_document->set_subtree_insertion_scope({}, m_enclosing_scope);
    m_enclosing_scope = nullptr;
}

// NB: The insertion steps can run script, such as that of the post-connection steps of an insertion they make, which
//     can move the parent. What the scope found of the parent's ancestors holds only as long as the parent's tree has
//     not changed since, which every move of the parent changes the DOM tree version of.
void SubtreeInsertionScope::forget_ancestors_of_parent_if_tree_changed()
{
    auto dom_tree_version = m_parent->dom_tree_version();
    if (dom_tree_version == m_dom_tree_version_of_ancestors_of_parent)
        return;
    m_dom_tree_version_of_ancestors_of_parent = dom_tree_version;
    m_inclusive_fieldset_ancestors_of_parent.clear();
    m_has_collected_inclusive_fieldset_ancestors_of_parent = false;
    m_nearest_inclusive_form_ancestor_of_parent = nullptr;
    m_has_found_nearest_inclusive_form_ancestor_of_parent = false;
}

ReadonlySpan<GC::Ref<Element>> SubtreeInsertionScope::inclusive_fieldset_ancestors_of_parent()
{
    forget_ancestors_of_parent_if_tree_changed();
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

Element* SubtreeInsertionScope::nearest_inclusive_form_ancestor_of_parent()
{
    forget_ancestors_of_parent_if_tree_changed();
    if (!m_has_found_nearest_inclusive_form_ancestor_of_parent) {
        m_has_found_nearest_inclusive_form_ancestor_of_parent = true;
        // NB: Like the parent the walk starts at, the form is held by a scope that lives on the stack.
        for (GC::Ptr<Node> node = m_parent; node; node = node->parent()) {
            if (auto* form = as_if<HTML::HTMLFormElement>(*node)) {
                m_nearest_inclusive_form_ancestor_of_parent = form;
                break;
            }
        }
    }
    return m_nearest_inclusive_form_ancestor_of_parent.ptr();
}

Node* RustFFI::web_dom_subtree_insertion_parent(Node* document)
{
    auto* scope = as<Document>(*document).subtree_insertion_scope();
    return scope ? &scope->parent() : nullptr;
}

Node* RustFFI::web_dom_nearest_inclusive_form_ancestor_of_subtree_insertion_parent(Node* document)
{
    return as<Document>(*document).subtree_insertion_scope()->nearest_inclusive_form_ancestor_of_parent();
}

bool RustFFI::web_dom_subtree_is_outside_forms_and_fieldsets(Node const* subtree_root)
{
    auto* scope = subtree_root->document().subtree_insertion_scope();
    if (!scope || subtree_root->parent() != &scope->parent())
        return false;
    return !scope->nearest_inclusive_form_ancestor_of_parent() && scope->inclusive_fieldset_ancestors_of_parent().is_empty();
}

}
