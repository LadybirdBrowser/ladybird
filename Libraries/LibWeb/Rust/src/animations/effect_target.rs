/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the target of an animation effect and its box tell of whether a frame can skip the style update of the effect.

use std::ffi::c_void;
use std::ptr::NonNull;

use super::compositor_update::next_in_subtree;
use super::effect::PerFrameStyleUpdateSkipKey;
use crate::css::css_enums::{overflow, pointer_events, visibility};
use crate::css::css_pixels::CssPixels;
use crate::css::style::arrivals::has_associated_animations;
use crate::css::style::computed_style_read::has_inclusive_ancestor_hidden_by_display_none;
use crate::dom::box_description::dom_node_of_row;
use crate::dom::cssom_view::{document_element, forced_read, host_of, layout_node};
use crate::dom::document::layout_is_up_to_date;
use crate::dom::element::{
    animation_style_generation, animation_subtree_style_generation, is_intersection_observation_target,
};
use crate::dom::element_style::is_svg_element;
use crate::dom::element_visibility::{is_in_skipped_contents, skips_contents};
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::html::body::body_element;
use crate::html::navigable_container::{container_of_node_navigable, is_in_hidden_container};
use crate::layout::node_data::{NodeFlag, NodeSlotId};
use crate::layout::row_reads::RowSnapshot;
use crate::painting::paint_read::{GeometryRead as _, PaintRead as _, PaintSource};
use crate::stage::MainThread;
use crate::svg::svg_element::is_referenceable_in_display_none_subtree;

crate::stage::main_thread_ffi_entries!(without_host);

/// Whether a container around the page that `document` is in is not visible, so that nothing paints the document.
pub(super) fn is_in_hidden_navigable(document: NodeRef) -> bool {
    // SAFETY: Animations ask for style updates on the main thread.
    is_in_hidden_container(&unsafe { main_thread() }, container_of_node_navigable(document))
}

pub(super) struct EffectTarget {
    main_thread: MainThread<'static>,
    element: NodeRef,
}

impl EffectTarget {
    /// The target of an effect, an element that something the caller holds keeps alive.
    pub(super) fn new(element: NonNull<c_void>) -> Self {
        // SAFETY: The element is live, and its document's animations are only asked about on the main thread.
        unsafe {
            Self {
                main_thread: main_thread(),
                element: NodeRef::from_cell_unchecked(element.cast()),
            }
        }
    }

    pub(super) fn layout_is_up_to_date(&self) -> bool {
        layout_is_up_to_date(self.element.document())
    }

    pub(super) fn is_connected(&self) -> bool {
        self.element.is_connected()
    }

    pub(super) fn is_svg(&self) -> bool {
        is_svg_element(self.element)
    }

    pub(super) fn has_layout_box(&self) -> bool {
        // NB: A box in the contents of an element that skips them is not laid out, so it renders nothing either.
        self.element.cpp_flags().has_layout_box() && (!self.layout_is_up_to_date() || self.is_rendered())
    }

    fn is_rendered(&self) -> bool {
        self.element.cpp_flags().is_rendered()
    }

    /// Whether the target is in contents that a box around it skips.
    /// https://drafts.csswg.org/css-contain-2/#skips-its-contents
    pub(super) fn is_in_skipped_contents(&self) -> bool {
        is_in_skipped_contents(&self.main_thread, self.element)
    }

    /// Whether the box of the target skips its contents.
    pub(super) fn skips_contents(&self) -> bool {
        skips_contents(&self.main_thread, self.element)
    }

    /// Whether a navigable container the target's document is nested through has an up to date layout and no box.
    pub(super) fn is_inside_boxless_container(&self) -> bool {
        core::iter::successors(container_of_node_navigable(self.element.document()), |container| {
            container_of_node_navigable(container.document())
        })
        .any(|container| layout_is_up_to_date(container.document()) && !container.cpp_flags().is_rendered())
    }

