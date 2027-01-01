/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The wheel events of the mouse, which the compositor scrolls by, and those that a pinch of a touchpad fires.

use core::cell::Cell;

use libcompositing_rust::css_pixels::{CssPixelPoint, FfiCssPixelPoint};
use libcompositing_rust::display_list::commands::UniqueNodeId;
use libcompositing_rust::ipc_types::compositor_web_content_server::messages::{
    TakeWheelEventFromMainThread, WheelEventCanceled, WheelEventLetThrough,
};
use libcompositing_rust::ipc_types::{
    Compositing_AsyncScrollOperationTracking as OperationTracking, Compositing_WheelEventAnswer as WheelEventAnswer,
    Compositing_WheelEventRouting as WheelEventRouting, Compositing_WheelStepLetThrough as WheelStepLetThrough,
    Web_InputTraceStage as InputTraceStage,
};
use libcompositing_rust::node_slot_id::NodeSlotId;
use libcompositing_rust::scrolling::scroll_snap_selection::SnapSelectionStrategyType;
use libcompositing_rust::scrolling::{
    AsyncScrollNodeStableID, DevicePixelPoint, InputRoutingDecision, KeyModifier, MouseButton, MouseEvent,
    MouseEventType, PointerInputData, ScrollGesturePhase, WheelDeltaPrecision, WheelGestureMark as IpcWheelGestureMark,
};
use libgfx_rust::FloatPoint;
use libjs_rust::api::{Trace, Vm};
use libweb_rust::dom::box_description::FfiAsyncScrollNodeStableId;
use libweb_rust::dom::cssom_view::ScrollBox;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_directory::unique_id_of;
use libweb_rust::html::key_input::EventResult;
use libweb_rust::html::pointer_input;

use super::contact::{ContentPointers, HitTarget, PointerInputOutcome, coordinates_at};
use super::legacy_mouse::MouseContext;
use super::mouse_input::MouseInput;
use super::press::WeakNodeSlot;
use super::{Pointers, dispatch, dom_node};
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::on_main_thread;
use crate::compositor_connection::CompositorContext;
use crate::html::navigable_scrolling::for_pointers::{AsyncScrollOperation, WheelScrolls, adopt_offsets_of_compositor};
use crate::ui_events::platform_event::{KEY_MODIFIER_CTRL, create_platform_wheel_event};

unsafe extern "C" {
    /// Whether the display list that the compositor scrolls by refers to an older structure of the tree of `document`
    /// than its layout.
    fn web_page_compositor_display_list_is_outdated(document: &NodeCell) -> bool;
    /// Records the decision for tests, while one asks for them.
    fn web_page_record_input_routing(
        document: &NodeCell,
        input_event_id: u64,
        stage: InputTraceStage,
        decision: InputRoutingDecision,
        scroller: Option<&FfiAsyncScrollNodeStableId>,
        target: Option<&NodeCell>,
    );
}

/// The gesture that the compositor names a wheel event as part of. Laid out as Web::WheelGestureMark.
#[repr(C)]
#[derive(Clone, Copy)]
struct WheelGestureMark {
    gesture_id: u64,
    lasts_until_fingers_lift: bool,
    step_number: u64,
    left_to_ui: bool,
}

/// Laid out as WheelInput in Page/Pointers.h.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct WheelInput {
    /// Where the mouse is in the visual viewport of the document that the input is for.
    position: FfiCssPixelPoint,
    screen_position: FfiCssPixelPoint,
    /// A UIEvents::MouseButton.
    button: u32,
    /// UIEvents::MouseButton flags.
    buttons: u32,
    /// UIEvents::KeyModifier flags.
    modifiers: u32,
    delta_x: f64,
    delta_y: f64,
    tick_120ths_x: f64,
    tick_120ths_y: f64,
    delta_precision: WheelDeltaPrecision,
    scroll_gesture_phase: ScrollGesturePhase,
    /// Whether the compositor scrolled or zoomed by the input already, so that the page cannot cancel that.
    performed_default_action: bool,
    has_gesture_mark: bool,
    /// The gesture of the event, if the compositor has seen it.
    gesture_mark: WheelGestureMark,
}

