/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the host asks about the rows of its document's layout: the flags and the style of a row, and its shape and paint
//! facts. The host answers from the rows the document's render state published, which it asks for again only after the
//! host wrote them, so none of these reaches the arena.

use super::node_data::{LayoutStyleRef, NodeSlotId};
use super::row_reads::RowSnapshot;
use crate::painting::paint_read::{PaintRead, PaintSource};
use crate::render_state::{DocumentHost, RenderWait};
use libcompositing_rust::css_pixels::CssPixelPoint;
use std::rc::Rc;

crate::render_state::held_node_entries!();

/// Answers `answer` from the render state of `host`'s document and `args`, as of every write the host made, spending
/// `wait`.
pub(crate) fn read_arena<A, R>(
    host: &DocumentHost,
    wait: impl RenderWait,
    args: A,
    answer: fn(&mut super::LayoutNodeArena, A) -> R,
) -> R {
    host.ask(wait, |state| answer(state.arena_mut(), args))
}

/// What the row is scrolled to, as the document published it.
pub(crate) fn row_scroll_offset(host: &DocumentHost, slot: NodeSlotId) -> CssPixelPoint {
    read_arena(host, node_read(), slot, |arena, slot| arena.row_scroll_offset(slot))
}

/// The rows of `host`'s document as of every write the host made, spending `wait`.
fn rows(host: &DocumentHost, wait: impl RenderWait) -> Rc<RowSnapshot> {
    host.fresh_rows(wait)
}

/// The style record each row of `host`'s document has, as of every write the host made, for a read of the row `id`,
/// spending `wait`.
fn styles(host: &DocumentHost, id: NodeSlotId, wait: impl RenderWait) -> crate::layout::row_reads::RowStyles {
    host.row_styles_of(id, wait)
}

pub(crate) fn layout_row_flags(host: &DocumentHost, id: NodeSlotId) -> u32 {
    rows(host, node_read()).flags(id)
}

pub(crate) fn layout_row_style(host: &DocumentHost, id: NodeSlotId) -> Option<LayoutStyleRef> {
    styles(host, id, node_read()).style(id)
}

pub(crate) fn row_is_fragmented_inline(host: &DocumentHost, id: NodeSlotId) -> bool {
    rows(host, node_read()).is_fragmented_inline(id)
}

/// Answers `read` from the rows of `host`'s document through the paint side's reads.
fn read_rows<R>(host: &DocumentHost, read: impl FnOnce(&PaintSource<'_>) -> R) -> R {
    host.read_rows(node_read(), false, read)
}

/// The row of the box whose content box the row is laid out against, or the invalid slot.
pub(crate) fn layout_row_containing_block_if_live(host: &DocumentHost, id: NodeSlotId) -> NodeSlotId {
    read_rows(host, |rows| rows.node_containing_block_if_live(id)).unwrap_or(NodeSlotId::INVALID)
}
