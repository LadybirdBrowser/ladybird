/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The layout update: the style and layout stabilization loop a document runs before it can
//! answer geometry queries or paint. The steps that touch the DOM stay on the C++ host and
//! answer through a callback table registered once per arena.

use super::commit::{CommitMessageKind, CommitNotifications};
use super::commit_messages;
use super::committed_layout_reads::CommittedRect;
use super::formatting_context::{LayoutStageFacts, lay_out_boundaries, lay_out_root};
use super::host_tables::ShellFacts;
use super::layout_changes::{LayoutChange, LayoutWrite};
use super::layout_node_arena::{OwedImageResources, sync_enrolled_content_for_layout};
use super::node_data::{NodeFlag, NodeSlotId};
use super::node_facts;
use super::partial_relayout::FfiPartialRelayoutHostFacts;
use super::row_reads::RowIdentities;
use super::tree_builder::{TreeBuildAnswer, TreeBuildJob};
use super::tree_mutation::{HostWorkDue, OwedHostWork};
use super::tree_plan::GeneratedImage;
use super::{ArenaHandle, LayoutNodeArena};
use crate::abort_on_panic;
use crate::css::computed_value_views::StyleRecordGroups;
use crate::css::css_pixels::{CssPixelPoint, CssPixelRect};
use crate::css::style::engine_calls::{
    has_size_containers_needing_evaluation_after_layout, may_have_styles_decided_by_size_containers, with_engine,
};
use crate::css::style::tree::StyleNodeID;
use crate::css::style_value::StyleValueData;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::painting::host::FfiNodeIdentity;
use crate::painting::recording_slot::FlightLicense;
use crate::painting::style_queries::{handle_value, is_abstract_image};
use crate::render_state::{ArenaChange, BegunRead, DocumentHost};
use crate::stage::MainThread;
use crate::stage_thread::StopWord;
use std::ffi::c_void;

mod main_thread_entries;
pub(crate) use main_thread_entries::run_layout_update;

/// Runs `job`, a layout round of `host`'s document, on the document's render state, and answers what the round owes the
/// host, in `read`.
fn run_layout_round_job(host: &DocumentHost, read: &BegunRead, job: LayoutRoundJob) -> LayoutRoundAnswer {
    host.let_go_of_rows();
    // The host keeps what the job's inputs name until it has the answer.
    let (answer, rows) = host.run(read, true, move |state| {
        let mut answer = job.run(state.arena_handle_mut());
        answer.prepare_committed_layout_for_rendering(state.arena_mut());
        // The host reads what each box owed an image is from rows published with the answer.
        let rows = (!answer.owed_images.is_empty()).then(|| {
            state
                .arena_mut()
                .publish_row_snapshot(crate::layout::row_reads::MeasuredOverflow::None)
        });
        (answer, rows)
    });
    if let Some(rows) = rows {
        host.keep_rows(rows);
    }
    answer
}

/// Answers `answer` from the render state of `host`'s document and `args`, in `read`: the host's layout update reads it
/// between rounds, for whether the layout is up to date and what the next round's build needs.
fn read_arena<A, R>(host: &DocumentHost, read: &BegunRead, args: A, answer: fn(&mut LayoutNodeArena, A) -> R) -> R {
    host.ask(read, |state| answer(state.arena_mut(), args))
}

/// See [`LayoutNodeArena::is_in_skipped_contents`].
pub(crate) fn is_in_skipped_contents(host: &DocumentHost, read: &BegunRead, node: NodeSlotId) -> bool {
    read_arena(host, read, node, |arena, node| arena.is_in_skipped_contents(node))
}

/// See [`LayoutNodeArena::awaits_layout_in_skipped_contents`].
pub(crate) fn awaits_layout_in_skipped_contents(host: &DocumentHost, read: &BegunRead, node: NodeSlotId) -> bool {
    // OPTIMIZATION: Geometry reads ask this of every box in a document that ever had one skip its contents, as a closed
    //               details element does. The rows the host has tell that no box around this one does.
    if host.read_known_rows(|rows, _| rows.is_in_skipped_contents(node)) == Some(false) {
        return false;
    }
    read_arena(host, read, node, |arena, node| {
        arena.awaits_layout_in_skipped_contents(node)
    })
}

/// Whether the committed size of the box `node` of `host`'s document still holds while layout work is pending, in
/// `read`. See [`LayoutNodeArena::committed_box_size_holds`].
///
/// `chain` names the elements whose boxes the box is laid out in, from its own element up. `inherited_from` names every element
/// that the element of the box inherits its style through. None of those may be marked to have its box built again.
/// `viewport` is the viewport of the document now, where it is scrolled to and its size.
pub(crate) fn committed_box_size_holds(
    host: &DocumentHost,
    read: &BegunRead,
    node: NodeSlotId,
    chain: &[u32],
    inherited_from: &[u32],
    viewport: CssPixelRect,
    reads_block_size: bool,
) -> bool {
    committed_layout_answers_read(host, read, node, inherited_from, |arena| {
        arena.committed_box_size_holds(
            node,
            chain,
            (viewport.width.raw_value(), viewport.height.raw_value()),
            (viewport.x.raw_value(), viewport.y.raw_value()),
            reads_block_size,
        )
    })
}

/// How the committed border box of the box `node` still holds, with its place in the viewport, while layout work is
/// pending. A read of its client rects can then take them as they stand. See [`committed_box_size_holds`].
///
/// Where the committed place is a place in the document, the caller has to take the scroll offset of the viewport off
/// it.
pub(crate) fn committed_box_rect_holds(
    host: &DocumentHost,
    read: &BegunRead,
    node: NodeSlotId,
    chain: &[u32],
    inherited_from: &[u32],
    viewport: CssPixelRect,
) -> CommittedRect {
    let mut committed_rect = CommittedRect::DoesNotHold;
    committed_layout_answers_read(host, read, node, inherited_from, |arena| {
        committed_rect = arena.committed_box_rect_holds(
            node,
            chain,
            (viewport.width.raw_value(), viewport.height.raw_value()),
            (viewport.x.raw_value(), viewport.y.raw_value()),
        );
        committed_rect != CommittedRect::DoesNotHold
    });
    committed_rect
}

/// Whether the committed layout answers a read of the box `node`, as `holds` says of the boxes. `inherited_from` names
/// the elements that the element of the box inherits its style through. None of them may be marked to have its box
/// built again.
fn committed_layout_answers_read(
    host: &DocumentHost,
    read: &BegunRead,
    node: NodeSlotId,
    inherited_from: &[u32],
    holds: impl FnOnce(&mut LayoutNodeArena) -> bool,
) -> bool {
    let Some(checked_generation) =
        host.read_marks(|marks| marks.chain_allows_box_reuse(inherited_from).then(|| marks.generation()))
    else {
        return false;
    };
    host.ask(read, |state| {
        let arena = state.arena_mut();
        super::tree_builder::pending_build_keeps_boxes_of(arena, inherited_from, checked_generation)
            // NB: A layout round forgets the changes in skipped contents, which it does not lay out.
            && !arena.awaits_layout_in_skipped_contents(node)
            && holds(arena)
    })
}

