/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What follows a document, to react as it starts or stops being fully active, or is shown or hidden.
//!
//! The img, media, embed and object elements follow their node document. Each registers with it as it is created, and
//! moves along as it is adopted. Cells of the bindings, such as audio contexts, follow a document for as long as they
//! hold a [`DocumentFollower`].

use core::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashSet};
use std::rc::{Rc, Weak};

use super::{embed, image, media_data, media_presentation, object};
use crate::dom::document::is_fully_active;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodePointer;
use crate::dom::node_ref::NodeRef;
use crate::dom::rare_extras::{ensure_rare_extras, rare_extras};
use crate::dom::rooted_nodes::with_rooted_nodes;
use crate::dom::trace::fields_without_cells;
use crate::stage::MainThread;
use crate::stage::MainThreadToken;
use crate::stage::MayRunScript;
use crate::stage::TreeChange;

/// How the document of a [`DocumentFollower`] changed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DocumentStateChange {
    BecameInactive,
    BecameActive,
    BecameHidden,
    BecameVisible,
}

/// The steps of the [`DocumentFollower`]s of a document, by an id that is never used again.
type FollowerSteps = RefCell<BTreeMap<u64, Rc<dyn Fn(DocumentStateChange)>>>;

/// The followers of a document.
#[derive(Default)]
pub(crate) struct DocumentFollowersField {
    /// The set keeps no element alive: each leaves it in its finalizer.
    elements: RefCell<HashSet<NodePointer>>,
    steps: Rc<FollowerSteps>,
    next_id: Cell<u64>,
}

fn followers<'a>(document: NodeRef) -> Option<&'a DocumentFollowersField> {
    Some(&rare_extras(document)?.rarer()?.document_followers)
}

/// Has a document tell the steps that it was made with of its changes, for as long as this lives.
pub struct DocumentFollower {
    steps: Weak<FollowerSteps>,
    id: u64,
}

fields_without_cells!(DocumentFollower);

impl DocumentFollower {
    /// Nothing visits the cells that `steps` captures, so it must only hold weak references to them.
    pub(crate) fn new(
        main_thread: &mut MainThread<'_>,
        document: NodeRef,
        steps: impl Fn(DocumentStateChange) + 'static,
    ) -> Self {
        let followers = &ensure_rare_extras(main_thread, document)
            .ensure_rarer()
            .document_followers;
        let id = followers.next_id.get();
        followers.next_id.set(id + 1);
        followers.steps.borrow_mut().insert(id, Rc::new(steps));
        Self {
            steps: Rc::downgrade(&followers.steps),
            id,
        }
    }
}

impl Drop for DocumentFollower {
    fn drop(&mut self) {
        if let Some(followers) = self.steps.upgrade() {
            let _steps = followers.borrow_mut().remove(&self.id);
        }
    }
}

/// Runs the steps of each [`DocumentFollower`] of `document`, except one that is gone before its turn. The
/// steps are of the bindings, and can run script.
fn tell_followers(_: &mut MayRunScript<'_>, document: NodeRef, change: DocumentStateChange) {
    let Some(followers) = followers(document) else {
        return;
    };
    let ids: Vec<u64> = followers.steps.borrow().keys().copied().collect();
    for id in ids {
        let steps = followers.steps.borrow().get(&id).cloned();
        if let Some(steps) = steps {
            steps(change);
        }
    }
}

/// Has `element` follow its node document.
pub(super) fn follow(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let followers = &ensure_rare_extras(main_thread, element.document())
        .ensure_rarer()
        .document_followers
        .elements;
    let is_new = followers.borrow_mut().insert(element.pointer());
    assert!(is_new);
}

/// Has `element` no longer follow `document`.
pub(super) fn unfollow(element: NodeRef, document: NodeRef) {
    let was_removed =
        followers(document).is_some_and(|followers| followers.elements.borrow_mut().remove(&element.pointer()));
    assert!(was_removed);
}

/// Has `element`, which followed `old_document`, follow the document that it was adopted into.
pub(super) fn adopting_steps(tree: &mut TreeChange<'_, '_>, element: NodeRef, old_document: NodeRef) {
    unfollow(element, old_document);
    follow(tree, element);

    // NB: An element that moved between a fully active document and one that is not reacts as if it had stayed put and
    //     its document had changed activity.
    match (is_fully_active(old_document), is_fully_active(element.document())) {
        (false, true) => tree.owe(adopting_document_is_active, element),
        (true, false) => tree.owe(adopting_document_is_inactive, element),
        _ => {}
    }
}

// NB: Script that runs before these can have changed the activity of the document, or adopted the element into another
//     one, which has its steps run again.
fn adopting_document_is_active(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    if is_fully_active(element.document()) {
        element_document_became_active(main_thread, element);
    }
}

fn adopting_document_is_inactive(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    if !is_fully_active(element.document()) {
        element_document_became_inactive(main_thread, element);
    }
}

/// Runs `steps` for each element that follows `document`, except one that leaves it before its turn.
pub(super) fn for_each_following_element<'host, T: MainThreadToken<'host>>(
    main_thread: &mut T,
    document: NodeRef,
    mut steps: impl FnMut(&mut T, NodeRef),
) {
    let Some(followers) = followers(document) else {
        return;
    };
    with_rooted_nodes(main_thread, |main_thread, rooted_followers| {
        for &element in &*followers.elements.borrow() {
            // SAFETY: An element leaves the set before it dies.
            rooted_followers.push(unsafe { NodeRef::from_pointer(element) });
        }
        for index in 0..rooted_followers.len() {
            let element = rooted_followers.get(index);
            if element.document() == document {
                steps(main_thread, element);
            }
        }
    });
}

fn element_document_became_active(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    match element.class_id() {
        NodeClassId::HTMLImageElement => image::document_became_active(main_thread, element),
        NodeClassId::HTMLEmbedElement => embed::document_activity_changed(main_thread, element, true),
        NodeClassId::HTMLObjectElement => object::document_activity_changed(main_thread, element),
        NodeClassId::HTMLAudioElement | NodeClassId::HTMLVideoElement => {
            media_data::document_became_active(main_thread, element);
        }
        _ => unreachable!("no other element follows its document"),
    }
}

fn element_document_became_inactive(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    match element.class_id() {
        NodeClassId::HTMLImageElement => image::document_became_inactive(main_thread, element),
        NodeClassId::HTMLEmbedElement => embed::document_activity_changed(main_thread, element, false),
        NodeClassId::HTMLObjectElement => object::document_activity_changed(main_thread, element),
        NodeClassId::HTMLAudioElement | NodeClassId::HTMLVideoElement => {
            media_data::document_became_inactive(main_thread, element);
        }
        _ => unreachable!("no other element follows its document"),
    }
}

pub(super) fn document_became_active(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    for_each_following_element(main_thread, document, element_document_became_active);
    tell_followers(main_thread, document, DocumentStateChange::BecameActive);
}

pub(super) fn document_became_inactive(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    for_each_following_element(main_thread, document, element_document_became_inactive);
    tell_followers(main_thread, document, DocumentStateChange::BecameInactive);
}

pub(super) fn document_visibility_changed(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    for_each_following_element(main_thread, document, |main_thread, element| {
        if matches!(
            element.class_id(),
            NodeClassId::HTMLAudioElement | NodeClassId::HTMLVideoElement
        ) {
            media_presentation::document_visibility_changed(main_thread, element);
        }
    });
    let change = match document.document_core().is_hidden() {
        true => DocumentStateChange::BecameHidden,
        false => DocumentStateChange::BecameVisible,
    };
    tell_followers(main_thread, document, change);
}