/// The target of the wheel gesture in progress, which the gesture's later wheel events go to without hit testing. The
/// compositor latches the scroller of the gesture.
#[derive(Default, Trace)]
pub(super) struct WheelLatch {
    /// The gesture that the compositor named for the event that started the latch, or none without a latch.
    #[gc(untraced)]
    gesture_id: Cell<Option<u64>>,
    target: WeakNodeSlot,
    /// The events go to the box of this pseudo-element rather than the target's own, unless this is 0.
    #[gc(untraced)]
    generated_for: Cell<u8>,
    #[gc(untraced)]
    handed_to_nested_navigable: Cell<bool>,
}

impl WheelLatch {
    pub(super) fn clear(&self) {
        self.gesture_id.set(None);
        self.target.clear();
    }

    fn set(&self, vm: &Vm, document: DomNode, gesture_id: Option<u64>, hit: HitTarget) {
        let target = hit.node.filter(|_| gesture_id.is_some());
        self.gesture_id.set(target.and(gesture_id));
        self.target.set(vm, target);
        self.generated_for.set(hit.slot.map_or(0, |slot| {
            pointer_input::generated_for(on_main_thread(vm), document.cell(), slot)
        }));
        self.handed_to_nested_navigable.set(false);
    }

    /// The target with its box. Drops the latch when what it refers to is gone from `document`, so that the event is
    /// targeted afresh.
    fn validated(&self, vm: &Vm, document: DomNode) -> Option<HitTarget> {
        self.gesture_id.get()?;
        let target = self.target.get();
        let slot = target.and_then(|target| {
            let generated_for = self.generated_for.get();
            pointer_input::box_of_wheel_target(on_main_thread(vm), document.cell(), target.cell(), generated_for)
        });
        if slot.is_none() {
            self.clear();
            return None;
        }
        Some(HitTarget {
            node: target,
            slot,
            ..HitTarget::default()
        })
    }
}

/// Tells tests what became of a wheel event in `document`.
struct RoutingTrace {
    document: DomNode,
    input_event_id: u64,
}

impl RoutingTrace {
    fn record(&self, decision: InputRoutingDecision, target: Option<DomNode>) {
        self.record_at(InputTraceStage::WebContent, decision, None, target);
    }

    fn record_answer(&self, answer: &WheelEventAnswer) {
        let decision = answer
            .routing_decision
            .unwrap_or(InputRoutingDecision::NoAnswerFromCompositor);
        let stage = InputTraceStage::CompositorForMainThread;
        self.record_at(stage, decision, answer.routed_scroller, None);
    }

    fn record_at(
        &self,
        stage: InputTraceStage,
        decision: InputRoutingDecision,
        scroller: Option<AsyncScrollNodeStableID>,
        target: Option<DomNode>,
    ) {
        let scroller = scroller.map(FfiAsyncScrollNodeStableId::from);
        // SAFETY: The nodes are live.
        unsafe {
            web_page_record_input_routing(
                self.document.cell(),
                self.input_event_id,
                stage,
                decision,
                scroller.as_ref(),
                target.as_ref().map(DomNode::cell),
            );
        }
    }
}

/// Notes the end of the handling of a wheel event as it goes out of scope.
struct HandledWheelEvent<'a> {
    scrolls: &'a WheelScrolls,
    gesture_lasts_until_fingers_lift: bool,
    /// Whether the end of the gesture settles once the compositor has had it, so that a snap scroll the compositor starts
    /// for it is the scroll the settlement finds in flight rather than one of its own.
    settles_ended_gesture: bool,
}

impl Drop for HandledWheelEvent<'_> {
    fn drop(&mut self) {
        if self.settles_ended_gesture {
            self.scrolls.note_gesture_ended();
        }
        self.scrolls.did_handle_event(self.gesture_lasts_until_fingers_lift);
    }
}

