/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the host registers with a document's layout arena: the callback tables it answers
//! through. None of it is data layout reads, so it is kept beside the arena rather than in it, and
//! it is reached only through the main thread token, which entry points mint from the handle C++
//! holds. Code that borrows the arena and is not handed a token cannot reach a callback.

use super::LayoutNodeArena;
use super::generated_image::GeneratedImage;
use super::layout_node_arena::{FfiStyleRecordHostCallbacks, ShellFactory};
use super::node_data::{NodeKind, NodeSlotId};
use super::style_images::StyleImages;
use super::update_layout::FfiLayoutUpdateHostCallbacks;
use crate::css::style::fast_hash::{FastMap as HashMap, FastSet as HashSet};
use crate::dom::entry_node::EntryNode;
use crate::dom::node_ref::NodeRef;
use crate::dom::weak_node::WeakNode;
use crate::painting::host::{FfiGeometryHostCallbacks, FfiPaintPreparationHostCallbacks};
use std::cell::Cell;
use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::NonNull;

/// What the shell factory needs to know of a row to make its layout node.
#[derive(Clone, Copy)]
pub(crate) struct ShellFacts {
    pub(crate) id: NodeSlotId,
    pub(crate) kind: NodeKind,
}

#[derive(Default)]
pub(crate) struct HostTables {
    /// The document of the host, once it made its layout arena.
    pub(super) document: Cell<Option<NodeRef>>,
    pub(super) layout_update_host: Cell<Option<FfiLayoutUpdateHostCallbacks>>,
    /// Makes the shell of an anonymous row the first time something asks for it.
    pub(super) shell_factory: Cell<Option<ShellFactory>>,
    pub(super) style_record_host: Cell<Option<FfiStyleRecordHostCallbacks>>,
    /// What the overflow pass tells the document once it has settled a box's scroll offset.
    pub(crate) geometry_host: Cell<Option<FfiGeometryHostCallbacks>>,
    /// What preparing the paint and hit testing properties asks of the document, and tells it.
    pub(crate) paint_preparation_host: Cell<Option<FfiPaintPreparationHostCallbacks>>,
    /// The document, once a trace of its layout began, for naming the boxes the trace mentions.
    pub(super) layout_traced_document: RefCell<Option<WeakNode>>,
    /// The image of generated content each row whose image comes from its style owns, made for the
    /// row and destroyed when the row is freed.
    pub(super) owned_image_providers: RefCell<HashMap<NodeSlotId, Box<GeneratedImage>>>,
    /// The images each row's style asks for, for a style that holds an image, dropped when the row
    /// is freed if the row did not drop them before.
    pub(crate) style_images: RefCell<HashMap<NodeSlotId, Box<StyleImages>>>,
    /// The layout node C++ made for each row something asked for one, which rows themselves do
    /// not name. A row is keyed with its generation, so a slot restamped before the layout node of
    /// the row it replaced is destroyed holds both apart.
    pub(crate) shells: RefCell<HashMap<NodeSlotId, NonNull<c_void>>>,
    /// Whether the document runs a layout update, which it does one at a time.
    pub(crate) update_layout_running: Cell<bool>,
    /// Whether the host gave the rows search text highlights that it has not cleared since.
    pub(crate) shows_search_text: Cell<bool>,
    /// Whether the host gave the rows spelling-error highlights that it has not cleared since.
    pub(crate) shows_spelling_errors: Cell<bool>,
    /// Whether the host gave the rows custom highlights that it has not cleared since.
    pub(crate) shows_custom_highlights: Cell<bool>,
    /// The rows the host gave layer image paint facts, which the arena drops with the row.
    pub(crate) rows_with_layer_image_paint_facts: RefCell<HashSet<NodeSlotId>>,
    /// The image resources the tree builds of the rounds the host was paid for owe the rows they stamped, which the
    /// host attaches once its layout update is over.
    pub(super) owed_images: RefCell<Vec<super::update_layout::OwedImage>>,
    /// The boxes that were scroll snap containers when they were built or their style changed, in the order they first
    /// were, which a re-snap snaps where they still are.
    pub(crate) scroll_snap_containers: RefCell<Vec<NodeSlotId>>,
    /// The boxes with an 'auto' used value of 'content-visibility', as the last layout tree change collected them.
    pub(crate) boxes_with_auto_content_visibility: RefCell<Vec<NodeSlotId>>,
    /// The traces of the recordings that landed since tracing began.
    pub(crate) recording_traces: RefCell<String>,
    /// The text rows that paint timing took that were not paintable yet but may be once their style or layout changes.
    /// A row that is gone is dropped the next time paint timing looks at the list.
    pub(crate) text_rows_pending_first_paint: RefCell<Vec<NodeSlotId>>,
    /// Whether paint timing had the layout stop noting the text rows that get new rendered text, once nothing reports
    /// them.
    pub(crate) stopped_noting_text_rows_for_first_paint: Cell<bool>,
    /// The resize the resizer of a box captured the pointer for.
    pub(crate) resize_action: RefCell<Option<crate::dom::cssom_view::ResizeAction>>,
}

