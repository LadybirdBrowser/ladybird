/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The style and the layout of a rendering update that fly beside the event loop.

use core::cell::Cell;

use crate::bindings_hooks::microtask_hooks;
use crate::css::style::engine_calls::has_size_containers_needing_evaluation_after_layout;
use crate::css::style::font_computer::font_computer_hooks;
use crate::css::style::reaction_application::{DisplayListInvalidation, request_document_repaint};
use crate::css::style::sheet_input::{host_if_made, host_of};
use crate::css::style::style_computer::{
    style_engine_begin_style_record_view_epoch, style_engine_end_style_record_view_epoch,
};
use crate::css::style::style_update::{self, drain_flown_style_update, update_style};
use crate::css::style::transaction::did_queue_style_writes_set_aside;
use crate::dom::cssom_view::viewport_rect;
use crate::dom::document::{DocumentLayoutStep, begin_layout_read, is_active, layout_is_up_to_date, layout_step};
use crate::dom::document_highlights::update_highlight_states_if_needed;
use crate::dom::entry_node::EntryNode;
use crate::dom::intersection_observation::intersection_observer_hooks;
use crate::dom::list_item_renumbering::{has_pending_list_item_renumbers, has_stale_list_item_counters};
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::{NodeRef, RawNodeRef};
use crate::dom::scroll_hooks;
use crate::dom::top_layer::has_pending_top_layer_changes;
use crate::html::focus::{focus_fixup_rule_may_apply, focus_fixup_rule_may_apply_after_layout};
use crate::html::navigable::LocalNavigableRef;
use crate::html::navigable_container::{node_navigable, set_natural_size_of_content_document};
use crate::layout::layout_changes::render_state_record_last_remembered_sizes;
use crate::layout::node_facts::take_changed_document_svg_root_natural_size;
use crate::layout::{FirstLayoutRoundFlight, let_first_layout_round_fly, take_flown_round_in};
use crate::painting::ffi::render_state_note_svg_paint_resources_changed;
use crate::painting::host::FfiNaturalSize;
use crate::painting::recording_slot::FlightLicense;
use crate::render_state::DocumentHost;
use crate::stage::MainThread;

unsafe extern "C" {
    fn web_html_clamp_viewport_scroll_offset(document: RawNodeRef);
    /// Whether another process hosts the container of the document's navigable, and that is an embed or object element.
    fn web_html_remote_container_is_embed_or_object(document: RawNodeRef) -> bool;
    fn web_html_set_natural_size_for_remote_container(document: RawNodeRef, natural_size: &FfiNaturalSize);
}

/// Clamps the scroll offset of the viewport of `document`, the active one of its navigable, to its layout.
pub(crate) fn clamp_viewport_scroll_offset(document: NodeRef) {
    // SAFETY: The document is live.
    unsafe { web_html_clamp_viewport_scroll_offset(document) };
}

/// What a document knows of its layout that flew last.
#[derive(Default)]
pub(crate) struct FlownLayoutState {
    may_go_on: Cell<bool>,
    focus_fixup_rule_may_apply: Cell<bool>,
    /// Whether a layout requested web fonts that it went without.
    requested_wanted_font_faces: Cell<bool>,
    svg_paint_resource_changes: Cell<u64>,
    svg_paint_resource_changes_when_style_flew: Cell<u64>,
    svg_paint_resource_changes_when_layout_flew: Cell<u64>,
}

/// Whether the changes script made to the SVG paint resources of `document` are those that the frame being painted saw:
/// as they were when its layout flew, for a frame that flew.
pub(crate) fn svg_paint_resources_are_as_painted_frame_saw_them(document: NodeRef, host: &DocumentHost) -> bool {
    let state = &host.host_tables().flown_layout;
    !document.document_core().reads_layout_as_it_flew.get()
        || state.svg_paint_resource_changes == state.svg_paint_resource_changes_when_layout_flew
}

