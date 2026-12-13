/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The boxes the selection, the find-in-page matches and the spelling errors of a document highlight, which are found
//! from the nodes the ranges and markers cover and handed to the render state of the document.

use super::node::NodeCell;
use super::node_class::NodeClassId;
use super::node_core::NodeType;
use super::node_ref::NodeRef;
use super::range::{RangeCell, boundary_points_intersect_node, range_boundary_points, range_contains_node};
use super::tree::for_each_shadow_including_inclusive_descendant;
use super::user_select::box_user_select_used_value;
use crate::css::css_enums::user_select;
use crate::css::style::host_atoms::intern;
use crate::editing::spelling::for_each_spelling_marked_text;
use crate::html::focus::{focused_area, is_inert};
use crate::html::text_control::{is_text_control, text_control_core, text_node};
use crate::layout::node_data::{NodeKind, NodeSlotId};
use crate::layout::row_reads::{RowIdentities, RowSnapshot};
use crate::painting::ffi::render_state_has_paintable_row;
use crate::painting::host::FfiTextFragmentIndicationRange;
use crate::painting::paint_changes::{
    apply_custom_highlights, apply_search_text, apply_selection, apply_spelling_errors, clear_selection,
    render_state_clear_custom_highlights,
};
use crate::painting::paintable_data::{
    FfiCustomHighlightReplacedEntry, FfiCustomHighlightTextEntry, FfiSearchTextRange, FfiSelectionEntry,
    FfiSpellingError, SELECTION_STATE_END, SELECTION_STATE_FULL, SELECTION_STATE_START, SELECTION_STATE_START_AND_END,
};
use crate::painting::record::inputs::{FocusedAreaOutline, FocusedTextControlSelection};
use crate::render_state::{BegunRead, DocumentHost};
use crate::stage::MainThread;
use std::rc::Rc;

crate::stage::main_thread_ffi_entries!();

/// What finding the highlighted boxes of a document reads: the document, the rows of its layout, and the row each of
/// its nodes is bound to.
struct HighlightReads<'a, 'm> {
    main_thread: &'a mut MainThread<'m>,
    host: &'a DocumentHost,
    document: NodeRef,
    identities: RowIdentities,
}

impl HighlightReads<'_, '_> {
    /// The row of the layout node of `node`, as DOM::Node::unsafe_layout_node() finds it: the row the arena has bound
    /// to the StyleNodeID of an element or a text node, or the viewport row for the document.
    fn row_of(&self, node: NodeRef) -> Option<NodeSlotId> {
        let row = if node.node_type() == NodeType::DOCUMENT_NODE {
            self.identities.bound_viewport_row()
        } else if node.is_element() || is_text(node) {
            node.read(&*self.main_thread)
                .core()
                .style_node_id()
                .and_then(|style_node| self.identities.bound_row(style_node))
        } else {
            None
        };
        row.filter(|&row| self.identities.shell_facts(row).is_some())
    }

    fn viewport_row(&self) -> NodeSlotId {
        self.row_of(self.document).unwrap_or(NodeSlotId::INVALID)
    }

    /// The entry of `container` in the highlight state `state`, if it has a box to paint it.
    fn highlight_entry(&self, container: NodeRef, state: u8) -> Option<FfiSelectionEntry> {
        let row = self.row_of(container)?;
        let is_text_node_entry = is_text(container);
        if !is_text_node_entry && !render_state_has_paintable_row(self.host, row) {
            return None;
        }
        Some(FfiSelectionEntry {
            is_text_node_entry,
            layout_node: row,
            state,
        })
    }
}

fn is_text(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::Text)
}

fn child_at_index(node: NodeRef, index: u32) -> Option<NodeRef> {
    core::iter::successors(node.first_child(), |child| child.next_sibling()).nth(index as usize)
}

