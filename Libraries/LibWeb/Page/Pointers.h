/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>
#include <LibCompositing/Types.h>
#include <LibGC/Forward.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Forward.h>
#include <LibWeb/UIEvents/MouseEvent.h>
#include <LibWebCommon/PixelUnits.h>

// The pointers of a navigable, which Bindings/Rust/src/page/pointers implements: the state of the mouse, the touches and
// the pens, and the events they fire. An EventHandler makes the cell as the first pointer reaches its navigable.
// NB: The structs hold cells as untyped pointers, which are only valid during the call they are passed to or from.

namespace Web {

struct MouseEventCoordinates {
    CSSPixelPoint page_offset;
    CSSPixelPoint visual_viewport_position;
    CSSPixelPoint viewport_position;
    CSSPixelPoint offset;

    UIEvents::PlatformPointerInput platform_input(CSSPixelPoint screen_position, u32 button, u32 buttons, u32 modifiers, i32 detail = 0) const
    {
        return { screen_position, page_offset, viewport_position, offset, {}, button, buttons, modifiers, detail };
    }
};

// The page that the mouse is on and the input event being handled.
struct MouseContext {
    u64 page_id;
    void* page_client;
    DOM::RustFFI::PageHoverLink const* hover_link;
    u64 input_event_id;
    u32 modifiers;
    bool handles_outdated_input;
    bool is_local_root;
};

enum class PointerEventType : u8 {
    PointerDown,
    PointerUp,
    PointerMove,
    PointerCancel,
};

struct MousePointerEvent {
    void* hit_test_target;
    void* mousedown_target;
    MouseEventCoordinates coordinates;
    CSSPixelPoint screen_position;
    CSSPixelPoint locked_movement;
    Compositing::RustFFI::NodeSlotId resize_handle;
    u32 button;
    u32 buttons;
    i32 click_count;
    PointerEventType event_type;
};

enum class PointerEventDispatchResult : u8 {
    RunDefaultActions,
    CancelledByPage,
    MouseEventPrevented,
};

struct DispatchedPointerEvent {
    // The node that captured the pointer as the event fired, which the event went to instead of the hit test target, if
    // any.
    void* pointer_capture_target;
    PointerEventDispatchResult result;
    // Whether the event ended a resize, which leaves the hover where the resize began.
    bool ended_resize;
};

struct MouseHoverState {
    // Whether the mouse, rather than a touch or a pen, moved the effective legacy mouse pointer position last.
    bool follows_mouse;
    bool is_captured;
    // Whether what the mouse was over was removed, which leaves it over an ancestor of that.
    bool left_a_removed_node;
};

enum class MouseRelease : u8 {
    PointerLock,
    PressEndedElsewhere,
};

// The input of a touch or a pen.
struct PointerInput {
    PointerProperties const* properties;
    CSSPixelPoint visual_viewport_position;
    CSSPixelPoint screen_position;
    u32 button;
    u32 buttons;
    u32 modifiers;
    MouseEvent::Type type;
};

struct PointerInputOutcome {
    // The navigable container whose content navigable, which is in another process, the input is for, if any.
    void* remote_container;
    CSSPixelPoint position_in_remote_container;
    // The link that a click activates, if any.
    void* activated_link;
};

// The content navigable of a navigable container.
struct ContentPointers {
    void* pointers;
    bool ignores_input;
    bool is_in_another_process;
};

extern "C" {

// Defined in Bindings/Rust/src/page/pointers/exports.rs.
GC::ForeignCell* web_page_pointers_create(DOM::Document* active_document);
void web_page_pointers_set_active_document(GC::ForeignCell&, DOM::Document* active_document);
DispatchedPointerEvent web_page_pointers_dispatch_mouse_event(GC::ForeignCell&, MouseContext const&, MousePointerEvent const&);
void web_page_pointers_track_mouse(GC::ForeignCell&, MouseContext const&, DOM::Node* target, UIEvents::PlatformPointerInput const*);
bool web_page_pointers_cancel_mouse(GC::ForeignCell&, MouseContext const&, DOM::Node* mousedown_target);
MouseHoverState web_page_pointers_mouse_hover_state(GC::ForeignCell const&);
bool web_page_pointers_mouse_is_over(GC::ForeignCell const&, DOM::Node const&);
bool web_page_pointers_next_mouse_event_is_captured(GC::ForeignCell const&, u64 page_id);
void web_page_pointers_start_slider_drag_for_mouse_press(GC::ForeignCell&, DOM::Node& pressed_node, CSSPixelPoint viewport_position, u32 button, u32 modifiers);
void web_page_pointers_release_mouse(GC::ForeignCell&, MouseRelease);
void web_page_pointers_forget_active_document(GC::ForeignCell&);
void web_page_pointers_clear_hover_for_next_test(GC::ForeignCell&, MouseContext const&);
void web_page_pointers_did_change_browser_zoom(GC::ForeignCell&, double previous_device_pixels_per_css_pixel, double device_pixels_per_css_pixel);
void web_page_pointers_did_remove_nodes_from(GC::ForeignCell&, DOM::Node& parent);
DOM::RustFFI::EventResult web_page_pointers_handle_input(GC::ForeignCell&, PointerInput const&, PointerInputOutcome&);

// Defined in Page/PointersExports.cpp.
void web_page_set_node_and_ancestors_being_activated(DOM::Node*, bool activated);
}

}
