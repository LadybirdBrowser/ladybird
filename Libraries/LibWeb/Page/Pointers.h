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
#include <LibWeb/Layout/LayoutRustFFI.h>
#include <LibWeb/UIEvents/MouseEvent.h>
#include <LibWebCommon/Page/DragEvent.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebCommon/Page/InputTrace.h>
#include <LibWebCommon/PixelUnits.h>

// The pointers of a navigable, which Bindings/Rust/src/page/pointers implements: the state of the mouse, the touches and
// the pens, and the events they fire. An EventHandler makes the cell as the first pointer reaches its navigable.
// NB: The structs live on the stack, for the call they are passed to or from.

namespace Web::CSS::ComputedValuesFFI {

struct ComputedCursor;

}

namespace Web {

// The page that the mouse is on and the input event being handled.
struct MouseContext {
    u64 page_id;
    void* page_client;
    DOM::RustFFI::PageHoverLink const* hover_link;
    Layout::RustFFI::FfiPageCursor page_cursor;
    u64 input_event_id;
    CSSPixelPoint locked_movement;
    bool handles_outdated_input;
    bool is_local_root;
    bool has_user_scroll_in_flight;
};

// The input of the mouse.
struct MouseInput {
    enum class Type : u8 {
        Down,
        Up,
        Move,
        Leave,
        Cancel,
    };

    CSSPixelPoint visual_viewport_position {};
    CSSPixelPoint screen_position {};
    u32 button { 0 };
    u32 buttons { 0 };
    u32 modifiers { 0 };
    i32 click_count { 0 };
    // The document that shows the scrollbar which the compositor drags for a press, and the element it scrolls, if this
    // process has them.
    GC::Ptr<DOM::Document> scrollbar_document {};
    GC::Ptr<DOM::Node> scrollbar_scroller {};
    Type type { Type::Move };
    bool is_on_dragged_scrollbar { false };
    // Whether a press ended a middle button scroll, wherever that was.
    bool ends_middle_button_scroll { false };
    bool page_has_middle_button_scroll { false };
    bool page_enables_middle_button_scroll { false };
    bool page_enables_primary_paste { false };
    bool page_shows_caret_hit_test_overlay { false };
};

// The input of the wheel of the mouse, or of a pinch of a touchpad.
struct WheelInput {
    CSSPixelPoint visual_viewport_position;
    CSSPixelPoint screen_position;
    u32 button { 0 };
    u32 buttons { 0 };
    u32 modifiers { 0 };
    double delta_x { 0 };
    double delta_y { 0 };
    double tick_120ths_x { 0 };
    double tick_120ths_y { 0 };
    WheelDeltaPrecision delta_precision { WheelDeltaPrecision::Discrete };
    ScrollGesturePhase scroll_gesture_phase { ScrollGesturePhase::None };
    // Whether the compositor scrolled or zoomed by the input already, so that the page cannot cancel that.
    bool performed_default_action { false };
    bool has_gesture_mark { false };
    // The gesture of the event, if the compositor has seen it.
    WheelGestureMark gesture_mark {};
};

// A key that the user pressed or released.
struct KeyStroke {
    u32 key;
    u32 modifiers;
    u32 code_point;
    u32 physical_key;
    u32 unmodified_key;
    bool repeat;
    bool should_insert_text;
    bool async_scroll_performed_default_action;
    bool native_editing_binding_resolved;
};

// A scroll that the compositor runs for a wheel event, which a test waits for.
struct AsyncScrollOperation {
    // The scrolls of the navigable that scrolls, if any.
    GC::Ptr<GC::ForeignCell> scrolling;
    Compositing::AsyncScrollOperationID id { 0 };
};

struct CompositorContextOfDocument {
    // Null while no compositor is connected.
    Compositor::CompositorConnection* connection;
    CompositorContextId id;
    double device_pixels_per_css_pixel;
};

struct HoverUpdate {
    enum class Cause : u8 {
        PointerMoved,
        PointerRests,
        ContentMoved,
    };

