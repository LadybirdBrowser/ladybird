/*
 * Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/NonnullRefPtr.h>
#include <AK/OwnPtr.h>
#include <AK/RefPtr.h>
#include <LibCompositing/Scrolling/AsyncScrollingState.h>
#include <LibCompositing/Types.h>
#include <LibGC/Cell.h>
#include <LibGC/Ptr.h>
#include <LibGC/Weak.h>
#include <LibWeb/CSS/Enums.h>
#include <LibWeb/CSS/PseudoElement.h>
#include <LibWeb/DOM/NodeIdentity.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/Layout/LayoutRustFFI.h>
#include <LibWeb/Page/Pointers.h>
#include <LibWeb/Painting/Forward.h>
#include <LibWeb/UIEvents/MouseEvent.h>
#include <LibWebCommon/Clipboard/SystemClipboard.h>
#include <LibWebCommon/Gamepad/GamepadSnapshot.h>
#include <LibWebCommon/Page/EventResult.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebCommon/Page/InputTrace.h>
#include <LibWebCommon/Page/QueuedInputEvent.h>
#include <LibWebCommon/PixelUnits.h>
#include <LibWebCommon/UIEvents/KeyCode.h>
#include <LibWebCommon/UIEvents/MouseButton.h>

namespace Web::DOM::RustFFI {

struct InputData;
struct KeyInputState;
enum class ClipboardAction : uint8_t;
enum class EventHandlerStep : uint8_t;
enum class EventResult : uint8_t;
enum class InputEventsTargetMovement : uint8_t;
enum class InputType : uint8_t;
enum class KeyScroll : uint8_t;
enum class SelectedContentsCopy : uint8_t;
enum class KeyboardActivationStep : uint8_t;

}

namespace Web {

struct AsyncScrollOperation {
    GC::Ptr<HTML::LocalNavigable> navigable;
    Compositing::AsyncScrollOperationID operation_id { 0 };
};

// Content another process hosts under the pointer: the event goes to that process, at this position in the
// viewport of the navigable it hosts.
struct RemoteInputEventTarget {
    HTML::CrossProcessId navigable_id;
    CSSPixelPoint position;
};

class WEB_API EventHandler {

public:
    EventHandler(Badge<HTML::LocalNavigable>, HTML::LocalNavigable&);
    ~EventHandler();

    void visit_edges(GC::Cell::Visitor& visitor) const;

    EventResult handle_mouse_input(MouseInput, Optional<RemoteInputEventTarget>* remote_target = nullptr, Optional<Web::ScrollbarDraggedByCompositor> const& = {});

    // Whether the event handled now is older than a pointer move whose hover the screen showed, which moves neither the
    // hover nor the pointer.
    void set_handling_outdated_input(bool handling_outdated_input) { m_handling_outdated_input = handling_outdated_input; }
    void set_handling_input_event_id(u64 input_event_id) { m_handling_input_event_id = input_event_id; }
    u64 handling_input_event_id() const { return m_handling_input_event_id; }
    EventResult handle_mousewheel(CSSPixelPoint, CSSPixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers, double wheel_delta_x, double wheel_delta_y, double wheel_tick_120ths_x, double wheel_tick_120ths_y, Web::WheelDeltaPrecision = Web::WheelDeltaPrecision::Discrete, Web::ScrollGesturePhase = Web::ScrollGesturePhase::None, bool async_scroll_performed_default_action = false, Optional<AsyncScrollOperation>* async_scroll_operation = nullptr, Optional<RemoteInputEventTarget>* remote_target = nullptr, Optional<Web::WheelGestureMark> = {});
    EventResult handle_pointer_event(Web::MouseEvent const&, CSSPixelPoint, CSSPixelPoint screen_position, Optional<RemoteInputEventTarget>& remote_target);

    // The pointers of the navigable, a cell of Bindings/Rust/src/page/pointers, which the first of them to reach it makes.
    GC::ForeignCell& pointers();
    GC::Ptr<GC::ForeignCell> pointers_if_created() const { return m_pointers; }
    bool should_ignore_device_input_event() const;

    EventResult insert_replacement_text(Utf16String const&);
    GC::Ptr<DOM::Range> dictionary_lookup_range_at(CSSPixelPoint visual_viewport_position);
    void update_hover_at_last_known_mouse_position();
    void update_hover_from_embedder(Optional<CSSPixelPoint> position, CSSPixelPoint screen_position, unsigned buttons, unsigned modifiers);
    void did_change_browser_zoom(double previous_device_pixels_per_css_pixel);

    MouseState mouse_state() const;
    // Ends what the mouse holds, where no event of its own does.
    void release_mouse(MouseRelease);
    void update_hover_at(CSSPixelPoint visual_viewport_position, GC::Ptr<DOM::Node> hover_target = {});
    // Call once per rendering update, after its layout and before it paints.
    void update_hover_after_rendering_update();
    // Whether a frame that landed may have moved what is under the pointer: it has other hit-test items than the frame
    // before it, or it places the items it kept through other visual contexts.
    enum class FramePlacement {
        Unchanged,
        Changed,
    };
    // Call once a frame landed, or presented nothing.
    void note_frame_landed(FramePlacement);
    // Call where the hover may be stale (see EventLoop::note_hover_may_be_stale). Answers whether it still is: a
    // frame to come shows what it waits for.
    bool update_hover_where_the_pointer_rests(HTML::HoverUpdatePoint);
    // Call as the compositor reports a frame of a transform animation it runs that moved content under the pointer at
    // rest, or away from it. The hover follows with the animations sampled at the frame's time.
    void note_animated_content_moved_under_pointer(i64 frame_time_nanoseconds);
    GC::Ptr<DOM::Node> target_node_for_mouse_position(CSSPixelPoint);

    EventResult handle_keydown(UIEvents::KeyCode, unsigned modifiers, u32 code_point, bool repeat, bool should_insert_text, bool async_scroll_performed_default_action = false, ReadonlySpan<TextEditingCommand> editing_commands = {}, bool native_editing_binding_resolved = false, UIEvents::KeyCode physical_key = UIEvents::KeyCode::Key_Invalid, UIEvents::KeyCode unmodified_key = UIEvents::KeyCode::Key_Invalid);
    // Whether a key the user pressed or a paste is being handled, along with what the page does in response to it.
    static bool is_handling_user_key_press_or_paste();
    EventResult handle_text_editing_command(TextEditingCommand const&);
    struct KeyboardScrollSnapshot {
        Compositing::KeyboardScrollState state;
        Vector<GC::Weak<DOM::EventTarget>> event_path;
        GC::Weak<DOM::Node> scroll_target;
    };
    KeyboardScrollSnapshot keyboard_scroll_snapshot() const;
    EventResult handle_keyup(UIEvents::KeyCode, unsigned modifiers, u32 code_point, bool repeat, UIEvents::KeyCode physical_key = UIEvents::KeyCode::Key_Invalid, UIEvents::KeyCode unmodified_key = UIEvents::KeyCode::Key_Invalid);
    void cancel_keyboard_activation();

    // The handling of keys runs in Rust, see Rust/src/html/key_input.rs. These are the callbacks through which it
    // reaches the event handler of a navigable, the events and the input events targets that C++ keeps.
    static void key_input_state(EventHandler*, DOM::RustFFI::KeyInputState*);
    static DOM::RustFFI::EventResult key_input_step(EventHandler*, DOM::RustFFI::EventHandlerStep, DOM::Node* document, u32 modifiers);
    static bool content_navigable_event_handler(DOM::Node* container, EventHandler** handler);
    static EventHandler* hosted_focused_navigable_event_handler(EventHandler*);
    static DOM::Node* keyboard_activation_target(EventHandler*, DOM::RustFFI::KeyboardActivationStep, DOM::Node* element);
    static void show_the_picker_if_applicable(DOM::Node* input);
    static void scroll_for_key(EventHandler*, DOM::Node* document, u32 key, DOM::RustFFI::KeyScroll);

    EventResult handle_drag_and_drop_event(DragEvent::Type, CSSPixelPoint, CSSPixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers, Vector<HTML::SelectedFile> files);
    EventResult handle_pinch_event(CSSPixelPoint, PinchEvent const&, Optional<RemoteInputEventTarget>* remote_target);
    [[nodiscard]] EventResult perform_paste_action(Clipboard::PasteMode);
    // A null system_clipboard_data stands for text the UI process pastes in its place, like the primary selection.
    EventResult perform_paste_action(Vector<Clipboard::SystemClipboardItem>* system_clipboard_data, Utf16String const& text = {});

    enum class ClipboardActionTrigger {
        User,
        Script,
    };
    bool perform_copy_action(ClipboardActionTrigger);
    bool perform_cut_action(ClipboardActionTrigger);

    void handle_gamepad_connected(Gamepad::GamepadDescription const&);
    void handle_gamepad_updated(Gamepad::GamepadState const&);
    void handle_gamepad_disconnected(Gamepad::GamepadHandle);

    void process_auto_scroll(double frame_timestamp);

    bool is_handling_mouse_selection() const { return mouse_state().is_selecting; }

    SelectionDragForLanes selection_drag_for_lanes() const;

    void reset_mouse_input_tracking(Badge<Page>);
    void end_primary_press(Badge<Page>);
    // The hover stood still while the pointer was locked, and catches up with where the pointer rests.
    void note_hover_may_be_stale_after_pointer_lock(Badge<Page>) { note_hover_may_be_stale(); }
    void reset_hover_for_document_replacement(Badge<HTML::LocalNavigable>);

    void stop_middle_button_scroll();
    void update_middle_button_scroll(Badge<Page>, CSSPixelPoint screen_position);
    void end_middle_button_scroll_for_press(Badge<Page>);
    void end_middle_button_scroll_after_release_elsewhere(Badge<Page>, u32 button);

    // For a held key whose release will not reach the page, as when the window loses focus.

    void clear_per_test_input_state();
    void clear_hover_for_next_test();

private:
    void record_input_routing(InputRoutingDecision, Optional<AsyncScrollNodeStableID> scroller = {}, GC::Ptr<DOM::Node const> target = {}, InputTraceStage = InputTraceStage::WebContent);
    GC::Ptr<DOM::Node> scroll_target_for_key_input() const;

    void fill_key_input_state(DOM::RustFFI::KeyInputState&) const;

    MouseContext mouse_context() const;
    struct Target {
        Compositing::RustFFI::NodeSlotId hit_node;
        NonnullRefPtr<Layout::NodeArena> arena;
        DOM::NodeIdentity node;

        Layout::Node* layout_node(Layout::BegunRead const& read) const;
        GC::Ptr<DOM::Node> dom_node() const;
    };
    // https://w3c.github.io/pointerlock/#dfn-pointer-lock-target, if it is in this handler's document. The events of the
    // locked pointer go to it, as those of a captured pointer go to the pointer capture target override.
    GC::Ptr<DOM::Element> pointer_lock_target() const;
    Optional<Target> target_for_mouse_position(CSSPixelPoint position);

    void run_activation_behavior(DOM::Node const&, unsigned button, unsigned modifiers);

    EventResult finish_pointer_input(EventResult, PointerInputOutcome const&, u32 button, u32 modifiers, Optional<RemoteInputEventTarget>* remote_target);
    void show_context_menu(GC::Ref<DOM::Node>, CSSPixelPoint viewport_position, unsigned modifiers, Optional<CSSPixelPoint> visual_viewport_position = {});
    void show_keyboard_context_menu(DOM::Document&, unsigned modifiers);

    // Both drop the latch when what it refers to is gone from the document, so that the event is targeted afresh.
    Layout::Node* validated_latched_wheel_event_target_layout_node(Layout::BegunRead const& read, DOM::Document&);
    template<typename Callback>
    EventResult dispatch_to_local_child(HTML::LocalNavigable&, Callback&&);
    Optional<EventResult> dispatch_event_to_nested_navigable(Layout::Node const&, GC::Ptr<DOM::Node>, CSSPixelPoint, Optional<RemoteInputEventTarget>*, Function<EventResult(EventHandler&, CSSPixelPoint)>);
    u64 hover_input_event_id() const;

    void note_hover_may_be_stale();
    bool has_committed_root_box() const;

    GC::Ref<HTML::LocalNavigable> m_navigable;

    // The time of the compositor's frame whose animations moved what is under the pointer, which the hover samples
    // them at.
    Optional<i64> m_visual_animation_sample_time_nanoseconds;
    bool m_handling_outdated_input { false };
    // The UI process's id of the input event being handled, or 0.
    u64 m_handling_input_event_id { 0 };
    GC::Ptr<GC::ForeignCell> m_pointers;
    GC::Weak<DOM::Element> m_keyboard_activation_target;

    // The target of the wheel gesture in progress, which the gesture's later wheel events go to without hit testing.
    // The compositor latches the scroller of the gesture.
    struct WheelEventTargetLatch {
        // The gesture the compositor named for the event that started the latch, which only events it names the same
        // gesture for continue.
        Optional<u64> wheel_gesture_id;
        GC::Weak<DOM::Node> wheel_event_target;
        // The events go to the box of this pseudo-element rather than the target's own.
        Optional<CSS::PseudoElement> wheel_event_target_pseudo_element {};
        bool gesture_handed_to_nested_navigable { false };
    };
    Optional<WheelEventTargetLatch> m_wheel_event_target_latch;
};

}