/// Tells `host` its document, which owns the host, as it makes its layout arena.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_set_document(host: &crate::render_state::DocumentHost, document: EntryNode<'_>) {
    let (_, document) = document.enter();
    host.host_tables().document.set(Some(document));
}

impl HostTables {
    /// Notes that the box in `slot` is a scroll snap container, for the next re-snap to snap.
    pub(crate) fn register_scroll_snap_container(&self, slot: NodeSlotId) {
        let mut scroll_snap_containers = self.scroll_snap_containers.borrow_mut();
        if !scroll_snap_containers.contains(&slot) {
            scroll_snap_containers.push(slot);
        }
    }

    /// Whether the document made its layout arena, which registers the layout update host.
    pub(crate) fn has_layout_arena(&self) -> bool {
        self.layout_update_host.get().is_some()
    }

    pub(super) fn clear_callbacks(&self) {
        self.document.set(None);
        self.layout_update_host.set(None);
        self.shell_factory.set(None);
        self.style_record_host.set(None);
        self.geometry_host.set(None);
        self.paint_preparation_host.set(None);
    }

    /// The layout node of the row `facts` describes, made by the shell factory the first time
    /// something asks for it.
    pub(crate) fn shell_of(&self, facts: ShellFacts) -> *mut c_void {
        if let Some(shell) = self.shells.borrow().get(&facts.id) {
            return shell.as_ptr();
        }
        let Some((context, factory)) = self.shell_factory.get() else {
            return std::ptr::null_mut();
        };
        assert!(
            !crate::stage_thread::render_thread().is_current(),
            "a layout node is made on the main thread, whose heap it is allocated from"
        );
        // SAFETY: Registration and unregistration keep the factory context live. The factory's
        // layout node attaches itself to the table, which no borrow is held of across the call.
        unsafe { factory(context, facts.id, facts.kind) };
        self.shells
            .borrow()
            .get(&facts.id)
            .map_or(std::ptr::null_mut(), |shell| shell.as_ptr())
    }

    /// Records the layout node C++ made for the row `id`.
    pub(crate) fn attach_shell(&self, id: NodeSlotId, shell: *mut c_void) {
        let shell = NonNull::new(shell).expect("a row was given a null layout node");
        let previous = self.shells.borrow_mut().insert(id, shell);
        assert!(previous.is_none(), "a row was given a second layout node");
    }

    /// Gives `slot` the image of generated content it owns. A row is given one once, while it is
    /// built.
    pub(crate) fn set_owned_image_provider(&self, slot: NodeSlotId, image: Box<GeneratedImage>) {
        let previous = self.owned_image_providers.borrow_mut().insert(slot, image);
        assert!(previous.is_none(), "a row was given a second owned image provider");
    }

    /// Calls `callback` with the image of generated content `slot` owns, if any, and answers what it answers. The
    /// callback may read the image data, which can update the style of the document of an SVG image, but it frees no
    /// row of this document.
    pub(crate) fn with_owned_image<R>(
        &self,
        slot: NodeSlotId,
        callback: impl FnOnce(&GeneratedImage) -> R,
    ) -> Option<R> {
        let image = self
            .owned_image_providers
            .borrow()
            .get(&slot)
            .map(|image| core::ptr::from_ref::<GeneratedImage>(image));
        // SAFETY: The row keeps its image until it is freed, which the callback does not do.
        image.map(|image| callback(unsafe { &*image }))
    }

    /// Tells the image of generated content `slot` owns, if any, that the row left the layout tree.
    pub(crate) fn tell_owned_image_provider_of_detach(&self, slot: NodeSlotId) {
        self.with_owned_image(slot, GeneratedImage::box_was_detached);
    }

    /// Drops the images the style of `slot` asks for, if any.
    pub(crate) fn drop_style_images(&self, slot: NodeSlotId) {
        // OPTIMIZATION: Every row that is freed comes here, and most documents have no such images.
        if self.style_images.borrow().is_empty() {
            return;
        }
        // NB: The images drop their client set as they go, which never re-enters the arena.
        let images = self.style_images.borrow_mut().remove(&slot);
        drop(images);
    }
}

/// The arena of a document's render state, and the layout stage's scratch beside it.
pub(crate) struct ArenaHandle {
    arena: LayoutNodeArena,
    layout_scratch: super::run_state::LayoutScratch,
}

impl ArenaHandle {
    pub(crate) fn new() -> Self {
        Self {
            arena: LayoutNodeArena::new(),
            layout_scratch: Default::default(),
        }
    }

    pub(crate) fn arena(&self) -> &LayoutNodeArena {
        &self.arena
    }

    /// A fork of the arena, linked to `engine`, the fork of its style engine. See [`crate::fork`].
    pub(crate) fn fork(&self, engine: crate::css::style::StyleEngineHandle) -> Self {
        Self {
            arena: self.arena.fork(engine),
            layout_scratch: self.layout_scratch.fork(),
        }
    }

