/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16String.h>
#include <LibURL/RustIntegration.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Location.h>
#include <LibWeb/HTML/NavigableContainer.h>
#include <LibWeb/HTML/RemoteWindow.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/RenderingStats.h>
#include <LibWebCommon/HTML/SandboxingFlagSet.h>

// NB: The engine functions that the Rust bindings of the members of Window call. The Rust bindings check the this value
//     and pass the start of its cell, the DOM::EventTarget of the Window.

namespace Web::HTML {

static Window& as_window(DOM::EventTarget* target)
{
    return static_cast<Window&>(*target);
}

extern "C" {
bool web_html_window_associated_document_is_sandboxed_from_modals(DOM::EventTarget*);
size_t web_html_event_loop_termination_nesting_level();
void web_html_window_page_did_request_alert(DOM::EventTarget*, FlatPtr message);
bool web_html_window_page_did_request_confirm(DOM::EventTarget*, FlatPtr message);
bool web_html_window_page_did_request_prompt(DOM::EventTarget*, FlatPtr message, FlatPtr default_, FlatPtr* result);
void web_html_window_update_layout_that_sizes_viewport(DOM::EventTarget*);
void web_html_window_update_layout_for_viewport_scroll_offset(DOM::EventTarget*);
WindowProxy* web_html_remote_window_window(RemoteWindow const&);
Location* web_html_remote_window_location(RemoteWindow*);
void web_html_remote_window_close(RemoteWindow&);
bool web_html_remote_window_closed(RemoteWindow const&);
void web_html_remote_window_focus(RemoteWindow&);
u32 web_html_remote_window_length(RemoteWindow&);
WindowProxy* web_html_remote_window_top(RemoteWindow const&);
WindowProxy* web_html_remote_window_opener(RemoteWindow const&);
WindowProxy* web_html_remote_window_parent(RemoteWindow const&);
RemoteNavigable* web_html_remote_window_navigable(RemoteWindow*);
void web_html_remote_window_document_tree_child_navigables(RemoteWindow&, void* navigables, void (*on_navigable)(void*, Navigable*));
void web_html_remote_window_origin(RemoteWindow const&, void* origin, void (*on_origin)(void*, URL::FFI::FfiOrigin const*));
void web_html_window_did_request_animation_frame(DOM::EventTarget*, size_t callback_count);
void web_html_window_did_cancel_animation_frame(DOM::EventTarget*, size_t callback_count);
void web_html_run_animation_frame_steps(GC::Function<void(double)>&, double now);
}

bool web_html_window_associated_document_is_sandboxed_from_modals(DOM::EventTarget* target)
{
    return has_flag(as_window(target).associated_document().active_sandboxing_flag_set(), SandboxingFlagSet::SandboxedModals);
}

size_t web_html_event_loop_termination_nesting_level()
{
    return main_thread_event_loop().termination_nesting_level();
}

void web_html_window_page_did_request_alert(DOM::EventTarget* target, FlatPtr message)
{
    auto& window = as_window(target);
    window.page().did_request_alert(window.associated_document().id(), Utf16String::from_raw(message));
}

bool web_html_window_page_did_request_confirm(DOM::EventTarget* target, FlatPtr message)
{
    auto& window = as_window(target);
    return window.page().did_request_confirm(window.associated_document().id(), Utf16String::from_raw(message));
}

bool web_html_window_page_did_request_prompt(DOM::EventTarget* target, FlatPtr message, FlatPtr default_, FlatPtr* result)
{
    *result = 0;
    auto& window = as_window(target);
    auto answer = window.page().did_request_prompt(window.associated_document().id(), Utf16String::from_raw(message), Utf16String::from_raw(default_));
    if (!answer.has_value())
        return false;
    *result = answer.release_value().to_raw_leaked();
    return true;
}

Location* web_html_remote_window_location(RemoteWindow* remote_window)
{
    return remote_window->location().ptr();
}

void web_html_window_update_layout_that_sizes_viewport(DOM::EventTarget* window)
{
    as_window(window).associated_document().update_layout_that_sizes_viewport();
}

void web_html_window_update_layout_for_viewport_scroll_offset(DOM::EventTarget* window)
{
    as_window(window).associated_document().update_layout_for_viewport_scroll_offset();
}

WindowProxy* web_html_remote_window_window(RemoteWindow const& remote_window)
{
    return remote_window.window().ptr();
}

void web_html_remote_window_close(RemoteWindow& remote_window)
{
    remote_window.close();
}

bool web_html_remote_window_closed(RemoteWindow const& remote_window)
{
    return remote_window.closed();
}

void web_html_remote_window_focus(RemoteWindow& remote_window)
{
    remote_window.focus();
}

u32 web_html_remote_window_length(RemoteWindow& remote_window)
{
    return remote_window.length();
}

WindowProxy* web_html_remote_window_top(RemoteWindow const& remote_window)
{
    return const_cast<WindowProxy*>(remote_window.top().ptr());
}

WindowProxy* web_html_remote_window_opener(RemoteWindow const& remote_window)
{
    return remote_window.opener().ptr();
}

WindowProxy* web_html_remote_window_parent(RemoteWindow const& remote_window)
{
    return const_cast<WindowProxy*>(remote_window.parent().ptr());
}

RemoteNavigable* web_html_remote_window_navigable(RemoteWindow* remote_window)
{
    return remote_window->post_message_target().ptr();
}

void web_html_remote_window_document_tree_child_navigables(RemoteWindow& remote_window, void* navigables, void (*on_navigable)(void*, Navigable*))
{
    for (auto const& navigable : remote_window.document_tree_child_navigables())
        on_navigable(navigables, navigable.ptr());
}

void web_html_remote_window_origin(RemoteWindow const& remote_window, void* origin, void (*on_origin)(void*, URL::FFI::FfiOrigin const*))
{
    URL::RustIntegration::lend_origin_to_ffi(remote_window.origin(), [&](auto const& ffi_origin) { on_origin(origin, &ffi_origin); });
}

void web_html_window_did_request_animation_frame(DOM::EventTarget* target, size_t callback_count)
{
    auto& window = as_window(target);
    set_rendering_pending(window.associated_document(), RenderingPendingReason::ScheduledAnimationFrameCallbacks, callback_count);
    window.page().client().request_frame();
}

void web_html_window_did_cancel_animation_frame(DOM::EventTarget* target, size_t callback_count)
{
    set_rendering_pending(as_window(target).associated_document(), RenderingPendingReason::ScheduledAnimationFrameCallbacks, callback_count);
}

void web_html_run_animation_frame_steps(GC::Function<void(double)>& steps, double now)
{
    steps.function()(now);
}

}