/// The node after `node` in tree order that does not leave `stay_within`, as DOM::Node::next_in_pre_order() walks.
pub(crate) fn next_in_pre_order(node: NodeRef, stay_within: NodeRef) -> Option<NodeRef> {
    if let Some(first_child) = node.first_child() {
        return Some(first_child);
    }
    if let Some(next_sibling) = node.next_sibling() {
        return Some(next_sibling);
    }
    let mut current = node.parent();
    while let Some(ancestor) = current {
        if ancestor == stay_within {
            return None;
        }
        if let Some(next_sibling) = ancestor.next_sibling() {
            return Some(next_sibling);
        }
        current = ancestor.parent();
    }
    None
}

/// Calls `callback` with each node of the range from (`start_container`, `start_offset`) to (`end_container`,
/// `end_offset`) that `is_excluded` leaves, and the highlight state it is in.
fn for_each_node_in_highlight_range(
    reads: &mut HighlightReads<'_, '_>,
    (start_container, start_offset): (NodeRef, u32),
    (end_container, end_offset): (NodeRef, u32),
    mut is_excluded: impl FnMut(&mut HighlightReads<'_, '_>, NodeRef) -> bool,
    mut callback: impl FnMut(&mut HighlightReads<'_, '_>, NodeRef, u8),
) {
    // 2. If the selection starts and ends in the same node:
    if start_container == end_container {
        // 1. If the selection starts and ends at the same offset, return.
        if start_offset == end_offset {
            // NOTE: A zero-length selection should not be visible.
            return;
        }

        // 2. If it's a text node, mark it as StartAndEnd and return.
        if is_text(start_container) && !is_excluded(reads, start_container) {
            callback(reads, start_container, SELECTION_STATE_START_AND_END);
            return;
        }
    }

    // 3. Mark the selection start node as Start (if text) or Full (if anything else).
    if !is_excluded(reads, start_container) && reads.row_of(start_container).is_some() {
        if is_text(start_container) {
            callback(reads, start_container, SELECTION_STATE_START);
        } else {
            callback(reads, start_container, SELECTION_STATE_FULL);
        }
    }

    // 4. Mark the nodes between the start and end of the selection as Full.
    let mut start_at = child_at_index(start_container, start_offset);
    // If the start container has no child at that index, nothing of what it holds is in the range, and we need to start
    // on the node right after it. If the end container holds nothing after it, there is no node to mark.
    if start_at.is_none() {
        let mut node = Some(start_container);
        while let Some(current) = node {
            if current == end_container || start_at.is_some() {
                break;
            }
            start_at = current.next_sibling();
            node = current.parent();
        }
    }

    let stop_at = child_at_index(end_container, end_offset);
    // Only stop at the end container if it has no children that may need to be included.
    let end_container_has_children = end_container.first_child().is_some();
    let mut node = start_at;
    while let Some(current) = node {
        if Some(current) == stop_at || (current == end_container && !end_container_has_children) {
            break;
        }
        if !is_excluded(reads, current) {
            callback(reads, current, SELECTION_STATE_FULL);
        }
        node = next_in_pre_order(current, end_container);
    }

    // 5. Mark the selection end node as End if it is a text node.
    if !is_excluded(reads, end_container) && is_text(end_container) && reads.row_of(end_container).is_some() {
        callback(reads, end_container, SELECTION_STATE_END);
    }
}

/// The start and end of `range`.
fn boundary_points(main_thread: &MainThread<'_>, range: &RangeCell) -> ((NodeRef, u32), (NodeRef, u32)) {
    let ((start, start_offset), (end, end_offset)) = super::range::range_boundary_points(main_thread, range);
    ((start.into(), start_offset), (end.into(), end_offset))
}