/// Runs `body` while the writes the host of `document` queued before it wait behind those made meanwhile.
fn with_writes_set_aside<R>(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    body: impl FnOnce(&mut MainThread<'_>) -> R,
) -> R {
    begin_writes_set_aside(main_thread, document);
    let result = body(main_thread);
    end_writes_set_aside(main_thread, document);
    result
}

fn begin_writes_set_aside(main_thread: &mut MainThread<'_>, document: NodeRef) {
    // NB: Script reads the document as it wrote it, so the reactions to a promise that is resolved meanwhile wait.
    (microtask_hooks(main_thread).defer_checkpoints)();
    host_of(document).set_writes_aside();
}

fn end_writes_set_aside(main_thread: &mut MainThread<'_>, document: NodeRef) {
    // A recording made while the writes were set aside painted without them, and took the requests to record they made.
    if host_of(document).queue_writes_set_aside() {
        request_document_repaint(
            main_thread,
            document,
            DisplayListInvalidation::PaintCommandsAndHitTestList,
        );
    }
    did_queue_style_writes_set_aside(main_thread, document);
    (microtask_hooks(main_thread).resume_checkpoints)();
}

/// Has `document` read as the layout that flew left it, until [`rust_dom_document_end_reading_layout_as_it_flew`]: the
/// writes made since wait behind those made meanwhile, and its layout is up to date as of the frame.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_begin_reading_layout_as_it_flew(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter();
    begin_writes_set_aside(&mut main_thread, document);
    assert!(!document.document_core().reads_layout_as_it_flew.replace(true));
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_end_reading_layout_as_it_flew(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter();
    document.document_core().reads_layout_as_it_flew.set(false);
    end_writes_set_aside(&mut main_thread, document);
}

/// Lets the style update of `document` fly beside the event loop where nothing keeps it in step. The next style update
/// takes its reactions in. Answers whether the update flies.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_let_style_update_fly(document: EntryNode<'_>) -> bool {
    let (mut main_thread, document) = document.enter();
    if document.document_core().has_flown_style_update() {
        return false;
    }
    let Some(license) = FlightLicense::of_rendering_update(document) else {
        return false;
    };
    let flies = style_update::let_style_update_fly(&mut main_thread, document, &license);
    let state = &host_of(document).host_tables().flown_layout;
    state
        .svg_paint_resource_changes_when_style_flew
        .set(state.svg_paint_resource_changes.get());
    flies
}

/// Brings the style of `document` up to date, and lets the first round of the rendering update's layout fly beside the
/// event loop where nothing keeps it in step and the layout is not up to date. The next layout update takes it in.
/// Answers whether the round flies.
///
/// The style a rendering update's layout lays out is brought up to date first, as the layout update would: the round
/// then reads it as it is, and what is written beside the round is the next layout update's. The round takes in the
/// list items that wait to be renumbered and the top layer changes first, as the layout update's first round does.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_let_layout_fly(document: EntryNode<'_>) -> bool {
    let (mut main_thread, document) = document.enter();
    if FlightLicense::of_rendering_update(document).is_none() {
        return false;
    }
    // The round views the style records the style update leaves it as a layout update does, inside an epoch that spans
    // both and ends behind the round.
    let host = host_of(document);
    style_engine_begin_style_record_view_epoch(host);
    update_style(&mut main_thread, document);
    let flies = let_first_round_fly(&mut main_thread, document);
    style_engine_end_style_record_view_epoch(host);
    flies
}

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LayoutOfFlownStyle {
    /// The layout takes in what was written beside the style update.
    TakesInWritesBeside,
    Flies,
    /// The style that flew left nothing to lay out.
    UpToDate,
}

