/*
 * Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <AK/HashMap.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/NonnullRefPtr.h>
#include <AK/OwnPtr.h>
#include <AK/RefCounted.h>
#include <AK/RefPtr.h>
#include <LibCompositing/Scrolling/AsyncScrollingState.h>
#include <LibCompositing/Types.h>
#include <LibGC/Cell.h>
#include <LibGC/Ptr.h>
#include <LibGC/Weak.h>
#include <LibWeb/CSS/Enums.h>
#include <LibWeb/CSS/PseudoElement.h>
#include <LibWeb/DOM/HoverEventData.h>
#include <LibWeb/DOM/NodeIdentity.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/Layout/LayoutRustFFI.h>
#include <LibWeb/Painting/Forward.h>
#include <LibWebCommon/Clipboard/SystemClipboard.h>
#include <LibWebCommon/Gamepad/GamepadSnapshot.h>
#include <LibWebCommon/Page/EventResult.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebCommon/Page/InputTrace.h>
#include <LibWebCommon/Page/QueuedInputEvent.h>
#include <LibWebCommon/PixelUnits.h>
#include <LibWebCommon/UIEvents/KeyCode.h>

namespace Web::DOM::RustFFI {

struct BeforeInputEventDescription;
struct InputData;
struct InputEventSequence;
struct KeyEventDescription;
struct KeyInputState;
struct TargetRange;
enum class ClipboardAction : uint8_t;
enum class EventHandlerStep : uint8_t;
enum class EventResult : uint8_t;
enum class InputEventSequenceOutcome : uint8_t;
enum class InputEventsTargetEdit : uint8_t;
enum class InputEventsTargetKind : uint8_t;
enum class InputEventsTargetMovement : uint8_t;
enum class InputType : uint8_t;
enum class KeyEventOutcome : uint8_t;
enum class KeyScroll : uint8_t;
enum class SelectedContentsCopy : uint8_t;
enum class KeyboardActivationStep : uint8_t;

}

namespace Web {

struct ContextMenuMisspelling;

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
    friend class AutoScrollHandler;

public:
    EventHandler(Badge<HTML::LocalNavigable>, HTML::LocalNavigable&);
    ~EventHandler();

    void visit_edges(GC::Cell::Visitor& visitor) const;

    EventResult handle_mousedown(CSSPixelPoint, CSSPixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers, int click_count, Optional<Web::ScrollbarDraggedByCompositor> const& = {}, Optional<RemoteInputEventTarget>* remote_target = nullptr);
    EventResult handle_mousemove(CSSPixelPoint, CSSPixelPoint screen_position, unsigned buttons, unsigned modifiers, Optional<RemoteInputEventTarget>* remote_target = nullptr);

    // Whether the event handled now is older than a pointer move whose hover the screen showed, which moves neither the
    // hover nor the pointer.
    void set_handling_outdated_input(bool handling_outdated_input) { m_handling_outdated_input = handling_outdated_input; }
    void set_handling_input_event_id(u64 input_event_id) { m_handling_input_event_id = input_event_id; }
    bool handling_outdated_input() const { return m_handling_outdated_input; }
    u64 handling_input_event_id() const { return m_handling_input_event_id; }
    EventResult handle_mouseup(CSSPixelPoint, CSSPixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers, Optional<RemoteInputEventTarget>* remote_target = nullptr);
    EventResult handle_mousewheel(CSSPixelPoint, CSSPixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers, double wheel_delta_x, double wheel_delta_y, double wheel_tick_120ths_x, double wheel_tick_120ths_y, Web::WheelDeltaPrecision = Web::WheelDeltaPrecision::Discrete, Web::ScrollGesturePhase = Web::ScrollGesturePhase::None, bool async_scroll_performed_default_action = false, Optional<AsyncScrollOperation>* async_scroll_operation = nullptr, Optional<RemoteInputEventTarget>* remote_target = nullptr, Optional<Web::WheelGestureMark> = {});
    EventResult handle_mouseleave();
    EventResult handle_mousecancel();
    EventResult handle_pointer_event(Web::MouseEvent const&, CSSPixelPoint, CSSPixelPoint screen_position, Optional<RemoteInputEventTarget>* remote_target = nullptr);

    // https://w3c.github.io/pointerevents/#pointer-capture
    bool is_active_pointer(i32 pointer_id) const;
    bool is_pointer_in_active_buttons_state(i32 pointer_id) const;
    GC::Ptr<DOM::Element> pending_pointer_capture_target_override(i32 pointer_id) const;
    void set_pending_pointer_capture_target_override(Badge<DOM::Element>, i32 pointer_id, DOM::Element&);
    void clear_pending_pointer_capture_target_override(Badge<DOM::Element>, i32 pointer_id);
    EventResult insert_replacement_text(Utf16String const&);
    bool select_word_for_dictionary_lookup(CSSPixelPoint visual_viewport_position);
    void update_hover_at_last_known_mouse_position(Optional<i64> visual_animation_sample_time_nanoseconds = {});

    struct MousePosition {
        CSSPixelPoint visual_viewport_position;
        CSSPixelPoint screen_position;
    };
    MousePosition last_known_mouse_position() const { return { m_last_known_mouse_visual_viewport_position.value_or({}), m_last_known_mouse_screen_position }; }
    // A pointer capture ends as the pointer is locked, and so does a drag of a slider's thumb.
    void release_mouse_pointer_capture(Badge<Page>)
    {
        m_mouse_pointer.pending_capture_target = nullptr;
        m_mouse_pointer.slider_drag.clear();
    }
    void update_hover_at(CSSPixelPoint visual_viewport_position, GC::Ptr<DOM::Node> hover_target = {});
    // Call once per rendering update, after its layout and before it paints.
    void update_hover_after_rendering_update();
    // Called after nodes left parent, which is connected.
    void did_remove_nodes_from(DOM::Node& parent);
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

    EventResult handle_keydown(UIEvents::KeyCode, unsigned modifiers, u32 code_point, bool repeat, bool should_insert_text, bool async_scroll_performed_default_action = false, ReadonlySpan<TextEditingCommand> editing_commands = {}, bool native_editing_binding_resolved = false, UIEvents::KeyCode physical_key = UIEvents::KeyCode::Key_Invalid);
    // Whether a key the user pressed or a paste is being handled, along with what the page does in response to it.
    static bool is_handling_user_key_press_or_paste();
    EventResult handle_text_editing_command(TextEditingCommand const&);
    struct KeyboardScrollSnapshot {
        Compositing::KeyboardScrollState state;
        Vector<GC::Weak<DOM::EventTarget>> event_path;
        GC::Weak<DOM::Node> scroll_target;
    };
    KeyboardScrollSnapshot keyboard_scroll_snapshot() const;
    EventResult handle_keyup(UIEvents::KeyCode, unsigned modifiers, u32 code_point, bool repeat, UIEvents::KeyCode physical_key = UIEvents::KeyCode::Key_Invalid);
    void cancel_keyboard_activation();

    // The handling of keys runs in Rust, see Rust/src/html/key_input.rs. These are the callbacks through which it
    // reaches the event handler of a navigable, the events and the input events targets that C++ keeps.
    static void key_input_state(EventHandler*, DOM::RustFFI::KeyInputState*);
    static DOM::RustFFI::KeyEventOutcome fire_key_event(DOM::Node* target, DOM::RustFFI::KeyEventDescription const*, EventHandler* state_handler, DOM::RustFFI::KeyInputState*);
    static bool fire_text_input_event(DOM::Node* target, DOM::RustFFI::InputData const*, EventHandler* state_handler, DOM::RustFFI::KeyInputState*);
    static bool fire_beforeinput_event(DOM::Node* target, DOM::RustFFI::BeforeInputEventDescription const*, EventHandler* state_handler, DOM::RustFFI::KeyInputState*);
    static DOM::RustFFI::InputEventSequenceOutcome fire_input_event_sequence(DOM::Node* target, DOM::RustFFI::InputEventSequence*, EventHandler* state_handler, DOM::RustFFI::KeyInputState*);
    static bool input_events_target_edit(DOM::Node* target, DOM::RustFFI::InputEventsTargetKind, DOM::RustFFI::InputEventsTargetEdit, DOM::RustFFI::InputType, DOM::RustFFI::InputData const*, u32 typed_code_point, DOM::RustFFI::TargetRange*);
    static void input_events_target_move(DOM::Node* target, DOM::RustFFI::InputEventsTargetKind, DOM::RustFFI::InputEventsTargetMovement, bool collapse);
    static DOM::RustFFI::EventResult key_input_step(EventHandler*, DOM::RustFFI::EventHandlerStep, DOM::Node* document, u32 modifiers);
    static bool content_navigable_event_handler(DOM::Node* container, EventHandler** handler);
    static EventHandler* hosted_focused_navigable_event_handler(EventHandler*);
    static DOM::Node* keyboard_activation_target(EventHandler*, DOM::RustFFI::KeyboardActivationStep, DOM::Node* element);
    static void fire_a_trusted_synthetic_click_event(DOM::Node* element, u32 modifiers);
    static void show_the_picker_if_applicable(DOM::Node* input);
    static void scroll_for_key(EventHandler*, DOM::Node* document, u32 key, DOM::RustFFI::KeyScroll);
    static bool script_may_access_clipboard(DOM::Node* document);
    static bool fire_clipboard_event(DOM::Node* target, DOM::Node* document, DOM::RustFFI::ClipboardAction, bool may_access_clipboard, EventHandler* state_handler, DOM::RustFFI::KeyInputState*);
    static DOM::RustFFI::SelectedContentsCopy copy_selected_contents(EventHandler*, DOM::Node* document, bool leave_selected_contents);

    EventResult handle_drag_and_drop_event(DragEvent::Type, CSSPixelPoint, CSSPixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers, Vector<HTML::SelectedFile> files);
    EventResult handle_pinch_event(CSSPixelPoint, PinchEvent const&, Optional<RemoteInputEventTarget>* remote_target);
    [[nodiscard]] EventResult perform_paste_action(Clipboard::PasteMode);
    EventResult perform_paste_action(Vector<Clipboard::SystemClipboardItem> system_clipboard_data);
    // A null system_clipboard_data stands for content the UI process pastes in its place, like the primary selection.
    EventResult perform_paste_action(NonnullRefPtr<HTML::DragDataStore> const&, Vector<Clipboard::SystemClipboardItem> const* system_clipboard_data);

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

    enum class SelectionMode : u8 {
        None,
        Character,
        Word,
        Paragraph,
    };
    bool is_handling_mouse_selection() const { return m_selection_mode != SelectionMode::None; }

    // What a clock lane reads of a drag selecting the page's text by characters, which it shows beside a task.
    struct SelectionDragForLanes {
        CSS::StyleNodeID anchor;
        // Where the anchor is a text node, the offset in its text.
        size_t anchor_offset { 0 };
        // Where the anchor is an element, the first child after the boundary point that the lane knows of.
        CSS::StyleNodeID anchor_child;
        Optional<CSSPixelRect> scrollport;
    };
    Optional<SelectionDragForLanes> selection_drag_for_lanes(Layout::BegunRead const&) const;

    void reset_mouse_input_tracking(Badge<Page>);
    void end_primary_press(Badge<Page>);
    // The hover stood still while the pointer was locked, and catches up with where the pointer rests.
    void note_hover_may_be_stale_after_pointer_lock(Badge<Page>) { note_hover_may_be_stale(); }
    void reset_hover_for_document_replacement(Badge<HTML::LocalNavigable>);

    void update_middle_button_scroll(Badge<Page>, CSSPixelPoint screen_position);
    void end_middle_button_scroll_for_press(Badge<Page>);
    void end_middle_button_scroll_after_release_elsewhere(Badge<Page>, u32 button);

    Optional<MiddleButtonScrollHandler&> middle_button_scroll_handler() const
    {
        if (m_middle_button_scroll_handler)
            return *m_middle_button_scroll_handler;
        return {};
    }

    // For a held key whose release will not reach the page, as when the window loses focus.
    void release_held_scroll_key();

    void clear_per_test_input_state();
    void clear_hover_for_next_test();

private:
    bool should_ignore_device_input_event() const;
    void record_input_routing(InputRoutingDecision, Optional<AsyncScrollNodeStableID> scroller = {}, GC::Ptr<DOM::Node const> target = {}, InputTraceStage = InputTraceStage::WebContent);
    GC::Ptr<DOM::Node> scroll_target_for_key_input() const;
    CSSPixels page_scroll_distance_for_key_input(Layout::Node const* scrolling_box) const;

    void fill_key_input_state(DOM::RustFFI::KeyInputState&) const;
    EventResult insert_text(DOM::RustFFI::InputType, Utf16String const& text, Utf16String const* html);
    void scroll_for_key(DOM::Document&, UIEvents::KeyCode, DOM::RustFFI::KeyScroll);

    EventResult insert_pasted_content(Utf16View plain_text, Optional<Utf16String> const& html);

    struct MouseEventCoordinates {
        CSSPixelPoint page_offset;
        CSSPixelPoint visual_viewport_position;
        CSSPixelPoint viewport_position;
        CSSPixelPoint offset;
    };
    struct PointerEventPosition {
        MouseEventCoordinates coordinates;
        CSSPixelPoint screen_position;
    };
    struct PointerEventSnapshot {
        PointerEventPosition position;
        PointerProperties properties;
        bool is_primary { false };
        GC::Weak<DOM::Node> target;
    };
    struct PointerState {
        struct SliderDrag {
            GC::Weak<HTML::HTMLInputElement> input;
            Utf16String value_before_edit;
        };
        Optional<SliderDrag> slider_drag;
        void start_slider_drag_for_press(DOM::Node&, CSSPixelPoint, u32 button, u32 modifiers);
        void handle_slider_mouse_event(Utf16FlyString const&, CSSPixelPoint, u32 button);

        PointerProperties properties;
        bool active { false };
        bool is_primary { true };
        // https://w3c.github.io/pointerevents/#the-pointerdown-event
        // The PREVENT MOUSE EVENT flag.
        bool prevent_mouse_event { false };
        // NB: A canceled touch event or a multi-touch gesture suppresses the click as well as the mouse events.
        bool suppress_click { false };
        // NB: Touch delivery can continue after its PointerEvent stream has been suppressed.
        bool pointer_event_stream_suppressed { false };
        unsigned buttons { 0 };
        unsigned modifiers { 0 };
        // NB: A pointercancel uses the last dispatched position.
        Optional<PointerEventPosition> last_position;
        Optional<PointerEventSnapshot> last_event;
        GC::Weak<DOM::Node> hovered_node;
        // The nearest connected ancestor of the hovered node when it was removed, which the pointer is still over.
        GC::Weak<DOM::Node> removed_hovered_node_ancestor;
        GC::Weak<DOM::Node> down_target;
        GC::Weak<DOM::Node> nested_target;
        // https://w3c.github.io/pointerevents/#dfn-pending-pointer-capture-target-override
        GC::Weak<DOM::Element> pending_capture_target;
        // https://w3c.github.io/pointerevents/#dfn-pointer-capture-target-override
        // NB: Once the element is removed, lostpointercapture targets its document.
        GC::Weak<DOM::Node> capture_target;
        // NB: The contact's latest Touch, which the touch lists of later touch events include.
        GC::Ptr<UIEvents::Touch> touch;
    };
    struct AdditionalPointerState : public RefCounted<AdditionalPointerState> {
        PointerState state;
    };
    GC::Ref<DOM::Event> create_pointer_event(PointerState&, DOM::Node&, Utf16FlyString const&, MouseEventCoordinates const&, CSSPixelPoint screen_position, i16 button, CSSPixelPoint movement = {}) const;
    void update_pointer_hover(Layout::BegunRead const&, PointerState&, GC::Ptr<DOM::Node>, MouseEventCoordinates const&, CSSPixelPoint screen_position);
    bool dispatch_touch_event(PointerState&, DOM::Node&, Utf16FlyString const&, MouseEventCoordinates const&, CSSPixelPoint screen_position);
    bool has_pointer_capture_in_subtree(i32 pointer_id) const;
    bool mouse_press_began_in_subtree() const;
    PointerState const* pointer_state(i32 pointer_id) const;
    PointerState* pointer_state(i32 pointer_id);

    bool fire_click_events(GC::Ref<DOM::Node>, MouseEventCoordinates const&, CSSPixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers, int click_count);

    MouseEventCoordinates compute_mouse_event_coordinates(CSSPixelPoint visual_viewport_position, CSSPixelPoint viewport_position, Layout::Node const& layout_node) const;
    CSSPixelPoint compute_mouse_event_page_offset(CSSPixelPoint event_client_offset) const;
    CSSPixelPoint compute_mouse_event_movement(CSSPixelPoint screen_position) const;

    struct Target {
        Compositing::RustFFI::NodeSlotId hit_node;
        NonnullRefPtr<Layout::NodeArena> arena;
        RefPtr<Painting::ChromeWidget> chrome_widget;
        bool is_scrollbar { false };
        DOM::NodeIdentity node;
        Optional<int> index_in_node;
        bool is_text_fragment { false };

        Layout::Node* layout_node(Layout::BegunRead const& read) const;
        GC::Ptr<DOM::Node> dom_node() const;
    };
    // https://w3c.github.io/pointerlock/#dfn-pointer-lock-target, if it is in this handler's document. The events of the
    // locked pointer go to it, as those of a captured pointer go to the pointer capture target override.
    GC::Ptr<DOM::Element> pointer_lock_target() const;
    Optional<Target> target_for_mouse_position(CSSPixelPoint position, Optional<i64> visual_animation_sample_time_nanoseconds = {});
    GC::Ptr<DOM::Node> focus_candidate_for_position(Layout::BegunRead const& read, CSSPixelPoint) const;

    void run_mousedown_default_actions(Layout::BegunRead const& read, DOM::Document&, CSSPixelPoint visual_viewport_position, CSSPixelPoint screen_position, unsigned button, unsigned modifiers, int click_count, bool press_is_locked);
    void run_activation_behavior(DOM::Node const&, unsigned button, unsigned modifiers);

    void maybe_show_context_menu(GC::Ref<DOM::Node>, MouseEventCoordinates const&, CSSPixelPoint screen_position, CSSPixelPoint viewport_position, unsigned buttons, unsigned modifiers);
    void show_context_menu(GC::Ref<DOM::Node>, CSSPixelPoint viewport_position, unsigned modifiers, Optional<MouseEventCoordinates const&> = {});
    void show_keyboard_context_menu(DOM::Document&, unsigned modifiers);

    bool maybe_request_paste_for_middle_click(Layout::BegunRead const& read, DOM::Document&, CSSPixelPoint visual_viewport_position);

    Optional<Painting::CaretPosition> prepare_mouse_selection(DOM::Document&, CSSPixelPoint visual_viewport_position);
    Optional<Painting::CaretPosition> caret_position_for_mouse_selection(Layout::BegunRead const& read, DOM::Document&, CSSPixelPoint visual_viewport_position, GC::Ptr<DOM::Node> editable_hit_node_before_focus, GC::Ptr<DOM::Node> editing_host_before_focus);
    bool dispatch_selectstart_event(DOM::Document&, DOM::Node& target);
    bool fire_selectstart_event(Layout::BegunRead const& read, DOM::Document&, CSSPixelPoint visual_viewport_position, Optional<Painting::CaretPosition>&, CSS::UserSelect&);
    bool initiate_character_selection(DOM::Document&, Painting::CaretPosition const&, CSS::UserSelect, bool shift_held);
    bool initiate_word_selection(Layout::BegunRead const& read, DOM::Document&, Painting::CaretPosition const&, CSS::UserSelect);
    bool initiate_paragraph_selection(DOM::Document&, Painting::CaretPosition const&, CSS::UserSelect);
    void move_caret_for_context_menu_press(Layout::BegunRead const& read, DOM::Document&, CSSPixelPoint visual_viewport_position, DOM::Node& hit_node, GC::Ptr<DOM::Node> editing_host);
    bool select_context_menu_text(Layout::BegunRead const& read, DOM::Document&, MouseEventCoordinates const&, DOM::Element const* link = nullptr);
    Optional<ContextMenuMisspelling> select_context_menu_misspelling(Layout::BegunRead const& read, DOM::Document&, MouseEventCoordinates const&);
    bool select_word_at_position(Layout::BegunRead const& read, DOM::Document&, CSSPixelPoint visual_viewport_position);
#if defined(AK_OS_MACOS)
    void start_selection_from_preserved_mousedown(Layout::BegunRead const& read, DOM::Document&);
    void finish_selection_from_preserved_mousedown(DOM::Document&, CSSPixelPoint visual_viewport_position);
#endif

    void update_mouse_selection(Layout::BegunRead const& read, CSSPixelPoint visual_viewport_position);
    void apply_mouse_selection(Layout::BegunRead const& read, CSSPixelPoint visual_viewport_position);

    void clear_mousedown_tracking();
    void stop_updating_selection();
    void stop_middle_button_scroll();

    enum class HoverUpdateCause : u8 {
        PointerMoved,
        PointerRests,
    };
    void update_hover_after_scroll(HoverUpdateCause, CSSPixelPoint visual_viewport_position, CSSPixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers, GC::Ptr<DOM::Node> hover_target = {}, Optional<i64> visual_animation_sample_time_nanoseconds = {});
    EventResult dispatch_wheel_event(Layout::BegunRead const& read, Layout::Node&, CSSPixelPoint visual_viewport_position, CSSPixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers, double wheel_delta_x, double wheel_delta_y, double wheel_tick_120ths_x, double wheel_tick_120ths_y, bool is_cancelable);
    // Both drop the latch when what it refers to is gone from the document, so that the event is targeted afresh.
    Layout::Node* validated_latched_wheel_event_target_layout_node(Layout::BegunRead const& read, DOM::Document&);
    EventResult dispatch_synthetic_pinch_wheel_event(CSSPixelPoint visual_viewport_position, CSSPixelPoint screen_position, unsigned modifiers, double wheel_delta_y, bool is_cancelable, Optional<RemoteInputEventTarget>* remote_target);

    enum class PointerEventType : u8 {
        PointerDown,
        PointerUp,
        PointerMove,
        PointerCancel
    };
    enum class PointerEventDispatchResult : u8 {
        RunDefaultActions,
        CancelledByPage,
        MouseEventPrevented,
    };
    struct DispatchedPointerEvent {
        PointerEventDispatchResult result;
        // The node that captured the pointer as the event fired, which the event went to instead of the hit test
        // target, if any.
        GC::Ptr<DOM::Node> pointer_capture_target;
    };
    DispatchedPointerEvent dispatch_a_pointer_event_for_a_device_that_supports_hover(Layout::BegunRead const&, PointerEventType, GC::Ptr<DOM::Node> hit_test_target, RefPtr<Painting::ChromeWidget>, MouseEventCoordinates, CSSPixelPoint screen_position, CSSPixelPoint movement, unsigned button, unsigned buttons, unsigned modifiers, int click_count = 0);
    template<typename Callback>
    Optional<EventResult> dispatch_mouse_event_to_captured_child(Layout::BegunRead const&, CSSPixelPoint, Callback&&);
    // Whether the next pointer event goes to a capturing element rather than to the hit test target.
    bool next_pointer_event_is_captured() const;
    enum class PointerCaptureEventsFired : u8 {
        No,
        Yes,
    };
    PointerCaptureEventsFired process_pending_pointer_capture(Layout::BegunRead const&, PointerState&);
    void fire_pointer_capture_event(Layout::BegunRead const&, PointerState&, Utf16FlyString const& event_name, DOM::Node& target);
    void release_pointer_capture_implicitly(Layout::BegunRead const&, PointerState&);
    void track_the_effective_position_of_the_legacy_mouse_pointer(GC::Ptr<DOM::Node>, Optional<DOM::HoverEventData> = {});
    void move_effective_legacy_mouse_pointer_position(DOM::Document&, GC::Ptr<DOM::Node>, DOM::HoverEventData const&);
    void report_hovered_node_to_client(GC::Ptr<DOM::Node>);
    void report_hovered_link_to_client(GC::Ptr<DOM::Node>);

    void dispatch_chrome_widget_pointer_event(RefPtr<Painting::ChromeWidget>, Utf16FlyString const& type, unsigned button, CSSPixelPoint visual_viewport_position);
    void update_nested_navigable_under_pointer(GC::Ptr<HTML::LocalNavigable>);

    void update_cursor(Layout::BegunRead const& read, Layout::Node const*, GC::Ptr<DOM::Node> host_element, Layout::Node const* dispatch_layout_node, RefPtr<Painting::ChromeWidget>, bool hit_text_fragment = false);
    void note_hover_may_be_stale();
    void record_last_known_mouse_position(CSSPixelPoint visual_viewport_position, CSSPixelPoint screen_position, unsigned buttons, unsigned modifiers);
    EventResult cancel_drag_and_drop_event(CSSPixelPoint, CSSPixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers);

    bool has_committed_root_box() const;

    GC::Ref<HTML::LocalNavigable> m_navigable;

    SelectionMode m_selection_mode { SelectionMode::None };
    InputEventsTarget* m_mouse_selection_target { nullptr };
    GC::Ptr<DOM::Range> m_selection_origin;

    RefPtr<Painting::ChromeWidget> m_captured_chrome_widget;

    GC::Weak<DOM::Node> m_effective_legacy_mouse_pointer_position;
    PointerType m_effective_legacy_mouse_pointer_type { PointerType::Mouse };
    GC::Ptr<DOM::Node> m_native_mouse_hover_target;
    // The nearest connected ancestors of the targets above when they were removed, which the pointer is still over.
    GC::Ptr<DOM::Node> m_removed_legacy_mouse_target_ancestor;
    GC::Ptr<DOM::Node> m_removed_native_mouse_hover_target_ancestor;
    // The ancestor above while the pointer boundary events toward a new target are dispatched, before the mouse ones.
    GC::Ptr<DOM::Node> m_legacy_mouse_boundary_ancestor_in_dispatch;

    GC::Weak<DOM::Node> m_last_mousedown_target;
    GC::Weak<DOM::Node> m_mousedown_target;
    bool m_mousedown_was_locked { false };
    GC::Weak<HTML::LocalNavigable> m_nested_navigable_under_pointer;
    Optional<CSSPixelPoint> m_mousedown_visual_viewport_position;
    int m_mousedown_click_count { 0 };
    bool m_mousedown_target_is_drag_candidate { false };
#if defined(AK_OS_MACOS)
    bool m_mousedown_preserved_selection { false };
#endif

    Optional<CSSPixelPoint> m_mousemove_previous_screen_position;
    Optional<CSSPixelPoint> m_last_known_mouse_visual_viewport_position;
    // Whether what is under the pointer may have moved, or changed its cursor, since the hover last followed it.
    bool m_hover_may_be_stale { false };
    // The time of the compositor's frame whose animations moved what is under the pointer, which the hover samples
    // them at.
    Optional<i64> m_visual_animation_sample_time_nanoseconds;
    bool m_handling_outdated_input { false };
    // The UI process's id of the input event being handled, or 0.
    u64 m_handling_input_event_id { 0 };
    CSSPixelPoint m_last_known_mouse_screen_position;
    unsigned m_last_known_mouse_buttons { 0 };
    unsigned m_last_known_mouse_modifiers { 0 };

    // NB: Native mouse dispatch uses this inline state without a map lookup or allocation.
    PointerState m_mouse_pointer;
    HashMap<i32, NonnullRefPtr<AdditionalPointerState>> m_additional_pointers;

    OwnPtr<AutoScrollHandler> m_auto_scroll_handler;
    OwnPtr<MiddleButtonScrollHandler> m_middle_button_scroll_handler;
    // The drag-and-drop operation in progress, a cell of Bindings/Rust/src/html/drag_and_drop.rs.
    GC::Ptr<GC::ForeignCell> m_drag_and_drop_operation;

    GC::Weak<DOM::Element> m_keyboard_activation_target;
    Optional<UIEvents::KeyCode> m_held_scroll_key;
    OwnPtr<HTML::UserScrollGestureHold> m_scroll_key_gesture_hold;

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
