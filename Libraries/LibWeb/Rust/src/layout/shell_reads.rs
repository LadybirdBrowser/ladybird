/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the host asks about the rows of its document's layout: what a layout node asks about its own row (its flags,
//! links and style), the row a node is bound to, and the shape and paint facts of a row. The host answers from the rows
//! the document's render state published, which it asks for again only after the host wrote them, so none of these
//! reaches the arena. What a row is and the row a node is bound to are read through [`RowIdentities`], which the host
//! reads again only after a write that changed them: installing a style, which a style update does for every element
//! it restyles, does not.
//!
//! The entries that find the layout node of an element, a document or a row take the read the host began, and the
//! reads of a node found so spend that read (see [`NodeRead`]).

use super::node_data::{FfiNodeLink, LayoutStyleRef, NodeKind, NodeSlotId};
use super::row_reads::{RowIdentities, RowSnapshot};
use crate::css::style::tree::StyleNodeID;
use crate::painting::paint_read::{PaintRead, PaintSource};
use crate::render_state::{BegunRead, DocumentHost, RenderWait};
use libcompositing_rust::css_pixels::CssPixelPoint;
use std::ffi::c_void;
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

/// What each row of `host`'s document is, and the row each node is bound to, as of every write the host made, spending
/// `wait`.
fn identities(host: &DocumentHost, wait: impl RenderWait) -> RowIdentities {
    host.row_identities(wait)
}

#[unsafe(no_mangle)]
pub extern "C" fn layout_row_flags(host: &DocumentHost, id: NodeSlotId) -> u32 {
    rows(host, node_read()).flags(id)
}

/// The row's flags that say what node it stands for (see [`super::node_data::NodeFlag::IDENTITY`]); every other flag
/// reads as unset.
#[unsafe(no_mangle)]
pub extern "C" fn layout_row_identity_flags(host: &DocumentHost, id: NodeSlotId) -> u32 {
    identities(host, node_read()).identity_flags(id)
}

/// The layout node of the row `id` links to, made if nothing has asked for it yet, or null.
#[unsafe(no_mangle)]
pub extern "C" fn layout_row_link_shell(host: &DocumentHost, id: NodeSlotId, link: FfiNodeLink) -> *mut c_void {
    let linked = rows(host, node_read()).link(id, link);
    shell_of(host, node_read(), (!linked.is_invalid()).then_some(linked))
}

/// What kind of box the row holds.
#[unsafe(no_mangle)]
pub extern "C" fn layout_row_kind(host: &DocumentHost, id: NodeSlotId) -> NodeKind {
    identities(host, node_read())
        .shell_facts(id)
        .map_or(NodeKind::Unset, |facts| facts.kind)
}

#[unsafe(no_mangle)]
pub extern "C" fn layout_row_generated_for(host: &DocumentHost, id: NodeSlotId) -> u8 {
    identities(host, node_read()).generated_for(id)
}

/// The style node of the row, or 0 for a row that is gone or carries none.
#[unsafe(no_mangle)]
pub extern "C" fn layout_row_style_node(host: &DocumentHost, id: NodeSlotId) -> u32 {
    identities(host, node_read())
        .style_node(id)
        .map_or(0, crate::css::style::tree::StyleNodeID::raw)
}

pub(crate) fn layout_row_style(host: &DocumentHost, id: NodeSlotId) -> Option<LayoutStyleRef> {
    styles(host, id, node_read()).style(id)
}

pub(crate) fn row_is_fragmented_inline(host: &DocumentHost, id: NodeSlotId) -> bool {
    rows(host, node_read()).is_fragmented_inline(id)
}

/// Answers `read` from the rows of `host`'s document through the paint side's reads, for a layout node the host holds.
fn read_rows<R>(host: &DocumentHost, read: impl FnOnce(&PaintSource<'_>) -> R) -> R {
    host.read_rows(node_read(), false, read)
}

/// The layout node of the live row `id`, made if nothing has asked for it yet, or null for none, spending `wait`.
fn shell_of(host: &DocumentHost, wait: impl RenderWait, id: Option<NodeSlotId>) -> *mut c_void {
    let Some(id) = id else {
        return std::ptr::null_mut();
    };
    bound_shell(host, wait, |_| Some(id))
}

/// The layout node of the live row `bound` finds among what each row is and the row each node is bound to, made if
/// nothing has asked for it yet, or null for none, spending `wait`: the identities are read once for both.
fn bound_shell(
    host: &DocumentHost,
    wait: impl RenderWait,
    bound: impl FnOnce(&RowIdentities) -> Option<NodeSlotId>,
) -> *mut c_void {
    let facts = {
        let identities = identities(host, wait);
        bound(&identities).and_then(|id| identities.shell_facts(id))
    };
    let Some(facts) = facts else {
        return std::ptr::null_mut();
    };
    // The factory reads the rows again, through the shared host.
    host.host_tables().shell_of(facts)
}

/// The layout node of the row the element or text node with `style_node` is bound to, made if nothing has asked for it
/// yet, or null if the node has no row.
#[unsafe(no_mangle)]
pub extern "C" fn layout_row_bound_shell(host: &DocumentHost, read: &BegunRead, style_node: u32) -> *mut c_void {
    let Some(style_node) = StyleNodeID::from_raw(style_node) else {
        return std::ptr::null_mut();
    };
    bound_shell(host, read, |identities| identities.bound_row(style_node))
}

/// The layout node of the row the pseudo-element of kind `generated_for` on the element with `style_node` is bound to,
/// made if nothing has asked for it yet, or null.
#[unsafe(no_mangle)]
pub extern "C" fn layout_row_bound_pseudo_element_shell(
    host: &DocumentHost,
    read: &BegunRead,
    style_node: u32,
    generated_for: u8,
) -> *mut c_void {
    let Some(style_node) = StyleNodeID::from_raw(style_node) else {
        return std::ptr::null_mut();
    };
    bound_shell(host, read, |identities| {
        identities.bound_pseudo_element_row(style_node, generated_for)
    })
}

/// The layout node of the viewport row the document is bound to, made if nothing has asked for it yet, or null.
#[unsafe(no_mangle)]
pub extern "C" fn layout_row_bound_viewport_shell(host: &DocumentHost, read: &BegunRead) -> *mut c_void {
    bound_shell(host, read, RowIdentities::bound_viewport_row)
}

/// The row of the box whose content box the row is laid out against, or the invalid slot. It makes no layout node.
pub(crate) fn layout_row_containing_block_if_live(host: &DocumentHost, id: NodeSlotId) -> NodeSlotId {
    read_rows(host, |rows| rows.node_containing_block_if_live(id)).unwrap_or(NodeSlotId::INVALID)
}

/// The layout node of the row whose paintable row `slot` is, or null when the row has none.
#[unsafe(no_mangle)]
pub extern "C" fn layout_row_paintable_layout_node_shell(
    host: &DocumentHost,
    read: &BegunRead,
    slot: NodeSlotId,
) -> *mut c_void {
    let populated = rows(host, read).paintable.paintable_row_is_populated(slot);
    shell_of(host, read, populated.then_some(slot))
}