/// As [`rust_dom_document_let_layout_fly`], for a style update that has landed: the layout goes on from the style as it
/// flew, and what was written beside it is the next style update's, where that can be kept apart. The layout then
/// records the last remembered sizes ahead of those writes.
///
/// What script writes beside a style update comes after the whole rendering update, so the writes wait: those of style
/// held as they were beside the update, and the others set aside.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_let_layout_of_flown_style_fly(document: EntryNode<'_>) -> LayoutOfFlownStyle {
    let (mut main_thread, document) = document.enter();
    let main_thread = &mut main_thread;
    let Some(host) = host_if_made(document) else {
        return LayoutOfFlownStyle::TakesInWritesBeside;
    };
    if !document.document_core().has_flown_style_update()
        || !is_active(document)
        || FlightLicense::of_rendering_update(document).is_none()
        // NB: A read that waited for the style update but left it undrained had what was written before it applied, all
        //     but the style held for the drain.
        || host.applied_writes_beside_flown_style()
        || has_changes_taken_in_from_document(document)
    {
        return LayoutOfFlownStyle::TakesInWritesBeside;
    }

    style_engine_begin_style_record_view_epoch(host);
    // NB: The layout is not up to date until the round that flies here has landed, and the drain asks whether it is.
    let layout = with_writes_set_aside(main_thread, document, |main_thread| {
        lay_out_flown_style(main_thread, document, host)
    });
    style_engine_end_style_record_view_epoch(host);
    layout
}

/// Whether `document` has changes that a layout takes in from the document rather than from its writes.
fn has_changes_taken_in_from_document(document: NodeRef) -> bool {
    has_pending_top_layer_changes(document)
        || has_pending_list_item_renumbers(document)
        || has_stale_list_item_counters(document)
}

fn lay_out_flown_style(main_thread: &mut MainThread<'_>, document: NodeRef, host: &DocumentHost) -> LayoutOfFlownStyle {
    let state = &host.host_tables().flown_layout;
    // NB: The changes script made to the paint resources beside the style update are not the layout's.
    let svg_paint_resource_changes_beside_style =
        state.svg_paint_resource_changes.get() - state.svg_paint_resource_changes_when_style_flew.get();
    let (_, read) = begin_layout_read(document);
    drain_flown_style_update(main_thread, document, read);
    // NB: What the drain published waits behind what script published beside the update, so they can not be told apart.
    if host.holds_publication_of_style_drain() || has_changes_taken_in_from_document(document) {
        return LayoutOfFlownStyle::TakesInWritesBeside;
    }
    let layout = if let_first_round_fly(main_thread, document) {
        LayoutOfFlownStyle::Flies
    } else {
        if FlightLicense::of_rendering_update(document).is_none() || !layout_is_up_to_date(document) {
            return LayoutOfFlownStyle::TakesInWritesBeside;
        }
        state.may_go_on.set(false);
        // NB: Style alone may have made the focused area not focusable, as where it hides it in place.
        state
            .focus_fixup_rule_may_apply
            .set(focus_fixup_rule_may_apply_after_layout(
                main_thread,
                document.document_core().focused_area(),
            ));
        LayoutOfFlownStyle::UpToDate
    };
    state
        .svg_paint_resource_changes_when_layout_flew
        .set(state.svg_paint_resource_changes.get() - svg_paint_resource_changes_beside_style);
    render_state_record_last_remembered_sizes(host, false);
    layout
}

fn let_first_round_fly(main_thread: &mut MainThread<'_>, document: NodeRef) -> bool {
    // The style update may have given the document what keeps its layout in step, such as the first animation that
    // names its timeline.
    let Some(license) = FlightLicense::of_rendering_update(document).filter(|_| is_active(document)) else {
        return false;
    };
    let (host, read) = begin_layout_read(document);
    update_highlight_states_if_needed(main_thread, document, read);
    let focus_fixup_rule_may_apply =
        focus_fixup_rule_may_apply_after_layout(main_thread, document.document_core().focused_area());
    let flight = let_first_layout_round_fly(main_thread, host, read, &license);
    if flight == FirstLayoutRoundFlight::DoesNotFly {
        return false;
    }
    // NB: Intersections are observed in the layout that flies, so no read has it skipped.
    if (intersection_observer_hooks(main_thread).has_observation_targets)(document.cell()) {
        host.keep_unbegun_round();
    }
    let state = &host.host_tables().flown_layout;
    state.focus_fixup_rule_may_apply.set(focus_fixup_rule_may_apply);
    state
        .may_go_on
        .set(flight == FirstLayoutRoundFlight::FliesAndMayNotBeTheLast);
    state
        .svg_paint_resource_changes_when_layout_flew
        .set(state.svg_paint_resource_changes.get());
    true
}

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FlownLayout {
    /// The document is not laid out: another round goes on from this one.
    GoesOn,
    /// The document is laid out without the web fonts that the layout requested. It lays out again, as one may be there
    /// at once.
    RequestedFontFaces,
    LaidOut,
}

