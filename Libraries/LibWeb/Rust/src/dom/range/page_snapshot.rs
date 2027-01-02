/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The live ranges of a page in its file, https://dom.spec.whatwg.org/#concept-live-range

use libsnapshot_rust::{Loader, Refusal, Snapshot, StandsFor, Writer};

use super::*;
use crate::dom::page_snapshot::reference_to_node::ReferenceToNode;

#[derive(Snapshot)]
pub struct SavedRange {
    #[snapshot("start node")]
    start_node: ReferenceToNode,
    #[snapshot("start offset")]
    start_offset: u32,
    #[snapshot("end node")]
    end_node: ReferenceToNode,
    #[snapshot("end offset")]
    end_offset: u32,
}

impl StandsFor<LiveRangeCore> for SavedRange {
    fn of(range: &LiveRangeCore, _: &mut Writer<'_>) -> Self {
        // NB: The owner document is that of the start node.
        let LiveRangeCore {
            range,
            owner_document: _,
        } = range;
        // SAFETY: A range keeps its nodes alive.
        let reference = |node| ReferenceToNode(unsafe { NodeRef::from_pointer(node) });
        Self {
            start_node: reference(range.start_container()),
            start_offset: range.start_offset(),
            end_node: reference(range.end_container()),
            end_offset: range.end_offset(),
        }
    }

    /// Nothing moves the range before add_range_of_loaded_page().
    fn into_field(self, _: &mut Loader<'_>) -> Result<LiveRangeCore, Refusal> {
        let (start_node, end_node) = (self.start_node.0, self.end_node.0);
        Ok(LiveRangeCore {
            range: RangeCore::new(
                (start_node.pointer(), self.start_offset),
                (end_node.pointer(), self.end_offset),
                RANGE_IS_LIVE,
            ),
            owner_document: NodeMember::new(start_node.document().pointer()),
        })
    }
}

/// To be called once the nodes have their children.
///
/// # Safety
///
/// `cell` must be the start of a live cell that holds `core`.
pub unsafe fn add_range_of_loaded_page(
    cx: impl OnMainThread,
    cell: NonNull<c_void>,
    core: &LiveRangeCore,
) -> Result<(), Refusal> {
    let main_thread = MainThread::of(cx);
    let (start_node, _) = core.range.start(&main_thread);
    let (end_node, _) = core.range.end(&main_thread);
    let is_at_doctype = [start_node, end_node]
        .iter()
        .any(|node| node.node_type() == NodeType::DOCUMENT_TYPE_NODE);
    if is_at_doctype || !static_range_is_valid(&main_thread, &core.range) {
        return Err(Refusal::damaged("a range starts or ends where no range can"));
    }
    // SAFETY: Guaranteed by the caller.
    unsafe { register_live_range(cell, core) };
    Ok(())
}

/// Whether the document has a selection with a range, https://w3c.github.io/selection-api/#dfn-selection
pub(crate) fn has_range_of_selection(document: NodeRef) -> bool {
    let mut has_one = false;
    let live_ranges = document.document_core().live_ranges();
    // SAFETY: As in for_each_live_range(), and nothing else reads the DOM while it is written.
    unsafe {
        live_ranges
            .for_each_core(|range: &LiveRangeCore| has_one |= range.range.has_flag(RANGE_IS_ASSOCIATED_WITH_SELECTION));
    }
    has_one
}
