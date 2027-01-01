/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The FFI entry points of the parent module that mint a main thread token. The token's marker
//! can be made only here, and this module is private, so the parent's own code can neither mint
//! a token nor call an entry that does.

use super::*;
use crate::animations::compositor_timers::stop_compositor_animation_timers;
use crate::css::style::sheet_input::host_if_made;
use crate::dom::cssom_view::forced_read;
use crate::dom::document::is_fully_active;
use crate::dom::entry_node::EntryNode;
use crate::dom::node_ref::NodeRef;
use crate::layout::layout_changes::{LayoutWrite, set_needs_full_layout_tree_update};
use crate::painting::paint_read::GeometryRead;
use crate::render_state::DocumentHost;

crate::stage::main_thread_ffi_entries!();

#[cfg(test)]
mod tests {
    use super::render_state_node_is_live;
    use crate::css::style::tree::StyleNodeID;
    use crate::layout::layout_changes::queue_detach_for_removal;
    use crate::layout::node_data::{GENERATED_FOR_BEFORE, NodeKind, NodeSlotId};
    use crate::render_state::{ScriptForcedRead, TestHost};

    #[test]
    fn queued_detach_for_removal_is_applied_before_asking_whether_a_row_is_live() {
        let test_host = TestHost::new();
        let host = test_host.host();
        let (child_node, parent, before) = host.run(ScriptForcedRead::for_test(), true, |state| {
            let mut identities = [0; 2];
            state.engine_mut().allocate_style_nodes(&mut identities);
            let [parent_node, child_node] = identities.map(|raw| StyleNodeID::from_raw(raw).unwrap());
            let arena = state.arena_mut();
            let parent = arena.allocate_for_test().slot;
            let child = arena.allocate_for_test().slot;
            let before = arena.allocate_for_test().slot;
            arena.write_shape(parent).set_kind(NodeKind::BlockContainer);
            arena.write_shape(child).set_kind(NodeKind::BlockContainer);
            arena.write_shape(before).set_kind(NodeKind::InlineNode);
            arena.set_style_node_for_test(parent, Some(parent_node));
            arena.set_style_node_for_test(child, Some(child_node));
            arena.bind_row(parent);
            arena.bind_row(child);
            arena.stamp_pseudo_element_box(before, child_node, GENERATED_FOR_BEFORE);
            arena.insert_child(parent, child, NodeSlotId::INVALID);
            arena.insert_child(child, before, NodeSlotId::INVALID);
            (child_node, parent, before)
        });
        let read = host.read_for_test();
        assert!(render_state_node_is_live(host, read, before));

        // The removed element's pseudo-element boxes go with the queued detach.
        queue_detach_for_removal(host, Box::new([child_node.raw()]));
        // A recording can still name the ::before box. Asking for it must apply the detach before answering.
        assert!(!render_state_node_is_live(host, read, before));
        host.run(ScriptForcedRead::for_test(), true, |state| {
            state.arena_mut().free_subtree(parent)
        })
        .tell_host(&crate::stage::MainThread::for_test_with_host(host));
    }
}

/// Whether the row is live.
pub(crate) fn render_state_node_is_live(
    host: &DocumentHost,
    read: &crate::render_state::BegunRead,
    id: NodeSlotId,
) -> bool {
    if let Some(identities) = host.known_row_identities() {
        return identities.row_facts(id).is_some();
    }
    read_arena(host, read, id, |arena, id| {
        arena.node_kind_if_live(id).is_some_and(|kind| kind != NodeKind::Unset)
    })
}

/// The anonymous rows below the row inherit its style again, which the host hears of once the host has its next
/// job back. A table box, which `is_table_box` says the row's style makes it, may itself take a record the arena derives
/// as its wrapper inherits its style again, which the host hears of before it goes on.
pub(crate) fn render_state_reinherit_anonymous_descendants(
    _: &mut MainThread<'_>,
    host: &DocumentHost,
    node: NodeSlotId,
    is_table_box: bool,
) {
    if is_table_box {
        // SAFETY: The caller shows that it is on the main thread.
        unsafe { write_and_pay(host, node_read(), LayoutWrite::ReinheritAnonymousDescendants { node }) };
        return;
    }
    host.queue_change(crate::render_state::ArenaChange::ReinheritAnonymousDescendants(node));
}

/// The anonymous boxes that give the text of the `display: contents` element `element` its style take it again, which
/// the host hears of once the host has its next job back.
pub(crate) fn render_state_reinherit_display_contents_text(host: &DocumentHost, element: u32) {
    let Some(element) = StyleNodeID::from_raw(element) else {
        return;
    };
    host.queue_change(crate::render_state::ArenaChange::ReinheritDisplayContentsText(element));
}

