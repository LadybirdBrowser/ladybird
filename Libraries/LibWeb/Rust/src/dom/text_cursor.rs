/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The text cursor of a document: where it is, where it paints, and scrolling it into view.

use super::box_description::async_scroll_node_stable_id;
use super::cssom_view::{forced_read, layout_node, viewport_mapping_of};
use super::document::{UpdateLayoutReason, update_layout};
use super::editability::is_editable_or_editing_host;
use super::entry_node::EntryNode;
use super::layout_invalidation::set_needs_repaint;
use super::node_ref::NodeRef;
use super::rare_extras::{ensure_rare_extras, rare_extras};
use super::scroll_hooks;
use super::weak_node::WeakNode;
use crate::css::css_enums::visibility;
use crate::css::style::reaction_application::{DisplayListInvalidation, request_document_repaint};
use crate::css::style::sheet_input::host_if_made;
use crate::editing::algorithms::{child_at_index, is_text};
use crate::editing::exec_command::is_mutable;
use crate::editing::writing_suggestions::dismiss_suggestion;
use crate::html::focus::focused_area;
use crate::html::key_input::is_text_entry_control;
use crate::html::keyboard_scroll::invalidate_keyboard_scroll_state;
use crate::html::text_control::{self, TEXT_AFFINITY_DOWNSTREAM};
use crate::layout::node_data::NodeSlotId;
use crate::layout::script_entries::{Caret, CaretPositionInLayout, caret_in_layout};
use crate::layout::used_values::FfiCssPixelRect;
use crate::painting::ffi::scroll_target_for_text_position;
use crate::painting::host::{FfiCaretPaint, FfiCaretPaintKind};
use crate::painting::paint_read::PaintRead;
use crate::painting::viewport_mapping::ResolvedViewportMapping;
use crate::render_state::{BegunRead, DocumentHost};
use crate::selection::core::get_selection;
use crate::stage::MainThread;
use crate::stage::MayRunScript;

/// A boundary point, and which visual line a cursor there is on where the line wraps at it.
#[derive(Clone, Copy)]
pub(crate) struct CursorPosition {
    pub(crate) node: NodeRef,
    pub(crate) offset: u32,
    pub(crate) downstream: bool,
}

/// The position of the user's cursor in the focused area of `document`, which only a collapsed selection has.
pub(crate) fn cursor_position(main_thread: &MainThread<'_>, document: NodeRef) -> Option<CursorPosition> {
    let focused_area = focused_area(document)?;
    if text_control::is_text_control(&focused_area) {
        // Some types of <input> tags shouldn't have a cursor, like buttons
        if !is_text_entry_control(focused_area) {
            return None;
        }
        let core = text_control::text_control_core(&focused_area);
        let node = text_control::text_node(&focused_area)?;
        return (core.selection_start() == core.selection_end()).then(|| CursorPosition {
            node,
            offset: core.selection_end(),
            downstream: core.selection_end_affinity.get() == TEXT_AFFINITY_DOWNSTREAM,
        });
    }
    if !is_editable_or_editing_host(main_thread, focused_area) {
        return None;
    }
    let selection = get_selection(document).filter(|selection| selection.is_composed_collapsed(main_thread))?;
    let ((node, offset), _) = selection.points(main_thread)?;
    Some(CursorPosition {
        node,
        offset,
        downstream: selection.focus_affinity() == TEXT_AFFINITY_DOWNSTREAM,
    })
}

/// The caret position the layout has for `offset` in `node`, where `row_of` finds the row of the layout node of a node.
pub(crate) fn caret_position_in_layout(
    main_thread: &MainThread<'_>,
    node: NodeRef,
    offset: usize,
    downstream: bool,
    row_of: impl Fn(NodeRef) -> Option<NodeSlotId>,
) -> Option<CaretPositionInLayout> {
    let row = row_of(node)?;
    let child_before = offset.checked_sub(1).and_then(|index| child_at_index(node, index));
    let row_or_invalid = |child: Option<NodeRef>| child.and_then(&row_of).unwrap_or(NodeSlotId::INVALID);
    Some(CaretPositionInLayout {
        node: row,
        offset,
        downstream,
        child_before: row_or_invalid(child_before),
        child_before_length: child_before.map_or(0, |child| child.read(main_thread).length()),
        child_after: row_or_invalid(child_at_index(node, offset)),
    })
}

/// The caret at `position`, in the layout as it is, mapped to the viewport through `viewport_mapping`.
fn caret_at(
    main_thread: &MainThread<'_>,
    host: &DocumentHost,
    position: CursorPosition,
    viewport_mapping: &ResolvedViewportMapping,
) -> Option<Caret> {
    let position = caret_position_in_layout(
        main_thread,
        position.node,
        position.offset as usize,
        position.downstream,
        |node| layout_node(main_thread, host, node),
    )?;
    caret_in_layout(host, position, viewport_mapping)
}

fn caret_paint(main_thread: &MainThread<'_>, document: NodeRef) -> Option<FfiCaretPaint> {
    let position = cursor_position(main_thread, document)?;
    // The caret paints only while the cursor node is editable (or a mutable text control has focus), and the recorder
    // paints it only while the window has focus.
    let mutable_control = focused_area(document)
        .filter(text_control::is_text_control)
        .filter(|&control| is_mutable(main_thread, control));
    if mutable_control.is_none() && !is_editable_or_editing_host(main_thread, position.node) {
        return None;
    }

    let host = host_if_made(document)?;
    let caret = caret_at(main_thread, host, position, &ResolvedViewportMapping::unmapped())?;
    let color = host.read_rows(forced_read(), false, |rows| {
        let style = rows.node_style_if_live(caret.style_source)?;
        // https://drafts.csswg.org/css-ui-4/#caret-color
        // auto: "User agents should use currentColor." It computes to auto, so the box's own color is read here.
        (style.visibility() == visibility::VISIBLE && style.effects().opacity != 0.0)
            .then(|| style.inherited_ui().caret_color.color.resolve(style.current_color()))
    })?;
    Some(FfiCaretPaint {
        kind: caret.paint,
        block: caret.block,
        owner: caret.owner,
        rect: caret.rect.into(),
        color: libgfx_rust::Color(color),
        blink_cycle_start_time_ns: document.document_core().cursor_blink_cycle_start_time_ns.get(),
        should_blink: !crate::html::media_presentation::window_is_in_test_mode(),
    })
}