/// The document-side steps of a layout update. Each callback receives the registered
/// `context`, the owning document, first and answers synchronously; any of them may run the
/// layout update of another document, so the loop holds no arena borrow across a call. The
/// methods below, which take the main thread token, are the only way to call them.
///
/// NB: The callbacks are typed as safe functions because the table only comes from the host's
///     `document_host_set_layout_update_host_callbacks`, whose contract keeps them callable with
///     `context` until they are cleared, and the private fields let nothing else call them.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct FfiLayoutUpdateHostCallbacks {
    context: *mut c_void,
    update_style: extern "C" fn(*mut c_void, &BegunRead),
    process_pending_list_item_renumbers: extern "C" fn(*mut c_void, &BegunRead),
    process_pending_top_layer_layout_changes: extern "C" fn(*mut c_void, &BegunRead),
    document_facts: extern "C" fn(*mut c_void, &BegunRead) -> FfiLayoutUpdateDocumentFacts,
    needs_style_update_after_layout: extern "C" fn(*mut c_void, &BegunRead) -> bool,
    /// Readies the document for a layout tree build, and answers the document's style, interned as a
    /// record, where the flag says the build may build the viewport, and 0 otherwise.
    prepare_layout_tree_build: extern "C" fn(*mut c_void, &BegunRead, bool) -> u64,
    /// Finishes a layout tree build once the host has been paid for it. The flag says the build replaced the tree,
    /// which is retired by then.
    finish_layout_tree_build: extern "C" fn(*mut c_void, bool),
    /// True when stale list-item counters marked more of the tree for a rebuild, given the DOM nodes whose subtrees the
    /// build rebuilt.
    reconcile_stale_list_item_counters_after_tree_build:
        extern "C" fn(*mut c_void, *const FfiNodeIdentity, usize) -> bool,
    /// Refreshes what derives from committed layout; the flag says whether the tree changed.
    after_layout_commit: extern "C" fn(*mut c_void, &BegunRead, bool),
    evaluate_pending_container_queries: extern "C" fn(*mut c_void, &BegunRead),
    /// Records that a layout update ran out of its exact bound, and answers what the document still has pending, for
    /// the panic that reports the failure, describing the elements the last unstyled-element report and the last
    /// rebuild request named, or 0 for none.
    record_stabilization_bound_failure: extern "C" fn(*mut c_void, &BegunRead) -> FfiStabilizationBoundFailureHostFacts,
    /// Whether a box is still owed the image resources a tree build came to owe it: not where the node it stands for
    /// left the tree since, nor where the element named by the StyleNodeID, the generator of a generated image box where
    /// it is not 0, went away. The box goes with the next build.
    owes_image_resources: extern "C" fn(*mut c_void, &BegunRead, NodeSlotId, u32) -> bool,
    /// Gives an image box the provider of the image of generated content it shows, the `<image>` style value, which
    /// the box owns.
    attach_generated_image: extern "C" fn(*mut c_void, NodeSlotId, *const c_void),
    /// Attaches the image resources a box's style asks for.
    attach_style_resources: extern "C" fn(*mut c_void, &BegunRead, NodeSlotId, FfiStyleImageFacts),
    /// Loads the style images of an element's box directly when the row needs no layout node.
    attach_style_images: extern "C" fn(*mut c_void, NodeSlotId, *const StyleRecordGroups, &NodeCell),
}

/// What the loop needs to know about the document at one point in time. Every host call can
/// change these, so the loop asks again after each one it depends on.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct FfiLayoutUpdateDocumentFacts {
    /// The document is its navigable's active document; an inactive document counts as laid out.
    pub document_is_active: bool,
    /// The document node or one of its descendants needs a layout tree update.
    pub document_needs_layout_tree_build: bool,
    /// A top layer membership change is waiting for the next pass.
    pub top_layer_work_pending: bool,
    pub should_collect_devtools_layout_data: bool,
    pub document_in_quirks_mode: bool,
    pub document_in_limited_quirks_mode: bool,
    /// Whether an `<svg>` document element is as big as the viewport whatever its width and height are, as in an SVG
    /// image or a document that an embed or object element shows.
    pub document_svg_fills_viewport: bool,
    pub suppresses_viewport_scrolling: bool,
    pub force_dark_enabled: bool,
    pub viewport_inline_size_raw: i32,
    pub viewport_block_size_raw: i32,
    /// Whether layout measures the inline size of the document's content, as for a page that is as big as its content.
    /// Only a full layout does, so every layout of such a document is one.
    pub measures_content_inline_size: bool,
    /// The document's style node, which a layout tree build walks from.
    pub document_style_node: u32,
    /// The document holds list owners whose item counters went stale without changing what they
    /// render, which it reconciles with what a layout tree build rebuilt before the tree lays out.
    pub has_stale_list_item_counters: bool,
}

impl FfiLayoutUpdateDocumentFacts {
    fn has_pending_layout_tree_changes(&self) -> bool {
        // A top layer change can arrive while a partial layout is in flight. Its boxes only get
        // marked for a tree build at the start of the next pass.
        self.document_needs_layout_tree_build || self.top_layer_work_pending
    }
}

/// What the document still has pending when a layout update runs out of its exact bound, as far as the host knows
/// without the render state: the work that can keep the update's passes going, named for the panic that reports the
/// failure.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct FfiStabilizationBoundFailureHostFacts {
    pub document_is_top_level: bool,
    pub needs_animated_style_update: bool,
    pub has_pending_style_update: bool,
    pub has_flown_style_update: bool,
    pub list_items_await_renumbering: bool,
    pub top_layer_membership_changes_pending: bool,
    pub document_needs_layout_tree_update: bool,
}

/// What one layout update was asked for.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct FfiLayoutUpdateInputs {
    pub reason_is_inspect_devtools_layout_data: bool,
    /// A document hosting template contents never needs layout.
    pub is_template_contents_document: bool,
}

impl FfiLayoutUpdateHostCallbacks {
    fn update_style(&self, _: &MainThread, read: &BegunRead) {
        (self.update_style)(self.context, read);
    }

    fn process_pending_list_item_renumbers(&self, _: &MainThread, read: &BegunRead) {
        (self.process_pending_list_item_renumbers)(self.context, read);
    }

    fn process_pending_top_layer_layout_changes(&self, _: &MainThread, read: &BegunRead) {
        (self.process_pending_top_layer_layout_changes)(self.context, read);
    }

    fn document_facts(&self, _: &MainThread, read: &BegunRead) -> FfiLayoutUpdateDocumentFacts {
        (self.document_facts)(self.context, read)
    }

    fn needs_style_update_after_layout(&self, _: &MainThread, read: &BegunRead) -> bool {
        (self.needs_style_update_after_layout)(self.context, read)
    }

    fn prepare_layout_tree_build(&self, _: &MainThread, read: &BegunRead, may_create_viewport: bool) -> Option<u64> {
        let record = (self.prepare_layout_tree_build)(self.context, read, may_create_viewport);
        (record != 0).then_some(record)
    }

    fn finish_layout_tree_build(&self, _: &MainThread, replaced_tree: bool) {
        (self.finish_layout_tree_build)(self.context, replaced_tree);
    }

    fn reconcile_stale_list_item_counters_after_tree_build(
        &self,
        _: &MainThread,
        rebuilt_roots: &[FfiNodeIdentity],
    ) -> bool {
        (self.reconcile_stale_list_item_counters_after_tree_build)(
            self.context,
            rebuilt_roots.as_ptr(),
            rebuilt_roots.len(),
        )
    }

    fn after_layout_commit(&self, _: &MainThread, host: &DocumentHost, read: &BegunRead, layout_tree_changed: bool) {
        // The round that committed the layout prepared it for rendering, but for the visual contexts, which update next.
        host.paint_preparation().visual_contexts_need_update.set(true);
        // The host knows without asking right after the round that committed it.
        let collects_boxes_with_auto_content_visibility = layout_tree_changed
            && match host.known_arena_facts() {
                Some(facts) => facts.may_have_auto_content_visibility,
                None => read_arena(host, read, (), |arena, ()| arena.may_have_auto_content_visibility()),
            };
        super::layout_changes::queue(host, LayoutChange::InvalidateSearchableText);
        (self.after_layout_commit)(self.context, read, layout_tree_changed);
        if collects_boxes_with_auto_content_visibility {
            let boxes = read_arena(host, read, (), |arena, ()| {
                let mut boxes = Vec::new();
                crate::painting::content_visibility::for_each_box_with_auto_content_visibility(
                    &arena.paintable_rows(),
                    arena.bound_viewport_row(),
                    |slot| boxes.push(slot),
                );
                boxes
            });
            *host.host_tables().boxes_with_auto_content_visibility.borrow_mut() = boxes;
        }
    }

    fn evaluate_pending_container_queries(&self, _: &MainThread, read: &BegunRead) {
        (self.evaluate_pending_container_queries)(self.context, read);
    }

    fn record_stabilization_bound_failure(
        &self,
        _: &MainThread,
        read: &BegunRead,
    ) -> FfiStabilizationBoundFailureHostFacts {
        (self.record_stabilization_bound_failure)(self.context, read)
    }

