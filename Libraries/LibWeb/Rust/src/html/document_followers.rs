/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The elements that follow their node document: the img, media, embed and object elements, which react as it starts or
//! stops being fully active. Each registers with its document as it is created, and moves along as it is adopted.

use core::cell::RefCell;
use std::collections::HashSet;

use super::{embed, image, media_data, media_presentation, object};
use crate::dom::document::is_fully_active;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodePointer;
use crate::dom::node_ref::NodeRef;
use crate::dom::rare_extras::{ensure_rare_extras, rare_extras};
use crate::dom::rooted_nodes::with_rooted_nodes;
use crate::stage::MainThread;

/// The followers of a document. The set keeps none of them alive: each leaves it in its finalizer.
#[derive(Default)]
pub(crate) struct DocumentFollowersField(RefCell<HashSet<NodePointer>>);

fn followers<'a>(document: NodeRef) -> Option<&'a RefCell<HashSet<NodePointer>>> {
    Some(&rare_extras(document)?.rarer()?.document_followers.0)
}

/// Has `element` follow its node document.
pub(super) fn follow(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let followers = &ensure_rare_extras(main_thread, element.document())
        .ensure_rarer()
        .document_followers
        .0;
    let is_new = followers.borrow_mut().insert(element.pointer());
    assert!(is_new);
}

/// Has `element` no longer follow `document`.
pub(super) fn unfollow(element: NodeRef, document: NodeRef) {
    let was_removed = followers(document).is_some_and(|elements| elements.borrow_mut().remove(&element.pointer()));
    assert!(was_removed);
}

/// Has `element`, which followed `old_document`, follow the document that it was adopted into.
pub(super) fn adopting_steps(main_thread: &mut MainThread<'_>, element: NodeRef, old_document: NodeRef) {
    unfollow(element, old_document);
    follow(main_thread, element);

    // NB: An element that moved between a fully active document and one that is not reacts as if it had stayed put and
    //     its document had changed activity.
    match (is_fully_active(old_document), is_fully_active(element.document())) {
        (false, true) => element_document_became_active(main_thread, element),
        (true, false) => element_document_became_inactive(main_thread, element),
        _ => {}
    }
}

/// Runs `steps` for each element that follows `document`, except one that leaves it before its turn.
pub(super) fn for_each_follower(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    mut steps: impl FnMut(&mut MainThread<'_>, NodeRef),
) {
    let Some(followers) = followers(document) else {
        return;
    };
    with_rooted_nodes(main_thread, |main_thread, rooted_followers| {
        for &element in &*followers.borrow() {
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

fn element_document_became_active(main_thread: &mut MainThread<'_>, element: NodeRef) {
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

fn element_document_became_inactive(main_thread: &mut MainThread<'_>, element: NodeRef) {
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

pub(super) fn document_became_active(main_thread: &mut MainThread<'_>, document: NodeRef) {
    for_each_follower(main_thread, document, element_document_became_active);
}

pub(super) fn document_became_inactive(main_thread: &mut MainThread<'_>, document: NodeRef) {
    for_each_follower(main_thread, document, element_document_became_inactive);
}

pub(super) fn document_visibility_changed(main_thread: &mut MainThread<'_>, document: NodeRef) {
    for_each_follower(main_thread, document, |main_thread, element| {
        if matches!(
            element.class_id(),
            NodeClassId::HTMLAudioElement | NodeClassId::HTMLVideoElement
        ) {
            media_presentation::document_visibility_changed(main_thread, element);
        }
    });
}