/// Hands the render state of `document` the boxes its selection `range` highlights, or clears the selection highlight
/// where `range` is null. Runs no script.
///
/// # Safety
///
/// `host` must be the host of the live document `document`, `range` must be null or live, and the call must be made on
/// the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_paint_selection_states(
    document: &NodeCell,
    host: &DocumentHost,
    read: &BegunRead,
    range: Option<&RangeCell>,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread(host) };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    let mut reads = HighlightReads {
        main_thread: &mut main_thread,
        host,
        document,
        identities: host.row_identities(read),
    };
    let viewport = reads.viewport_row();
    let Some(range) = range else {
        clear_selection(host, viewport);
        return;
    };
    let (start, end) = boundary_points(reads.main_thread, range);

    // https://drafts.csswg.org/css-ui/#valdef-user-select-none
    // "The content of the element must be excluded from selection by [...] the selection methods of the Selection API
    // and the like." We honor this by leaving such nodes at SelectionState::None — even when they fall inside the
    // range. So, the selection highlight skips them.
    // NB: A collapsed selection walks no nodes, so the rows are only fetched once a node asks for them.
    let mut rows: Option<Rc<RowSnapshot>> = None;
    let is_excluded_from_selection = |reads: &mut HighlightReads<'_, '_>, node: NodeRef| {
        if is_inert(node) {
            return true;
        }
        reads.row_of(node).is_some_and(|row| {
            let rows = rows.get_or_insert_with(|| host.fresh_rows(read));
            box_user_select_used_value(reads.main_thread, reads.document, rows, row) == user_select::NONE
        })
    };

    let mut entries = Vec::new();
    for_each_node_in_highlight_range(
        &mut reads,
        start,
        end,
        is_excluded_from_selection,
        |reads, node, state| entries.extend(reads.highlight_entry(node, state)),
    );
    apply_selection(host, viewport, entries.into(), start.1 as usize, end.1 as usize);
}

/// Hands the render state of `document` the boxes its find-in-page matches highlight: each of `highlighted_matches`
/// but `active_match`, then `active_match`, which paints over the dim of the page where `active_match_is_painted_over_dim`.
/// Runs no script.
///
/// # Safety
///
/// `host` must be the host of the live document `document`, the ranges must be live, and the call must be made on the
/// main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_paint_search_text_states(
    document: &NodeCell,
    host: &DocumentHost,
    read: &BegunRead,
    active_match: Option<&RangeCell>,
    highlighted_matches: ak::Span<'_, super::range::RangeRef>,
    active_match_is_painted_over_dim: bool,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread(host) };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    let mut reads = HighlightReads {
        main_thread: &mut main_thread,
        host,
        document,
        identities: host.row_identities(read),
    };

    let mut ranges = Vec::new();
    let mut entries = Vec::new();
    let mut append_range = |reads: &mut HighlightReads<'_, '_>, range: &RangeCell, is_current: bool| {
        let first_entry = entries.len();
        let (start, end) = boundary_points(reads.main_thread, range);
        for_each_node_in_highlight_range(
            reads,
            start,
            end,
            |_, _| false,
            |reads, node, state| {
                if is_text(node) {
                    entries.extend(reads.highlight_entry(node, state));
                }
            },
        );
        if entries.len() == first_entry {
            return;
        }
        ranges.push(FfiSearchTextRange {
            first_entry,
            entry_count: entries.len() - first_entry,
            start_offset: start.1 as usize,
            end_offset: end.1 as usize,
            is_current,
            is_painted_over_dim: is_current && active_match_is_painted_over_dim,
        });
    };
    let active_match_pointer = active_match.map_or(std::ptr::null(), |range| range as *const RangeCell);
    for range in highlighted_matches.as_slice() {
        let range = range.cell();
        if !std::ptr::eq(range, active_match_pointer) {
            append_range(&mut reads, range, false);
        }
    }
    if let Some(active_match) = active_match {
        append_range(&mut reads, active_match, true);
    }
    let viewport = reads.viewport_row();
    apply_search_text(host, viewport, ranges.into(), entries.into());
}