impl CompositorContext<'_> {
    /// Has the compositor scroll by an event that it has not seen, unless `routing` leaves that for later, and name the
    /// gesture of the event.
    fn take_wheel_event(
        &self,
        input: &WheelInput,
        operation_tracking: OperationTracking,
        routing: WheelEventRouting,
    ) -> WheelEventAnswer {
        let in_device_pixels = |point: FfiCssPixelPoint| {
            let point = CssPixelPoint::from(point);
            DevicePixelPoint {
                x: (point.x.to_double() * self.device_pixels_per_css_pixel) as i32,
                y: (point.y.to_double() * self.device_pixels_per_css_pixel) as i32,
            }
        };
        let event = MouseEvent {
            r#type: MouseEventType::MouseWheel,
            position: in_device_pixels(input.position),
            screen_position: in_device_pixels(input.screen_position),
            button: MouseButton(input.button as u8),
            buttons: MouseButton(input.buttons as u8),
            modifiers: KeyModifier(input.modifiers),
            wheel_delta_x: input.delta_x,
            wheel_delta_y: input.delta_y,
            wheel_tick_120ths_x: input.tick_120ths_x,
            wheel_tick_120ths_y: input.tick_120ths_y,
            wheel_delta_precision: input.delta_precision,
            scroll_gesture_phase: input.scroll_gesture_phase,
            click_count: 0,
            async_scroll_performed_default_action: false,
            id: 0,
            scrollbar_dragged_by_compositor: None,
            pointer_data: PointerInputData { properties: None },
            wheel_gesture_mark: None,
            locked_pointer_movement: None,
            ends_middle_button_scroll: false,
            ui_took_over_scroll_gesture: false,
        };
        self.connection
            .and_then(|connection| {
                connection.request(TakeWheelEventFromMainThread {
                    context_id: self.id,
                    event,
                    operation_tracking,
                    routing,
                })
            })
            .map(|response| response.answer)
            .unwrap_or_default()
    }

    /// Has the compositor scroll by a step that the page let through.
    fn let_wheel_event_through(
        &self,
        step: WheelStepLetThrough,
        operation_tracking: OperationTracking,
    ) -> WheelEventAnswer {
        self.connection
            .and_then(|connection| {
                connection.request(WheelEventLetThrough {
                    context_id: self.id,
                    step,
                    operation_tracking,
                })
            })
            .map(|response| response.answer)
            .unwrap_or_default()
    }
}

fn follow(document: DomNode, operation: &mut Option<&mut AsyncScrollOperation>, answer: &WheelEventAnswer) {
    if let (Some(operation), Some(id), Some(context_id)) = (operation, answer.operation_id, answer.operation_context_id)
    {
        operation.follow(document.cell(), context_id, id);
    }
}

