/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The cursor that the mouse shows over a box, https://drafts.csswg.org/css-ui/#cursor

use crate::css::computed_value_types::ComputedCursor;
use crate::css::computed_value_views::ComputedValuesView;
use crate::css::css_enums::user_select;
use crate::dom::bindings::{OnMainThread, main_thread_and_node};
use crate::dom::cssom_view::{document_and_host, forced_read, layout_node};
use crate::dom::editability::is_editable_or_editing_host;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::containing_shadow_root;
use crate::dom::user_select::box_user_select_used_value;
use crate::html::input_state::{self, INPUT_FACT_HAS_SELECTABLE_TEXT};
use crate::layout::node_data::NodeSlotId;
use crate::painting::ffi::resizer_cursor;
use crate::painting::paint_read::PaintRead as _;
use crate::render_state::{resolve_predefined_cursor, standard_cursor_for_css_cursor};

pub use crate::render_state::{FfiPageCursor, StandardCursor};

/// What the mouse is over.
pub struct CursorTarget<'a> {
    /// The box that was hit.
    pub slot: NodeSlotId,
    /// The box whose resize handle was hit, if one was.
    pub resize_handle: Option<NodeSlotId>,
    pub is_text_fragment: bool,
    /// The node that the events of the mouse are dispatched to, and the box that their coordinates are relative to.
    pub node: &'a NodeCell,
    pub node_slot: NodeSlotId,
}

unsafe extern "C" {
    /// Asks the client of the page of `document` to show the image of `cursor`, the item `index` of the cursor list of the
    /// style of the box in `owner`, or of an element without one where it is the invalid slot. The image is painted for the
    /// box in `painted_for`, or for the parent of the owner where that is the invalid slot. Answers whether there is an
    /// image to show.
    fn web_page_show_image_cursor(
        document: &NodeCell,
        cursor: &ComputedCursor,
        index: u32,
        owner: NodeSlotId,
        painted_for: NodeSlotId,
    ) -> bool;
}

/// The cursor that the first value of a list of them that can be shown asks for.
enum CursorList {
    Standard(StandardCursor),
    /// The values up to a predefined one, of which any but the last are images.
    WithImages(Vec<ComputedCursor>),
}

fn cursor_list(style: ComputedValuesView<'_>, shows_text: bool) -> CursorList {
    let cursors = style.inherited_ui().cursor.as_slice();
    match cursors.first() {
        Some(cursor) if cursor.is_cursor_value => CursorList::WithImages(
            cursors
                .iter()
                .map(|cursor| ComputedCursor {
                    predefined: resolve_predefined_cursor(cursor.predefined, shows_text, style.writing_mode()),
                    ..cursor.clone()
                })
                .collect(),
        ),
        Some(cursor) => CursorList::Standard(standard_cursor_for_css_cursor(resolve_predefined_cursor(
            cursor.predefined,
            shows_text,
            style.writing_mode(),
        ))),
        // We should never get here
        None => CursorList::Standard(StandardCursor::None),
    }
}

/// The predefined cursor of the list, or none where the client shows the image of one of its values.
fn show_cursor(
    document: NodeRef,
    list: CursorList,
    owner: NodeSlotId,
    painted_for: NodeSlotId,
) -> Option<StandardCursor> {
    let cursors = match list {
        CursorList::Standard(cursor) => return Some(cursor),
        CursorList::WithImages(cursors) => cursors,
    };
    for (cursor, index) in cursors.iter().zip(0..) {
        if !cursor.is_cursor_value {
            return Some(standard_cursor_for_css_cursor(cursor.predefined));
        }
        // SAFETY: The document is live, and the boxes are ones of its layout.
        if unsafe { web_page_show_image_cursor(document.cell(), cursor, index, owner, painted_for) } {
            return None;
        }
    }
    // We should never get here
    Some(StandardCursor::None)
}

// https://drafts.csswg.org/css-ui/#valdef-cursor-auto
// The UA determines the cursor to display based on the current context: auto behaves as text over selectable text or
// editable elements, and default otherwise.
// NB: All of a text control is the text that can be edited, including any part of it its value doesn't reach, and the
//     parts of its shadow tree.
fn is_over_text_control(node: NodeRef) -> bool {
    let control = containing_shadow_root(node)
        .filter(|root| root.is_user_agent_internal_shadow_root())
        .and_then(|root| root.host())
        .unwrap_or(node);
    match control.class_id() {
        NodeClassId::HTMLInputElement => {
            input_state::facts(input_state::type_state(control)) & INPUT_FACT_HAS_SELECTABLE_TEXT != 0
        }
        class_id => class_id == NodeClassId::HTMLTextAreaElement,
    }
}

/// The predefined cursor to show over `target` in the layout of `document`, or none where the client was asked to show an
/// image instead.
pub fn cursor_over(cx: impl OnMainThread, document: &NodeCell, target: &CursorTarget<'_>) -> Option<StandardCursor> {
    let (mut main_thread, document) = main_thread_and_node(cx, document);
    let Some(host) = document_and_host(&main_thread, document) else {
        return Some(StandardCursor::Arrow);
    };
    if let Some(cursor) = target.resize_handle.and_then(|slot| resizer_cursor(host, slot)) {
        return Some(cursor);
    }

    let (_, node) = main_thread_and_node(cx, target.node);
    let node_box = if node.is_document() {
        host.row_identities(forced_read()).bound_viewport_row()
    } else {
        layout_node(&main_thread, host, node)
    };
    // NB: Text dispatches to its parent element in the flat tree, which has no box of its own when it is
    //     `display: contents`. The cursor over the text then resolves against the box the text is in.
    let node_box = node_box.or(target.is_text_fragment.then_some(target.node_slot));

    let is_selectable_text_fragment = target.is_text_fragment
        && node_box.is_some_and(|slot| {
            let rows = host.fresh_rows(forced_read());
            box_user_select_used_value(&mut main_thread, document, &rows, slot) != user_select::NONE
        });
    let shows_text =
        is_selectable_text_fragment || is_editable_or_editing_host(&main_thread, node) || is_over_text_control(node);
    if shows_text || (node.is_element() && node_box.is_some()) {
        let list = host.read_rows(forced_read(), false, |rows| {
            rows.node_style_if_live(target.slot)
                .map(|style| cursor_list(style, shows_text))
        });
        return match list {
            Some(list) => show_cursor(document, list, target.slot, node_box.unwrap_or(NodeSlotId::INVALID)),
            None => Some(StandardCursor::Arrow),
        };
    }

    // AD-HOC: Area elements are never rendered, so they have no layout node of their own to resolve a cursor from. Resolve
    //         the cursor from the area's computed values instead, falling back to the layout node of the image that renders
    //         the area's image map for image cursors.
    if node.class_id() == NodeClassId::HTMLAreaElement
        && let Some(list) = node.read(&main_thread).as_element().and_then(|area| {
            area.installed_style()
                .map(|style| cursor_list(style.computed_values(), false))
        })
    {
        return show_cursor(document, list, NodeSlotId::INVALID, target.slot);
    }
    Some(StandardCursor::Arrow)
}