    /// A box that takes no paint facts from its element can do without a layout node even when its style
    /// holds images. The row owns its image observers, and a layout node made later binds to the same row.
    fn try_attach_style_resources_without_shell(
        &self,
        main_thread: &MainThread,
        host: &DocumentHost,
        read: &BegunRead,
        identities: &super::row_reads::RowIdentities,
        facts: ShellFacts,
        images: FfiStyleImageFacts,
    ) -> bool {
        let row = facts.id;
        if node_facts::kind_takes_paint_facts_from_element(facts.kind)
            || host.host_tables().shells.borrow().contains_key(&row)
        {
            return false;
        }
        // What another record holds says nothing of the one the row has now.
        let styles = host.row_styles_of(row, read);
        if styles.style_record(row) != images.style_record {
            return false;
        }
        let is_anonymous = identities.identity_flags(row) & NodeFlag::Anonymous as u32 != 0;
        let node = identities
            .style_node(row)
            .filter(|_| !is_anonymous)
            .and_then(|node| host.engine_memo().style_nodes.node(node));
        if node.is_some_and(|node| {
            node.class_id() == NodeClassId::HTMLImageElement
                && crate::html::image::associated_map_element(main_thread, node).is_some()
        }) {
            return false;
        }
        if !images.holds_image_values {
            // An earlier style may have installed images that must now be cleared.
            return !host.host_tables().style_images.borrow().contains_key(&row);
        }
        // Only a box whose element is still there takes its background images for that element. Generated
        // boxes and boxes the document styles for itself resolve their image owner on the layout node.
        let Some(element) = node.filter(|node| node.is_element() && identities.generated_for(row) == 0) else {
            return false;
        };
        let Some(style) = styles.style(row) else {
            return false;
        };
        (self.attach_style_images)(self.context, row, style.as_ptr(), element.cell());
        true
    }

    /// Hands the boxes the tree builds of the update stamped the image resources they are owed,
    /// in the order the builds came to owe them. Until now a box that owns its image's provider
    /// had no image; one handed a provider whose image is already there lays out again.
    fn attach_owed_image_resources(&self, main_thread: &MainThread, host: &DocumentHost, read: &BegunRead) {
        let owed = host.host_tables().owed_images.take();
        if owed.is_empty() {
            return;
        }
        // A later build of the update, or a write of the host, may have freed the row.
        let identities = host.row_identities(read);
        for OwedImage { row, owed, images } in owed {
            let Some(facts) = identities.shell_facts(row) else {
                continue;
            };
            if owed.owns_provider() {
                host.queue_change(ArenaChange::Layout(LayoutChange::HandOverOwnedProvider { node: row }));
            }
            let generator = match owed {
                OwedImageResources::GeneratedImage { generator, .. } => generator.raw(),
                OwedImageResources::StyleResources {
                    owns_content_replacement_image,
                } => {
                    if !owns_content_replacement_image
                        && self.try_attach_style_resources_without_shell(
                            main_thread,
                            host,
                            read,
                            &identities,
                            facts,
                            images,
                        )
                    {
                        continue;
                    }
                    0
                }
            };
            if !(self.owes_image_resources)(self.context, read, row, generator) {
                continue;
            }
            // A box that replaces its element's contents with a single image owns the provider that answers for it. The
            // image is named by the same style record the box was stamped from, and it loads before the resources the
            // rest of that style asks for.
            if let Some(image) = owned_image(host, read, &identities, row, owed) {
                (self.attach_generated_image)(self.context, row, core::ptr::from_ref(image).cast());
            }
            (self.attach_style_resources)(self.context, read, row, images);
        }
    }
}

/// The `<image>` of generated content that `row`, a box a tree build came to owe `owed`, shows and owns the provider of,
/// if any: the single image its content is replaced with, or for a generated image box, the `<image>` at an index of the
/// content or the `list-style-image` of the pseudo-element's box or marker whose style it inherits. A generated image
/// box's own style is that of an anonymous box, which names no image.
fn owned_image<'a>(
    host: &'a DocumentHost,
    read: &BegunRead,
    identities: &RowIdentities,
    row: NodeSlotId,
    owed: OwedImageResources,
) -> Option<&'a StyleValueData> {
    let (source, generated_image) = match owed {
        OwedImageResources::StyleResources {
            owns_content_replacement_image: true,
        } => (row, None),
        OwedImageResources::StyleResources { .. } => return None,
        OwedImageResources::GeneratedImage { style_box, image, .. } => (style_box, Some(image)),
    };
    // A later build of the update, or a write of the host, may have freed the box.
    identities.shell_facts(source)?;
    // SAFETY: The box's style outlives the host's reads of the update.
    let style = unsafe { host.row_styles_of(source, read).style(source)?.view() };
    let content_items = || match style.content_value()? {
        StyleValueData::Content(payload) => match payload.content.optional_data()? {
            StyleValueData::ValueList { values, .. } => Some(values.as_slice()),
            _ => None,
        },
        _ => None,
    };
    let image = match generated_image {
        None => content_items().filter(|items| items.len() == 1)?[0].optional_data()?,
        Some(GeneratedImage::Content(index)) => content_items()?.get(index as usize)?.optional_data()?,
        Some(GeneratedImage::ListStyleImage) => handle_value(&style.inherited_list().list_style_image)?,
    };
    is_abstract_image(image).then_some(image)
}

/// Whether `style_record`, the style record a box had when a tree build came to owe it its image resources, holds image
/// values, which the box reads as it attaches them.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct FfiStyleImageFacts {
    pub style_record: u64,
    pub holds_image_values: bool,
}

impl FfiStyleImageFacts {
    fn of(engine: &crate::css::style::RetainedState, style_record: u64) -> Self {
        Self {
            style_record,
            holds_image_values: engine.style_record_holds_image_values(style_record),
        }
    }
}

/// The same predicate the document exposes: an inactive document is left alone, and the arena
/// answers for the tree it holds.
fn layout_is_up_to_date(arena: &LayoutNodeArena, facts: &FfiLayoutUpdateDocumentFacts) -> bool {
    if !facts.document_is_active {
        return true;
    }
    arena.layout_is_up_to_date(facts.has_pending_layout_tree_changes())
}

/// Whether the layout of `host`'s document is up to date, as [`layout_is_up_to_date`] answers.
fn host_layout_is_up_to_date(host: &DocumentHost, read: &BegunRead, facts: &FfiLayoutUpdateDocumentFacts) -> bool {
    if !facts.document_is_active {
        return true;
    }
    if let Some(state) = host.known_arena_facts() {
        return state.layout_is_up_to_date_unless_built && !facts.has_pending_layout_tree_changes();
    }
    read_arena(host, read, *facts, |arena, facts| layout_is_up_to_date(arena, &facts))
}

const ORDINARY_STABILIZATION_ROUND_LIMIT: u64 = 8;

/// How the passes of a layout update ended, counted for the panic that reports an update that ran out of its exact
/// bound: which of the loop's exits kept sending it around.
#[derive(Default)]
struct StabilizationTrace {
    /// Rounds the update took in from a frame that flew.
    flown_rounds: u64,
    /// Passes whose build asked for another pass before anything was laid out.
    builds_asking_another_pass: u64,
    /// Passes whose stale list item counters marked more of the tree for a rebuild.
    counter_reconciles: u64,
    /// Partial relayouts that left style to update.
    partial_layouts_leaving_style: u64,
    /// Partial relayouts that left layout to do.
    partial_layouts_leaving_layout: u64,
    /// Full layouts that left style to update.
    full_layouts_leaving_style: u64,
    /// Full layouts that left top layer work to do.
    full_layouts_leaving_top_layer: u64,
    /// Full layouts that left layout to do.
    full_layouts_leaving_layout: u64,
    /// Elements the builds reached without a style.
    unstyled_elements_reached: u64,
    /// The builds' other reports.
    other_build_reports: u64,
}

impl StabilizationTrace {
    /// Counts what the build of `answer` reports, where the round built the tree.
    fn note_build_reports(&mut self, answer: &LayoutRoundAnswer) {
        let Some((_, built)) = &answer.build else {
            return;
        };
        for report in &built.reports {
            match report.kind {
                CommitMessageKind::UnstyledElementReached => self.unstyled_elements_reached += 1,
                _ => self.other_build_reports += 1,
            }
        }
    }

