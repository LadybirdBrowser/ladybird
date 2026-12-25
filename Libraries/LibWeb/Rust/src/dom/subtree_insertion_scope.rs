/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the insertion steps of the subtrees that join one connected parent in one insertion share.

use super::node_class::NodeClassId;
use super::node_ref::NodeRef;
use super::tree_version::dom_tree_version;
use std::cell::Cell;

unsafe extern "C" {
    fn web_dom_content_blocker_has_cosmetic_rules() -> bool;
}

/// A scope for the subtrees that join the children of a connected parent in one insertion, which serves the insertion
/// steps of each of them in turn, see serve(). It lives on the stack, as what it finds of the parent's ancestors does.
pub(super) struct SubtreeInsertionScope {
    parent: NodeRef,
    document: NodeRef,
    /// The scope that served `document` as this one began to serve it, or null.
    enclosing_scope: Cell<*const SubtreeInsertionScope>,
    /// Whether the content blocker has cosmetic rules, which is read once for all of the subtrees.
    pub(super) content_blocker_has_cosmetic_rules: bool,
    dom_tree_version_of_ancestors_of_parent: Cell<u64>,
    /// The nearest inclusive ancestor of the parent that is a form element, once it was asked for.
    nearest_inclusive_form_ancestor_of_parent: Cell<Option<Option<NodeRef>>>,
    /// The nearest inclusive ancestor of the parent that is a fieldset element, once it was asked for.
    nearest_inclusive_fieldset_ancestor_of_parent: Cell<Option<Option<NodeRef>>>,
}

impl SubtreeInsertionScope {
    pub(super) fn new(parent: NodeRef) -> Self {
        Self {
            parent,
            document: parent.document(),
            enclosing_scope: Cell::new(core::ptr::null()),
            // SAFETY: The function takes nothing, and only reads the content blocker.
            content_blocker_has_cosmetic_rules: unsafe { web_dom_content_blocker_has_cosmetic_rules() },
            dom_tree_version_of_ancestors_of_parent: Cell::new(dom_tree_version(parent)),
            nearest_inclusive_form_ancestor_of_parent: Cell::new(None),
            nearest_inclusive_fieldset_ancestor_of_parent: Cell::new(None),
        }
    }

    pub(super) fn parent(&self) -> NodeRef {
        self.parent
    }

    /// Runs `insertion_steps`, those of one subtree that has joined the parent's children, while the document has this
    /// as its scope.
    pub(super) fn serve(&self, insertion_steps: impl FnOnce()) {
        let current_scope = &self.document.document_core().subtree_insertion_scope().0;
        self.enclosing_scope.set(current_scope.replace(self));
        insertion_steps();
        assert!(core::ptr::eq(current_scope.replace(self.enclosing_scope.get()), self));
    }

    // NB: The insertion steps can run script, such as that of the post-connection steps of an insertion they make, which
    //     can move the parent. What the scope found of the parent's ancestors holds only as long as the parent's tree
    //     has not changed since, which every move of the parent changes the DOM tree version of.
    fn forget_ancestors_of_parent_if_tree_changed(&self) {
        let dom_tree_version = dom_tree_version(self.parent);
        if self.dom_tree_version_of_ancestors_of_parent.replace(dom_tree_version) != dom_tree_version {
            self.nearest_inclusive_form_ancestor_of_parent.set(None);
            self.nearest_inclusive_fieldset_ancestor_of_parent.set(None);
        }
    }

    fn nearest_inclusive_ancestor_of_parent(
        &self,
        found: &Cell<Option<Option<NodeRef>>>,
        class: NodeClassId,
    ) -> Option<NodeRef> {
        self.forget_ancestors_of_parent_if_tree_changed();
        if let Some(ancestor) = found.get() {
            return ancestor;
        }
        let ancestor = core::iter::once(self.parent)
            .chain(self.parent.ancestors())
            .find(|ancestor| ancestor.class_id().is_a(class));
        found.set(Some(ancestor));
        ancestor
    }

    fn nearest_inclusive_form_ancestor_of_parent(&self) -> Option<NodeRef> {
        self.nearest_inclusive_ancestor_of_parent(
            &self.nearest_inclusive_form_ancestor_of_parent,
            NodeClassId::HTMLFormElement,
        )
    }

    fn nearest_inclusive_fieldset_ancestor_of_parent(&self) -> Option<NodeRef> {
        self.nearest_inclusive_ancestor_of_parent(
            &self.nearest_inclusive_fieldset_ancestor_of_parent,
            NodeClassId::HTMLFieldSetElement,
        )
    }
}

/// A field that holds the scope that serves the insertion steps running in a document, or null.
#[repr(transparent)]
pub struct SubtreeInsertionScopeField(Cell<*const SubtreeInsertionScope>);

super::trace::fields_without_cells!(SubtreeInsertionScopeField);

impl SubtreeInsertionScopeField {
    pub(super) const fn null() -> Self {
        Self(Cell::new(core::ptr::null()))
    }

    fn get(&self) -> Option<&SubtreeInsertionScope> {
        // SAFETY: serve() has the field hold a scope only while that scope is borrowed.
        unsafe { self.0.get().as_ref() }
    }
}

/// The parent of the subtree of `document` whose insertion steps are running, if any are.
pub(crate) fn parent_of_inserted_subtree(document: NodeRef) -> Option<NodeRef> {
    Some(document.document_core().subtree_insertion_scope().get()?.parent)
}

/// The nearest inclusive ancestor of parent_of_inserted_subtree() that is a form element, if it has one.
pub(crate) fn nearest_inclusive_form_ancestor_of_parent_of_inserted_subtree(document: NodeRef) -> Option<NodeRef> {
    let scope = document.document_core().subtree_insertion_scope().get()?;
    scope.nearest_inclusive_form_ancestor_of_parent()
}

/// The nearest inclusive ancestor of parent_of_inserted_subtree() that is a fieldset element, if it has one.
pub(crate) fn nearest_inclusive_fieldset_ancestor_of_parent_of_inserted_subtree(document: NodeRef) -> Option<NodeRef> {
    let scope = document.document_core().subtree_insertion_scope().get()?;
    scope.nearest_inclusive_fieldset_ancestor_of_parent()
}

/// Whether `subtree_root` joined a parent with no inclusive form or fieldset ancestor, and its insertion steps are
/// running.
pub(super) fn is_outside_forms_and_fieldsets(subtree_root: NodeRef) -> bool {
    subtree_root
        .document_core()
        .subtree_insertion_scope()
        .get()
        .is_some_and(|scope| {
            subtree_root.parent() == Some(scope.parent)
                && scope.nearest_inclusive_form_ancestor_of_parent().is_none()
                && scope.nearest_inclusive_fieldset_ancestor_of_parent().is_none()
        })
}
