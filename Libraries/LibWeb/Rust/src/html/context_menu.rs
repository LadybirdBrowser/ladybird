/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the context menu of a document is about: a node, an image, a link and the selected text.

use core::ops::ControlFlow;
use core::ptr::NonNull;

use crate::css::css_pixels::{CssPixelPoint, CssPixelRect, CssPixelSize, CssPixels};
use crate::dom::bindings::{OnMainThread, main_thread_and_node};
use crate::dom::box_description::dom_node_of_row;
use crate::dom::cssom_view::{
    bounding_client_rect_of, document_element, forced_read, range_client_rects_contain_point,
};
use crate::dom::dispatch::fire_a_synthetic_pointer_event;
use crate::dom::editability::is_editable_or_editing_host;
use crate::dom::event_listeners::has_event_listener_of_type_in;
use crate::dom::language::parent_or_shadow_host_element;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::containing_shadow_root;
use crate::dom::range::RangeCell;
use crate::dom::visual_viewport::DocumentVisualViewport;
use crate::html::body::body_element;
use crate::html::focus::focused_area;
use crate::html::hover_link::enclosing_link_element;
use crate::html::image::current_src;
use crate::html::mouse_selection::{HitWalk, MouseSelection, MouseSelector};
use crate::html::text_control::is_text_control;
use crate::layout::node_facts::kind_is_text;
use crate::painting::paint_read::PaintRead as _;
use crate::selection::core::get_selection;
use crate::stage::MainThread;

/// Where a context menu opens, if the mouse opened it.
#[derive(Clone, Copy)]
pub struct ContextMenuPosition {
    pub in_visual_viewport: CssPixelPoint,
    pub in_layout_viewport: CssPixelPoint,
}

pub struct ContextMenuTarget {
    /// The node whose menu is shown.
    pub node: NonNull<NodeCell>,
    /// The element that a content script in the document may retrieve for this menu.
    pub target_element: Option<NonNull<NodeCell>>,
    /// The image that the menu acts on, if any.
    pub image: Option<NonNull<NodeCell>>,
    /// The link that the menu acts on, if any.
    pub link: Option<NonNull<NodeCell>>,
}

/// The target of the context menu that opens in `document`, whose layout is up to date, once the contextmenu event was
/// dispatched to `event_target`. There is none where the mouse is no longer over anything.
pub fn context_menu_target(
    cx: impl OnMainThread,
    document: &NodeCell,
    event_target: &NodeCell,
    position: Option<ContextMenuPosition>,
) -> Option<ContextMenuTarget> {
    let (_, event_target) = main_thread_and_node(cx, event_target);
    let (mut main_thread, document) = main_thread_and_node(cx, document);

    let (target, mut node) = match position {
        // AD-HOC: Retarget the user-agent context menu now that layout has potentially changed.
        //
        //         We also prioritize the layout node's DOM node. This gives us the parent of a text fragment instead of
        //         the containing block. It also gives us the <img> element instead of an associated <map> element that
        //         other events target, matching how some other browsers behave.
        //
        //         Others do not do this retargeting, and also opt not to target an <img> element when the cursor is
        //         above a <map> element.
        Some(position) => {
            let selection = MouseSelection::idle();
            let mut selector = MouseSelector::new(&mut main_thread, &selection, document);
            let hit = selector.hit_test(position.in_visual_viewport)?;
            let (target, row) = (hit.node?, hit.row?);
            let rows = selector.host()?.fresh_rows(forced_read());
            let node = dom_node_of_row(selector.main_thread, document, &rows, row)
                .or_else(|| (!target.is_element()).then(|| parent_or_shadow_host_element(target))?)
                .unwrap_or(target);
            (target, node)
        }
        None => (event_target, event_target),
    };

    // AD-HOC: Skip up the tree to the first ancestor that is not a UA shadow DOM node, and use its context menu.
    //         Media elements' controls' shadow DOM nodes should not have their own context menu, but rather
    //         activate their parent media element's menu.
    while let Some(host) = containing_shadow_root(node)
        .filter(|root| root.is_user_agent_internal_shadow_root())
        .and_then(|root| root.host())
    {
        node = host;
    }

    let mut image = has_image_to_act_on(node).then_some(node);
    // NB: Selected text keeps its menu too, wherever it is and whatever it spans.
    if let Some(position) = position
        && image.is_none()
        && !has_own_context_menu(&main_thread, node)
        && !has_selection_at(cx, document, Some(position))
    {
        image = image_beneath_overlays(&mut main_thread, document, position.in_visual_viewport);
    }

    // Give text the menu target of its parent element. A closed shadow tree exposes only its host.
    let mut element = if node.is_element() {
        Some(node)
    } else {
        parent_or_shadow_host_element(node)
    };
    let mut root = containing_shadow_root(node);
    while let Some(shadow) = root {
        if shadow.is_closed_shadow_root() || shadow.is_user_agent_internal_shadow_root() {
            element = shadow.host();
        }
        root = shadow.host().and_then(containing_shadow_root);
    }
    let cell = |node: NodeRef| NonNull::from(node.cell());
    Some(ContextMenuTarget {
        node: cell(node),
        target_element: element.map(cell),
        image: image.map(cell),
        link: enclosing_link_element(&main_thread, target).map(cell),
    })
}