impl Pointers {
    /// Handles the input of the wheel of the mouse, which scrolls. `operation` follows the scroll that the compositor starts
    /// for it, for tests. The input is dropped if it is for another process and there is no `outcome` to say so. Runs
    /// script.
    pub(super) fn handle_wheel(
        &self,
        vm: &Vm,
        context: &MouseContext<'_>,
        input: &WheelInput,
        mut operation: Option<&mut AsyncScrollOperation>,
        outcome: Option<&mut PointerInputOutcome>,
    ) -> EventResult {
        // Don't consider the mouse within the viewport if an enter event hasn't occurred. This prevents elements being
        // hovered while the window is inactive on macOS.
        if self.mouse_position.last.get().is_some() {
            let mouse = MouseInput::at(
                input.position,
                input.screen_position,
                input.button,
                input.buttons,
                input.modifiers,
            );
            self.record_mouse_position(context.handles_outdated_input, &mouse);
        }
        if self.is_dragging_and_dropping() {
            return EventResult::Dropped;
        }
        let Some(document) = self.fully_active_document() else {
            return EventResult::Dropped;
        };
        let Some(scrolls) = WheelScrolls::of(document.cell()) else {
            return EventResult::Dropped;
        };

        let cx = on_main_thread(vm);
        let mut input = *input;
        let trace = RoutingTrace {
            document,
            input_event_id: context.input_event_id,
        };
        let compositor = CompositorContext::of(document);
        let operation_tracking = if operation.is_some() {
            OperationTracking::Yes
        } else {
            OperationTracking::No
        };

        // An event that no compositor has seen, such as one a test makes, goes there first, as the UI's events do. The
        // compositor names the gesture of the event, and scrolls by it before the page sees it. A compositor whose display
        // list misses scrollers that this thread removed or added only scrolls once the page lets the event through.
        if !input.has_gesture_mark
            && let Some(compositor) = &compositor
        {
            // SAFETY: The document is live.
            let display_list_is_outdated = unsafe { web_page_compositor_display_list_is_outdated(document.cell()) };
            // NB: The wheel event of a locked pointer goes to the pointer-lock target first, which may cancel its scroll.
            let routing = if display_list_is_outdated || self.pointer_lock_target(vm, context.page_id).is_some() {
                WheelEventRouting::AfterDispatch
            } else {
                WheelEventRouting::BeforeDispatch
            };
            let answer = compositor.take_wheel_event(&input, operation_tracking, routing);
            if display_list_is_outdated {
                trace.record(InputRoutingDecision::CompositorDisplayListOutdated, None);
            } else {
                trace.record_answer(&answer);
            }
            follow(document, &mut operation, &answer);
            input.performed_default_action = answer.performed_default_action;
            if let Some(mark) = answer.wheel_gesture_mark {
                input.has_gesture_mark = true;
                input.gesture_mark = WheelGestureMark {
                    gesture_id: mark.gesture_id,
                    lasts_until_fingers_lift: mark.lasts_until_fingers_lift,
                    step_number: mark.step_number,
                    left_to_ui: mark.left_to_ui,
                };
            }
        }

        // The compositor names the gesture of each event, which this navigable follows so that the two route the event
        // alike.
        let gesture_mark = input.has_gesture_mark.then_some(input.gesture_mark);
        let gesture_id = gesture_mark.map(|mark| mark.gesture_id);
        let latch = &self.wheel_latch;
        if gesture_id.is_none() || latch.gesture_id.get() != gesture_id {
            latch.clear();
        }

        // Wheel activity marks the scroll gesture as still in progress even when it no longer moves any scrolling box; the
        // end of the gesture is not such activity.
        let settles_ended_gesture =
            input.scroll_gesture_phase == ScrollGesturePhase::Ended && !input.performed_default_action;
        let intent = match input.delta_precision {
            WheelDeltaPrecision::Discrete => SnapSelectionStrategyType::Direction,
            WheelDeltaPrecision::Precise => SnapSelectionStrategyType::EndPosition,
        };
        scrolls.note_event(
            document.cell(),
            !settles_ended_gesture,
            input.scroll_gesture_phase,
            intent,
        );
        let mut handled = HandledWheelEvent {
            scrolls: &scrolls,
            gesture_lasts_until_fingers_lift: gesture_mark.is_some_and(|mark| mark.lasts_until_fingers_lift),
            settles_ended_gesture,
        };

        if !pointer_input::update_layout(cx, document.cell()) {
            return EventResult::Dropped;
        }

        // A step that moves along no axis, as a touchpad sends when fingers come to rest on it or lift off, is no wheel
        // rotation, so no wheel event goes to the page for it. A page could otherwise take one for the start of a scroll,
        // and handle the pinch that follows it as if it were part of that scroll.
        let moves_along_an_axis = input.delta_x as f32 != 0.0 || input.delta_y as f32 != 0.0;
        let position = CssPixelPoint::from(input.position);
        let hit_and_latch = || {
            let hit = HitTarget::find(vm, document, position, None)?;
            if moves_along_an_axis && hit.node.is_some() {
                latch.set(vm, document, gesture_id, hit);
            }
            Some(hit)
        };
        let latched = latch.validated(vm, document);
        let continues_latched_gesture = latched.is_some();
        let mut target = latched.or_else(hit_and_latch).unwrap_or_default();
        // NB: The wheel events of a locked pointer go to the pointer-lock target, as its other events do. A target without
        //     a box of its own gets them by way of the box under the pointer, see dispatch_wheel_event().
        let pointer_lock_target = self.pointer_lock_target(vm, context.page_id);
        if let Some(locked) = pointer_lock_target {
            let slot = pointer_input::box_of_element(cx, locked.cell()).or(target.slot);
            target = HitTarget {
                node: pointer_lock_target,
                slot,
                ..HitTarget::default()
            };
        }

        if input.performed_default_action {
            trace.record(InputRoutingDecision::DefaultActionPerformedByCompositor, None);
        }
        let Some(mut slot) = target.slot else {
            trace.record(InputRoutingDecision::NoWheelTarget, None);
            return EventResult::Dropped;
        };

        // A gesture this navigable latched to a target of its own is not offered to a nested navigable again. A nested
        // navigable that has a document takes the event; only the container of one without a document gets it here.
        // NB: Nor is the event of a locked pointer, which goes to the pointer-lock target even if that target, or the box
        //     under the pointer, hosts a navigable.
        if pointer_lock_target.is_none()
            && (!continues_latched_gesture || latch.handed_to_nested_navigable.get())
            && let Some((container, position)) = target.content(vm, document, position)
        {
            let content = ContentPointers::of(container);
            let result = match content.local() {
                Some(child) => {
                    let context = context.for_content(vm, container, &content);
                    let input = WheelInput {
                        position: position.into(),
                        ..input
                    };
                    child.handle_wheel(vm, &context, &input, operation.as_deref_mut(), outcome)
                }
                None => content.leave_to_another_process(vm, container, position.into(), outcome),
            };
            trace.record(InputRoutingDecision::HandedToNestedNavigable, target.node);
            if result != EventResult::Dropped {
                // The nested navigable settles the gesture.
                handled.settles_ended_gesture = false;
                if result == EventResult::Cancelled {
                    latch.clear();
                } else {
                    latch.handed_to_nested_navigable.set(true);
                }
                return result;
            }
            // The listeners of the nested navigable may have changed this document.
            let current_slot = if continues_latched_gesture {
                pointer_input::update_layout(cx, document.cell())
                    .then(|| latch.validated(vm, document)?.slot)
                    .flatten()
            } else {
                pointer_input::wheel_event_target_of_box(cx, document.cell(), slot).map(|_| slot)
            };
            let Some(current_slot) = current_slot else {
                return EventResult::Dropped;
            };
            slot = current_slot;
        }

        let mut dispatch_result = EventResult::Accepted;
        if target.node.is_some() && moves_along_an_axis {
            dispatch_result = self.dispatch_wheel_event(vm, context.page_id, slot, &input);
            match dispatch_result {
                EventResult::Accepted => trace.record(InputRoutingDecision::DispatchedWheelEvent, target.node),
                EventResult::Cancelled => trace.record(InputRoutingDecision::PageCanceledWheelEvent, target.node),
                _ => {}
            }
        }
        if input.performed_default_action {
            return EventResult::Handled;
        }

        if dispatch_result == EventResult::Cancelled {
            // A listener that cancels the event scrolls by itself, so the next event is targeted afresh, by the compositor
            // too.
            latch.clear();
            if let (Some(wheel_gesture_id), Some(compositor)) = (gesture_id, &compositor)
                && let Some(connection) = compositor.connection
            {
                connection.post(WheelEventCanceled {
                    context_id: compositor.id,
                    wheel_gesture_id,
                });
            }
            return EventResult::Cancelled;
        }

        // The UI zooms for the step once it learns that the page has not canceled it, so nothing scrolls by it here.
        if KeyModifier(input.modifiers).contains(KeyModifier::Mod_PlatformCtrl)
            && input.delta_precision == WheelDeltaPrecision::Discrete
        {
            trace.record(InputRoutingDecision::WheelStepZoomsTheBrowser, target.node);
            return dispatch_result;
        }

        // Without a compositor nothing scrolls by the event.
        let (Some(gesture_mark), Some(compositor)) = (gesture_mark, &compositor) else {
            return dispatch_result;
        };
        if dispatch_result == EventResult::Dropped || self.fully_active_document() != Some(document) {
            return dispatch_result;
        }

        // The listeners ran: layout may have changed, and the target may be gone. The compositor scrolls the innermost of
        // the scrollers around the target that it knows.
        let scroll_chain_start = pointer_input::update_layout(cx, document.cell())
            .then(|| {
                self.pointer_lock_target(vm, context.page_id)
                    .and_then(|target| pointer_input::box_of_element(cx, target.cell()))
                    .or_else(|| latch.validated(vm, document)?.slot)
                    .or_else(|| hit_and_latch()?.slot)
                    .or_else(|| pointer_input::box_of_viewport(cx, document.cell()))
            })
            .flatten()
            .map(|slot| ScrollBox {
                cx,
                document: document.cell(),
                slot,
            });
        let scroll_chain = scroll_chain_start.map(ScrollBox::scroll_chain).unwrap_or_default();
        let last_scroll_request_ids = scrolls.note_step_let_through(&scroll_chain);
        let in_whole_device_pixels = |length: f64| (length * compositor.device_pixels_per_css_pixel) as i32 as f32;
        let step = WheelStepLetThrough {
            document_id: UniqueNodeId(unique_id_of(cx, document.cell())),
            wheel_gesture_mark: IpcWheelGestureMark {
                gesture_id: gesture_mark.gesture_id,
                lasts_until_fingers_lift: gesture_mark.lasts_until_fingers_lift,
                step_number: gesture_mark.step_number,
                left_to_ui: gesture_mark.left_to_ui,
            },
            position: FloatPoint {
                x: in_whole_device_pixels(position.x.to_double()),
                y: in_whole_device_pixels(position.y.to_double()),
            },
            delta_in_css_pixels: FloatPoint {
                x: input.delta_x as f32,
                y: input.delta_y as f32,
            },
            wheel_delta_precision: input.delta_precision,
            scroll_gesture_phase: input.scroll_gesture_phase,
            scroll_chain,
            last_scroll_request_ids,
        };
        let mut answer = compositor.let_wheel_event_through(step, operation_tracking);
        // The compositor learns of a document from its first frame, so it knows no scroller of a document that has not
        // painted since it became active, such as one whose first wheel event arrives while it's still loading. The page
        // scrolls by the step itself then, as it would for a scroll from script.
        if answer.routing_decision == Some(InputRoutingDecision::ScrollerInOtherDocument)
            && let Some(start) = scroll_chain_start
        {
            answer.performed_default_action |= scrolls.scroll_by_step(start, (input.delta_x, input.delta_y));
        }
        trace.record_answer(&answer);
        follow(document, &mut operation, &answer);
        // The compositor scrolled by the step a moment ago.
        adopt_offsets_of_compositor(document.cell());
        if answer.performed_default_action {
            EventResult::Handled
        } else {
            EventResult::Accepted
        }
    }