    /// A fork of this fork that shares no row with it or with the arena it was made from, linked to `engine`, the detached
    /// fork of its style engine. A fork of a fork takes rows of its own, but for the memos of the layout passes, which it
    /// starts without.
    pub(crate) fn detached_fork(&self, engine: crate::css::style::StyleEngineHandle) -> Self {
        let mut fork = Self {
            arena: self.arena.fork(engine),
            layout_scratch: Default::default(),
        };
        fork.layout_scratch.apply_memo_invalidations(&mut fork.arena);
        fork
    }

    /// Lets go of what the layout passes work in, for a document that has not laid out in a while.
    pub(crate) fn trim_scratch(&mut self) {
        self.layout_scratch.trim();
    }

    /// Lets go of every memo the layout passes kept for the passes after them, for a document whose layout tree was torn
    /// down: the memos are those of boxes that are gone, which no later pass reuses, and a document that is destroyed
    /// lays out no more passes to drop them.
    pub(crate) fn drop_layout_memos(&mut self) {
        let layout_trace = std::mem::take(&mut self.layout_scratch.layout_trace);
        self.layout_scratch = Default::default();
        self.layout_scratch.layout_trace = layout_trace;
        // NB: This covers the slots of the arena again, as a pass leaves them covered, and lets go of the notes the
        //     arena kept for the memos.
        self.layout_scratch.apply_memo_invalidations(&mut self.arena);
    }

    /// The layout stage's own scratch.
    pub(crate) fn layout_scratch(&self) -> &super::run_state::LayoutScratch {
        &self.layout_scratch
    }

    pub(crate) fn arena_mut(&mut self) -> &mut LayoutNodeArena {
        &mut self.arena
    }

    /// The arena to write, beside the layout stage's scratch, which the stage maintains as it prepares and ends a pass.
    pub(crate) fn arena_mut_and_layout_scratch(
        &mut self,
    ) -> (&mut LayoutNodeArena, &mut super::run_state::LayoutScratch) {
        (&mut self.arena, &mut self.layout_scratch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::tree_mutation::UnplacedLayoutNode;
    use crate::stage::MainThread;

    fn object(address: usize) -> *mut c_void {
        std::ptr::without_provenance_mut(address)
    }

    #[test]
    fn a_restamped_slot_does_not_answer_with_the_layout_node_of_the_row_it_replaced() {
        use crate::layout::tree_mutation::{HostCalls, OwedHostWork};

        let host = crate::render_state::DocumentHost::for_test();
        let host_tables = host.host_tables();
        let main_thread = MainThread::for_test_with_host(&host);
        let mut arena = LayoutNodeArena::new();
        arena.queue_box_presence();
        let work = OwedHostWork::default();
        let freed = arena.allocate_for_test().slot;
        host_tables.attach_shell(freed, object(8));

        // A walk frees the row and stamps another in its slot before its host work is applied.
        HostCalls(&work).free_subtree(&mut arena, freed);
        let reused = arena.allocate_for_test().slot;
        assert_eq!(reused.slot_index(), freed.slot_index());
        assert!(host_tables.shells.borrow().get(&reused).is_none());
        assert_eq!(
            host_tables.shells.borrow().get(&freed).map(|shell| shell.as_ptr()),
            Some(object(8))
        );
        // The walk can ask for the new row's layout node before the old one is destroyed.
        host_tables.attach_shell(reused, object(16));

        work.resolve(&mut arena).pay(&main_thread);
        assert_eq!(
            host_tables.shells.borrow().get(&reused).map(|shell| shell.as_ptr()),
            Some(object(16))
        );
        assert_eq!(host_tables.shells.borrow().len(), 1);
        arena
            .free_subtree(reused)
            .destroy_shells_and_invoke_callbacks(&main_thread);
    }

    #[test]
    fn freeing_rows_destroys_exactly_their_layout_nodes() {
        let host = crate::render_state::DocumentHost::for_test();
        let host_tables = host.host_tables();
        let main_thread = MainThread::for_test_with_host(&host);
        let mut arena = LayoutNodeArena::new();
        let root = arena.allocate_for_test().slot;
        let child = arena.allocate_for_test().slot;
        let kept = arena.allocate_for_test().slot;
        arena.attach_child(root, UnplacedLayoutNode::new(child), NodeSlotId::INVALID);
        host_tables.attach_shell(child, object(8));
        host_tables.attach_shell(kept, object(16));

        arena
            .free_subtree(root)
            .destroy_shells_and_invoke_callbacks(&main_thread);
        assert!(host_tables.shells.borrow().get(&child).is_none());
        assert_eq!(
            host_tables.shells.borrow().get(&kept).map(|shell| shell.as_ptr()),
            Some(object(16))
        );
        arena
            .free_subtree(kept)
            .destroy_shells_and_invoke_callbacks(&main_thread);
        assert_eq!(host_tables.shells.borrow().len(), 0);
    }
}