/// The range that is selected in `document`, if it is not collapsed, and `viewport_position` is in it where one is given.
pub fn selected_range(
    cx: impl OnMainThread,
    document: &NodeCell,
    viewport_position: Option<CssPixelPoint>,
) -> Option<NonNull<RangeCell>> {
    selected_range_at(cx, main_thread_and_node(cx, document).1, viewport_position)
}

/// Whether something is selected in `document`, and `position` is in it where one is given.
pub fn has_selection(cx: impl OnMainThread, document: &NodeCell, position: Option<ContextMenuPosition>) -> bool {
    has_selection_at(cx, main_thread_and_node(cx, document).1, position)
}

fn has_selection_at(cx: impl OnMainThread, document: NodeRef, position: Option<ContextMenuPosition>) -> bool {
    let mut main_thread = MainThread::of(cx);
    if get_selection(document).is_none_or(|selection| selection.is_composed_collapsed(&main_thread)) {
        return false;
    }
    let Some(position) = position else {
        return true;
    };
    // NB: A selection across shadow roots has no range to take the rects of.
    selected_range_at(cx, document, Some(position.in_layout_viewport)).is_some()
        || MouseSelector::new(&mut main_thread, &MouseSelection::idle(), document)
            .has_selected_text_at(position.in_visual_viewport, position.in_layout_viewport)
}

fn selected_range_at(
    cx: impl OnMainThread,
    document: NodeRef,
    viewport_position: Option<CssPixelPoint>,
) -> Option<NonNull<RangeCell>> {
    let selection = get_selection(document)?;
    if selection.is_collapsed_steps(&MainThread::of(cx)) {
        return None;
    }
    selection.range().filter(|range| {
        viewport_position.is_none_or(|position| {
            // SAFETY: The selection of a live document keeps its range alive.
            let range = unsafe { range.as_ref() };
            range_client_rects_contain_point(cx, range, position.x.to_double(), position.y.to_double())
        })
    })
}

/// Whether `node` is an image with a source.
/// NB: An image without a source has nothing for the image menu to act on.
fn has_image_to_act_on(node: NodeRef) -> bool {
    node.class_id() == NodeClassId::HTMLImageElement && !current_src(node).is_empty()
}

fn node_or_ancestor_listens_for_contextmenu(node: NodeRef) -> bool {
    let types = [ak::fly_string_raw!("contextmenu")];
    core::iter::successors(Some(node), |node| node.parent_or_shadow_host())
        .any(|node| has_event_listener_of_type_in(node.into(), &types))
}

/// Media and editable content have menus of their own, which an image below them must not replace.
fn has_own_context_menu(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::HTMLMediaElement)
        || is_text_control(&node)
        || is_editable_or_editing_host(main_thread, node)
}

