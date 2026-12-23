/*
 * Copyright (c) 2020-2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, Max Wipfli <mail@maxwipfli.ch>
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2025-2026, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Math.h>
#include <AK/TemporaryChange.h>
#include <LibGC/Heap.h>
#include <LibGfx/Bitmap.h>
#include <LibURL/Parser.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/Compositor/NavigablePresenter.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/EventDispatcher.h>
#include <LibWeb/DOM/Range.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/FileAPI/BlobURLStore.h>
#include <LibWeb/Gamepad/NavigatorGamepad.h>
#include <LibWeb/HTML/EventLoop/ClockPlan.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/FormAssociatedTextControlElement.h>
#include <LibWeb/HTML/HTMLButtonElement.h>
#include <LibWeb/HTML/HTMLCanvasElement.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/HTMLSelectElement.h>
#include <LibWeb/HTML/HTMLSummaryElement.h>
#include <LibWeb/HTML/HTMLVideoElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/NavigableContainer.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/SharedResourceRequest.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Layout/LayoutRustFFI.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Page/EventHandler.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Painting/ScrollSnap.h>
#include <LibWeb/PointerLock/PointerLock.h>
#include <LibWeb/Selection/Selection.h>
#include <LibWeb/UIEvents/EventNames.h>
#include <LibWeb/UIEvents/InputEvent.h>
#include <LibWeb/UIEvents/KeyboardEvent.h>
#include <LibWeb/UIEvents/MouseEvent.h>
#include <LibWebCommon/Clipboard/SystemClipboard.h>
#include <LibWebCommon/UIEvents/MouseButton.h>

namespace Web {

static EventResult from_rust(DOM::RustFFI::EventResult result)
{
    return static_cast<EventResult>(to_underlying(result));
}

EventHandler::EventHandler(Badge<HTML::LocalNavigable>, HTML::LocalNavigable& navigable)
    : m_navigable(navigable)
{
}

EventHandler::~EventHandler() = default;

Layout::Node* EventHandler::Target::layout_node(Layout::BegunRead const& read) const
{
    return Painting::layout_node_for_committed_slot(read, *arena, hit_node);
}

GC::Ptr<DOM::Node> EventHandler::Target::dom_node() const
{
    auto* document = arena->document();
    if (!document)
        return nullptr;
    return node.resolve(*document);
}

void EventHandler::visit_edges(GC::Cell::Visitor& visitor) const
{
    visitor.visit(m_navigable);
    visitor.visit(m_pointers);
}

GC::ForeignCell& EventHandler::pointers()
{
    if (!m_pointers)
        m_pointers = web_page_pointers_create(m_navigable->active_document().ptr());
    return *m_pointers;
}

MouseContext EventHandler::mouse_context() const
{
    auto& page = m_navigable->page();
    return {
        .page_id = page.client().id().value(),
        .page_client = &page.client(),
        .hover_link = &page.hover_link(),
        .page_cursor = HTML::ffi_page_cursor(page.cursor()),
        .input_event_id = m_handling_input_event_id,
        .locked_movement = page.locked_pointer_movement(),
        .handles_outdated_input = m_handling_outdated_input,
        .is_local_root = m_navigable->is_local_root(),
        .has_user_scroll_in_flight = m_navigable->has_scrolling_work(HTML::ScrollingWork::HasUserScrollInFlight),
    };
}

MouseState EventHandler::mouse_state() const
{
    MouseState state;
    if (m_pointers)
        web_page_pointers_mouse_state(*m_pointers, state);
    return state;
}

template<typename Callback>
EventResult EventHandler::dispatch_to_local_child(HTML::LocalNavigable& child, Callback&& dispatch)
{
    auto& handler = child.event_handler();
    TemporaryChange outdated_input { handler.m_handling_outdated_input, m_handling_outdated_input };
    TemporaryChange input_event_id { handler.m_handling_input_event_id, hover_input_event_id() };
    return dispatch(handler);
}

// An event over content another process hosts is that process's to handle, at the position in the content's viewport.
// It is recorded for a caller that can forward it, and dropped for one that cannot.
Optional<EventResult> EventHandler::dispatch_event_to_nested_navigable(Layout::Node const& layout_node, GC::Ptr<DOM::Node> node, CSSPixelPoint viewport_position, Optional<RemoteInputEventTarget>* remote_target, Function<EventResult(EventHandler&, CSSPixelPoint)> dispatch)
{
    if (!node)
        return {};

    if (Painting::is_navigable_container_viewport_paintable(layout_node)) {
        auto position = Painting::point_to_local(layout_node, viewport_position, Layout::RustFFI::ViewportSpace::VisualViewport) - Painting::absolute_rect(layout_node).location();
        if (auto content_navigable = as_if<HTML::NavigableContainer>(*node)->content_navigable()) {
            if (auto* local_navigable = as_if<HTML::LocalNavigable>(*content_navigable)) {
                return dispatch_to_local_child(*local_navigable, [&](EventHandler& handler) {
                    return dispatch(handler, position);
                });
            }
            if (!remote_target)
                return EventResult::Dropped;
            *remote_target = RemoteInputEventTarget { content_navigable->id(), position };
            return EventResult::Handled;
        }
        return EventResult::Dropped;
    }

    return {};
}

static GC::Ptr<HTML::LocalNavigable> local_navigable_with_compositor_context(Page& page, Web::CompositorContextId context_id)
{
    for (auto& navigable : HTML::all_local_navigables()) {
        if (&navigable.page() == &page && navigable.has_compositor_context() && navigable.compositor_context().id() == context_id)
            return navigable;
    }
    return {};
}

// Input of the mouse. Bindings/Rust/src/page/pointers/mouse_input.rs dispatches its events and runs its default actions.
EventResult EventHandler::handle_mouse_input(MouseInput input, Optional<RemoteInputEventTarget>* remote_target, Optional<Web::ScrollbarDraggedByCompositor> const& scrollbar_dragged_by_compositor)
{
    auto& page = m_navigable->page();
    input.page_has_middle_button_scroll = page.middle_button_scrolling_navigable() != nullptr;
    input.page_enables_middle_button_scroll = page.enable_autoscroll();
    input.page_enables_primary_paste = page.enable_primary_paste();
    input.page_shows_caret_hit_test_overlay = m_navigable->should_show_caret_hit_test_debug_overlay();
    input.is_on_dragged_scrollbar = scrollbar_dragged_by_compositor.has_value();
    if (scrollbar_dragged_by_compositor.has_value()) {
        // Only the process that owns the context of the document can tell which scroller the compositor names.
        auto navigable = local_navigable_with_compositor_context(page, scrollbar_dragged_by_compositor->context_id);
        if (auto document = navigable ? navigable->active_document() : nullptr) {
            Layout::ForcedReadScope read { *document };
            document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseDown);
            input.scrollbar_document = document;
            input.scrollbar_scroller = navigable->element_whose_scrollbar_is_dragged_by_compositor(read, *scrollbar_dragged_by_compositor);
            if (input.scrollbar_scroller)
                record_input_routing(InputRoutingDecision::ScrollbarDragDrivenByCompositor, scrollbar_dragged_by_compositor->scroller_stable_node_id);
        }
    }

    PointerInputOutcome outcome {};
    auto result = from_rust(web_page_pointers_handle_mouse_input(pointers(), mouse_context(), input, outcome));
    return finish_pointer_input(result, outcome, input.button, input.modifiers, remote_target);
}

// Does what the input of a pointer left to do here.
EventResult EventHandler::finish_pointer_input(EventResult result, PointerInputOutcome const& outcome, u32 button, u32 modifiers, Optional<RemoteInputEventTarget>* remote_target)
{
    auto& page = m_navigable->page();
    if (auto remote_container = outcome.remote_container) {
        if (!remote_target)
            return EventResult::Dropped;
        *remote_target = RemoteInputEventTarget { as<HTML::NavigableContainer>(*remote_container).content_navigable()->id(), outcome.position_in_remote_container };
    }
    // NB: The nodes and documents may be in a document nested in that of this event handler.
    if (auto document = outcome.middle_button_scroll_document) {
        if (auto navigable = document->navigable())
            page.set_middle_button_scrolling_navigable({}, navigable, m_handling_input_event_id);
    }
    if (outcome.requests_primary_paste)
        page.client().page_did_request_primary_paste();
    if (auto activated_link = outcome.activated_link) {
        if (auto navigable = activated_link->document().navigable())
            navigable->event_handler().run_activation_behavior(*activated_link, button, modifiers);
    }
    if (auto document = outcome.context_menu.document) {
        if (auto navigable = document->navigable())
            navigable->event_handler().show_context_menu(*outcome.context_menu.target, outcome.context_menu.viewport_position, modifiers, outcome.context_menu.visual_viewport_position);
    }
    return result;
}

void EventHandler::record_input_routing(InputRoutingDecision decision, Optional<AsyncScrollNodeStableID> scroller, GC::Ptr<DOM::Node const> target, InputTraceStage stage)
{
    auto& input_trace = m_navigable->page().input_trace();
    if (!input_trace.is_recording())
        return;
    input_trace.record({
        .input_event_id = m_handling_input_event_id,
        .stage = stage,
        .decision = decision,
        .scroller = scroller,
        .dom_target = target ? target->unique_id() : Optional<UniqueNodeID> {},
    });
}

// The scroll containers around the box, innermost first, ending at the viewport.
static Vector<Web::AsyncScrollNodeStableID> wheel_scroll_chain_from(Layout::Node& node)
{
    Vector<Web::AsyncScrollNodeStableID> scroll_chain;
    for (Layout::Node* box = &node; box; box = box->containing_block()) {
        auto const* box_with_style = as_if<Layout::NodeWithStyle>(*box);
        if (!box->is_viewport() && !(box_with_style && box_with_style->is_scroll_container()))
            continue;
        if (auto stable_node_id = Painting::async_scroll_node_stable_id(*box); stable_node_id.has_value())
            scroll_chain.append(*stable_node_id);
    }
    return scroll_chain;
}

EventResult EventHandler::handle_mousewheel(CSSPixelPoint visual_viewport_position, CSSPixelPoint screen_position, u32 button, u32 buttons, u32 modifiers, double wheel_delta_x, double wheel_delta_y, double wheel_tick_120ths_x, double wheel_tick_120ths_y, Web::WheelDeltaPrecision wheel_delta_precision, Web::ScrollGesturePhase scroll_gesture_phase, bool async_scroll_performed_default_action, Optional<AsyncScrollOperation>* async_scroll_operation, Optional<RemoteInputEventTarget>* remote_target, Optional<Web::WheelGestureMark> wheel_gesture_mark)
{
    // Don't consider the mouse within the viewport if an enter event hasn't occurred. This prevents elements being
    // hovered while the window is inactive on macOS.
    MouseInput mouse { .visual_viewport_position = visual_viewport_position, .screen_position = screen_position, .buttons = buttons, .modifiers = modifiers };
    if (m_pointers && web_page_pointers_record_mouse_position(*m_pointers, mouse, m_handling_outdated_input, true))
        return EventResult::Dropped;

    auto document = m_navigable->active_document();
    if (!document)
        return EventResult::Dropped;
    if (!document->is_fully_active())
        return EventResult::Dropped;

    bool wheel_event_has_delta = wheel_delta_x != 0 || wheel_delta_y != 0;
    auto has_compositor = m_navigable->has_compositor_context();
    auto operation_tracking = async_scroll_operation
        ? Compositing::AsyncScrollOperationTracking::Yes
        : Compositing::AsyncScrollOperationTracking::No;
    auto follow_operation_of = [&](Compositing::WheelEventAnswer const& answer) {
        if (!async_scroll_operation || !answer.operation_id.has_value() || !answer.operation_context_id.has_value())
            return;
        auto navigable = local_navigable_with_compositor_context(m_navigable->page(), *answer.operation_context_id);
        if (!navigable)
            return;
        // The operation may end, and the navigable adopt its end, before the event is handled.
        auto const& followed_operation = *async_scroll_operation;
        auto* followed_before = followed_operation.has_value() && followed_operation->navigable ? &followed_operation->navigable->scrolling() : nullptr;
        HTML::web_navigable_scrolling_follow_async_scroll_operation(navigable->scrolling(), *answer.operation_id, followed_before, followed_before ? followed_operation->operation_id : 0);
        *async_scroll_operation = AsyncScrollOperation { navigable, *answer.operation_id };
    };

    // NB: Layout reads can remove scrolling boxes before their updated tree reaches the compositor.
    //     Only treat the compositor's display list as outdated when it refers to an older tree structure.
    auto compositor_display_list_is_outdated = [&] {
        auto local_root = m_navigable->local_root();
        if (!local_root->needs_to_record_display_list() && !local_root->has_recording_in_flight())
            return false;
        auto compositor_structural_epoch = local_root->presenter().compositor_display_list_structural_epoch();
        auto root_document = local_root->active_document();
        if (!compositor_structural_epoch.has_value() || !root_document || !root_document->has_paint_state())
            return false;
        Layout::ForcedReadScope root_read { *root_document };
        return *compositor_structural_epoch != Layout::RustFFI::render_state_visual_context_tree_structural_epoch(root_document->layout_node_arena().host(), root_read);
    };

    // An event that no compositor has seen, such as one a test makes, goes there first, as the UI's events do. The
    // compositor names the gesture of the event, and scrolls by it before the page sees it. A compositor whose display
    // list misses scrollers that this thread removed or added only scrolls once the page lets the event through.
    if (!wheel_gesture_mark.has_value() && has_compositor) {
        bool display_list_is_outdated = compositor_display_list_is_outdated();
        Web::MouseEvent event {
            .type = Web::MouseEvent::Type::MouseWheel,
            .position = m_navigable->page().css_to_device_point(visual_viewport_position),
            .screen_position = m_navigable->page().css_to_device_point(screen_position),
            .button = static_cast<UIEvents::MouseButton>(button),
            .buttons = static_cast<UIEvents::MouseButton>(buttons),
            .modifiers = static_cast<UIEvents::KeyModifier>(modifiers),
            .wheel_delta_x = wheel_delta_x,
            .wheel_delta_y = wheel_delta_y,
            .wheel_tick_120ths_x = wheel_tick_120ths_x,
            .wheel_tick_120ths_y = wheel_tick_120ths_y,
            .wheel_delta_precision = wheel_delta_precision,
            .scroll_gesture_phase = scroll_gesture_phase,
        };
        // NB: The wheel event of a locked pointer goes to the pointer-lock target first, which may cancel its scroll.
        auto routing = display_list_is_outdated || pointer_lock_target() ? Compositing::WheelEventRouting::AfterDispatch : Compositing::WheelEventRouting::BeforeDispatch;
        auto answer = m_navigable->compositor_context().take_wheel_event_from_main_thread(event, operation_tracking, routing);
        if (display_list_is_outdated)
            record_input_routing(InputRoutingDecision::CompositorDisplayListOutdated);
        else
            record_input_routing(answer.routing_decision.value_or(InputRoutingDecision::NoAnswerFromCompositor), answer.routed_scroller, {}, InputTraceStage::CompositorForMainThread);
        wheel_gesture_mark = answer.wheel_gesture_mark;
        async_scroll_performed_default_action = answer.performed_default_action;
        follow_operation_of(answer);
    }

    // The compositor names the gesture of each event, which this navigable follows so that the two route the event
    // alike.
    auto wheel_gesture_id = wheel_gesture_mark.map([](auto const& mark) { return mark.gesture_id; });
    bool continues_latched_gesture = m_wheel_event_target_latch.has_value() && wheel_gesture_id.has_value() && m_wheel_event_target_latch->wheel_gesture_id == wheel_gesture_id;
    if (!continues_latched_gesture)
        m_wheel_event_target_latch.clear();

    bool gesture_lasts_until_fingers_lift = wheel_gesture_mark.has_value() && wheel_gesture_mark->lasts_until_fingers_lift;
    ScopeGuard measure_next_pause_from_end_of_handling = [this, gesture_lasts_until_fingers_lift] {
        if (m_navigable->has_scrolling_work(HTML::ScrollingWork::HasWheelUserScrollGestureHold))
            HTML::web_navigable_scrolling_did_handle_wheel_event(m_navigable->scrolling(), gesture_lasts_until_fingers_lift);
    };

    // The end of a gesture settles here once the compositor has had it, so that a snap scroll the compositor starts for
    // it is the scroll the settlement finds in flight rather than one of its own.
    bool gesture_end_awaits_compositor = scroll_gesture_phase == Web::ScrollGesturePhase::Ended && !async_scroll_performed_default_action;
    auto settle_gesture_if_it_ended = [&] {
        if (gesture_end_awaits_compositor)
            HTML::web_navigable_scrolling_note_user_scroll_gesture_phase(m_navigable->scrolling(), Web::ScrollGesturePhase::Ended);
    };

    // A wheel step is routed against the offsets the compositor holds now, which a step it just took may
    // have moved ahead of any rendering update. Wheel activity marks the scroll gesture as still in progress even when
    // it no longer moves any scrolling box; the end of the gesture is not such activity.
    m_navigable->note_wheel_event(!gesture_end_awaits_compositor, scroll_gesture_phase,
        wheel_delta_precision == Web::WheelDeltaPrecision::Discrete
            ? Compositing::SnapSelectionStrategy::Type::Direction
            : Compositing::SnapSelectionStrategy::Type::EndPosition);

    Layout::ForcedReadScope read { *document };
    document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseWheel);

    if (!has_committed_root_box()) {
        settle_gesture_if_it_ended();
        return EventResult::Dropped;
    }

    Optional<Target> hit_test_target;
    GC::Ptr<DOM::Node> wheel_event_target_node;
    Layout::Node* wheel_event_target_layout_node = nullptr;
    auto latch_gesture_to_wheel_event_target = [&](Target const& target, Layout::Node* target_layout_node) {
        if (!wheel_event_has_delta || !target.dom_node())
            return;
        m_wheel_event_target_latch = WheelEventTargetLatch {
            .wheel_gesture_id = wheel_gesture_id,
            .wheel_event_target = target.dom_node(),
            .wheel_event_target_pseudo_element = target_layout_node ? target_layout_node->generated_for_pseudo_element() : Optional<CSS::PseudoElement> {},
        };
    };
    if (continues_latched_gesture) {
        wheel_event_target_layout_node = validated_latched_wheel_event_target_layout_node(read, *document);
        if (wheel_event_target_layout_node)
            wheel_event_target_node = m_wheel_event_target_latch->wheel_event_target.ptr();
        else
            continues_latched_gesture = false;
    }
    if (!wheel_event_target_layout_node) {
        hit_test_target = target_for_mouse_position(visual_viewport_position);
        if (hit_test_target.has_value()) {
            wheel_event_target_layout_node = hit_test_target->layout_node(read);
            wheel_event_target_node = hit_test_target->dom_node();
            latch_gesture_to_wheel_event_target(*hit_test_target, wheel_event_target_layout_node);
        }
    }
    // NB: The wheel events of a locked pointer go to the pointer-lock target, as its other events do. A target without
    //     a box of its own gets them by way of the box under the pointer, see Bindings/Rust/src/page/pointers/wheel.rs.
    auto pointer_lock_target = this->pointer_lock_target();
    if (pointer_lock_target) {
        wheel_event_target_node = pointer_lock_target;
        if (auto* layout_node = pointer_lock_target->layout_node(read))
            wheel_event_target_layout_node = layout_node;
    }

    if (async_scroll_performed_default_action)
        record_input_routing(InputRoutingDecision::DefaultActionPerformedByCompositor);

    if (!wheel_event_target_layout_node) {
        record_input_routing(InputRoutingDecision::NoWheelTarget);
        settle_gesture_if_it_ended();
        return EventResult::Dropped;
    }

    // A gesture this navigable latched to a target of its own is not offered to a nested navigable again. A nested
    // navigable that has a document takes the event; only the container of one without a document gets it here.
    // NB: Nor is the event of a locked pointer, which goes to the pointer-lock target even if that target, or the box
    //     under the pointer, hosts a navigable.
    bool offer_to_nested_navigable = !pointer_lock_target && (!continues_latched_gesture || m_wheel_event_target_latch->gesture_handed_to_nested_navigable);
    if (wheel_event_target_node && offer_to_nested_navigable) {
        if (auto result = dispatch_event_to_nested_navigable(*wheel_event_target_layout_node, wheel_event_target_node, visual_viewport_position, remote_target, [screen_position, button, buttons, modifiers, wheel_delta_x, wheel_delta_y, wheel_tick_120ths_x, wheel_tick_120ths_y, wheel_delta_precision, scroll_gesture_phase, async_scroll_performed_default_action, async_scroll_operation, remote_target, wheel_gesture_mark](EventHandler& event_handler, CSSPixelPoint position) -> EventResult {
                return event_handler.handle_mousewheel(position, screen_position, button, buttons, modifiers, wheel_delta_x, wheel_delta_y, wheel_tick_120ths_x, wheel_tick_120ths_y, wheel_delta_precision, scroll_gesture_phase, async_scroll_performed_default_action, async_scroll_operation, remote_target, wheel_gesture_mark);
            });
            result.has_value()) {
            record_input_routing(InputRoutingDecision::HandedToNestedNavigable, {}, wheel_event_target_node);
            if (result.value() != EventResult::Dropped) {
                if (result.value() == EventResult::Cancelled)
                    m_wheel_event_target_latch.clear();
                else if (m_wheel_event_target_latch.has_value())
                    m_wheel_event_target_latch->gesture_handed_to_nested_navigable = true;
                return result.value();
            }
            // The listeners of the nested navigable may have changed this document.
            if (continues_latched_gesture) {
                document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseWheel);
                wheel_event_target_layout_node = has_committed_root_box() ? validated_latched_wheel_event_target_layout_node(read, *document) : nullptr;
            } else {
                wheel_event_target_layout_node = hit_test_target->layout_node(read);
            }
            if (!wheel_event_target_layout_node) {
                settle_gesture_if_it_ended();
                return EventResult::Dropped;
            }
        }
    }

    auto dispatch_result = EventResult::Accepted;
    // A step that moves along no axis, as a touchpad sends when fingers come to rest on it or lift off, is no wheel
    // rotation, so no wheel event goes to the page for it. A page could otherwise take one for the start of a scroll,
    // and handle the pinch that follows it as if it were part of that scroll.
    bool moves_along_an_axis = wheel_delta_x != 0 || wheel_delta_y != 0;
    if (wheel_event_target_node && moves_along_an_axis) {
        WheelInput input { visual_viewport_position, screen_position, button, buttons, modifiers, !async_scroll_performed_default_action, wheel_delta_x, wheel_delta_y, wheel_tick_120ths_x, wheel_tick_120ths_y };
        dispatch_result = from_rust(web_page_pointers_dispatch_wheel_event(pointers(), m_navigable->page().client().id().value(), Painting::committed_row_slot(*wheel_event_target_layout_node), input));
        if (dispatch_result == EventResult::Accepted)
            record_input_routing(InputRoutingDecision::DispatchedWheelEvent, {}, wheel_event_target_node);
        else if (dispatch_result == EventResult::Cancelled)
            record_input_routing(InputRoutingDecision::PageCanceledWheelEvent, {}, wheel_event_target_node);
    }
    if (async_scroll_performed_default_action)
        return EventResult::Handled;

    if (dispatch_result == EventResult::Cancelled) {
        // A listener that cancels the event scrolls by itself, so the next event is targeted afresh, by the compositor
        // too.
        m_wheel_event_target_latch.clear();
        if (wheel_gesture_id.has_value() && has_compositor)
            m_navigable->compositor_context().wheel_event_canceled(*wheel_gesture_id);
        settle_gesture_if_it_ended();
        return EventResult::Cancelled;
    }

    // The UI zooms for the step once it learns that the page has not canceled it, so nothing scrolls by it here.
    if (wheel_step_zooms_the_browser(modifiers, wheel_delta_precision)) {
        record_input_routing(InputRoutingDecision::WheelStepZoomsTheBrowser, {}, wheel_event_target_node);
        settle_gesture_if_it_ended();
        return dispatch_result;
    }

    // Without a compositor nothing scrolls by the event.
    if (dispatch_result == EventResult::Dropped || !wheel_gesture_mark.has_value() || !has_compositor || m_navigable->active_document() != document || !document->is_fully_active()) {
        settle_gesture_if_it_ended();
        return dispatch_result;
    }

    // The listeners ran: layout may have changed, and the target may be gone. The compositor scrolls the innermost of
    // the scrollers around the target that it knows.
    document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseWheel);
    Layout::Node* scroll_chain_start = nullptr;
    if (has_committed_root_box()) {
        if (auto pointer_lock_target = this->pointer_lock_target())
            scroll_chain_start = pointer_lock_target->layout_node(read);
        if (!scroll_chain_start)
            scroll_chain_start = validated_latched_wheel_event_target_layout_node(read, *document);
        if (!scroll_chain_start) {
            if (auto fresh_hit_test_target = target_for_mouse_position(visual_viewport_position); fresh_hit_test_target.has_value()) {
                scroll_chain_start = fresh_hit_test_target->layout_node(read);
                latch_gesture_to_wheel_event_target(*fresh_hit_test_target, scroll_chain_start);
            }
        }
        if (!scroll_chain_start)
            scroll_chain_start = document->layout_node(read);
    }

    auto device_position = m_navigable->page().css_to_device_point(visual_viewport_position);
    auto scroll_chain = scroll_chain_start ? wheel_scroll_chain_from(*scroll_chain_start) : Vector<Web::AsyncScrollNodeStableID> {};
    Vector<u64> last_scroll_request_ids;
    last_scroll_request_ids.resize(scroll_chain.size());
    HTML::web_navigable_scrolling_note_wheel_step_let_through(m_navigable->scrolling(), scroll_chain.data(), last_scroll_request_ids.data(), scroll_chain.size());
    Compositing::WheelStepLetThrough step {
        .document_id = document->unique_id(),
        .wheel_gesture_mark = *wheel_gesture_mark,
        .position = { static_cast<float>(device_position.x().value()), static_cast<float>(device_position.y().value()) },
        .delta_in_css_pixels = { static_cast<float>(wheel_delta_x), static_cast<float>(wheel_delta_y) },
        .wheel_delta_precision = wheel_delta_precision,
        .scroll_gesture_phase = scroll_gesture_phase,
        .scroll_chain = move(scroll_chain),
        .last_scroll_request_ids = move(last_scroll_request_ids),
    };
    auto answer = m_navigable->compositor_context().wheel_event_let_through(step, operation_tracking);
    // The compositor learns of a document from its first frame, so it knows no scroller of a document that has not
    // painted since it became active, such as one whose first wheel event arrives while it's still loading. The page
    // scrolls by the step itself then, as it would for a scroll from script.
    if (answer.routing_decision == InputRoutingDecision::ScrollerInOtherDocument && scroll_chain_start)
        HTML::web_navigable_scrolling_scroll_by_wheel_step(m_navigable->scrolling(), *document, Painting::committed_row_slot(*scroll_chain_start).index, wheel_delta_x, wheel_delta_y, answer.performed_default_action);
    record_input_routing(answer.routing_decision.value_or(InputRoutingDecision::NoAnswerFromCompositor), answer.routed_scroller, {}, InputTraceStage::CompositorForMainThread);
    follow_operation_of(answer);
    // The compositor scrolled by the step a moment ago.
    m_navigable->adopt_pending_async_scroll_offsets(Compositing::AsyncScrollUpdateFreshness::FromCompositor);
    settle_gesture_if_it_ended();
    return answer.performed_default_action ? EventResult::Handled : EventResult::Accepted;
}

void EventHandler::update_hover_from_embedder(Optional<CSSPixelPoint> position, CSSPixelPoint screen_position, unsigned buttons, unsigned modifiers)
{
    if (!position.has_value()) {
        (void)handle_mouse_input({ .type = MouseInput::Type::Leave });
        return;
    }
    MouseInput mouse { .visual_viewport_position = *position, .screen_position = screen_position, .buttons = buttons, .modifiers = modifiers };
    web_page_pointers_record_mouse_position(pointers(), mouse, m_handling_outdated_input, false);
    note_hover_may_be_stale();
}

void EventHandler::did_change_browser_zoom(double previous_device_pixels_per_css_pixel)
{
    if (m_pointers)
        web_page_pointers_did_change_browser_zoom(*m_pointers, previous_device_pixels_per_css_pixel, m_navigable->page().client().device_pixels_per_css_pixel(), m_navigable->is_top_level_traversable());
}

void EventHandler::update_hover_at_last_known_mouse_position()
{
    if (m_pointers)
        web_page_pointers_update_hover(*m_pointers, mouse_context(), { .cause = HoverUpdate::Cause::ContentMoved });
}

void EventHandler::update_hover_at(CSSPixelPoint visual_viewport_position, GC::Ptr<DOM::Node> hover_target)
{
    // A hit test of the host's own finds what the screen shows where it samples the compositor's animations at the
    // frame time the compositor reported last. The hover the pointer rests on clears the time as it reads it.
    auto sample_time = hover_target ? Optional<i64> {} : m_visual_animation_sample_time_nanoseconds;
    web_page_pointers_update_hover(pointers(), mouse_context(), {
                                                                    .cause = HoverUpdate::Cause::PointerMoved,
                                                                    .visual_viewport_position = visual_viewport_position,
                                                                    .hover_target = hover_target,
                                                                    .has_visual_animation_sample_time = sample_time.has_value(),
                                                                    .visual_animation_sample_time_nanoseconds = sample_time.value_or(0),
                                                                });
}

// AD-HOC: The hover and the cursor follow what is under the pointer while it rests. A frame may move what is there,
//         and a style a rendering update applies may change the `cursor` of what is there. Blink, WebKit and Gecko
//         hover again after a layout, and Blink resolves the cursor again once a style change moved a box's cursor.
//         The event loop follows the pointer once a frame shows the change, between two tasks or as the next rendering
//         update begins, where it reads the frame's hit-test list.
void EventHandler::update_hover_after_rendering_update()
{
    auto document = m_navigable->active_document();
    if (document && document->take_cursor_may_be_stale())
        note_hover_may_be_stale();
}

void EventHandler::note_frame_landed(FramePlacement frame_placement)
{
    if (frame_placement == FramePlacement::Changed)
        note_hover_may_be_stale();
}

void EventHandler::note_hover_may_be_stale()
{
    // The next move hovers where the pointer is, where none has said yet.
    if (!mouse_state().has_position)
        return;
    HTML::main_thread_event_loop().note_hover_may_be_stale(*m_navigable);
}

void EventHandler::note_animated_content_moved_under_pointer(i64 frame_time_nanoseconds)
{
    if (!mouse_state().has_position)
        return;
    note_hover_may_be_stale();
    m_visual_animation_sample_time_nanoseconds = frame_time_nanoseconds;
}

bool EventHandler::update_hover_where_the_pointer_rests(HTML::HoverUpdatePoint hover_update_point)
{
    // https://w3c.github.io/pointerlock/#dfn-pointer-lock-state
    // There will be no dispatching of events that require the concept of a mouse cursor: namely, mouseenter,
    // mouseleave, mouseover, mouseout, drag, and drop.
    // NB: Nor does a cursor or a hovered link follow what moves under a locked pointer. The hover catches up once the
    //     lock ends, see Page::did_unlock_pointer().
    if (PointerLock::pointer_lock_target(m_navigable->page())) {
        m_visual_animation_sample_time_nanoseconds.clear();
        return false;
    }
    auto document = m_navigable->active_document();
    if (!document || !mouse_state().has_position)
        return false;
    switch (document->known_layout_staleness()) {
    case DOM::KnownLayoutStaleness::NoneKnown:
        break;
    case DOM::KnownLayoutStaleness::LayoutOutOfDate:
    case DOM::KnownLayoutStaleness::LayoutTreeNeedsBuild:
        if (hover_update_point == HTML::HoverUpdatePoint::BetweenTasks)
            return true;
        break;
    // NB: The rendering update gets to the top layer change after the hover, and fires the events that come with it,
    //     such as fullscreenchange. The hover waits for the boxes that are displayed once their handlers ran.
    case DOM::KnownLayoutStaleness::TopLayerChangePending:
    case DOM::KnownLayoutStaleness::FlownStyleUpdate:
    case DOM::KnownLayoutStaleness::FrameInFlight:
    case DOM::KnownLayoutStaleness::NoLayoutNodeArena:
        return true;
    }
    Layout::ForcedReadScope read { *document };
    if (hover_update_point == HTML::HoverUpdatePoint::BetweenTasks && (document->style_computer().style_engine().has_pending_transaction(read) || !document->layout_is_up_to_date())) {
        return true;
    }
    if (hover_update_point == HTML::HoverUpdatePoint::RenderingUpdateBegins) {
        document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseMove);
        if (document->layout_is_known_stale())
            return true;
    }
    if (hover_update_point == HTML::HoverUpdatePoint::BetweenTasks && !document->hit_test_items_on_screen_are_current(read)) {
        return true;
    }
    auto sample_time = exchange(m_visual_animation_sample_time_nanoseconds, {});
    if (!document->is_fully_active() || !has_committed_root_box())
        return false;
    web_page_pointers_update_hover(*m_pointers, mouse_context(), {
                                                                     .cause = HoverUpdate::Cause::PointerRests,
                                                                     .hovered_node = document->hovered_node(),
                                                                     .has_visual_animation_sample_time = sample_time.has_value(),
                                                                     .visual_animation_sample_time_nanoseconds = sample_time.value_or(0),
                                                                 });
    return false;
}

GC::Ptr<DOM::Node> EventHandler::scroll_target_for_key_input() const
{
    auto document = m_navigable->active_document();
    if (!document)
        return nullptr;
    if (auto focused_area = document->focused_area())
        return focused_area;
    // Clicking a non-focusable scroll container still makes it the target of subsequent scroll keys.
    GC::Ptr<DOM::Node> last_mousedown_target = m_pointers ? web_page_pointers_last_press_target(*m_pointers) : nullptr;
    if (last_mousedown_target && last_mousedown_target->is_connected() && &last_mousedown_target->document() == document.ptr())
        return last_mousedown_target;
    return nullptr;
}

// FIXME: Implement scroll by line and by page instead of approximating the behavior of other browsers.
static constexpr int arrow_key_scroll_distance = 100;

static bool focused_area_activates_on_space(DOM::Node const* focused_area)
{
    return is<HTML::HTMLButtonElement>(focused_area)
        || is<HTML::HTMLInputElement>(focused_area)
        || is<HTML::HTMLSelectElement>(focused_area)
        || is<HTML::HTMLSummaryElement>(focused_area);
}

EventHandler::KeyboardScrollSnapshot EventHandler::keyboard_scroll_snapshot() const
{
    auto document = m_navigable->active_document();
    if (!document || !document->is_fully_active() || !m_navigable->is_top_level_traversable())
        return {};
    Layout::ForcedReadScope read { *document };

    KeyboardScrollSnapshot snapshot;
    snapshot.scroll_target = scroll_target_for_key_input();
    auto focused_area = document->focused_area();

    // Remember the entire composed path even when scrolling is blocked: removing a listener on it can make the
    // next snapshot eligible. These weak dependencies let mutations elsewhere avoid invalidating keyboard routing.
    auto event = UIEvents::create_keyboard_event_from_platform_event(HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*document)), UIEvents::EventNames::keydown, UIEvents::Key_Space, 0, ' ', false);
    DOM::EventTarget* event_target = focused_area.ptr();
    if (!event_target)
        event_target = document->body() ?: &document->root();
    bool has_blocking_keyboard_listeners = false;
    auto& origin = *event_target;
    for (; event_target; event_target = DOM::get_the_parent(*event_target, *event, origin)) {
        snapshot.event_path.append(event_target);
        // NB: A passive listener can't cancel the key's default action, so the compositor scrolls ahead of it. One that
        //     moves focus or adds a blocking listener only changes what the next key does.
        has_blocking_keyboard_listeners |= event_target->has_blocking_keyboard_event_listener();
    }

    if (document->page().focused_navigable().ptr() != m_navigable.ptr()
        || !document->page().client().has_focus()
        || !document->has_committed_viewport_box() || DOM::RustFFI::rust_html_active_input_events_target(document.ptr(), nullptr)
        || should_ignore_device_input_event() || has_blocking_keyboard_listeners
        || focused_area_activates_on_space(focused_area.ptr()) || is<HTML::NavigableContainer>(focused_area.ptr())
        || is<HTML::HTMLMediaElement>(focused_area.ptr()))
        return snapshot;

    Layout::Node* target = document->layout_node(read);
    if (auto scroll_target = snapshot.scroll_target.ptr(); scroll_target && scroll_target->layout_node(read))
        target = scroll_target->layout_node(read);
    if (!target)
        return snapshot;
    Layout::Node* scrolling_box = target;
    if (!target->is_viewport()) {
        // The compositor starts a key scroll at the first box a wheel can scroll. If a box around the target keeps the
        // scrolls of keys to itself, the keys are scrolled by here, where every box in the chain is seen.
        for (auto delta : { Gfx::FloatPoint { 1, 0 }, Gfx::FloatPoint { 0, 1 } }) {
            auto const* box_ending_scroll_chain = Painting::box_ending_scroll_chain(*target, delta.x(), delta.y());
            if (!box_ending_scroll_chain || box_ending_scroll_chain->is_viewport())
                continue;
            auto wheel_scrollable_axes = Painting::wheel_scrollable_axes(*box_ending_scroll_chain);
            if (!wheel_scrollable_axes.horizontal && !wheel_scrollable_axes.vertical)
                return snapshot;
        }
        scrolling_box = Painting::first_wheel_scrollable_box_in_containing_block_chain(*target);
        if (!scrolling_box)
            scrolling_box = document->layout_node(read);
        if (!scrolling_box)
            return snapshot;
    }
    snapshot.state = {
        .target = Painting::async_scroll_node_stable_id(*scrolling_box),
        .page_scroll_distance = static_cast<float>(HTML::web_navigable_scrolling_viewport_page_step(*document) * document->page().client().device_pixels_per_css_pixel()),
        .arrow_scroll_distance = static_cast<float>(arrow_key_scroll_distance * document->page().client().device_pixels_per_css_pixel()),
    };
    return snapshot;
}

void EventHandler::fill_key_input_state(DOM::RustFFI::KeyInputState& state) const
{
    auto document = m_navigable->active_document();
    state.active_document = document;
    state.focused_area = document ? document->focused_area() : nullptr;
    state.focused_navigable = bit_cast<size_t>(m_navigable->page().focused_navigable().ptr());
    state.fully_active = document && document->is_fully_active();
}

static DOM::RustFFI::EventResult to_rust(EventResult result)
{
    return static_cast<DOM::RustFFI::EventResult>(to_underlying(result));
}

static_assert(sizeof(TextEditingCommand) == sizeof(DOM::RustFFI::TextEditingCommand));

// NB: libweb_rust runs the command, see Rust/src/html/key_input.rs.
EventResult EventHandler::handle_text_editing_command(TextEditingCommand const& command)
{
    DOM::RustFFI::KeyInputState state;
    fill_key_input_state(state);
    DOM::RustFFI::TextEditingCommand rust_command {
        .command_type = static_cast<DOM::RustFFI::TextEditingCommandType>(to_underlying(command.type)),
        .extend_selection = command.extend_selection,
    };
    return from_rust(DOM::RustFFI::rust_html_handle_text_editing_command(this, &state, &rust_command));
}

static bool s_is_handling_user_key_press_or_paste = false;

bool EventHandler::is_handling_user_key_press_or_paste()
{
    return s_is_handling_user_key_press_or_paste;
}

EventResult EventHandler::handle_keydown(UIEvents::KeyCode key, u32 modifiers, u32 code_point, bool repeat, bool should_insert_text, bool async_scroll_performed_default_action, ReadonlySpan<TextEditingCommand> editing_commands, bool native_editing_binding_resolved, UIEvents::KeyCode physical_key, UIEvents::KeyCode unmodified_key)
{
    TemporaryChange handling_user_key_press { s_is_handling_user_key_press_or_paste, true };
    if (!m_navigable->active_document())
        return EventResult::Dropped;
    if (!m_navigable->active_document()->is_fully_active())
        return EventResult::Dropped;

    // Using the keyboard means focus is indicated again, even if a click moved it last. A shortcut, with Ctrl, Alt, or
    // Super held, doesn't count.
    if (!(modifiers & (UIEvents::KeyModifier::Mod_Alt | UIEvents::KeyModifier::Mod_Ctrl | UIEvents::KeyModifier::Mod_Super)))
        m_navigable->active_document()->note_keyboard_interaction();

    if (key == UIEvents::KeyCode::Key_Escape) {
        if (auto mouse = mouse_state(); mouse.is_dragging_and_dropping && mouse.press_is_drag_candidate)
            return handle_mouse_input({ .modifiers = modifiers, .type = MouseInput::Type::CancelDrag });
    }

    // NB: libweb_rust runs the default action of the key, see Rust/src/html/key_input.rs.
    DOM::RustFFI::KeyInputState state;
    fill_key_input_state(state);
    DOM::RustFFI::KeyDown input {
        .key = to_underlying(key),
        .modifiers = modifiers,
        .code_point = code_point,
        .physical_key = to_underlying(physical_key),
        .unmodified_key = to_underlying(unmodified_key),
        .repeat = repeat,
        .should_insert_text = should_insert_text,
        .async_scroll_performed_default_action = async_scroll_performed_default_action,
        .native_editing_binding_resolved = native_editing_binding_resolved,
    };
    // NB: Rust reads the commands as its TextEditingCommand, which is laid out as ours.
    auto const* commands = reinterpret_cast<DOM::RustFFI::TextEditingCommand const*>(editing_commands.data());
    return from_rust(DOM::RustFFI::rust_html_handle_keydown(this, &state, &input, commands, editing_commands.size()));
}

// The default action of a key that scrolls, where nothing else takes the key.
void EventHandler::scroll_for_key(EventHandler* handler, DOM::Node* document_node, u32 key_code, DOM::RustFFI::KeyScroll scroll)
{
    HTML::web_navigable_scrolling_scroll_for_key(handler->m_navigable->scrolling(), as<DOM::Document>(*document_node), handler->scroll_target_for_key_input().ptr(), key_code, to_underlying(scroll));
}

EventResult EventHandler::handle_keyup(UIEvents::KeyCode key, u32 modifiers, u32 code_point, bool repeat, UIEvents::KeyCode physical_key, UIEvents::KeyCode unmodified_key)
{
    TemporaryChange handling_user_key_press { s_is_handling_user_key_press_or_paste, true };
    // Keyup events as a result of auto-repeat are not fired.
    // See: https://w3c.github.io/uievents/#events-keyboard-event-order
    if (repeat)
        return EventResult::Dropped;

    if (m_navigable->holds_scroll_key(to_underlying(key)))
        m_navigable->release_held_scroll_key();

    // NB: libweb_rust fires the event, see Rust/src/html/key_input.rs.
    DOM::RustFFI::KeyInputState state;
    fill_key_input_state(state);
    return from_rust(DOM::RustFFI::rust_html_handle_keyup(this, &state, to_underlying(key), modifiers, code_point, to_underlying(physical_key), to_underlying(unmodified_key)));
}

EventResult EventHandler::handle_drag_and_drop_event(DragEvent::Type type, CSSPixelPoint visual_viewport_position, CSSPixelPoint screen_position, u32 button, u32 buttons, u32 modifiers, Vector<HTML::SelectedFile> files)
{
    // NB: The contents of the files pass to the drag data store, and the names are lent for the call.
    Vector<DraggedFile> dragged_files;
    for (auto& file : files) {
        auto contents = file.take_contents();
        if (contents.is_error()) {
            warnln("Unable to read dragged file {}: {}", file.name(), contents.error());
            continue;
        }
        auto* owner = new ByteBuffer(contents.release_value());
        dragged_files.append({ owner, owner->data(), owner->size(), file.name().raw_identity() });
    }
    MouseInput input { visual_viewport_position, screen_position, button, buttons, modifiers };
    return from_rust(web_page_pointers_handle_drag_and_drop(pointers(), mouse_context(), type, input, dragged_files.data(), dragged_files.size()));
}

bool EventHandler::should_ignore_device_input_event() const
{
    return mouse_state().is_dragging_and_dropping;
}

EventResult EventHandler::handle_pinch_event(CSSPixelPoint point, PinchEvent const& event, Optional<RemoteInputEventTarget>* remote_target)
{
    auto document = m_navigable->active_document();
    if (!document)
        return EventResult::Dropped;
    if (!document->is_fully_active())
        return EventResult::Dropped;

    // Pinch activity keeps the scroll gesture in progress even when it no longer moves the visual viewport. Only the
    // top-level traversable has a visual viewport that a pinch zooms.
    AsyncScrollNodeStableID visual_viewport_stable_node_id { .node_id = document->unique_id(), .kind = AsyncScrollNodeKind::VisualViewport };
    if (m_navigable->is_top_level_traversable())
        HTML::web_navigable_scrolling_extend_user_scroll_gesture_of(m_navigable->scrolling(), visual_viewport_stable_node_id);

    auto scale = 1.0 + event.scale_delta;
    if (scale == 1.0)
        return EventResult::Handled;

    if (!event.wheel_event_was_dispatched) {
        auto wheel_delta_y = -100.0 * AK::log(scale);
        WheelInput input { point, point, 0, 0, static_cast<u32>(event.modifiers), !event.async_zoom_performed_default_action, 0, wheel_delta_y, 0, Web::wheel_tick_120ths_from_pixel_delta(wheel_delta_y, Web::WheelDeltaPrecision::Precise) };
        PointerInputOutcome outcome {};
        auto result = from_rust(web_page_pointers_handle_pinch(pointers(), mouse_context(), input, outcome));
        if (finish_pointer_input(result, outcome, input.button, input.modifiers, remote_target) == EventResult::Cancelled)
            return EventResult::Cancelled;
        // A frame another process hosts is under the pinch, and dispatches the event there.
        if (remote_target && remote_target->has_value())
            return EventResult::Handled;
    }

    // The compositor process zoomed without waiting to see whether the page cancels the event, and reported the zoom in
    // the scroll updates it sent ahead of the event.
    if (event.async_zoom_performed_default_action)
        return EventResult::Handled;

    // The pinch zooms the visual viewport of the top-level traversable. A frame hosted apart from it leaves the zoom to
    // the page displaying the tab, which the UI asks once the event is left uncanceled. The page leaves it to the
    // compositor likewise, whose scale may be newer than ours, and zooms only where the compositor could not.
    if (!m_navigable->is_top_level_traversable() || !event.wheel_event_was_dispatched)
        return EventResult::Accepted;

    document = m_navigable->active_document();
    if (!document || !document->is_fully_active())
        return EventResult::Dropped;

    HTML::web_navigable_scrolling_zoom_visual_viewport(m_navigable->scrolling(), HTML::VisualViewportZoom::ByPinch, point, event.scale_delta);
    return EventResult::Handled;
}

bool EventHandler::perform_copy_action(ClipboardActionTrigger trigger)
{
    return DOM::RustFFI::rust_html_perform_clipboard_action(this, DOM::RustFFI::ClipboardAction::Copy, static_cast<DOM::RustFFI::ClipboardActionTrigger>(trigger));
}

bool EventHandler::perform_cut_action(ClipboardActionTrigger trigger)
{
    return DOM::RustFFI::rust_html_perform_clipboard_action(this, DOM::RustFFI::ClipboardAction::Cut, static_cast<DOM::RustFFI::ClipboardActionTrigger>(trigger));
}

extern "C" {
// Defined in Bindings/Rust/src/clipboard/clipboard_actions.rs.
DOM::RustFFI::EventResult web_clipboard_perform_paste_action(EventHandler*, DOM::Document*, Vector<Clipboard::SystemClipboardItem>*, FlatPtr text);
}

// https://w3c.github.io/clipboard-apis/#paste-action
EventResult EventHandler::perform_paste_action(Clipboard::PasteMode paste_mode)
{
    auto document = m_navigable->active_document();
    if (!document || !document->is_fully_active())
        return EventResult::Dropped;

    // NB: The system clipboard lives in the UI process. So, retrieve its contents first — and run the rest of the paste
    //     action once the contents arrive.
    document->page().client().page_did_request_clipboard_entries_for_paste(GC::create_function(document->heap(), GC::captures(GC::Ref { *document }, paste_mode), [](auto& document, auto paste_mode, Optional<Vector<Clipboard::SystemClipboardItem>> maybe_system_clipboard_data) {
        auto system_clipboard_data = maybe_system_clipboard_data.value_or({});
        for (auto& item : system_clipboard_data)
            Clipboard::apply_paste_mode(item, paste_mode);

        if (auto navigable = document->navigable())
            navigable->event_handler().perform_paste_action(&system_clipboard_data);
    }));

    return EventResult::Handled;
}

// https://w3c.github.io/clipboard-apis/#paste-action
// This is the paste action from the point where the content to paste is in hand: the system clipboard's contents, which
// async retrieval of them above or the UI process with its own Paste command hands over, or where that is null, the text
// that the UI process pastes in their place through LocalNavigable::paste().
EventResult EventHandler::perform_paste_action(Vector<Clipboard::SystemClipboardItem>* system_clipboard_data, Utf16String const& text)
{
    auto document = m_navigable->active_document();
    if (!document || !document->is_fully_active())
        return EventResult::Dropped;

    // NB: Only the user pastes, with a key or the UI's Paste command, so an edit the page makes in response is theirs.
    TemporaryChange handling_user_paste { s_is_handling_user_key_press_or_paste, true };
    auto result = from_rust(web_clipboard_perform_paste_action(this, document.ptr(), system_clipboard_data, text.raw_identity()));

    // The trigger starting a paste can finish before the paste action does — so any input-method state pushed to the UI
    // when the trigger finishes carries the state from before the paste. Notify the client here — where every paste
    // completes — so it can push fresh state. This also covers a canceled paste event — since the page's paste handler
    // may itself have edited the document.
    document->page().client().page_did_complete_paste_action();

    return result;
}

// https://w3c.github.io/input-events/#interface-InputEvent-Attributes
// "insertReplacementText": insert or replace existing content by means of a spell checker, auto-correct, writing
// suggestions or similar
EventResult EventHandler::insert_replacement_text(Utf16String const& text)
{
    return from_rust(DOM::RustFFI::rust_html_insert_replacement_text(this, text.raw_identity()));
}

void EventHandler::handle_gamepad_connected(Gamepad::GamepadDescription const& description)
{
    auto active_document = m_navigable->active_document();
    if (active_document)
        Gamepad::handle_gamepad_connected(*active_document->window(), description);

    for (auto const& child_navigable : m_navigable->child_navigables())
        child_navigable->event_handler().handle_gamepad_connected(description);
}

void EventHandler::handle_gamepad_updated(Gamepad::GamepadState const& state)
{
    auto active_document = m_navigable->active_document();
    if (active_document)
        Gamepad::handle_gamepad_updated(*active_document->window(), state);

    for (auto const& child_navigable : m_navigable->child_navigables())
        child_navigable->event_handler().handle_gamepad_updated(state);
}

void EventHandler::handle_gamepad_disconnected(Gamepad::GamepadHandle handle)
{
    auto active_document = m_navigable->active_document();
    if (active_document)
        Gamepad::handle_gamepad_disconnected(*active_document->window(), handle);

    for (auto const& child_navigable : m_navigable->child_navigables())
        child_navigable->event_handler().handle_gamepad_disconnected(handle);
}

void EventHandler::process_auto_scroll(double frame_timestamp)
{
    if (!m_navigable->has_scrolling_work(HTML::ScrollingWork::HasAutoScroll) && !m_navigable->has_scrolling_work(HTML::ScrollingWork::HasMiddleButtonScroll))
        return;
    web_page_pointers_run_auto_scrolls(pointers(), frame_timestamp);
}

void EventHandler::cancel_keyboard_activation()
{
    if (m_keyboard_activation_target)
        m_keyboard_activation_target->set_being_activated(false);
    m_keyboard_activation_target = nullptr;
}

void EventHandler::key_input_state(EventHandler* handler, DOM::RustFFI::KeyInputState* state)
{
    handler->fill_key_input_state(*state);
}

DOM::RustFFI::EventResult EventHandler::key_input_step(EventHandler* handler, DOM::RustFFI::EventHandlerStep step, DOM::Node* document, u32 modifiers)
{
    using Step = DOM::RustFFI::EventHandlerStep;
    switch (step) {
    case Step::ShowKeyboardContextMenu:
        handler->show_keyboard_context_menu(as<DOM::Document>(*document), modifiers);
        return DOM::RustFFI::EventResult::Handled;
    case Step::RequestFullyExitFullscreen:
        handler->m_navigable->page().client().page_did_request_fully_exit_fullscreen();
        return DOM::RustFFI::EventResult::Handled;
    case Step::IsMiddleButtonScrolling:
        return handler->m_navigable->has_scrolling_work(HTML::ScrollingWork::HasMiddleButtonScroll) ? DOM::RustFFI::EventResult::Handled : DOM::RustFFI::EventResult::Accepted;
    case Step::StopMiddleButtonScroll:
        handler->stop_middle_button_scroll();
        return DOM::RustFFI::EventResult::Handled;
    case Step::SelectAll:
        handler->m_navigable->select_all();
        return DOM::RustFFI::EventResult::Handled;
    case Step::Paste:
        return to_rust(handler->perform_paste_action(Clipboard::PasteMode::AllMimeTypes));
    case Step::PastePlainText:
        return to_rust(handler->perform_paste_action(Clipboard::PasteMode::PlainTextOnly));
    case Step::DismissTextFragmentIndication: {
        auto& active_document = as<DOM::Document>(*document);
        if (active_document.text_fragment_ranges().is_empty())
            return DOM::RustFFI::EventResult::Accepted;
        active_document.dismiss_text_fragment_indication();
        active_document.set_needs_repaint(Badge<EventHandler> {});
        return DOM::RustFFI::EventResult::Handled;
    }
    }
    VERIFY_NOT_REACHED();
}

bool EventHandler::content_navigable_event_handler(DOM::Node* container, EventHandler** handler)
{
    auto content_navigable = as<HTML::NavigableContainer>(*container).content_navigable();
    if (!content_navigable)
        return false;
    if (auto* local_navigable = as_if<HTML::LocalNavigable>(*content_navigable))
        *handler = &local_navigable->event_handler();
    return true;
}

EventHandler* EventHandler::hosted_focused_navigable_event_handler(EventHandler* handler)
{
    auto navigable = handler->m_navigable->page().hosted_focused_navigable();
    return navigable ? &navigable->event_handler() : nullptr;
}

DOM::Node* EventHandler::keyboard_activation_target(EventHandler* handler, DOM::RustFFI::KeyboardActivationStep step, DOM::Node* element)
{
    switch (step) {
    case DOM::RustFFI::KeyboardActivationStep::Get:
        return handler->m_keyboard_activation_target.ptr().ptr();
    case DOM::RustFFI::KeyboardActivationStep::Set: {
        auto& activation_target = as<DOM::Element>(*element);
        handler->m_keyboard_activation_target = activation_target;
        activation_target.set_being_activated(true);
        return nullptr;
    }
    case DOM::RustFFI::KeyboardActivationStep::Take: {
        GC::Ptr<DOM::Element> activation_target = handler->m_keyboard_activation_target.ptr();
        handler->cancel_keyboard_activation();
        return activation_target.ptr();
    }
    }
    VERIFY_NOT_REACHED();
}

void EventHandler::show_the_picker_if_applicable(DOM::Node* input)
{
    as<HTML::HTMLInputElement>(*input).show_the_picker_if_applicable();
}

Layout::Node* EventHandler::validated_latched_wheel_event_target_layout_node(Layout::BegunRead const& read, DOM::Document& document)
{
    if (!m_wheel_event_target_latch.has_value())
        return nullptr;
    auto target = m_wheel_event_target_latch->wheel_event_target.ptr();
    bool target_is_in_document = target && &target->document() == &document && target->is_connected();
    Layout::Node* layout_node = nullptr;
    if (target_is_in_document) {
        auto pseudo_element = m_wheel_event_target_latch->wheel_event_target_pseudo_element;
        if (!pseudo_element.has_value())
            layout_node = target->layout_node(read);
        else if (auto* element = as_if<DOM::Element>(*target))
            layout_node = element->pseudo_element_layout_node(read, *pseudo_element);
    }
    // A hit on text is a hit on the text's parent, which has the paintable row that events are dispatched from.
    if (layout_node && layout_node->is_text_node())
        layout_node = layout_node->parent();
    if (!layout_node)
        m_wheel_event_target_latch.clear();
    return layout_node;
}

Optional<EventHandler::Target> EventHandler::target_for_mouse_position(CSSPixelPoint position)
{
    auto document = m_navigable->active_document();
    if (!document)
        return {};
    Layout::ForcedReadScope read { *document };

    if (auto result = document->hit_test(read, position); result.has_value()) {
        return Target {
            .hit_node = result->hit_node,
            .arena = result->arena,
            .node = result->node,
        };
    }
    return {};
}

GC::Ptr<DOM::Node> EventHandler::target_node_for_mouse_position(CSSPixelPoint position)
{
    return web_page_pointers_node_at(pointers(), position);
}

GC::Ptr<DOM::Range> EventHandler::dictionary_lookup_range_at(CSSPixelPoint visual_viewport_position)
{
    return web_page_pointers_dictionary_lookup_range_at(pointers(), visual_viewport_position);
}

void EventHandler::run_activation_behavior(DOM::Node const& node, unsigned button, unsigned modifiers)
{
    if (auto const* link = node.enclosing_link_element()) {
        GC::Ref<DOM::Document> document = *m_navigable->active_document();
        auto href = link->hyperlink_href();

        if (auto url = document->encoding_parse_url(href); url.has_value()) {
            // The UI process opens the link in a new tab, but navigates to it from this document — as following it
            // would, so the request carries the page's origin and referrer.
            auto const& element = *link;
            auto navigation = [&] {
                return HTML::prepare_navigation_from_document(*document, url.release_value(), element.hyperlink_referrer_policy());
            };
            if (button == UIEvents::MouseButton::Primary && (modifiers & UIEvents::Mod_PlatformCtrl) != 0) {
                m_navigable->page().client().page_did_click_link(navigation(), link->get_attribute_value(HTML::AttributeNames::target).to_byte_string(), modifiers);
            } else if (button == UIEvents::MouseButton::Middle) {
                m_navigable->page().client().page_did_middle_click_link(navigation(), link->get_attribute_value(HTML::AttributeNames::target).to_byte_string(), modifiers);
            }
        }
    }
}

static bool range_contains_viewport_position(DOM::Range& range, CSSPixelPoint viewport_position)
{
    return DOM::RustFFI::rust_dom_range_client_rects_contain_point(&range, viewport_position.x().to_double(), viewport_position.y().to_double());
}

static bool node_or_ancestor_listens_for_contextmenu(DOM::Node const& node)
{
    for (auto const* current = &node; current; current = current->parent_or_shadow_host()) {
        if (current->has_event_listener(UIEvents::EventNames::contextmenu))
            return true;
    }
    return false;
}

// Media and editable content have menus of their own, which an image below them must not replace.
static bool has_own_context_menu(DOM::Node const& node)
{
    return is<HTML::HTMLMediaElement>(node) || is<HTML::FormAssociatedTextControlElement>(node) || node.is_editable_or_editing_host();
}

// NB: A background image is not taken to hide anything, as we can't cheaply tell whether it is opaque, and overlays
//     often draw a transparent one, such as a play icon.
static bool box_hides_what_is_below_it(Layout::NodeWithStyle const& box)
{
    return box.opacity() == 1 && box.background_color().alpha() == 255;
}

// Sites often cover an image with a transparent layer, or a caption, so the topmost box at a position may not be what
// the user is pointing at. This looks through such layers for an image, but stops at one that hides what is below it,
// and at one whose page may be handling context menus itself.
static HTML::HTMLImageElement* image_beneath_overlays(Layout::BegunRead const& read, DOM::Document& document, CSSPixelPoint position)
{
    HTML::HTMLImageElement* image = nullptr;
    (void)document.hit_test_all(read, position, [&](Painting::HitTestResult result) {
        auto* layout_node = result.layout_node(read);
        if (!layout_node)
            return TraversalDecision::Continue;
        // NB: A pseudo-element's box has no DOM node, but it can hide what is below it all the same.
        if (auto* node = layout_node->dom_node()) {
            if (node_or_ancestor_listens_for_contextmenu(*node) || has_own_context_menu(*node) || is<HTML::HTMLCanvasElement>(*node) || is<HTML::NavigableContainer>(*node))
                return TraversalDecision::Break;
            if (auto* image_element = as_if<HTML::HTMLImageElement>(*node); image_element && !image_element->current_src().is_empty()) {
                image = image_element;
                return TraversalDecision::Break;
            }
        }
        if (auto const* box = as_if<Layout::NodeWithStyle>(*layout_node); box && box_hides_what_is_below_it(*box))
            return TraversalDecision::Break;
        return TraversalDecision::Continue;
    });
    return image;
}

// A URL for the blob of a revoked URL that an element loaded, until the browser process holds the blob.
class BlobURLForContextMenu {
    AK_MAKE_NONCOPYABLE(BlobURLForContextMenu);
    AK_MAKE_NONMOVABLE(BlobURLForContextMenu);

public:
    BlobURLForContextMenu(DOM::Document& document, URL::URL const& loaded_url)
        : m_document(document)
        , m_url(FileAPI::add_url_for_blob_of_revoked_url(document, loaded_url))
    {
    }

    ~BlobURLForContextMenu()
    {
        if (m_url.has_value())
            m_document->page().client().page_did_remove_blob_url_entries(m_document->relevant_settings_object(), { *m_url });
    }

    Optional<URL::URL> url() const
    {
        if (!m_url.has_value())
            return {};
        return URL::Parser::basic_parse(m_url->utf16_view());
    }

private:
    GC::Ref<DOM::Document> m_document;
    Optional<Utf16String> m_url;
};

void EventHandler::show_context_menu(GC::Ref<DOM::Node> target, CSSPixelPoint viewport_position, unsigned modifiers, Optional<CSSPixelPoint> visual_viewport_position)
{
    auto document = m_navigable->active_document();
    if (!document)
        return;

    // NB: Event dispatches above may have run JS that invalidated layout.
    Layout::ForcedReadScope read { *document };
    document->update_layout(DOM::UpdateLayoutReason::EventHandlerShowContextMenu);

    auto context_menu_node = target;

    if (visual_viewport_position.has_value()) {
        // AD-HOC: Retarget the user-agent context menu now that layout has potentially changed.
        //
        //         We also prioritize the layout node's DOM node. This gives us the parent of a text fragment instead of
        //         the containing block. It also gives us the <img> element instead of an associated <map> element that
        //         other events target, matching how Chromium and WebKit behave.
        //
        //         Firefox does not do this retargeting, and also opts not to target an <img> element when the cursor is
        //         above a <map> element.
        auto hit = document->hit_test(read, *visual_viewport_position);
        if (!hit.has_value())
            return;
        auto* hit_layout_node = hit->layout_node(read);
        if (!hit_layout_node)
            return;
        target = *hit->dom_node();
        context_menu_node = target;
        if (auto* dom_node = hit_layout_node->dom_node())
            context_menu_node = *dom_node;
        else if (!is<DOM::Element>(*target)) {
            if (auto* parent_element = target->parent_or_shadow_host_element())
                context_menu_node = *parent_element;
        }
    }

    auto local_root_id = m_navigable->local_root()->id();
    auto page_viewport_position = m_navigable->to_page_position(viewport_position);
    auto selected_range_at_context_menu_position = [&]() -> GC::Ptr<DOM::Range> {
        auto selection = document->get_selection();
        if (!selection || selection->is_collapsed())
            return nullptr;

        auto range = selection->range();
        if (!range || (visual_viewport_position.has_value() && !range_contains_viewport_position(*range, viewport_position)))
            return nullptr;
        return range;
    };
    auto selected_text_range_at_context_menu_position = [&]() -> GC::Ptr<DOM::Range> {
        if (!m_navigable->is_top_level_traversable())
            return nullptr;

        auto range = selected_range_at_context_menu_position();
        if (!range || !document->selection_is_eligible_for_text_fragment_generation(*range))
            return nullptr;
        return range->clone_range();
    };

    // AD-HOC: Skip up the tree to the first ancestor that is not a UA shadow DOM node, and use its context menu.
    //         Media elements' controls' shadow DOM nodes should not have their own context menu, but rather
    //         activate their parent media element's menu.
    while (auto shadow_root = context_menu_node->containing_shadow_root()) {
        if (!shadow_root->is_user_agent_internal())
            break;
        VERIFY(shadow_root->host() != nullptr);
        context_menu_node = *shadow_root->host();
    }

    auto const* link = target->enclosing_link_element();
    Optional<URL::URL> link_url;
    Optional<ByteString> link_download_filename;
    if (link) {
        link_url = document->encoding_parse_url(link->hyperlink_href());
        link_download_filename = link->attribute(HTML::AttributeNames::download).map([](auto const& filename) {
            return filename.utf16_view().to_utf8_but_should_be_ported_to_utf16().to_byte_string();
        });
    }

    // NB: An image without a source has nothing for the image menu to act on.
    auto* image_element = as_if<HTML::HTMLImageElement>(*context_menu_node);
    if (image_element && image_element->current_src().is_empty())
        image_element = nullptr;
    // NB: Selected text keeps its menu too, wherever it is and whatever it spans.
    if (visual_viewport_position.has_value() && !image_element && !has_own_context_menu(*context_menu_node) && !selected_range_at_context_menu_position())
        image_element = image_beneath_overlays(read, *document, *visual_viewport_position);

    Optional<URL::URL> image_url;
    if (image_element)
        image_url = image_element->document().encoding_parse_url(image_element->current_src());

    if (image_url.has_value()) {
        bool image_can_be_copied = image_element->decoded_image_data() != nullptr;

        // NB: An image inside a link, or under an image map's link, offers both the image and the link.
        Optional<HTML::PreparedNavigationDescriptor> link_navigation;
        if (link_url.has_value())
            link_navigation = HTML::prepare_navigation_from_document(*document, *link_url, link->hyperlink_referrer_policy());

        Optional<String> image_mime_type;
        Optional<BlobURLForContextMenu> blob_url;
        if (auto request = image_element->current_shared_resource_request()) {
            image_mime_type = request->image_mime_type();
            blob_url.emplace(image_element->document(), request->url());
            if (auto url = blob_url->url(); url.has_value())
                image_url = url.release_value();
        }

        auto navigation = HTML::prepare_navigation_from_document(image_element->document(), image_url.release_value(), ReferrerPolicy::ReferrerPolicy::EmptyString);
        m_navigable->page().record_context_menu_request({}, { .kind = Page::ContextMenuRequest::Kind::Image, .target = *image_element, .position = page_viewport_position, .link_url = move(link_url), .image_mime_type = image_mime_type });
        m_navigable->page().did_request_image_context_menu(image_element->unique_id());
        m_navigable->page().client().page_did_request_image_context_menu(local_root_id, m_navigable->id(), page_viewport_position, move(navigation), "", modifiers, image_can_be_copied, move(link_navigation), move(link_download_filename), move(image_mime_type), image_element->request_settings());
    } else if (link) {
        // A selected range is only offered when the click lands within it.
        if (MisspellingAtMouse misspelling_at_mouse {}; visual_viewport_position.has_value())
            web_page_pointers_select_text_for_context_menu(pointers(), *visual_viewport_position, viewport_position, link, misspelling_at_mouse);
        if (link_url.has_value()) {
            auto const& element = *link;
            auto navigation = HTML::prepare_navigation_from_document(*document, link_url.release_value(), element.hyperlink_referrer_policy());
            m_navigable->page().record_context_menu_request({}, { .kind = Page::ContextMenuRequest::Kind::Link, .target = const_cast<DOM::Element&>(element), .position = page_viewport_position });
            m_navigable->page().client().page_did_request_link_context_menu(local_root_id, m_navigable->id(), page_viewport_position, move(navigation), link->get_attribute_value(HTML::AttributeNames::target).to_byte_string(), modifiers, selected_text_range_at_context_menu_position(), move(link_download_filename));
        }
    } else if (is<HTML::HTMLMediaElement>(*context_menu_node)) {
        auto& media_element = as<HTML::HTMLMediaElement>(*context_menu_node);
        auto* video_element = as_if<HTML::HTMLVideoElement>(*context_menu_node);
        auto is_video = video_element != nullptr;

        // A media element without a source, or one whose source does not resolve against the document's base
        // URL, has no URL to open or copy.
        Optional<URL::URL> media_url;
        if (auto const& current_src = media_element.current_src(); !current_src.is_empty())
            media_url = media_element.document().encoding_parse_url(current_src);

        Page::MediaContextMenu menu {
            .media_url = move(media_url),
            .is_video = is_video,
            .is_playing = media_element.potentially_playing(),
            .is_muted = media_element.muted(),
            .has_user_agent_controls = media_element.has_attribute(HTML::AttributeNames::controls),
            .is_looping = media_element.has_attribute(HTML::AttributeNames::loop),
            .is_showing_statistics = media_element.is_showing_statistics(),
            .is_fullscreen = is_video && media_element.is_fullscreen_element(),
            .is_picture_in_picture = media_element.is_picture_in_picture_element(),
            .can_enter_picture_in_picture = is_video && video_element->can_enter_picture_in_picture(),
            .playback_rate = {},
        };
        if (media_element.can_change_playback_rate())
            menu.playback_rate = media_element.playback_rate();

        Optional<BlobURLForContextMenu> blob_url;
        if (auto fetched_url = media_element.fetched_url(); fetched_url.has_value())
            blob_url.emplace(media_element.document(), *fetched_url);

        auto navigation = menu.media_url.map([&](auto const& current_src) {
            auto url = blob_url.has_value() ? blob_url->url() : Optional<URL::URL> {};
            return HTML::prepare_navigation_from_document(media_element.document(), url.value_or(current_src), ReferrerPolicy::ReferrerPolicy::EmptyString);
        });
        m_navigable->page().record_context_menu_request({}, { .kind = Page::ContextMenuRequest::Kind::Media, .target = media_element, .position = page_viewport_position, .media = menu });
        m_navigable->page().did_request_media_context_menu(media_element.unique_id(), local_root_id, m_navigable->id(), page_viewport_position, "", modifiers, menu, move(navigation), { .cors_setting = media_element.crossorigin() });
    } else {
        Optional<ContextMenuMisspelling> misspelling;
        if (visual_viewport_position.has_value()) {
            MisspellingAtMouse misspelling_at_mouse {};
            web_page_pointers_select_text_for_context_menu(pointers(), *visual_viewport_position, viewport_position, nullptr, misspelling_at_mouse);
            if (auto [text, start, end] = misspelling_at_mouse; text) {
                misspelling = ContextMenuMisspelling { *text, start, end, Utf16String::from_utf16(text->data().utf16_view().substring_view(start, end - start)) };
            }
        }
        Optional<Utf16String> misspelled_word;
        if (misspelling.has_value())
            misspelled_word = misspelling->word;
        m_navigable->page().record_context_menu_misspelling({}, move(misspelling));

        auto for_input_events_target = DOM::RustFFI::rust_html_active_input_events_target(document.ptr(), nullptr) ? ContextMenuForInputEventsTarget::Yes : ContextMenuForInputEventsTarget::No;
        m_navigable->page().record_context_menu_request({}, { .kind = Page::ContextMenuRequest::Kind::Page, .target = context_menu_node, .position = page_viewport_position });
        m_navigable->page().client().page_did_request_context_menu(local_root_id, m_navigable->id(), page_viewport_position, for_input_events_target, move(misspelled_word), selected_text_range_at_context_menu_position());
    }
}

void EventHandler::show_keyboard_context_menu(DOM::Document& document, unsigned modifiers)
{
    auto* element = as_if<DOM::Element>(document.focused_area().ptr());
    if (!element)
        element = document.body();
    if (!element)
        element = document.document_element();
    if (!element)
        return;

    // https://w3c.github.io/pointerevents/#maybe-show-context-menu
    if (!UIEvents::web_ui_events_fire_a_synthetic_pointer_event(element, UIEvents::EventNames::contextmenu.raw_identity(), false, modifiers))
        return;
    if (!element->is_connected() || &element->document() != &document || m_navigable->active_document().ptr() != &document || !document.is_fully_active())
        return;

    auto position = document.visual_viewport_offset();

    if (document.focused_area().ptr() == element) {
        auto visual_viewport = DOM::RustFFI::rust_dom_visual_viewport_metrics(&document);
        CSSPixelSize viewport_size {
            CSSPixels::nearest_value_for(visual_viewport.width),
            CSSPixels::nearest_value_for(visual_viewport.height),
        };

        CSSPixelRect viewport_rect { position, viewport_size };

        CSSPixelRect element_rect;
        DOM::RustFFI::rust_dom_element_bounding_client_rect(element, &element_rect);
        if (auto visible_element_rect = element_rect.intersected(viewport_rect); !visible_element_rect.is_empty())
            position = visible_element_rect.bottom_left();
    }

    show_context_menu(*element, position, modifiers);
}

SelectionDragForLanes EventHandler::selection_drag_for_lanes() const
{
    SelectionDragForLanes drag;
    if (m_pointers)
        web_page_pointers_selection_drag_for_lanes(*m_pointers, drag);
    return drag;
}

// https://w3c.github.io/pointerevents/#firing-events-using-the-pointerevent-interface
EventResult EventHandler::handle_pointer_event(Web::MouseEvent const& input, CSSPixelPoint visual_viewport_position, CSSPixelPoint screen_position, Optional<RemoteInputEventTarget>& remote_target)
{
    auto const* properties = input.pointer_data.ptr();
    VERIFY(properties && properties->pointer_type != PointerType::Mouse);
    if (input.type == Web::MouseEvent::Type::MouseWheel)
        return EventResult::Dropped;
    if (properties->pointer_id <= UIEvents::mouse_pointer_id)
        return EventResult::Dropped;

    PointerInput pointer_input {
        .properties = properties,
        .visual_viewport_position = visual_viewport_position,
        .screen_position = screen_position,
        .button = to_underlying(input.button),
        .buttons = to_underlying(input.buttons),
        .modifiers = static_cast<u32>(input.modifiers),
        .type = input.type,
    };
    PointerInputOutcome outcome {};
    auto result = from_rust(web_page_pointers_handle_input(pointers(), pointer_input, outcome));
    return finish_pointer_input(result, outcome, pointer_input.button, pointer_input.modifiers, &remote_target);
}

void EventHandler::end_primary_press(Badge<Page>)
{
    release_mouse(MouseRelease::PrimaryButtonReleasedElsewhere);
}

void EventHandler::reset_mouse_input_tracking(Badge<Page>)
{
    m_wheel_event_target_latch.clear();
    release_mouse(MouseRelease::PressEndedElsewhere);
}

void EventHandler::release_mouse(MouseRelease release)
{
    if (m_pointers)
        web_page_pointers_release_mouse(*m_pointers, release);
}

GC::Ptr<DOM::Element> EventHandler::pointer_lock_target() const
{
    auto target = PointerLock::pointer_lock_target(m_navigable->page());
    if (!target || &target->document() != m_navigable->active_document().ptr())
        return nullptr;
    return target;
}

u64 EventHandler::hover_input_event_id() const
{
    if (m_handling_input_event_id)
        return m_handling_input_event_id;
    if (auto document = m_navigable->active_document()) {
        if (auto* arena = document->layout_node_arena_if_created())
            return Layout::RustFFI::document_host_last_handled_pointer_input_event(arena->host());
    }
    return 0;
}

void EventHandler::reset_hover_for_document_replacement(Badge<HTML::LocalNavigable>)
{
    if (m_pointers)
        web_page_pointers_forget_active_document(*m_pointers);
    m_wheel_event_target_latch.clear();
    // If the link or tooltip the client shows is of the outgoing document, it stays up until the pointer's next move. So,
    // report it gone now.
    if (auto document = m_navigable->active_document())
        DOM::RustFFI::rust_page_end_hover_of_replaced_document(&m_navigable->page().hover_link(), &m_navigable->page().client(), document.ptr());
}

// Shows the image of a cursor value on the page of `document`, see Rust/src/html/cursor.rs.
bool web_page_show_image_cursor(DOM::Document* document, CSS::ComputedValuesFFI::ComputedCursor const* cursor, u32 index, Compositing::RustFFI::NodeSlotId owner_slot, Compositing::RustFFI::NodeSlotId painted_for_slot)
{
    Layout::ForcedReadScope read { *document };
    auto& arena = document->layout_node_arena();
    auto const* owner = as_if<Layout::NodeWithStyle>(arena.node_if_live(read, owner_slot));
    auto const* painted_for = as_if<Layout::NodeWithStyle>(arena.node_if_live(read, painted_for_slot));
    auto const& layout_node = painted_for ? *painted_for : *owner->parent();

    RefPtr<CSS::CursorStyleValue const> cursor_style_value;
    if (owner && index < owner->cursor_style_values().size())
        cursor_style_value = owner->cursor_style_values()[index];
    if (!cursor_style_value)
        cursor_style_value = CSS::ComputedValues::InheritedUIValues::cursor_style_value(*cursor);
    VERIFY(cursor_style_value);
    auto image = Layout::RustFFI::layout_style_cursor_image(arena.host(), owner_slot, index, cursor_style_value->rust_style_value_data());
    auto image_cursor = cursor_style_value->make_image_cursor(layout_node, image);
    if (!image_cursor.has_value())
        return false;
    document->page().cursor().request(image_cursor.release_value());
    return true;
}

bool EventHandler::has_committed_root_box() const
{
    auto document = m_navigable->active_document();
    return document && document->has_committed_viewport_box();
}

void EventHandler::stop_middle_button_scroll()
{
    if (!m_navigable->has_scrolling_work(HTML::ScrollingWork::HasMiddleButtonScroll))
        return;
    HTML::web_navigable_scrolling_tear_down(m_navigable->scrolling(), HTML::ScrollingTeardown::MiddleButtonScroll);
    if (m_navigable->page().middle_button_scrolling_navigable().ptr() == m_navigable.ptr())
        m_navigable->page().set_middle_button_scrolling_navigable({}, nullptr, 0);
}

void EventHandler::update_middle_button_scroll(Badge<Page>, CSSPixelPoint screen_position)
{
    if (m_navigable->has_scrolling_work(HTML::ScrollingWork::HasMiddleButtonScroll))
        HTML::web_navigable_scrolling_move_middle_button_scroll_pointer(m_navigable->scrolling(), &screen_position);
}

// A press anywhere ends a middle button scroll.
void EventHandler::end_middle_button_scroll_for_press(Badge<Page>)
{
    release_mouse(MouseRelease::MiddleButtonScrollEnds);
    stop_middle_button_scroll();
}

// So does the release of the middle button that a scroll was dragged with.
void EventHandler::end_middle_button_scroll_after_release_elsewhere(Badge<Page>, u32 button)
{
    if (button == UIEvents::MouseButton::Middle && m_navigable->has_scrolling_work(HTML::ScrollingWork::MiddleButtonScrollLeftDeadZone))
        stop_middle_button_scroll();
}

void EventHandler::clear_per_test_input_state()
{
    release_mouse(MouseRelease::TestEnded);
    m_navigable->release_held_scroll_key();
    stop_middle_button_scroll();

    m_pointers = nullptr;
    m_visual_animation_sample_time_nanoseconds.clear();
    if (auto document = m_navigable->active_document()) {
        if (auto* arena = document->layout_node_arena_if_created())
            Layout::RustFFI::document_host_forget_pointer_for_testing(arena->host());
    }
    m_wheel_event_target_latch.clear();
    m_navigable->page().clear_context_menu_request();
}

void EventHandler::clear_hover_for_next_test()
{
    // A test's screenshot can still show its hover after the test is done, so only the reset before the next test
    // clears it. That reset isn't pointer motion, so it dispatches no boundary events.
    web_page_pointers_clear_hover_for_next_test(pointers(), mouse_context());
}

}