/// Takes in the layout round of `document` that flew, as the frame it flew in left the document, and answers how that
/// left the document: no other round runs, so what was written since the round flew is the next layout update's.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_take_flown_layout_in(
    document: EntryNode<'_>,
    style_left_nothing_to_lay_out: bool,
) -> FlownLayout {
    let (mut main_thread, document) = document.enter();
    let main_thread = &mut main_thread;
    if !is_active(document) || host_if_made(document).is_none() {
        return FlownLayout::GoesOn;
    }
    let (host, read) = begin_layout_read(document);
    style_engine_begin_style_record_view_epoch(host);
    // NB: A frame that is waited for skips the layout it has not begun, as what waits lays out again. The rendering
    //     update goes on from that layout, so it runs first.
    host.take_whole_frame_in(read);
    let laid_out = if style_left_nothing_to_lay_out {
        !has_size_containers_needing_evaluation_after_layout(host, read)
    } else {
        take_flown_round_in(main_thread, host, read)
    };
    style_engine_end_style_record_view_epoch(host);
    hand_svg_root_natural_size_to_container(main_thread, document);
    layout_step(main_thread, document, DocumentLayoutStep::FlushPendingDomMutations);
    // As after a layout update's pass, a face the round reached is requested now. A box the round built that was handed
    // an image already there, or a face that was requested, lays out again, as the layout update does: the round did
    // not lay the document out.
    request_wanted_font_faces(main_thread, host);
    let core = document.document_core();
    if !laid_out || core.owed_image_arrived.get() {
        return FlownLayout::GoesOn;
    }
    // As after a layout update, the scroll offsets follow the layout before intersections are observed in it.
    clamp_viewport_scroll_offset(document);
    if core.needs_scroll_container_resnap.get() {
        (scroll_hooks::hooks().re_snap_scroll_containers)(document.cell());
        layout_step(main_thread, document, DocumentLayoutStep::FlushPendingDomMutations);
    }
    match host.host_tables().flown_layout.requested_wanted_font_faces.get() {
        true => FlownLayout::RequestedFontFaces,
        false => FlownLayout::LaidOut,
    }
}

/// Requests the loads of the web fonts that the layout of the document of `host` wanted.
pub(crate) fn request_wanted_font_faces(main_thread: &mut MainThread<'_>, host: &DocumentHost) {
    if (font_computer_hooks(main_thread).request_wanted_pending_faces)() {
        host.host_tables().flown_layout.requested_wanted_font_faces.set(true);
    }
}

/// Answers whether a font face that the last layout of `document` went without may be there by now.
pub(crate) fn take_requested_font_faces(document: NodeRef) -> bool {
    host_of(document)
        .host_tables()
        .flown_layout
        .requested_wanted_font_faces
        .take()
}

/// An `<embed>` or `<object>` showing `document` is sized from its `<svg>` document element, whose natural size only
/// the layout of `document` works out. Hands it over as it changes, through the UI process to a container hosted in
/// another process.
pub(crate) fn hand_svg_root_natural_size_to_container(main_thread: &mut MainThread<'_>, document: NodeRef) {
    let Some(navigable) =
        node_navigable(document).filter(|navigable| is_shown_by_embed_or_object(document, *navigable))
    else {
        return;
    };
    let (host, read) = begin_layout_read(document);
    let Some(natural_size) = take_changed_document_svg_root_natural_size(host, read) else {
        return;
    };
    match navigable.container() {
        Some(container) => set_natural_size_of_content_document(main_thread, container, &natural_size),
        // SAFETY: The document is live.
        None => unsafe { web_html_set_natural_size_for_remote_container(document, &natural_size) },
    }
}

