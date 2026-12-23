/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The source of a scroll timeline, and the boxes it follows in the render state of its document.

use super::timeline::{ScrollNodeStableId, ScrollTimelineBoxes, ScrollTimelineSource};
use crate::css::css_enums::{overflow, positioning, scroller};
use crate::css::style::tree::StyleNodeID;
use crate::dom::cssom_view::{document_and_host, document_element, forced_read, layout_node, principal_box};
use crate::dom::node_ref::NodeRef;
use crate::html::offset_parent::flat_tree_parent_element;
use crate::layout::node_data::{GENERATED_FOR_LAST_SYNTHETIC, NodeSlotId};
use crate::painting::style_queries;
use crate::render_state::DocumentHost;
use crate::stage::MainThread;
use std::ffi::c_void;
use std::ptr::NonNull;

crate::stage::main_thread_ffi_entries!(without_host);

unsafe extern "C" {
    /// Updates the layout of the document of the host's `DOM::Element` `target` for a read of the source of a scroll
    /// timeline, a view timeline's where `is_view`.
    fn web_animation_update_layout_for_timeline_source(target: NonNull<c_void>, is_view: bool);
    /// The host's `DOM::Element` that the element-reference pseudo-element `pseudo_element` of the host's
    /// `DOM::Element` `element` stands for, or null.
    fn web_animation_referenced_element(element: NonNull<c_void>, pseudo_element: u8) -> *mut c_void;
}

/// The node of the host's `DOM::Element` `element`.
///
/// # Safety
/// The element must be live while the reference is held.
unsafe fn node(element: NonNull<c_void>) -> NodeRef {
    // SAFETY: Guaranteed by the caller.
    unsafe { NodeRef::from_cell_unchecked(element.cast()) }
}

/// The host's `DOM::Element` of `element`.
fn host_element(element: NodeRef) -> NonNull<c_void> {
    NonNull::from(element.cell()).cast()
}

/// The element and pseudo-element an anonymous scroll timeline finds its scroller from.
fn anonymous_target(source: ScrollTimelineSource) -> Option<(NodeRef, Option<u8>)> {
    match source {
        ScrollTimelineSource::Element(_) => None,
        // SAFETY: The elements the source names are live while the timeline is.
        ScrollTimelineSource::Anonymous {
            target, pseudo_element, ..
        } => Some((unsafe { node(target) }, pseudo_element)),
    }
}

/// https://drafts.csswg.org/cssom-view/#dom-document-scrollingelement
/// NB: This is Document::scrolling_element(), but without updating layout, as the source of a timeline is also found
///     while layout is updated. It reads the box and the style that the document has.
fn scrolling_element_without_layout_update(main_thread: &MainThread<'_>, document: NodeRef) -> Option<NodeRef> {
    // 1. If the Document is in quirks mode, follow these substeps:
    if document.read(main_thread).document_core().in_quirks_mode() {
        // 1. If the body element exists, and it is not potentially scrollable, return the body element and abort
        //    these steps. For this purpose, a value of overflow:clip on the the body element's parent element must be
        //    treated as overflow:hidden.
        // 2. Return null and abort these steps.
        let body = crate::html::body::body_element(document)?;
        return (!is_potentially_scrollable(main_thread, body)).then_some(body);
    }

    // 2. If there is a root element, return the root element and abort these steps.
    // 3. Return null.
    document_element(document)
}

/// https://drafts.csswg.org/cssom-view/#potentially-scrollable
/// NB: overflow:clip on the parent element of `body` counts as overflow:hidden, as scrollingElement treats it.
fn is_potentially_scrollable(main_thread: &MainThread<'_>, body: NodeRef) -> bool {
    let overflow_of = |element: NodeRef| {
        let style = element.read(main_thread).as_element()?.installed_style()?;
        let values = style.computed_values();
        Some((values.overflow_x(), values.overflow_y()))
    };

    // - body has an associated box.
    if !body.cpp_flags().has_layout_box() {
        return false;
    }

    // - body's parent element's computed value of the overflow-x or overflow-y properties is neither visible nor clip.
    let Some((parent_overflow_x, parent_overflow_y)) = body.parent().and_then(overflow_of) else {
        return false;
    };
    if parent_overflow_x == overflow::VISIBLE || parent_overflow_y == overflow::VISIBLE {
        return false;
    }

    // - body's computed value of the overflow-x or overflow-y properties is neither visible nor clip.
    let Some((overflow_x, overflow_y)) = overflow_of(body) else {
        return false;
    };
    let is_visible_or_clip = |value| value == overflow::VISIBLE || value == overflow::CLIP;
    !is_visible_or_clip(overflow_x) && !is_visible_or_clip(overflow_y)
}