    /// Describes the update for the panic that reports it: the passes it ran against its bound, how they ended, and
    /// what the document and its render state still have pending.
    fn describe(
        &self,
        main_thread: &MainThread,
        document_host: &DocumentHost,
        read: &BegunRead,
        host: &FfiLayoutUpdateHostCallbacks,
        passes: u64,
        host_facts: FfiStabilizationBoundFailureHostFacts,
    ) -> String {
        let facts = host.document_facts(main_thread, read);
        let connected_elements = connected_element_count(document_host, read);
        let (root_is_invalid, root_needs_layout, needs_full_tree_update, boundary_roots, updates_escaped) =
            read_arena(document_host, read, (), |arena, ()| {
                let root = arena.layout_root();
                (
                    root.is_invalid(),
                    !root.is_invalid() && arena.node_needs_layout_update(root),
                    arena.needs_full_layout_tree_update(),
                    arena.partial_relayout_boundary_roots.roots().len(),
                    arena.pending_updates_escape_partial_relayout,
                )
            });
        let facts_that_hold: Vec<&str> = [
            (facts.top_layer_work_pending, "top layer work"),
            (facts.has_stale_list_item_counters, "stale list item counters"),
            (facts.should_collect_devtools_layout_data, "devtools layout data"),
            (!facts.document_is_active, "document inactive"),
            (root_is_invalid, "no layout root"),
            (root_needs_layout, "root needs layout"),
            (needs_full_tree_update, "full tree update"),
            (updates_escaped, "updates escaped partial relayout"),
            (host_facts.needs_animated_style_update, "animated style"),
            (host_facts.has_pending_style_update, "style update"),
            (host_facts.has_flown_style_update, "flown style update"),
            (
                has_size_containers_needing_evaluation_after_layout(document_host, read),
                "size containers",
            ),
            (host_facts.list_items_await_renumbering, "list item renumbering"),
            (host_facts.top_layer_membership_changes_pending, "top layer membership"),
            (
                host_facts.document_needs_layout_tree_update,
                "document tree update mark",
            ),
        ]
        .into_iter()
        .filter_map(|(holds, name)| holds.then_some(name))
        .collect();
        format!(
            "{passes} passes for {connected_elements} connected elements of a {} document: {} flown, {} builds asking \
             another pass, {} counter reconciles, partial layouts leaving style {}/layout {}, full layouts leaving \
             style {}/top layer {}/layout {}; {} boundary roots; facts: {}; build reports: {} \
             unstyled elements, {} other",
            if host_facts.document_is_top_level {
                "top-level"
            } else {
                "nested"
            },
            self.flown_rounds,
            self.builds_asking_another_pass,
            self.counter_reconciles,
            self.partial_layouts_leaving_style,
            self.partial_layouts_leaving_layout,
            self.full_layouts_leaving_style,
            self.full_layouts_leaving_top_layer,
            self.full_layouts_leaving_layout,
            boundary_roots,
            if facts_that_hold.is_empty() {
                "none".to_string()
            } else {
                facts_that_hold.join(", ")
            },
            self.unstyled_elements_reached,
            self.other_build_reports,
        )
    }
}

/// One round of a layout update past its style, which the host sends its document's render state: the layout tree
/// build, where the tree needs one, then a partial relayout of the boundaries the round plans or else a full layout,
/// each committed. The round reads the document's facts as they were before it, and nothing of the host.
///
/// The registered boundaries stay in the arena until the round's layout takes them, so a round that stops after its
/// build leaves them to the job that goes on with it, or to the next round.
pub(crate) struct LayoutRoundJob {
    facts: FfiLayoutUpdateDocumentFacts,
    build: Option<TreeBuildJob>,
    /// The layout the round goes on with, which a round that stopped after its build had chosen.
    layout: RoundLayout,
    /// Whether a size container waits for its queries to be evaluated after the next full layout, which only a round
    /// that may lay out partially reads.
    container_query_evaluation_is_pending: bool,
}

/// Which layout a round lays its tree out with.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RoundLayout {
    /// A partial relayout of the registered boundaries where the plan allows it, and a full layout otherwise.
    PartialIfPlanned,
    /// A full layout.
    Full,
}

/// How a layout round goes on from its tree build.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BuildEnd {
    /// The build asks for another pass before anything is laid out.
    AnotherPass,
    /// The document reconciles stale list item counters with what was built before anything is laid out.
    ReconcileCounters,
    /// The round lays out what was built.
    LayOut,
}

/// Where a layout round ended.
enum LayoutRoundEnd {
    /// The round's build may build the viewport, whose style is the document's, which only the host makes. The round
    /// did nothing, for the host to send it again with the style.
    NeedsDocumentStyle,
    /// The round built the tree and stopped before laying it out: the build asks for another pass,
    /// or the document reconciles stale list item counters with what it rebuilt first.
    Built {
        needs_another_build_pass: bool,
        layout: RoundLayout,
    },
    /// The registered boundaries were laid out again.
    PartialLayout,
    /// The whole document was laid out.
    FullLayout,
}

/// What a layout round owes the host, which it pays in the order of the fields.
pub(crate) struct LayoutRoundAnswer {
    /// The viewport before the round's build, and what the build owes, where the round built the
    /// tree.
    build: Option<(NodeSlotId, TreeBuildAnswer)>,
    /// The host calls the round's tree build and the styles the viewport took over owe, after what
    /// the host hears of the boxes nodes gained and lost in the round.
    work: HostWorkDue,
    /// What committing each layout stage of the round owes.
    commits: Vec<CommitNotifications>,
    end: LayoutRoundEnd,
    /// The DOM nodes whose subtrees the round's build rebuilt, where the document has stale list item counters to
    /// reconcile with them.
    rebuilt_roots: Vec<FfiNodeIdentity>,
    /// The image resources the round's build owes the rows it stamped, which the host attaches once its layout update
    /// is over.
    owed_images: Vec<OwedImage>,
    /// The scroll offsets the new overflow moved out of range, each clamped into it, where the round prepared the layout
    /// it committed for rendering, for the host to store.
    clamped_scroll_offsets: Vec<(NodeSlotId, CssPixelPoint)>,
}

/// An image resource a tree build owes the host for a row it stamped, with what the row's style held as the round that
/// built it ended.
pub(crate) struct OwedImage {
    row: NodeSlotId,
    owed: OwedImageResources,
    images: FfiStyleImageFacts,
}

impl OwedImage {
    /// Takes the image resources the builds that ran on `arena` owe the rows they stamped and left live.
    fn take_from(arena: &mut LayoutNodeArena) -> Vec<Self> {
        let owed = arena.take_image_resources_owed_to_host();
        if owed.is_empty() {
            return Vec::new();
        }
        owed.iter()
            .filter_map(|(row, owed)| {
                if !arena.slot_is_live(row) {
                    return None;
                }
                // A box a build visits again with the style record it was owed resources for holds them already.
                if matches!(
                    owed,
                    OwedImageResources::StyleResources {
                        owns_content_replacement_image: false
                    }
                ) && !arena.owe_style_image_resources_once(row)
                {
                    return None;
                }
                let record = arena.node_style_record(row);
                let images = arena.with_style_store(|engine| FfiStyleImageFacts::of(engine, record));
                Some(Self { row, owed, images })
            })
            .collect()
    }

    /// Whether the box shows the image: one whose provider it owns, or one its style names that the host loads. A box
    /// whose style names none, or only gradients, paints nothing the host attaches.
    fn is_shown(&self, arena: &LayoutNodeArena) -> bool {
        use crate::painting::paint_read::PaintRead;
        self.owed.owns_provider()
            || arena
                .node_style_if_live(self.row)
                .is_some_and(|style| style.names_loaded_images())
    }
}

/// The first round of a rendering update's layout, sealed on the host's thread with the facts it read there, to run in
/// the frame the update lets fly.
pub(crate) struct SealedRound {
    job: LayoutRoundJob,
    /// Whether the round builds the tree.
    rebuilds_tree: bool,
}

impl SealedRound {
    /// Runs the round over `state` in the frame's flight, where its layout is not up to date. The flight reaches nothing
    /// of the host, so a length only the host resolves leaves the layout for the host to lay out again.
    /// A host that waits for the frame, as `stop` says, updates the visual contexts itself.
    pub(crate) fn run(self, state: &mut ArenaHandle, stop: &StopWord) -> Option<FlownRound> {
        if state
            .arena()
            .layout_is_up_to_date(self.job.facts.document_needs_layout_tree_build)
        {
            return None;
        }
        let mut answer = self.job.run(state);
        answer.prepare_committed_layout_for_rendering(state.arena_mut());
        if !stop.is_said() && answer.committed_layout_of_the_same_tree() {
            crate::painting::paint_passes::update_visual_contexts_in_flight(state.arena_mut());
        }
        let rebuilds_tree = self.rebuilds_tree || answer.build.is_some();
        Some(FlownRound { answer, rebuilds_tree })
    }
}

/// Whether the first layout round of a rendering update flies, and what is known of the rounds after it as it does.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FfiFirstLayoutRoundFlight {
    DoesNotFly,
    /// The round lays the document out: no round comes after it, unless a web font it reaches is there at once.
    FliesAsTheLast,
    /// What the round builds or resizes may ask for another round.
    FliesAndMayNotBeTheLast,
}

/// What a round that flew owes the host, which the layout update after the frame's landing pays first.
pub(crate) struct FlownRound {
    answer: LayoutRoundAnswer,
    rebuilds_tree: bool,
}

