/*
 * Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2024-2025, Tim Ledbetter <tim.ledbetter@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/SourceLocation.h>
#include <AK/TemporaryChange.h>
#include <AK/Utf16StringBuilder.h>
#include <LibAudio/RecordStream.h>
#include <LibCamera/CaptureStream.h>
#include <LibCore/Timer.h>
#include <LibFetch/Loader/ContentBlocker.h>
#include <LibGC/Heap.h>
#include <LibGC/HeapVector.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/FourCC.h>
#include <LibGfx/ImageFormats/PNGWriter.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/CSS/VisualViewport.h>
#include <LibWeb/Compositor/CompositorHost.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/Range.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/CheckUnloadingCanceledState.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/FormAssociatedElement.h>
#include <LibWeb/HTML/HTMLIFrameElement.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/HTMLSelectElement.h>
#include <LibWeb/HTML/HTMLVideoElement.h>
#include <LibWeb/HTML/HistoryExecutor.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/NavigableContainer.h>
#include <LibWeb/HTML/OffscreenCanvas.h>
#include <LibWeb/HTML/RemoteNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/TagNames.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/MediaCapture/MediaDevices.h>
#include <LibWeb/MediaClient/RemotePlaybackManager.h>
#include <LibWeb/MediaSession/ActiveMediaSessionTracker.h>
#include <LibWeb/NotificationsAPI/Notification.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/RenderingStats.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Painting/PaintFacts.h>
#include <LibWeb/PictureInPicture/PictureInPictureController.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
#include <LibWeb/PointerLock/PointerLock.h>
#include <LibWeb/Selection/Selection.h>
#include <LibWeb/WebIDL/Promise.h>
#include <LibWebCommon/Bindings/CSS.h>
#include <LibWebCommon/Clipboard/SystemClipboard.h>
#include <LibWebCommon/Fetch/Engine/NetworkActivity.h>
#include <LibWebCommon/HTML/NavigationPopulationRequest.h>
#include <LibWebCommon/HTML/SelectedFile.h>
#include <LibWebCommon/Loader/ContentBlocking.h>
#include <LibWebCommon/Page/Screenshot.h>

extern "C" {

// Defined in Bindings/Rust/src/web_gl/exports.rs.
void web_webgl_lose_contexts_of_this_thread();
void web_webgl_restore_contexts_of_this_thread();
}

namespace Web {

GC_DEFINE_ALLOCATOR(Page);

GC::Ref<Page> Page::create(GC::Ref<PageClient> page_client)
{
    return GC::Heap::the().allocate<Page>(page_client);
}

Page::Page(GC::Ref<PageClient> client)
    : m_client(client)
    , m_history_executor(GC::Heap::the().allocate<HTML::HistoryExecutor>(*this))
    , m_picture_in_picture_controller(GC::Heap::the().allocate<PictureInPicture::PictureInPictureController>(*this))
    , m_active_media_session_tracker(make<MediaSession::ActiveMediaSessionTracker>(*this))
{
}

Page::~Page() = default;

void Page::finalize()
{
    forget_rendering_pending(*this);
    Base::finalize();
}

void Page::acquire_screen_wake_lock()
{
    if (m_active_screen_wake_lock_count++ == 0)
        client().page_did_change_screen_wake_lock_state(ScreenWakeLockState::Acquired);
}

void Page::release_screen_wake_lock()
{
    VERIFY(m_active_screen_wake_lock_count > 0);
    if (--m_active_screen_wake_lock_count == 0)
        client().page_did_change_screen_wake_lock_state(ScreenWakeLockState::Released);
}

bool Page::has_compositor_host() const
{
    return m_client->compositor_host();
}

void Page::retire_page_compositor_context(OwnPtr<Compositor::CompositorContextHandle> context)
{
    m_retired_page_compositor_context = move(context);
}

OwnPtr<Compositor::CompositorContextHandle> Page::take_retired_page_compositor_context()
{
    return move(m_retired_page_compositor_context);
}

void Page::drop_retired_page_compositor_context()
{
    m_retired_page_compositor_context.clear();
}

void Page::ensure_compositor_host()
{
    if (!m_client->supports_compositor())
        return;

    m_client->ensure_compositor_host();
}

Compositor::CompositorHost& Page::compositor_host()
{
    auto* compositor_host = m_client->compositor_host();
    VERIFY(compositor_host);
    return *compositor_host;
}

Compositor::CompositorHost const& Page::compositor_host() const
{
    auto const* compositor_host = m_client->compositor_host();
    VERIFY(compositor_host);
    return *compositor_host;
}

void Page::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    if (m_context_menu_request.has_value())
        visitor.visit(m_context_menu_request->target);
    visitor.visit(m_top_level_traversable);
    visitor.visit(m_navigables_being_destroyed);
    visitor.visit(m_history_executor);
    visitor.visit(m_picture_in_picture_controller);
    visitor.visit(m_client);
    m_active_media_session_tracker->visit_edges(visitor);
    visitor.visit(m_window_rect_observer);
    visitor.visit(m_on_pending_dialog_closed);
    visitor.visit(m_pending_clipboard_requests);
    visitor.visit(m_pending_spell_check_requests);
    visitor.visit(m_spell_checking_settled_callbacks);
    visitor.visit(m_translation_settled_callbacks);
    visitor.visit(m_pending_writing_suggestion_requests);
    visitor.visit(m_writing_suggestions_settled_callbacks);
    visitor.visit(m_writing_suggestion_requested_callbacks);
    visitor.visit(m_pending_text_replacement_requests);
    visitor.visit(m_text_replacements_settled_callbacks);
    visitor.visit(m_on_spelling_menu_action_for_testing);
    visitor.visit(m_emulated_position_data);
    visitor.visit(m_emulated_position_data_observers);
    visitor.visit(m_offscreen_canvases_pending_placeholder_commit);
    for (auto const& request : m_pending_geolocation_requests)
        visitor.visit(request.value.callback);
    visitor.visit(m_pending_permission_requests);
    visitor.visit(m_pending_display_capture_requests);
    visitor.visit(m_pending_make_credential_requests);
    visitor.visit(m_pending_get_assertion_requests);
    visitor.visit(m_notifications_list);
    visitor.visit(m_unloading_canceled_checks);
    m_pending_fullscreen_operations.for_each([&](auto const& operation) {
        operation.visit([&](PendingFullscreenEnter const& enter_operation) {
                visitor.visit(enter_operation.element);
                visitor.visit(enter_operation.pending_doc);
                visitor.visit(enter_operation.promise); },
            [&](PendingFullscreenExit const& exit_operation) {
                visitor.visit(exit_operation.doc);
                visitor.visit(exit_operation.promise);
            });
    });
}

// https://html.spec.whatwg.org/multipage/interaction.html#user-attention
bool Page::top_level_traversable_has_user_attention() const
{
    // A top-level traversable has user attention when its system visibility state is "visible", and it either has
    // system focus or user agent widgets directly related to it can receive keyboard input channeled from the
    // operating system.
    // FIXME: Also give the top-level traversable user attention while a user agent widget related to it, such as the
    //        location bar, can receive keyboard input.
    return m_system_visibility_state == HTML::VisibilityState::Visible && client().has_focus();
}

// https://html.spec.whatwg.org/multipage/interaction.html#activation-notification
// NB: The UI process gathers the windows of steps 2 to 4, which documents in other processes can hold, and names each
//     one this page hosts.
void Page::notify_document_about_user_activation(HTML::CrossProcessId document_id)
{
    for (auto const& navigable : hosted_navigables()) {
        auto document = navigable->active_document();
        if (!document || !document->is_fully_active() || document->id() != document_id)
            continue;

        // 5.1. Set window's last activation timestamp to the current high resolution time.
        // 5.2. Set window's has history-action activation to true.
        // 5.3. Set window's has sticky activation to true.
        // 5.4. Notify the close watcher manager about user activation given window.
        document->window()->notify_about_user_activation();
        return;
    }
}

// The navigable keyboard input goes to in the tab, which is the top-level traversable until focus moves into another.
GC::Ptr<HTML::Navigable> Page::focused_navigable() const
{
    if (m_focused_navigable && !m_focused_navigable->has_been_destroyed())
        return m_focused_navigable.ptr();
    return m_top_level_traversable;
}

GC::Ptr<HTML::LocalNavigable> Page::hosted_focused_navigable() const
{
    return as_if<HTML::LocalNavigable>(focused_navigable().ptr());
}

void Page::system_focus_changed()
{
    for (auto const& navigable : hosted_navigables()) {
        auto document = navigable->active_document();
        if (!document)
            continue;
        auto window = document->window();
        if (!window)
            continue;
        if (auto media_devices = window->media_devices_if_created())
            media_devices->system_focus_changed();
    }

    if (auto focused_navigable = hosted_focused_navigable()) {
        if (auto focused_document = focused_navigable->active_document()) {
            HTML::TemporaryExecutionContext execution_context { focused_document->relevant_settings_object() };
            DOM::RustFFI::rust_html_dispatch_system_focus_events(focused_document.ptr(), client().has_focus());
        }
    }
}

void Page::set_focused_navigable(HTML::Navigable& navigable)
{
    if (m_focused_navigable == &navigable)
        return;
    update_focused_navigable(navigable);

    // NB: The UI process holds the tab's focused navigable and tells the other pages of the tab. A navigable hosted by
    //     another process is focused there, and that process tells it.
    if (is<HTML::LocalNavigable>(navigable))
        m_client->page_did_change_focused_navigable(navigable.id());
}

void Page::focused_navigable_changed_in_another_page(HTML::CrossProcessId id)
{
    // NB: The focus update steps ran in the page that moved focus, for the documents it hosts. The documents this page
    //     hosts go from the focus chain they held to the one the tab's focused navigable shows here.
    auto root = top_level_traversable();
    auto old_focused_area = root->currently_focused_area();
    update_focused_navigable(navigable_with_id(id));
    auto new_focused_area = root->currently_focused_area_shown_by_focused_navigable();
    if (old_focused_area == new_focused_area)
        return;
    DOM::RustFFI::rust_html_run_focus_update_steps_between(old_focused_area.ptr(), new_focused_area.ptr());
}

void Page::update_focused_navigable(GC::Ptr<HTML::Navigable> navigable)
{
    invalidate_compositor_keyboard_scroll_state();
    GC::Ptr<HTML::Navigable> previously_focused_navigable = m_focused_navigable.ptr();
    m_focused_navigable = navigable;
    for (auto const& root : local_roots())
        root->set_needs_repaint();

    // A navigable below the top-level traversable paints its focus ring, caret and selection as focused only while it
    // is the focused navigable, so the two navigables focus moved between record again.
    for (auto navigable_whose_focus_changed : { previously_focused_navigable, navigable }) {
        auto* local_navigable = navigable_whose_focus_changed ? as_if<HTML::LocalNavigable>(*navigable_whose_focus_changed) : nullptr;
        if (auto document = local_navigable ? local_navigable->active_document() : nullptr)
            Painting::request_document_repaint(*document, InvalidateDisplayList::PaintCommands);
    }
}

void Page::navigable_document_destroyed(Badge<DOM::Document>, HTML::LocalNavigable& navigable)
{
    // NB: The tab's focused navigable outlives the documents it shows, and is cleared when it is itself destroyed.
    if (GC::Ref { navigable } == m_mouse_event_tracking_navigable.ptr())
        m_mouse_event_tracking_navigable = nullptr;

    if (m_pending_non_blocking_dialog == PendingNonBlockingDialog::Select) {
        auto target = m_pending_non_blocking_dialog_target.ptr();
        if (!target || target->document().has_been_destroyed()) {
            select_dropdown_closed(m_select_dropdown_request_id, {});
            m_client->page_did_close_select_dropdown();
        }
    }
}

void Page::queue_screenshot_task(Compositing::ScreenshotRequestId request_id, Optional<UniqueNodeID> node_id, ScreenshotOrigin origin)
{
    m_screenshot_tasks.enqueue({ request_id, node_id, origin });
    local_traversable()->set_needs_repaint();
    client().request_frame();
}

// The Browser hears from the compositor whether the screenshot was taken.
static void ignore_screenshot_result(Compositor::ScreenshotResult) { }

void Page::process_screenshot_requests()
{
    // Screenshots are of the tab as the view displays it.
    if (m_screenshot_tasks.is_empty())
        return;
    auto navigable = local_traversable();
    // The compositor measures a screenshot's origin from the viewport's corner, and these rects from the document's.
    auto screenshot_origin = [&](DevicePixelRect const& rect) {
        return (rect.location() - enclosing_device_rect(navigable->viewport_rect()).location()).to_type<int>();
    };
    // A screenshot larger than the compositor takes shows the part of the area at its top left.
    auto screenshot_size = [](DevicePixelRect const& rect) {
        auto size = rect.size().to_type<int>();
        return Gfx::IntSize { min(size.width(), Web::maximum_screenshot_dimension), min(size.height(), Web::maximum_screenshot_dimension) };
    };
    while (!m_screenshot_tasks.is_empty()) {
        auto task = m_screenshot_tasks.dequeue();
        if (task.node_id.has_value()) {
            auto const* layout_node = [&]() -> Layout::Node const* {
                auto* dom_node = DOM::Node::from_unique_id(*task.node_id);
                if (!dom_node)
                    return nullptr;
                // The screenshot reads the node's box as the page's own read of its document's render state.
                Layout::ForcedReadScope read { dom_node->document() };
                dom_node->document().update_layout(DOM::UpdateLayoutReason::ProcessScreenshot);
                return dom_node->layout_node(read);
            }();
            if (!layout_node || !Painting::has_committed_box(*layout_node)) {
                cancel_screenshot(task.request_id);
                continue;
            }
            CSSPixelRect border_box_rect_of_fragments;
            Layout::RustFFI::layout_script_paintable_border_box_rect_of_fragments(layout_node->document_host(), Layout::Node::slot_id(layout_node), &border_box_rect_of_fragments);
            auto rect = enclosing_device_rect(border_box_rect_of_fragments);
            // The box's client rect is where it shows in the viewport, past every scroll that moves it (or none, for a
            // fixed box).
            auto client_rect = Painting::bounding_client_rect(*layout_node, Painting::viewport_mapping(layout_node->document()));
            auto origin = enclosing_device_rect(client_rect).location().to_type<int>();
            HTML::PaintConfig paint_config { .canvas_fill_rect = rect.to_type<int>() };
            navigable->render_screenshot(task.request_id, screenshot_size(rect), paint_config, ignore_screenshot_result, origin);
        } else {
            Layout::ForcedReadScope read { *navigable->active_document() };
            navigable->active_document()->update_layout(DOM::UpdateLayoutReason::ProcessScreenshot);
            auto const* layout_node = navigable->active_document()->layout_node(read);
            VERIFY(layout_node && Painting::has_committed_box(*layout_node));
            auto scrollable_overflow_rect = Painting::scrollable_overflow_rect(*layout_node);
            auto rect = enclosing_device_rect(scrollable_overflow_rect.value());
            auto origin = task.origin == ScreenshotOrigin::Viewport ? Gfx::IntPoint {} : screenshot_origin(rect);
            HTML::PaintConfig paint_config { .paint_overlay = true, .canvas_fill_rect = rect.to_type<int>() };
            navigable->render_screenshot(task.request_id, screenshot_size(rect), paint_config, ignore_screenshot_result, origin);
        }
    }
}

Gfx::Palette Page::palette() const
{
    return m_client->palette();
}

static CSSPixelRect device_pixel_rect_in_css_pixels_ignoring_zoom(PageClient const& client, DevicePixelRect device_pixel_rect)
{
    auto scale = client.device_pixel_ratio();
    return {
        device_pixel_rect.x().value() / scale,
        device_pixel_rect.y().value() / scale,
        device_pixel_rect.width().value() / scale,
        device_pixel_rect.height().value() / scale
    };
}

// https://drafts.csswg.org/cssom-view-1/#web-exposed-screen-area
CSSPixelRect Page::web_exposed_screen_area() const
{
    // FIXME: 1. Let target be this’s relevant global object’s browsing context.
    // FIXME: 2. Let emulated screen area be the WebDriver BiDi emulated total screen area of target.
    // FIXME: 3. If emulated screen area is not null, return emulated screen area.

    // 4. Otherwise, return one of the following:
    //    - The area of the output device, in CSS pixels.
    //    - The area of the viewport, in CSS pixels.
    // NB: This is the area of the output device in CSS pixels at a zoom level of 1. Like Chrome and Safari, we leave the
    //     page zoom out of it, so zooming in doesn't make sites switch to their tablet or phone layouts.
    //     See: https://github.com/LadybirdBrowser/ladybird/pull/4084
    return device_pixel_rect_in_css_pixels_ignoring_zoom(*m_client, m_client->screen_rect());
}

// https://drafts.csswg.org/cssom-view-1/#web-exposed-available-screen-area
CSSPixelRect Page::web_exposed_available_screen_area() const
{
    // FIXME: 1. Let target be this’s relevant global object’s browsing context.
    // FIXME: 2. Let emulated screen area be the WebDriver BiDi emulated total screen area of target.
    // FIXME: 3. If emulated screen area is not null, return emulated screen area.

    // 4. Otherwise, return one of the following:
    //    - The available area of the rendering surface of the output device, in CSS pixels.
    //    - The area of the output device, in CSS pixels.
    //    - The area of the viewport, in CSS pixels.
    // NB: This is the available area of the output device, at a zoom level of 1 like web_exposed_screen_area().
    return device_pixel_rect_in_css_pixels_ignoring_zoom(*m_client, m_client->available_screen_rect());
}

CSS::PreferredColorScheme Page::preferred_color_scheme() const
{
    if (m_preferred_color_scheme_override_for_testing.has_value())
        return *m_preferred_color_scheme_override_for_testing;

    // Force-dark presents a dark preference, the way Android WebView's force-dark does (Chrome itself leaves the
    // preference alone and darkens per element): a page that can style itself dark does, the color-scheme opt-out keeps
    // the filter away from it, and only pages with no dark support get filtered.
    if (has_local_traversable() ? local_traversable()->force_dark_enabled() : m_force_dark_for_local_roots)
        return CSS::PreferredColorScheme::Dark;

    auto preferred_color_scheme = m_client->preferred_color_scheme();

    if (preferred_color_scheme == CSS::PreferredColorScheme::Auto)
        preferred_color_scheme = palette().is_dark() ? CSS::PreferredColorScheme::Dark : CSS::PreferredColorScheme::Light;

    return preferred_color_scheme;
}

CSS::PreferredContrast Page::preferred_contrast() const
{
    return m_client->preferred_contrast();
}

CSS::PreferredMotion Page::preferred_motion() const
{
    return m_client->preferred_motion();
}

CSSPixelPoint Page::device_to_css_point(DevicePixelPoint point) const
{
    return {
        point.x().value() / client().device_pixels_per_css_pixel(),
        point.y().value() / client().device_pixels_per_css_pixel(),
    };
}

DevicePixelPoint Page::css_to_device_point(CSSPixelPoint point) const
{
    return {
        point.x() * client().device_pixels_per_css_pixel(),
        point.y() * client().device_pixels_per_css_pixel(),
    };
}

DevicePixelRect Page::css_to_device_rect(CSSPixelRect rect) const
{
    return {
        rect.location().to_type<double>() * client().device_pixels_per_css_pixel(),
        rect.size().to_type<double>() * client().device_pixels_per_css_pixel(),
    };
}

CSSPixelRect Page::device_to_css_rect(DevicePixelRect rect) const
{
    auto scale = client().device_pixels_per_css_pixel();
    return {
        CSSPixels::nearest_value_for(rect.x().value() / scale),
        CSSPixels::nearest_value_for(rect.y().value() / scale),
        CSSPixels::floored_value_for(rect.width().value() / scale),
        CSSPixels::floored_value_for(rect.height().value() / scale),
    };
}

CSSPixelSize Page::device_to_css_size(DevicePixelSize size) const
{
    auto scale = client().device_pixels_per_css_pixel();
    return {
        CSSPixels::floored_value_for(size.width().value() / scale),
        CSSPixels::floored_value_for(size.height().value() / scale),
    };
}

DevicePixelRect Page::enclosing_device_rect(CSSPixelRect rect) const
{
    auto scale = client().device_pixels_per_css_pixel();
    return DevicePixelRect(
        floor(rect.x().to_double() * scale),
        floor(rect.y().to_double() * scale),
        ceil(rect.width().to_double() * scale),
        ceil(rect.height().to_double() * scale));
}

ChromeMetrics Page::chrome_metrics() const
{
    return ChromeMetrics { m_client->zoom_level() };
}

// https://w3c.github.io/pointerlock/#dfn-pointer-lock-state
// NB: A locked pointer stays where it was locked, in the document of the pointer-lock target, whose event handler makes
//     that target the target of the pointer's events. So the events of a locked pointer take the path of any other.
Page::MousePointer Page::mouse_pointer(HTML::LocalNavigable& root, DevicePixelPoint position, DevicePixelPoint screen_position)
{
    if (auto locked_pointer = PointerLock::locked_pointer(*this); locked_pointer.has_value()) {
        if (auto navigable = locked_pointer->target->document().navigable())
            return { navigable->event_handler(), locked_pointer->visual_viewport_position, locked_pointer->screen_position };
    }
    return { root.event_handler(), device_to_css_point(position), device_to_css_point(screen_position) };
}

EventResult Page::handle_mouseup(HTML::LocalNavigable& root, DevicePixelPoint position, DevicePixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers, Optional<RemoteInputEventTarget>* remote_target)
{
    // INTEROP: Releasing outside an iframe still ends selection and drag tracking in the child document where the
    //          interaction began, even when its mouseup went to another document.
    ScopeGuard reset_mouse_input_tracking = [&] {
        // NB: A release while another button stays pressed leaves the press going, whose last release ends it. A primary
        //     release still ends what only the primary button does, also where the mouseup could not reach.
        if (buttons != 0) {
            if (auto navigable = m_mouse_event_tracking_navigable; navigable && button == UIEvents::MouseButton::Primary)
                navigable->event_handler().end_primary_press({});
            return;
        }
        if (auto navigable = m_mouse_event_tracking_navigable) {
            m_mouse_event_tracking_navigable = nullptr;
            navigable->event_handler().reset_mouse_input_tracking({});
        }
    };
    GC::Ptr<HTML::LocalNavigable> middle_button_scrolling_navigable = m_middle_button_scrolling_navigable.ptr();
    auto pointer = mouse_pointer(root, position, screen_position);
    auto result = pointer.event_handler.handle_mouseup(pointer.position, pointer.screen_position, button, buttons, modifiers, remote_target);
    if (middle_button_scrolling_navigable && !middle_button_scrolling_navigable->has_been_destroyed())
        middle_button_scrolling_navigable->event_handler().end_middle_button_scroll_after_release_elsewhere({}, button);
    return result;
}

// NB: The input of these, which only tests send, goes to the top-level traversable. A page that hosts only frames of
//     another process has none, as its input comes through the UI process to one of its local roots, so it drops it.
EventResult Page::handle_mouseup(DevicePixelPoint position, DevicePixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers)
{
    if (!has_local_traversable())
        return EventResult::Dropped;
    return handle_mouseup(local_traversable(), position, screen_position, button, buttons, modifiers, nullptr);
}

EventResult Page::handle_mousedown(HTML::LocalNavigable& root, DevicePixelPoint position, DevicePixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers, int click_count, Optional<Web::ScrollbarDraggedByCompositor> const& scrollbar_dragged_by_compositor, Optional<RemoteInputEventTarget>* remote_target, bool ends_middle_button_scroll)
{
    // NB: A primary press while another button is held continues that press, which keeps its tracking.
    if (button == UIEvents::MouseButton::Primary && (buttons & ~button) == 0) {
        if (auto navigable = m_mouse_event_tracking_navigable)
            navigable->event_handler().reset_mouse_input_tracking({});
        m_mouse_event_tracking_navigable = nullptr;
    }

    if (auto scrolling = m_middle_button_scrolling_navigable; scrolling && !scrolling->has_been_destroyed()) {
        ends_middle_button_scroll = true;
        scrolling->event_handler().end_middle_button_scroll_for_press({});
    }
    TemporaryChange ending_scroll { m_press_ends_a_middle_button_scroll, ends_middle_button_scroll };
    auto pointer = mouse_pointer(root, position, screen_position);
    return pointer.event_handler.handle_mousedown(pointer.position, pointer.screen_position, button, buttons, modifiers, click_count, scrollbar_dragged_by_compositor, remote_target);
}

EventResult Page::handle_mousedown(DevicePixelPoint position, DevicePixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers, int click_count)
{
    if (!has_local_traversable())
        return EventResult::Dropped;
    return handle_mousedown(local_traversable(), position, screen_position, button, buttons, modifiers, click_count, {}, nullptr);
}

void Page::set_mouse_event_tracking_navigable(Badge<EventHandler>, HTML::LocalNavigable& navigable)
{
    m_mouse_event_tracking_navigable = navigable;
}

void Page::set_hover_reporting_navigable(Badge<EventHandler>, GC::Ptr<HTML::LocalNavigable> navigable)
{
    m_hover_reporting_navigable = navigable;
}

void Page::set_middle_button_scrolling_navigable(Badge<EventHandler>, GC::Ptr<HTML::LocalNavigable> navigable)
{
    m_middle_button_scrolling_navigable = navigable;
    if (navigable)
        m_middle_button_scroll_input_event_id = navigable->event_handler().handling_input_event_id();
    else if (auto id = exchange(m_middle_button_scroll_input_event_id, 0))
        client().page_did_stop_middle_button_scroll(id);
}

void Page::end_middle_button_scroll_for_press(u64 input_event_id)
{
    if (input_event_id != m_middle_button_scroll_input_event_id)
        return;
    if (auto scrolling = m_middle_button_scrolling_navigable; scrolling && !scrolling->has_been_destroyed())
        scrolling->event_handler().end_middle_button_scroll_for_press({});
}

// NB: A pointer capture ends as the pointer is locked, as if the page released it.
void Page::did_lock_pointer(DOM::Document& document)
{
    if (auto navigable = document.navigable())
        navigable->event_handler().release_mouse_pointer_capture({});
}

// NB: The hover catches up with where the pointer rests, which it did not follow while the pointer was locked.
void Page::did_unlock_pointer(DOM::Document& document)
{
    if (auto navigable = document.navigable())
        navigable->local_root()->event_handler().note_hover_may_be_stale_after_pointer_lock({});
}

EventResult Page::handle_mousemove(HTML::LocalNavigable& root, DevicePixelPoint position, DevicePixelPoint screen_position, unsigned buttons, unsigned modifiers, Optional<RemoteInputEventTarget>* remote_target)
{
    // A middle button scroll follows the pointer wherever it moves, whichever document the move goes to.
    if (auto navigable = m_middle_button_scrolling_navigable; navigable && !navigable->has_been_destroyed())
        navigable->event_handler().update_middle_button_scroll({}, device_to_css_point(screen_position));
    auto pointer = mouse_pointer(root, position, screen_position);
    return pointer.event_handler.handle_mousemove(pointer.position, pointer.screen_position, buttons, modifiers, remote_target);
}

EventResult Page::handle_mousemove(DevicePixelPoint position, DevicePixelPoint screen_position, unsigned buttons, unsigned modifiers)
{
    if (!has_local_traversable())
        return EventResult::Dropped;
    return handle_mousemove(local_traversable(), position, screen_position, buttons, modifiers, nullptr);
}

EventResult Page::handle_mouseleave(HTML::LocalNavigable& root)
{
    return root.event_handler().handle_mouseleave();
}

EventResult Page::handle_mouseleave()
{
    if (!has_local_traversable())
        return EventResult::Dropped;
    return handle_mouseleave(local_traversable());
}

EventResult Page::handle_mousecancel(HTML::LocalNavigable& root)
{
    // The press that is cancelled is tracked by the navigable it began in, which may be nested in the root.
    GC::Ptr<HTML::LocalNavigable> navigable = m_mouse_event_tracking_navigable.ptr();
    m_mouse_event_tracking_navigable = nullptr;
    if (!navigable)
        navigable = root;
    auto result = navigable->event_handler().handle_mousecancel();

    // The cancelled pointer has left the page, so no document in it hovers anything until the pointer moves again.
    (void)root.event_handler().handle_mouseleave();
    return result;
}

EventResult Page::handle_mousecancel()
{
    if (!has_local_traversable())
        return EventResult::Dropped;
    return handle_mousecancel(local_traversable());
}

static WebView::DictionaryLookupTextStyle dictionary_lookup_text_style_from_layout_node(Layout::Node const& layout_node, double scale)
{
    auto const& font = layout_node.first_available_font();
    return {
        .font_family = MUST(font.family().view().to_utf8()),
        .ui_point_size = font.pixel_size() * static_cast<float>(scale),
        .optical_size = font.variation_settings().get(Gfx::FourCC("opsz")),
        .weight = font.weight(),
        .slope = font.slope(),
    };
}

static Layout::Node const* layout_node_for_dictionary_lookup(DOM::Node const& node)
{
    Layout::ForcedReadScope read { node.document() };
    for (auto const* current = &node; current; current = current->parent_or_shadow_host_node()) {
        auto const* layout_node = current->layout_node(read);
        if (layout_node && layout_node->has_style_or_parent_with_style())
            return layout_node;
    }

    return nullptr;
}

static Optional<Gfx::IntPoint> dictionary_lookup_baseline_origin(DOM::Range const& range, Gfx::DoubleRect const& rect, Page& page, Layout::Node const& layout_node)
{
    auto navigable = range.start_container()->document().navigable();
    if (!navigable || rect.width() <= 0 || rect.height() <= 0)
        return {};

    auto const& font = layout_node.first_available_font();
    CSSPixelPoint baseline_origin {
        CSSPixels::nearest_value_for(rect.x()),
        CSSPixels::nearest_value_for(rect.y() + font.pixel_metrics().ascent),
    };
    return page.css_to_device_point(navigable->to_page_position(baseline_origin)).to_type<int>();
}

Optional<WebView::DictionaryLookup> Page::dictionary_lookup(Optional<DevicePixelPoint> position)
{
    auto navigable = hosted_focused_navigable();
    if (!navigable)
        return {};

    GC::Ptr<DOM::Range> range;
    Utf16String text;
    if (position.has_value()) {
        range = navigable->local_root()->event_handler().dictionary_lookup_range_at(device_to_css_point(*position));
        if (!range)
            return {};
        text = Utf16String::adopt_raw(DOM::RustFFI::rust_editing_serialize_range_as_plain_text_for_clipboard(range.ptr()));
    } else {
        text = navigable->selected_text();
        if (auto document = navigable->active_document())
            range = document->get_selection()->range();
    }
    if (text.is_empty())
        return {};

    // Computing the range's rect can update layout, which can replace the layout node found below.
    Optional<Gfx::DoubleRect> range_rect;
    if (range)
        range_rect = range->bounding_client_rect();

    auto const* layout_node = range ? layout_node_for_dictionary_lookup(range->start_container()) : nullptr;
    if (!layout_node) {
        if (auto document = navigable->active_document(); document && document->active_element())
            layout_node = layout_node_for_dictionary_lookup(*document->active_element());
    }

    WebView::DictionaryLookup lookup;
    lookup.text = text.to_utf8();
    if (layout_node) {
        // The word is drawn over the page as the user sees it, which the local root's visual viewport may magnify.
        auto scale = client().zoom_level();
        if (auto local_root_document = navigable->local_root()->active_document())
            scale *= local_root_document->visual_viewport()->scale();
        lookup.style = dictionary_lookup_text_style_from_layout_node(*layout_node, scale);
        if (range)
            lookup.baseline_origin = dictionary_lookup_baseline_origin(*range, *range_rect, *this, *layout_node);
    }
    return lookup;
}

UniqueNodeID Page::node_id_at_position(DevicePixelPoint position)
{
    // DevTools selects only elements, and its DOM tree leaves out whitespace-only text, so a hit on text resolves to
    // the element around it here.
    GC::Ptr<DOM::Node> node = local_traversable()->event_handler().target_node_for_mouse_position(device_to_css_point(position));
    while (node && !is<DOM::Element>(*node))
        node = node->parent_or_shadow_host();
    if (!node)
        return 0;

    return node->unique_id();
}

EventResult Page::handle_mousewheel(HTML::LocalNavigable& root, DevicePixelPoint position, DevicePixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers, double wheel_delta_x, double wheel_delta_y, double wheel_tick_120ths_x, double wheel_tick_120ths_y, Web::WheelDeltaPrecision wheel_delta_precision, Web::ScrollGesturePhase scroll_gesture_phase, bool async_scroll_performed_default_action, Optional<AsyncScrollOperation>* async_scroll_operation, Optional<RemoteInputEventTarget>* remote_target, Optional<Web::WheelGestureMark> wheel_gesture_mark)
{
    auto pointer = mouse_pointer(root, position, screen_position);
    return pointer.event_handler.handle_mousewheel(pointer.position, pointer.screen_position, button, buttons, modifiers, wheel_delta_x, wheel_delta_y, wheel_tick_120ths_x, wheel_tick_120ths_y, wheel_delta_precision, scroll_gesture_phase, async_scroll_performed_default_action, async_scroll_operation, remote_target, wheel_gesture_mark);
}

EventResult Page::handle_mousewheel(DevicePixelPoint position, DevicePixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers, double wheel_delta_x, double wheel_delta_y, double wheel_tick_120ths_x, double wheel_tick_120ths_y, Web::WheelDeltaPrecision wheel_delta_precision, Web::ScrollGesturePhase scroll_gesture_phase, bool async_scroll_performed_default_action, Optional<AsyncScrollOperation>* async_scroll_operation)
{
    if (!has_local_traversable())
        return EventResult::Dropped;
    return handle_mousewheel(local_traversable(), position, screen_position, button, buttons, modifiers, wheel_delta_x, wheel_delta_y, wheel_tick_120ths_x, wheel_tick_120ths_y, wheel_delta_precision, scroll_gesture_phase, async_scroll_performed_default_action, async_scroll_operation, nullptr, {});
}

EventResult Page::handle_drag_and_drop_event(HTML::LocalNavigable& root, DragEvent::Type type, DevicePixelPoint position, DevicePixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers, Vector<HTML::SelectedFile> files)
{
    return root.event_handler().handle_drag_and_drop_event(type, device_to_css_point(position), device_to_css_point(screen_position), button, buttons, modifiers, move(files));
}

EventResult Page::handle_drag_and_drop_event(DragEvent::Type type, DevicePixelPoint position, DevicePixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers, Vector<HTML::SelectedFile> files)
{
    if (!has_local_traversable())
        return EventResult::Dropped;
    return handle_drag_and_drop_event(local_traversable(), type, position, screen_position, button, buttons, modifiers, move(files));
}

EventResult Page::handle_pinch_event(HTML::LocalNavigable& root, PinchEvent const& event, Optional<RemoteInputEventTarget>* remote_target)
{
    // The compositor forwards its scroll updates ahead of the event. Listeners must see the zoom already presented.
    if (root.is_top_level_traversable())
        root.adopt_pending_async_scroll_offsets(Compositing::AsyncScrollUpdateFreshness::Pushed);
    return root.event_handler().handle_pinch_event(device_to_css_point(event.position), event, remote_target);
}

EventResult Page::handle_pinch_event(DevicePixelPoint position, unsigned modifiers, double scale)
{
    PinchEvent event {
        .position = position,
        .modifiers = static_cast<UIEvents::KeyModifier>(modifiers),
        .scale_delta = scale,
    };
    if (!has_local_traversable())
        return EventResult::Dropped;
    auto result = handle_pinch_event(local_traversable(), event, nullptr);
    if (result != EventResult::Accepted)
        return result;

    // NB: No UI process is there to ask for the zoom of an event left uncanceled.
    event.wheel_event_was_dispatched = true;
    return handle_pinch_event(local_traversable(), event, nullptr);
}

EventResult Page::handle_keydown(UIEvents::KeyCode key, unsigned modifiers, u32 code_point, bool repeat, bool should_insert_text, bool async_scroll_performed_default_action, ReadonlySpan<TextEditingCommand> editing_commands, bool native_editing_binding_resolved, Optional<u64> user_input_scroll_count_with_nothing_to_scroll, UIEvents::KeyCode physical_key, UIEvents::KeyCode unmodified_key)
{
    // The compositor forwards these updates ahead of keyboard events. Both DOM listeners and a main-thread
    // fallback default action must observe the offsets that have already been presented.
    auto navigable = hosted_focused_navigable();
    if (!navigable)
        return EventResult::Dropped;
    navigable->local_root()->adopt_pending_async_scroll_offsets(Compositing::AsyncScrollUpdateFreshness::Pushed);
    // NB: The compositor found nothing to scroll for this key, and left it here for content the page may have added
    //     past the end of a scroll range it knew. This thread may hear of the key late. Once the compositor has
    //     scrolled for later input, the key has been left behind, and scrolling for it now would go against that input.
    if (user_input_scroll_count_with_nothing_to_scroll.has_value()
        && navigable->local_root()->compositor_user_input_scroll_count() > *user_input_scroll_count_with_nothing_to_scroll)
        async_scroll_performed_default_action = true;
    return navigable->event_handler().handle_keydown(key, modifiers, code_point, repeat, should_insert_text, async_scroll_performed_default_action, editing_commands, native_editing_binding_resolved, physical_key, unmodified_key);
}

EventResult Page::handle_keyup(UIEvents::KeyCode key, unsigned modifiers, u32 code_point, bool repeat, UIEvents::KeyCode physical_key, UIEvents::KeyCode unmodified_key)
{
    auto navigable = hosted_focused_navigable();
    if (!navigable)
        return EventResult::Dropped;
    navigable->local_root()->adopt_pending_async_scroll_offsets(Compositing::AsyncScrollUpdateFreshness::Pushed);
    return navigable->event_handler().handle_keyup(key, modifiers, code_point, repeat, physical_key, unmodified_key);
}

void Page::handle_gamepad_connected(Gamepad::GamepadDescription const& description)
{
    for (auto const& root : local_roots())
        root->event_handler().handle_gamepad_connected(description);
}

void Page::handle_gamepad_updated(Gamepad::GamepadState const& state)
{
    for (auto const& root : local_roots())
        root->event_handler().handle_gamepad_updated(state);
}

void Page::handle_gamepad_disconnected(Gamepad::GamepadHandle handle)
{
    for (auto const& root : local_roots())
        root->event_handler().handle_gamepad_disconnected(handle);
}

void Page::invalidate_compositor_keyboard_scroll_state()
{
    if (!m_keyboard_scroll_state_is_current)
        return;
    m_keyboard_scroll_state_is_current = false;
    ++m_keyboard_scroll_state_generation;
    if (has_local_traversable() && local_traversable()->has_compositor_context()) {
        // No synchronous barrier is needed if the last publication already disabled keyboard scrolling.
        if (m_keyboard_scroll_state_is_scrollable)
            local_traversable()->compositor_context().invalidate_keyboard_scroll_state(m_keyboard_scroll_state_generation);
        local_traversable()->set_needs_repaint();
    }
}

void Page::invalidate_compositor_keyboard_scroll_state_for_document(DOM::Document const& document)
{
    if (has_local_traversable() && local_traversable()->active_document().ptr() == &document)
        invalidate_compositor_keyboard_scroll_state();
}

void Page::keyboard_scroll_event_path_changed(DOM::EventTarget const& target)
{
    if (m_keyboard_scroll_state_is_current && m_keyboard_scroll_event_path.contains([&](auto const& dependency) { return dependency.ptr().ptr() == &target; }))
        invalidate_compositor_keyboard_scroll_state();
}

void Page::keyboard_scroll_dom_tree_changed(DOM::Node const& subtree)
{
    if (!m_keyboard_scroll_state_is_current || !has_local_traversable())
        return;
    auto document = local_traversable()->active_document();
    if (!document || &subtree.document() != document.ptr())
        return;

    keyboard_scroll_event_path_changed(subtree);
    if (auto target = m_keyboard_scroll_dom_target.ptr(); target && subtree.is_shadow_including_inclusive_ancestor_of(*target))
        invalidate_compositor_keyboard_scroll_state();

    // With no focused area, inserting/replacing the body can change the event target even though the new body
    // was not in the previous snapshot's path.
    if (!document->focused_area() && !m_keyboard_scroll_event_path.is_empty()) {
        DOM::Node const* event_target = document->body() ?: &document->root();
        if (m_keyboard_scroll_event_path.first().ptr().ptr() != event_target)
            invalidate_compositor_keyboard_scroll_state();
    }
}

void Page::keyboard_scroll_editability_changed(DOM::Document& document)
{
    if (m_keyboard_scroll_state_is_current && has_local_traversable()
        && local_traversable()->active_document().ptr() == &document
        && m_keyboard_scroll_focus_is_editable != (DOM::RustFFI::rust_html_active_input_events_target(&document, nullptr) != nullptr))
        invalidate_compositor_keyboard_scroll_state();
}

Compositing::KeyboardScrollState Page::take_keyboard_scroll_state_for_compositor()
{
    if (!has_local_traversable() || !local_traversable()->has_compositor_context())
        return {};
    auto snapshot = local_traversable()->event_handler().keyboard_scroll_snapshot();
    m_keyboard_scroll_event_path = move(snapshot.event_path);
    m_keyboard_scroll_dom_target = snapshot.scroll_target;
    auto document = local_traversable()->active_document();
    m_keyboard_scroll_focus_is_editable = document && DOM::RustFFI::rust_html_active_input_events_target(document.ptr(), nullptr);
    auto state = snapshot.state;
    state.generation = m_keyboard_scroll_state_generation;
    m_keyboard_scroll_state_is_scrollable = state.target.has_value();
    m_keyboard_scroll_state_is_current = true;
    return state;
}

// A document's listeners only see the wheel events over that document, so they only hold back the wheel steps of its own
// navigable's context.
void Page::invalidate_compositor_wheel_event_listener_state(DOM::Document& document)
{
    ++m_wheel_event_listener_state_generation;
    document.set_wheel_event_listener_state_generation(m_wheel_event_listener_state_generation);

    if (auto navigable = document.navigable(); navigable && navigable->has_compositor_context())
        navigable->compositor_context().invalidate_wheel_event_listener_state(m_wheel_event_listener_state_generation);
}

void Page::update_needs_beforeunload_check()
{
    auto needs_beforeunload_check = [&] {
        if (!has_top_level_traversable())
            return true;

        // Each page reports the listeners of the documents it hosts.
        for (auto const& navigable : hosted_navigables()) {
            auto window = navigable->active_window();
            if (window && window->has_event_listener(HTML::EventNames::beforeunload))
                return true;
        }

        return false;
    }();

    if (m_needs_beforeunload_check == needs_beforeunload_check)
        return;

    m_needs_beforeunload_check = needs_beforeunload_check;
    client().page_did_change_needs_beforeunload_check(m_needs_beforeunload_check);
}

// Whether the user edited a document this page hosts, so that they would lose what they typed if the page went away.
void Page::update_had_user_edits()
{
    auto had_user_edits = false;
    for (auto const& navigable : hosted_navigables()) {
        // NB: A document that is leaving its navigable, such as that of a removed iframe, is still its active document.
        if (auto document = navigable->active_document(); document && document->navigable().ptr() == navigable.ptr() && document->had_user_edits()) {
            had_user_edits = true;
            break;
        }
    }

    if (m_had_user_edits == had_user_edits)
        return;

    m_had_user_edits = had_user_edits;
    client().page_did_change_had_user_edits(m_had_user_edits);
}

void Page::set_top_level_traversable(GC::Ref<HTML::Navigable> navigable)
{
    VERIFY(!m_top_level_traversable); // Replacement is not allowed!
    VERIFY(&navigable->page() == this);
    m_top_level_traversable = navigable;
    update_needs_beforeunload_check();
}

GC::Ref<HTML::Navigable> Page::top_level_traversable() const
{
    return *m_top_level_traversable;
}

bool Page::has_local_traversable() const
{
    return m_top_level_traversable && is<HTML::LocalNavigable>(*m_top_level_traversable);
}

GC::Ref<HTML::LocalNavigable> Page::local_traversable() const
{
    return as<HTML::LocalNavigable>(*m_top_level_traversable);
}

void Page::set_force_dark_for_local_roots(bool enabled)
{
    if (m_force_dark_for_local_roots == enabled)
        return;
    m_force_dark_for_local_roots = enabled;
    // NB: A local root can still be a stand-in that its remote parent doesn't list as a child yet, which local_roots()
    //     wouldn't find, so this sets it on every local navigable of the page.
    GC::RootVector<GC::Ref<HTML::LocalNavigable>> navigables;
    for (auto& navigable : HTML::all_local_navigables()) {
        if (&navigable.page() == this && !navigable.has_been_destroyed())
            navigables.append(navigable);
    }
    for (auto const& navigable : navigables)
        navigable->set_force_dark_enabled(enabled);
}

GC::RootVector<GC::Ref<HTML::LocalNavigable>> Page::local_roots() const
{
    GC::RootVector<GC::Ref<HTML::LocalNavigable>> roots;
    if (!m_top_level_traversable)
        return roots;
    Function<void(HTML::Navigable&)> collect = [&](HTML::Navigable& navigable) {
        if (navigable.has_been_destroyed())
            return;
        if (auto* local_navigable = as_if<HTML::LocalNavigable>(navigable)) {
            roots.append(*local_navigable);
            return;
        }
        for (auto const& child : as<HTML::RemoteNavigable>(navigable).children())
            collect(*child);
    };
    collect(*m_top_level_traversable);
    return roots;
}

Vector<GC::Root<HTML::LocalNavigable>> Page::hosted_navigables() const
{
    Vector<GC::Root<HTML::LocalNavigable>> navigables;
    for (auto const& root : local_roots())
        navigables.extend(root->hosted_inclusive_descendant_navigables());
    return navigables;
}

GC::Ptr<HTML::Navigable> Page::navigable_with_id(HTML::CrossProcessId id) const
{
    for (auto& navigable : HTML::all_local_navigables()) {
        if (navigable.id() == id && &navigable.page() == this && !navigable.has_been_destroyed())
            return navigable;
    }
    if (auto navigable = HTML::remote_navigable_with_id(*this, id); navigable && !navigable->has_been_destroyed())
        return navigable;
    return nullptr;
}

void Page::create_remote_navigable_graph(Vector<HTML::RemoteNavigableDescriptor> descriptors)
{
    VERIFY(!m_top_level_traversable);
    ensure_compositor_host();

    // The graph is every navigable of the tab, parents before children and siblings in creation order, every one of
    // them hosted by another process until this page begins hosting one.
    for (auto& descriptor : descriptors) {
        GC::Ptr<HTML::Navigable> parent;
        if (descriptor.parent_id.has_value()) {
            parent = HTML::remote_navigable_with_id(*this, *descriptor.parent_id);
            VERIFY(parent);
        }
        auto navigable = HTML::RemoteNavigable::create(*this, descriptor.id, parent, move(descriptor.replicated_state));
        if (parent)
            as<HTML::RemoteNavigable>(*parent).append_child(navigable);
        else
            set_top_level_traversable(navigable);
    }
    VERIFY(m_top_level_traversable);
}

// The page destroys a child before the UI process hears of it, and messages about that child, or about its subtree,
// can still be on their way here: a navigable the page no longer holds is left alone.
void Page::insert_remote_navigable(HTML::RemoteNavigableDescriptor descriptor)
{
    VERIFY(descriptor.parent_id.has_value());
    auto parent = HTML::remote_navigable_with_id(*this, *descriptor.parent_id);
    if (!parent)
        return;
    parent->append_child(HTML::RemoteNavigable::create(*this, descriptor.id, parent, move(descriptor.replicated_state)));
}

void Page::remove_remote_navigable(HTML::CrossProcessId id)
{
    auto navigable = HTML::remote_navigable_with_id(*this, id);
    if (!navigable)
        return;
    as<HTML::RemoteNavigable>(*navigable->parent()).remove_child(*navigable);
    navigable->set_has_been_destroyed();
    navigable->remove_from_all_remote_navigables();
}

void Page::update_remote_navigable(HTML::CrossProcessId id, HTML::ReplicatedNavigableState state)
{
    auto navigable = HTML::remote_navigable_with_id(*this, id);
    if (!navigable)
        return;
    navigable->set_replicated_state(move(state));
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#completely-finish-loading
void Page::content_navigable_completely_finished_loading(HTML::CrossProcessId id)
{
    // NB: The document completely finished loading in the process hosting it. Its container, whose document this page
    //     hosts, runs steps 4 and 5 here.
    auto navigable = HTML::remote_navigable_with_id(*this, id);
    if (!navigable)
        return;
    if (auto container = navigable->container())
        container->content_navigable_completely_finished_loading();
}

void Page::discard_provisional_navigable_of(HTML::RemoteNavigable& remote_navigable)
{
    auto navigable = remote_navigable.provisional_navigable();
    if (!navigable)
        return;
    remote_navigable.set_provisional_navigable(nullptr);
    navigable->clear_provisional_for();
    if (navigable->is_delaying_load_events())
        navigable->set_delaying_load_events(false);
    navigable->set_container({}, nullptr);
    // The tab's stand-in gives the page's traversable back to the RemoteNavigable it stood in for.
    if (m_top_level_traversable.ptr() == navigable.ptr()) {
        m_top_level_traversable = remote_navigable;
        update_needs_beforeunload_check();
        update_had_user_edits();
        retire_page_compositor_context(navigable->take_compositor_context());
    }
    navigable->set_has_been_destroyed();
    if (auto document = navigable->active_document())
        document->destroy_a_document_and_its_descendants();
    navigable->remove_from_all_local_navigables();
}

// A tab's traversable created before a view displayed it joins the group the UI process creates for the tab then.
void Page::set_browsing_context_group(u64 browsing_context_group_id)
{
    auto* traversable = as_if<HTML::LocalTraversableNavigable>(m_top_level_traversable.ptr());
    if (auto browsing_context = traversable ? traversable->active_browsing_context() : nullptr)
        browsing_context->set_browsing_context_group_id(browsing_context_group_id);
}

GC::Ref<HTML::LocalNavigable> Page::begin_hosting(HTML::CrossProcessId id, HTML::SessionHistoryEntryDescriptor const& current_history_entry)
{
    auto navigable = HTML::remote_navigable_with_id(*this, id);
    VERIFY(navigable && !navigable->has_been_destroyed());
    // A host chosen for the navigable's previous navigation, which never activated a document here.
    discard_provisional_navigable_of(*navigable);
    // The tab's document, or an isolated frame's. The tab's stand-in is the page's traversable from now on: the page
    // displays the tab through it until the document it populates activates, or the stand-in is discarded.
    if (!navigable->parent()) {
        auto stand_in = HTML::LocalTraversableNavigable::create_stand_in({}, *navigable, current_history_entry);
        auto const& replicated_state = navigable->replicated_state();
        auto& browsing_context = *stand_in->active_browsing_context();
        browsing_context.set_browsing_context_group_id(replicated_state.browsing_context_group_id);
        browsing_context.set_is_auxiliary(replicated_state.active_browsing_context_is_auxiliary);
        stand_in->set_is_created_by_web_content(replicated_state.top_level_is_created_by_web_content);
        stand_in->set_session_history_entry_count(replicated_state.top_level_session_history_entry_count);
        VERIFY(m_top_level_traversable.ptr() == navigable.ptr());
        m_top_level_traversable = stand_in;
        update_needs_beforeunload_check();
        update_had_user_edits();
        return stand_in;
    }
    return HTML::LocalNavigable::create_stand_in({}, *navigable, current_history_entry);
}

void Page::adopt_hosted(HTML::LocalNavigable& navigable)
{
    auto remote_navigable = navigable.provisional_for();
    VERIFY(remote_navigable && remote_navigable->provisional_navigable().ptr() == &navigable);

    if (auto container = remote_navigable->container()) {
        container->swap_content_navigable_to_local({}, navigable);
    } else if (auto parent = remote_navigable->parent()) {
        as<HTML::RemoteNavigable>(*parent).replace_child(*remote_navigable, navigable);
    } else {
        // The tab's stand-in has been the page's traversable since it began hosting the tab.
        VERIFY(m_top_level_traversable.ptr() == &navigable);
    }

    navigable.clear_provisional_for();
    remote_navigable->set_provisional_navigable(nullptr);
    remote_navigable->set_has_been_destroyed();
    remote_navigable->remove_from_all_remote_navigables();
}

void Page::discard_provisional_navigable(HTML::CrossProcessId id)
{
    if (auto navigable = HTML::remote_navigable_with_id(*this, id))
        discard_provisional_navigable_of(*navigable);
}

void Page::stop_hosting(HTML::CrossProcessId id, HTML::ReplicatedNavigableState state)
{
    auto navigable = navigable_with_id(id);
    if (!navigable)
        return;
    // The page retired the navigable when its document was unloaded. This is the state its next document activated
    // with.
    if (auto* remote_navigable = as_if<HTML::RemoteNavigable>(*navigable)) {
        remote_navigable->set_replicated_state(move(state));
        return;
    }
    stop_hosting(as<HTML::LocalNavigable>(*navigable), move(state));
}

void Page::stop_hosting(HTML::LocalNavigable& local_navigable, HTML::ReplicatedNavigableState state)
{
    // A stand-in for a lost document never took the navigable's node over.
    if (auto remote_navigable = local_navigable.provisional_for()) {
        discard_provisional_navigable_of(*remote_navigable);
        remote_navigable->set_replicated_state(move(state));
        return;
    }

    if (auto container = local_navigable.container()) {
        container->swap_content_navigable_to_remote({}, move(state));
        return;
    }

    // A local root: the RemoteNavigable takes its place among the children of its parent, whose document another
    // process hosts, or as the traversable of a page displaying the tab no longer.
    auto parent = local_navigable.parent();
    auto remote_navigable = HTML::RemoteNavigable::create(*this, local_navigable.id(), parent, move(state));
    // The container's page can destroy the navigable while its document activates here, after the UI process's walk
    // unloaded the document it displayed before: the document is unloaded now, as that walk would have.
    if (auto document = local_navigable.active_document()) {
        local_navigable.inform_the_navigation_api_about_child_navigable_destruction();
        document->unload();
    }
    // The WindowProxy scripts hold stays theirs.
    if (auto window_proxy = local_navigable.window_proxy_after_unload()) {
        remote_navigable->set_window_proxy(*window_proxy);
        window_proxy->set_window(remote_navigable->active_window());
    }
    if (parent) {
        as<HTML::RemoteNavigable>(*parent).replace_child(local_navigable, remote_navigable);
    } else {
        VERIFY(m_top_level_traversable.ptr() == &local_navigable);
        m_top_level_traversable = remote_navigable;
        retire_page_compositor_context(local_navigable.take_compositor_context());
    }
    local_navigable.set_has_been_destroyed();
    local_navigable.remove_from_all_local_navigables();
}

// https://fullscreen.spec.whatwg.org/#dom-element-requestfullscreen
GC::Ptr<HTML::LocalNavigable> Page::fullscreen_element_and_its_containers(GC::Ref<DOM::Element> element, Fullscreen::RequestType request_type, ElementIsRequestedElement element_is_requested_element)
{
    // 11. Let fullscreenElements be an ordered set initially consisting of this.
    auto fullscreen_elements = GC::Heap::the().allocate<GC::HeapVector<GC::Ref<DOM::Element>>>();
    fullscreen_elements->elements().append(element);

    // 12. While true:
    while (true) {
        // 1. Let last be the last item of fullscreenElements.
        auto last = fullscreen_elements->elements().last();

        // 2. Let container be last's node navigable's container.
        auto container = last->navigable()->container();

        // 3. If container is null, then break.
        if (!container)
            break;

        // 4. Append container to fullscreenElements.
        fullscreen_elements->elements().append(*container);
    }

    // 13. For each element in fullscreenElements:
    for (auto& fullscreen_element : fullscreen_elements->elements()) {
        // 1. Let doc be element's node document.
        auto& doc = fullscreen_element->document();

        // 2. If element is doc's fullscreen element, continue.
        if (doc.fullscreen_element() == fullscreen_element)
            continue;

        // 3. If element is this and this is an iframe element, then set element's iframe fullscreen flag.
        if (fullscreen_element == element && element_is_requested_element == ElementIsRequestedElement::Yes) {
            if (auto* iframe = as_if<HTML::HTMLIFrameElement>(*fullscreen_element))
                DOM::RustFFI::rust_html_iframe_element_set_fullscreen_flag(iframe);
        }

        // 4. Fullscreen element within doc.
        doc.fullscreen_element_within_doc(fullscreen_element, request_type);

        // 5. Append (fullscreenchange, element) to doc's list of pending fullscreen events.
        doc.append_pending_fullscreen_change(DOM::RustFFI::PendingFullscreenEventType::Change, fullscreen_element, request_type);
    }

    // NB: The walk stops at the navigable whose container another process holds. That process runs these steps for
    //     the container and the containers above it.
    auto last_navigable = fullscreen_elements->elements().last()->navigable();
    if (!last_navigable->container() && last_navigable->parent())
        return last_navigable;
    return nullptr;
}

// https://fullscreen.spec.whatwg.org/#exit-fullscreen
void Page::unfullscreen_descendant_documents(Vector<GC::Root<HTML::Navigable>> const& descendant_navigables)
{
    for (auto const& descendant : descendant_navigables) {
        auto* local_descendant = as_if<HTML::LocalNavigable>(*descendant);
        if (!local_descendant) {
            // NB: The document of a descendant hosted by another process is there, with its own descendants. The UI
            //     process has that process run these steps for it.
            auto& remote_descendant = as<HTML::RemoteNavigable>(*descendant);
            if (remote_descendant.parent() && is<HTML::LocalNavigable>(*remote_descendant.parent()))
                m_client->page_did_request_remote_document_unfullscreen(remote_descendant.id());
            continue;
        }
        auto descendant_doc = local_descendant->active_document();
        if (!descendant_doc)
            continue;
        auto fullscreen_element = descendant_doc->fullscreen_element();
        if (!fullscreen_element)
            continue;

        // 1. Append (fullscreenchange, descendantDoc's fullscreen element) to descendantDoc's list of pending
        //    fullscreen events.
        descendant_doc->append_pending_fullscreen_change(DOM::RustFFI::PendingFullscreenEventType::Change, *fullscreen_element, fullscreen_element->fullscreen_request_type());

        // 2. Unfullscreen descendantDoc.
        descendant_doc->unfullscreen();
    }
}

void Page::discard()
{
    if (m_has_been_discarded)
        return;
    m_has_been_discarded = true;

    // Nothing answers a dialog of a closed tab anymore, and the process's event loop stays paused while it is open.
    close_pending_dialog_of_discarded_page();

    // A tab closed while this page still displayed a document of it: the document goes without the unload the UI
    // process runs otherwise, as the documents of a top-level traversable being destroyed do.
    auto navigables = local_roots();
    if (navigables.is_empty()) {
        finish_discarding();
        return;
    }

    m_local_roots_left_to_discard = navigables.size();
    for (auto const& navigable : navigables) {
        auto detach_navigable = GC::create_function(heap(), GC::captures(*this, navigable), [](Page& page, GC::Ref<HTML::LocalNavigable> navigable) {
            navigable->set_has_been_destroyed();
            navigable->remove_from_all_local_navigables();
            if (--page.m_local_roots_left_to_discard == 0)
                page.finish_discarding();
        });

        // NB: The task destroying a document only runs while the document is fully active, so its navigable can only
        //     be detached after that task.
        auto document = navigable->active_document();
        if (document && !document->has_been_destroyed() && document->is_fully_active()) {
            document->destroy_a_document_and_its_descendants(detach_navigable);
            continue;
        }
        if (document && !document->has_been_destroyed())
            document->destroy();
        detach_navigable->function()();
    }
}

void Page::close_pending_dialog_of_discarded_page()
{
    switch (m_pending_dialog) {
    case PendingDialog::None:
        break;
    case PendingDialog::Alert:
        alert_closed();
        break;
    case PendingDialog::BeforeUnload:
        before_unload_closed(true);
        break;
    case PendingDialog::Confirm:
        confirm_closed(false);
        break;
    case PendingDialog::Prompt:
        prompt_closed({});
        break;
    }
}

void Page::finish_discarding()
{
    // The navigables of other processes this page held no longer stand for anything here, and a WindowProxy a script
    // of another page holds for one of them is closed.
    GC::RootVector<GC::Ref<HTML::RemoteNavigable>> remote_navigables;
    for (auto& remote_navigable : HTML::all_remote_navigables()) {
        if (&remote_navigable.page() == this)
            remote_navigables.append(remote_navigable);
    }
    for (auto& remote_navigable : remote_navigables) {
        remote_navigable->set_has_been_destroyed();
        remote_navigable->remove_from_all_remote_navigables();
    }
    client().page_did_close();
}

void Page::hold_navigable_being_destroyed(Badge<HTML::NavigableContainer>, GC::Ref<HTML::Navigable> navigable)
{
    m_navigables_being_destroyed.append(navigable);
}

void Page::release_navigable_being_destroyed(Badge<HTML::NavigableContainer>, HTML::Navigable& navigable)
{
    m_navigables_being_destroyed.remove_first_matching([&](auto const& held) { return held.ptr() == &navigable; });
}

HTML::HistoryExecutor& Page::history_executor()
{
    return *m_history_executor;
}

void Page::did_complete_window_rect_request(u64 completion_id)
{
    if (m_window_rect_observer)
        m_window_rect_observer->function()({ window_position(), window_size() }, completion_id);
}

void Page::did_receive_network_activity(Fetch::Engine::Event::TransportActivity const& network_activity)
{
    auto request_id = network_activity.request_id.value();
    network_activity.activity.visit(
        [&](Fetch::Engine::Event::TransportActivity::RequestStarted const& started) {
            auto referrer_policy = MUST(String::from_utf8(ReferrerPolicy::to_string(started.referrer_policy)));
            client().page_did_start_network_request(request_id, started.url, started.method, started.headers, started.body.bytes(), started.initiator_type, referrer_policy, started.is_navigation_request, started.priority);
        },
        [&](Fetch::Engine::Event::TransportActivity::ResponseHeaders const& headers) {
            client().page_did_receive_network_response_headers(request_id, headers.status_code, headers.reason_phrase, headers.headers, headers.cache_state);
        },
        [&](Fetch::Engine::Event::TransportActivity::ResponseBodyBytes const& body_bytes) {
            client().page_did_receive_network_response_body(request_id, body_bytes.bytes.bytes());
        },
        [&](Fetch::Engine::Event::TransportActivity::RequestFinished const& finished) {
            client().page_did_finish_network_request(request_id, finished.total_size, finished.timing_info, finished.network_error);
        });
}

// NB: The response is named as a member of the page, so that the function waiting for it captures only the page.
template<auto response>
static auto spin_event_loop_until_dialog_closed(Page& page, HTML::EventLoop* event_loop = nullptr, SourceLocation location = SourceLocation::current())
{
    auto& client = page.client();
    auto& responsible_event_loop = event_loop ? *event_loop : Web::HTML::current_settings_object().responsible_event_loop();
    auto pause_handle = responsible_event_loop.pause();

    Web::Platform::EventLoopPlugin::the().spin_until(GC::create_function(GC::Heap::the(), GC::captures(page), [](Page& page) {
        return (page.*response).has_value() || !page.client().is_connection_open();
    }));

    if (!client.is_connection_open()) {
        dbgln("WebContent client disconnected during {}. Exiting peacefully.", location.function_name());
        exit(0);
    }

    return (page.*response).release_value();
}

void Page::did_request_alert(Utf16String const& message)
{
    m_pending_dialog = PendingDialog::Alert;
    m_client->page_did_request_alert(message);

    if (!message.is_empty())
        m_pending_dialog_text = message;

    spin_event_loop_until_dialog_closed<&Page::m_pending_alert_response>(*this);
}

void Page::alert_closed()
{
    if (m_pending_dialog == PendingDialog::Alert) {
        m_pending_alert_response = Empty {};
        on_pending_dialog_closed();
    }
}

bool Page::did_request_before_unload(HTML::CrossProcessId check_id, String const& source, HTML::EventLoop& event_loop)
{
    m_pending_dialog = PendingDialog::BeforeUnload;
    m_client->page_did_request_before_unload(check_id, source);

    return spin_event_loop_until_dialog_closed<&Page::m_pending_before_unload_response>(*this, &event_loop);
}

void Page::before_unload_closed(bool accepted)
{
    if (m_pending_dialog == PendingDialog::BeforeUnload) {
        m_pending_before_unload_response = accepted;
        on_pending_dialog_closed();
    }
}

bool Page::did_request_confirm(Utf16String const& message)
{
    m_pending_dialog = PendingDialog::Confirm;
    m_client->page_did_request_confirm(message);

    if (!message.is_empty())
        m_pending_dialog_text = message;

    return spin_event_loop_until_dialog_closed<&Page::m_pending_confirm_response>(*this);
}

void Page::confirm_closed(bool accepted)
{
    if (m_pending_dialog == PendingDialog::Confirm) {
        m_pending_confirm_response = accepted;
        on_pending_dialog_closed();
    }
}

Optional<Utf16String> Page::did_request_prompt(Utf16String const& message, Utf16String const& default_)
{
    m_pending_dialog = PendingDialog::Prompt;
    m_client->page_did_request_prompt(message, default_);

    if (!message.is_empty())
        m_pending_dialog_text = message;

    return spin_event_loop_until_dialog_closed<&Page::m_pending_prompt_response>(*this);
}

void Page::prompt_closed(Optional<Utf16String> response)
{
    if (m_pending_dialog == PendingDialog::Prompt) {
        m_pending_prompt_response = move(response);
        on_pending_dialog_closed();
    }
}

// NB: A dialog blocks the whole tab, so every page of the tab holds the one a document of any of them opened.
void Page::did_open_dialog_in_another_process(PendingDialog dialog, Utf16String const& message)
{
    if (dialog == PendingDialog::None) {
        on_pending_dialog_closed();
        return;
    }

    m_pending_dialog = dialog;
    m_pending_dialog_text.clear();
    if (!message.is_empty())
        m_pending_dialog_text = message;
}

void Page::dismiss_dialog(GC::Ref<GC::Function<void()>> on_dialog_closed)
{
    m_on_pending_dialog_closed = on_dialog_closed;

    switch (m_pending_dialog) {
    case PendingDialog::None:
        break;
    case PendingDialog::Alert:
        m_client->page_did_request_accept_dialog();
        break;
    case PendingDialog::BeforeUnload:
    case PendingDialog::Confirm:
    case PendingDialog::Prompt:
        m_client->page_did_request_dismiss_dialog();
        break;
    }
}

void Page::accept_dialog(GC::Ref<GC::Function<void()>> on_dialog_closed)
{
    m_on_pending_dialog_closed = on_dialog_closed;

    switch (m_pending_dialog) {
    case PendingDialog::None:
        break;
    case PendingDialog::Alert:
    case PendingDialog::BeforeUnload:
    case PendingDialog::Confirm:
    case PendingDialog::Prompt:
        m_client->page_did_request_accept_dialog();
        break;
    }
}

void Page::on_pending_dialog_closed()
{
    m_pending_dialog = PendingDialog::None;
    m_pending_dialog_text.clear();

    if (m_on_pending_dialog_closed) {
        m_on_pending_dialog_closed->function()();
        m_on_pending_dialog_closed = nullptr;
    }
}

void Page::did_request_color_picker(GC::Weak<HTML::HTMLInputElement> target, Color current_color)
{
    if (m_pending_non_blocking_dialog == PendingNonBlockingDialog::None) {
        m_pending_non_blocking_dialog = PendingNonBlockingDialog::ColorPicker;
        m_value_before_color_picker = target ? Optional<Utf16String> { target->value() } : OptionalNone {};
        m_pending_non_blocking_dialog_target = move(target);

        m_client->page_did_request_color_picker(current_color);
    } else if (target && target.ptr() != m_pending_non_blocking_dialog_target.ptr()) {
        // NB: Another dialog is showing, so no picker opens for this input.
        target->set_is_open(false);
    }
}

void Page::color_picker_update(Optional<Color> picked_color, HTML::ColorPickerUpdateState state)
{
    if (m_pending_non_blocking_dialog == PendingNonBlockingDialog::ColorPicker) {
        if (state == HTML::ColorPickerUpdateState::Closed)
            m_pending_non_blocking_dialog = PendingNonBlockingDialog::None;

        if (m_pending_non_blocking_dialog_target) {
            auto& input_element = as<HTML::HTMLInputElement>(*m_pending_non_blocking_dialog_target);
            if (picked_color.has_value())
                input_element.did_pick_color(move(picked_color), state);
            else if (state == HTML::ColorPickerUpdateState::Closed)
                input_element.did_dismiss_color_picker(exchange(m_value_before_color_picker, {}));
            if (state == HTML::ColorPickerUpdateState::Closed)
                m_pending_non_blocking_dialog_target = nullptr;
        }
    }
}

void Page::did_request_date_picker(GC::Weak<HTML::HTMLInputElement> target, Utf16String input_type, Utf16String value, Utf16String minimum, Utf16String maximum)
{
    if (m_pending_non_blocking_dialog == PendingNonBlockingDialog::None) {
        m_pending_non_blocking_dialog = PendingNonBlockingDialog::DatePicker;
        m_pending_non_blocking_dialog_target = move(target);
        m_pending_date_picker_input_type = input_type;

        m_client->page_did_request_date_picker(move(input_type), move(value), move(minimum), move(maximum));
    } else if (target && target.ptr() != m_pending_non_blocking_dialog_target.ptr()) {
        // NB: Another dialog is showing, so no picker opens for this input.
        target->set_is_open(false);
    }
}

void Page::date_picker_closed(Optional<Utf16String> picked_value)
{
    if (m_pending_non_blocking_dialog != PendingNonBlockingDialog::DatePicker)
        return;
    m_pending_non_blocking_dialog = PendingNonBlockingDialog::None;
    auto requested_input_type = move(m_pending_date_picker_input_type);

    if (m_pending_non_blocking_dialog_target) {
        auto& input_element = as<HTML::HTMLInputElement>(*m_pending_non_blocking_dialog_target);
        m_pending_non_blocking_dialog_target = nullptr;
        // NB: A picker opened for another type of input gives a value that does not apply to this one.
        if (input_element.type() != requested_input_type)
            picked_value = {};
        input_element.did_pick_date(move(picked_value));
    }
}

void Page::did_request_file_picker(GC::Weak<HTML::HTMLInputElement> target, HTML::FileFilter const& accepted_file_types, HTML::AllowMultipleFiles allow_multiple_files)
{
    if (m_pending_non_blocking_dialog == PendingNonBlockingDialog::None) {
        m_pending_non_blocking_dialog = PendingNonBlockingDialog::FilePicker;
        m_pending_non_blocking_dialog_target = move(target);

        m_client->page_did_request_file_picker(accepted_file_types, allow_multiple_files);
    }
}

void Page::file_picker_closed(Span<HTML::SelectedFile> selected_files)
{
    if (m_pending_non_blocking_dialog == PendingNonBlockingDialog::FilePicker) {
        m_pending_non_blocking_dialog = PendingNonBlockingDialog::None;

        if (m_pending_non_blocking_dialog_target) {
            auto& input_element = as<HTML::HTMLInputElement>(*m_pending_non_blocking_dialog_target);
            input_element.did_select_files(selected_files);

            m_pending_non_blocking_dialog_target = nullptr;
        }
    }
}

bool Page::did_request_select_dropdown(HTML::HTMLElement& target, Vector<HTML::SelectItem> items)
{
    auto navigable = target.document().navigable();
    if (!navigable)
        return false;
    CSSPixelRect rect;
    DOM::RustFFI::rust_dom_element_bounding_client_rect(&target, &rect);

    // A picker left pending by a select that's gone, or by one in a document that's no longer fully active, blocks
    // nothing: That select can't take the choice.
    if (m_pending_non_blocking_dialog == PendingNonBlockingDialog::Select) {
        auto pending_target = m_pending_non_blocking_dialog_target.ptr();
        if (!pending_target || !pending_target->document().is_fully_active()) {
            m_pending_non_blocking_dialog = PendingNonBlockingDialog::None;
            m_pending_non_blocking_dialog_target = nullptr;
            m_select_dropdown_items.clear();
        }
    }

    // The select whose picker shows sends its options again when they change.
    bool updates_the_picker = m_pending_non_blocking_dialog == PendingNonBlockingDialog::Select && m_pending_non_blocking_dialog_target.ptr().ptr() == &target;
    if (m_pending_non_blocking_dialog != PendingNonBlockingDialog::None && !updates_the_picker)
        return false;
    // A choice comes back with the ID of the request that showed its picker, so one made in a picker that has since
    // closed doesn't reach the select of the next.
    if (!updates_the_picker)
        ++m_select_dropdown_request_id;
    m_pending_non_blocking_dialog = PendingNonBlockingDialog::Select;
    m_pending_non_blocking_dialog_target = GC::Weak<HTML::HTMLElement> { target };
    m_select_dropdown_items = items;
    auto style = target.computed_style();
    auto item_font_size = style ? style->font_size() : CSS::InitialValues::font_size();
    auto select_rect = navigable->to_page_rect(rect);
    if (is<HTML::HTMLInputElement>(target)) {
        m_last_select_dropdown_rect = Gfx::enclosing_int_rect(select_rect.to_type<float>() * client().device_pixels_per_css_pixel()).to_type<DevicePixels>();
    } else {
        m_last_select_dropdown_rect = css_to_device_rect(select_rect);
        m_last_select_dropdown_rect.set_bottom(css_to_device_point(select_rect.bottom_left()).y());
    }
    m_client->page_did_request_select_dropdown(m_select_dropdown_request_id, navigable->local_root()->id(), m_last_select_dropdown_rect, item_font_size, move(items));
    return true;
}

void Page::close_select_dropdown_of(HTML::HTMLElement const& select)
{
    if (m_pending_non_blocking_dialog != PendingNonBlockingDialog::Select || m_pending_non_blocking_dialog_target.ptr().ptr() != &select)
        return;
    m_pending_non_blocking_dialog = PendingNonBlockingDialog::None;
    m_pending_non_blocking_dialog_target = nullptr;
    m_select_dropdown_items.clear();
    m_client->page_did_close_select_dropdown();
}

void Page::select_dropdown_closed(u64 request_id, Optional<u32> const& selected_item_id)
{
    if (m_pending_non_blocking_dialog != PendingNonBlockingDialog::Select || request_id != m_select_dropdown_request_id)
        return;

    m_pending_non_blocking_dialog = PendingNonBlockingDialog::None;
    auto target = m_pending_non_blocking_dialog_target.ptr();
    m_pending_non_blocking_dialog_target = nullptr;
    auto items = move(m_select_dropdown_items);
    if (!target)
        return;

    if (auto* input = as_if<HTML::HTMLInputElement>(*target)) {
        input->set_is_open(false);
        for (auto const& item : items) {
            auto const& suggestion = item.get<HTML::DataListSuggestion>();
            if (suggestion.id == selected_item_id) {
                input->did_choose_data_list_suggestion(suggestion.value);
                break;
            }
        }
        return;
    }
    DOM::RustFFI::rust_html_select_did_select_item(&as<HTML::HTMLSelectElement>(*target), selected_item_id.has_value(), selected_item_id.value_or(0));
}

void Page::request_clipboard_entries_for_paste(ClipboardRequest request)
{
    auto request_id = m_next_clipboard_request_id++;
    m_pending_clipboard_requests.set(request_id, request);

    client().page_did_request_clipboard_entries_for_paste(request_id);
}

void Page::request_clipboard_entries(ClipboardRequest request, HTML::CrossProcessId reading_document_id)
{
    auto request_id = m_next_clipboard_request_id++;
    m_pending_clipboard_requests.set(request_id, request);

    client().page_did_request_clipboard_entries(request_id, reading_document_id);
}

void Page::retrieved_clipboard_entries(u64 request_id, Optional<Vector<Clipboard::SystemClipboardItem>> items)
{
    if (auto request = m_pending_clipboard_requests.take(request_id); request.has_value())
        (*request)->function()(move(items));
}

void Page::request_spell_check(Utf16String const& text, SpellCheckRequest request)
{
    auto request_id = m_next_spell_check_request_id++;
    m_pending_spell_check_requests.set(request_id, request);
    client().page_did_request_spell_check(request_id, text);
}

void Page::did_check_spelling(u64 request_id, Vector<SpellingError> errors)
{
    if (auto request = m_pending_spell_check_requests.take(request_id); request.has_value())
        (*request)->function()(move(errors));
    notify_spell_check_progress();
}

void Page::request_writing_suggestion(Utf16String const& text, u32 caret_offset, WritingSuggestionRequest request)
{
    auto request_id = m_next_writing_suggestion_request_id++;
    m_pending_writing_suggestion_requests.set(request_id, request);
    client().page_did_request_writing_suggestion(request_id, text, caret_offset);
    GC::RootVector callbacks { exchange(m_writing_suggestion_requested_callbacks, {}) };
    for (auto& callback : callbacks)
        callback->function()();
}

void Page::did_get_writing_suggestion(u64 request_id, Optional<WritingSuggestion> suggestion)
{
    if (auto request = m_pending_writing_suggestion_requests.take(request_id); request.has_value())
        (*request)->function()(move(suggestion));
    notify_writing_suggestion_progress();
}

void Page::when_writing_suggestion_requested(GC::Ref<GC::Function<void()>> callback)
{
    m_writing_suggestion_requested_callbacks.append(callback);
}

void Page::request_text_replacement(Utf16String const& text, TextReplacementRequest request)
{
    auto request_id = m_next_text_replacement_request_id++;
    m_pending_text_replacement_requests.set(request_id, request);
    client().page_did_request_text_replacement(request_id, text);
}

void Page::did_find_text_replacement(u64 request_id, Optional<TextReplacement> replacement)
{
    if (auto request = m_pending_text_replacement_requests.take(request_id); request.has_value())
        (*request)->function()(move(replacement));
    if (!m_pending_text_replacement_requests.is_empty())
        return;
    // No answer is left to find a word that a replacement moved.
    m_text_replacement_shifts.clear();
    GC::RootVector callbacks { exchange(m_text_replacements_settled_callbacks, {}) };
    for (auto& callback : callbacks)
        callback->function()();
}

void Page::record_text_replacement(DOM::Text const& text, size_t old_end, i64 delta)
{
    m_text_replacement_shifts.append({ text, old_end, delta, ++m_text_replacement_serial });
}

// Each recorded replacement is in the text as the ones before it left it, so they're applied in order.
i64 Page::text_replacement_shift_since(DOM::Text const& text, u64 serial, size_t position) const
{
    auto moved = static_cast<i64>(position);
    for (auto const& recorded : m_text_replacement_shifts) {
        if (recorded.serial > serial && recorded.text.ptr().ptr() == &text && static_cast<i64>(recorded.old_end) <= moved)
            moved += recorded.delta;
    }
    return moved - static_cast<i64>(position);
}

void Page::when_text_replacements_settled(GC::Ref<GC::Function<void()>> callback)
{
    if (!m_pending_text_replacement_requests.is_empty()) {
        m_text_replacements_settled_callbacks.append(callback);
        return;
    }
    callback->function()();
}

static bool writing_suggestions_are_settled(Page& page)
{
    if (page.has_pending_writing_suggestions())
        return false;
    for (auto const& navigable : page.hosted_navigables()) {
        if (auto document = navigable->active_document()) {
            if (!DOM::RustFFI::rust_editing_writing_suggestions_are_settled(document.ptr()))
                return false;
        }
    }
    return true;
}

void Page::when_writing_suggestions_settled(GC::Ref<GC::Function<void()>> callback)
{
    m_writing_suggestions_settled_callbacks.append(callback);
    notify_writing_suggestion_progress();
}

void Page::notify_writing_suggestion_progress()
{
    if (m_writing_suggestions_settled_callbacks.is_empty() || !writing_suggestions_are_settled(*this))
        return;
    GC::RootVector callbacks { exchange(m_writing_suggestions_settled_callbacks, {}) };
    for (auto& callback : callbacks)
        callback->function()();
}

static bool spell_checking_is_settled(Page& page)
{
    if (page.has_pending_spell_checks())
        return false;
    for (auto const& navigable : page.hosted_navigables()) {
        if (auto document = navigable->active_document()) {
            if (!DOM::RustFFI::rust_editing_spell_checking_is_settled(document.ptr()))
                return false;
        }
    }
    return true;
}

void Page::replace_context_menu_misspelling(Utf16String const& replacement)
{
    // A menu takes one action, so the misspelling it was opened on is used up here.
    if (!m_context_menu_misspelling.has_value())
        return;
    auto misspelling = m_context_menu_misspelling.release_value();
    auto text = misspelling.text.ptr();
    if (!text)
        return;
    // The text may have changed while the menu was open; replace only the word the menu was for.
    auto data = text->data().utf16_view();
    if (misspelling.end > data.length_in_code_units()
        || data.substring_view(misspelling.start, misspelling.end - misspelling.start) != misspelling.word.utf16_view())
        return;
    auto& document = text->document();
    auto* navigable = as_if<HTML::LocalNavigable>(document.navigable().ptr());
    GC::Ptr<DOM::Node> target = DOM::RustFFI::rust_html_active_input_events_target(&document, text.ptr());
    if (!navigable || !target)
        return;
    DOM::RustFFI::rust_html_input_events_target_edit(target.ptr(), DOM::RustFFI::InputEventsTargetCommand::SetSelectionAnchor, text.ptr(), static_cast<u32>(misspelling.start), nullptr, nullptr, 0);
    DOM::RustFFI::rust_html_input_events_target_edit(target.ptr(), DOM::RustFFI::InputEventsTargetCommand::SetSelectionFocus, text.ptr(), static_cast<u32>(misspelling.end), nullptr, nullptr, 0);
    (void)navigable->event_handler().insert_replacement_text(replacement);
}

// The user told the spellchecker to ignore or learn a word. Its markers come off, and no answer marks it again, including
// the answers to checks that ran before the spellchecker knew.
void Page::accept_spelling_word(Utf16String const& word)
{
    m_accepted_spelling_words.set(word);
    for (auto const& navigable : hosted_navigables()) {
        if (auto document = navigable->active_document(); document && document->has_spelling_markers())
            DOM::RustFFI::rust_editing_remove_spelling_markers_for_word(document.ptr(), word.raw_identity());
    }
}

bool Page::is_accepted_spelling_word(Utf16View word) const
{
    return m_accepted_spelling_words.contains(Utf16String::from_utf16(word));
}

void Page::request_spelling_menu_action_for_testing(SpellingMenuActionForTesting action, u32 guess_index, GC::Ref<GC::Function<void(String)>> on_complete)
{
    m_on_spelling_menu_action_for_testing = on_complete;
    client().page_did_request_spelling_menu_action_for_testing(action, guess_index);
}

void Page::did_complete_spelling_menu_action_for_testing(String menu)
{
    if (auto callback = exchange(m_on_spelling_menu_action_for_testing, nullptr))
        callback->function()(move(menu));
}

void Page::when_spell_checking_settled(GC::Ref<GC::Function<void()>> callback)
{
    m_spell_checking_settled_callbacks.append(callback);
    notify_spell_check_progress();
}

void Page::notify_spell_check_progress()
{
    if (m_spell_checking_settled_callbacks.is_empty() || !spell_checking_is_settled(*this))
        return;
    GC::RootVector callbacks { exchange(m_spell_checking_settled_callbacks, {}) };
    for (auto& callback : callbacks)
        callback->function()();
}

// https://w3c.github.io/geolocation/#dfn-emulated-position-data
void Page::set_emulated_position_data(Geolocation::EmulatedPositionData data)
{
    m_emulated_position_data = data;

    GC::RootVector<GC::Ref<GC::Function<void()>>> observers;
    for (auto& observer : m_emulated_position_data_observers)
        observers.append(observer.value);
    for (auto& observer : observers)
        observer->function()();
}

void Page::set_emulated_position_data(Geolocation::CoordinatesData coordinates_data)
{
    set_emulated_position_data(Geolocation::GeolocationCoordinates::create(coordinates_data));
}

u64 Page::register_emulated_position_data_observer(GC::Ref<GC::Function<void()>> observer)
{
    auto observer_id = m_next_emulated_position_data_observer_id++;
    m_emulated_position_data_observers.set(observer_id, observer);
    return observer_id;
}

void Page::unregister_emulated_position_data_observer(u64 observer_id)
{
    m_emulated_position_data_observers.remove(observer_id);
}

void Page::request_permission(HTML::CrossProcessId requesting_document_id, Utf16String const& name, bool names_device, PermissionPromptCallback callback)
{
    auto request_id = m_next_permission_request_id++;
    m_pending_permission_requests.set(request_id, callback);
    client().page_did_request_permission(request_id, requesting_document_id, name, names_device);
}

void Page::permission_request_completed(u64 request_id, Web::Permissions::EffectiveState state)
{
    if (auto callback = m_pending_permission_requests.take(request_id); callback.has_value())
        callback.value()->function()(state);
}

void Page::request_display_capture(HTML::CrossProcessId requesting_document_id, ScreenCapture::SelectionOptions options, bool show_cursor, DisplayCaptureCallback callback)
{
    VERIFY(options.offer_monitors || options.offer_windows);
    auto request_id = m_next_display_capture_request_id++;
    m_pending_display_capture_requests.set(request_id, callback);
    client().page_did_request_display_capture(request_id, requesting_document_id, options, show_cursor);
}

void Page::display_capture_request_completed(u64 request_id, DisplayCaptureOutcome outcome)
{
    if (auto callback = m_pending_display_capture_requests.take(request_id); callback.has_value())
        callback.value()->function()(move(outcome));
}

void Page::add_unloading_canceled_check(Badge<HTML::CheckUnloadingCanceledState>, GC::Ref<HTML::CheckUnloadingCanceledState> check)
{
    m_unloading_canceled_checks.set(check);
}

void Page::remove_unloading_canceled_check(Badge<HTML::CheckUnloadingCanceledState>, GC::Ref<HTML::CheckUnloadingCanceledState> check)
{
    m_unloading_canceled_checks.remove(check);
}

void Page::register_showing_notification(u64 notification_id, GC::Ref<NotificationsAPI::Notification> notification)
{
    m_notifications_list.set(notification_id, notification);
}

void Page::unregister_notification(u64 notification_id)
{
    m_notifications_list.remove(notification_id);
}

void Page::notification_shown(u64 notification_id)
{
    if (auto notification = m_notifications_list.get(notification_id); notification.has_value())
        (*notification)->did_show();
}

void Page::notification_show_failed(u64 notification_id)
{
    if (auto notification = m_notifications_list.get(notification_id); notification.has_value())
        (*notification)->did_fail_to_show();
}

u64 Page::make_credential(HTML::CrossProcessId document_id, WebAuthentication::MakeCredentialRequest const& request, MakeCredentialCallback callback)
{
    auto request_id = m_next_web_authentication_request_id++;
    m_pending_make_credential_requests.set(request_id, callback);
    m_documents_of_web_authentication_requests.set(request_id, document_id);
    client().page_did_request_make_credential(request_id, document_id, request);
    return request_id;
}

void Page::make_credential_completed(u64 request_id, WebAuthentication::MakeCredentialResult const& result)
{
    m_documents_of_web_authentication_requests.remove(request_id);
    if (auto callback = m_pending_make_credential_requests.take(request_id); callback.has_value())
        callback.value()->function()(result);
}

u64 Page::get_assertion(HTML::CrossProcessId document_id, WebAuthentication::GetAssertionRequest const& request, GetAssertionCallback callback)
{
    auto request_id = m_next_web_authentication_request_id++;
    m_pending_get_assertion_requests.set(request_id, callback);
    m_documents_of_web_authentication_requests.set(request_id, document_id);
    client().page_did_request_get_assertion(request_id, document_id, request);
    return request_id;
}

void Page::cancel_web_authentication_request(u64 request_id)
{
    m_documents_of_web_authentication_requests.remove(request_id);
    bool was_pending = m_pending_make_credential_requests.remove(request_id);
    was_pending |= m_pending_get_assertion_requests.remove(request_id);
    if (was_pending)
        client().page_did_cancel_web_authentication_request(request_id);
}

void Page::cancel_web_authentication_requests_of_document(HTML::CrossProcessId document_id)
{
    Vector<u64> request_ids;
    for (auto const& [request_id, document_of_request] : m_documents_of_web_authentication_requests) {
        if (document_of_request == document_id)
            request_ids.append(request_id);
    }
    for (auto request_id : request_ids) {
        // NB: The ceremony gets an answer, so that it lets go of what it holds for the request, such as the abort
        //     algorithm on a signal that can outlive the document.
        auto make_credential_callback = m_pending_make_credential_requests.take(request_id);
        auto get_assertion_callback = m_pending_get_assertion_requests.take(request_id);
        m_documents_of_web_authentication_requests.remove(request_id);
        if (!make_credential_callback.has_value() && !get_assertion_callback.has_value())
            continue;
        client().page_did_cancel_web_authentication_request(request_id);
        if (make_credential_callback.has_value())
            make_credential_callback.value()->function()(WebAuthentication::MakeCredentialResult { WebAuthentication::AuthenticatorError::NotAllowed });
        if (get_assertion_callback.has_value())
            get_assertion_callback.value()->function()(WebAuthentication::GetAssertionResult { WebAuthentication::AuthenticatorError::NotAllowed });
    }
}

void Page::get_assertion_completed(u64 request_id, WebAuthentication::GetAssertionResult const& result)
{
    m_documents_of_web_authentication_requests.remove(request_id);
    if (auto callback = m_pending_get_assertion_requests.take(request_id); callback.has_value())
        callback.value()->function()(result);
}

void Page::notification_clicked(u64 notification_id)
{
    if (auto notification = m_notifications_list.get(notification_id); notification.has_value())
        (*notification)->did_click();
}

void Page::notification_closed(u64 notification_id, bool by_user)
{
    if (auto notification = m_notifications_list.get(notification_id); notification.has_value())
        (*notification)->did_close(by_user);
}

void Page::notifications_document_destroyed(DOM::Document const& document)
{
    GC::RootVector<GC::Ref<NotificationsAPI::Notification>> abandoned;
    for (auto const& [id, notification] : m_notifications_list) {
        if (notification->document() == &document)
            abandoned.append(notification);
    }
    for (auto const& notification : abandoned)
        notification->abandon();
}

u64 Page::request_geolocation_position(HTML::CrossProcessId requesting_document_id, GeolocationPositionCallback callback, GeolocationRequestType type)
{
    // This is the browser-process bridge for the Geolocation spec's "try to acquire position data from the underlying system" step.
    auto request_id = m_next_geolocation_request_id++;
    m_pending_geolocation_requests.set(request_id, { callback, type, requesting_document_id });

    if (type == GeolocationRequestType::Watch) {
        client().page_did_start_geolocation_position_watch(request_id, requesting_document_id);
        return request_id;
    }

    if (!m_active_geolocation_request_id.has_value()) {
        m_active_geolocation_request_id = request_id;
        client().page_did_request_geolocation_position(request_id, requesting_document_id);
    }

    return request_id;
}

void Page::cancel_geolocation_position_request(u64 request_id)
{
    auto request = m_pending_geolocation_requests.take(request_id);
    if (!request.has_value())
        return;

    if (request->type == GeolocationRequestType::Watch) {
        client().page_did_stop_geolocation_position_watch(request_id);
        return;
    }

    if (m_active_geolocation_request_id != request_id)
        return;

    client().page_did_cancel_geolocation_position_request(request_id);
    m_active_geolocation_request_id = {};
    start_next_geolocation_position_request();
}

void Page::start_next_geolocation_position_request()
{
    for (auto const& entry : m_pending_geolocation_requests) {
        if (entry.value.type == GeolocationRequestType::OneShot) {
            m_active_geolocation_request_id = entry.key;
            client().page_did_request_geolocation_position(entry.key, entry.value.requesting_document_id);
            return;
        }
    }
}

void Page::receive_geolocation_position(u64 request_id, GeolocationPositionResult result)
{
    auto request = m_pending_geolocation_requests.get(request_id);
    if (!request.has_value())
        return;

    if (request->type == GeolocationRequestType::Watch) {
        auto callback = request->callback;
        if (result.has<Geolocation::GeolocationPositionErrorCode>()
            && result.get<Geolocation::GeolocationPositionErrorCode>() == Geolocation::GeolocationPositionErrorCode::PermissionDenied)
            m_pending_geolocation_requests.remove(request_id);
        callback->function()(result);
        return;
    }

    if (m_active_geolocation_request_id != request_id)
        return;

    m_active_geolocation_request_id = {};

    // A position, or a failure to get one, is the same answer for every document on the page, so the queued requests
    // complete with it too. A denial is the answer for the requesting document alone, so the others stay queued, and
    // the next of them is sent.
    auto denied = result.has<Geolocation::GeolocationPositionErrorCode>()
        && result.get<Geolocation::GeolocationPositionErrorCode>() == Geolocation::GeolocationPositionErrorCode::PermissionDenied;

    GC::RootVector<GeolocationPositionCallback> callbacks;
    Vector<u64> completed_request_ids;
    for (auto const& entry : m_pending_geolocation_requests) {
        if (entry.value.type != GeolocationRequestType::OneShot)
            continue;
        if (denied && entry.value.requesting_document_id != request->requesting_document_id)
            continue;
        callbacks.append(entry.value.callback);
        completed_request_ids.append(entry.key);
    }

    for (auto completed_request_id : completed_request_ids)
        m_pending_geolocation_requests.remove(completed_request_id);

    if (denied)
        start_next_geolocation_position_request();

    for (auto const& callback : callbacks)
        callback->function()(result);
}

// https://w3c.github.io/mediasession/#handle-media-session-action
void Page::handle_media_session_action(Bindings::MediaSessionAction action, Optional<double> seek_offset, Optional<double> seek_time, Optional<bool> fast_seek)
{
    auto document = m_active_media_session_tracker->active_document();
    if (!document)
        return;
    HTML::queue_global_task(HTML::Task::Source::UserInteraction, HTML::relevant_settings_object(*document), GC::create_function(heap(), GC::captures(*this, action, seek_offset, seek_time, fast_seek), [](auto& page, auto action, auto seek_offset, auto seek_time, auto fast_seek) {
        page.active_media_session_tracker().handle_action(action, seek_offset, seek_time, fast_seek);
    }));
}

void Page::register_media_element(Badge<HTML::HTMLMediaElement>, UniqueNodeID media_id)
{
    m_media_elements.append(media_id);
}

void Page::unregister_media_element(Badge<HTML::HTMLMediaElement>, UniqueNodeID media_id)
{
    m_media_elements.remove_all_matching([&](auto candidate_id) {
        return candidate_id == media_id;
    });
    m_active_media_session_tracker->media_element_unregistered(media_id);
}

void Page::for_each_media_element(Function<void(HTML::HTMLMediaElement&)> const& callback)
{
    for (auto media_id : m_media_elements) {
        if (auto* node = DOM::Node::from_unique_id(media_id))
            callback(as<HTML::HTMLMediaElement>(*node));
    }
}

Vector<GC::Root<HTML::HTMLVideoElement>> Page::video_elements_of(DOM::Document const& document)
{
    Vector<GC::Root<HTML::HTMLVideoElement>> video_elements;
    for_each_media_element([&](auto& media_element) {
        if (auto* video_element = as_if<HTML::HTMLVideoElement>(media_element); video_element && &video_element->document() == &document)
            video_elements.append(*video_element);
    });
    return video_elements;
}

bool Page::has_media_element_playing_audio(DOM::Document const& document) const
{
    for (auto media_id : m_media_elements) {
        auto* node = DOM::Node::from_unique_id(media_id);
        if (node && &node->document() == &document && as<HTML::HTMLMediaElement>(*node).is_playing_audio())
            return true;
    }
    return false;
}

void Page::sync_media_element_video_sink_ticking(ReadonlySpan<GC::Root<DOM::Document>> laid_out_documents)
{
    for_each_media_element([&](auto& media_element) {
        auto document_was_laid_out = any_of(laid_out_documents, [&](auto const& document) { return document.ptr() == &media_element.document(); });
        media_element.sync_video_sink_ticking(document_was_laid_out ? HTML::HTMLMediaElement::DocumentWasLaidOut::Yes : HTML::HTMLMediaElement::DocumentWasLaidOut::No);
    });
}

void Page::hold_screenshot_until_finished(Compositing::ScreenshotRequestId request_id, Function<void(Page&)> name_frame_again)
{
    m_screenshots_held_until_finished.set(request_id, move(name_frame_again));
}

void Page::screenshot_finished(Compositing::ScreenshotRequestId request_id)
{
    m_screenshots_held_until_finished.remove(request_id);
}

void Page::cancel_screenshot(Compositing::ScreenshotRequestId request_id)
{
    m_screenshots_held_until_finished.remove(request_id);
    client().page_did_cancel_screenshot(request_id);
}

void Page::when_compositor_reconnects(Function<void()> callback)
{
    if (!m_compositor_lost) {
        callback();
        return;
    }
    m_waiting_for_compositor_reconnection.append(move(callback));
}

void Page::did_lose_compositor()
{
    m_compositor_lost = true;
}

void Page::did_reconnect_compositor()
{
    m_compositor_lost = false;
}

void Page::did_finish_reconnecting_compositor()
{
    // The screenshots whose frames the callbacks below name are held anew, and aren't named twice.
    auto held_screenshots = exchange(m_screenshots_held_until_finished, {});

    // The relaunched process can be lost too, and what hasn't run by then waits again, ahead of anything queued since.
    auto callbacks = exchange(m_waiting_for_compositor_reconnection, {});
    for (size_t i = 0; i < callbacks.size(); ++i) {
        if (m_compositor_lost) {
            Vector<Function<void()>> still_waiting;
            for (; i < callbacks.size(); ++i)
                still_waiting.append(move(callbacks[i]));
            still_waiting.extend(move(m_waiting_for_compositor_reconnection));
            m_waiting_for_compositor_reconnection = move(still_waiting);
            for (auto& [request_id, name_frame_again] : held_screenshots)
                m_screenshots_held_until_finished.ensure(request_id, [&] { return move(name_frame_again); });
            return;
        }
        callbacks[i]();
    }

    for (auto& [_, name_frame_again] : held_screenshots)
        name_frame_again(*this);
}

void Page::restore_all_media_element_video_sinks()
{
    for_each_media_element([&](auto& media_element) {
        media_element.add_current_video_sink();
    });
}

void Page::detach_all_media_element_video_sinks_after_compositor_lost()
{
    for_each_media_element([&](auto& media_element) {
        media_element.detach_video_sink_edge();
    });
}

void Page::register_canvas_element(Badge<HTML::HTMLCanvasElement>, UniqueNodeID canvas_id)
{
    m_canvas_elements.append(canvas_id);
}

void Page::unregister_canvas_element(Badge<HTML::HTMLCanvasElement>, UniqueNodeID canvas_id)
{
    m_canvas_elements.remove_all_matching([&](auto candidate_id) {
        return candidate_id == canvas_id;
    });
}

template<typename Callback>
void Page::for_each_canvas_element(Callback&& callback)
{
    for (auto canvas_id : m_canvas_elements) {
        if (auto* node = DOM::Node::from_unique_id(canvas_id))
            callback(as<HTML::HTMLCanvasElement>(*node));
    }
}

void Page::enqueue_offscreen_canvas_placeholder_commit(HTML::OffscreenCanvas& offscreen_canvas)
{
    m_offscreen_canvases_pending_placeholder_commit.append(offscreen_canvas);
}

void Page::prepare_canvas_contexts_for_compositing()
{
    for_each_canvas_element([](auto& canvas_element) {
        canvas_element.prepare_for_compositing();
    });

    // Preparing only records commands and present markers into the shared
    // canvas command stream; flush it here so canvases reach the Compositor
    // even when nothing else repaints this rendering update.
    if (has_compositor_host())
        compositor_host().flush_canvas_2d_stream();

    GC::RootVector<GC::Ref<HTML::OffscreenCanvas>> offscreen_canvases { m_offscreen_canvases_pending_placeholder_commit.span() };
    m_offscreen_canvases_pending_placeholder_commit.clear();
    for (auto& offscreen_canvas : offscreen_canvases)
        offscreen_canvas->commit_to_placeholder();
}

void Page::restore_lost_webgl_contexts()
{
    web_webgl_restore_contexts_of_this_thread();
}

void Page::notify_all_canvas_elements_of_lost_backing_storage()
{
    restore_lost_webgl_contexts();
    for_each_canvas_element([](auto& canvas_element) {
        canvas_element.notify_compositor_backing_storage_lost();
    });
}

void Page::notify_all_webgl_contexts_lost()
{
    web_webgl_lose_contexts_of_this_thread();
}

void Page::record_context_menu_request(Badge<EventHandler>, ContextMenuRequest request)
{
    m_context_menu_request = request;
}

Optional<Page::ContextMenuRequest> Page::take_context_menu_request()
{
    auto request = m_context_menu_request;
    m_context_menu_request.clear();
    return request;
}

void Page::copy_context_menu_image()
{
    if (!m_image_context_menu_element_id.has_value())
        return;
    auto* image_element = as_if<HTML::HTMLImageElement>(DOM::Node::from_unique_id(*m_image_context_menu_element_id));
    if (!image_element)
        return;
    // NB: The copy holds the image's own pixels, which an image shown smaller than its natural size may only have once it
    //     is decoded at its full size, so that waits until the copy is asked for.
    auto frame = HTML::shown_image_of(*image_element)->default_frame();
    if (!frame.has_value())
        return;
    auto encoded = Gfx::PNGWriter::encode(*frame->bitmap_sharing_pixels());
    if (encoded.is_error())
        return;
    Vector<Clipboard::SystemClipboardRepresentation> representations;
    representations.empend("image/png"_string, ByteString { encoded.value().bytes() });
    // NB: The user copies the image, not the page, so the copy is not attributed to it.
    client().page_did_insert_clipboard_item({ move(representations) }, "unspecified"sv, {});
}

void Page::did_request_media_context_menu(UniqueNodeID media_id, HTML::CrossProcessId local_root_id, HTML::CrossProcessId navigable_id, CSSPixelPoint position, ByteString const& target, unsigned modifiers, MediaContextMenu const& menu, Optional<HTML::PreparedNavigationDescriptor> navigation, HTML::ResourceRequestSettings const& request_settings)
{
    m_media_context_menu_element_id = media_id;
    client().page_did_request_media_context_menu(local_root_id, navigable_id, position, target, modifiers, menu, move(navigation), request_settings);
}

void Page::toggle_media_play_state()
{
    auto media_element = media_context_menu_element();
    if (!media_element)
        return;

    if (media_element->potentially_playing())
        media_element->pause();
    else
        media_element->play_from_user_interaction();
}

void Page::toggle_media_mute_state()
{
    auto media_element = media_context_menu_element();
    if (!media_element)
        return;

    // AD-HOC: An execution context is required for Promise creation hooks.
    HTML::TemporaryExecutionContext execution_context { media_element->document().relevant_settings_object() };

    media_element->set_muted(!media_element->muted());
}

void Page::toggle_media_loop_state()
{
    auto media_element = media_context_menu_element();
    if (!media_element)
        return;

    // AD-HOC: An execution context is required for Promise creation hooks.
    HTML::TemporaryExecutionContext execution_context { media_element->document().relevant_settings_object() };

    if (media_element->has_attribute(HTML::AttributeNames::loop))
        media_element->remove_attribute(HTML::AttributeNames::loop);
    else
        media_element->set_attribute_value(HTML::AttributeNames::loop, Utf16String {});
}

void Page::toggle_media_statistics_state()
{
    auto media_element = media_context_menu_element();
    if (!media_element || !is<HTML::HTMLVideoElement>(*media_element))
        return;

    media_element->set_showing_statistics(!media_element->is_showing_statistics());
}

void Page::set_media_playback_rate(double playback_rate)
{
    auto media_element = media_context_menu_element();
    if (!media_element)
        return;

    media_element->set_playback_rate_from_user(playback_rate);
}

void Page::toggle_media_fullscreen_state()
{
    auto media_element = media_context_menu_element();
    if (!media_element)
        return;

    HTML::TemporaryExecutionContext execution_context { media_element->document().relevant_settings_object() };
    media_element->toggle_fullscreen();
}

void Page::toggle_media_picture_in_picture_state()
{
    auto* video_element = as_if<HTML::HTMLVideoElement>(media_context_menu_element().ptr());
    if (!video_element)
        return;

    auto& document = video_element->document();
    if (video_element->is_picture_in_picture_element()) {
        picture_in_picture_controller().enqueue_exit(document, nullptr);
        return;
    }

    // AD-HOC: An execution context is required for Promise creation hooks.
    HTML::TemporaryExecutionContext execution_context { document.relevant_settings_object() };

    // The request is the page's own, so a page that has changed since the menu opened can still reject it.
    auto promise = WebIDL::create_promise_for(document.relevant_settings_object());
    WebIDL::mark_promise_as_handled(promise);
    video_element->request_picture_in_picture(promise);
}

void Page::toggle_media_controls_state()
{
    auto media_element = media_context_menu_element();
    if (!media_element)
        return;

    HTML::TemporaryExecutionContext execution_context { media_element->document().relevant_settings_object() };

    if (media_element->has_attribute(HTML::AttributeNames::controls))
        media_element->remove_attribute(HTML::AttributeNames::controls);
    else
        media_element->set_attribute_value(HTML::AttributeNames::controls, Utf16String {});
}

// The browser's controls over a Picture-in-Picture window keep the controls of the player that its page shows up while
// they are hovered or pressed, as the player's own controls do.
void Page::set_picture_in_picture_window_controls_in_use(bool in_use)
{
    if (!has_local_traversable())
        return;
    auto document = local_traversable()->active_document();
    if (!document)
        return;

    document->for_each_in_inclusive_subtree_of_type<HTML::HTMLMediaElement>([&](auto& media_element) {
        media_element.set_picture_in_picture_window_controls_in_use(in_use);
        return TraversalDecision::Continue;
    });
}

GC::Ptr<HTML::HTMLMediaElement> Page::media_context_menu_element()
{
    if (!m_media_context_menu_element_id.has_value())
        return nullptr;

    auto* dom_node = DOM::Node::from_unique_id(*m_media_context_menu_element_id);
    if (dom_node == nullptr)
        return nullptr;

    if (!is<HTML::HTMLMediaElement>(dom_node))
        return nullptr;

    return static_cast<HTML::HTMLMediaElement*>(dom_node);
}

void Page::set_user_style(Utf16String source)
{
    // An empty user style is indistinguishable from having none, and shadow scopes only share style
    // caches while no user style is present, so setting an empty source clears it outright. This
    // matters across tests too: page state outlives the documents a test runner loads into it.
    if (source.is_empty())
        m_user_style_sheet_source = {};
    else
        m_user_style_sheet_source = move(source);
    invalidate_user_style();
}

void Page::invalidate_user_style()
{
    if (!has_top_level_traversable())
        return;

    // NB: The new user sheet is attached in place of the old one, which restyles the elements the rules of either
    //     match. It is attached now, so a style read before the next style update sees it pending. Its rules
    //     match in shadow trees as in the document, and the animations naming its @keyframes, which the document's
    //     scope publishes, are planned again, so no element of a shadow tree restyles for it otherwise.
    auto invalidate_document = [](DOM::Document& document) {
        document.invalidate_content_blocker_style_sheet();
        document.style_scope().invalidate_user_style_sheet();
        if (document.style_computer_if_created())
            CSS::record_non_author_stylesheets(document);
    };

    // Each page invalidates the documents it hosts.
    for (auto const& navigable : hosted_navigables()) {
        if (auto document = navigable->active_document())
            invalidate_document(*document);
    }
}

void Page::invalidate_style_for_preference_change()
{
    if (!has_top_level_traversable())
        return;

    auto invalidate_document = [](DOM::Document& document) {
        document.record_style_environment_change(DOM::StyleEnvironmentChange::ColorScheme | DOM::StyleEnvironmentChange::MediaFeatures);
        document.update_favicon(HTML::FaviconChangeCause::MediaQuery);
    };

    // Each page invalidates the documents it hosts.
    for (auto const& navigable : hosted_navigables()) {
        auto document = navigable->active_document();
        if (!document)
            continue;
        invalidate_document(*document);
        // AD-HOC: A document of a page that is never rendered evaluates its media queries and reports their changes
        //         without a rendering opportunity, as it would get none.
        if (m_is_never_rendered) {
            HTML::queue_global_task(HTML::Task::Source::DOMManipulation, HTML::relevant_settings_object(*document), GC::create_function(heap(), GC::captures(*document), [](auto& document) {
                document.evaluate_media_queries_and_report_changes();
            }));
        }
    }
    m_client->request_frame();
}

bool Page::content_blocking_enabled_for_url(Optional<URL::URL> const& url) const
{
    if (!m_content_blocking_enabled)
        return false;
    if (!url.has_value())
        return true;

    auto host = content_blocking_site(*url);
    return !host.has_value() || !m_content_blocking_disabled_sites.contains(*host);
}

void Page::set_content_blocking_policy(bool enabled, ReadonlySpan<String> disabled_sites)
{
    HashTable<String> sites;
    sites.ensure_capacity(disabled_sites.size());

    for (auto const& site : disabled_sites) {
        if (auto host = canonical_content_blocking_host(site); host.has_value())
            sites.set(host.release_value());
    }

    m_content_blocking_enabled = enabled;
    m_content_blocking_disabled_sites = move(sites);
    invalidate_user_style();
}

// The documents find-in-page searches: the active document, and then those of the navigables nested in it that this
// process hosts, in tree order.
Vector<GC::Root<DOM::Document>> Page::documents_to_search() const
{
    if (!has_local_traversable())
        return {};
    Vector<GC::Root<DOM::Document>> documents;
    for (auto const& navigable : local_traversable()->hosted_inclusive_descendant_navigables()) {
        if (auto document = navigable->active_document(); document && document->window())
            documents.append(*document);
    }
    return documents;
}

void Page::clear_selection()
{
    for (auto const& document : documents_to_search()) {
        auto selection = document->get_selection();
        if (!selection)
            continue;

        selection->remove_all_ranges();
    }
}

Page::FindInPageResult Page::perform_find_in_page_query(FindInPageQuery const& query, Optional<SearchDirection> direction)
{
    VERIFY(has_local_traversable());

    Vector<GC::Root<DOM::Range>> all_matches;

    auto active_match = find_in_page_active_match();
    // Find carries on from the selection in the document the user is in, which can be a nested one.
    auto search_start_range = [&]() -> GC::Ptr<DOM::Range> {
        GC::Ptr<DOM::Document> document = local_traversable()->active_document();
        if (auto focused_navigable = hosted_focused_navigable(); focused_navigable && focused_navigable->active_document())
            document = focused_navigable->active_document();
        if (auto selection = document ? document->get_selection() : nullptr; selection && selection->range())
            return selection->range();
        return active_match;
    }();
    auto search_starts_from_active_match = search_start_range && search_start_range == active_match;
    clear_selection();

    auto find_current_match_index = [this](DOM::BoundaryPoint const& boundary_point, auto const& matches) -> Optional<size_t> {
        // Always return the first match if there is no active query.
        if (!m_last_find_in_page_query.has_value())
            return 0;

        return matches.find_first_index_if([&](auto const& match) {
            auto position = DOM::position_of_boundary_point_relative_to_other_boundary_point_in_flat_tree(match->start(), boundary_point);
            return position.has_value() && *position != DOM::RelativeBoundaryPointPosition::Before;
        });
    };

    auto should_update_match_index = false;
    auto active_match_is_still_a_match = false;
    for (auto const& document : documents_to_search()) {
        auto matches = document->find_matching_text(query.string, query.case_sensitivity);
        if (search_start_range) {
            if (&search_start_range->start_container()->document() == document.ptr()) {
                auto boundary_point = direction == SearchDirection::Forward && !search_starts_from_active_match
                    ? search_start_range->end()
                    : search_start_range->start();
                auto new_match_index = find_current_match_index(boundary_point, matches);
                if (search_starts_from_active_match && new_match_index.has_value()) {
                    auto const& match = *matches[*new_match_index];
                    active_match_is_still_a_match = match.start_container() == active_match->start_container()
                        && match.start_offset() == active_match->start_offset()
                        && match.end_container() == active_match->end_container()
                        && match.end_offset() == active_match->end_offset();
                }
                should_update_match_index = true;
                // With no match after the boundary point in this document, the next one is the first match in the
                // documents that follow it.
                m_find_in_page_match_index = new_match_index.value_or(matches.size()) + all_matches.size();
            }
        } else if (GC::Ptr { document.ptr() } == local_traversable()->active_document()) {
            m_find_in_page_match_index = all_matches.size();
        }

        all_matches.extend(move(matches));
    }

    if (auto active_document = local_traversable()->active_document()) {
        if (m_last_find_in_page_url.serialize(URL::ExcludeFragment::Yes) != active_document->url().serialize(URL::ExcludeFragment::Yes)) {
            m_last_find_in_page_url = local_traversable()->active_document()->url();
            m_find_in_page_match_index = 0;
        }
    }

    if (direction.has_value() && should_update_match_index) {
        if (direction == SearchDirection::Forward) {
            if (active_match_is_still_a_match) {
                if (m_find_in_page_match_index >= all_matches.size() - 1) {
                    m_find_in_page_match_index = 0;
                } else {
                    m_find_in_page_match_index++;
                }
            }
        } else {
            if (m_find_in_page_match_index == 0) {
                m_find_in_page_match_index = all_matches.size() - 1;
            } else {
                m_find_in_page_match_index--;
            }
        }
    }

    update_find_in_page_active_match(all_matches);
    update_find_in_page_highlighted_matches(all_matches, query.highlight_all_matches || query.dim_page);
    set_find_in_page_dimmed_document(query.dim_page && !all_matches.is_empty() ? local_traversable()->active_document() : nullptr);
    if (auto current_match = find_in_page_active_match(); current_match && m_find_in_page_dimmed_document) {
        auto current_match_moved = !active_match || *active_match != *current_match;
        bounce_find_in_page_current_match(current_match_moved);
    }

    return Page::FindInPageResult {
        .current_match_index = m_find_in_page_match_index,
        .total_match_count = all_matches.size(),
    };
}

Page::FindInPageResult Page::find_in_page(FindInPageQuery const& query)
{
    if (!has_local_traversable())
        return {};

    if (query.string.is_empty()) {
        m_last_find_in_page_query = {};
        set_find_in_page_active_match(nullptr);
        set_find_in_page_dimmed_document(nullptr);
        clear_find_in_page_highlighted_matches_once_dim_has_faded();
        return {};
    }

    auto result = perform_find_in_page_query(query);

    m_last_find_in_page_query = query;
    m_last_find_in_page_url = local_traversable()->active_document()->url();

    return result;
}

Page::FindInPageResult Page::find_in_page_next_match()
{
    if (!(m_last_find_in_page_query.has_value() && has_local_traversable()))
        return {};

    auto result = perform_find_in_page_query(*m_last_find_in_page_query, SearchDirection::Forward);
    return result;
}

Page::FindInPageResult Page::find_in_page_previous_match()
{
    if (!(m_last_find_in_page_query.has_value() && has_local_traversable()))
        return {};

    auto result = perform_find_in_page_query(*m_last_find_in_page_query, SearchDirection::Backward);
    return result;
}

void Page::clear_find_in_page_active_match()
{
    set_find_in_page_active_match(nullptr);
}

void Page::find_in_page_end()
{
    set_find_in_page_dimmed_document(nullptr);
    clear_find_in_page_highlighted_matches_once_dim_has_faded();
    auto active_match = find_in_page_active_match();
    set_find_in_page_active_match(nullptr);
    if (!active_match || active_match->collapsed())
        return;

    // A match in the value of a text control that has a selection becomes the control's selection, which its caret
    // follows, rather than the document's.
    if (auto shadow_root = active_match->start_container()->containing_shadow_root()) {
        if (auto* control = as_if<HTML::FormAssociatedTextControlElement>(shadow_root->host())) {
            auto const* input = as_if<HTML::HTMLInputElement>(shadow_root->host());
            auto value_text = control->form_associated_element_to_text_node();
            if ((!input || input->selection_or_range_applies()) && value_text && active_match->start_container() == value_text && active_match->end_container() == value_text) {
                control->set_the_selection_range(active_match->start_offset(), active_match->end_offset());
                return;
            }
        }
    }

    auto selection = active_match->start_container()->document().get_selection();
    if (!selection || selection->range())
        return;
    auto start = active_match->start();
    auto end = active_match->end();
    MUST(selection->set_base_and_extent(start.node, start.offset, end.node, end.offset));
}

void Page::update_find_in_page_active_match(Vector<GC::Root<DOM::Range>> const& matches)
{
    if (matches.is_empty()) {
        set_find_in_page_active_match(nullptr);
        return;
    }

    if (m_find_in_page_match_index >= matches.size())
        m_find_in_page_match_index = 0;

    auto current_range = matches[m_find_in_page_match_index];
    set_find_in_page_active_match(current_range.ptr());

    auto& document = current_range->start_container()->document();
    if (!document.window())
        return;

    // NB: Scroll the matched text itself into view. An element around it can be wider than the viewport, as a <pre> of
    //     long lines is, and then scrolling it into view leaves the match where it is.
    document.update_layout(DOM::UpdateLayoutReason::RangeGetClientRects);
    DOM::web_dom_scroll_into_view(nullptr, current_range.ptr(), Bindings::ScrollBehavior::Instant, Bindings::ScrollLogicalPosition::Nearest, Bindings::ScrollLogicalPosition::Nearest);
}

void Page::update_find_in_page_highlighted_matches(Vector<GC::Root<DOM::Range>> const& matches, bool highlight_all_matches)
{
    GC::RootHashMap<DOM::Document*, GC::RootVector<GC::Ref<DOM::Range>>> matches_by_document;
    if (highlight_all_matches) {
        for (auto const& match : matches)
            matches_by_document.ensure(&match->start_container()->document()).append(*match);
    }
    for (auto& document : m_find_in_page_highlighted_documents) {
        if (document && !matches_by_document.contains(document.ptr().ptr()))
            document->set_find_in_page_highlighted_matches({});
    }
    m_find_in_page_highlighted_documents.clear();
    for (auto& [document, document_matches] : matches_by_document) {
        document->set_find_in_page_highlighted_matches(move(document_matches));
        m_find_in_page_highlighted_documents.append(*document);
    }
}

void Page::clear_find_in_page_highlighted_matches()
{
    update_find_in_page_highlighted_matches({}, false);
}

bool Page::has_find_in_page_highlighted_matches() const
{
    return any_of(m_find_in_page_highlighted_documents, [](auto const& document) {
        return document && !document->find_in_page_highlighted_matches().is_empty();
    });
}

static void repaint_find_in_page_dim(DOM::Document& document)
{
    document.set_needs_to_record_display_list_keeping_hit_test_items_on_screen();
    if (auto navigable = document.navigable())
        navigable->set_needs_repaint();
    document.page().client().request_frame();
}

bool Page::is_dimmed_for_find_in_page(DOM::Document const& document) const
{
    return m_find_in_page_dimmed_document.ptr().ptr() == &document;
}

void Page::stop_dimming_for_find_in_page()
{
    if (!m_find_in_page_dimmed_document)
        return;
    set_find_in_page_dimmed_document(nullptr);
    clear_find_in_page_highlighted_matches_once_dim_has_faded();
}

void Page::clear_find_in_page_highlighted_matches_once_dim_has_faded()
{
    if (m_find_in_page_dimmed_document || !m_find_in_page_dim_fade_start_time.has_value()) {
        clear_find_in_page_highlighted_matches();
        return;
    }
    m_find_in_page_clears_highlighted_matches_after_dim_fade = true;
}

void Page::set_find_in_page_dimmed_document(GC::Ptr<DOM::Document> document)
{
    GC::Ptr<DOM::Document> previous_document = m_find_in_page_dimmed_document.ptr();
    if (previous_document == document)
        return;
    auto fading_document = document ? document : previous_document;
    auto start_opacity = find_in_page_dim_opacity(*fading_document);
    m_find_in_page_dimmed_document = document;

    for (auto document_to_repaint : { previous_document, document }) {
        if (document_to_repaint) {
            document_to_repaint->note_find_in_page_dim_changed();
            repaint_find_in_page_dim(*document_to_repaint);
        }
    }

    fade_find_in_page_dim(*fading_document, start_opacity);
}

static constexpr auto FIND_IN_PAGE_ANIMATION_FRAME_INTERVAL = AK::Duration::from_milliseconds(16);
static constexpr auto FIND_IN_PAGE_DIM_FADE_DURATION = AK::Duration::from_milliseconds(200);
static constexpr auto FIND_IN_PAGE_CURRENT_MATCH_BOUNCE_DURATION = AK::Duration::from_milliseconds(120);

static bool animates_find_in_page_dim(Page const& page)
{
    return !HTML::Window::in_test_mode() && page.preferred_motion() != CSS::PreferredMotion::Reduce;
}

static float find_in_page_animation_progress(MonotonicTime start_time, AK::Duration duration)
{
    auto elapsed = MonotonicTime::now() - start_time;
    return clamp(elapsed.to_milliseconds() / static_cast<float>(duration.to_milliseconds()), 0.0f, 1.0f);
}

static void advance_find_in_page_animation(Optional<MonotonicTime>& start_time, AK::Duration duration, Core::Timer& timer, GC::Ptr<DOM::Document> document)
{
    if (!document || MonotonicTime::now() - *start_time >= duration) {
        start_time = {};
        timer.stop();
    }
    if (document)
        repaint_find_in_page_dim(*document);
}

void Page::fade_find_in_page_dim(DOM::Document& document, float start_opacity)
{
    m_find_in_page_dim_fade_start_time = {};
    m_find_in_page_clears_highlighted_matches_after_dim_fade = false;
    if (!animates_find_in_page_dim(*this)) {
        if (m_find_in_page_dim_fade_timer)
            m_find_in_page_dim_fade_timer->stop();
        return;
    }

    m_find_in_page_dim_fade_document = document;
    m_find_in_page_dim_fade_start_time = MonotonicTime::now();
    m_find_in_page_dim_fade_start_opacity = start_opacity;
    if (!m_find_in_page_dim_fade_timer) {
        m_find_in_page_dim_fade_timer = Core::Timer::create_repeating(FIND_IN_PAGE_ANIMATION_FRAME_INTERVAL, [this] {
            advance_find_in_page_animation(m_find_in_page_dim_fade_start_time, FIND_IN_PAGE_DIM_FADE_DURATION, *m_find_in_page_dim_fade_timer, m_find_in_page_dim_fade_document.ptr());
            if (!m_find_in_page_dim_fade_start_time.has_value() && exchange(m_find_in_page_clears_highlighted_matches_after_dim_fade, false))
                clear_find_in_page_highlighted_matches();
        });
    }
    m_find_in_page_dim_fade_timer->start();
}

float Page::find_in_page_dim_opacity(DOM::Document const& document) const
{
    auto opacity = is_dimmed_for_find_in_page(document) ? 1.0f : 0.0f;
    if (!is_fading_find_in_page_dim(document))
        return opacity;

    auto progress = find_in_page_animation_progress(*m_find_in_page_dim_fade_start_time, FIND_IN_PAGE_DIM_FADE_DURATION);
    return mix(m_find_in_page_dim_fade_start_opacity, opacity, progress);
}

bool Page::is_fading_find_in_page_dim(DOM::Document const& document) const
{
    return m_find_in_page_dim_fade_document.ptr().ptr() == &document && m_find_in_page_dim_fade_start_time.has_value();
}

void Page::bounce_find_in_page_current_match(bool current_match_moved)
{
    if (!animates_find_in_page_dim(*this))
        return;

    auto now = MonotonicTime::now();
    auto follows_previous_request = m_find_in_page_current_match_bounce_request_time.has_value()
        && now - *m_find_in_page_current_match_bounce_request_time < FIND_IN_PAGE_CURRENT_MATCH_BOUNCE_DURATION;
    m_find_in_page_current_match_bounce_request_time = now;

    if (!current_match_moved) {
        if (!m_find_in_page_current_match_bounce_start_time.has_value())
            start_find_in_page_current_match_bounce();
        return;
    }

    // A request that closely follows another bounces its match only if no other follows it.
    if (!follows_previous_request) {
        start_find_in_page_current_match_bounce();
        return;
    }

    if (m_find_in_page_current_match_bounce_start_time.has_value()) {
        m_find_in_page_current_match_bounce_start_time = {};
        m_find_in_page_current_match_bounce_timer->stop();
    }

    if (!m_find_in_page_current_match_deferred_bounce_timer) {
        m_find_in_page_current_match_deferred_bounce_timer = Core::Timer::create_single_shot(FIND_IN_PAGE_CURRENT_MATCH_BOUNCE_DURATION, [this] {
            if (m_find_in_page_dimmed_document && animates_find_in_page_dim(*this))
                start_find_in_page_current_match_bounce();
        });
    }
    m_find_in_page_current_match_deferred_bounce_timer->restart();
}

void Page::start_find_in_page_current_match_bounce()
{
    if (m_find_in_page_current_match_deferred_bounce_timer)
        m_find_in_page_current_match_deferred_bounce_timer->stop();
    m_find_in_page_current_match_bounce_start_time = MonotonicTime::now();
    if (!m_find_in_page_current_match_bounce_timer) {
        m_find_in_page_current_match_bounce_timer = Core::Timer::create_repeating(FIND_IN_PAGE_ANIMATION_FRAME_INTERVAL, [this] {
            advance_find_in_page_animation(m_find_in_page_current_match_bounce_start_time, FIND_IN_PAGE_CURRENT_MATCH_BOUNCE_DURATION, *m_find_in_page_current_match_bounce_timer, m_find_in_page_dimmed_document.ptr());
        });
    }
    m_find_in_page_current_match_bounce_timer->start();
}

float Page::find_in_page_current_match_scale(DOM::Document const& document) const
{
    if (!is_dimmed_for_find_in_page(document) || !m_find_in_page_current_match_bounce_start_time.has_value())
        return 1;

    auto progress = find_in_page_animation_progress(*m_find_in_page_current_match_bounce_start_time, FIND_IN_PAGE_CURRENT_MATCH_BOUNCE_DURATION);
    return 1 + 0.25f * (1 - abs(2 * progress - 1));
}

GC::Ptr<DOM::Range> Page::find_in_page_active_match()
{
    if (!m_find_in_page_active_match_document)
        return {};
    if (!m_find_in_page_active_match_document->is_fully_active()) {
        set_find_in_page_active_match(nullptr);
        return {};
    }
    m_find_in_page_active_match_document->collapse_find_in_page_active_match_if_its_text_changed();
    return m_find_in_page_active_match_document->find_in_page_active_match();
}

void Page::set_find_in_page_active_match(GC::Ptr<DOM::Range> active_match)
{
    GC::Ptr<DOM::Document> document = active_match ? &active_match->start_container()->document() : nullptr;
    if (auto previous_document = m_find_in_page_active_match_document.ptr(); previous_document && previous_document != document)
        previous_document->set_find_in_page_active_match(nullptr);
    m_find_in_page_active_match_document = document;
    if (document)
        document->set_find_in_page_active_match(active_match);
}

void Page::enqueue_fullscreen_enter(GC::Ref<DOM::Element> element, GC::Ref<DOM::Document> pending_doc, DOM::RequestFullscreenError error, GC::Ptr<WebIDL::Promise> promise, Fullscreen::RequestType request_type)
{
    m_pending_fullscreen_operations.enqueue(PendingFullscreenEnter { element, pending_doc, error, promise, request_type });
    // NB: If this request is first in line and must wait for the UI process, we can send it while the caller's
    //     script is still running. Processing stops at step 8 until the UI process answers.
    if (m_pending_fullscreen_operations.size() == 1
        && error == DOM::RequestFullscreenError::False
        && m_viewport_is_fullscreen == ViewportIsFullscreen::No) {
        process_pending_fullscreen_operations();
        return;
    }

    // NB: Otherwise defer processing so we don't settle the promise synchronously.
    Platform::EventLoopPlugin::the().deferred_invoke(GC::create_function(GC::Heap::the(), GC::captures(*this), [](Page& self) {
        self.process_pending_fullscreen_operations();
    }));
}

void Page::enqueue_fullscreen_exit(GC::Ref<DOM::Document> doc, bool resize, GC::Ptr<WebIDL::Promise> promise, Optional<HTML::CrossProcessId> requesting_navigable_id)
{
    m_pending_fullscreen_operations.enqueue(PendingFullscreenExit { doc, resize, promise, requesting_navigable_id });
    // NOTE: Processing is deferred because the spec says "run the remaining steps in parallel",
    //       meaning the caller's synchronous JS should complete before we process the operation.
    Platform::EventLoopPlugin::the().deferred_invoke(GC::create_function(GC::Heap::the(), GC::captures(*this), [](Page& self) {
        self.process_pending_fullscreen_operations();
    }));
}

void Page::process_pending_fullscreen_operations()
{
    // NOTE: Resolving/rejecting promises during processing may trigger JS microtasks that re-enter
    //       this function (e.g., JS calls exitFullscreen() after a requestFullscreen() promise resolves).
    //       The outer call's while loop will pick up newly enqueued items.
    if (m_processing_fullscreen_operations)
        return;
    m_processing_fullscreen_operations = true;
    ScopeGuard guard = [this] { m_processing_fullscreen_operations = false; };

    while (!m_pending_fullscreen_operations.is_empty()) {
        auto& front = m_pending_fullscreen_operations.head();

        auto processed = front.visit(
            [&](PendingFullscreenEnter& enter) -> bool {
                // https://fullscreen.spec.whatwg.org/#dom-element-requestfullscreen

                // NB: The process holding the container above this one runs steps 12 and 13 for the rest of the
                //     chain, and the promise waits for it.
                if (enter.container_chain == ContainerChain::InAnotherProcess)
                    return false;

                HTML::TemporaryExecutionContext context(enter.pending_doc->relevant_settings_object(), HTML::TemporaryExecutionContext::CallbacksEnabled::Yes);

                if (enter.container_chain == ContainerChain::NotStarted) {
                    // 8. If error is false, then resize pendingDoc's node navigable's top-level traversable's
                    //    active document's viewport's dimensions, optionally taking into account
                    //    options["navigationUI"]:
                    if (enter.error == DOM::RequestFullscreenError::False) {
                        if (m_viewport_is_fullscreen == ViewportIsFullscreen::No) {
                            if (!m_fullscreen_ipc_sent_to_ui) {
                                m_client->page_did_request_fullscreen_window();
                                m_fullscreen_ipc_sent_to_ui = true;
                            }
                            // NB: Stop processing here and wait for a change in the fullscreen state if we aren't
                            //     in the desired state yet.
                            return false;
                        }

                        // 9. If any of the following conditions are false, then set error to true:
                        //    * This's node document is pendingDoc.
                        //    * The fullscreen element ready check for this returns true.
                        if (enter.element->owner_document() != GC::Ptr { enter.pending_doc.ptr() })
                            enter.error = DOM::RequestFullscreenError::ElementNodeDocIsNotPendingDoc;
                        else if (!enter.element->is_element_ready_for_fullscreen())
                            enter.error = DOM::RequestFullscreenError::ElementReadyCheckFailed;
                    }

                    // 10. If error is true:
                    if (enter.error != DOM::RequestFullscreenError::False) {
                        // 1. Append (fullscreenerror, this) to pendingDoc's list of pending fullscreen events.
                        enter.pending_doc->append_pending_fullscreen_change(DOM::RustFFI::PendingFullscreenEventType::Error, enter.element, enter.request_type);

                        // 2. Reject promise with a TypeError exception and terminate these steps.
                        if (enter.promise)
                            WebIDL::reject_promise(*enter.promise, WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, Utf16String::from_utf16(DOM::request_fullscreen_error_to_string(enter.error)) });
                        return true;
                    }

                    // 11 to 13.
                    if (auto hosted_root = fullscreen_element_and_its_containers(*enter.element, enter.request_type, ElementIsRequestedElement::Yes)) {
                        enter.container_chain = ContainerChain::InAnotherProcess;
                        enter.hosted_root_id = hosted_root->id();
                        m_client->page_did_request_container_fullscreen(hosted_root->id(), hosted_root->id(), enter.request_type);
                        return false;
                    }
                    enter.container_chain = ContainerChain::Complete;
                }

                // 14. Resolve promise with undefined
                if (enter.promise)
                    WebIDL::resolve_promise(*enter.promise);
                return true;
            },
            [&](PendingFullscreenExit& exit) -> bool {
                HTML::TemporaryExecutionContext context(exit.doc->relevant_settings_object(), HTML::TemporaryExecutionContext::CallbacksEnabled::Yes);

                // https://fullscreen.spec.whatwg.org/#exit-fullscreen

                // FIXME: 9. Run the fully unlock the screen orientation steps with doc.

                // 10. If resize is true, resize doc's viewport to its "normal" dimensions.
                if (exit.resize && m_viewport_is_fullscreen == ViewportIsFullscreen::Yes) {
                    if (!m_fullscreen_ipc_sent_to_ui) {
                        m_client->page_did_request_exit_fullscreen();
                        m_fullscreen_ipc_sent_to_ui = true;
                    }
                    // NB: Stop processing here and wait for a change in the fullscreen state if we aren't
                    //     in the desired state yet.
                    return false;
                }

                // 11. If doc's fullscreen element is null, then resolve promise with undefined and terminate these
                //     steps.
                if (!exit.doc->fullscreen_element()) {
                    if (exit.promise)
                        WebIDL::resolve_promise(*exit.promise);
                    if (exit.requesting_navigable_id.has_value())
                        m_client->page_did_complete_container_unfullscreen(*exit.requesting_navigable_id);
                    return true;
                }

                // 12. Let exitDocs be the result of collecting documents to unfullscreen given doc.
                auto exit_docs = exit.doc->collect_documents_to_unfullscreen();

                // NB: The collection stops at the document whose container another process holds. That process
                //     continues it from the container, and this exit waits for it: the resize the process holding
                //     the top-level traversable decides on comes before any document leaves fullscreen.
                if (exit.container_chain == ContainerChain::NotStarted) {
                    auto& last_exit_doc = exit_docs->elements().last();
                    auto navigable = last_exit_doc->navigable();
                    if (last_exit_doc->is_simple_fullscreen_document() && navigable && !navigable->container() && navigable->parent()) {
                        exit.container_chain = ContainerChain::InAnotherProcess;
                        exit.hosted_root_id = navigable->id();
                        m_client->page_did_request_container_unfullscreen(navigable->id());
                        return false;
                    }
                    exit.container_chain = ContainerChain::Complete;
                }
                if (exit.container_chain == ContainerChain::InAnotherProcess)
                    return false;

                // 13. Let descendantDocs be an ordered set consisting of doc's descendant navigables' active documents
                //     whose fullscreen element is non-null, if any, in tree order.
                // NB: A descendant's document can be hosted by another process, so its fullscreen element is checked
                //     where that document is, in step 15.
                auto descendant_navigables = exit.doc->descendant_navigables();

                // 14. For each exitDoc in exitDocs:
                for (auto& exit_doc : exit_docs->elements()) {
                    auto fullscreen_element = exit_doc->fullscreen_element();

                    // 1. Append (fullscreenchange, exitDoc's fullscreen element) to exitDoc's list of pending
                    //    fullscreen events.
                    exit_doc->append_pending_fullscreen_change(DOM::RustFFI::PendingFullscreenEventType::Change, *fullscreen_element, fullscreen_element->fullscreen_request_type());

                    // 2. If resize is true, unfullscreen exitDoc.
                    if (exit.resize)
                        exit_doc->unfullscreen();
                    // 3. Otherwise, unfullscreen exitDoc's fullscreen element.
                    else
                        exit_doc->unfullscreen_element(*exit_doc->fullscreen_element());
                }

                // 15. For each descendantDoc in descendantDocs:
                unfullscreen_descendant_documents(descendant_navigables);

                // 16. Resolve promise with undefined.
                if (exit.promise)
                    WebIDL::resolve_promise(*exit.promise);
                // NB: An exit continued for a document another process holds tells that process once the documents
                //     above it have left fullscreen.
                if (exit.requesting_navigable_id.has_value())
                    m_client->page_did_complete_container_unfullscreen(*exit.requesting_navigable_id);
                return true;
            });

        if (!processed)
            break;

        m_pending_fullscreen_operations.dequeue();
    }
}

void Page::set_viewport_is_fullscreen(ViewportIsFullscreen is_fullscreen)
{
    if (m_viewport_is_fullscreen == is_fullscreen)
        return;

    // NB: Resolving a fullscreen promise can run script that reads the new viewport dimensions immediately.
    if (has_local_traversable())
        local_traversable()->take_viewport_size_held_for_rendering_update_in_flight();

    m_viewport_is_fullscreen = is_fullscreen;
    m_fullscreen_ipc_sent_to_ui = false;
    process_pending_fullscreen_operations();
}

// AD-HOC: The UI process makes the window fullscreen only for user activation from input it delivered. A request it
//         refuses fails as one without transient activation does, instead of waiting for the window forever.
void Page::did_deny_fullscreen_window()
{
    if (!m_fullscreen_ipc_sent_to_ui || m_viewport_is_fullscreen == ViewportIsFullscreen::Yes || m_pending_fullscreen_operations.is_empty())
        return;
    auto* enter = m_pending_fullscreen_operations.head().get_pointer<PendingFullscreenEnter>();
    if (!enter || enter->container_chain != ContainerChain::NotStarted || enter->error != DOM::RequestFullscreenError::False)
        return;
    m_fullscreen_ipc_sent_to_ui = false;
    enter->error = DOM::RequestFullscreenError::NoTransientUserActivation;
    process_pending_fullscreen_operations();
}

void Page::container_fullscreen_complete(HTML::CrossProcessId hosted_root_id)
{
    if (m_pending_fullscreen_operations.is_empty())
        return;
    auto* enter = m_pending_fullscreen_operations.head().get_pointer<PendingFullscreenEnter>();
    if (!enter || enter->container_chain != ContainerChain::InAnotherProcess || enter->hosted_root_id != hosted_root_id)
        return;
    enter->container_chain = ContainerChain::Complete;
    process_pending_fullscreen_operations();
}

void Page::container_unfullscreen_complete(HTML::CrossProcessId hosted_root_id)
{
    if (m_pending_fullscreen_operations.is_empty())
        return;
    auto* exit = m_pending_fullscreen_operations.head().get_pointer<PendingFullscreenExit>();
    if (!exit || exit->container_chain != ContainerChain::InAnotherProcess || exit->hosted_root_id != hosted_root_id)
        return;
    exit->container_chain = ContainerChain::Complete;
    process_pending_fullscreen_operations();
}

Optional<MediaSession::MediaSessionState> PageClient::page_did_request_now_playing_state_for_testing()
{
    return {};
}

void PageClient::request_navigation_start(HTML::LocalNavigable&, URL::URL const&, Utf16String, Optional<HTML::NavigationStartRequest>)
{
    VERIFY_NOT_REACHED();
}

void PageClient::changing_navigable_history_job_reached_population(HTML::CrossProcessId, HTML::CrossProcessId, Optional<HTML::NavigationSourceSnapshot>)
{
    VERIFY_NOT_REACHED();
}

Audio::PlaybackGroupId PageClient::audio_context_playback_group()
{
    VERIFY_NOT_REACHED();
}

MediaClient::OwnedRemotePlaybackManager PageClient::create_media_playback_manager(MediaClient::PlaybackMode)
{
    VERIFY_NOT_REACHED();
}

void PageClient::rebind_media_playback_manager(MediaClient::RemotePlaybackManager const&)
{
    VERIFY_NOT_REACHED();
}

// The UI process asks for the language of the tab's document, which a page hosting it answers.
TranslationLanguageSample Page::translation_language_sample()
{
    TranslationLanguageSample sample;
    for (auto const& navigable : hosted_navigables()) {
        if (!navigable->is_top_level_traversable())
            continue;
        auto document = navigable->active_document();
        if (!document)
            break;
        if (auto* document_element = document->document_element()) {
            if (auto language = document_element->lang(); language.has_value() && !language->is_empty())
                sample.declared_language = language->to_utf8_but_should_be_ported_to_utf16();
        }
        // NB: The sample is the text in the tree, rather than the rendered text, so taking it never lays the page out: It's
        //     taken from every page that loads, and a layout would change when the page itself sees its layout happen.
        if (auto* body = document->body())
            sample.text = Utf16String::adopt_raw(DOM::RustFFI::rust_translation_language_sample_text(body));
        break;
    }
    return sample;
}

// NB: libweb_rust translates each document, see Rust/src/translation.rs.
void Page::start_document_translation(DOM::Document& document)
{
    auto started = DOM::RustFFI::rust_translation_start(&document, m_translation_source_language->bytes(), m_translation_target_language->bytes());
    document.update_has_mutation_listener();
    if (started)
        notify_translation_progress();
}

void Page::start_translation(String source_language, String target_language)
{
    if (is_translating())
        return;
    m_translation_source_language = move(source_language);
    m_translation_target_language = move(target_language);
    // NB: A document still loading starts too: The text its parser adds later is translated as the page adds it.
    for (auto const& navigable : hosted_navigables()) {
        if (auto document = navigable->active_document())
            start_document_translation(*document);
    }
    notify_translation_progress();
}

// The UI process stops the translation as the tab's document changes, and as the user shows the original. So the page
// forgets it, and the next document isn't translated unless the UI process asks again.
void Page::stop_translation()
{
    m_translation_source_language.clear();
    m_translation_target_language.clear();
    m_translation_units_in_flight.clear();
    for (auto const& navigable : hosted_navigables()) {
        if (auto document = navigable->active_document()) {
            DOM::RustFFI::rust_translation_forget(document.ptr());
            document->update_has_mutation_listener();
        }
    }
}

// A document that finishes loading in a translated page is translated too, e.g. an iframe's. The tab's own document is
// translated only as the UI process asks, since the translation applies to the document it was asked for.
void Page::did_completely_load_document(DOM::Document& document)
{
    auto navigable = document.navigable();
    if (is_translating() && navigable && !navigable->is_top_level_traversable())
        start_document_translation(document);
}

void Page::did_translate(TranslatedUnit unit)
{
    if (auto document = m_translation_units_in_flight.take(unit.id); document.has_value()) {
        if (auto strong_document = document->ptr()) {
            Vector<DOM::RustFFI::FfiTranslationRun> runs;
            if (unit.runs.has_value()) {
                for (auto const& run : *unit.runs)
                    runs.append({ run.text.raw_identity(), run.token, run.keep_as_is });
            }
            DOM::RustFFI::rust_translation_did_translate(strong_document.ptr(), unit.id, unit.runs.has_value(), runs.span());
        }
    }
    notify_translation_progress();
}

void Page::notify_translation_progress()
{
    // The translator takes one unit at a time, so only a few are sent ahead: The next one to send is picked when one
    // comes back, which is when the page may have scrolled, or changed.
    static constexpr size_t MAXIMUM_UNITS_IN_FLIGHT = 2;

    while (is_translating() && m_translation_units_in_flight.size() < MAXIMUM_UNITS_IN_FLIGHT) {
        GC::Ptr<DOM::Document> best_document;
        Optional<u64> best_unit_id;
        u64 best_priority = 0;
        for (auto const& navigable : hosted_navigables()) {
            auto document = navigable->active_document();
            if (!document)
                continue;
            u64 unit_id = 0;
            u64 priority = 0;
            if (DOM::RustFFI::rust_translation_next_candidate(document.ptr(), &unit_id, &priority) && (!best_unit_id.has_value() || priority < best_priority)) {
                best_unit_id = unit_id;
                best_priority = priority;
                best_document = document;
            }
        }
        if (!best_unit_id.has_value())
            break;
        TranslationUnit unit { *best_unit_id, {} };
        DOM::RustFFI::rust_translation_take_unit(best_document.ptr(), unit.id, &unit.runs, [](void* runs, size_t text, u32 token, bool keep_as_is) {
            static_cast<Vector<TranslationRun>*>(runs)->append({ Utf16String::from_raw(text), token, keep_as_is });
        });
        m_translation_units_in_flight.set(unit.id, *best_document);
        client().page_did_request_translation(unit);
    }

    if (m_translation_settled_callbacks.is_empty() || !is_translating() || !m_translation_units_in_flight.is_empty())
        return;
    for (auto const& navigable : hosted_navigables()) {
        if (auto document = navigable->active_document(); document && !DOM::RustFFI::rust_translation_is_settled(document.ptr()))
            return;
    }
    GC::RootVector callbacks { exchange(m_translation_settled_callbacks, {}) };
    for (auto& callback : callbacks)
        callback->function()();
}

extern "C" {

u64 web_page_allocate_translation_unit_id(DOM::Node const* document);
bool web_page_translation_viewport_rect(DOM::Node const* document, CSSPixelRect* rect);
void web_page_schedule_translation_rescan(DOM::Node const* node);
// For the Rust bindings of Internals, see Bindings/Rust/src/internals/internals.rs.
size_t web_page_client_make_request_for_testing(HTML::Window& window, ReadonlyBytes action, ReadonlySpan<size_t> arguments);
void web_page_client_request_extension_change_for_testing(HTML::Window& window, size_t action, size_t argument, GC::Cell& cell, void (*on_answer)(GC::Cell*, size_t answer));

u64 web_page_allocate_translation_unit_id(DOM::Node const* document)
{
    return const_cast<DOM::Document&>(document->document()).page().allocate_translation_unit_id();
}

bool web_page_translation_viewport_rect(DOM::Node const* document, CSSPixelRect* rect)
{
    auto navigable = document->document().navigable();
    if (!navigable)
        return false;
    *rect = navigable->viewport_rect();
    return true;
}

void web_page_schedule_translation_rescan(DOM::Node const* node)
{
    auto& document = const_cast<DOM::Document&>(node->document());
    HTML::queue_global_task(HTML::Task::Source::DOMManipulation, HTML::relevant_settings_object(document), GC::create_function(document.heap(), GC::captures(GC::Weak<DOM::Document> { document }), [](auto& document) {
        auto strong_document = document.ptr();
        if (strong_document && DOM::RustFFI::rust_translation_rescan(strong_document.ptr()))
            strong_document->page().notify_translation_progress();
    }));
}

// Has the page client of the window make the request of a test with the arguments, AK::Utf16Strings that the caller
// gives up, and gives up the answer, an AK::Utf16String.
size_t web_page_client_make_request_for_testing(HTML::Window& window, ReadonlyBytes action, ReadonlySpan<size_t> arguments)
{
    Vector<String> utf8_arguments;
    utf8_arguments.ensure_capacity(arguments.size());
    for (auto argument : arguments)
        utf8_arguments.unchecked_append(Utf16String::adopt_raw(argument).to_utf8());
    auto answer = window.page().client().page_did_make_request_for_testing(StringView { action }, utf8_arguments);
    return Utf16String::from_utf8_without_validation(answer.bytes_as_string_view()).into_raw();
}

// Has the page client of the window make the request of a test that the browser answers later, with the action and the
// argument, AK::Utf16Strings that the caller gives up. The answer, an AK::Utf16String that the callee gives up, calls
// back with the cell, which lives until then.
void web_page_client_request_extension_change_for_testing(HTML::Window& window, size_t action, size_t argument, GC::Cell& cell, void (*on_answer)(GC::Cell*, size_t answer))
{
    window.page().client().page_did_request_extension_change_for_testing(Utf16String::adopt_raw(action).to_utf8(), Utf16String::adopt_raw(argument).to_utf8(), GC::create_function(window.heap(), GC::captures(GC::Ref { cell }, on_answer), [](auto& cell, auto& on_answer, String answer) {
        on_answer(cell.ptr(), Utf16String::from_utf8(answer).into_raw());
    }));
}
}

void Page::request_translation_for_testing(String const& target_language)
{
    client().page_did_request_page_translation_for_testing(target_language);
}

void Page::when_translation_settled(GC::Ref<GC::Function<void()>> callback)
{
    m_translation_settled_callbacks.append(callback);
    notify_translation_progress();
}

NonnullRefPtr<Camera::CaptureStream::CreatePromise> PageClient::create_camera_capture_stream(StringView, Camera::StreamRequest)
{
    return Camera::CaptureStream::CreatePromise::rejected(Error::from_errno(EIO));
}

NonnullRefPtr<Audio::RecordStream::CreatePromise> PageClient::create_audio_record_stream(StringView, Audio::RecordStream::RecordCallback)
{
    VERIFY_NOT_REACHED();
}

void Page::set_listen_for_dom_mutations(bool listen_for_dom_mutations)
{
    m_listen_for_dom_mutations = listen_for_dom_mutations;
    update_documents_with_mutation_listeners();
}

void Page::set_accessibility_interested(bool accessibility_interested)
{
    m_accessibility_interested = accessibility_interested;
    update_documents_with_mutation_listeners();
}

void Page::update_documents_with_mutation_listeners()
{
    auto documents = HTML::main_thread_event_loop().documents_in_this_event_loop_matching([&](auto& document) {
        return &document.page() == this;
    });
    for (auto& document : documents)
        document->update_has_mutation_listener();
}

}