/// Where the caret of `document` paints, for a recording that reads the layout in `read`.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_caret_paint(document: EntryNode<'_>, _: &BegunRead, out: &mut FfiCaretPaint) {
    let (main_thread, document) = document.enter();
    *out = caret_paint(&main_thread, document).unwrap_or(FfiCaretPaint {
        kind: FfiCaretPaintKind::None,
        block: NodeSlotId::INVALID,
        owner: NodeSlotId::INVALID,
        rect: FfiCssPixelRect::default(),
        color: libgfx_rust::Color(0),
        blink_cycle_start_time_ns: 0,
        should_blink: false,
    });
}

/// Brings layout up to date, and leaves the bounds of the caret of `document` in its viewport in `out`. Used to position
/// platform overlays such as the IME candidate window. Answers false when no editable element is focused or when layout
/// isn't ready.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_caret_rect(document: EntryNode<'_>, out: &mut FfiCssPixelRect) -> bool {
    let (mut main_thread, document) = document.enter_to_run_script();
    let Some(position) = cursor_position(&main_thread, document) else {
        return false;
    };
    update_layout(&mut main_thread, document, UpdateLayoutReason::InputCaretRect);

    let caret = host_if_made(document).and_then(|host| {
        let viewport_mapping = viewport_mapping_of(&main_thread, host, document);
        caret_at(&main_thread, host, position, &viewport_mapping)
    });
    let Some(caret) = caret else {
        return false;
    };
    *out = caret.viewport_rect.into();
    true
}

/// Has `document` paint its cursor where it is now, and no longer where it was.
pub(crate) fn cursor_moved(main_thread: &mut MainThread<'_>, document: NodeRef) {
    let node = cursor_position(main_thread, document).map(|position| position.node);

    // NB: Also repaint the node the cursor moved away from, so the old caret disappears.
    let previous = rare_extras(document)
        .and_then(|extras| extras.rarer())
        .and_then(|rarer| rarer.last_repainted_cursor_node.take())
        .and_then(|previous| previous.get());
    if let Some(previous) = previous.filter(|&previous| Some(previous) != node) {
        set_needs_repaint(main_thread, previous);
    }
    if let Some(node) = node {
        ensure_rare_extras(main_thread, document)
            .ensure_rarer()
            .last_repainted_cursor_node
            .set(Some(WeakNode::new(node)));
        set_needs_repaint(main_thread, node);
    }
}

/// Starts the blinking of the cursor of `document` over, and paints it where it is now.
pub(crate) fn cursor_moved_and_blinks_anew(main_thread: &mut MainThread<'_>, document: NodeRef) {
    document.document_core().reset_cursor_blink_cycle();
    cursor_moved(main_thread, document);
}

/// Runs the steps for `document` as the window of its page got or lost the focus.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_window_focus_changed(
    document: EntryNode<'_>,
    has_focus: bool,
    is_active_document_of_local_root: bool,
) {
    let (mut main_thread, document) = document.enter_to_run_script();
    invalidate_keyboard_scroll_state(document);
    if has_focus && is_active_document_of_local_root {
        document.document_core().reset_cursor_blink_cycle();
    }
    // A writing suggestion is for the user typing in the window, so leaving the window drops it.
    if !has_focus {
        dismiss_suggestion(&mut main_thread, document);
    }
    request_document_repaint(&mut main_thread, document, DisplayListInvalidation::PaintCommands);
}

/// Brings layout up to date, and scrolls the nearest box that scrolls the text of `text` so that the caret at `offset`
/// is in view.
pub(crate) fn scroll_text_offset_into_view(
    main_thread: &mut MayRunScript<'_>,
    text: NodeRef,
    offset: u32,
    downstream: bool,
    scroll_block_axis: bool,
) {
    let document = text.document();
    update_layout(main_thread, document, UpdateLayoutReason::ScrollCursorIntoView);
    let Some(host) = host_if_made(document) else {
        return;
    };
    let Some(row) = layout_node(main_thread, host, text) else {
        return;
    };
    let viewport_mapping = viewport_mapping_of(main_thread, host, document);
    let target = scroll_target_for_text_position(
        host,
        row,
        offset as usize,
        downstream,
        scroll_block_axis,
        &viewport_mapping,
    );
    let Some((container, scroll_offset)) = target else {
        return;
    };
    let read = forced_read();
    if let Some(container) = async_scroll_node_stable_id(main_thread, document, host, read, container) {
        (scroll_hooks::hooks().jump_to_scroll_offset.get(main_thread))(document.cell(), container, scroll_offset);
    }
}

/// Scrolls the focus of the selection of `document` into view, where it is in text.
pub(crate) fn scroll_selection_focus_into_view(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    let Some(selection) = get_selection(document) else {
        return;
    };
    if let Some((node, offset)) = selection.composed_focus_point(main_thread)
        && is_text(node)
    {
        let downstream = selection.focus_affinity() == TEXT_AFFINITY_DOWNSTREAM;
        scroll_text_offset_into_view(main_thread, node, offset, downstream, true);
    }
}