    /// Whether an SVG element in the target's inclusive subtree can be referenced from boxes elsewhere in the document,
    /// which then show its style however its own ancestors hide it.
    fn subtree_has_referenceable_svg_element(&self) -> bool {
        self.element
            .inclusive_descendants()
            .any(|node| node.class_id().is_a(NodeClassId::SVGElement) && is_referenceable_in_display_none_subtree(node))
    }

    /// Whether nothing shows the target's style, as a display: none ancestor leaves the target without a box.
    // NB: SVG resources keep their style under display: none, where boxes elsewhere in the document can reference them.
    pub(super) fn is_unseen_in_display_none_subtree(&self) -> bool {
        !self.element.cpp_flags().has_layout_box()
            && has_inclusive_ancestor_hidden_by_display_none(&self.main_thread, self.element)
            && !self.subtree_has_referenceable_svg_element()
    }

    /// Reads the row of the target's box, if it has one.
    fn read_box<T>(&self, read: impl FnOnce(&BoxRead<'_>, NodeSlotId) -> Option<T>) -> Option<T> {
        let host = host_of(&self.main_thread, self.element)?;
        let row = layout_node(&self.main_thread, host, self.element)?;
        host.read_rows_with_snapshot(forced_read(), |snapshot, rows| {
            let rows = BoxRead {
                main_thread: &self.main_thread,
                document: self.element.document(),
                snapshot,
                rows,
            };
            read(&rows, row)
        })
    }

    /// Whether the target has a box with hidden visibility, and nothing in its box's subtree is visible.
    pub(super) fn is_hidden_without_visible_descendant(&self) -> bool {
        self.read_box(|read, row| {
            let is = |row, value| {
                read.rows
                    .node_style_if_live(row)
                    .is_some_and(|style| style.visibility() == value)
            };
            Some(is(row, visibility::HIDDEN) && !read.subtree(row).any(|row| is(row, visibility::VISIBLE)))
        })
        .unwrap_or(false)
    }

    /// Whether the layout is up to date, and an ancestor box with zero opacity makes the target's box paint nothing, if
    /// nothing in its subtree takes pointer events, so that how its animations move or paint it can neither show nor be
    /// hit. Where `overflow_must_be_contained`, the scrollable overflow of the target's box also has to reach no scroll
    /// container outside that ancestor, so that a transform of the target moves no scroll range that shows.
    pub(super) fn is_unseen_in_transparent_subtree(&self, overflow_must_be_contained: bool) -> bool {
        self.layout_is_up_to_date()
            && self
                .read_box(|read, row| {
                    let transparent_ancestor = read.transparent_ancestor(row)?;
                    Some(
                        !read.takes_pointer_events_or_is_observed(row)
                            && !self.subtree_has_referenceable_svg_element()
                            && (!overflow_must_be_contained || read.overflow_stays_in(row, transparent_ancestor)),
                    )
                })
                .unwrap_or(false)
    }

    pub(super) fn skip_key(&mut self) -> PerFrameStyleUpdateSkipKey {
        PerFrameStyleUpdateSkipKey {
            target_style_generation: animation_style_generation(&mut self.main_thread, self.element),
            target_subtree_style_generation: animation_subtree_style_generation(self.element),
            layout_node: host_of(&self.main_thread, self.element)
                .and_then(|host| layout_node(&self.main_thread, host, self.element)),
            target_is_connected: self.is_connected(),
            target_is_rendered: self.is_rendered(),
        }
    }
}

/// A read of the boxes of the target's document.
struct BoxRead<'a> {
    main_thread: &'a MainThread<'a>,
    document: NodeRef,
    snapshot: &'a RowSnapshot,
    rows: &'a PaintSource<'a>,
}