impl FlownRound {
    /// Takes what the round owes layout nodes of their rows' styles, which the host pays as the frame lands: a layout
    /// node hears of its row's style with the row, not once the host comes to take the round in.
    pub(crate) fn take_shell_style_changes(&mut self) -> HostWorkDue {
        self.answer.work.take_shell_style_changes()
    }

    /// Pays what the round owes `host` in `read`, where no layout update goes on from it.
    pub(crate) fn pay(mut self, main_thread: &mut MainThread, host: &DocumentHost, read: &BegunRead) {
        self.answer.pay(main_thread, host, read);
    }
}

/// The layout round each tick of a clock lane runs once it has shown the samples of the document's animations: the
/// document's facts, sealed where the clock's plan was, at the end of a rendering update that left the layout up to date.
pub(crate) struct ClockRound {
    facts: FfiLayoutUpdateDocumentFacts,
}

impl ClockRound {
    /// Builds again what the clock frame marked and lays out what it moved, and pushes what the round owes the host to
    /// `owed`, answering it, or nothing where the round laid nothing out. A round declines a build that needs the host
    /// and a length whose container has no box yet, after it owes the host what it ran.
    pub(crate) fn run<'a>(
        &self,
        state: &mut ArenaHandle,
        owed: &'a mut Vec<LayoutRoundAnswer>,
    ) -> Result<Option<&'a LayoutRoundAnswer>, ClockRoundDeclined> {
        let build = Self::marked_build(state.arena())?;
        if build.is_none() && state.arena().layout_is_up_to_date(false) {
            return Ok(None);
        }
        let answer = LayoutRoundJob {
            facts: self.facts,
            build,
            layout: RoundLayout::PartialIfPlanned,
            container_query_evaluation_is_pending: false,
            // NB: A clock round runs outside any layout update, which is what reports phase times.
        }
        .run(state);
        // A box the build gave an image has none until the host attaches it.
        let arena = state.arena();
        let declined = if matches!(answer.end, LayoutRoundEnd::Built { .. }) {
            Some("a build that asks for another pass")
        } else if matches!(answer.end, LayoutRoundEnd::NeedsDocumentStyle) {
            Some("a build that needs the document's style")
        } else if answer.owed_images.iter().any(|image| image.is_shown(arena)) {
            Some("a box the build owes an image")
        } else if answer.awaits_container_query_evaluation() {
            // The host evaluates the queries of a container that had no box once a layout gave it one, and lays out
            // again what they decide.
            Some("a length whose container has no box yet")
        } else {
            None
        };
        owed.push(answer);
        match declined {
            Some(reason) => Err(ClockRoundDeclined(reason)),
            None => Ok(owed.last()),
        }
    }
}

impl ClockRound {
    /// Has the round lay the document out in a viewport of another size.
    pub(crate) fn set_viewport_size(&mut self, width: crate::layout::CssPixels, height: crate::layout::CssPixels) {
        self.facts.viewport_inline_size_raw = width.raw_value();
        self.facts.viewport_block_size_raw = height.raw_value();
    }

    /// The build of what the clock frame marked, where it marked anything. A tree that needs the host's update declines.
    fn marked_build(arena: &LayoutNodeArena) -> Result<Option<TreeBuildJob>, ClockRoundDeclined> {
        if arena.layout_root().is_invalid() || arena.needs_full_layout_tree_update() {
            return Err(ClockRoundDeclined("the layout tree needs the host's update"));
        }
        Ok(arena
            .document_style_node()
            .filter(|_| arena.layout_tree_update_marks_need_build())
            .map(|document| TreeBuildJob::new(document, None)))
    }

    /// Builds again what the clock frame marked, and lays out nothing: the next round lays out what the build moved,
    /// over whatever a tick shows in the boxes it built meanwhile. Pushes what the build owes the host to `owed`, and
    /// answers whether it built anything. A build that needs the host declines, as in [`Self::run`].
    pub(crate) fn build(
        &self,
        state: &mut ArenaHandle,
        owed: &mut Vec<LayoutRoundAnswer>,
    ) -> Result<bool, ClockRoundDeclined> {
        let Some(build) = Self::marked_build(state.arena())? else {
            return Ok(false);
        };
        if build.lacks_document_style(state.arena()) {
            return Err(ClockRoundDeclined("a build that needs the document's style"));
        }
        // The round cannot call the host, which hears of the boxes nodes gain and lose once it is over.
        state.arena_mut().queue_box_presence();
        let mut answer = LayoutRoundAnswer {
            build: None,
            work: HostWorkDue::default(),
            commits: Vec::new(),
            end: LayoutRoundEnd::Built {
                needs_another_build_pass: false,
                layout: RoundLayout::PartialIfPlanned,
            },
            rebuilt_roots: Vec::new(),
            owed_images: Vec::new(),
            clamped_scroll_offsets: Vec::new(),
        };
        let work = OwedHostWork::default();
        let end = LayoutRoundJob::build(
            state,
            build,
            &work,
            &mut answer,
            self.facts.has_stale_list_item_counters,
        );
        let arena = state.arena_mut();
        answer.work = work.resolve(arena);
        answer.owed_images = OwedImage::take_from(arena);
        let arena = state.arena();
        // A box the build gave an image has none until the host attaches it.
        let declined = match end {
            BuildEnd::AnotherPass => Some("a build that asks for another pass"),
            BuildEnd::ReconcileCounters => Some("a build that reconciles list item counters"),
            BuildEnd::LayOut if answer.owed_images.iter().any(|image| image.is_shown(arena)) => {
                Some("a box the build owes an image")
            }
            BuildEnd::LayOut => None,
        };
        owed.push(answer);
        match declined {
            Some(reason) => Err(ClockRoundDeclined(reason)),
            None => Ok(true),
        }
    }
}