/// Each `::first-letter` box whose element containing the letter took another style, and the content of each line that
/// rules for `::first-line` apply to, takes its style again, which the host hears of once the host has its next
/// job back.
pub(crate) fn render_state_refresh_line_and_letter_styles(host: &DocumentHost) {
    if host.line_and_letter_styles_may_be_derived() {
        host.queue_change(crate::render_state::ArenaChange::RefreshLineAndLetterStyles);
    }
}

/// The viewport and the boxes of the root element and its body take the styles viewport propagation gives them, which
/// the host hears of before it goes on.
pub(crate) fn render_state_propagate_root_styles_to_viewport(_: &mut MainThread<'_>, host: &DocumentHost) {
    // SAFETY: The caller shows that it is on the main thread.
    unsafe { write_and_pay(host, node_read(), LayoutWrite::PropagateRootStylesToViewport) };
}

/// Has the render state of `host`'s document make `write`, pays what the write owes the host, and answers whether the
/// subtree it dropped was attached.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread.
unsafe fn write_and_pay(host: &DocumentHost, wait: impl crate::render_state::RenderWait, write: LayoutWrite) -> bool {
    let written = crate::layout::layout_changes::write(wait, host, write);
    // SAFETY: Guaranteed by the entry point's contract.
    let mut main_thread = unsafe { main_thread(host) };
    written.host_work.pay(&mut main_thread);
    written.was_attached
}

/// Tears down the layout tree of `document`, if it has one. A frame in flight lands first, and the host is paid the
/// layout round it ran, whose build may have replaced boxes the host still holds. Then every row of the subtree the
/// layout root heads is prepared for leaving the layout tree, and the subtree is freed.
pub(crate) fn tear_down_layout_tree(_: &mut MainThread<'_>, document: NodeRef) {
    // NB: A document that needed no render state yet never built a layout tree.
    let Some(host) = host_if_made(document) else {
        return;
    };
    let read = host.begun_read_of_script_call(forced_read());
    if host.has_made_state() {
        host.take_frame_in_with(read);
        if let Some(round) = host.take_flown_round() {
            // SAFETY: The caller shows that it is on the main thread.
            round.pay(&mut unsafe { main_thread(host) }, host, read);
        }
        let root = read_arena(host, read, (), |arena, ()| arena.layout_root());
        if render_state_node_is_live(host, read, root) {
            // SAFETY: The caller shows that it is on the main thread.
            unsafe {
                write_and_pay(host, read, LayoutWrite::PrepareSubtreeForDetach { root });
                write_and_pay(host, read, LayoutWrite::DropSubtree { root });
            }
        }
        host.ask(read, |state| state.arena_handle_mut().drop_layout_memos());
    }
    host.host_tables().adopted_hit_test_items.set(None);
    document.document_core().has_paint_state.set(false);
    set_needs_full_layout_tree_update(host);
}

/// Lets go of the layout tree of `document`, which is being finalized, and has its host forget it.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_finalize_layout(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter();
    let Some(host) = host_if_made(document) else {
        return;
    };
    host.host_tables().note_document_is_finalizing();
    tear_down_layout_tree(&mut main_thread, document);
    host.host_tables().forget_document();
    assert!(!host.has_made_state() || crate::render_state::devtools::live_slot_count(host) == 0);
}

/// Tears down the layout tree of the document of an SVG image, which dies.
#[unsafe(no_mangle)]
pub extern "C" fn rust_svg_image_document_tear_down_layout_tree(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter();
    tear_down_layout_tree(&mut main_thread, document);
}

/// Lets go of the layout tree of a hidden document, and of what it was painted with, until something needs them again.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_release_rendering_while_hidden(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter();
    // NB: Nothing renders a hidden document, and the next layout makes everything again. Its style stays, as scripts ask
    //     for that without a layout.
    if !document.document_core().is_hidden() || !is_fully_active(document) || !document.cpp_flags().has_layout_box() {
        return;
    }
    stop_compositor_animation_timers(document);
    tear_down_layout_tree_and_release_frames(&mut main_thread, document);
}

/// Tears down the layout tree of `document`, and lets go of the frames it presented and published.
pub(crate) fn tear_down_layout_tree_and_release_frames(main_thread: &mut MainThread<'_>, document: NodeRef) {
    tear_down_layout_tree(main_thread, document);
    if let Some(host) = host_if_made(document) {
        host.release_frames();
    }
}