/// https://drafts.csswg.org/scroll-animations-1/#dom-scrolltimeline-source
fn scroll_timeline_source(main_thread: &MainThread<'_>, source: ScrollTimelineSource) -> Option<NodeRef> {
    let (target, pseudo_element, scroller) = match source {
        // SAFETY: The elements the source names are live while the timeline is.
        ScrollTimelineSource::Element(element) => return element.map(|element| unsafe { node(element) }),
        ScrollTimelineSource::Anonymous {
            scroller,
            target,
            pseudo_element,
        } => {
            // SAFETY: As above.
            (unsafe { node(target) }, pseudo_element, scroller)
        }
    };

    // NB: The scroll container that functions as the viewport's is the document's scrollingElement, which is the body
    //     element in quirks mode.
    let document = target.document();
    match scroller {
        scroller::ROOT => scrolling_element_without_layout_update(main_thread, document),
        scroller::NEAREST => {
            let mut ancestor = if pseudo_element.is_some() {
                Some(target)
            } else {
                flat_tree_parent_element(target)
            };

            // Whether a box is a scroll container depends on its used overflow, which is visible for a body whose
            // overflow is propagated to the viewport. The document element stands for the viewport.
            let root = document_element(document);
            let host = document_and_host(main_thread, document);
            // NB: The nearest ancestor scroll container is the nearest one along the containing block chain, so an
            //     absolutely positioned box skips the ancestors that don't establish its containing block, as in
            //     other engines.
            let facts_of_row = |row: Option<NodeSlotId>| {
                host.zip(row).map(|(host, row)| {
                    host.read_rows(forced_read(), false, |rows| {
                        // NB: The wrapper box of a table holds its positioning, which its table box resets. Either box
                        //     may establish a containing block, as the table box keeps properties like perspective.
                        let principal_box = principal_box(rows, row);
                        let (table_absolute, table_fixed) =
                            style_queries::establishes_positioning_containing_blocks(rows, row);
                        let (wrapper_absolute, wrapper_fixed) =
                            style_queries::establishes_positioning_containing_blocks(rows, principal_box);
                        let (absolute_containing_block, fixed_containing_block) =
                            (table_absolute || wrapper_absolute, table_fixed || wrapper_fixed);
                        BoxFacts {
                            is_scroll_container: style_queries::is_scroll_container(rows, row),
                            position: style_queries::position(rows, principal_box),
                            absolute_containing_block,
                            fixed_containing_block,
                        }
                    })
                })
            };
            let mut position = facts_of_row(host.and_then(|host| row_of(main_thread, host, target, pseudo_element)))
                .map_or(positioning::STATIC, |facts| facts.position);
            if pseudo_element.is_some() && position != positioning::ABSOLUTE && position != positioning::FIXED {
                position = positioning::STATIC;
            }
            while let Some(element) = ancestor.filter(|&element| Some(element) != root) {
                if let Some(facts) = facts_of_row(host.and_then(|host| layout_node(main_thread, host, element))) {
                    let is_containing_block = match position {
                        positioning::ABSOLUTE => facts.absolute_containing_block,
                        positioning::FIXED => facts.fixed_containing_block,
                        _ => true,
                    };
                    if is_containing_block {
                        if facts.is_scroll_container {
                            break;
                        }
                        position = facts.position;
                    }
                }
                ancestor = flat_tree_parent_element(element);
            }

            // NB: A target that is not in the document has no ancestors, and so no nearest scroll container.
            if ancestor.is_some() && ancestor == root {
                return scrolling_element_without_layout_update(main_thread, document);
            }
            ancestor
        }
        _ => Some(target),
    }
}

/// What the search for the nearest scroll container of a scroll timeline needs to know of a box.
struct BoxFacts {
    is_scroll_container: bool,
    position: u8,
    /// Whether the box establishes the containing block of the absolutely positioned boxes inside it, and of the
    /// fixed positioned ones.
    absolute_containing_block: bool,
    fixed_containing_block: bool,
}

/// The boxes a scroll timeline follows, in the render state of the document of `host`, and the style node by which a
/// clock tick finds the subject of a view timeline, where it is no pseudo-element.
pub(crate) struct FoundBoxes {
    pub(crate) host: &'static DocumentHost,
    pub(crate) boxes: ScrollTimelineBoxes,
    pub(crate) subject_style_node: Option<StyleNodeID>,
}

/// The row of the box of `element`, or of its pseudo-element `pseudo_element`, in the layout of `host`.
pub(crate) fn row_of(
    main_thread: &MainThread<'_>,
    host: &DocumentHost,
    element: NodeRef,
    pseudo_element: Option<u8>,
) -> Option<NodeSlotId> {
    let Some(pseudo_element) = pseudo_element else {
        return layout_node(main_thread, host, element);
    };
    // NB: A synthetic pseudo-element has a box of its own, which its originating element names. An element-reference
    //     pseudo-element has the box of the element it stands for.
    if pseudo_element < GENERATED_FOR_LAST_SYNTHETIC {
        let style_node = element.style_node_id()?;
        let identities = host.row_identities(forced_read());
        return identities
            .bound_pseudo_element_row(style_node, pseudo_element + 1)
            .filter(|&row| identities.shell_facts(row).is_some());
    }
    layout_node(main_thread, host, referenced_element(element, pseudo_element)?)
}