/// Whether an embed or object element, which another process may host, shows `document`.
pub(crate) fn is_shown_by_embed_or_object(document: NodeRef, navigable: LocalNavigableRef) -> bool {
    match navigable.container() {
        Some(container) => matches!(
            container.class_id(),
            NodeClassId::HTMLEmbedElement | NodeClassId::HTMLObjectElement
        ),
        // SAFETY: The document is live.
        None => navigable.parent().is_some() && unsafe { web_html_remote_container_is_embed_or_object(document) },
    }
}

/// Notes that an SVG paint resource of `document` may have changed, and paints again what shows one.
pub(crate) fn note_svg_paint_resources_changed(main_thread: &mut MainThread<'_>, document: NodeRef) {
    let Some(host) = host_if_made(document) else {
        return;
    };
    let changes = &host.host_tables().flown_layout.svg_paint_resource_changes;
    changes.set(changes.get() + 1);
    if render_state_note_svg_paint_resources_changed(host) {
        request_document_repaint(main_thread, document, DisplayListInvalidation::No);
    }
}

/// Whether the rendering update may have to fix up the focused area of `document`. Whether that stays focusable is only
/// known once its style is taken in: from then on, only where there is a focused area to fix up, or where that takes
/// its layout to tell.
/// NB: A layout that may go on after the one that flew may restyle the focused area, as a container query it resolves
///     does.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_focus_fixup_rule_may_apply_in_update(
    document: EntryNode<'_>,
    style_taken_in: bool,
) -> bool {
    let (_, document) = document.enter();
    match host_if_made(document).map(|host| &host.host_tables().flown_layout) {
        // NB: The style of that layout tells, which was read ahead of it: a read beside the layout waits for it.
        Some(state) if style_taken_in && !state.may_go_on.get() => state.focus_fixup_rule_may_apply.get(),
        None if style_taken_in => false,
        _ => focus_fixup_rule_may_apply(document.document_core().focused_area()),
    }
}

/// Whether the layout of `document` that flew last may ask for another round, which takes in what was written since it
/// flew: it built boxes, or a container query may restyle what it laid out.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_flown_layout_may_go_on(document: EntryNode<'_>) -> bool {
    let (_, document) = document.enter();
    host_if_made(document).is_some_and(|host| host.host_tables().flown_layout.may_go_on.get())
}

/// Whether a layout may move a scroll offset of `document`: it clamps those of what is scrolled, and snaps scroll
/// containers.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_layout_may_move_scroll_offsets(document: EntryNode<'_>) -> bool {
    let (_, document) = document.enter();
    if node_navigable(document).is_none() {
        return false;
    }
    host_if_made(document).is_some_and(|host| {
        let viewport = viewport_rect(document);
        document.document_core().may_have_scroll_snap_areas.get()
            || viewport.x.raw_value() != 0
            || viewport.y.raw_value() != 0
            || host.may_have_scrolled_boxes()
    })
}

/// Whether anything written beside the style update of `document` in flight may have style to update.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_wrote_style_beside_flown_style_update(document: EntryNode<'_>) -> bool {
    let (_, document) = document.enter();
    host_of(document).wrote_style()
}

/// Whether a write queued behind the frame in flight may leave the layout of `document` out of date.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_has_queued_writes_that_may_stale_layout(document: EntryNode<'_>) -> bool {
    let (_, document) = document.enter();
    has_pending_top_layer_changes(document)
        || host_if_made(document).is_some_and(DocumentHost::queued_writes_may_stale_layout)
}
