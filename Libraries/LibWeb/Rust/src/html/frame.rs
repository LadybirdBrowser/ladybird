/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The frame element, https://html.spec.whatwg.org/multipage/obsolete.html#frame

use super::frameset;
use super::image::referrer_policy_attribute_state;
use super::navigable_container::{
    InitialInsertion, content_navigable, create_new_child_navigable, navigate_an_iframe_or_frame,
    scrolling_attribute_changed, shared_attribute_processing_steps, url_matches_about_blank,
};
use crate::dom::dispatch::{LOAD, fire_an_event};
use crate::dom::hooks::IsSubtreeRoot;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::html::navigable_container::destroy_the_child_navigable_left_from_removal;
use crate::html::navigable_container::destroy_the_child_navigable_of_removed_container;
use crate::stage::MayRunScript;
use crate::stage::TreeChange;

/// https://html.spec.whatwg.org/multipage/obsolete.html#frames:html-element-post-connection-steps
pub(crate) fn post_connection_steps(main_thread: &mut MayRunScript<'_>, frame: NodeRef) {
    if !destroy_the_child_navigable_left_from_removal(main_thread, frame) {
        return;
    }

    // 1. If insertedNode's node document's browsing context is null, then return.
    if !frame.document_core().has_browsing_context() {
        return;
    }

    // 2. Create a new child navigable for insertedNode.
    create_new_child_navigable(main_thread, frame);

    // 3. Process the frame attributes for insertedNode, with initialInsertion set to true.
    process_the_frame_attributes(main_thread, frame, InitialInsertion::Yes);
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#frames:html-element-removing-steps
pub(crate) fn removing_steps(
    tree: &mut TreeChange<'_, '_>,
    frame: NodeRef,
    _is_subtree_root: IsSubtreeRoot,
    _old_ancestor: NodeRef,
    _old_root: NodeRef,
) {
    // The frame HTML element removing steps, given removedNode, are to destroy a child navigable given removedNode.
    tree.owe(destroy_the_child_navigable_of_removed_container, frame);
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#frames:html-element-attribute-change-steps
pub(crate) fn attribute_change_steps(
    main_thread: &mut MayRunScript<'_>,
    frame: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    let local_name = name.local_name().raw_identity();

    if name.namespace().is_none() && local_name == ak::fly_string_raw!("scrolling") {
        scrolling_attribute_changed(main_thread, frame);
    }

    // 1. If localName is src and element's content navigable is not null, then process the frame attributes for
    //    element.
    if local_name == ak::fly_string_raw!("src") && content_navigable(frame).is_some() {
        process_the_frame_attributes(main_thread, frame, InitialInsertion::No);
    }

    if matches!(
        local_name,
        ak::fly_string_raw!("frameborder") | ak::fly_string_raw!("bordercolor")
    ) {
        frameset::frame_border_attribute_changed(main_thread, frame);
    }
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#process-the-frame-attributes
fn process_the_frame_attributes(
    main_thread: &mut MayRunScript<'_>,
    frame: NodeRef,
    initial_insertion: InitialInsertion,
) {
    // 1. Let url be the result of running the shared attribute processing steps for iframe and frame elements given
    //    element and initialInsertion.
    let url = shared_attribute_processing_steps(main_thread, frame, initial_insertion);

    // 2. If url is null, then return.
    let Some(url) = url else {
        return;
    };

    // 3. If url matches about:blank and initialInsertion is true:
    if url_matches_about_blank(&url) && initial_insertion == InitialInsertion::Yes {
        // 1. Fire an event named load at element.
        fire_an_event(main_thread, frame, LOAD, 0);

        // 2. Return.
        return;
    }

    // 4. Navigate an iframe or frame given element, url, the empty string, null, and initialInsertion.
    navigate_an_iframe_or_frame(
        main_thread,
        frame,
        &url,
        referrer_policy_attribute_state(None),
        None,
        initial_insertion,
    );
}