/// The element that the element-reference pseudo-element `pseudo_element` of `element` stands for.
pub(crate) fn referenced_element(element: NodeRef, pseudo_element: u8) -> Option<NodeRef> {
    // SAFETY: The element is live.
    let referenced = NonNull::new(unsafe { web_animation_referenced_element(host_element(element), pseudo_element) })?;
    // SAFETY: The element keeps the element it references alive.
    Some(unsafe { node(referenced) })
}

/// Finds the boxes the scroll timeline of `source`, a view timeline's where `is_view`, follows, or none where its source
/// has no box.
///
/// # Safety
/// Must be called on the main thread, with the elements `source` names live.
pub(crate) unsafe fn find_scroll_timeline_boxes(source: ScrollTimelineSource, is_view: bool) -> Option<FoundBoxes> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };

    // https://drafts.csswg.org/scroll-animations-1/#scroll-notation
    // References to the root element propagate to the document viewport (which functions as its scroll container).
    // NB: So do references to the document's scrollingElement, which is the body element in quirks mode.
    let element = scroll_timeline_source(&main_thread, source)?;
    let document = element.document();
    let propagates_to_viewport = Some(element) == document_element(document)
        || Some(element) == scrolling_element_without_layout_update(&main_thread, document);

    let host = document_and_host(&main_thread, document)?;
    let (scroller, scroller_style_node) = if propagates_to_viewport {
        let identities = host.row_identities(forced_read());
        let row = identities
            .bound_viewport_row()
            .filter(|&row| identities.shell_facts(row).is_some())?;
        (row, 0)
    } else {
        let row = layout_node(&main_thread, host, element)?;
        (row, element.style_node_id().map_or(0, StyleNodeID::raw))
    };
    let scroll_node = crate::dom::box_description::async_scroll_node_stable_id(
        &mut main_thread,
        document,
        host,
        forced_read(),
        scroller,
    )
    .map(|id| ScrollNodeStableId {
        node_id: id.node_id,
        kind: id.kind as u8,
        pseudo_element_type: id.pseudo_element_type,
    });

    // NB: A view timeline follows the box of its subject besides its scroller's.
    let mut subject = NodeSlotId::INVALID;
    let mut subject_style_node = None;
    if is_view && let Some((target, pseudo_element)) = anonymous_target(source) {
        subject = row_of(&main_thread, host, target, pseudo_element).unwrap_or(NodeSlotId::INVALID);
        // NB: A clock tick finds the subject by its style node, which a pseudo-element does not name.
        if pseudo_element.is_none() {
            subject_style_node = target.style_node_id();
        }
    }
    Some(FoundBoxes {
        host,
        boxes: ScrollTimelineBoxes {
            scroller,
            scroll_node,
            scroller_style_node,
            subject,
        },
        subject_style_node,
    })
}

/// The host's `DOM::Element` that is the source of the scroll timeline of `source` as script observes it, a view
/// timeline's where `is_view`, or none.
///
/// # Safety
/// Must be called on the main thread, with the elements `source` names live.
pub(crate) unsafe fn source_for_observation(source: ScrollTimelineSource, is_view: bool) -> Option<NonNull<c_void>> {
    if let Some((target, _)) = anonymous_target(source) {
        if is_view {
            // The values of subject, source, and currentTime are all computed when any of them is requested or
            // updated.
            // SAFETY: The target is live.
            unsafe { web_animation_update_layout_for_timeline_source(host_element(target), true) };

            // If the source or subject of a ViewTimeline is an element whose principal box does not exist, [...] then
            // the ViewTimeline is inactive.
            // INTEROP: Its source is then null, as other browsers have it.
            // SAFETY: Guaranteed by the caller.
            let main_thread = unsafe { main_thread() };
            let mut element = Some(target);
            while let Some(current) = element {
                let style = current
                    .read(&main_thread)
                    .as_element()
                    .and_then(|element| element.installed_style());
                if style.is_none_or(|style| style.computed_values().display().is_none()) {
                    return None;
                }
                element = flat_tree_parent_element(current);
            }
        } else if !matches!(
            source,
            ScrollTimelineSource::Anonymous {
                scroller: scroller::SELF,
                ..
            }
        ) {
            // The nearest scroll container is the nearest one by used overflow, which layout decides. So is whether the
            // body element is the scrollingElement that stands for the viewport in quirks mode.
            // SAFETY: The target is live.
            unsafe { web_animation_update_layout_for_timeline_source(host_element(target), false) };
        }
    }
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    scroll_timeline_source(&main_thread, source).map(host_element)
}