    /// Dispatches the wheel event of the input, which goes to the box in `hit`. Runs script.
    fn dispatch_wheel_event(&self, vm: &Vm, page_id: u64, hit: NodeSlotId, input: &WheelInput) -> EventResult {
        let cx = on_main_thread(vm);
        let Some(document) = self.fully_active_document() else {
            return EventResult::Dropped;
        };
        let Some((node, slot)) = pointer_input::wheel_event_target_of_box(cx, document.cell(), hit) else {
            return EventResult::Dropped;
        };
        // NB: The pointer-lock target gets the wheel events of a locked pointer, also when it has no box that the event
        //     could be aimed at, see handle_wheel().
        let target = self
            .pointer_lock_target(vm, page_id)
            // SAFETY: The target of a hit is live.
            .unwrap_or_else(|| unsafe { dom_node(node) });

        let position = CssPixelPoint::from(input.position);
        let viewport_position = pointer_input::map_to_layout_viewport(cx, document.cell(), position);
        let coordinates = coordinates_at(vm, document, position, viewport_position, Some(slot));
        let event = create_platform_wheel_event(
            vm,
            document,
            &coordinates.input(input.screen_position, input.button, input.buttons, input.modifiers),
            (input.delta_x, input.delta_y),
            (input.tick_120ths_x, input.tick_120ths_y),
            !input.performed_default_action,
        );
        if dispatch(target, &event) {
            EventResult::Accepted
        } else {
            EventResult::Cancelled
        }
    }

