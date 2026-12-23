/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The map element, https://html.spec.whatwg.org/multipage/image-maps.html#the-map-element

use crate::dom::hooks;
use crate::dom::hooks::IsSubtreeRoot;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::html::focus::tabindex_value;
use crate::html::hyperlink::creates_a_hyperlink;
use crate::html::image::area_has_rendered_associated_image;
use crate::stage::MainThread;

// NB: Which images a map is associated with hangs on its name or id and on where it is in the tree, so inserting or
//     removing a map, or changing its name or id, can change the areas of the images the document publishes, as can
//     inserting or removing an area.

/// The insertion steps of a map or area element.
pub(crate) fn insertion_steps(main_thread: &mut MainThread<'_>, inserted_node: NodeRef) {
    inserted_node
        .read(main_thread)
        .document_core()
        .set_image_map_areas_need_publication();
}

/// The removing steps of a map or area element.
pub(crate) fn removing_steps(
    main_thread: &mut MainThread<'_>,
    removed_node: NodeRef,
    _is_subtree_root: IsSubtreeRoot,
    _old_ancestor: NodeRef,
    _old_root: NodeRef,
) {
    removed_node
        .read(main_thread)
        .document_core()
        .set_image_map_areas_need_publication();
}

/// The attribute change steps of a map element.
pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    let local_name = name.local_name().raw_identity();
    if local_name == ak::fly_string_raw!("name") || local_name == ak::fly_string_raw!("id") {
        element
            .read(main_thread)
            .document_core()
            .set_image_map_areas_need_publication();
    }
}

/// https://html.spec.whatwg.org/multipage/interaction.html#focusable-area
pub(crate) fn is_area_focusable(main_thread: &mut MainThread<'_>, area: NodeRef) -> bool {
    // NB: Platform conventions decide whether an area element without a tabindex attribute is a focusable area. Only
    //     area elements that create a hyperlink are considered focusable areas.
    if !creates_a_hyperlink(main_thread, area) && tabindex_value(main_thread, area).is_none() {
        return false;
    }

    // The shapes of area elements in an image map associated with an img element that is being rendered and is
    // not inert.
    // NB: Area elements are never rendered themselves, so the rendering and inertness requirements apply to an
    //     associated image element instead.
    area_has_rendered_associated_image(main_thread, area)
}

pub(crate) fn area_focus_change_steps(main_thread: &mut MainThread<'_>, area: NodeRef, _has_focus: bool) {
    // NB: The images that use the image map of a focused area element paint its focus outline.
    hooks::repaint_images_associated_with_area(main_thread, area);
}