    Cause cause;
    CSSPixelPoint visual_viewport_position {};
    // The element the render clock's lane hovered at the position, if any.
    GC::Ptr<DOM::Node> hover_target {};
    GC::Ptr<DOM::Node> hovered_node {};
    bool has_visual_animation_sample_time { false };
    i64 visual_animation_sample_time_nanoseconds { 0 };
};

struct MouseState {
    // Where the mouse was seen last, or zero where it is not over the navigable.
    CSSPixelPoint visual_viewport_position {};
    CSSPixelPoint screen_position {};
    bool has_position { false };
    bool is_selecting { false };
    bool is_dragging_and_dropping { false };
    bool press_is_drag_candidate { false };
};

// A context menu that the user agent is to show.
struct ContextMenu {
    // The document that the menu opens in, or null for no menu.
    GC::Ptr<DOM::Document> document;
    GC::Ptr<DOM::Node> target;
    // Where the mouse is, if it opened the menu.
    CSSPixelPoint visual_viewport_position;
    CSSPixelPoint viewport_position;
    bool is_opened_by_mouse;
    // The raw word of the UTF-16 JSON of an extension's menu override, or 0. finish_pointer_input() takes it.
    FlatPtr extension_options;
};

struct ContextMenuTarget {
    // The node whose menu is shown.
    GC::Ptr<DOM::Node> node;
    GC::Ptr<HTML::HTMLImageElement> image;
    GC::Ptr<DOM::Element> link;
    u64 target_element_id;
};

struct ContextMenuText {
    // The raw misspelled word at the mouse, whose reference this holds, or 0 for none.
    FlatPtr misspelled_word { 0 };
    GC::Ptr<DOM::Range> selected_range;
    // Whether something is selected where the menu opens, which has no range where it spans shadow roots.
    bool has_selection { false };
};

// What a clock lane reads of a drag selecting the page's text by characters, which it shows beside a task.
struct SelectionDragForLanes {
    // A StyleNodeID, or 0 where there is no such drag.
    u32 anchor { 0 };
    // Where the anchor is a text node, the offset in its text.
    u32 anchor_offset { 0 };
    // Where the anchor is an element, the first child after the boundary point that the lane knows of.
    u32 anchor_child { 0 };
    CSSPixelRect scrollport {};
};

// A file that the user drags into the page from outside it, whose contents pass to the drag data store.
struct DraggedFile {
    ByteBuffer* contents_owner;
    u8 const* contents;
    size_t contents_length;
    FlatPtr name;
};

// What a press does to the page that it is in.
enum class PressEvent : u8 {
    GoesToContent,
    IsTracked,
    TakesFocus,
    ChangesKeyboardScrollTarget,
};

enum class MouseRelease : u8 {
    PointerLock,
    PressEndedElsewhere,
    PrimaryButtonReleasedElsewhere,
    MiddleButtonScrollEnds,
    NavigableDestroyed,
    TestEnded,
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
    GC::Ptr<DOM::Node> remote_container;
    CSSPixelPoint position_in_remote_container;
    // The link that a click activates, if any.
    GC::Ptr<DOM::Node> activated_link;
    ContextMenu context_menu;
    // The document in which a press started a middle button scroll, if any.
    GC::Ptr<DOM::Document> middle_button_scroll_document;
    bool requests_primary_paste;
};

// The content navigable of a navigable container.
struct ContentPointers {
    GC::Ptr<GC::ForeignCell> pointers;
    bool has_user_scroll_in_flight;
    bool is_in_another_process;
};

extern "C" {

// Defined in Bindings/Rust/src/page/pointers/exports.rs.
GC::ForeignCell* web_page_pointers_create(DOM::Document* active_document);
void web_page_pointers_set_active_document(GC::ForeignCell&, DOM::Document* active_document);
DOM::RustFFI::EventResult web_page_pointers_handle_mouse_input(GC::ForeignCell&, MouseContext const&, MouseInput const&, PointerInputOutcome&);
DOM::RustFFI::EventResult web_page_pointers_handle_wheel(GC::ForeignCell&, MouseContext const&, WheelInput const&, AsyncScrollOperation*, PointerInputOutcome*);
DOM::RustFFI::EventResult web_page_pointers_handle_pinch(GC::ForeignCell&, MouseContext const&, WheelInput const&, PointerInputOutcome&);
void web_page_pointers_update_hover(GC::ForeignCell&, MouseContext const&, HoverUpdate const&);
DOM::RustFFI::EventResult web_page_pointers_handle_drag_and_drop(GC::ForeignCell&, MouseContext const&, DragEvent::Type, MouseInput const&, DraggedFile* files, size_t file_count);
void web_page_pointers_record_mouse_position(GC::ForeignCell&, MouseInput const&, bool handles_outdated_input);
void web_page_pointers_mouse_state(GC::ForeignCell const&, MouseState&);
DOM::Node* web_page_pointers_node_at(GC::ForeignCell&, CSSPixelPoint visual_viewport_position);
DOM::Range* web_page_pointers_dictionary_lookup_range_at(GC::ForeignCell&, CSSPixelPoint visual_viewport_position);
bool web_page_find_context_menu_target(ContextMenu const&, ContextMenuTarget&);
void web_page_pointers_select_text_for_context_menu(GC::ForeignCell&, ContextMenu const&, DOM::Node const* link, ContextMenuText&);
void web_page_pointers_open_keyboard_context_menu(GC::ForeignCell&, u32 modifiers, PointerInputOutcome&);
void web_page_pointers_run_auto_scrolls(GC::ForeignCell&, double frame_timestamp);
void web_page_pointers_selection_drag_for_lanes(GC::ForeignCell const&, SelectionDragForLanes&);
void web_page_pointers_release_mouse(GC::ForeignCell&, MouseRelease);
void web_page_pointers_forget_active_document(GC::ForeignCell&);
void web_page_pointers_clear_hover_for_next_test(GC::ForeignCell&, MouseContext const&);
void web_page_pointers_did_change_browser_zoom(GC::ForeignCell&, double previous_device_pixels_per_css_pixel, double device_pixels_per_css_pixel, bool is_top_level_traversable);
void web_page_pointers_did_remove_nodes_from(GC::ForeignCell&, DOM::Node& parent);
DOM::RustFFI::EventResult web_page_pointers_handle_input(GC::ForeignCell&, PointerInput const&, PointerInputOutcome&);

// Defined in Bindings/Rust/src/page/pointers/key_input.rs.
DOM::RustFFI::EventResult web_page_pointers_handle_keydown(GC::ForeignCell&, MouseContext const&, KeyStroke const&, TextEditingCommand const*, size_t command_count);
DOM::RustFFI::EventResult web_page_pointers_handle_keyup(GC::ForeignCell&, KeyStroke const&);
DOM::Node* web_page_pointers_active_document(GC::ForeignCell*);
bool web_page_pointers_of_content(DOM::Node* container, GC::ForeignCell**);
DOM::Node* web_page_pointers_keyboard_activation_target(GC::ForeignCell*, DOM::RustFFI::KeyboardActivationStep, DOM::Node* element);
void web_page_pointers_add_key_kept_by_media_controls(GC::ForeignCell*, u32 key);
bool web_page_pointers_take_key_kept_by_media_controls(GC::ForeignCell*, u32 key);
void web_page_pointers_scroll_for_key(GC::ForeignCell*, DOM::Node* document, u32 key, DOM::RustFFI::KeyScroll);
DOM::Node* web_page_pointers_scroll_target_of_keys(GC::ForeignCell&);

// Defined in Page/EventHandler.cpp.
void web_page_record_input_routing(DOM::Document*, u64 input_event_id, InputTraceStage, InputRoutingDecision, AsyncScrollNodeStableID const* scroller, DOM::Node const* target);

// Defined in Page/PointersExports.cpp.
GC::ForeignCell* web_page_event_handler_of_document(DOM::Node* document);
GC::ForeignCell* web_page_key_input_facts(DOM::Node* document, DOM::RustFFI::KeyInputFacts*);
bool web_compositor_context_of_document(DOM::Document*, CompositorContextOfDocument&);
bool web_page_compositor_display_list_is_outdated(DOM::Document*);
void web_page_adopt_async_scroll_offsets(DOM::Document*);
GC::ForeignCell* web_page_scrolling_of_compositor_context(DOM::Document*, CompositorContextId);
void web_page_note_press_event(DOM::Document*, PressEvent);
void web_page_note_hover_may_be_stale(DOM::Document*);
bool web_page_show_image_cursor(DOM::Document*, CSS::ComputedValuesFFI::ComputedCursor const*, u32 index, Compositing::RustFFI::NodeSlotId owner_slot, Compositing::RustFFI::NodeSlotId painted_for_slot);
void web_page_set_caret_hit_test_debug_rect(DOM::Document*, CSSPixelRect const*);
void web_page_forward_hover_to_remote_content(DOM::Node* container, CSSPixelPoint const* position, CSSPixelPoint screen_position, u32 buttons, u32 modifiers);
}

}
