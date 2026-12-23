/*
 * Copyright (c) 2020-2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, Max Wipfli <mail@maxwipfli.ch>
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2025-2026, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/Debug.h>
#include <AK/Math.h>
#include <AK/TemporaryChange.h>
#include <LibCompositing/DisplayList/DisplayListResources.h>
#include <LibGC/Heap.h>
#include <LibGfx/Bitmap.h>
#include <LibURL/Parser.h>
#include <LibUnicode/CharacterTypes.h>
#include <LibUnicode/Segmenter.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/Compositor/NavigablePresenter.h>
#include <LibWeb/DOM/DOMEventListener.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/EventDispatcher.h>
#include <LibWeb/DOM/Range.h>
#include <LibWeb/DOM/StaticRange.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/Editing/EditingHistory.h>
#include <LibWeb/FileAPI/BlobURLStore.h>
#include <LibWeb/Gamepad/NavigatorGamepad.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/FormAssociatedTextControlElement.h>
#include <LibWeb/HTML/HTMLAnchorElement.h>
#include <LibWeb/HTML/HTMLAreaElement.h>
#include <LibWeb/HTML/HTMLButtonElement.h>
#include <LibWeb/HTML/HTMLCanvasElement.h>
#include <LibWeb/HTML/HTMLHtmlElement.h>
#include <LibWeb/HTML/HTMLIFrameElement.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/HTMLSelectElement.h>
#include <LibWeb/HTML/HTMLSummaryElement.h>
#include <LibWeb/HTML/HTMLTextAreaElement.h>
#include <LibWeb/HTML/HTMLVideoElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/NavigableContainer.h>
#include <LibWeb/HTML/PaintConfig.h>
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
#include <LibWeb/UIEvents/InputTypes.h>
#include <LibWeb/UIEvents/KeyboardEvent.h>
#include <LibWeb/UIEvents/MouseEvent.h>
#include <LibWeb/UIEvents/PointerTypes.h>
#include <LibWebCommon/Clipboard/SystemClipboard.h>
#include <LibWebCommon/UIEvents/MouseButton.h>

namespace Web {

// The state of the input devices that the DND events of an iteration of the drag-and-drop operation report, with their
// coordinates (Bindings/Rust/src/html/drag_and_drop.rs).
struct DragAndDropInput {
    UIEvents::PlatformPointerInput pointer;
    u64 input_event_id;
};

struct DraggedFile {
    ByteBuffer* contents_owner;
    u8 const* contents;
    size_t contents_length;
    FlatPtr name;
};

enum class DragAndDropResult : u8 {
    Handled,
    Cancelled,
    Skipped,
    Ended,
};

extern "C" {

// Defined in Bindings/Rust/src/html/drag_and_drop.rs.
GC::ForeignCell* web_html_start_drag_and_drop(DOM::Document&, DOM::Node* drag_target, double drag_origin_x, double drag_origin_y, DraggedFile* files, size_t file_count);
DragAndDropResult web_html_continue_drag_and_drop(GC::ForeignCell&, DOM::Document&, DOM::Node&, DragAndDropInput const&);
DragAndDropResult web_html_end_drag_and_drop(GC::ForeignCell&, DOM::Document&, bool dropped, DragAndDropInput const&);
void web_html_abandon_drag_and_drop(GC::ForeignCell&);
void web_html_drop_drag_feedback(GC::ForeignCell&);
DragAndDropResult web_html_fire_drag_start(GC::ForeignCell&, DOM::Document&, DragAndDropInput const&);
}

static HighResolutionTime::DOMHighResTimeStamp time_stamp_for(DOM::Node const& node)
{
    return HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(node.document()));
}

#define FIRE(expression)                                                          \
    if (auto event_result = (expression); event_result == EventResult::Cancelled) \
        return event_result;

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
    visitor.visit(m_mouse_selection.target);
    visitor.visit(m_mouse_selection.origin);
    visitor.visit(m_navigable);
    visitor.visit(m_pointers);
    visitor.visit(m_drag_and_drop_operation);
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
        .input_event_id = m_handling_input_event_id,
        .modifiers = m_last_known_mouse_modifiers,
        .handles_outdated_input = m_handling_outdated_input,
        .is_local_root = m_navigable->is_local_root(),
    };
}

MouseHoverState EventHandler::mouse_hover_state() const
{
    if (!m_pointers)
        return { .follows_mouse = true, .is_captured = false, .left_a_removed_node = false };
    return web_page_pointers_mouse_hover_state(*m_pointers);
}

GC::Ptr<HTML::LocalNavigable> EventHandler::navigable_of_mouse_press() const
{
    auto* container = as_if<HTML::NavigableContainer>(m_navigable_container_of_mouse_press.ptr().ptr());
    return container ? as_if<HTML::LocalNavigable>(container->content_navigable().ptr()) : nullptr;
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

template<typename Callback>
Optional<EventResult> EventHandler::dispatch_mouse_event_to_captured_child(Layout::BegunRead const& read, CSSPixelPoint position, Callback&& dispatch)
{
    // NB: A locked pointer goes to the pointer-lock target, not to a captured child.
    if (pointer_lock_target())
        return {};
    auto child = navigable_of_mouse_press();
    if (!child)
        return {};

    // NB: A press that began in the child keeps its mouse events there until it ends, even while the pointer is outside
    //     of the child.
    if (!child->event_handler().mouse_is_held_in_subtree())
        return {};
    auto container = m_navigable_container_of_mouse_press.ptr();
    auto* layout_node = container->layout_node(read);
    if (!layout_node)
        return {};
    return dispatch_event_to_nested_navigable(*layout_node, container, position, nullptr, forward<Callback>(dispatch));
}

// The nested navigable whose content `layout_node`, a hit of `node`, shows, if it is one.
static GC::Ptr<HTML::Navigable> nested_navigable_at(Layout::Node const& layout_node, GC::Ptr<DOM::Node> node)
{
    if (!node || !Painting::is_navigable_container_viewport_paintable(layout_node))
        return {};
    auto* container = as_if<HTML::NavigableContainer>(*node);
    if (!container)
        return {};
    return container->content_navigable();
}

static GC::Ptr<HTML::LocalNavigable> local_nested_navigable_at(Layout::Node const& layout_node, GC::Ptr<DOM::Node> node)
{
    return as_if<HTML::LocalNavigable>(nested_navigable_at(layout_node, node).ptr());
}

static bool parent_element_for_event_dispatch(Layout::Node& target_layout_node, GC::Ptr<DOM::Node>& node, Layout::Node*& layout_node)
{
    auto slot = Layout::Node::slot_id(&target_layout_node);
    node = DOM::RustFFI::rust_html_event_dispatch_target(node.ptr(), &slot);
    layout_node = target_layout_node.node_arena().node_if_live(target_layout_node.held_read(), slot);
    return node && layout_node;
}

static bool press_opens_context_menu(u32 button, [[maybe_unused]] u32 modifiers)
{
    if (button == UIEvents::MouseButton::Secondary)
        return true;
#if defined(AK_OS_MACOS)
    if (button == UIEvents::MouseButton::Primary && (modifiers & UIEvents::KeyModifier::Mod_Ctrl) != 0)
        return true;
#endif
    return false;
}

EventResult EventHandler::handle_mousedown(CSSPixelPoint visual_viewport_position, CSSPixelPoint screen_position, u32 button, u32 buttons, u32 modifiers, int click_count, Optional<Web::ScrollbarDraggedByCompositor> const& scrollbar_dragged_by_compositor, Optional<RemoteInputEventTarget>* remote_target)
{
    // NB: A press tells where the pointer is as a move does, also to a lock that its listeners ask for.
    record_last_known_mouse_position(visual_viewport_position, screen_position, buttons, modifiers);

    if (should_ignore_device_input_event())
        return EventResult::Dropped;

    auto document = m_navigable->active_document();
    if (!document)
        return EventResult::Dropped;
    if (!document->is_fully_active())
        return EventResult::Dropped;

    auto viewport_position = visual_viewport_position;
    DOM::RustFFI::rust_dom_map_to_layout_viewport(document.ptr(), &viewport_position);

    Layout::ForcedReadScope read { *document };
    document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseDown);

    if (!has_committed_root_box())
        return EventResult::Dropped;

    auto ends_middle_button_scroll = m_navigable->page().press_ends_a_middle_button_scroll();
    if (ends_middle_button_scroll) {
        clear_mousedown_tracking();
        m_navigable_container_of_mouse_press = nullptr;
    } else if ((buttons & ~button) != 0) {
        // NB: Another button pressed during a press that began in a child goes to that child, as its release will.
        if (auto result = dispatch_mouse_event_to_captured_child(read, visual_viewport_position, [&](EventHandler& child, CSSPixelPoint position) {
                return child.handle_mousedown(position, screen_position, button, buttons, modifiers, click_count, {}, remote_target);
            });
            result.has_value())
            return *result;
    }

    Optional<Target> target;
    Optional<Compositing::RustFFI::NodeSlotId> resize_handle;
    GC::Ptr<DOM::Node> node;
    if (auto result = target_for_mouse_position(visual_viewport_position); result.has_value()) {
        target = move(*result);
        resize_handle = target->resize_handle;
        node = target->dom_node();
    } else {
        // NB: Another button pressed during a press here while the pointer is outside of this document fires its
        //     events at the document element, as the release of that press does.
        if (auto* document_element = document->document_element(); document_element && (buttons & ~button) != 0 && m_mousedown_target) {
            auto coordinates = compute_mouse_event_coordinates(visual_viewport_position, viewport_position, *document->layout_node(read));
            dispatch_mouse_event(PointerEventType::PointerDown, *document_element, {}, coordinates, screen_position, button, buttons, modifiers, click_count);
            return EventResult::Handled;
        }
        return EventResult::Dropped;
    }

    auto* target_layout_node = target->layout_node(read);
    if (!target_layout_node)
        return EventResult::Dropped;

    if (!node)
        return EventResult::Dropped;

    // The compositor already scrolls for this press, so its scrollbar takes it whatever is hit here by now. A scrollbar
    // of a document nested in this one takes it there, and only the process that owns that document's context can tell
    // which scroller the compositor names.
    auto scrollbar_is_in_this_document = scrollbar_dragged_by_compositor.has_value()
        && m_navigable->has_compositor_context()
        && m_navigable->compositor_context().id() == scrollbar_dragged_by_compositor->context_id;
    if (scrollbar_is_in_this_document) {
        auto* scroller = m_navigable->element_whose_scrollbar_is_dragged_by_compositor(read, *scrollbar_dragged_by_compositor);
        if (!scroller)
            return EventResult::Dropped;
        record_input_routing(InputRoutingDecision::ScrollbarDragDrivenByCompositor, scrollbar_dragged_by_compositor->scroller_stable_node_id);
        // The scrollbar the compositor presents grows wider than the one hit tested here, so the press goes to the
        // scroller whatever is under the pointer.
        if (auto* scroller_layout_node = scroller->layout_node(read)) {
            node = scroller;
            target_layout_node = scroller_layout_node;
        }
    }
    auto pressed_on_chrome = resize_handle.has_value() || target->is_scrollbar || scrollbar_is_in_this_document;

    auto continues_press = button != UIEvents::MouseButton::Primary && (buttons & ~button) != 0 && m_mousedown_target;
    if (!ends_middle_button_scroll) {
        auto press_goes_to_nested_navigable = !next_pointer_event_is_captured() && local_nested_navigable_at(*target_layout_node, node);
        if (!pressed_on_chrome && !scrollbar_dragged_by_compositor.has_value() && !press_goes_to_nested_navigable)
            m_navigable->page().stop_dimming_for_find_in_page();

        // NB: Another button pressed during a press continues that press, whose target clicks are fired at. A primary press
        //     starts its own, as it is what drags, activates and selects from where it is pressed.
        if (button == UIEvents::MouseButton::Primary) {
            clear_mousedown_tracking();
            m_navigable_container_of_mouse_press = press_goes_to_nested_navigable ? node : nullptr;
            m_navigable->page().set_mouse_event_tracking_navigable({}, *m_navigable);
        }
    }

    if (!continues_press)
        m_mousedown_click_count = click_count;

    if (!scrollbar_is_in_this_document && (scrollbar_dragged_by_compositor.has_value() || !next_pointer_event_is_captured())) {
        auto dispatch_result = dispatch_event_to_nested_navigable(*target_layout_node, node, visual_viewport_position, remote_target, [=](EventHandler& event_handler, CSSPixelPoint position) -> EventResult {
            return event_handler.handle_mousedown(position, screen_position, button, buttons, modifiers, click_count, scrollbar_dragged_by_compositor, remote_target);
        });
        if (dispatch_result.has_value())
            return *dispatch_result;
        if (scrollbar_dragged_by_compositor.has_value())
            return EventResult::Dropped;
    }

    // A press that ends a scroll needs the count for pointerup and mouseup, but no mousedown target to click.
    if (ends_middle_button_scroll) {
        m_navigable->page().set_mouse_event_tracking_navigable({}, *m_navigable);
        Layout::Node* layout_node = nullptr;
        if (press_opens_context_menu(button, modifiers) && !pointer_lock_target() && parent_element_for_event_dispatch(*target_layout_node, node, layout_node)) {
            auto coordinates = compute_mouse_event_coordinates(visual_viewport_position, viewport_position, *layout_node);
            maybe_show_context_menu(*node, coordinates, screen_position, viewport_position, buttons, modifiers);
        }
        return EventResult::Handled;
    }

    m_navigable->page().set_focused_navigable(m_navigable);

    // NB: Search for the first parent of the hit target that's an element.
    //
    // https://www.w3.org/TR/uievents/#event-type-click
    // The click event type MUST be dispatched on the topmost event target indicated by the pointer.
    //
    // https://www.w3.org/TR/uievents/#topmost-event-target
    // The topmost event target MUST be the element highest in the rendering order which is capable of being an
    // event target.
    Layout::Node* layout_node = nullptr;
    if (!parent_element_for_event_dispatch(*target_layout_node, node, layout_node))
        return EventResult::Dropped;

    // NB: The press of a locked pointer goes to the pointer-lock target, not to what is under where it was locked. It
    //     stays a press of the locked pointer, also if a listener ends the lock.
    GC::Ptr<DOM::Node> mousedown_target = node;
    auto pointer_lock_target = this->pointer_lock_target();
    bool press_is_locked = pointer_lock_target != nullptr;
    m_mousedown_was_locked = press_is_locked;
    if (pointer_lock_target)
        mousedown_target = pointer_lock_target;
    if (!continues_press) {
        m_mousedown_target = mousedown_target;
        m_mousedown_visual_viewport_position = visual_viewport_position;
    }
    if (m_last_mousedown_target.ptr().ptr() != node.ptr() && !document->focused_area())
        document->page().invalidate_compositor_keyboard_scroll_state_for_document(*document);
    m_last_mousedown_target = node;

    auto coordinates = compute_mouse_event_coordinates(visual_viewport_position, viewport_position, *layout_node);
    auto dispatched_pointer_down = dispatch_mouse_event(PointerEventType::PointerDown, *node, resize_handle, coordinates, screen_position, button, buttons, modifiers, click_count);
    GC::Ptr<DOM::Node> pointer_capture_target = static_cast<DOM::Node*>(dispatched_pointer_down.pointer_capture_target);
    auto dispatch_result = dispatched_pointer_down.result;

    // NB: A press of a locked pointer opens no context menu, as there is no cursor to open it at. Nor does it move the
    //     focus or the caret for one, to what is under where the pointer was locked.
    auto is_context_menu_trigger = press_opens_context_menu(button, modifiers) && !press_is_locked;
    if (button == UIEvents::MouseButton::Primary)
        m_primary_mousedown_opened_context_menu = is_context_menu_trigger;

    if (is_context_menu_trigger && dispatch_result == PointerEventDispatchResult::RunDefaultActions && !pressed_on_chrome) {
        if (m_navigable->active_document() != document)
            return EventResult::Accepted;
        DOM::RustFFI::MouseSelectionInput input {};
        input.point = visual_viewport_position;
        if (!run_mouse_selection_step(*document, DOM::RustFFI::MouseSelectionStep::ContextMenuPress, input).answer)
            return EventResult::Accepted;
    }

    // FIXME: The spec allows this to be fired following mousedown or mouseup. The native behavior on Windows is to
    //        do so in mouseup, so we should make this configurable by the UI.
    // NB: The contextmenu event is dispatched even if the page cancelled the pointerdown or mousedown event,
    //     matching other engines. The page can still suppress the native context menu by cancelling the
    //     contextmenu event itself.
    if (is_context_menu_trigger) {
        // NB: A listener may have taken the pressed node out of the document, so the event goes to what is under the
        //     pointer by now.
        if (!node->is_connected()) {
            if (m_navigable->active_document() != document)
                return EventResult::Accepted;
            document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseDown);
            if (!has_committed_root_box())
                return EventResult::Accepted;
            auto current_target = target_for_mouse_position(visual_viewport_position);
            if (!current_target.has_value())
                return EventResult::Accepted;
            node = current_target->dom_node();
            auto* current_target_layout_node = current_target->layout_node(read);
            if (!node || !current_target_layout_node || !parent_element_for_event_dispatch(*current_target_layout_node, node, layout_node))
                return EventResult::Accepted;
            coordinates = compute_mouse_event_coordinates(visual_viewport_position, viewport_position, *layout_node);
        }
        maybe_show_context_menu(*node, coordinates, screen_position, viewport_position, buttons, modifiers);
    }

    if (dispatch_result != PointerEventDispatchResult::RunDefaultActions)
        return EventResult::Cancelled;

    if (!is_context_menu_trigger)
        m_mousedown_target_is_drag_candidate = button == UIEvents::MouseButton::Primary && !((modifiers & UIEvents::KeyModifier::Mod_Alt) && node->enclosing_link_element());

    // NB: Dispatching an event may have disturbed the world.
    if (m_navigable->active_document() != document)
        return EventResult::Accepted;

    auto& pressed_node = pointer_capture_target ? *pointer_capture_target : *node;

    // NB: A press of a locked pointer starts no slider drag either.
    if (!pressed_on_chrome && !press_is_locked) {
        web_page_pointers_start_slider_drag_for_mouse_press(pointers(), pressed_node, coordinates.viewport_position, button, modifiers);
        if (m_navigable->active_document() != document)
            return EventResult::Accepted;
    }

    document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseDown);
    if (!has_committed_root_box())
        return EventResult::Accepted;

    if (!pressed_on_chrome)
        run_mousedown_default_actions(read, *document, pressed_node, visual_viewport_position, screen_position, button, modifiers, click_count, press_is_locked);

    return EventResult::Handled;
}

EventResult EventHandler::handle_mousemove(CSSPixelPoint visual_viewport_position, CSSPixelPoint screen_position, u32 buttons, u32 modifiers, Optional<RemoteInputEventTarget>* remote_target)
{
    record_last_known_mouse_position(visual_viewport_position, screen_position, buttons, modifiers);

    if (should_ignore_device_input_event()) {
        if (m_mousedown_target_is_drag_candidate)
            return handle_drag_and_drop_event(DragEvent::Type::DragMove, visual_viewport_position, screen_position, UIEvents::MouseButton::Primary, buttons, modifiers, {});
        return EventResult::Dropped;
    }

    auto document = m_navigable->active_document();
    if (!document)
        return EventResult::Dropped;
    if (!document->is_fully_active())
        return EventResult::Dropped;

    auto viewport_position = visual_viewport_position;
    DOM::RustFFI::rust_dom_map_to_layout_viewport(document.ptr(), &viewport_position);
    Layout::ForcedReadScope read { *document };
    document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseMove);

    if (!has_committed_root_box())
        return EventResult::Dropped;

    if (auto result = dispatch_mouse_event_to_captured_child(read, visual_viewport_position, [&](EventHandler& child, CSSPixelPoint position) {
            return child.handle_mousemove(position, screen_position, buttons, modifiers, remote_target);
        });
        result.has_value())
        return *result;

    ArmedScopeGuard update_caret_hit_test_debug_overlay = [&] {
        if (!m_navigable->should_show_caret_hit_test_debug_overlay())
            return;
        if (m_navigable->active_document() != document)
            return;
        if (!document->is_fully_active())
            return;

        DOM::RustFFI::MouseSelectionInput input {};
        input.point = visual_viewport_position;
        auto outcome = run_mouse_selection_step(*document, DOM::RustFFI::MouseSelectionStep::CaretHitTestOverlay, input);
        document->set_caret_hit_test_debug_rect(outcome.answer ? Optional<CSSPixelRect> { outcome.debug_rect } : OptionalNone {});
    };

    if (m_mousedown_target_is_drag_candidate) {
        static constexpr CSSPixels DRAG_THRESHOLD = 5;
        auto delta = visual_viewport_position - *m_mousedown_visual_viewport_position;

        if (delta.x().abs() >= DRAG_THRESHOLD || delta.y().abs() >= DRAG_THRESHOLD) {
            auto result = handle_drag_and_drop_event(DragEvent::Type::DragStart, visual_viewport_position, screen_position, UIEvents::MouseButton::Primary, buttons, modifiers, {});
#if defined(AK_OS_MACOS)
            bool should_start_selection_from_preserved_mousedown = m_mousedown_preserved_selection && result != EventResult::Handled;
#endif

            if (result == EventResult::Handled) {
                m_navigable->page().cursor().request(Gfx::StandardCursor::Drag);
                stop_updating_selection();

                return EventResult::Handled;
            }

            if (result == EventResult::Cancelled)
                m_mousedown_target_is_drag_candidate = false;

            // NB: Dispatching an event may have disturbed the world.
            if (m_navigable->active_document() != document)
                return EventResult::Accepted;
            document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseMove);
            if (!has_committed_root_box())
                return EventResult::Accepted;

#if defined(AK_OS_MACOS)
            if (should_start_selection_from_preserved_mousedown) {
                m_mousedown_preserved_selection = false;
                if (m_mousedown_visual_viewport_position.has_value()) {
                    DOM::RustFFI::MouseSelectionInput input {};
                    input.point = *m_mousedown_visual_viewport_position;
                    (void)run_mouse_selection_step(*document, DOM::RustFFI::MouseSelectionStep::PreservedPressDragged, input);
                }

                // NB: Starting a selection fires selectstart, which may have disturbed the world.
                if (m_navigable->active_document() != document)
                    return EventResult::Accepted;
                document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseMove);
                if (!has_committed_root_box())
                    return EventResult::Accepted;
            }
#endif
        }
    }

    // AD-HOC: A tick of the render clock's lane that took this move hovered an element there, which the screen shows:
    //         the move's events go to it, where a hit test of the host's layout, which has not moved with the lane's
    //         hover, could find another.
    GC::Ptr<DOM::Node> lane_hover_target;
    if (auto* arena = document->layout_node_arena_if_created(); arena && m_handling_input_event_id != 0 && !m_mousedown_target) {
        u32 style_node = 0;
        if (Layout::RustFFI::document_host_lane_hover_target_for(arena->host(), m_handling_input_event_id, &style_node) && style_node != 0)
            lane_hover_target = document->style_computer().node_for_lane_style_node(CSS::StyleNodeID { style_node });
    }

    // The nested navigable the pointer leaves hears of it before anything here does, as its events may disturb the
    // world: the move is hit tested here after them.
    if (m_nested_navigable_under_pointer) {
        auto nested_navigable = [&]() -> GC::Ptr<HTML::Navigable> {
            if (auto* layout_node = lane_hover_target ? lane_hover_target->unsafe_layout_node(read) : nullptr)
                return nested_navigable_at(*layout_node, lane_hover_target);
            auto hit = target_for_mouse_position(visual_viewport_position);
            auto* layout_node = hit.has_value() ? hit->layout_node(read) : nullptr;
            return layout_node ? nested_navigable_at(*layout_node, hit->dom_node()) : nullptr;
        }();
        if (nested_navigable != m_nested_navigable_under_pointer.ptr()) {
            update_nested_navigable_under_pointer(nullptr);
            if (m_navigable->active_document() != document || !document->is_fully_active())
                return EventResult::Accepted;
            document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseMove);
            if (!has_committed_root_box())
                return EventResult::Accepted;
        }
    }

    Optional<Target> target;
    Optional<Compositing::RustFFI::NodeSlotId> resize_handle;
    GC::Ptr<DOM::Node> node;
    Optional<int> start_index;
    bool hit_text_fragment = false;
    bool page_cancelled_move = false;

    if (auto result = target_for_mouse_position(visual_viewport_position); result.has_value()) {
        target = move(*result);
        resize_handle = target->resize_handle;
        node = target->dom_node();
        start_index = target->index_in_node;
        hit_text_fragment = target->is_text_fragment;
    }

    ArmedScopeGuard clear_cursor = [&] {
        update_cursor(read, nullptr, nullptr, nullptr, {});
    };

    if (target.has_value()) {
        if (!node)
            return EventResult::Dropped;

        auto* target_layout_node = target->layout_node(read);

        bool goes_to_lane_hover_target = lane_hover_target && lane_hover_target == node;
        if (lane_hover_target && lane_hover_target != node) {
            if (auto* lane_hover_target_layout_node = lane_hover_target->unsafe_layout_node(read)) {
                node = lane_hover_target;
                target_layout_node = lane_hover_target_layout_node;
                resize_handle = {};
                hit_text_fragment = false;
                goes_to_lane_hover_target = true;
            }
        }
        if (!target_layout_node)
            return EventResult::Dropped;

        // A move the lanes handed to a same-process iframe goes to it, whose lanes hovered what is under the pointer there.
        if ((!goes_to_lane_hover_target || Painting::is_navigable_container_viewport_paintable(*target_layout_node)) && !next_pointer_event_is_captured()) {
            auto nested_navigable = nested_navigable_at(*target_layout_node, node);
            auto dispath_result = dispatch_event_to_nested_navigable(*target_layout_node, node, visual_viewport_position, remote_target, [&](EventHandler& event_handler, CSSPixelPoint position) {
                return event_handler.handle_mousemove(position, screen_position, buttons, modifiers, remote_target);
            });
            if (dispath_result.has_value()) {
                update_nested_navigable_under_pointer(nested_navigable);
                clear_cursor.disarm();
                return *dispath_result;
            }
        }
        // NB: The nested navigable the pointer left heard of it before the hit test.
        m_nested_navigable_under_pointer = nullptr;

        // NB: Search for the first parent of the hit target that's an element.
        //
        // https://www.w3.org/TR/uievents/#event-type-click
        // The click event type MUST be dispatched on the topmost event target indicated by the pointer.
        //
        // https://www.w3.org/TR/uievents/#topmost-event-target
        // The topmost event target MUST be the element highest in the rendering order which is capable of being an
        // event target.
        Layout::Node* layout_node = nullptr;
        bool found_parent_element = parent_element_for_event_dispatch(*target_layout_node, node, layout_node);

        if (found_parent_element) {
            update_cursor(read, target_layout_node, *node, layout_node, resize_handle, hit_text_fragment);
            clear_cursor.disarm();

            auto coordinates = compute_mouse_event_coordinates(visual_viewport_position, viewport_position, *layout_node);
            page_cancelled_move = dispatch_mouse_event(PointerEventType::PointerMove, *node, resize_handle, coordinates, screen_position, UIEvents::MouseButton::Primary, buttons, modifiers).result != PointerEventDispatchResult::RunDefaultActions;
        }
    } else if (auto* document_element = document->document_element(); document_element && m_mousedown_target) {
        // NOTE: In some implementation environments, such as a browser, mousemove events can continue to fire if the
        //       user began a drag operation (e.g., a mouse button is pressed) and the pointing device has left the
        //       boundary of the user agent.
        auto coordinates = compute_mouse_event_coordinates(visual_viewport_position, viewport_position, *document->layout_node(read));
        page_cancelled_move = dispatch_mouse_event(PointerEventType::PointerMove, *document_element, {}, coordinates, screen_position, UIEvents::MouseButton::Primary, buttons, modifiers).result != PointerEventDispatchResult::RunDefaultActions;
    }

    auto result_of_move = [&](EventResult result) { return page_cancelled_move ? EventResult::Cancelled : result; };

    // NB: Dispatching an event may have disturbed the world.
    if (m_navigable->active_document() != document)
        return result_of_move(EventResult::Accepted);

    if (!is_handling_mouse_selection())
        return result_of_move(EventResult::Handled);

    document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseMove);
    if (!has_committed_root_box())
        return result_of_move(EventResult::Accepted);

    // https://w3c.github.io/uievents/#event-type-mousemove
    // NB: The event has no default action, so a page that cancels it leaves a drag going.
    DOM::RustFFI::MouseSelectionInput input {};
    input.point = visual_viewport_position;
    if (m_navigable->has_scrolling_work(HTML::ScrollingWork::HasAutoScroll))
        HTML::web_navigable_scrolling_move_auto_scroll_pointer(m_navigable->scrolling(), &input.point);
    (void)run_mouse_selection_step(*document, DOM::RustFFI::MouseSelectionStep::Extend, input);
    return result_of_move(EventResult::Handled);
}

EventResult EventHandler::handle_mouseup(CSSPixelPoint visual_viewport_position, CSSPixelPoint screen_position, u32 button, u32 buttons, u32 modifiers, Optional<RemoteInputEventTarget>* remote_target)
{
    auto middle_button_scroll = button == UIEvents::MouseButton::Middle && m_navigable->has_scrolling_work(HTML::ScrollingWork::HasMiddleButtonScroll);
    auto dragged = middle_button_scroll && m_navigable->has_scrolling_work(HTML::ScrollingWork::MiddleButtonScrollLeftDeadZone);

    ArmedScopeGuard clear_mousedown_tracking_and_stop_selection([&] {
        // NB: A release while another button stays pressed leaves the press going, whose last release ends it. A
        //     selection ends with the release of the primary button that makes it.
        if (buttons == 0)
            clear_mousedown_tracking();
        else if (button == UIEvents::MouseButton::Primary)
            m_mousedown_target_is_drag_candidate = false;
        if (buttons == 0 || button == UIEvents::MouseButton::Primary)
            stop_updating_selection();

        if (dragged)
            stop_middle_button_scroll();
    });

    if (should_ignore_device_input_event()) {
        if (m_mousedown_target_is_drag_candidate) {
            auto result = handle_drag_and_drop_event(DragEvent::Type::Drop, visual_viewport_position, screen_position, button, buttons, modifiers, {});
            if (result == EventResult::Dropped && should_ignore_device_input_event())
                result = cancel_drag_and_drop_event(visual_viewport_position, screen_position, button, buttons, modifiers);
            // NB: A release that arrives while an iteration of the operation is running ends it after that iteration,
            //     and the press goes on until then.
            if (should_ignore_device_input_event()) {
                clear_mousedown_tracking_and_stop_selection.disarm();
                return result;
            }
            m_navigable->page().cursor().request(Gfx::StandardCursor::Arrow);
            return result;
        }

        return EventResult::Dropped;
    }

    auto document = m_navigable->active_document();
    if (!document)
        return EventResult::Dropped;
    if (!document->is_fully_active())
        return EventResult::Dropped;

    auto viewport_position = visual_viewport_position;
    DOM::RustFFI::rust_dom_map_to_layout_viewport(document.ptr(), &viewport_position);
    Layout::ForcedReadScope read { *document };
    document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseUp);

    if (!has_committed_root_box())
        return EventResult::Dropped;

    if (auto result = dispatch_mouse_event_to_captured_child(read, visual_viewport_position, [&](EventHandler& child, CSSPixelPoint position) {
            return child.handle_mouseup(position, screen_position, button, buttons, modifiers, remote_target);
        });
        result.has_value())
        return *result;

    Optional<Target> target;
    Optional<Compositing::RustFFI::NodeSlotId> resize_handle;
    GC::Ptr<DOM::Node> node;
    if (auto result = target_for_mouse_position(visual_viewport_position); result.has_value()) {
        target = move(*result);
        resize_handle = target->resize_handle;
        node = target->dom_node();
    }

    auto* target_layout_node = target.has_value() ? target->layout_node(read) : nullptr;

    // NB: A nested navigable gets the release ahead of the check for a press below, as it can know of a press that this
    //     navigable never heard of: the press of a pointer that was locked in it, whose release comes once the lock
    //     ended. It drops a release without a press itself.
    if (target_layout_node && node && !next_pointer_event_is_captured()) {
        auto dispath_result = dispatch_event_to_nested_navigable(*target_layout_node, node, visual_viewport_position, remote_target, [&](EventHandler& event_handler, CSSPixelPoint position) {
            return event_handler.handle_mouseup(position, screen_position, button, buttons, modifiers, remote_target);
        });
        if (dispath_result.has_value())
            return *dispath_result;
    }

    auto click_count = m_mousedown_click_count;
    if (click_count <= 0)
        return EventResult::Dropped;

    if (!target.has_value()) {
        VERIFY(!resize_handle.has_value());

        // NB: Always fire a mouseup event if we've fired a mousedown event. Otherwise, web pages will not have a
        //     chance to end a drag that went outside the window.
        if (auto* document_element = document->document_element(); document_element && m_mousedown_target) {
            auto coordinates = compute_mouse_event_coordinates(visual_viewport_position, viewport_position, *document->layout_node(read));
            dispatch_mouse_event(PointerEventType::PointerUp, *document_element, {}, coordinates, screen_position, button, buttons, modifiers, click_count);
            return EventResult::Handled;
        }

        return EventResult::Dropped;
    }

    if (!target_layout_node)
        return EventResult::Dropped;

    if (!node)
        return EventResult::Dropped;

    // NB: Search for the first parent of the hit target that's an element.
    //
    // https://www.w3.org/TR/uievents/#event-type-click
    // The click event type MUST be dispatched on the topmost event target indicated by the pointer.
    //
    // https://www.w3.org/TR/uievents/#topmost-event-target
    // The topmost event target MUST be the element highest in the rendering order which is capable of being an
    // event target.
    Layout::Node* layout_node = nullptr;
    if (!parent_element_for_event_dispatch(*target_layout_node, node, layout_node))
        return EventResult::Dropped;

    // NB: A release of a locked pointer stays one, also if a listener ends the lock, and so does the release of a press
    //     of one.
    auto const release_is_locked = pointer_lock_target() != nullptr || m_mousedown_was_locked;
    auto coordinates = compute_mouse_event_coordinates(visual_viewport_position, viewport_position, *layout_node);
    auto dispatched_pointer_up = dispatch_mouse_event(PointerEventType::PointerUp, *node, resize_handle, coordinates, screen_position, button, buttons, modifiers, click_count);
    GC::Ptr<DOM::Node> pointer_capture_target = static_cast<DOM::Node*>(dispatched_pointer_up.pointer_capture_target);

#if defined(AK_OS_MACOS)
    // INTEROP: Blink, WebKit, and Gecko defer changing a selection clicked for a possible drag until an uncancelled
    //          mouseup. Blink and WebKit clear non-editable selections, while Gecko collapses them to a caret.
    if (m_mousedown_preserved_selection && dispatched_pointer_up.result == PointerEventDispatchResult::RunDefaultActions) {
        m_mousedown_preserved_selection = false;
        if (m_mousedown_visual_viewport_position == visual_viewport_position) {
            document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseUp);
            if (has_committed_root_box()) {
                DOM::RustFFI::MouseSelectionInput input {};
                input.point = visual_viewport_position;
                (void)run_mouse_selection_step(*document, DOM::RustFFI::MouseSelectionStep::PreservedPressReleased, input);
            }
        }
    }
#endif

    // INTEROP: Ctrl+click on macOS opens the context menu instead of clicking, even if the page shows its own menu. Blink
    //          fires no click event for it either.
    if (button == UIEvents::MouseButton::Primary && m_primary_mousedown_opened_context_menu)
        return dispatched_pointer_up.result == PointerEventDispatchResult::CancelledByPage ? EventResult::Cancelled : EventResult::Handled;

    // NB: If the middle button was used to scroll, suppress click and activation behavior.
    GC::Ptr<DOM::Node> click_target = DOM::RustFFI::rust_html_target_for_click_event(m_mousedown_target.ptr().ptr(), node.ptr(), pointer_capture_target.ptr());
    if (click_target && !middle_button_scroll) {
        // NB: Mouseup listeners may have invalidated layout. Click offsets are relative to the click target,
        //     which may differ from the mouseup target.
        document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseUp);
        if (auto* click_layout_node = click_target->layout_node(read))
            coordinates = compute_mouse_event_coordinates(visual_viewport_position, viewport_position, *click_layout_node);

        // NB: The link a click can activate is decided before its listeners run, as the click's path is.
        GC::Ptr<DOM::Element const> const link = as_if<DOM::Element>(DOM::RustFFI::rust_html_link_reached_by_click(&*click_target));

        // https://www.w3.org/TR/pointerevents3/#event-dispatch
        // Dispatch event to target following the [UIEVENTS] spec.
        if (fire_click_events(*click_target, coordinates, screen_position, button, buttons, modifiers, click_count)
            && !resize_handle.has_value() && !target->is_scrollbar) {
            // NB: Event dispatches above may have run JS that invalidated layout.
            document->update_layout(DOM::UpdateLayoutReason::EventHandlerRunActivationBehavior);

            if (button == UIEvents::MouseButton::Middle && !release_is_locked && m_navigable->page().enable_primary_paste()) {
                DOM::RustFFI::MouseSelectionInput input {};
                input.point = visual_viewport_position;
                if (run_mouse_selection_step(*document, DOM::RustFFI::MouseSelectionStep::PasteForMiddleClick, input).answer) {
                    m_navigable->page().client().page_did_request_primary_paste();
                    return EventResult::Handled;
                }
            }

            // FIXME: Currently cannot spawn a new top-level browsing context for new tab operations, because the
            //        new top-level browsing context would be in another process. To fix this, there needs to be
            //        some way to be able to communicate with browsing contexts in remote WebContent processes, and
            //        then step 8 of this algorithm needs to be implemented in LocalNavigable::choose_a_navigable:
            //        https://html.spec.whatwg.org/multipage/document-sequences.html#the-rules-for-choosing-a-navigable
            if (link)
                run_activation_behavior(*link, button, modifiers);
        }
    }

    if (dispatched_pointer_up.result == PointerEventDispatchResult::CancelledByPage)
        return EventResult::Cancelled;
    return EventResult::Handled;
}

static GC::Ptr<HTML::LocalNavigable> local_navigable_with_compositor_context(Page& page, Web::CompositorContextId context_id)
{
    for (auto& navigable : HTML::all_local_navigables()) {
        if (&navigable.page() == &page && navigable.has_compositor_context() && navigable.compositor_context().id() == context_id)
            return navigable;
    }
    return {};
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
    if (m_last_known_mouse_visual_viewport_position.has_value())
        record_last_known_mouse_position(visual_viewport_position, screen_position, buttons, modifiers);

    if (should_ignore_device_input_event())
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
    //     a box of its own gets them by way of the box under the pointer, see dispatch_wheel_event().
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
        dispatch_result = dispatch_wheel_event(read, *wheel_event_target_layout_node, visual_viewport_position, screen_position, button, buttons, modifiers, wheel_delta_x, wheel_delta_y, wheel_tick_120ths_x, wheel_tick_120ths_y, !async_scroll_performed_default_action);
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

EventResult EventHandler::dispatch_wheel_event(Layout::BegunRead const& read, Layout::Node& hit_layout_node, CSSPixelPoint visual_viewport_position, CSSPixelPoint screen_position, u32 button, u32 buttons, u32 modifiers, double wheel_delta_x, double wheel_delta_y, double wheel_tick_120ths_x, double wheel_tick_120ths_y, bool is_cancelable)
{
    auto document = m_navigable->active_document();
    if (!document || !document->is_fully_active())
        return EventResult::Dropped;

    GC::Ptr<DOM::Node> node = Painting::node_identity_of(Layout::RustFFI::layout_paintable_event_dispatch_target(
                                                             hit_layout_node.document_host(), &read, Painting::committed_row_slot(hit_layout_node)))
                                  .resolve(*document);
    if (!node)
        return EventResult::Dropped;

    // NB: Search for the first parent of the hit target that's an element.
    Layout::Node* layout_node = nullptr;
    if (!parent_element_for_event_dispatch(hit_layout_node, node, layout_node))
        return EventResult::Dropped;

    // NB: The pointer-lock target gets the wheel events of a locked pointer, also when it has no box that the event
    //     could be aimed at, see handle_mousewheel().
    if (auto pointer_lock_target = this->pointer_lock_target())
        node = pointer_lock_target;

    auto viewport_position = visual_viewport_position;
    DOM::RustFFI::rust_dom_map_to_layout_viewport(document.ptr(), &viewport_position);
    auto page_offset = compute_mouse_event_page_offset(viewport_position);
    auto const* offset_layout_node = Painting::has_committed_box(*layout_node) ? layout_node : &hit_layout_node;
    auto offset = Painting::mouse_event_offset(*offset_layout_node, viewport_position);
    UIEvents::PlatformPointerInput input { screen_position, page_offset, viewport_position, offset, {}, button, buttons, modifiers };
    auto* event = web_ui_events_create_platform_wheel_event(m_navigable->active_window_proxy().ptr(), UIEvents::EventNames::wheel.raw_identity(), input, wheel_delta_x, wheel_delta_y, wheel_tick_120ths_x, wheel_tick_120ths_y, is_cancelable, time_stamp_for(*node));
    return node->dispatch_event(*event) ? EventResult::Accepted : EventResult::Cancelled;
}

EventResult EventHandler::dispatch_synthetic_pinch_wheel_event(CSSPixelPoint visual_viewport_position, CSSPixelPoint screen_position, u32 modifiers, double wheel_delta_y, bool is_cancelable, Optional<RemoteInputEventTarget>* remote_target)
{
    auto document = m_navigable->active_document();
    if (!document || !document->is_fully_active())
        return EventResult::Dropped;

    Layout::ForcedReadScope read { *document };
    document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseWheel);

    if (!has_committed_root_box())
        return EventResult::Dropped;

    auto target = target_for_mouse_position(visual_viewport_position);
    if (!target.has_value())
        return EventResult::Dropped;

    auto* target_layout_node = target->layout_node(read);
    auto target_dom_node = target->dom_node();
    if (!target_layout_node || !target_dom_node)
        return EventResult::Dropped;

    if (auto result = dispatch_event_to_nested_navigable(*target_layout_node, target_dom_node, visual_viewport_position, remote_target, [screen_position, modifiers, wheel_delta_y, is_cancelable, remote_target](EventHandler& event_handler, CSSPixelPoint position) -> EventResult {
            return event_handler.dispatch_synthetic_pinch_wheel_event(position, screen_position, modifiers, wheel_delta_y, is_cancelable, remote_target);
        });
        result.has_value()) {
        // A wheel event belongs to the nested document's event path. It does not bubble through the iframe element
        // into this document, and an uncanceled child event must not give the parent another chance to cancel it.
        return result.value();
    }

    modifiers |= UIEvents::KeyModifier::Mod_Ctrl;
    return dispatch_wheel_event(read, *target_layout_node, visual_viewport_position, screen_position, UIEvents::MouseButton::None, UIEvents::MouseButton::None, modifiers, 0, wheel_delta_y, 0, Web::wheel_tick_120ths_from_pixel_delta(wheel_delta_y, Web::WheelDeltaPrecision::Precise), is_cancelable);
}

EventResult EventHandler::handle_mouseleave()
{
    if (should_ignore_device_input_event()) {
        if (m_mousedown_target_is_drag_candidate)
            return cancel_drag_and_drop_event(m_last_known_mouse_visual_viewport_position.value_or({}), m_last_known_mouse_screen_position, UIEvents::MouseButton::Primary, UIEvents::MouseButton::Primary, 0);

        return EventResult::Dropped;
    }

    if (!m_navigable->active_document())
        return EventResult::Dropped;
    if (!m_navigable->active_document()->is_fully_active())
        return EventResult::Dropped;

    Layout::ForcedReadScope read { *m_navigable->active_document() };
    m_navigable->active_document()->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseMove);

    if (!has_committed_root_box())
        return EventResult::Dropped;

    update_cursor(read, nullptr, nullptr, nullptr, {});
    m_last_known_mouse_visual_viewport_position.clear();
    update_nested_navigable_under_pointer(nullptr);

    if (!m_mousedown_target)
        web_page_pointers_track_mouse(pointers(), mouse_context(), nullptr, nullptr);

    return EventResult::Handled;
}

// https://w3c.github.io/pointerevents/#dfn-suppress-a-pointer-event-stream
EventResult EventHandler::handle_mousecancel()
{
    if (should_ignore_device_input_event()) {
        if (m_mousedown_target_is_drag_candidate)
            return cancel_drag_and_drop_event(m_last_known_mouse_visual_viewport_position.value_or({}), m_last_known_mouse_screen_position, UIEvents::MouseButton::Primary, UIEvents::MouseButton::Primary, 0);

        return EventResult::Dropped;
    }

    ScopeGuard clear_mousedown_tracking_and_stop_selection([&] {
        clear_mousedown_tracking();
        stop_updating_selection();
    });

    auto document = m_navigable->active_document();
    if (!document)
        return EventResult::Dropped;
    if (!document->is_fully_active())
        return EventResult::Dropped;

    Layout::ForcedReadScope read { *document };
    document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseCancel);

    if (!has_committed_root_box())
        return EventResult::Dropped;

    // NB: The browser cancels the pointer that presses, so there is a stream to suppress only while a press lasts, which is
    //     released as this returns.
    GC::Ptr<DOM::Node> mousedown_target = m_mousedown_target.ptr();
    if (!mousedown_target || !web_page_pointers_cancel_mouse(pointers(), mouse_context(), mousedown_target.ptr()))
        return EventResult::Dropped;
    return EventResult::Handled;
}

// The nested navigable the pointer was over last hears that it left, as the pointer moves elsewhere: its document
// hovers nothing more, and fires the boundary events of that.
void EventHandler::update_nested_navigable_under_pointer(GC::Ptr<HTML::Navigable> navigable)
{
    GC::Ptr<HTML::Navigable> previous = m_nested_navigable_under_pointer.ptr();
    m_nested_navigable_under_pointer = navigable;
    if (!previous || previous == navigable || previous->has_been_destroyed())
        return;
    if (auto* local = as_if<HTML::LocalNavigable>(*previous)) {
        (void)dispatch_to_local_child(*local, [](EventHandler& handler) {
            return handler.handle_mouseleave();
        });
    } else {
        m_navigable->page().client().forward_hover_to_remote_navigable(previous->id(), {}, {}, 0, 0);
    }
}

void EventHandler::update_hover_from_embedder(Optional<CSSPixelPoint> position, CSSPixelPoint screen_position, unsigned buttons, unsigned modifiers)
{
    if (!position.has_value()) {
        (void)handle_mouseleave();
        return;
    }
    record_last_known_mouse_position(*position, screen_position, buttons, modifiers);
    note_hover_may_be_stale();
}

void EventHandler::did_change_browser_zoom(double previous_device_pixels_per_css_pixel)
{
    auto rescale = [&](CSSPixelPoint position) {
        auto device_position = (position.to_type<double>() * previous_device_pixels_per_css_pixel).to_rounded<DevicePixels>();
        return m_navigable->page().device_to_css_point(device_position);
    };
    if (m_pointers)
        web_page_pointers_did_change_browser_zoom(*m_pointers, previous_device_pixels_per_css_pixel, m_navigable->page().client().device_pixels_per_css_pixel());
    m_last_known_mouse_screen_position = rescale(m_last_known_mouse_screen_position);

    if (!m_navigable->is_top_level_traversable()) {
        m_last_known_mouse_visual_viewport_position.clear();
        return;
    }
    if (!m_last_known_mouse_visual_viewport_position.has_value())
        return;
    m_last_known_mouse_visual_viewport_position = rescale(*m_last_known_mouse_visual_viewport_position);
    note_hover_may_be_stale();
}

void EventHandler::update_hover_at_last_known_mouse_position(Optional<i64> visual_animation_sample_time_nanoseconds)
{
    if (!m_last_known_mouse_visual_viewport_position.has_value())
        return;
    // NB: While the mouse pointer is captured, its boundary events and hover follow the capture target rather than
    //     what is under the pointer. A press keeps them where it began, also when it began in a nested document.
    if (mouse_press_began_in_subtree() || mouse_hover_state().is_captured)
        return;

    update_hover_after_scroll(HoverUpdateCause::PointerRests, *m_last_known_mouse_visual_viewport_position, m_last_known_mouse_screen_position, UIEvents::MouseButton::None, m_last_known_mouse_buttons, m_last_known_mouse_modifiers, {}, visual_animation_sample_time_nanoseconds);
}

// AD-HOC: `hover_target`, where given, is the element the render clock's lane hovered at the position, which the screen
//         shows: the hover goes to it, where a hit test of the host's layout, which has not moved with the lane's
//         hover, could find another.
void EventHandler::update_hover_at(CSSPixelPoint visual_viewport_position, GC::Ptr<DOM::Node> hover_target)
{
    auto hover_state = mouse_hover_state();
    if (!hover_state.follows_mouse)
        return;
    // https://w3c.github.io/pointerevents/#pointer-capture
    // NB: While the mouse pointer is captured, its boundary events and hover follow the capture target rather than
    //     what is under the pointer.
    if (hover_state.is_captured)
        return;
    // NB: A press that began in a nested document keeps the mouse events there until it ends, so this document's hover
    //     waits for it to end too.
    if (!m_mousedown_target && mouse_press_began_in_subtree())
        return;
    // NB: The compositor can report the position we already handled. With no target from a lane to honor,
    //     let the usual check for a stationary pointer follow the next layout.
    if (!hover_target && !m_mousedown_target && m_last_known_mouse_visual_viewport_position == visual_viewport_position) {
        note_hover_may_be_stale();
        return;
    }
    // The pointer is where the compositor saw it last, which is as far from where the host last heard of it on screen.
    auto screen_position = visual_viewport_position;
    if (m_last_known_mouse_visual_viewport_position.has_value())
        screen_position = m_last_known_mouse_screen_position + (visual_viewport_position - *m_last_known_mouse_visual_viewport_position);
    record_last_known_mouse_position(visual_viewport_position, screen_position, m_last_known_mouse_buttons, m_last_known_mouse_modifiers);
    // A hit test of the host's own finds what the screen shows where it samples the compositor's animations at the
    // frame time the compositor reported last. The hover the pointer rests on clears the time as it reads it.
    Optional<i64> visual_animation_sample_time_nanoseconds;
    if (!hover_target)
        visual_animation_sample_time_nanoseconds = m_visual_animation_sample_time_nanoseconds;
    update_hover_after_scroll(HoverUpdateCause::PointerMoved, visual_viewport_position, screen_position, UIEvents::MouseButton::None, m_last_known_mouse_buttons, m_last_known_mouse_modifiers, hover_target, visual_animation_sample_time_nanoseconds);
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
    if (!m_last_known_mouse_visual_viewport_position.has_value())
        return;
    m_hover_may_be_stale = true;
    HTML::main_thread_event_loop().note_hover_may_be_stale(*m_navigable);
}

void EventHandler::note_animated_content_moved_under_pointer(i64 frame_time_nanoseconds)
{
    note_hover_may_be_stale();
    if (m_hover_may_be_stale)
        m_visual_animation_sample_time_nanoseconds = frame_time_nanoseconds;
}

bool EventHandler::update_hover_where_the_pointer_rests(HTML::HoverUpdatePoint hover_update_point)
{
    if (!m_hover_may_be_stale)
        return false;
    // https://w3c.github.io/pointerlock/#dfn-pointer-lock-state
    // There will be no dispatching of events that require the concept of a mouse cursor: namely, mouseenter,
    // mouseleave, mouseover, mouseout, drag, and drop.
    // NB: Nor does a cursor or a hovered link follow what moves under a locked pointer. The hover catches up once the
    //     lock ends, see Page::did_unlock_pointer().
    if (PointerLock::pointer_lock_target(m_navigable->page())) {
        m_hover_may_be_stale = false;
        m_visual_animation_sample_time_nanoseconds.clear();
        return false;
    }
    auto document = m_navigable->active_document();
    if (!document || !m_last_known_mouse_visual_viewport_position.has_value()) {
        m_hover_may_be_stale = false;
        return false;
    }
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
    m_hover_may_be_stale = false;
    auto visual_animation_sample_time_nanoseconds = m_visual_animation_sample_time_nanoseconds;
    m_visual_animation_sample_time_nanoseconds.clear();
    if (should_ignore_device_input_event() || !document->is_fully_active() || !has_committed_root_box())
        return false;
    // The hover moves where another node is under the pointer. Where the same node is, only its cursor may have
    // changed, which is shown without the boundary events and the style work of a hover.
    auto target = target_for_mouse_position(*m_last_known_mouse_visual_viewport_position, visual_animation_sample_time_nanoseconds);
    auto node = target.has_value() ? target->dom_node() : nullptr;
    auto* target_layout_node = target.has_value() ? target->layout_node(read) : nullptr;
    if (!m_nested_navigable_under_pointer && node && target_layout_node && !Painting::is_navigable_container_viewport_paintable(*target_layout_node)) {
        bool const hit_node_is_hovered = node.ptr() == document->hovered_node();
        Layout::Node* layout_node = nullptr;
        bool const events_go_to_an_element = parent_element_for_event_dispatch(*target_layout_node, node, layout_node);
        // NB: Removing and reinserting a hovered node clears the pointer's boundary targets. The pointer
        //     has to enter it again even if the same node is still hovered.
        auto hover_state = mouse_hover_state();
        if (hit_node_is_hovered && !hover_state.left_a_removed_node) {
            if (events_go_to_an_element)
                update_cursor(read, target_layout_node, *node, layout_node, target->resize_handle, target->is_text_fragment);
            return false;
        }
        bool const full_update_would_hit_test_and_find_what_the_mouse_hovers_again = events_go_to_an_element
            && hover_state.follows_mouse
            && !hover_state.left_a_removed_node
            && m_pointers && web_page_pointers_mouse_is_over(*m_pointers, *node)
            && !m_mousedown_target;
        if (full_update_would_hit_test_and_find_what_the_mouse_hovers_again) {
            if (!m_navigable->has_scrolling_work(HTML::ScrollingWork::HasUserScrollInFlight) || !HTML::web_navigable_scrolling_leave_hover_update_to_end_of_user_scroll(m_navigable->scrolling())) {
                update_cursor(read, target_layout_node, *node, layout_node, target->resize_handle, target->is_text_fragment);
                // NB: The mouse does not move, so this only tells the client of the link under it.
                web_page_pointers_track_mouse(*m_pointers, mouse_context(), node.ptr(), nullptr);
            }
            return false;
        }
    }
    update_hover_at_last_known_mouse_position(visual_animation_sample_time_nanoseconds);
    return false;
}

void EventHandler::update_hover_after_scroll(HoverUpdateCause cause, CSSPixelPoint visual_viewport_position, CSSPixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers, GC::Ptr<DOM::Node> hover_target, Optional<i64> visual_animation_sample_time_nanoseconds)
{
    if (!mouse_hover_state().follows_mouse)
        return;
    if (should_ignore_device_input_event())
        return;
    // https://w3c.github.io/pointerlock/#dfn-pointer-lock-state
    // There will be no dispatching of events that require the concept of a mouse cursor: namely, mouseenter,
    // mouseleave, mouseover, mouseout, drag, and drop.
    if (PointerLock::pointer_lock_target(m_navigable->page()))
        return;
    // NB: A pointer at rest waits for a scroll of the user's to stop moving, here or in the frame the update reached.
    //     The update then starts from this position, of which a nested navigable hears nothing else.
    if (cause == HoverUpdateCause::PointerRests && m_navigable->has_scrolling_work(HTML::ScrollingWork::HasUserScrollInFlight) && HTML::web_navigable_scrolling_leave_hover_update_to_end_of_user_scroll(m_navigable->scrolling())) {
        record_last_known_mouse_position(visual_viewport_position, screen_position, buttons, modifiers);
        return;
    }

    auto document = m_navigable->active_document();
    if (!document || !document->is_fully_active())
        return;

    auto viewport_position = visual_viewport_position;
    DOM::RustFFI::rust_dom_map_to_layout_viewport(document.ptr(), &viewport_position);
    Layout::ForcedReadScope read { *document };
    document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseMove);

    if (!has_committed_root_box())
        return;

    // A hover target of a lane's keeps the hover in this document, where it may be the element of the nested navigable
    // the pointer is over.
    auto hover_target_nested_navigable = [&]() -> GC::Ptr<HTML::Navigable> {
        auto* layout_node = hover_target ? hover_target->unsafe_layout_node(read) : nullptr;
        return layout_node ? nested_navigable_at(*layout_node, hover_target) : nullptr;
    };

    // The nested navigable the pointer leaves hears of it before anything here does, as its events may disturb the
    // world: the hover is hit tested here after them.
    if (m_nested_navigable_under_pointer) {
        auto nested_navigable = [&]() -> GC::Ptr<HTML::Navigable> {
            if (hover_target)
                return hover_target_nested_navigable();
            auto hit = target_for_mouse_position(visual_viewport_position, visual_animation_sample_time_nanoseconds);
            auto* layout_node = hit.has_value() ? hit->layout_node(read) : nullptr;
            return layout_node ? nested_navigable_at(*layout_node, hit->dom_node()) : nullptr;
        }();
        if (nested_navigable != m_nested_navigable_under_pointer.ptr()) {
            update_nested_navigable_under_pointer(nullptr);
            if (m_navigable->active_document() != document || !document->is_fully_active())
                return;
            document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseMove);
            if (!has_committed_root_box())
                return;
        }
    }

    Optional<Target> target;
    Optional<Compositing::RustFFI::NodeSlotId> resize_handle;
    GC::Ptr<DOM::Node> node;
    bool hit_text_fragment = false;
    if (auto result = target_for_mouse_position(visual_viewport_position, visual_animation_sample_time_nanoseconds); result.has_value()) {
        target = move(*result);
        resize_handle = target->resize_handle;
        node = target->dom_node();
        hit_text_fragment = target->is_text_fragment;
    }

    ArmedScopeGuard clear_hover = [&] {
        update_cursor(read, nullptr, nullptr, nullptr, {});
        web_page_pointers_track_mouse(pointers(), mouse_context(), nullptr, nullptr);
    };

    if (!target.has_value())
        return;

    if (!node)
        return;

    auto* target_layout_node = target->layout_node(read);
    if (hover_target && hover_target != node) {
        if (auto* hover_target_layout_node = hover_target->unsafe_layout_node(read)) {
            node = hover_target;
            target_layout_node = hover_target_layout_node;
            resize_handle = {};
            hit_text_fragment = false;
        }
    }
    if (!target_layout_node)
        return;

    if (!hover_target) {
        auto nested_navigable = nested_navigable_at(*target_layout_node, node);
        Optional<RemoteInputEventTarget> remote_target;
        auto dispatch_result = dispatch_event_to_nested_navigable(*target_layout_node, node, visual_viewport_position, &remote_target, [&](EventHandler& event_handler, CSSPixelPoint position) {
            event_handler.record_last_known_mouse_position(position, screen_position, buttons, modifiers);
            event_handler.update_hover_after_scroll(cause, position, screen_position, button, buttons, modifiers);
            return EventResult::Handled;
        });
        if (dispatch_result.has_value()) {
            if (remote_target.has_value() && cause == HoverUpdateCause::PointerRests)
                m_navigable->page().client().forward_hover_to_remote_navigable(remote_target->navigable_id, remote_target->position, screen_position, buttons, modifiers);
            update_nested_navigable_under_pointer(nested_navigable);
            clear_hover.disarm();
            return;
        }
    }
    // NB: The nested navigable the pointer left heard of it before the hit test.
    m_nested_navigable_under_pointer = hover_target ? hover_target_nested_navigable() : nullptr;

    Layout::Node* layout_node = nullptr;
    if (!parent_element_for_event_dispatch(*target_layout_node, node, layout_node))
        return;

    update_cursor(read, target_layout_node, *node, layout_node, resize_handle, hit_text_fragment);

    auto coordinates = compute_mouse_event_coordinates(visual_viewport_position, viewport_position, *layout_node);
    auto input = coordinates.platform_input(screen_position, button, buttons, modifiers);
    web_page_pointers_track_mouse(pointers(), mouse_context(), node.ptr(), &input);
    clear_hover.disarm();
}

GC::Ptr<DOM::Node> EventHandler::scroll_target_for_key_input() const
{
    auto document = m_navigable->active_document();
    if (!document)
        return nullptr;
    if (auto focused_area = document->focused_area())
        return focused_area;
    // Clicking a non-focusable scroll container still makes it the target of subsequent scroll keys.
    auto last_mousedown_target = m_last_mousedown_target.ptr();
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

static EventResult from_rust(DOM::RustFFI::EventResult result)
{
    return static_cast<EventResult>(to_underlying(result));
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

    if (should_ignore_device_input_event() && m_mousedown_target_is_drag_candidate && key == UIEvents::KeyCode::Key_Escape)
        return cancel_drag_and_drop_event(m_last_known_mouse_visual_viewport_position.value_or({}), m_last_known_mouse_screen_position, UIEvents::MouseButton::Primary, m_last_known_mouse_buttons, modifiers);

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
    if (!m_navigable->active_document())
        return EventResult::Dropped;
    if (!m_navigable->active_document()->is_fully_active())
        return EventResult::Dropped;

    auto& document = *m_navigable->active_document();
    auto viewport_position = visual_viewport_position;
    DOM::RustFFI::rust_dom_map_to_layout_viewport(&document, &viewport_position);

    Layout::ForcedReadScope read { document };
    document.update_layout(DOM::UpdateLayoutReason::EventHandlerHandleDragAndDrop);

    if (!has_committed_root_box())
        return EventResult::Dropped;

    Optional<Target> target;
    GC::Ptr<DOM::Node> node;
    if (auto result = target_for_mouse_position(visual_viewport_position); result.has_value()) {
        target = move(*result);
        node = target->dom_node();
    } else {
        return EventResult::Dropped;
    }

    if (!node)
        return EventResult::Dropped;

    auto* target_layout_node = target->layout_node(read);
    if (!target_layout_node)
        return EventResult::Dropped;

    // NB: A drag starts from the press in this document, even when the pointer has since moved over a nested navigable.
    //     A drag that enters from outside the page has no press here, and starts where it enters.
    auto drag_starts_from_press_here = type == DragEvent::Type::DragStart && m_mousedown_target;
    if (!m_drag_and_drop_operation && !drag_starts_from_press_here) {
        auto dispath_result = dispatch_event_to_nested_navigable(*target_layout_node, node, visual_viewport_position, nullptr, [&](EventHandler& event_handler, CSSPixelPoint position) {
            return event_handler.handle_drag_and_drop_event(type, position, screen_position, button, buttons, modifiers, move(files));
        });
        if (dispath_result.has_value())
            return *dispath_result;
    }

    auto page_offset = compute_mouse_event_page_offset(viewport_position);
    auto offset = Painting::mouse_event_offset(*target_layout_node, viewport_position);
    DragAndDropInput input {
        .pointer = { screen_position, page_offset, viewport_position, offset, {}, button, buttons, modifiers },
        .input_event_id = m_handling_input_event_id,
    };

    auto was_dragging = should_ignore_device_input_event();
    ScopeGuard update_keyboard_routing = [&] {
        if (was_dragging != should_ignore_device_input_event())
            document.page().invalidate_compositor_keyboard_scroll_state_for_document(document);
    };
    // NB: Input that arrives while an iteration of the operation is running is skipped, or deferred until after it, and
    //     changes nothing here.
    auto result_of_iteration = [&](DragAndDropResult result) {
        switch (result) {
        case DragAndDropResult::Handled:
        case DragAndDropResult::Skipped:
            return EventResult::Handled;
        case DragAndDropResult::Cancelled:
            m_drag_and_drop_operation = nullptr;
            return EventResult::Cancelled;
        case DragAndDropResult::Ended:
            // NB: An end that arrived while the iteration was running ended the operation after it, which finishes here
            //     as that end would have finished.
            m_drag_and_drop_operation = nullptr;
            m_navigable->page().cursor().request(Gfx::StandardCursor::Arrow);
            clear_mousedown_tracking();
            stop_updating_selection();
            return EventResult::Cancelled;
        }
        VERIFY_NOT_REACHED();
    };
    auto operation = m_drag_and_drop_operation;
    if (type == DragEvent::Type::DragStart) {
        // NB: A drag that starts while another one goes on would replace it.
        if (operation)
            return EventResult::Dropped;
        auto drag_origin = m_mousedown_visual_viewport_position.value_or(visual_viewport_position);
        DOM::RustFFI::rust_dom_map_to_layout_viewport(&document, &drag_origin);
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
        GC::Ptr<GC::ForeignCell> started_operation = web_html_start_drag_and_drop(document, m_mousedown_target.ptr().ptr(), drag_origin.x().to_double(), drag_origin.y().to_double(), dragged_files.data(), dragged_files.size());
        if (!started_operation)
            return EventResult::Cancelled;
        // NB: The operation is the event handler's while the dragstart event is dispatched, so that the input that
        //     arrives meanwhile goes to it.
        m_drag_and_drop_operation = started_operation;
        return result_of_iteration(web_html_fire_drag_start(*started_operation, document, input));
    }
    if (!operation)
        return EventResult::Cancelled;
    if (type == DragEvent::Type::DragMove)
        return result_of_iteration(web_html_continue_drag_and_drop(*operation, document, *node, input));
    auto result = web_html_end_drag_and_drop(*operation, document, type == DragEvent::Type::Drop, input);
    if (result == DragAndDropResult::Skipped)
        return EventResult::Handled;
    m_drag_and_drop_operation = nullptr;
    return result == DragAndDropResult::Handled ? EventResult::Handled : EventResult::Cancelled;
}

EventResult EventHandler::cancel_drag_and_drop_event(CSSPixelPoint visual_viewport_position, CSSPixelPoint screen_position, u32 button, u32 buttons, u32 modifiers)
{
    auto document = m_navigable->active_document();
    if (!document)
        return EventResult::Dropped;
    if (!document->is_fully_active())
        return EventResult::Dropped;

    auto viewport_position = visual_viewport_position;
    DOM::RustFFI::rust_dom_map_to_layout_viewport(document.ptr(), &viewport_position);
    auto page_offset = compute_mouse_event_page_offset(viewport_position);
    auto was_dragging = should_ignore_device_input_event();
    auto result = EventResult::Cancelled;
    if (auto operation = m_drag_and_drop_operation) {
        DragAndDropInput input {
            .pointer = { screen_position, page_offset, viewport_position, {}, {}, button, buttons, modifiers },
            .input_event_id = m_handling_input_event_id,
        };
        auto drag_and_drop_result = web_html_end_drag_and_drop(*operation, *document, false, input);
        // NB: A cancelation that arrives while an iteration of the operation is running ends it after that iteration,
        //     and changes nothing here.
        if (drag_and_drop_result == DragAndDropResult::Skipped)
            return EventResult::Handled;
        if (drag_and_drop_result == DragAndDropResult::Handled)
            result = EventResult::Handled;
        m_drag_and_drop_operation = nullptr;
    }
    if (was_dragging != should_ignore_device_input_event())
        document->page().invalidate_compositor_keyboard_scroll_state_for_document(*document);
    m_navigable->page().cursor().request(Gfx::StandardCursor::Arrow);
    clear_mousedown_tracking();
    stop_updating_selection();
    return result;
}

bool EventHandler::should_ignore_device_input_event() const
{
    // From the moment that the user agent is to initiate the drag-and-drop operation, until the end of the drag-and-drop
    // operation, device input events (e.g. mouse and keyboard events) must be suppressed.
    return m_drag_and_drop_operation != nullptr;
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
        if (dispatch_synthetic_pinch_wheel_event(point, point, event.modifiers, wheel_delta_y, !event.async_zoom_performed_default_action, remote_target) == EventResult::Cancelled)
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
    DOM::RustFFI::MouseSelectionInput input {};
    if (HTML::web_navigable_scrolling_run_auto_scrolls(m_navigable->scrolling(), frame_timestamp, is_handling_mouse_selection(), &input.point))
        (void)run_mouse_selection_step(*m_navigable->active_document(), DOM::RustFFI::MouseSelectionStep::Extend, input);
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

// https://html.spec.whatwg.org/multipage/interaction.html#sequential-focus-navigation
bool EventHandler::fire_click_events(GC::Ref<DOM::Node> node, MouseEventCoordinates const& coordinates, CSSPixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers, int click_count)
{
    return web_ui_events_fire_click_events(*node, coordinates.platform_input(screen_position, button, buttons, modifiers, click_count));
}

MouseEventCoordinates EventHandler::compute_mouse_event_coordinates(CSSPixelPoint visual_viewport_position, CSSPixelPoint viewport_position, Layout::Node const& layout_node) const
{
    auto page_offset = compute_mouse_event_page_offset(viewport_position);
    auto offset = Painting::mouse_event_offset(layout_node, viewport_position);
    return { page_offset, visual_viewport_position, viewport_position, offset };
}

CSSPixelPoint EventHandler::compute_mouse_event_page_offset(CSSPixelPoint event_client_offset) const
{
    // https://w3c.github.io/csswg-drafts/cssom-view/#dom-mouseevent-pagex
    // FIXME: 1. If the event’s dispatch flag is set, return the horizontal coordinate of the position where the event occurred
    //           relative to the origin of the initial containing block and terminate these steps.

    // 2. Let offset be the value of the scrollX attribute of the event’s associated Window object, if there is one, or zero otherwise.
    auto scroll_offset = m_navigable->active_document()->navigable()->viewport_scroll_offset();

    // 3. Return the sum of offset and the value of the event’s clientX attribute.
    return event_client_offset.translated(scroll_offset);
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

Optional<EventHandler::Target> EventHandler::target_for_mouse_position(CSSPixelPoint position, Optional<i64> visual_animation_sample_time_nanoseconds)
{
    auto document = m_navigable->active_document();
    if (!document)
        return {};
    Layout::ForcedReadScope read { *document };

    if (auto result = document->hit_test(read, position, visual_animation_sample_time_nanoseconds); result.has_value()) {
        return Target {
            .hit_node = result->hit_node,
            .arena = result->arena,
            .resize_handle = result->resize_handle,
            .is_scrollbar = result->is_scrollbar,
            .node = result->node,
            .index_in_node = result->index_in_node,
            .is_text_fragment = result->is_text_fragment,
        };
    }
    return {};
}

GC::Ptr<DOM::Node> EventHandler::target_node_for_mouse_position(CSSPixelPoint position)
{
    // NB: A hit test records the document again where its display list isn't current, and recording reads layout, so
    //     bring layout up to date first, as the mouse handlers do.
    if (auto document = m_navigable->active_document()) {
        document->update_layout(DOM::UpdateLayoutReason::EventHandlerTargetNodeAtPosition);
        if (!has_committed_root_box())
            return {};
    }

    auto target = target_for_mouse_position(position);
    if (!target.has_value())
        return {};

    auto node = target->dom_node();

    // Over a same-process nested navigable, the node is the one under the position in its content. Content that another
    // process hosts isn't here, so its container stays the node.
    auto document = m_navigable->active_document();
    if (!document)
        return node;
    Layout::ForcedReadScope read { *document };
    if (auto* layout_node = target->layout_node(read)) {
        if (auto nested_navigable = local_nested_navigable_at(*layout_node, node)) {
            auto nested_position = Painting::point_to_local(*layout_node, position, Layout::RustFFI::ViewportSpace::VisualViewport) - Painting::absolute_rect(*layout_node).location();
            if (auto nested_node = nested_navigable->event_handler().target_node_for_mouse_position(nested_position))
                return nested_node;
        }
    }

    return node;
}

void EventHandler::run_mousedown_default_actions(Layout::BegunRead const& read, DOM::Document& document, DOM::Node& pressed_node, CSSPixelPoint visual_viewport_position, CSSPixelPoint screen_position, unsigned button, unsigned modifiers, int click_count, bool press_is_locked)
{
    // NB: A press of a locked pointer scrolls, focuses and selects nothing, as it is not a press of what is under where
    //     the pointer was locked.
    if (press_is_locked)
        return;

    if (button == UIEvents::MouseButton::Middle) {
        if (!m_navigable->page().enable_autoscroll())
            return;

        auto hit = document.hit_test(read, visual_viewport_position);
        if (!hit.has_value())
            return;

        if (auto hit_node = hit->dom_node(); hit_node && !DOM::RustFFI::rust_html_press_target_query(hit_node, DOM::RustFFI::PressTargetQuery::MiddlePressMayScroll))
            return;

        if (auto* hit_layout_node = hit->layout_node(read)) {
            if (HTML::web_navigable_scrolling_start_middle_button_scroll(m_navigable->scrolling(), document, Painting::committed_row_slot(*hit_layout_node).index, &visual_viewport_position, &screen_position))
                m_navigable->page().set_middle_button_scrolling_navigable({}, m_navigable);
        }

        return;
    }

    if (button != UIEvents::MouseButton::Primary)
        return;
#if defined(AK_OS_MACOS)
    if (modifiers & UIEvents::KeyModifier::Mod_Ctrl)
        return;
#endif

    DOM::RustFFI::MouseSelectionInput input {};
    input.point = visual_viewport_position;
    input.click_count = click_count;
    input.modifiers = modifiers;
    input.pressed_node = &pressed_node;
    input.press_is_drag_candidate = m_mousedown_target_is_drag_candidate;
    [[maybe_unused]] auto outcome = run_mouse_selection_step(document, DOM::RustFFI::MouseSelectionStep::Press, input);
#if defined(AK_OS_MACOS)
    if (outcome.preserved)
        m_mousedown_preserved_selection = true;
#endif
}

DOM::RustFFI::MouseSelectionOutcome EventHandler::run_mouse_selection_step(DOM::Document& document, DOM::RustFFI::MouseSelectionStep step, DOM::RustFFI::MouseSelectionInput const& input)
{
    DOM::RustFFI::MouseSelectionOutcome outcome {};
    DOM::RustFFI::rust_html_mouse_selection_step(&m_mouse_selection, &document, step, &input, &outcome);
    if (outcome.stopped && m_navigable->has_scrolling_work(HTML::ScrollingWork::HasAutoScroll))
        HTML::web_navigable_scrolling_tear_down(m_navigable->scrolling(), HTML::ScrollingTeardown::AutoScroll);
    if (outcome.caret_paintable.index != Compositing::RustFFI::INVALID_NODE_SLOT_INDEX)
        HTML::web_navigable_scrolling_start_auto_scroll(m_navigable->scrolling(), document, outcome.caret_paintable.index);
    return outcome;
}

GC::Ptr<DOM::Range> EventHandler::dictionary_lookup_range_at(CSSPixelPoint visual_viewport_position)
{
    auto document = m_navigable->active_document();
    if (!document)
        return {};

    Layout::ForcedReadScope read { *document };
    document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseDown);
    if (!has_committed_root_box())
        return {};

    auto result = target_for_mouse_position(visual_viewport_position);
    if (!result.has_value())
        return {};

    auto* target_layout_node = result->layout_node(read);
    if (!target_layout_node)
        return {};

    if (auto nested = nested_navigable_at(*target_layout_node, result->dom_node())) {
        auto* local = as_if<HTML::LocalNavigable>(*nested);
        if (!local)
            return {};
        auto position = Painting::point_to_local(*target_layout_node, visual_viewport_position, Layout::RustFFI::ViewportSpace::VisualViewport) - Painting::absolute_rect(*target_layout_node).location();
        return local->event_handler().dictionary_lookup_range_at(position);
    }

    if (auto hit_node = result->dom_node(); hit_node && !DOM::RustFFI::rust_html_press_target_query(hit_node.ptr(), DOM::RustFFI::PressTargetQuery::HasWordsToLookUp))
        return {};

    DOM::RustFFI::MouseSelectionInput input {};
    input.point = visual_viewport_position;
    input.viewport_point = visual_viewport_position;
    DOM::RustFFI::rust_dom_map_to_layout_viewport(document.ptr(), &input.viewport_point);
    return run_mouse_selection_step(*document, DOM::RustFFI::MouseSelectionStep::DictionaryLookup, input).lookup_range;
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

// https://w3c.github.io/pointerevents/#maybe-show-context-menu
void EventHandler::maybe_show_context_menu(GC::Ref<DOM::Node> node, MouseEventCoordinates const& coordinates, CSSPixelPoint screen_position, CSSPixelPoint viewport_position, unsigned buttons, unsigned modifiers)
{
    // AD-HOC: Allow the user to bypass custom context menus by holding shift, like Firefox.
    if ((modifiers & UIEvents::Mod_Shift) == 0) {
        // 1. Let menuevent = create a PointerEvent with "contextmenu", target
        // 2. If native is valid, then set MouseEvent attributes from native.
        auto* menuevent = web_ui_events_create_platform_contextmenu_event(node->document(), coordinates.platform_input(screen_position, UIEvents::MouseButton::Secondary, buttons, modifiers));

        // 3. Let result = dispatch menuevent at target.
        bool result = node->dispatch_event(*menuevent);

        // 4. If result is true, then show the UA context menu.
        if (!result)
            return;
    }

    // AD-HOC: The context menu will consume our mouseup on macOS, and it seems that Chromium allows the mouseup to be
    //         eaten by the context menu. Doing this prevents us from ignoring the cursor leaving the window when the
    //         context menu is open.
    if (m_mousedown_target)
        clear_mousedown_tracking();

    show_context_menu(node, viewport_position, modifiers, coordinates);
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

void EventHandler::show_context_menu(GC::Ref<DOM::Node> target, CSSPixelPoint viewport_position, unsigned modifiers, Optional<MouseEventCoordinates const&> mouse_coordinates)
{
    auto document = m_navigable->active_document();
    if (!document)
        return;

    // NB: Event dispatches above may have run JS that invalidated layout.
    Layout::ForcedReadScope read { *document };
    document->update_layout(DOM::UpdateLayoutReason::EventHandlerShowContextMenu);

    auto context_menu_node = target;

    if (mouse_coordinates.has_value()) {
        // AD-HOC: Retarget the user-agent context menu now that layout has potentially changed.
        //
        //         We also prioritize the layout node's DOM node. This gives us the parent of a text fragment instead of
        //         the containing block. It also gives us the <img> element instead of an associated <map> element that
        //         other events target, matching how Chromium and WebKit behave.
        //
        //         Firefox does not do this retargeting, and also opts not to target an <img> element when the cursor is
        //         above a <map> element.
        auto hit = document->hit_test(read, mouse_coordinates->visual_viewport_position);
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
        if (!range || (mouse_coordinates.has_value() && !range_contains_viewport_position(*range, mouse_coordinates->viewport_position)))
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
    if (mouse_coordinates.has_value() && !image_element && !has_own_context_menu(*context_menu_node) && !selected_range_at_context_menu_position())
        image_element = image_beneath_overlays(read, *document, mouse_coordinates->visual_viewport_position);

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
        if (mouse_coordinates.has_value()) {
            DOM::RustFFI::MouseSelectionInput input {};
            input.point = mouse_coordinates->visual_viewport_position;
            input.viewport_point = mouse_coordinates->viewport_position;
            input.link = const_cast<DOM::Element*>(link);
            (void)run_mouse_selection_step(*document, DOM::RustFFI::MouseSelectionStep::SelectContextMenuText, input);
        }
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
        if (mouse_coordinates.has_value()) {
            DOM::RustFFI::MouseSelectionInput input {};
            input.point = mouse_coordinates->visual_viewport_position;
            input.viewport_point = mouse_coordinates->viewport_position;
            if (auto outcome = run_mouse_selection_step(*document, DOM::RustFFI::MouseSelectionStep::SelectContextMenuMisspelling, input); outcome.answer) {
                auto& text = as<DOM::Text>(*outcome.misspelling);
                auto word = Utf16String::from_utf16(text.data().utf16_view().substring_view(outcome.misspelling_start, outcome.misspelling_end - outcome.misspelling_start));
                misspelling = ContextMenuMisspelling { text, outcome.misspelling_start, outcome.misspelling_end, move(word) };
            } else {
                (void)run_mouse_selection_step(*document, DOM::RustFFI::MouseSelectionStep::SelectContextMenuText, input);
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

static CSS::StyleNodeID style_node_of_text_or_element(DOM::Node const& node)
{
    if (auto const* text = as_if<DOM::Text>(node))
        return text->style_node_id();
    if (auto const* element = as_if<DOM::Element>(node))
        return element->style_node_id();
    return {};
}

Optional<EventHandler::SelectionDragForLanes> EventHandler::selection_drag_for_lanes() const
{
    if (m_mouse_selection.mode != DOM::RustFFI::MOUSE_SELECTION_MODE_CHARACTER || m_mouse_selection.target)
        return {};
    // NB: A press on something draggable drags it once the pointer leaves the drag threshold, which ends the selection.
    if (auto mousedown_target = m_mousedown_target.ptr(); m_mousedown_target_is_drag_candidate && mousedown_target
        && DOM::RustFFI::rust_html_first_draggable_inclusive_ancestor(mousedown_target.ptr()))
        return {};
    auto document = m_navigable->active_document();
    if (!document)
        return {};
    auto selection = document->get_selection();
    if (!selection)
        return {};
    auto anchor = selection->anchor_node();
    if (!anchor || !anchor->is_connected())
        return {};
    auto anchor_style_node = style_node_of_text_or_element(*anchor);
    if (!anchor_style_node)
        return {};
    SelectionDragForLanes drag { .anchor = anchor_style_node, .anchor_offset = selection->anchor_offset(), .anchor_child = {}, .scrollport = {} };
    for (auto* child = anchor->child_at_index(selection->anchor_offset()); child && !drag.anchor_child; child = child->next_sibling())
        drag.anchor_child = style_node_of_text_or_element(*child);
    if (CSSPixelRect scrollport; m_navigable->has_scrolling_work(HTML::ScrollingWork::HasAutoScroll) && HTML::web_navigable_scrolling_auto_scroll_scrollport(m_navigable->scrolling(), &scrollport))
        drag.scrollport = scrollport;
    return drag;
}

void EventHandler::clear_mousedown_tracking(int click_count)
{
    if (auto mousedown_target = m_mousedown_target.ptr())
        web_page_set_node_and_ancestors_being_activated(mousedown_target.ptr(), false);

    m_mousedown_target = nullptr;
    m_mousedown_visual_viewport_position = {};
    m_mousedown_click_count = click_count;
    m_mousedown_was_locked = false;
    m_primary_mousedown_opened_context_menu = false;
    m_mousedown_target_is_drag_candidate = false;
#if defined(AK_OS_MACOS)
    m_mousedown_preserved_selection = false;
#endif
}

void EventHandler::stop_updating_selection()
{
    m_mouse_selection.mode = DOM::RustFFI::MOUSE_SELECTION_MODE_NONE;
    m_mouse_selection.origin = nullptr;
    m_mouse_selection.target = nullptr;

    if (m_navigable->has_scrolling_work(HTML::ScrollingWork::HasAutoScroll))
        HTML::web_navigable_scrolling_tear_down(m_navigable->scrolling(), HTML::ScrollingTeardown::AutoScroll);
}

// Whether a mouse press is going on in this document or in a same-process document nested in it.
bool EventHandler::mouse_press_began_in_subtree() const
{
    if (m_mousedown_target)
        return true;
    auto child = navigable_of_mouse_press();
    return child && child->event_handler().mouse_press_began_in_subtree();
}

// Whether a mouse press is going on, or the mouse is captured, in this document or in a same-process document nested in
// it that a press went to.
bool EventHandler::mouse_is_held_in_subtree() const
{
    if (m_mousedown_target || mouse_hover_state().is_captured)
        return true;
    auto child = navigable_of_mouse_press();
    return child && child->event_handler().mouse_is_held_in_subtree();
}

// https://w3c.github.io/pointerevents/#firing-events-using-the-pointerevent-interface
EventResult EventHandler::handle_pointer_event(Web::MouseEvent const& input, CSSPixelPoint visual_viewport_position, CSSPixelPoint screen_position, Optional<RemoteInputEventTarget>& remote_target)
{
    auto const* properties = input.pointer_data.ptr();
    VERIFY(properties && properties->pointer_type != PointerType::Mouse);
    if (input.type == Web::MouseEvent::Type::MouseWheel)
        return EventResult::Dropped;
    if (properties->pointer_id <= UIEvents::mouse_pointer_id || should_ignore_device_input_event())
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
    if (auto* remote_container = static_cast<DOM::Node*>(outcome.remote_container))
        remote_target = RemoteInputEventTarget { as<HTML::NavigableContainer>(*remote_container).content_navigable()->id(), outcome.position_in_remote_container };
    if (GC::Ptr<DOM::Node> activated_link = static_cast<DOM::Node*>(outcome.activated_link)) {
        // NB: The link may be in a document nested in that of this event handler.
        if (auto navigable = activated_link->document().navigable())
            navigable->event_handler().run_activation_behavior(*activated_link, pointer_input.button, pointer_input.modifiers);
    }
    return result;
}

// NB: The primary button was released during a chorded press, maybe where its mouseup could not reach this document.
//     What only the primary button does ends, while the press goes on for the buttons still held.
void EventHandler::end_primary_press(Badge<Page>)
{
    m_mousedown_target_is_drag_candidate = false;
    stop_updating_selection();
}

void EventHandler::reset_mouse_input_tracking(Badge<Page>)
{
    m_navigable_container_of_mouse_press = nullptr;
    clear_mousedown_tracking();
    stop_updating_selection();
    m_wheel_event_target_latch.clear();

    if (m_pointers)
        web_page_pointers_release_mouse(*m_pointers, MouseRelease::PressEndedElsewhere);
}

bool EventHandler::next_pointer_event_is_captured() const
{
    if (!m_pointers)
        return pointer_lock_target() != nullptr;
    return web_page_pointers_next_mouse_event_is_captured(*m_pointers, m_navigable->page().client().id().value());
}

GC::Ptr<DOM::Element> EventHandler::pointer_lock_target() const
{
    auto target = PointerLock::pointer_lock_target(m_navigable->page());
    if (!target || &target->document() != m_navigable->active_document().ptr())
        return nullptr;
    return target;
}

// https://w3c.github.io/pointerevents/#mapping-for-devices-that-support-hover
DispatchedPointerEvent EventHandler::dispatch_mouse_event(PointerEventType type, DOM::Node& hit_test_target, Optional<Compositing::RustFFI::NodeSlotId> resize_handle, MouseEventCoordinates const& coordinates, CSSPixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers, int click_count)
{
    // NB: The press may end while its events are being dispatched.
    GC::Ptr<DOM::Node> mousedown_target = m_mousedown_target.ptr();
    MousePointerEvent event {
        .hit_test_target = &hit_test_target,
        .mousedown_target = mousedown_target.ptr(),
        .coordinates = coordinates,
        .screen_position = screen_position,
        .locked_movement = m_navigable->page().locked_pointer_movement(),
        .resize_handle = resize_handle.value_or(Compositing::RustFFI::NodeSlotId_INVALID),
        .button = button,
        .buttons = buttons,
        .click_count = click_count,
        .event_type = type,
    };
    auto context = mouse_context();
    context.modifiers = modifiers;
    auto dispatched = web_page_pointers_dispatch_mouse_event(pointers(), context, event);
    if (dispatched.ended_resize) {
        record_last_known_mouse_position(coordinates.visual_viewport_position, screen_position, buttons, modifiers);
        note_hover_may_be_stale();
    }
    return dispatched;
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

void EventHandler::drop_drag_image(Badge<HTML::LocalNavigable>)
{
    if (m_drag_and_drop_operation)
        web_html_drop_drag_feedback(*m_drag_and_drop_operation);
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

void EventHandler::record_last_known_mouse_position(CSSPixelPoint visual_viewport_position, CSSPixelPoint screen_position, unsigned buttons, unsigned modifiers)
{
    // An outdated event leaves the pointer where the newer move went, but tells of the buttons and modifiers held now.
    m_last_known_mouse_buttons = buttons;
    m_last_known_mouse_modifiers = modifiers;
    if (m_handling_outdated_input)
        return;
    m_last_known_mouse_visual_viewport_position = visual_viewport_position;
    m_last_known_mouse_screen_position = screen_position;
}

static Gfx::Cursor resolve_cursor(Layout::NodeWithStyle const& layout_node, Layout::NodeWithStyle const* cursor_values_owner, ReadonlySpan<CSS::ComputedValuesFFI::ComputedCursor> cursor_data, CSS::WritingMode writing_mode, bool shows_text = false)
{
    ReadonlySpan<RefPtr<CSS::CursorStyleValue const>> cursor_style_values;
    if (cursor_values_owner)
        cursor_style_values = cursor_values_owner->cursor_style_values();
    auto const& host_node = cursor_values_owner ? *cursor_values_owner : layout_node;
    for (size_t index = 0; index < cursor_data.size(); ++index) {
        auto const& cursor = cursor_data[index];
        if (!cursor.is_cursor_value)
            return static_cast<Gfx::StandardCursor>(Layout::RustFFI::render_state_standard_cursor_for_css_cursor(cursor.predefined, shows_text, to_underlying(writing_mode)));
        auto cursor_style_value = index < cursor_style_values.size() ? cursor_style_values[index] : nullptr;
        if (!cursor_style_value)
            cursor_style_value = CSS::ComputedValues::InheritedUIValues::cursor_style_value(cursor);
        VERIFY(cursor_style_value);
        auto slot = cursor_values_owner ? Layout::Node::slot_id(cursor_values_owner) : Compositing::RustFFI::NodeSlotId_INVALID;
        auto image = Layout::RustFFI::layout_style_cursor_image(host_node.document_host(), slot, index, cursor_style_value->rust_style_value_data());
        if (auto image_cursor = cursor_style_value->make_image_cursor(layout_node, image); image_cursor.has_value())
            return image_cursor.release_value();
    }

    // We should never get here
    return Gfx::StandardCursor::None;
}

// https://drafts.csswg.org/css-ui/#valdef-cursor-auto
// The UA determines the cursor to display based on the current context: auto behaves as text over selectable text or
// editable elements, and default otherwise.
// NB: All of a text control is the text that can be edited, including any part of it its value doesn't reach, and the
//     parts of its shadow tree.
static bool is_over_text_control(DOM::Node const& node)
{
    DOM::Node const* control = &node;
    if (auto shadow_root = node.containing_shadow_root(); shadow_root && shadow_root->is_user_agent_internal())
        control = shadow_root->host();
    if (auto const* input = as_if<HTML::HTMLInputElement>(control))
        return input->has_selectable_text();
    return is<HTML::HTMLTextAreaElement>(control);
}

void EventHandler::update_cursor(Layout::BegunRead const& read, Layout::Node const* layout_node, GC::Ptr<DOM::Node> host_element,
    Layout::Node const* dispatch_layout_node, Optional<Compositing::RustFFI::NodeSlotId> resize_handle, bool hit_text_fragment)
{
    // AD-HOC: Update the cursor image based on the CSS rules before the steps terminate if the target hasn't changed.
    auto cursor = [&] -> Gfx::Cursor {
        if (resize_handle.has_value() && layout_node) {
            if (auto cursor = Layout::RustFFI::render_state_resizer_cursor(layout_node->document_host(), *resize_handle); cursor != Layout::RustFFI::StandardCursor::None)
                return static_cast<Gfx::StandardCursor>(cursor);
        }

        if (layout_node) {
            Layout::Node const* host_layout_node = host_element ? host_element->layout_node(read) : nullptr;
            // NB: Text dispatches to its parent element in the flat tree, which has no box of its own when it is
            //     `display: contents`. The cursor over the text then resolves against the box the text is in.
            if (!host_layout_node && hit_text_fragment)
                host_layout_node = dispatch_layout_node;
            auto const& node_with_style = as<Layout::NodeWithStyle>(*layout_node);
            auto const* cursor_values_owner = &node_with_style;
            auto cursor_data = cursor_values_owner->cursor();

            auto* host_node_with_style = host_layout_node ? as_if<Layout::NodeWithStyle>(*host_layout_node) : nullptr;
            auto is_selectable_text_fragment = hit_text_fragment
                && host_layout_node
                && static_cast<CSS::UserSelect>(DOM::RustFFI::rust_layout_user_select_used_value(&host_layout_node->document(), host_layout_node->document_host(), &read, Layout::Node::slot_id(host_layout_node))) != CSS::UserSelect::None;

            auto shows_text = is_selectable_text_fragment || (host_element && (host_element->is_editable_or_editing_host() || is_over_text_control(*host_element)));
            if (shows_text || (host_element && host_element->is_element() && host_node_with_style)) {
                auto const& cursor_node = host_node_with_style ? *host_node_with_style : *node_with_style.parent();
                return resolve_cursor(cursor_node, cursor_values_owner, cursor_data, cursor_values_owner->writing_mode(), shows_text);
            }

            // AD-HOC: Area elements are never rendered, so they have no layout node of their own to resolve a cursor
            //         from. Resolve the cursor from the area's computed values instead, falling back to the layout
            //         node of the image that renders the area's image map for image cursors.
            if (auto const* area_element = as_if<HTML::HTMLAreaElement>(host_element.ptr())) {
                if (auto area_computed_values = area_element->computed_style(); area_computed_values)
                    return resolve_cursor(node_with_style, nullptr, area_computed_values->cursor(), area_computed_values->writing_mode());
            }
        }

        return Gfx::StandardCursor::Arrow;
    }();

    m_navigable->page().cursor().request(cursor);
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
        m_navigable->page().set_middle_button_scrolling_navigable({}, nullptr);
}

void EventHandler::update_middle_button_scroll(Badge<Page>, CSSPixelPoint screen_position)
{
    if (m_navigable->has_scrolling_work(HTML::ScrollingWork::HasMiddleButtonScroll))
        HTML::web_navigable_scrolling_move_middle_button_scroll_pointer(m_navigable->scrolling(), &screen_position);
}

// A press anywhere ends a middle button scroll.
void EventHandler::end_middle_button_scroll_for_press(Badge<Page>)
{
    clear_mousedown_tracking(m_mousedown_click_count);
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
    clear_mousedown_tracking();
    stop_updating_selection();
    m_navigable->release_held_scroll_key();
    stop_middle_button_scroll();

    m_pointers = nullptr;
    m_navigable_container_of_mouse_press = nullptr;
    m_last_mousedown_target = nullptr;
    m_nested_navigable_under_pointer = nullptr;
    if (auto operation = exchange(m_drag_and_drop_operation, nullptr))
        web_html_abandon_drag_and_drop(*operation);
    m_visual_animation_sample_time_nanoseconds.clear();
    m_last_known_mouse_visual_viewport_position.clear();
    m_last_known_mouse_screen_position = {};
    m_last_known_mouse_buttons = 0;
    m_last_known_mouse_modifiers = 0;
    if (auto document = m_navigable->active_document()) {
        if (auto* arena = document->layout_node_arena_if_created())
            Layout::RustFFI::document_host_forget_pointer_for_testing(arena->host());
    }
    m_hover_may_be_stale = false;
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