/// A clock round whose tree build or layout needs the host: a build that asks for another pass, reconciles list item
/// counters or owes the host image resources, or a length whose container has no box yet.
pub(crate) struct ClockRoundDeclined(pub(crate) &'static str);

/// Seals the round the ticks of a clock lane of `document_host`'s document run, where its layout is up to date in
/// `read`.
pub(crate) fn seal_clock_round(
    main_thread: &MainThread,
    document_host: &DocumentHost,
    read: &BegunRead,
) -> Option<ClockRound> {
    let host = document_host.host_tables().layout_update_host.get()?;
    let facts = host.document_facts(main_thread, read);
    if !facts.document_is_active || !host_layout_is_up_to_date(document_host, read, &facts) {
        return None;
    }
    Some(ClockRound { facts })
}

impl LayoutRoundJob {
    /// Runs the round over `state`, and resolves what it owes the host as it ends.
    pub(crate) fn run(self, state: &mut ArenaHandle) -> LayoutRoundAnswer {
        let work = OwedHostWork::default();
        let viewport_size = (self.facts.viewport_inline_size_raw, self.facts.viewport_block_size_raw);
        state
            .arena_mut()
            .mark_orthogonal_flows_for_layout_if_viewport_moved(viewport_size);
        let mut answer = self.run_with(state, &work);
        answer.work = work.resolve(state.arena_mut());
        answer.owed_images = OwedImage::take_from(state.arena_mut());
        state.arena_mut().note_layout_round_ended(viewport_size);
        answer
    }

    fn run_with(mut self, state: &mut ArenaHandle, work: &OwedHostWork) -> LayoutRoundAnswer {
        let facts = self.facts;
        state.arena_mut().suppresses_viewport_scrolling = facts.suppresses_viewport_scrolling;
        state.arena_mut().force_dark_enabled = facts.force_dark_enabled;
        if self.build.is_none()
            && state.arena().layout_tree_update_marks_need_build()
            && let Some(document) = state.arena().document_style_node()
        {
            self.build = Some(TreeBuildJob::new(document, None));
        }
        let mut answer = LayoutRoundAnswer {
            build: None,
            work: HostWorkDue::default(),
            commits: Vec::new(),
            end: LayoutRoundEnd::FullLayout,
            rebuilt_roots: Vec::new(),
            owed_images: Vec::new(),
            clamped_scroll_offsets: Vec::new(),
        };
        let stage = LayoutStageFacts {
            viewport_inline_size: crate::layout::CssPixels::from_raw(facts.viewport_inline_size_raw),
            viewport_block_size: crate::layout::CssPixels::from_raw(facts.viewport_block_size_raw),
            document_in_quirks_mode: facts.document_in_quirks_mode,
            document_in_limited_quirks_mode: facts.document_in_limited_quirks_mode,
            document_svg_fills_viewport: facts.document_svg_fills_viewport,
        };
        // The round cannot call the host, which hears of the boxes nodes gain and lose once it is over.
        state.arena_mut().queue_box_presence();
        if self
            .build
            .as_ref()
            .is_some_and(|build| build.lacks_document_style(state.arena()))
        {
            answer.end = LayoutRoundEnd::NeedsDocumentStyle;
            return answer;
        }
        // Attempts to satisfy the round by laying out only the registered partial relayout boundary subtrees. The
        // build runs here when the tree needs one, so a round that is not eligible goes on to the full layout without
        // building again.
        let partial_relayout_facts = FfiPartialRelayoutHostFacts {
            container_query_evaluation_is_pending: self.container_query_evaluation_is_pending,
            should_collect_devtools_layout_data: facts.should_collect_devtools_layout_data,
        };
        let arena = state.arena();
        if self.layout == RoundLayout::PartialIfPlanned
            && !facts.measures_content_inline_size
            && arena.partial_relayout_may_be_attempted(
                arena.layout_root(),
                arena.partial_relayout_boundary_roots.roots(),
                partial_relayout_facts,
            )
        {
            if let Some(build) = self.build.take() {
                let end = Self::build(state, build, work, &mut answer, facts.has_stale_list_item_counters);
                if end != BuildEnd::LayOut {
                    answer.end = LayoutRoundEnd::Built {
                        needs_another_build_pass: end == BuildEnd::AnotherPass,
                        layout: RoundLayout::PartialIfPlanned,
                    };
                    return answer;
                }
            }

            let arena = state.arena_mut();
            // Among the boundaries are those the build registered where it invalidated what its child list changes
            // reach.
            let boundaries = arena.take_partial_relayout_boundary_roots();
            if let Some(planned) =
                arena.plan_partial_relayout_with_pending_rebuilt_roots(arena.layout_root(), &boundaries)
            {
                for boundary in &planned {
                    debug_assert!(node_facts::kind_is_box(arena.data(boundary.root()).kind.get()));
                }
                // NB: A build whose changes left no box to lay out again lays nothing out.
                if !planned.is_empty() {
                    sync_enrolled_content_for_layout(state.arena_mut());
                    lay_out_boundaries(state, planned, stage, &mut answer.commits);
                }
                answer.end = LayoutRoundEnd::PartialLayout;
                return answer;
            }
        }

        if let Some(build) = self.build.take() {
            let end = Self::build(state, build, work, &mut answer, facts.has_stale_list_item_counters);
            if end == BuildEnd::AnotherPass {
                answer.end = LayoutRoundEnd::Built {
                    needs_another_build_pass: true,
                    layout: RoundLayout::Full,
                };
                return answer;
            }
            state.arena_mut().set_needs_full_layout_tree_update(false);
            if end == BuildEnd::ReconcileCounters {
                answer.end = LayoutRoundEnd::Built {
                    needs_another_build_pass: false,
                    layout: RoundLayout::Full,
                };
                return answer;
            }
        }
        // The full layout below covers every registered boundary, the build's among them.
        drop(state.arena_mut().take_partial_relayout_boundary_roots());

        let layout_root = state.arena().layout_root();
        assert!(!layout_root.is_invalid(), "a full layout pass needs a layout root");
        let commit = lay_out_root(
            state,
            work,
            layout_root,
            stage,
            facts.should_collect_devtools_layout_data,
            facts.measures_content_inline_size,
        );
        answer.commits.push(commit);
        answer
    }

    /// Runs `build`, records it, and answers how the round goes on from it. A build of some subtrees that shows the
    /// value of a `list-item` counter, while some list's counters are stale, may show a stale one: the document
    /// reconciles them with what was built before anything is laid out.
    fn build(
        state: &mut ArenaHandle,
        build: TreeBuildJob,
        work: &OwedHostWork,
        answer: &mut LayoutRoundAnswer,
        has_stale_list_item_counters: bool,
    ) -> BuildEnd {
        let replaced_viewport = state.arena().layout_root();
        let (built, fresh_dom_roots) = build.run(state, work);
        // NB: The build may itself leave the counters of a list stale, where a box it builds after them shows one.
        let has_stale_list_item_counters = has_stale_list_item_counters || built.leaves_list_item_counters_stale();
        // A build of the whole tree resolves every counter again, so no counter it shows is stale, and the document
        // is the root it rebuilt.
        if has_stale_list_item_counters {
            answer.rebuilt_roots = if built.rebuilt_whole_tree {
                vec![crate::painting::host::FfiNodeIdentity {
                    style_node: 0,
                    is_document: true,
                }]
            } else {
                fresh_dom_roots
            };
        }
        if !built.outcome.needs_another_build_pass {
            state
                .arena_mut()
                .refresh_first_line_styles(super::tree_mutation::HostCalls(work));
        }
        let end = if built.outcome.needs_another_build_pass {
            BuildEnd::AnotherPass
        } else if has_stale_list_item_counters && !built.rebuilt_whole_tree && built.shows_list_item_counter_value() {
            BuildEnd::ReconcileCounters
        } else {
            BuildEnd::LayOut
        };
        answer.build = Some((replaced_viewport, built));
        end
    }
}

impl LayoutRoundAnswer {
    /// The size query containers whose content size the round's layout changed.
    pub(crate) fn resized_size_containers(&self) -> impl Iterator<Item = StyleNodeID> + '_ {
        self.commits
            .iter()
            .flat_map(CommitNotifications::resized_size_containers)
    }

    /// Whether a length the round's layout resolved reads a size container that had no box yet.
    pub(crate) fn awaits_container_query_evaluation(&self) -> bool {
        self.commits
            .iter()
            .any(CommitNotifications::awaits_container_query_evaluation)
    }

    /// Whether the round committed a layout, of a tree whose viewport the round's build did not replace: the host
    /// resets the paint state of a replaced tree.
    fn committed_layout_of_the_same_tree(&self) -> bool {
        matches!(self.end, LayoutRoundEnd::PartialLayout | LayoutRoundEnd::FullLayout)
            && self
                .build
                .as_ref()
                .is_none_or(|(replaced_viewport, built)| *replaced_viewport == built.outcome.viewport)
    }

    /// Prepares `arena` for rendering where the round committed a layout, as the host's commit of it asks, so that the
    /// host waits for no preparation of its own after the round.
    fn prepare_committed_layout_for_rendering(&mut self, arena: &mut LayoutNodeArena) {
        if matches!(
            self.end,
            LayoutRoundEnd::Built { .. } | LayoutRoundEnd::NeedsDocumentStyle
        ) {
            return;
        }
        // The commit has the host update the visual contexts, which refreshes the sticky constraints.
        if let Some(pending) = crate::painting::paint_passes::rendering_preparation_pending(arena) {
            self.clamped_scroll_offsets = pending.prepare(arena, None).clamped_scroll_offsets;
        }
    }

    /// Pays what the round owes `document_host`, in the order it came to owe it. The boxes nodes
    /// gained and lost and the host calls the round owes come first, then a build's commit messages
    /// and styled scroll containers, after which the tree the build replaced is retired; then what
    /// the layout stages owe, and the scroll offsets the round's preparation clamped.
    pub(crate) fn pay(&mut self, main_thread: &mut MainThread, document_host: &DocumentHost, read: &BegunRead) {
        let host = layout_update_host(document_host);
        let document = document_host
            .host_tables()
            .document
            .get()
            .expect("the host of a layout arena has a document");
        document_host
            .host_tables()
            .owed_images
            .borrow_mut()
            .append(&mut self.owed_images);
        std::mem::take(&mut self.work).pay(main_thread);
        if let Some((replaced_viewport, built)) = self.build.take() {
            commit_messages::apply(main_thread, document, document_host, read, &built.reports);
            commit_messages::take_built_scroll_containers(
                main_thread,
                document,
                document_host,
                read,
                &built.built_scroll_containers,
            );
            let replaced_tree = replaced_viewport != built.outcome.viewport;
            if replaced_tree && !replaced_viewport.is_invalid() {
                let retire = LayoutWrite::RetireSubtree {
                    root: replaced_viewport,
                };
                super::layout_changes::write(read, document_host, retire)
                    .host_work
                    .pay(main_thread);
            }
            if replaced_tree {
                crate::painting::ffi::reset_paint_state(document_host);
            }
            host.finish_layout_tree_build(main_thread, replaced_tree);
        }
        if self.commits.is_empty() {
            super::trace::name_layout_trace_owners(main_thread, read);
            return;
        }
        for commit in self.commits.drain(..) {
            commit.notify_host(main_thread, document, document_host, read);
        }
        super::trace::name_layout_trace_owners(main_thread, read);
        if let Some(geometry_host) = document_host.host_tables().geometry_host.get() {
            for (slot, offset) in self.clamped_scroll_offsets.drain(..) {
                geometry_host.set_scroll_offset(main_thread, read, slot, offset.into());
            }
        }
    }
}

