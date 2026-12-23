/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The pointer and mouse events that tell the nodes of a document of a pointer moving from one of them to another.

use core::ffi::c_void;

use ak::fly_string_raw;
use libcompositing_rust::css_pixels::CssPixelPoint;
use libjs_rust::api::{MarkedVec, Vm};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::cssom_view::{MouseEventGeometry, with_mouse_event_geometry};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::html::pointer_input;

use super::platform_event::{PlatformPointerInput, create_mouse_boundary_event};
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::on_main_thread;
use crate::dom::document::window_proxy_of_document;
use crate::dom::event::{AnyEvent, dispatch_an_event_of_the_user_agent};

/// Which boundary events to dispatch, as Page/EventHandler.cpp numbers them.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(dead_code, reason = "C++ makes the values")]
pub(crate) enum BoundaryEventTypes {
    Pointer,
    Mouse,
    All,
}

impl BoundaryEventTypes {
    fn includes(self, interface: BoundaryEventInterface) -> bool {
        self != match interface {
            BoundaryEventInterface::PointerEvent => Self::Mouse,
            BoundaryEventInterface::MouseEvent => Self::Pointer,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BoundaryEventInterface {
    PointerEvent,
    MouseEvent,
}

/// A boundary event that is about to be created.
pub(crate) struct BoundaryEvent {
    pub(crate) interface: BoundaryEventInterface,
    /// The raw word of the interned string of its type.
    pub(crate) event_type: usize,
    /// Whether the event is an over or out event, which bubbles from the node under the pointer, rather than an enter
    /// or leave event, which tells one node that the pointer entered or left it.
    pub(crate) is_over_or_out: bool,
    /// Where the pointer is in the target, or none if there is no pointer position or the target has no layout node.
    pub(crate) offset: Option<CssPixelPoint>,
}

/// The move of a pointer from one node of a document to another, either of which is none outside the document.
pub(crate) struct BoundaryCrossing {
    pub(crate) old_target: Option<DomNode>,
    pub(crate) target: Option<DomNode>,
    /// A removed old target leaves its nearest connected ancestor, whose inclusive ancestors the pointer has not left.
    pub(crate) removed_old_target_ancestor: Option<DomNode>,
}

/// `node` and its ancestors in the flat tree, innermost first, with where the pointer is in each. The marked list keeps the
/// nodes alive while listeners, which can remove them, run.
struct InclusiveAncestors<'vm> {
    nodes: MarkedVec<'vm, DomNode>,
    offsets: Vec<Option<CssPixelPoint>>,
    /// How many of the nodes the pointer enters or leaves. The others are ancestors of both targets of the crossing.
    crossed: usize,
}

impl<'vm> InclusiveAncestors<'vm> {
    fn of(vm: &'vm Vm, node: Option<DomNode>) -> Self {
        let nodes = MarkedVec::new(vm);
        let mut next = node;
        while let Some(node) = next {
            nodes.push(node);
            next = dom_bindings::flat_tree_parent(on_main_thread(vm), node.cell())
                // SAFETY: The parent of a live node is live.
                .map(|parent| unsafe { DomNode::from_cell(parent.as_ref()) });
        }
        let crossed = nodes.len();
        Self {
            nodes,
            offsets: Vec::new(),
            crossed,
        }
    }

    /// Computes the offsets of the pointer in the innermost node, which over and out events go to, and the crossed ones.
    fn compute_offsets(&mut self, geometry: &MouseEventGeometry<'_>, viewport_position: CssPixelPoint) {
        self.offsets = self
            .nodes
            .values()
            .iter()
            .take(self.crossed.max(1))
            .map(|node| geometry.offset(node.cell(), viewport_position))
            .collect();
    }
}

impl BoundaryCrossing {
    /// Dispatches the events of the crossing that `types` includes, each as `create_event` makes it, where the pointer
    /// is at `viewport_position` in the viewport of `document`, if it has a position.
    pub(crate) fn dispatch_events(
        &self,
        vm: &Vm,
        document: DomNode,
        viewport_position: Option<CssPixelPoint>,
        types: BoundaryEventTypes,
        mut create_event: impl FnMut(&BoundaryEvent) -> AnyEvent,
    ) {
        let Self { old_target, target, .. } = *self;
        // https://w3c.github.io/pointerevents/#firing-events-using-the-pointerevent-interface
        // If the previousTarget at any point will no longer be connected, update the previousTarget to the nearest still
        // connected parent following the event path corresponding to dispatching events to the previousTarget, and set
        // the needsOverEvent flag to true.
        // INTEROP: Other engines fire no out event at that parent, and no enter events at its ancestors, which the
        //          pointer never left.
        // AD-HOC: The boundary event steps in the Pointer Events spec walk the target's inclusive ancestors, which stop
        //         at the shadow root and ignore slot assignment. Other browsers walk the flat tree instead, so content
        //         assigned to a slot is inside the elements around that slot.
        let mut left = InclusiveAncestors::of(vm, old_target.or(self.removed_old_target_ancestor));
        let mut entered = InclusiveAncestors::of(vm, target);
        while left.crossed > 0
            && entered.crossed > 0
            && left.nodes.get(left.crossed - 1) == entered.nodes.get(entered.crossed - 1)
        {
            left.crossed -= 1;
            entered.crossed -= 1;
        }

        // NB: The listeners can invalidate layout while the events are still being dispatched, so all offsets are taken
        //     before the first event, from the layout of the hit test of the platform event.
        if let Some(viewport_position) = viewport_position {
            with_mouse_event_geometry(on_main_thread(vm), document.cell(), |geometry| {
                left.compute_offsets(geometry, viewport_position);
                entered.compute_offsets(geometry, viewport_position);
            });
        }

        let mut dispatch = |interface,
                            is_over_or_out,
                            event_type,
                            targets: &InclusiveAncestors<'_>,
                            index: usize,
                            related_target: Option<DomNode>| {
            if !types.includes(interface) {
                return;
            }
            let target = targets.nodes.get(index).expect("the index is that of a target");
            let event = create_event(&BoundaryEvent {
                interface,
                event_type,
                is_over_or_out,
                offset: targets.offsets.get(index).copied().flatten(),
            });
            let related_target = related_target
                .as_ref()
                .map(|related_target| dom_bindings::event_target_of_node(related_target.cell()));
            event.set_related_target(related_target);
            dispatch_an_event_of_the_user_agent(target, event);
        };
        let moved = old_target != target;

        if old_target.is_some() && moved {
            // https://w3c.github.io/pointerevents/#the-pointerout-event
            // https://w3c.github.io/uievents/#mouseout
            for (interface, event_type) in [
                (BoundaryEventInterface::PointerEvent, fly_string_raw!("pointerout")),
                (BoundaryEventInterface::MouseEvent, fly_string_raw!("mouseout")),
            ] {
                dispatch(interface, true, event_type, &left, 0, target);
            }
        }

        // https://w3c.github.io/pointerevents/#the-pointerleave-event
        // https://w3c.github.io/uievents/#mouseleave
        for (interface, event_type) in [
            (BoundaryEventInterface::PointerEvent, fly_string_raw!("pointerleave")),
            (BoundaryEventInterface::MouseEvent, fly_string_raw!("mouseleave")),
        ] {
            for index in 0..left.crossed {
                dispatch(interface, false, event_type, &left, index, target);
            }
        }

        if target.is_some() && moved {
            // https://w3c.github.io/pointerevents/#the-pointerover-event
            // https://w3c.github.io/uievents/#mouseover
            for (interface, event_type) in [
                (BoundaryEventInterface::PointerEvent, fly_string_raw!("pointerover")),
                (BoundaryEventInterface::MouseEvent, fly_string_raw!("mouseover")),
            ] {
                dispatch(interface, true, event_type, &entered, 0, old_target);
            }
        }

        // https://w3c.github.io/pointerevents/#the-pointerenter-event
        // https://w3c.github.io/uievents/#mouseenter
        // Enter events are dispatched from ancestor to descendant.
        // Leave events are dispatched in the opposite order.
        for index in (0..entered.crossed).rev() {
            for (interface, event_type) in [
                (BoundaryEventInterface::PointerEvent, fly_string_raw!("pointerenter")),
                (BoundaryEventInterface::MouseEvent, fly_string_raw!("mouseenter")),
            ] {
                dispatch(interface, false, event_type, &entered, index, old_target);
            }
        }
    }
}

/// Moves the hover of `document` to the target of the crossing, and dispatches the boundary events of the mouse that
/// `types` includes. `input` is the platform event that moved the mouse, if one did.
pub(crate) fn move_mouse_boundary(
    vm: &Vm,
    document: DomNode,
    crossing: &BoundaryCrossing,
    input: Option<&PlatformPointerInput>,
    types: BoundaryEventTypes,
) {
    let target = crossing.target.as_ref().map(DomNode::cell);
    pointer_input::set_hovered_node(on_main_thread(vm), document.cell(), target);
    if crossing.old_target == crossing.target && crossing.removed_old_target_ancestor.is_none() {
        return;
    }
    let view = window_proxy_of_document(&document);
    let viewport_position = input.map(PlatformPointerInput::viewport_position);
    crossing.dispatch_events(vm, document, viewport_position, types, |event| {
        // SAFETY: The view is null or the live WindowProxy of the document, which is live.
        unsafe { create_mouse_boundary_event(vm, view, document, event, input) }
    });
}

/// See [`move_mouse_boundary`] and [`BoundaryCrossing`].
///
/// # Safety
///
/// The nodes must be live. Runs script.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_ui_events_move_mouse_boundary(
    document: &NodeCell,
    old_target: *mut c_void,
    target: *mut c_void,
    removed_old_target_ancestor: *mut c_void,
    input: Option<&PlatformPointerInput>,
    types: BoundaryEventTypes,
) {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        let crossing = BoundaryCrossing {
            old_target: DomNode::from_ptr(old_target),
            target: DomNode::from_ptr(target),
            removed_old_target_ancestor: DomNode::from_ptr(removed_old_target_ancestor),
        };
        move_mouse_boundary(
            Vm::of_this_thread(),
            DomNode::from_cell(document),
            &crossing,
            input,
            types,
        );
    }
}