    /// Dispatches the wheel event of a pinch of a touchpad to what is under the mouse. Runs script.
    pub(super) fn handle_pinch(
        &self,
        vm: &Vm,
        context: &MouseContext<'_>,
        input: &WheelInput,
        outcome: &mut PointerInputOutcome,
    ) -> EventResult {
        let Some(document) = self.fully_active_document() else {
            return EventResult::Dropped;
        };
        if !pointer_input::update_layout(on_main_thread(vm), document.cell()) {
            return EventResult::Dropped;
        }
        let position = input.position.into();
        let hit = HitTarget::at(vm, document, position);
        let (Some(_), Some(slot)) = (hit.node, hit.slot) else {
            return EventResult::Dropped;
        };
        // A wheel event belongs to the nested document's event path. It does not bubble through the iframe element
        // into this document, and an uncanceled child event must not give the parent another chance to cancel it.
        if let Some((container, position)) = hit.content(vm, document, position) {
            let content = ContentPointers::of(container);
            let Some(child) = content.local() else {
                return content.leave_to_another_process(vm, container, position.into(), Some(outcome));
            };
            let input = WheelInput {
                position: position.into(),
                ..*input
            };
            return child.handle_pinch(vm, &context.for_content(vm, container, &content), &input, outcome);
        }
        let input = WheelInput {
            modifiers: input.modifiers | KEY_MODIFIER_CTRL,
            ..*input
        };
        self.dispatch_wheel_event(vm, context.page_id, slot, &input)
    }
}