/// The job the layout update goes on with: one it sends, or what the round that flew answered.
enum NextRound {
    Job(LayoutRoundJob),
    Flown(LayoutRoundAnswer),
}

/// Readies the next round of the layout update of `document_host`'s document, which lays it out as of `facts`, with a
/// tree build where the tree needs one, handed the document's style where `with_document_style` says. Only a build that
/// builds the viewport needs it, which the round finds out itself.
fn next_round(
    main_thread: &MainThread,
    document_host: &DocumentHost,
    read: &BegunRead,
    host: &FfiLayoutUpdateHostCallbacks,
    facts: FfiLayoutUpdateDocumentFacts,
    with_document_style: bool,
) -> SealedRound {
    let rebuilds_tree = facts.document_needs_layout_tree_build
        || read_arena(document_host, read, (), |arena, ()| {
            arena.layout_root().is_invalid()
                || arena.needs_full_layout_tree_update()
                || arena.layout_tree_update_marks_need_build()
        });
    let build = rebuilds_tree.then(|| {
        let document_style_node = StyleNodeID::from_raw(facts.document_style_node)
            .expect("a document that lays out is named in the style mirror");
        TreeBuildJob::new(
            document_style_node,
            host.prepare_layout_tree_build(main_thread, read, with_document_style),
        )
    });
    SealedRound {
        job: LayoutRoundJob {
            facts,
            build,
            layout: RoundLayout::PartialIfPlanned,
            container_query_evaluation_is_pending: has_size_containers_needing_evaluation_after_layout(
                document_host,
                read,
            ),
        },
        rebuilds_tree,
    }
}

fn connected_element_count(document_host: &DocumentHost, read: &BegunRead) -> u32 {
    with_engine(read, document_host, |engine| engine.connected_element_count())
}

/// The host that `document_host`'s document lays out through.
fn layout_update_host(document_host: &DocumentHost) -> FfiLayoutUpdateHostCallbacks {
    document_host
        .host_tables()
        .layout_update_host
        .get()
        .expect("the document has no layout update host")
}

/// Lets the first round of a rendering update's layout of `document_host`'s document fly beside the host, once the
/// host's style is up to date, where the document is active, its layout is not up to date, and no round that flew
/// before waits to be taken in. The host's next layout update pays it first.
fn fly_first_round(
    main_thread: &MainThread,
    document_host: &DocumentHost,
    read: &BegunRead,
    inputs: &FfiLayoutUpdateInputs,
    license: &FlightLicense,
) -> FfiFirstLayoutRoundFlight {
    // A round that flew before is the layout update's first: the update takes it in and goes on from it here.
    if document_host.has_flown_round() {
        return FfiFirstLayoutRoundFlight::DoesNotFly;
    }
    // Otherwise the round goes on from the style as the layout update's first round would: list items that wait to be
    // renumbered, and top layer changes, are the host's to take in first.
    let host = layout_update_host(document_host);
    host.process_pending_list_item_renumbers(main_thread, read);
    host.process_pending_top_layer_layout_changes(main_thread, read);
    let facts = host.document_facts(main_thread, read);
    if !facts.document_is_active
        || inputs.is_template_contents_document
        || host_layout_is_up_to_date(document_host, read, &facts)
    {
        return FfiFirstLayoutRoundFlight::DoesNotFly;
    }
    let round = next_round(main_thread, document_host, read, &host, facts, false);
    // A build may ask for another pass, for list item counters to be reconciled, or for the images of the boxes it
    // builds, and a size container that the round resizes restyles what its queries decide.
    let may_not_be_the_last = round.rebuilds_tree || may_have_styles_decided_by_size_containers(document_host, read);
    crate::render_state::fly(document_host, crate::render_state::FrameJob::Round(round), license);
    if may_not_be_the_last {
        FfiFirstLayoutRoundFlight::FliesAndMayNotBeTheLast
    } else {
        FfiFirstLayoutRoundFlight::FliesAsTheLast
    }
}

/// Takes in the layout round that flew in the frame of `document_host`'s document, waiting for it to land, and pays it as
/// a layout update pays its last round, where the round left the document laid out as of the frame. Answers whether it
/// did: no other round runs, so what the host wrote since the frame flew stays the next layout update's.
///
/// A read that waited for the frame since may have paid the round, or had it skipped. The document then is laid out as of
/// that read: by the read's own layout update, or by the round, which runs here where it needs no tree build.
fn take_flown_layout_in(main_thread: &mut MainThread, document_host: &DocumentHost, read: &BegunRead) -> bool {
    let host = layout_update_host(document_host);
    document_host.take_frame_in_with(read);
    let (mut answer, rebuilds_tree) = match document_host.take_flown_round() {
        Some(FlownRound { answer, rebuilds_tree }) => (answer, rebuilds_tree),
        None => {
            let facts = host.document_facts(main_thread, read);
            if host_layout_is_up_to_date(document_host, read, &facts) {
                return facts.document_is_active
                    && !has_size_containers_needing_evaluation_after_layout(document_host, read);
            }
            if facts.has_pending_layout_tree_changes() {
                return false;
            }
            let round = next_round(main_thread, document_host, read, &host, facts, false);
            if round.rebuilds_tree {
                return false;
            }
            (run_layout_round_job(document_host, read, round.job), false)
        }
    };
    // Paying the round drains its commits.
    let resized_size_container = answer.resized_size_containers().next().is_some();
    answer.pay(main_thread, document_host, read);
    if rebuilds_tree && host.reconcile_stale_list_item_counters_after_tree_build(main_thread, &answer.rebuilt_roots) {
        return false;
    }
    match answer.end {
        LayoutRoundEnd::Built { .. } | LayoutRoundEnd::NeedsDocumentStyle => return false,
        LayoutRoundEnd::PartialLayout => host.after_layout_commit(main_thread, document_host, read, rebuilds_tree),
        LayoutRoundEnd::FullLayout => {
            host.after_layout_commit(main_thread, document_host, read, true);
            host.evaluate_pending_container_queries(main_thread, read);
        }
    }
    // The style written since the round flew is the next layout update's; only container queries the layout decides
    // restyle what the round laid out.
    !resized_size_container && !has_size_containers_needing_evaluation_after_layout(document_host, read)
}

