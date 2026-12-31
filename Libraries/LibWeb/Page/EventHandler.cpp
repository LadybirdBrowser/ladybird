/*
 * Copyright (c) 2020-2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, Max Wipfli <mail@maxwipfli.ch>
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2025-2026, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonObject.h>
#include <AK/Math.h>
#include <LibGC/Heap.h>
#include <LibURL/Parser.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/Range.h>
#include <LibWeb/FileAPI/BlobURLStore.h>
#include <LibWeb/Gamepad/NavigatorGamepad.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLButtonElement.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/HTMLSelectElement.h>
#include <LibWeb/HTML/HTMLSummaryElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/NavigableContainer.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Layout/LayoutRustFFI.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Page/EventHandler.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/PageState.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Painting/ScrollSnap.h>
#include <LibWeb/PointerLock/PointerLock.h>
#include <LibWeb/Selection/Selection.h>
#include <LibWeb/UIEvents/EventNames.h>
#include <LibWeb/UIEvents/MouseEvent.h>
#include <LibWebCommon/Clipboard/SystemClipboard.h>
#include <LibWebCommon/UIEvents/MouseButton.h>

namespace Web {

static EventResult from_rust(DOM::RustFFI::EventResult result)
{
    return static_cast<EventResult>(to_underlying(result));
}

// The page's cursor, as what the mouse hovers asks it to show a cursor: a hover of the render clock does so on the
// Render thread.
static Layout::RustFFI::FfiPageCursor ffi_page_cursor(PageCursor& cursor)
{
    return {
        .cursor = &cursor,
        .retain = [](void const* cursor) { static_cast<PageCursor const*>(cursor)->ref(); },
        .release = [](void const* cursor) { static_cast<PageCursor const*>(cursor)->unref(); },
        .request = [](void const* cursor, Layout::RustFFI::StandardCursor standard_cursor) {
            auto& page_cursor = const_cast<PageCursor&>(*static_cast<PageCursor const*>(cursor));
            page_cursor.request(static_cast<Gfx::StandardCursor>(standard_cursor)); },
    };
}

EventHandler::EventHandler(Badge<HTML::LocalNavigable>, HTML::LocalNavigable& navigable)
    : m_navigable(navigable)
{
}

EventHandler::~EventHandler() = default;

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
        .page_cursor = ffi_page_cursor(page.cursor()),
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

GC::Ptr<HTML::LocalNavigable> EventHandler::local_navigable_with_compositor_context(Page& page, Web::CompositorContextId context_id)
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
                web_page_record_input_routing(document.ptr(), m_handling_input_event_id, InputTraceStage::WebContent, InputRoutingDecision::ScrollbarDragDrivenByCompositor, &scrollbar_dragged_by_compositor->scroller_stable_node_id, nullptr);
        }
    }

    PointerInputOutcome outcome {};
    auto result = from_rust(web_page_pointers_handle_mouse_input(pointers(), mouse_context(), input, outcome));
    return finish_pointer_input(result, outcome, input.button, input.modifiers, remote_target);
}

// Does what the input of a pointer left to do here.
EventResult EventHandler::finish_pointer_input(EventResult result, PointerInputOutcome const& outcome, u32 button, u32 modifiers, Optional<RemoteInputEventTarget>* remote_target)
{
    auto extension_options = outcome.context_menu.extension_options ? Utf16String::adopt_raw(outcome.context_menu.extension_options).to_utf8() : String {};
    auto& page = m_navigable->page();
    if (auto remote_container = outcome.remote_container) {
        if (!remote_target)
            return EventResult::Dropped;
        *remote_target = RemoteInputEventTarget { HTML::content_navigable(as<HTML::NavigableContainer>(*remote_container))->id(), outcome.position_in_remote_container };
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
            navigable->event_handler().show_context_menu(outcome.context_menu, modifiers, move(extension_options));
    }
    return result;
}

void web_page_record_input_routing(DOM::Document* document, u64 input_event_id, InputTraceStage stage, InputRoutingDecision decision, AsyncScrollNodeStableID const* scroller, DOM::Node const* target)
{
    auto& input_trace = document->page().input_trace();
    if (!input_trace.is_recording())
        return;
    input_trace.record({
        .input_event_id = input_event_id,
        .stage = stage,
        .decision = decision,
        .scroller = scroller ? Optional<AsyncScrollNodeStableID> { *scroller } : OptionalNone {},
        .dom_target = target ? target->unique_id() : Optional<UniqueNodeID> {},
    });
}

EventResult EventHandler::handle_mousewheel(WheelInput const& input, AsyncScrollOperation* async_scroll_operation, Optional<RemoteInputEventTarget>* remote_target)
{
    PointerInputOutcome outcome {};
    auto result = from_rust(web_page_pointers_handle_wheel(pointers(), mouse_context(), input, async_scroll_operation, remote_target ? &outcome : nullptr));
    return finish_pointer_input(result, outcome, input.button, input.modifiers, remote_target);
}

void EventHandler::update_hover_from_embedder(Optional<CSSPixelPoint> position, CSSPixelPoint screen_position, unsigned buttons, unsigned modifiers)
{
    if (!position.has_value()) {
        (void)handle_mouse_input({ .type = MouseInput::Type::Leave });
        return;
    }
    MouseInput mouse { .visual_viewport_position = *position, .screen_position = screen_position, .buttons = buttons, .modifiers = modifiers };
    web_page_pointers_record_mouse_position(pointers(), mouse, m_handling_outdated_input);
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
                                                                     .hovered_node = document->hovered_node().ptr(),
                                                                     .has_visual_animation_sample_time = sample_time.has_value(),
                                                                     .visual_animation_sample_time_nanoseconds = sample_time.value_or(0),
                                                                 });
    return false;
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
    snapshot.scroll_target = m_pointers ? web_page_pointers_scroll_target_of_keys(*m_pointers) : document->focused_area().ptr();
    auto focused_area = document->focused_area();

    // Remember the entire composed path even when scrolling is blocked: removing a listener on it can make the
    // next snapshot eligible. These weak dependencies let mutations elsewhere avoid invalidating keyboard routing.
    auto event = DOM::Event::create(UIEvents::EventNames::keydown, { .composed = true });
    DOM::EventTarget* event_target = focused_area.ptr();
    if (!event_target)
        event_target = document->body() ?: &document->root();
    bool has_blocking_keyboard_listeners = false;
    auto& origin = *event_target;
    for (; event_target; event_target = const_cast<DOM::EventTarget*>(DOM::RustFFI::rust_dom_get_the_parent(event.ptr(), event_target, &origin, false))) {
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

static DOM::RustFFI::EventResult to_rust(EventResult result)
{
    return static_cast<DOM::RustFFI::EventResult>(to_underlying(result));
}

static KeyStroke key_stroke_of(Web::KeyEvent const& event)
{
    return {
        .key = to_underlying(event.key),
        .modifiers = static_cast<u32>(event.modifiers),
        .code_point = event.code_point,
        .physical_key = to_underlying(event.physical_key),
        .unmodified_key = to_underlying(event.unmodified_key),
        .repeat = event.repeat,
        .should_insert_text = event.should_insert_text,
        .async_scroll_performed_default_action = event.async_scroll_performed_default_action,
        .native_editing_binding_resolved = event.native_editing_binding_resolved,
    };
}

EventResult EventHandler::handle_keydown(Web::KeyEvent const& event, bool was_left_behind_by_compositor)
{
    auto document = m_navigable->active_document();
    if (!document || !document->is_fully_active())
        return EventResult::Dropped;

    // Using the keyboard means focus is indicated again, even if a click moved it last. A shortcut, with Ctrl, Alt, or
    // Super held, doesn't count.
    if (!(event.modifiers & (UIEvents::KeyModifier::Mod_Alt | UIEvents::KeyModifier::Mod_Ctrl | UIEvents::KeyModifier::Mod_Super)))
        DOM::RustFFI::rust_html_note_keyboard_interaction(document.ptr());

    auto key = key_stroke_of(event);
    key.async_scroll_performed_default_action |= was_left_behind_by_compositor;
    return from_rust(web_page_pointers_handle_keydown(pointers(), mouse_context(), key, event.editing_commands.data(), event.editing_commands.size()));
}

EventResult EventHandler::handle_keyup(Web::KeyEvent const& event)
{
    return from_rust(web_page_pointers_handle_keyup(pointers(), key_stroke_of(event)));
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
        WheelInput input {
            .visual_viewport_position = point,
            .screen_position = point,
            .modifiers = static_cast<u32>(event.modifiers),
            .delta_y = wheel_delta_y,
            .tick_120ths_y = Web::wheel_tick_120ths_from_pixel_delta(wheel_delta_y, Web::WheelDeltaPrecision::Precise),
            .delta_precision = Web::WheelDeltaPrecision::Precise,
            .performed_default_action = event.async_zoom_performed_default_action,
        };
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

    HTML::main_thread_event_loop().observe_intersections_in_layout_in_flight_of(*document);
    HTML::web_navigable_scrolling_zoom_visual_viewport(m_navigable->scrolling(), HTML::VisualViewportZoom::ByPinch, point, event.scale_delta);
    return EventResult::Handled;
}

extern "C" {
// Defined in Bindings/Rust/src/clipboard/clipboard_actions.rs.
DOM::RustFFI::EventResult web_clipboard_perform_paste_action(GC::ForeignCell*, DOM::Document*, Vector<Clipboard::SystemClipboardItem>*, FlatPtr text);
// Defined in Bindings/Rust/src/html/shared_resource_request.rs.
void web_rust_lend_current_image_resource(HTML::HTMLImageElement&, void* context, void (*steps)(void*, URL::FFI::RustUrl const&, ReadonlyBytes mime_type));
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

    auto result = from_rust(web_clipboard_perform_paste_action(&pointers(), document.ptr(), system_clipboard_data, text.raw_identity()));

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
    auto document = m_navigable->active_document();
    return document ? from_rust(web_page_insert_replacement_text(*document, text.raw_identity())) : EventResult::Dropped;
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

DOM::RustFFI::EventResult EventHandler::key_input_step(DOM::Node* node, DOM::RustFFI::EventHandlerStep step, u32 modifiers)
{
    using Step = DOM::RustFFI::EventHandlerStep;
    auto& document = as<DOM::Document>(*node);
    auto navigable = document.navigable();
    if (!navigable)
        return DOM::RustFFI::EventResult::Dropped;
    auto& handler = navigable->event_handler();
    PointerInputOutcome outcome {};
    switch (step) {
    case Step::ShowKeyboardContextMenu:
        web_page_pointers_open_keyboard_context_menu(handler.pointers(), modifiers, outcome);
        return to_rust(handler.finish_pointer_input(EventResult::Handled, outcome, 0, modifiers, nullptr));
    case Step::RequestFullyExitFullscreen:
        navigable->page().client().page_did_request_fully_exit_fullscreen();
        return DOM::RustFFI::EventResult::Handled;
    case Step::IsMiddleButtonScrolling:
        return navigable->has_scrolling_work(HTML::ScrollingWork::HasMiddleButtonScroll) ? DOM::RustFFI::EventResult::Handled : DOM::RustFFI::EventResult::Accepted;
    case Step::StopMiddleButtonScroll:
        handler.stop_middle_button_scroll();
        return DOM::RustFFI::EventResult::Handled;
    case Step::Paste:
        return to_rust(handler.perform_paste_action(Clipboard::PasteMode::AllMimeTypes));
    case Step::PastePlainText:
        return to_rust(handler.perform_paste_action(Clipboard::PasteMode::PlainTextOnly));
    case Step::DismissTextFragmentIndication:
        if (!DOM::RustFFI::rust_html_has_text_fragment_ranges(&document))
            return DOM::RustFFI::EventResult::Accepted;
        DOM::RustFFI::rust_html_dismiss_text_fragment_indication(&document);
        document.set_needs_repaint(Badge<EventHandler> {});
        return DOM::RustFFI::EventResult::Handled;
    }
    VERIFY_NOT_REACHED();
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

// The label that menus.onShown and menus.onClicked report for a link. Use the same plain text as copying
// its contents would give, including the alternative text of an image inside the link.
static String link_text_for_context_menu(DOM::Element& link, URL::URL const& url)
{
    auto range = DOM::Range::create(link, 0, link, link.length());
    auto text = Utf16String::adopt_raw(DOM::RustFFI::rust_editing_serialize_range_as_plain_text_for_clipboard(range.ptr()));
    auto label = MUST(text.to_utf8().trim_whitespace());
    if (label.is_empty())
        label = MUST(link.get_attribute_value(HTML::AttributeNames::title).to_utf8().trim_whitespace());
    if (label.is_empty())
        label = MUST(link.get_attribute_value(HTML::AttributeNames::alt).to_utf8().trim_whitespace());
    if (label.is_empty())
        label = url.serialize();

    // Never send more than a menu event can carry.
    constexpr size_t max_link_text_length = 64 * 1024;
    if (label.byte_count() <= max_link_text_length)
        return label;
    auto points = label.code_points();
    return MUST(String::from_utf8(points.unicode_substring_view(0, min(points.length(), max_link_text_length)).as_string()));
}

void EventHandler::show_context_menu(ContextMenu const& menu, unsigned modifiers, String extension_options)
{
    auto document = m_navigable->active_document();
    if (!document)
        return;

    // NB: Event dispatches above may have run JS that invalidated layout.
    document->update_layout(DOM::UpdateLayoutReason::EventHandlerShowContextMenu);

    ContextMenuTarget target {};
    if (!web_page_find_context_menu_target(menu, target))
        return;
    auto [context_menu_node, image_element, link, target_element_id] = target;

    JsonObject options;
    if (target_element_id)
        options.set("targetElementId"sv, target_element_id);
    if (!extension_options.is_empty())
        options.set("override"sv, move(extension_options));
    extension_options = options.serialized();

    auto local_root_id = m_navigable->local_root()->id();
    auto page_viewport_position = m_navigable->to_page_position(menu.viewport_position);
    auto text_range_for = [&](ContextMenuText const& text) -> GC::Ptr<DOM::Range> {
        if (!text.selected_range || !m_navigable->is_top_level_traversable() || !document->selection_is_eligible_for_text_fragment_generation(*text.selected_range))
            return nullptr;
        return text.selected_range->clone_range();
    };

    Optional<URL::URL> link_url;
    String link_text;
    Optional<ByteString> link_download_filename;
    if (link) {
        link_url = document->encoding_parse_url(link->hyperlink_href());
        if (link_url.has_value())
            link_text = link_text_for_context_menu(*link, *link_url);
        link_download_filename = link->attribute(HTML::AttributeNames::download).map([](auto const& filename) {
            return filename.utf16_view().to_utf8_but_should_be_ported_to_utf16().to_byte_string();
        });
    }

    Optional<URL::URL> image_url;
    if (image_element)
        image_url = image_element->document().encoding_parse_url(HTML::image_current_src(*image_element));

    if (image_url.has_value()) {
        bool image_can_be_copied = HTML::shown_image_data_of(*image_element) != nullptr;

        // NB: An image inside a link, or under an image map's link, offers both the image and the link.
        Optional<HTML::PreparedNavigationDescriptor> link_navigation;
        if (link_url.has_value())
            link_navigation = HTML::prepare_navigation_from_document(*document, *link_url, link->hyperlink_referrer_policy());

        struct ImageResource {
            Optional<URL::URL> url;
            Optional<String> mime_type;
        } image_resource;
        web_rust_lend_current_image_resource(*image_element, &image_resource, [](void* context, URL::FFI::RustUrl const& url, ReadonlyBytes mime_type) {
            auto& resource = *static_cast<ImageResource*>(context);
            resource.url = URL::URL {};
            resource.url->set_from_rust(url);
            if (!mime_type.is_empty())
                resource.mime_type = MUST(String::from_utf8(mime_type));
        });
        auto& image_mime_type = image_resource.mime_type;
        Optional<BlobURLForContextMenu> blob_url;
        if (image_resource.url.has_value()) {
            blob_url.emplace(image_element->document(), *image_resource.url);
            if (auto url = blob_url->url(); url.has_value())
                image_url = url.release_value();
        }

        auto navigation = HTML::prepare_navigation_from_document(image_element->document(), image_url.release_value(), ReferrerPolicy::ReferrerPolicy::EmptyString);
        m_navigable->page().record_context_menu_request({}, { .kind = Page::ContextMenuRequest::Kind::Image, .target = *image_element, .position = page_viewport_position, .link_url = move(link_url), .image_mime_type = image_mime_type });
        m_navigable->page().did_request_image_context_menu(image_element->unique_id());
        m_navigable->page().client().page_did_request_image_context_menu(local_root_id, m_navigable->id(), page_viewport_position, move(navigation), move(link_text), modifiers, image_can_be_copied, move(link_navigation), move(link_download_filename), move(image_mime_type), HTML::image_request_settings(*image_element), move(extension_options));
    } else if (link) {
        // A selected range is only offered when the click lands within it.
        ContextMenuText text;
        web_page_pointers_select_text_for_context_menu(pointers(), menu, link.ptr(), text);
        if (link_url.has_value()) {
            auto navigation = HTML::prepare_navigation_from_document(*document, link_url.release_value(), link->hyperlink_referrer_policy());
            Utf16String selected_text;
            if (text.has_selection)
                selected_text = m_navigable->selected_text();
            m_navigable->page().record_context_menu_request({}, { .kind = Page::ContextMenuRequest::Kind::Link, .target = *link, .position = page_viewport_position });
            m_navigable->page().client().page_did_request_link_context_menu(local_root_id, m_navigable->id(), page_viewport_position, move(navigation), move(link_text), modifiers, move(selected_text), text_range_for(text), move(link_download_filename), move(extension_options));
        }
    } else if (is<HTML::HTMLMediaElement>(*context_menu_node)) {
        auto& media_element = as<HTML::HTMLMediaElement>(*context_menu_node);
        auto state = web_page_open_media_context_menu(media_element);

        // A media element without a source, or one whose source does not resolve against the document's base
        // URL, has no URL to open or copy.
        Optional<URL::URL> media_url;
        if (auto const& current_src = HTML::media_current_src(media_element); !current_src.is_empty())
            media_url = media_element.document().encoding_parse_url(current_src);

        Page::MediaContextMenu menu {
            .media_url = move(media_url),
            .is_video = state.is_video,
            .is_playing = state.is_playing,
            .is_muted = state.is_muted,
            .has_user_agent_controls = state.has_user_agent_controls,
            .is_looping = state.is_looping,
            .is_showing_statistics = state.is_showing_statistics,
            .is_fullscreen = state.is_fullscreen,
            .is_picture_in_picture = state.is_picture_in_picture,
            .can_enter_picture_in_picture = state.can_enter_picture_in_picture,
            .playback_rate = state.ignores_playback_rate ? Optional<double> {} : state.playback_rate,
        };

        Optional<BlobURLForContextMenu> blob_url;
        if (auto fetched_url = HTML::media_fetched_url(media_element); fetched_url.has_value())
            blob_url.emplace(media_element.document(), *fetched_url);

        auto navigation = menu.media_url.map([&](auto const& current_src) {
            auto url = blob_url.has_value() ? blob_url->url() : Optional<URL::URL> {};
            return HTML::prepare_navigation_from_document(media_element.document(), url.value_or(current_src), ReferrerPolicy::ReferrerPolicy::EmptyString);
        });
        m_navigable->page().record_context_menu_request({}, { .kind = Page::ContextMenuRequest::Kind::Media, .target = media_element, .position = page_viewport_position, .media = menu });
        m_navigable->page().client().page_did_request_media_context_menu(local_root_id, m_navigable->id(), page_viewport_position, "", modifiers, menu, move(navigation), { .cors_setting = HTML::media_cors_setting(media_element) }, move(extension_options));
    } else {
        ContextMenuText text;
        web_page_pointers_select_text_for_context_menu(pointers(), menu, nullptr, text);
        Optional<Utf16String> misspelled_word;
        if (text.misspelled_word)
            misspelled_word = Utf16String::adopt_raw(text.misspelled_word);

        auto for_input_events_target = DOM::RustFFI::rust_html_active_input_events_target(document.ptr(), nullptr) ? ContextMenuForInputEventsTarget::Yes : ContextMenuForInputEventsTarget::No;
        m_navigable->page().record_context_menu_request({}, { .kind = Page::ContextMenuRequest::Kind::Page, .target = *context_menu_node, .position = page_viewport_position });
        m_navigable->page().client().page_did_request_context_menu(local_root_id, m_navigable->id(), page_viewport_position, for_input_events_target, move(misspelled_word), text_range_for(text), move(extension_options));
    }
}

// Called by Rust/src/html/event_loop/clock_plan.rs.
bool Layout::RustFFI::web_page_hover_plan_inputs(DOM::Node* document, FfiHoverPlanInputs* inputs)
{
    auto& page = document->document().page();
    if (PointerLock::pointer_lock_target(page))
        return false;
    inputs->device_pixels_per_css_pixel = page.client().device_pixels_per_css_pixel();
    inputs->chrome_metrics = page.chrome_metrics();
    inputs->page_cursor = ffi_page_cursor(page.cursor());
    inputs->page_hover_link = &page.hover_link();
    if (auto navigable = document->document().navigable())
        navigable->event_handler().read_selection_drag_for_lanes(inputs->selection_drag);
    return true;
}

void EventHandler::read_selection_drag_for_lanes(Layout::RustFFI::SelectionDragForLanes& drag) const
{
    if (m_pointers)
        web_page_pointers_selection_drag_for_lanes(*m_pointers, drag);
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
    release_mouse(MouseRelease::PressEndedElsewhere);
}

void EventHandler::release_mouse(MouseRelease release)
{
    if (m_pointers)
        web_page_pointers_release_mouse(*m_pointers, release);
}

void EventHandler::reset_hover_for_document_replacement(Badge<HTML::LocalNavigable>)
{
    if (m_pointers)
        web_page_pointers_forget_active_document(*m_pointers);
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
    auto image = Layout::RustFFI::layout_style_cursor_image(arena.host(), owner_slot, index, cursor_style_value->value().data());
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
    m_navigable->page().clear_context_menu_request();
}

void EventHandler::clear_hover_for_next_test()
{
    // A test's screenshot can still show its hover after the test is done, so only the reset before the next test
    // clears it. That reset isn't pointer motion, so it dispatches no boundary events.
    web_page_pointers_clear_hover_for_next_test(pointers(), mouse_context());
}

}