/// Hands the render state of `document` the boxes of the text its spelling markers mark. Runs no script.
///
/// # Safety
///
/// `host` must be the host of the live document `document`, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_paint_spelling_error_states(document: &NodeCell, host: &DocumentHost, read: &BegunRead) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread(host) };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    let reads = HighlightReads {
        main_thread: &mut main_thread,
        host,
        document,
        identities: host.row_identities(read),
    };
    let mut errors = Vec::new();
    for_each_spelling_marked_text(reads.main_thread, document, |text, markers| {
        let Some(row) = reads.row_of(text) else {
            return;
        };
        errors.extend(markers.iter().map(|marker| FfiSpellingError {
            layout_node: row,
            start_offset: marker.start,
            end_offset: marker.end,
        }));
    });
    let viewport = reads.viewport_row();
    apply_spelling_errors(host, viewport, errors.into());
}

/// Hands the render state of `document` the boxes its custom highlights highlight. The highlights come in stacking
/// order, each named by the raw identity of an AK::Utf16String in `highlight_names`, and each of `ranges` is a
/// paintable range of the highlight `range_highlights` gives at the same index. A highlight that covers nothing takes
/// no layer. Runs no script.
///
/// # Safety
///
/// `host` must be the host of the live document `document`, the ranges must be live, the names must stay alive for the
/// call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_paint_custom_highlight_states(
    document: &NodeCell,
    host: &DocumentHost,
    read: &BegunRead,
    highlight_names: ak::Span<'_, usize>,
    ranges: ak::Span<'_, super::range::AbstractRangeRef>,
    range_highlights: ak::Span<'_, u32>,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread(host) };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    let mut reads = HighlightReads {
        main_thread: &mut main_thread,
        host,
        document,
        identities: host.row_identities(read),
    };
    let ranges = ranges.as_slice();
    let range_highlights = range_highlights.as_slice();
    let mut layers = Vec::new();
    let mut text_entries = Vec::new();
    let mut replaced_entries = Vec::new();
    let mut next_range = 0;
    for (highlight, &name) in highlight_names.as_slice().iter().enumerate() {
        let layer = layers.len() as u32;
        let mut covers_something = false;
        while next_range < ranges.len() && range_highlights[next_range] as usize == highlight {
            let range = ranges[next_range].cell();
            next_range += 1;
            let (start, end) = boundary_points(reads.main_thread, range);
            for_each_node_in_highlight_range(
                &mut reads,
                start,
                end,
                |_, _| false,
                |reads, node, state| {
                    let Some(row) = reads.row_of(node) else {
                        return;
                    };
                    if is_text(node) {
                        let starts_in_node = state == SELECTION_STATE_START || state == SELECTION_STATE_START_AND_END;
                        let ends_in_node = state == SELECTION_STATE_END || state == SELECTION_STATE_START_AND_END;
                        text_entries.push(FfiCustomHighlightTextEntry {
                            layer,
                            layout_node: row,
                            start_offset: if starts_in_node { start.1 as usize } else { 0 },
                            end_offset: if ends_in_node { end.1 as usize } else { usize::MAX },
                        });
                        covers_something = true;
                        return;
                    }
                    if reads
                        .identities
                        .shell_facts(row)
                        .is_some_and(|facts| facts.kind == NodeKind::ImageBox)
                        && render_state_has_paintable_row(reads.host, row)
                        && range_contains_node(reads.main_thread, range, node.read(&*reads.main_thread))
                    {
                        replaced_entries.push(FfiCustomHighlightReplacedEntry {
                            layer,
                            layout_node: row,
                        });
                        covers_something = true;
                    }
                },
            );
        }
        if covers_something {
            // SAFETY: The caller keeps the name alive for the call, and lends it without a reference of its own.
            let name = unsafe { ak::Utf16String::from_raw_borrowed(name) };
            let name = ak::Utf16FlyString::from_utf16_string(&name);
            // SAFETY: The fly string is alive for the call.
            layers.push(unsafe { intern(host, name.raw_identity()) });
        }
    }
    if text_entries.is_empty() && replaced_entries.is_empty() {
        render_state_clear_custom_highlights(host);
        return;
    }
    let viewport = reads.viewport_row();
    apply_custom_highlights(
        host,
        viewport,
        layers.into(),
        text_entries.into(),
        replaced_entries.into(),
    );
}