/// Sites often cover an image with a transparent layer, or a caption, so the topmost box at a position may not be what
/// the user is pointing at. This looks through such layers for an image, but stops at one that hides what is below it,
/// and at one whose page may be handling context menus itself.
fn image_beneath_overlays(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    position: CssPixelPoint,
) -> Option<NodeRef> {
    let selection = MouseSelection::idle();
    let mut selector = MouseSelector::new(main_thread, &selection, document);
    let mut image = None;
    selector.for_each_hit(position, HitWalk::TopmostFirst, |selector, host, hit| {
        let rows = host.fresh_rows(forced_read());
        let Some(kind) = rows.node(hit.hit_node).map(|node| node.kind) else {
            return ControlFlow::Continue(());
        };
        // NB: A pseudo-element's box has no DOM node, but it can hide what is below it all the same.
        if let Some(node) = dom_node_of_row(selector.main_thread, document, &rows, hit.hit_node) {
            if node_or_ancestor_listens_for_contextmenu(node)
                || has_own_context_menu(selector.main_thread, node)
                || node.class_id() == NodeClassId::HTMLCanvasElement
                || node.class_id().is_a(NodeClassId::NavigableContainer)
            {
                return ControlFlow::Break(());
            }
            if has_image_to_act_on(node) {
                image = Some(node);
                return ControlFlow::Break(());
            }
        }
        // NB: A background image is not taken to hide anything, as we can't cheaply tell whether it is opaque, and
        //     overlays often draw a transparent one, such as a play icon.
        let hides_what_is_below_it = !kind_is_text(kind)
            && host.read_rows(forced_read(), false, |rows| {
                rows.node_style_if_live(hit.hit_node)
                    .is_some_and(|style| style.effects().opacity == 1.0 && style.background_color() >> 24 == 255)
            });
        if hides_what_is_below_it {
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    });
    image
}

/// Asks the page whether the keyboard may open the context menu of `document` while the UIEvents::KeyModifier keys
/// `modifiers` are held. Answers the element that the menu is for if so. Runs script.
/// https://w3c.github.io/pointerevents/#maybe-show-context-menu
pub fn maybe_open_keyboard_context_menu(
    cx: impl OnMainThread,
    document: &NodeCell,
    modifiers: u32,
) -> Option<NonNull<NodeCell>> {
    let (mut main_thread, document) = main_thread_and_node(cx, document);
    let element = focused_area(document)
        .filter(|area| area.is_element())
        .or_else(|| body_element(document))
        .or_else(|| document_element(document))?;
    let event_type = ak::fly_string_raw!("contextmenu");
    if !fire_a_synthetic_pointer_event(&mut main_thread, element, event_type, false, modifiers) {
        return None;
    }
    (element.is_connected() && element.document() == document).then(|| NonNull::from(element.cell()))
}

/// Where in the layout viewport of `document` the context menu opens that the keyboard asked for at `element`: below
/// what is visible of a focused element.
pub fn keyboard_context_menu_position(cx: impl OnMainThread, document: &NodeCell, element: &NodeCell) -> CssPixelPoint {
    let mut visual_viewport = DocumentVisualViewport::of(cx, document);
    let position = visual_viewport.offset();
    let (_, element) = main_thread_and_node(cx, element);
    let (mut main_thread, document) = main_thread_and_node(cx, document);
    if focused_area(document) != Some(element) {
        return position;
    }
    let viewport_size = CssPixelSize::new(
        CssPixels::nearest_value_for(visual_viewport.width()),
        CssPixels::nearest_value_for(visual_viewport.height()),
    );
    let visible_rect = bounding_client_rect_of(&mut main_thread, element)
        .intersected(CssPixelRect::from_location_and_size(position, viewport_size));
    if visible_rect.is_empty() {
        return position;
    }
    CssPixelPoint::new(visible_rect.left(), visible_rect.bottom())
}