impl BoxRead<'_> {
    /// The element that the box in `row` is the principal box of, if any.
    fn element(&self, row: NodeSlotId) -> Option<NodeRef> {
        dom_node_of_row(self.main_thread, self.document, self.snapshot, row).filter(|node| node.is_element())
    }

    fn ancestors(&self, row: NodeSlotId) -> impl Iterator<Item = NodeSlotId> {
        core::iter::successors(self.rows.node_parent_if_live(row), |&row| {
            self.rows.node_parent_if_live(row)
        })
    }

    /// The box in `row` and those in its subtree, in tree order.
    fn subtree(&self, row: NodeSlotId) -> impl Iterator<Item = NodeSlotId> {
        core::iter::successors(Some(row), move |&current| next_in_subtree(self.rows, current, row))
    }

    /// The nearest ancestor box of the box in `row` with zero opacity.
    // NB: A box whose opacity animations run, on the compositor or the main thread, can show its content again at any
    //     frame, so only a box without animations proves anything.
    fn transparent_ancestor(&self, row: NodeSlotId) -> Option<NodeSlotId> {
        self.ancestors(row).find(|&ancestor| {
            self.rows
                .node_style_if_live(ancestor)
                .is_some_and(|style| style.effects().opacity == 0.0)
                && self.rows.node_flags_if_live(ancestor) & NodeFlag::HasAnimatedOpacityOrTransform as u32 == 0
                && !self.element(ancestor).is_some_and(has_associated_animations)
        })
    }

    // NB: Intersection observation does not consider opacity, and needs the current geometry of what it observes. An
    //     observer whose root moves with the target can only see a change in a target inside that root, which then
    //     moves with the target too.
    fn takes_pointer_events_or_is_observed(&self, row: NodeSlotId) -> bool {
        self.subtree(row).any(|row| {
            // NB: A row without a style, as one of text, is hit as the box around it is.
            self.rows.node_style_if_live(row).is_some_and(|style| {
                style.pointer_events() != pointer_events::NONE
                    || self.element(row).is_some_and(is_intersection_observation_target)
            })
        })
    }

    /// Whether the scrollable overflow of the box in `row` reaches no scroll container outside `transparent_ancestor`.
    // NB: Overflow propagates up the containing blocks until a box clips it. A box inside the transparent subtree has
    //     its scroll range hidden with it, and a box outside it that clips with overflow: clip is not a scroll
    //     container.
    fn overflow_stays_in(&self, row: NodeSlotId, transparent_ancestor: NodeSlotId) -> bool {
        let containing_block = |row| self.rows.node_containing_block_if_live(row);
        for container in core::iter::successors(containing_block(row), |&container| containing_block(container)) {
            let Some(style) = self.rows.node_style_if_live(container) else {
                return false;
            };
            let (overflow_x, overflow_y) = (style.overflow_x(), style.overflow_y());
            if overflow_x == overflow::VISIBLE || overflow_y == overflow::VISIBLE {
                continue;
            }
            // NB: The overflow of the root element, and of the body where the root's is visible, propagates to the
            //     viewport. Neither then clips on its own, so keep going to the viewport, which scrolls.
            if let Some(element) = self.element(container)
                && (document_element(self.document) == Some(element) || body_element(self.document) == Some(element))
            {
                continue;
            }
            if self.rows.is_inclusive_ancestor_of(transparent_ancestor, container) {
                return true;
            }
            if overflow_x != overflow::CLIP || overflow_y != overflow::CLIP {
                return false;
            }
            let margin = &style.misc_layout().overflow_clip_margin;
            return [&margin.top, &margin.right, &margin.bottom, &margin.left]
                .iter()
                .all(|side| side.offset == CssPixels::from_raw(0));
        }
        false
    }
}

#[cfg(test)]
mod ffi_test_stubs {
    #[unsafe(no_mangle)]
    extern "C" fn web_dom_document_layout_state(
        _document: crate::dom::node_ref::RawNodeRef,
        _state: &mut crate::dom::document::DocumentLayoutState,
    ) {
        unreachable!("the tests lay out no target of an animation")
    }
}