/// What a recording of `document` paints of its focused text control's selection, of its focused area element and of
/// its text fragment directives, which it reads off the document rather than the boxes.
pub(crate) struct DocumentRecordingFacts {
    pub focused_text_control: Option<FocusedTextControlSelection>,
    pub focused_area_outline: Option<FocusedAreaOutline>,
    pub text_fragment_indications: Box<[FfiTextFragmentIndicationRange]>,
}

/// The facts a recording of `document` reads off it, where `text_fragment_ranges` are the ranges of its text fragment
/// directives. Runs no script.
pub(crate) fn document_recording_facts(
    main_thread: &mut MainThread<'_>,
    document: &NodeCell,
    host: &DocumentHost,
    read: &BegunRead,
    text_fragment_ranges: &[super::range::RangeRef],
) -> DocumentRecordingFacts {
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, main_thread) };
    let focused_area = focused_area(document);
    let reads = HighlightReads {
        main_thread,
        host,
        document,
        identities: host.row_identities(read),
    };
    let focused_text_control = focused_area.filter(is_text_control).and_then(|text_control| {
        let text_node = text_node(&text_control)?;
        let core = text_control_core(&text_control);
        let (start, end) = (core.selection_start(), core.selection_end());
        if start == end {
            return None;
        }
        Some(FocusedTextControlSelection {
            text_node: reads.row_of(text_node)?,
            start: start as usize,
            end: end as usize,
        })
    });
    // The shapes of area elements in an image map associated with an img element that is being rendered and is not
    // inert. Focused area elements have no box of their own, so the image whose rendering makes the area's shape a
    // focusable area paints the focus outline along that shape, where the area's outline-style is auto.
    // https://html.spec.whatwg.org/multipage/interaction.html#focusable-area
    let focused_area_outline = focused_area
        .filter(|area| area.class_id() == NodeClassId::HTMLAreaElement)
        .and_then(|area| {
            let main_thread = &*reads.main_thread;
            let area_element = area.read(main_thread);
            let style = area_element.as_element()?.installed_style()?;
            if style.computed_values().misc_layout().outline_style != crate::css::css_enums::outline_style::AUTO {
                return None;
            }
            let image_row = |img| {
                reads
                    .row_of(img)
                    .filter(|&row| render_state_has_paintable_row(host, row))
            };
            let image = crate::html::image::first_image_associated_with_area(main_thread, area, |img| {
                image_row(img).is_some() && !is_inert(img)
            })
            .and_then(image_row)?;
            Some(FocusedAreaOutline {
                image,
                area: area_element.core().style_node_id()?.raw(),
            })
        });
    let mut text_fragment_indications = Vec::new();
    if !text_fragment_ranges.is_empty() {
        for_each_shadow_including_inclusive_descendant(document, &mut |node| {
            if !is_text(node) {
                return;
            }
            let Some(text_node) = reads.row_of(node).filter(|&row| {
                reads
                    .identities
                    .shell_facts(row)
                    .is_some_and(|facts| matches!(facts.kind, NodeKind::TextNode | NodeKind::GeneratedTextNode))
            }) else {
                return;
            };
            let main_thread = &*reads.main_thread;
            let text = node.read(main_thread);
            for range in text_fragment_ranges {
                let (start, end) = range_boundary_points(main_thread, range.cell());
                if !boundary_points_intersect_node(start, end, text) {
                    continue;
                }
                let start = if start.0 == text { start.1 as usize } else { 0 };
                let end = if end.0 == text { end.1 as usize } else { text.length() };
                if start < end {
                    text_fragment_indications.push(FfiTextFragmentIndicationRange { text_node, start, end });
                }
            }
        });
    }
    DocumentRecordingFacts {
        focused_text_control,
        focused_area_outline,
        text_fragment_indications: text_fragment_indications.into(),
    }
}
