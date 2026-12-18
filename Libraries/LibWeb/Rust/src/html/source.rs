/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The source element, https://html.spec.whatwg.org/multipage/embedded-content.html#the-source-element
//!
//! The steps of a source element that concern its parent: the media element whose resource selection algorithm it
//! feeds, and the picture element whose img elements it gives image sources and dimensions to. The img elements keep
//! their state in C++, which the steps reach through hooks::source_step().

use crate::dom::element::as_element;
use crate::dom::hooks;
use crate::dom::hooks::IsSubtreeRoot;
use crate::dom::hooks::SourceStep;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::html::media;
use crate::html::media::NETWORK_EMPTY;
use crate::html::media::media_core;
use crate::html::presentational_hints::has_attribute;
use crate::stage::MainThread;

/// Invokes the resource selection algorithm of `parent` where it is a media element that has no src attribute and whose
/// networkState has the value NETWORK_EMPTY.
fn invoke_resource_selection_of_parent(main_thread: &mut MainThread<'_>, parent: Option<NodeRef>) {
    let Some(media_element) = parent.filter(|parent| parent.class_id().is_a(NodeClassId::HTMLMediaElement)) else {
        return;
    };
    let has_src = {
        let element = as_element(main_thread, media_element);
        has_attribute(element, ak::fly_string_raw!("src"))
    };
    if !has_src && media_core(&media_element).network_state.get() == NETWORK_EMPTY {
        media::select_resource(main_thread, media_element);
    }
}

fn is_picture(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::HTMLPictureElement)
}

/// For each child of `picture`, where it is a picture element: if child is an img element, then counts this as a
/// relevant mutation for child.
fn count_relevant_mutation_for_images_of(main_thread: &mut MainThread<'_>, picture: Option<NodeRef>, source: NodeRef) {
    let Some(picture) = picture.filter(|node| is_picture(*node)) else {
        return;
    };
    let mut child = picture.first_child();
    while let Some(node) = child {
        if node.class_id().is_a(NodeClassId::HTMLImageElement) {
            hooks::source_step(main_thread, node, SourceStep::CountRelevantMutationForImage, source);
        }
        child = node.next_sibling();
    }
}

/// The adopting steps of a source element.
pub(crate) fn adopting_steps(_main_thread: &mut MainThread<'_>, node: NodeRef, _old_document: NodeRef) {
    // AD-HOC: The spec has no adopting steps for source elements. A source that moves to another document with its
    //         picture resolves its URLs against the new document, so its insertion there counts as a relevant mutation.
    node.replace_is_source_in_picture(false);
}

/// The source HTML element insertion steps, given insertedNode.
/// https://html.spec.whatwg.org/multipage/embedded-content.html#the-source-element:html-element-insertion-steps
pub(crate) fn insertion_steps(main_thread: &mut MainThread<'_>, inserted_node: NodeRef) {
    // 1. Let parent be insertedNode's parent.
    let parent = inserted_node.parent();

    // 2. If parent is a media element that has no src attribute and whose networkState has the value NETWORK_EMPTY,
    //    then invoke that media element's resource selection algorithm.
    invoke_resource_selection_of_parent(main_thread, parent);

    // 3. If parent is a picture element, then for each child of parent's children, if child is an img element, then
    //    count this as a relevant mutation for child.
    // AD-HOC: The spec counts this however the source joins its parent, even when it's its picture or an ancestor that
    //         is inserted. Only count it for a source inserted into its picture, which relevant-mutations.html expects.
    if parent.is_some_and(is_picture) && !inserted_node.replace_is_source_in_picture(true) {
        count_relevant_mutation_for_images_of(main_thread, parent, inserted_node);
    }
}

/// The source HTML element moving steps, given movedNode, isSubtreeRoot, and oldAncestor.
/// https://html.spec.whatwg.org/multipage/embedded-content.html#the-source-element:the-source-element-17
pub(crate) fn moving_steps(
    main_thread: &mut MainThread<'_>,
    moved_node: NodeRef,
    is_subtree_root: IsSubtreeRoot,
    old_ancestor: NodeRef,
) {
    // 1. If movedNode's parent is a media element that has no src attribute and whose networkState has the value
    //    NETWORK_EMPTY, then invoke that media element's resource selection algorithm.
    invoke_resource_selection_of_parent(main_thread, moved_node.parent());

    // 2. If isSubtreeRoot is true and oldAncestor is a picture element, then for each child of oldAncestor's
    //    children: if child is an img element, then count this as a relevant mutation for child.
    if is_subtree_root == IsSubtreeRoot::No {
        return;
    }
    moved_node.replace_is_source_in_picture(moved_node.parent().is_some_and(is_picture));
    count_relevant_mutation_for_images_of(main_thread, Some(old_ancestor), moved_node);

    // NB: The img element may also have moved into a (new) picture parent; the "picture's children changed" mutation
    //     covers that for the new ancestor too.
    count_relevant_mutation_for_images_of(main_thread, moved_node.parent(), moved_node);
}

/// The source HTML element removing steps, given removedNode, isSubtreeRoot, and oldAncestor.
/// https://html.spec.whatwg.org/multipage/embedded-content.html#the-source-element:the-source-element-18
pub(crate) fn removing_steps(
    main_thread: &mut MainThread<'_>,
    removed_node: NodeRef,
    is_subtree_root: IsSubtreeRoot,
    old_ancestor: NodeRef,
    _old_root: NodeRef,
) {
    // 1. If isSubtreeRoot is true and oldAncestor is a picture element, then for each child of oldAncestor's
    //    children: if child is an img element, then count this as a relevant mutation for child.
    if is_subtree_root == IsSubtreeRoot::Yes {
        removed_node.replace_is_source_in_picture(false);
        count_relevant_mutation_for_images_of(main_thread, Some(old_ancestor), removed_node);
    }
}

/// The attribute change steps of a source element.
/// https://html.spec.whatwg.org/multipage/images.html#relevant-mutations
/// "The element's parent is a picture element and a source element that is a previous sibling has its srcset, sizes,
///  media, type, width or height attributes set, changed, or removed."
pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    let local_name = name.local_name().raw_identity();
    let is_dimension = local_name == ak::fly_string_raw!("width") || local_name == ak::fly_string_raw!("height");
    if !is_dimension
        && !matches!(
            local_name,
            ak::fly_string_raw!("srcset")
                | ak::fly_string_raw!("sizes")
                | ak::fly_string_raw!("media")
                | ak::fly_string_raw!("type")
        )
    {
        return;
    }

    if !element
        .parent()
        .is_some_and(|parent| parent.class_id().is_a(NodeClassId::HTMLPictureElement))
    {
        return;
    }

    // NB: Only following img siblings consider this source a "previous sibling".
    let mut sibling = element.next_sibling();
    while let Some(node) = sibling {
        if node.class_id().is_a(NodeClassId::HTMLImageElement) {
            // NB: An image whose dimension attribute source this is maps its width and height.
            if is_dimension {
                hooks::source_step(
                    main_thread,
                    node,
                    SourceStep::RepublishImageDimensionsFromSource,
                    element,
                );
            }
            hooks::source_step(main_thread, node, SourceStep::CountRelevantMutationForImage, element);
        }
        sibling = node.next_sibling();
    }
}