fn update_layout(
    main_thread: &mut MainThread,
    document_host: &DocumentHost,
    read: &BegunRead,
    inputs: &FfiLayoutUpdateInputs,
) {
    let host = layout_update_host(document_host);

    // Size-query dependencies point from a descendant to an ancestor query container. They are
    // therefore acyclic, and a coherent style/layout pass can settle at least one more level of
    // a nested dependency chain. One pass per connected element is a conservative exact bound.
    // Recompute it after each pass because an initial style update can enroll the elements of a
    // freshly parsed document after the layout update has already started. The bound is at least
    // the ordinary limit, so the passes within it do not ask for the count.
    // A DevTools client that attaches to a document that has already laid out gets one catch-up layout, which collects
    // the inspection data: the first round the update builds itself, since a round that flew in before the update has
    // no inspection data to collect. The passes after it settle as ordinary ones do: forcing each of them would never
    // settle a document whose full layout always leaves style to update, as one does where a container-relative unit
    // resolves against a container with no box.
    let mut inspection_round_pending = inputs.reason_is_inspect_devtools_layout_data;
    let mut layout_pass: u64 = 0;
    let mut trace = StabilizationTrace::default();
    while layout_pass <= ORDINARY_STABILIZATION_ROUND_LIMIT
        || layout_pass
            < ORDINARY_STABILIZATION_ROUND_LIMIT + u64::from(connected_element_count(document_host, read)) + 1
    {
        layout_pass += 1;

        host.update_style(main_thread, read);
        // A round that flew in the frame the update took in is the update's first, which the host pays before
        // anything else of the update reads the layout.
        document_host.take_frame_in_with(read);
        let (mut rebuilds_tree, mut next) = match document_host.take_flown_round() {
            Some(FlownRound { answer, rebuilds_tree }) => {
                trace.flown_rounds += 1;
                (rebuilds_tree, NextRound::Flown(answer))
            }
            None => {
                host.process_pending_list_item_renumbers(main_thread, read);
                host.process_pending_top_layer_layout_changes(main_thread, read);

                let facts = host.document_facts(main_thread, read);
                let force_devtools_layout_data_collection =
                    inspection_round_pending && facts.should_collect_devtools_layout_data;
                inspection_round_pending = false;
                if host_layout_is_up_to_date(document_host, read, &facts) && !force_devtools_layout_data_collection {
                    crate::painting::paint_passes::prepare_for_rendering_if_pending(main_thread, document_host, read);
                    return;
                }

                // NOTE: If this is a document hosting <template> contents, layout is unnecessary.
                if inputs.is_template_contents_document {
                    return;
                }

                let round = next_round(main_thread, document_host, read, &host, facts, false);
                (round.rebuilds_tree, NextRound::Job(round.job))
            }
        };
        let end = loop {
            let mut answer = match next {
                NextRound::Flown(answer) => answer,
                NextRound::Job(job) => run_layout_round_job(document_host, read, job),
            };
            trace.note_build_reports(&answer);
            rebuilds_tree |= answer.build.is_some();
            answer.pay(main_thread, document_host, read);
            if matches!(answer.end, LayoutRoundEnd::NeedsDocumentStyle) {
                let facts = host.document_facts(main_thread, read);
                next = NextRound::Job(next_round(main_thread, document_host, read, &host, facts, true).job);
                continue;
            }
            let built = matches!(answer.end, LayoutRoundEnd::Built { .. });
            if rebuilds_tree
                && host.reconcile_stale_list_item_counters_after_tree_build(main_thread, &answer.rebuilt_roots)
            {
                // The stale counters marked more of the tree for a rebuild, which the next round runs.
                debug_assert!(
                    built,
                    "only a round that stops after its build reconciles counters that matter"
                );
                break None;
            }
            let LayoutRoundEnd::Built {
                needs_another_build_pass: false,
                layout,
            } = answer.end
            else {
                break Some(answer.end);
            };
            // The round goes on to lay out what it built, as of the document's facts now: paying for the build may
            // have resized this document's viewport through its embedding document.
            next = NextRound::Job(LayoutRoundJob {
                facts: host.document_facts(main_thread, read),
                build: None,
                layout,
                container_query_evaluation_is_pending: layout == RoundLayout::PartialIfPlanned
                    && has_size_containers_needing_evaluation_after_layout(document_host, read),
            });
        };

        match end {
            None => {
                trace.counter_reconciles += 1;
                continue;
            }
            Some(LayoutRoundEnd::Built { .. }) => {
                trace.builds_asking_another_pass += 1;
                continue;
            }
            Some(LayoutRoundEnd::NeedsDocumentStyle) => unreachable!("a round that needs the style runs again with it"),
            Some(LayoutRoundEnd::PartialLayout) => {
                // A round that built the tree changed it, whichever of its jobs ran the build.
                host.after_layout_commit(main_thread, document_host, read, rebuilds_tree);
                let leaves_style = !inspection_round_pending && host.needs_style_update_after_layout(main_thread, read);
                let leaves_layout = !inspection_round_pending
                    && !leaves_style
                    && !host_layout_is_up_to_date(document_host, read, &host.document_facts(main_thread, read));
                if inspection_round_pending || leaves_style || leaves_layout {
                    trace.partial_layouts_leaving_style += u64::from(leaves_style);
                    trace.partial_layouts_leaving_layout += u64::from(leaves_layout);
                    continue;
                }
                return;
            }
            Some(LayoutRoundEnd::FullLayout) => {}
        }

        host.after_layout_commit(main_thread, document_host, read, true);

        host.evaluate_pending_container_queries(main_thread, read);

        if host.needs_style_update_after_layout(main_thread, read) {
            trace.full_layouts_leaving_style += 1;
            continue;
        }

        let facts = host.document_facts(main_thread, read);
        // A top layer membership change made during layout runs as another pass.
        if facts.top_layer_work_pending {
            trace.full_layouts_leaving_top_layer += 1;
            continue;
        }

        // Layout-only invalidations still need to be flushed before we can exit.
        if host_layout_is_up_to_date(document_host, read, &facts) {
            if !inspection_round_pending {
                break;
            }
        } else {
            trace.full_layouts_leaving_layout += 1;
        }
    }

    if host.needs_style_update_after_layout(main_thread, read)
        || !host_layout_is_up_to_date(document_host, read, &host.document_facts(main_thread, read))
    {
        let host_facts = host.record_stabilization_bound_failure(main_thread, read);
        unreachable!(
            "the layout update did not stabilize within its exact bound: {}",
            trace.describe(main_thread, document_host, read, &host, layout_pass, host_facts)
        );
    }
}

/// # Safety
///
/// `host` must be a live document host, on its document's thread. The callbacks must remain valid until they are
/// cleared or the host is destroyed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn document_host_set_layout_update_host_callbacks(
    host: &DocumentHost,
    callbacks: FfiLayoutUpdateHostCallbacks,
) {
    host.host_tables().layout_update_host.set(Some(callbacks));
}

#[unsafe(no_mangle)]
pub extern "C" fn document_host_update_layout_is_running(host: &DocumentHost) -> bool {
    host.host_tables().update_layout_running.get()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts_for() -> FfiLayoutUpdateDocumentFacts {
        FfiLayoutUpdateDocumentFacts {
            document_is_active: true,
            document_needs_layout_tree_build: false,
            top_layer_work_pending: false,
            should_collect_devtools_layout_data: false,
            document_in_quirks_mode: false,
            document_in_limited_quirks_mode: false,
            document_svg_fills_viewport: false,
            suppresses_viewport_scrolling: false,
            force_dark_enabled: false,
            viewport_inline_size_raw: 0,
            viewport_block_size_raw: 0,
            measures_content_inline_size: false,
            document_style_node: 0,
            has_stale_list_item_counters: false,
        }
    }

    #[test]
    fn an_inactive_document_counts_as_laid_out_and_a_rootless_active_one_does_not() {
        let arena = LayoutNodeArena::new();
        let mut facts = facts_for();
        assert!(!layout_is_up_to_date(&arena, &facts));
        facts.document_is_active = false;
        assert!(layout_is_up_to_date(&arena, &facts));
    }

    #[test]
    fn dom_side_pending_work_keeps_a_rooted_document_from_being_laid_out() {
        let mut arena = LayoutNodeArena::new();
        let viewport = arena.allocate_unbound();
        arena.set_layout_root(viewport);
        arena.reset_layout_update_flags_in_subtree(viewport);
        let facts = facts_for();
        assert!(layout_is_up_to_date(&arena, &facts));

        let mut tree_build_pending = facts;
        tree_build_pending.document_needs_layout_tree_build = true;
        assert!(!layout_is_up_to_date(&arena, &tree_build_pending));

        let mut top_layer_pending = facts;
        top_layer_pending.top_layer_work_pending = true;
        assert!(!layout_is_up_to_date(&arena, &top_layer_pending));

        arena.set_needs_full_layout_tree_update(true);
        assert!(!layout_is_up_to_date(&arena, &facts));
        arena.set_needs_full_layout_tree_update(false);
        assert!(layout_is_up_to_date(&arena, &facts));

        arena
            .free_subtree(viewport)
            .destroy_shells_and_invoke_callbacks(&crate::stage::MainThread::for_test());
        assert!(!layout_is_up_to_date(&arena, &facts));
    }

    #[test]
    fn a_round_that_commits_a_layout_prepares_it_for_rendering_and_a_built_round_does_not() {
        use crate::painting::paint_passes::rendering_preparation_pending;
        let answer_ending = |end| LayoutRoundAnswer {
            build: None,
            work: HostWorkDue::default(),
            commits: Vec::new(),
            end,
            rebuilt_roots: Vec::new(),
            owed_images: Vec::new(),
            clamped_scroll_offsets: Vec::new(),
        };
        let mut arena = LayoutNodeArena::new();
        let viewport = arena.allocate_unbound();
        arena.set_layout_root(viewport);
        assert!(rendering_preparation_pending(&arena).is_some());

        answer_ending(LayoutRoundEnd::Built {
            needs_another_build_pass: false,
            layout: RoundLayout::Full,
        })
        .prepare_committed_layout_for_rendering(&mut arena);
        assert!(rendering_preparation_pending(&arena).is_some());

        answer_ending(LayoutRoundEnd::FullLayout).prepare_committed_layout_for_rendering(&mut arena);
        assert!(rendering_preparation_pending(&arena).is_none());
        arena
            .free_subtree(viewport)
            .destroy_shells_and_invoke_callbacks(&crate::stage::MainThread::for_test());
    }
}
