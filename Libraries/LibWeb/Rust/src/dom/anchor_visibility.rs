/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Whether the default anchor boxes of positioned boxes are clipped away, which hides the boxes whose
//! position-visibility is anchor-visible.
//! https://drafts.csswg.org/css-anchor-position-1/#position-visibility

use libcompositing_rust::node_slot_id::NodeSlotId;

use crate::css::style::sheet_input::host_if_made;
use crate::dom::cssom_view::viewport_and_page_facts;
use crate::dom::document::{UpdateLayoutReason, begin_layout_read, request_rendering_update, update_layout};
use crate::dom::entry_node::EntryNode;
use crate::dom::node_ref::NodeRef;
use crate::fast_hash::FastSet;
use crate::layout::host_reads::read_arena;
use crate::painting::client_rects;
use crate::painting::paint_read::{GeometryRead as _, PaintRead};
use crate::painting::viewport_mapping::{ViewportMapping, ViewportSpace, resolved_viewport_mapping_sampled_at};
use crate::render_state::BegunRead;
use crate::stage::MainThread;
use ak::time::MonotonicTime;

/// A positioned box that hides where its default anchor box is clipped.
struct AnchoredBox {
    positioned: NodeSlotId,
    anchor: NodeSlotId,
    /// Whether its position-visibility still has it hide. If not, a determination only clears what the last one found.
    hides: bool,
    /// Whether the anchor is hidden with a default anchor that it misses, or is in a box that is.
    anchor_is_hidden: bool,
    /// Whether the last determination found the anchor clipped.
    was_clipped: bool,
}

/// Whether `anchor` is clipped by intervening boxes relative to `positioned`: a box between it and the containing block
/// of `positioned` leaves nothing of it.
/// https://drafts.csswg.org/css-anchor-position-1/#clipped-by-intervening-boxes
/// FIXME: The specification looks at the ink overflow rectangle of the anchor, not at its border box.
fn is_clipped_by_intervening_boxes(
    rows: &impl PaintRead,
    anchored: &AnchoredBox,
    viewport_mapping: &ViewportMapping<'_>,
) -> bool {
    let Some(containing_block) = rows.node_containing_block_if_live(anchored.positioned) else {
        return false;
    };
    let rect = client_rects::bounding_client_rect(rows, anchored.anchor, viewport_mapping);
    // NB: An empty anchor shows nothing that a box could clip.
    if rect.is_empty() {
        return false;
    }
    viewport_mapping
        .visible_rect_in_ancestor(
            rows,
            anchored.anchor,
            rect,
            containing_block,
            ViewportSpace::LayoutViewport,
            |clip| clip,
        )
        .is_empty()
}

/// Determines anew which default anchor boxes of `document`, whose layout is up to date, are clipped by intervening
/// boxes. Answers whether boxes hide or show for that, and the rendering update `lays_out_hidden_boxes` again for them.
pub(crate) fn determine_anchor_visibility(
    main_thread: &MainThread<'_>,
    document: NodeRef,
    read: &BegunRead,
    lays_out_hidden_boxes: &mut bool,
) -> bool {
    let Some(host) = document.document_core().style_engine_host() else {
        return false;
    };
    // OPTIMIZATION: Few documents position boxes with anchors, which the host knows right after the round that laid
    //               them out.
    if host
        .known_arena_facts()
        .is_some_and(|facts| !facts.may_have_default_scroll_shift_anchor)
    {
        return false;
    }
    let anchored_boxes = read_arena(host, read, (), |arena, ()| {
        let mut anchored_boxes = Vec::new();
        arena.for_each_default_scroll_shift_anchor(|positioned, anchor| {
            let hides = arena.node_style_if_live(positioned).is_some_and(|style| {
                let style = style.anchor();
                style.position_visibility_anchor_visible && !style.position_visibility_always
            });
            let was_clipped = arena.default_anchor_is_clipped(positioned);
            if hides || was_clipped {
                // NB: A box that is hidden with a clipped anchor is found below, since its anchor may be in view by now.
                let anchor_is_hidden = hides
                    && std::iter::successors(Some(anchor), |&node| arena.node_parent_if_live(node)).any(|node| {
                        !arena.default_anchor_is_clipped(node)
                            && arena.with_committed_fragment_link(node, |link| {
                                link.is_some_and(|link| link.placement.hidden_by_position_visibility())
                            })
                    });
                anchored_boxes.push(AnchoredBox {
                    positioned,
                    anchor,
                    hides,
                    anchor_is_hidden,
                    was_clipped,
                });
            }
        });
        anchored_boxes
    });
    if anchored_boxes.is_empty() {
        return false;
    }

    // NB: The compositor may have moved the boxes since the main thread last sampled its animations.
    let viewport_mapping = resolved_viewport_mapping_sampled_at(
        main_thread,
        host,
        read,
        Some(MonotonicTime::now().nanoseconds()),
        viewport_and_page_facts(document).device_pixels_per_css_pixel as f32,
    );
    let changed: Vec<_> = host.read_rows(read, false, |rows| {
        let mapping = viewport_mapping.mapping();
        let mut clipped: FastSet<NodeSlotId> = anchored_boxes
            .iter()
            .filter(|anchored| {
                anchored.anchor_is_hidden
                    || (anchored.hides && is_clipped_by_intervening_boxes(rows, anchored, &mapping))
            })
            .map(|anchored| anchored.positioned)
            .collect();
        // NB: A box that hides takes the anchors in it along, which hides the boxes positioned with those in turn.
        loop {
            let hidden_with_their_anchor: Vec<_> = anchored_boxes
                .iter()
                .filter(|anchored| anchored.hides && !clipped.contains(&anchored.positioned))
                .filter(|anchored| {
                    std::iter::successors(Some(anchored.anchor), |&node| rows.node_parent_if_live(node))
                        .any(|node| clipped.contains(&node))
                })
                .map(|anchored| anchored.positioned)
                .collect();
            if hidden_with_their_anchor.is_empty() {
                break;
            }
            clipped.extend(hidden_with_their_anchor);
        }
        anchored_boxes
            .iter()
            .map(|anchored| (anchored, clipped.contains(&anchored.positioned)))
            .filter(|(anchored, is_clipped)| anchored.was_clipped != *is_clipped)
            .map(|(anchored, is_clipped)| (anchored.positioned, is_clipped))
            .collect()
    });
    if changed.is_empty() {
        return false;
    }
    crate::layout::layout_changes::set_default_anchors_clipped(host, changed);
    // NB: A box that shows again can move what it is an anchor for, which the next rendering update sees. Going on in
    //     this one could take forever.
    if core::mem::replace(lays_out_hidden_boxes, false) {
        return true;
    }
    request_rendering_update(document);
    false
}

/// Determines the above for a screenshot of `document`, which can be captured before its first rendering update.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_determine_anchor_visibility_for_screenshot(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter();
    if host_if_made(document).is_none() {
        return;
    }
    let (_, read) = begin_layout_read(document);
    if determine_anchor_visibility(&main_thread, document, read, &mut true) {
        update_layout(&mut main_thread, document, UpdateLayoutReason::ProcessScreenshot);
    }
}
