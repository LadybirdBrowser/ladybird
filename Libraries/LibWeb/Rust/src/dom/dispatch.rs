/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Dispatching an event: building the event's path from the cores of the targets it passes, walking it in the
//! capturing and bubbling phases, and invoking the listeners of each target, which event_listeners.rs keeps. Only the
//! steps that need state C++ keeps call into it, each through a callback of the table C++ registers (see EventHooks),
//! and only for a target that needs it, such as running the callback of a listener, the "get the parent" of an event
//! target that is no node and has one, and the steps that run activation behavior.
//! https://dom.spec.whatwg.org/#concept-event-dispatch

use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::ops::ControlFlow;
use core::ptr::NonNull;
use std::collections::VecDeque;

use super::element_steps;
use super::element_steps::ActivationBehaviorStep;
use super::event::EVENT_PHASE_AT_TARGET;
use super::event::EVENT_PHASE_BUBBLING;
use super::event::EVENT_PHASE_CAPTURING;
use super::event::EVENT_PHASE_NONE;
use super::event::EventCell;
use super::event::EventCore;
use super::event::EventKind;
use super::event::EventPathItem;
use super::event::EventRef;
use super::event::RawEventRef;
use super::event_handlers::WindowOfDocument;
use super::event_listeners;
use super::event_listeners::ClonedListeners;
use super::event_listeners::EventListenerRef;
use super::event_listeners::RawEventListenerRef;
use super::event_listeners::remove_an_event_listener;
use super::event_listeners::with_cloned_listeners;
use super::event_target::EVENT_TARGET_HAS_GET_THE_PARENT;
use super::event_target::EventTargetCell;
use super::event_target::EventTargetMember;
use super::event_target::EventTargetRef;
use super::event_target::NullableEventTargetRef;
use super::event_target::RawEventTargetRef;
use super::event_target::RawNullableEventTargetRef;
use super::node_class::NODE_CLASS_HAS_ACTIVATION_BEHAVIOR;
use super::node_class::NodeClassId;
use super::node_core::NodeType;
use super::node_ref::NodeRef;
use super::node_ref::RawNodeRef;
use super::node_ref::RawNullableNodeRef;
use crate::dom::element_core::BUTTON_TYPE_STATE_RESET;
use crate::dom::element_core::INPUT_TYPE_STATE_RESET_BUTTON;
use crate::html::attr_associated::ReflectedElementAttribute;
use crate::html::attr_associated::ReflectedTarget;
use crate::html::attr_associated::get_the_attr_associated_element;
use crate::html::button::is_button;
use crate::html::button::popover_target_element;
use crate::html::form_controls::is_disabled_form_control as is_disabled_form_control_element;
use crate::html::form_controls::is_submit_button;
use crate::html::form_owner::form_owner;
use crate::html::key_input::InputType;
use crate::html::key_input::TargetRange;
use crate::html::label;
use crate::html::radio_button_group::forget_legacy_pre_activation_state;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

// What dispatching an event works out about it before it runs the steps of dispatch, a bit each.

/// Whether the event is a MouseEvent object whose type attribute is "click".
const DISPATCH_IS_ACTIVATION_EVENT: u8 = 1 << 0;
/// Whether the event's type attribute is "load".
const DISPATCH_TYPE_IS_LOAD: u8 = 1 << 1;
/// Whether the event's path ends below a disabled form control, which it does for a trusted mousedown, mouseup, click
/// or dblclick MouseEvent.
const DISPATCH_PATH_ENDS_BELOW_DISABLED_FORM_CONTROL: u8 = 1 << 2;
/// Whether the event is a trusted PointerEvent, whose coalesced events have its target.
const DISPATCH_IS_TRUSTED_POINTER_EVENT: u8 = 1 << 3;

/// The type of an event that is being dispatched, as dispatching it works it out first.
#[derive(Clone, Copy)]
pub(crate) struct EventTypes {
    /// The bits of the event's type in the listener type summaries of the targets' cores, and those of its legacy type
    /// if it has one.
    pub(crate) bits: u16,
    /// The raw word of the interned string of the event's type attribute value.
    pub(crate) event_type: usize,
    /// The raw word of the interned string of the event's legacy type, if the event is trusted and has one, or 0.
    /// https://dom.spec.whatwg.org/#concept-event-listener-invoke
    pub(crate) legacy_event_type: usize,
}

/// The phase listeners are invoked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InvocationPhase {
    Capturing,
    Bubbling,
}

/// The callbacks of dispatching an event, as DOM/EventDispatcher.cpp registers them. Each takes the event and the
/// targets it acts on as DOM::Event and DOM::EventTarget pointers.
#[repr(C)]
pub struct EventHooks {
    /// Steps 6 to 15 of inner invoke for a listener with the bindings' CallbackTypeData `callback`, which the
    /// Rust bindings run, in Libraries/LibWeb/Bindings/Rust/src/dom/event_listener_invocation.rs, as only they know the
    /// global objects of the event's currentTarget and of the callback. Answers whether the callback threw. C++
    /// registers the function of the bindings itself, so that the call goes from Rust to Rust.
    pub run_listener: unsafe extern "C" fn(
        event: RawEventRef,
        callback: *const c_void,
        invocation_target_in_shadow_tree: bool,
        passive: bool,
    ) -> bool,
    /// See [`listener_is_of_world_of_event`].
    pub listener_is_of_world_of_event: unsafe extern "C" fn(event: RawEventRef, callback: *const c_void) -> bool,
    /// See [`event_listener_list_changed`].
    pub event_listener_list_changed: unsafe extern "C" fn(target: RawEventTargetRef, steps: u8),
    /// See [`get_the_parent_of_object`].
    pub get_the_parent:
        unsafe extern "C" fn(target: RawEventTargetRef, event: RawEventRef) -> RawNullableEventTargetRef,
    /// See [`has_activation_behavior`].
    pub has_activation_behavior: unsafe extern "C" fn(target: RawEventTargetRef) -> bool,
    /// See [`is_disabled_form_control`].
    pub is_disabled_form_control: unsafe extern "C" fn(target: RawEventTargetRef) -> bool,
    /// Whether the event is a PointerEvent whose pointerType is "mouse".
    pub is_mouse_pointer_event: unsafe extern "C" fn(event: RawEventRef) -> bool,
    /// Retargets the touch lists of the event against its currentTarget, if it is a TouchEvent.
    pub retarget_touch_lists: unsafe extern "C" fn(event: RawEventRef),
    /// See [`set_target_of_coalesced_events`].
    pub set_target_of_coalesced_events: unsafe extern "C" fn(event: RawEventRef),
    /// See [`run_activation_behavior`].
    pub run_activation_behavior: unsafe extern "C" fn(event: RawEventRef, activation_target: RawEventTargetRef),
    /// See [`create_event_handler_listener`].
    pub create_event_handler_listener: unsafe extern "C" fn(
        target: RawEventTargetRef,
        name: usize,
        value: *mut c_void,
        other_world: *mut c_void,
    ) -> RawEventListenerRef,
    /// See [`inline_event_handler_is_blocked`].
    pub inline_event_handler_is_blocked: unsafe extern "C" fn(element: RawNodeRef, value: usize) -> bool,
    /// See [`window_of_document`].
    pub window_of_document:
        unsafe extern "C" fn(document: RawNodeRef, which: WindowOfDocument) -> RawNullableEventTargetRef,
    /// The raw word of the interned string of the legacy event type of a trusted event whose type is the interned
    /// string `event_type`, one of the types that have one.
    pub legacy_event_type: unsafe extern "C" fn(event_type: usize) -> usize,
    /// Sets the has dispatched scroll event flag of the relevant global object of `target`, if that is a Window.
    pub note_dispatched_scroll_event: unsafe extern "C" fn(target: RawEventTargetRef),
    /// What C++ answers for event timing about `target`: its relevant global object, if that is a Window, which it
    /// writes to `window`, and as the result, the current high resolution time of the relevant settings object of
    /// `clock_window`, or of that Window if it is null, or 0 if there is neither.
    pub event_timing_clock: unsafe extern "C" fn(
        target: RawEventTargetRef,
        clock_window: RawNullableEventTargetRef,
        window: &mut RawNullableEventTargetRef,
    ) -> f64,
    /// Steps 1 and 2 of the event timing modifications of dispatch for `event`, whose target's relevant global object
    /// is `window`, which the Rust bindings run, in Libraries/LibWeb/Bindings/Rust/src/event_timing/event_timing.rs:
    /// computes the event's interactionId and answers the PerformanceEventTiming that initializing event timing given
    /// it and `processing_start` makes. C++ registers the function of the bindings itself, so that the call goes from
    /// Rust to Rust.
    pub initialize_event_timing:
        unsafe extern "C" fn(event: RawEventRef, window: RawEventTargetRef, processing_start: f64) -> *mut c_void,
    /// Finalizes event timing for `timing_entry`, `event` and `target`, whose relevant global object is the Window
    /// `relevant_global`, given `processing_end`, which the Rust bindings run as for the above.
    pub finalize_event_timing: unsafe extern "C" fn(
        timing_entry: *mut c_void,
        event: RawEventRef,
        relevant_global: RawEventTargetRef,
        target: RawEventTargetRef,
        processing_end: f64,
    ),
    /// Creates the trusted KeyboardEvent `event` of user input that is to be fired at `target`, which the Rust bindings
    /// do, in Libraries/LibWeb/Bindings/Rust/src/ui_events/keyboard_event.rs. C++ registers the function of the
    /// bindings itself, so that the call goes from Rust to Rust.
    pub create_keyboard_event: unsafe extern "C" fn(target: RawNodeRef, event: &PlatformKeyboardEvent) -> RawEventRef,
    /// Creates the trusted textInput event of user input whose data is the string whose raw word is `data`, which is to
    /// be fired at `target`, which the Rust bindings do, in Libraries/LibWeb/Bindings/Rust/src/ui_events/text_event.rs,
    /// as for the above.
    pub create_text_input_event: unsafe extern "C" fn(target: RawNodeRef, data: usize) -> RawEventRef,
    /// Creates the trusted beforeinput event `event` of user input that is to be fired at `target`, and sets the raw
    /// word of the interned name of its input type in it, which the Rust bindings do, in
    /// Libraries/LibWeb/Bindings/Rust/src/ui_events/input_event.rs, as for the above.
    pub create_beforeinput_event:
        unsafe extern "C" fn(target: RawNodeRef, event: &mut PlatformInputEvent) -> RawEventRef,
    /// Creates the trusted input event of a user edit of `target`, a form control, whose inputType attribute is the
    /// interned string whose raw word is `input_type`, and whose data attribute is the string whose raw word is `data`,
    /// where `has_data`, and null otherwise, which the Rust bindings do, in
    /// Libraries/LibWeb/Bindings/Rust/src/ui_events/input_event.rs, as for the above.
    pub create_input_event:
        unsafe extern "C" fn(target: RawNodeRef, input_type: usize, has_data: bool, data: usize) -> RawEventRef,
    /// Creates a trusted Event in the relevant realm of `target`, whose type is the interned string whose raw word is
    /// `event_type`, and whose bubbles, cancelable and composed attributes are as the EVENT_INIT_* bits `init` say.
    /// Its timeStamp is the current high resolution time of the relevant global object of `target`.
    pub create_event: unsafe extern "C" fn(target: RawNodeRef, event_type: usize, init: u8) -> RawEventRef,
    /// Creates the trusted FocusEvent of the type `event_type` that is to be fired at `target` or at the relevant
    /// global object of its node document, a Window, which it writes to `window`. Its relatedTarget is
    /// `related_target`, its view is that Window's WindowProxy, and it is composed. The Rust bindings create it, in
    /// Libraries/LibWeb/Bindings/Rust/src/ui_events/focus_event.rs, as for the above.
    pub create_focus_event: unsafe extern "C" fn(
        target: RawNodeRef,
        event_type: FocusEventType,
        related_target: RawNullableNodeRef,
        window: &mut RawNullableEventTargetRef,
    ) -> RawEventRef,
}

/// The type of a focus event, https://html.spec.whatwg.org/multipage/interaction.html#fire-a-focus-event
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusEventType {
    /// focus, which does not bubble.
    Focus,
    /// blur, which does not bubble.
    Blur,
    /// AD-HOC: focusin, which bubbles. See: https://github.com/whatwg/html/issues/3514
    Focusin,
    /// AD-HOC: focusout, which bubbles. See: https://github.com/whatwg/html/issues/3514
    Focusout,
}

/// What [`fire_focus_event`] fires a focus event at, given a node.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FocusEventAt {
    /// The node itself, an element.
    Node,
    /// The relevant global object of the node, a document.
    RelevantGlobalObject,
}

/// The bubbles attribute of an event that [`fire_an_event`] fires is initialized to true.
pub const EVENT_INIT_BUBBLES: u8 = 1 << 0;
/// The cancelable attribute of an event that [`fire_an_event`] fires is initialized to true.
pub const EVENT_INIT_CANCELABLE: u8 = 1 << 1;
/// The composed attribute of an event that [`fire_an_event`] fires is initialized to true.
pub const EVENT_INIT_COMPOSED: u8 = 1 << 2;

/// The type of a trusted event of user input that the Rust bindings create, which C++ turns into its interned string.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum UserInputEventType {
    Keydown,
    Keypress,
    Keyup,
    TextInput,
    BeforeInput,
    /// The input event that a user edit of a form control fires, which is not cancelable.
    Input,
}

/// A KeyboardEvent of a key that the user pressed, as the platform reports it.
#[repr(C)]
pub struct PlatformKeyboardEvent {
    /// Keydown, Keypress or Keyup.
    pub event_type: UserInputEventType,
    pub key: u32,
    pub modifiers: u32,
    pub code_point: u32,
    pub repeat: bool,
    pub physical_key: u32,
    pub unmodified_key: u32,
    /// Whether the event gets `input_method_key_code` as its keyCode, which an input method's keydown has.
    pub has_input_method_key_code: bool,
    pub input_method_key_code: u32,
}

/// A beforeinput event of user input.
#[repr(C)]
pub struct PlatformInputEvent {
    pub input_type: InputType,
    /// The raw word of the event's data, a string, where `has_data`.
    pub data: usize,
    pub has_data: bool,
    /// The event's target range, if it has a start container.
    pub target_range: TargetRange,
    /// Where the bindings leave the raw word of the interned name of the input type, which lives as long as the
    /// process.
    pub input_type_name: usize,
}

/// Creates the trusted KeyboardEvent `event` of user input that is to be fired at `target`.
///
/// Allocates. Runs no script.
pub(crate) fn create_keyboard_event(
    main_thread: &mut MainThread<'_>,
    target: NodeRef,
    event: &PlatformKeyboardEvent,
) -> EventRef {
    // SAFETY: The target is live, and the bindings return a live event.
    unsafe { (hooks(main_thread).create_keyboard_event)(target, event) }
}

/// Creates the trusted textInput event of user input with the data `data`, which is to be fired at `target`.
///
/// Allocates. Runs no script.
pub(crate) fn create_text_input_event(
    main_thread: &mut MainThread<'_>,
    target: NodeRef,
    data: &ak::Utf16String,
) -> EventRef {
    // SAFETY: The target is live, the caller keeps the data alive, and the bindings return a live event.
    unsafe { (hooks(main_thread).create_text_input_event)(target, data.raw_identity()) }
}

/// Creates the trusted beforeinput event `event` of user input that is to be fired at `target`, and sets the name of
/// its input type in it.
///
/// Allocates. Runs no script.
pub(crate) fn create_beforeinput_event(
    main_thread: &mut MainThread<'_>,
    target: NodeRef,
    event: &mut PlatformInputEvent,
) -> EventRef {
    // SAFETY: The target and the nodes of the target range are live, the caller keeps the data alive, and the bindings
    //         return a live event.
    unsafe { (hooks(main_thread).create_beforeinput_event)(target, event) }
}

/// Fires an event named `event_type`, the raw word of an interned string that the caller keeps alive, at `target`,
/// using Event, with its bubbles, cancelable and composed attributes initialized as the EVENT_INIT_* bits `init` say,
/// and answers false if its canceled flag is set, and true otherwise.
/// https://dom.spec.whatwg.org/#concept-event-fire
///
/// Can run script, allocate and change the tree.
pub(crate) fn fire_an_event(main_thread: &mut MainThread<'_>, target: NodeRef, event_type: usize, init: u8) -> bool {
    // FIXME: 1. Let recordingTimingAsTask be the result of calling start recording task time if needed given target's
    //           relevant settings object.

    // 2. If eventConstructor is not given, then let eventConstructor be Event.
    // 3. Let event be the result of creating an event given eventConstructor, in the relevant realm of target.
    // 4. Initialize event's type attribute to e.
    // 5. Initialize any other IDL attributes of event as described in the invocation of this algorithm.
    // NB: The event stays on the stack while listeners run, which keeps it alive.
    // SAFETY: The target is live, the caller keeps the type alive, and C++ returns a live event.
    let event = unsafe { (hooks(main_thread).create_event)(target, event_type, init) };

    // 6. Let result be the result of dispatching event at target, with legacy target override flag set if set.
    dispatch_event_at(main_thread, event, EventTargetRef::from(target)).not_canceled

    // FIXME: 7. If recordingTimingAsTask is true: ...
    // 8. Return result.
}

/// Fires an event whose type is the interned string whose raw word is `event_type`, with the EVENT_INIT_* bits `init`,
/// at `target`, which is `document` or is in it.
pub(crate) fn fire_an_event_at(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    target: EventTargetRef,
    event_type: usize,
    init: u8,
) {
    // NB: The event stays on the stack while listeners run, which keeps it alive.
    // SAFETY: The document is live, the caller keeps the type alive, and C++ returns a live event.
    let event = unsafe { (hooks(main_thread).create_event)(document, event_type, init) };
    dispatch_event_at(main_thread, event, target);
}

/// Fires a focus event of the type `event_type` at `node` or at its relevant global object, as `at` says, with
/// `related_target` as its relatedTarget, the WindowProxy of that relevant global object as its view, and the composed
/// flag set. https://html.spec.whatwg.org/multipage/interaction.html#fire-a-focus-event
///
/// Can run script, allocate and change the tree.
pub(crate) fn fire_focus_event(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    at: FocusEventAt,
    event_type: FocusEventType,
    related_target: Option<NodeRef>,
) {
    let mut window = NullableEventTargetRef::from(None);
    // NB: The event stays on the stack while listeners run, which keeps it alive.
    // SAFETY: The nodes are live, and the Rust bindings return a live event.
    let event =
        unsafe { (hooks(main_thread).create_focus_event)(node, event_type, related_target.into(), &mut window) };
    let target = match at {
        FocusEventAt::Node => EventTargetRef::from(node),
        FocusEventAt::RelevantGlobalObject => {
            Option::<EventTargetRef>::from(window).expect("the relevant global object of a document is a Window")
        }
    };
    dispatch_event_at(main_thread, event, target);
}

/// Fires the input event of a user edit of `target`, a form control, whose inputType attribute is the interned string
/// whose raw word is `input_type`, which the caller keeps alive, and whose data attribute is `data`, or null if it is
/// none: a trusted event named input that bubbles and is composed,
/// using InputEvent, whose isComposing attribute says whether an input method is composing in the node document of
/// `target`.
///
/// Can run script, allocate and change the tree.
pub(crate) fn fire_input_event(
    main_thread: &mut MainThread<'_>,
    target: NodeRef,
    input_type: usize,
    data: Option<&ak::Utf16String>,
) {
    // NB: The event stays on the stack while listeners run, which keeps it alive.
    // SAFETY: The target is live, the caller keeps the strings alive, and the bindings return a live event.
    let event = unsafe {
        (hooks(main_thread).create_input_event)(
            target,
            input_type,
            data.is_some(),
            data.map_or(0, ak::Utf16String::raw_identity),
        )
    };
    dispatch_event_at(main_thread, event, EventTargetRef::from(target));
}

/// Fires the trusted event `event` of user input, which is no MouseEvent, at `target`, and answers whether its canceled
/// flag is unset and whether it went through its path.
///
/// Can run script, allocate and change the tree.
pub(crate) fn fire_user_input_event(
    main_thread: &mut MainThread<'_>,
    event: EventRef,
    target: NodeRef,
) -> DispatchOutcome {
    dispatch_event_at(main_thread, event, EventTargetRef::from(target))
}

/// Dispatches `event` at `target`, with no target override, for a caller that has no use for whether a listener
/// threw.
///
/// Can run script, allocate and change the tree.
#[inline(always)]
pub(super) fn dispatch_event_at(
    main_thread: &mut MainThread<'_>,
    event: EventRef,
    target: EventTargetRef,
) -> DispatchOutcome {
    let mut legacy_output_did_listeners_throw = false;
    dispatch_event(
        main_thread,
        event,
        target,
        target,
        &mut legacy_output_did_listeners_throw,
    )
}

/// The registered table, which C++ sets once, before any event exists, and never changes after that.
#[repr(transparent)]
struct RegisteredHooks(UnsafeCell<Option<&'static EventHooks>>);

// SAFETY: The table is set once, before any event exists, and only the main thread, which dispatches every event, reads
//         it.
unsafe impl Sync for RegisteredHooks {}

static HOOKS: RegisteredHooks = RegisteredHooks(UnsafeCell::new(None));

fn hooks(_main_thread: &mut MainThread<'_>) -> &'static EventHooks {
    // SAFETY: Nothing writes the table after the first event exists, see RegisteredHooks.
    unsafe { *HOOKS.0.get() }.expect("the event hooks are registered before any event exists")
}

/// Registers the callbacks of dispatching an event.
///
/// # Safety
///
/// No event may exist yet, and the call must be made on the main thread, before any other thread starts.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_register_event_hooks(hooks: &'static EventHooks) {
    // SAFETY: Guaranteed by the caller.
    unsafe { *HOOKS.0.get() = Some(hooks) };
}

/// Steps 6 to 15 of inner invoke for `listener`: works out the global objects of the event's currentTarget and of the
/// listener's callback, skips the listener if either is a Window whose associated Document is not fully active, and
/// otherwise calls the listener's callback with `event`, reporting what it throws and setting
/// `legacy_output_did_listeners_throw` if it does.
/// https://dom.spec.whatwg.org/#concept-event-listener-inner-invoke
///
/// Can run script, allocate and change the tree.
fn run_listener(
    main_thread: &mut MainThread<'_>,
    event: EventRef,
    listener: EventListenerRef,
    invocation_target_in_shadow_tree: bool,
    legacy_output_did_listeners_throw: &mut bool,
) {
    let fields = listener.fields();
    // SAFETY: The callback is called on the main thread with a live event, and with the callback of a listener that a
    //         clone of a list keeps alive.
    let threw = unsafe {
        (hooks(main_thread).run_listener)(
            event,
            fields.callback_data(),
            invocation_target_in_shadow_tree,
            fields.passive() == Some(true),
        )
    };
    // 13. ... If this throws an exception, then:
    //     2. Set legacyOutputDidListenersThrowFlag if given.
    if threw {
        *legacy_output_did_listeners_throw = true;
    }
}

/// Whether the callback of `listener` is of the wrapper world of `event`, which is for one world, which C++ tells as only
/// the Rust bindings know the world of the event and of the callback.
///
/// Runs no script.
fn listener_is_of_world_of_event(
    main_thread: &mut MainThread<'_>,
    event: EventRef,
    listener: EventListenerRef,
) -> bool {
    // SAFETY: The callback is called on the main thread with a live event, and a listener a clone of a list keeps alive.
    unsafe { (hooks(main_thread).listener_is_of_world_of_event)(event, listener.fields().callback_data()) }
}

/// The steps that follow from adding a listener to `target`'s event listener list, or from removing it, which C++ owns:
/// telling the page and the target's class of the change. `steps` are the LISTENER_LIST_CHANGE_* steps to run, which
/// event_listeners.rs works out, and calls this only where there are any.
///
/// Runs no script.
pub(super) fn event_listener_list_changed(main_thread: &mut MainThread<'_>, target: EventTargetRef, steps: u8) {
    // SAFETY: The callback is called on the main thread with a live target.
    unsafe { (hooks(main_thread).event_listener_list_changed)(target, steps) };
}

/// The listener of an event handler of `target` named `name`, the raw word of an interned string, whose value is the
/// WebIDL::CallbackType `value`, or an internal raw uncompiled handler where it is null, as steps 4 and 5 of activating
/// the event handler create it, which C++ allocates, with the callback the Rust bindings create: of the event handler
/// of `other_world`, a wrapper world other than the main one, if given.
/// https://html.spec.whatwg.org/multipage/webappapis.html#activate-an-event-handler
///
/// Allocates. Runs no script, and leaves the tree as it is.
pub(super) fn create_event_handler_listener(
    main_thread: &mut MainThread<'_>,
    target: EventTargetRef,
    name: usize,
    value: Option<NonNull<c_void>>,
    other_world: Option<NonNull<c_void>>,
) -> EventListenerRef {
    // SAFETY: The callback is called on the main thread with a live target, a name the caller holds a reference to, and
    //         a live callback and world, if given.
    unsafe {
        (hooks(main_thread).create_event_handler_listener)(
            target,
            name,
            value.map_or(core::ptr::null_mut(), NonNull::as_ptr),
            other_world.map_or(core::ptr::null_mut(), NonNull::as_ptr),
        )
    }
}

/// Whether the Should element's inline behavior be blocked by Content Security Policy? algorithm returns "Blocked" when
/// executed upon `element`, "script attribute", and the string whose raw word is `value`, which C++ runs.
/// https://w3c.github.io/webappsec-csp/#should-block-inline
///
/// Runs no script, and leaves the tree as it is.
pub(super) fn inline_event_handler_is_blocked(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    value: usize,
) -> bool {
    // SAFETY: The callback is called on the main thread with a live element and a value the caller holds a reference
    //         to.
    unsafe { (hooks(main_thread).inline_event_handler_is_blocked)(element, value) }
}

/// The Window of `document` that `which` asks for, if any, which C++ keeps.
///
/// Runs no script, and leaves the tree as it is.
pub(super) fn window_of_document(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    which: WindowOfDocument,
) -> Option<EventTargetRef> {
    // SAFETY: The callback is called on the main thread with a live document.
    unsafe { (hooks(main_thread).window_of_document)(document, which) }.into()
}

/// Sets `event`'s type attribute value to the interned string whose raw word is `event_type`.
fn set_event_type(event: EventRef, event_type: usize) {
    // SAFETY: The caller keeps the interned string alive.
    event
        .core()
        .set_type(unsafe { ak::Utf16FlyString::from_raw_borrowed(event_type) });
}

/// The "get the parent" of `target`, an object that is no node, given `event`, which C++ answers for an object whose
/// class has one.
/// https://dom.spec.whatwg.org/#get-the-parent
///
/// Runs no script, and leaves the tree as it is.
fn get_the_parent_of_object(
    main_thread: &mut MainThread<'_>,
    target: EventTargetRef,
    event: EventRef,
) -> Option<EventTargetRef> {
    // SAFETY: The callback is called on the main thread with a live target and event.
    unsafe { (hooks(main_thread).get_the_parent)(target, event) }.into()
}

/// Whether `target`, a node whose class can have activation behavior, has it.
/// https://dom.spec.whatwg.org/#eventtarget-activation-behavior
///
/// Runs no script, and leaves the tree as it is.
fn has_activation_behavior(main_thread: &mut MainThread<'_>, target: EventTargetRef) -> bool {
    // SAFETY: The callback is called on the main thread with a live target.
    unsafe { (hooks(main_thread).has_activation_behavior)(target) }
}

/// Whether `target`, an element, is a disabled form control.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-disabled
///
/// Runs no script, and leaves the tree as it is.
fn is_disabled_form_control(main_thread: &mut MainThread<'_>, target: EventTargetRef) -> bool {
    // SAFETY: The callback is called on the main thread with a live target.
    unsafe { (hooks(main_thread).is_disabled_form_control)(target) }
}

pub(crate) fn is_mouse_pointer_event(main_thread: &mut MainThread<'_>, event: EventRef) -> bool {
    unsafe { (hooks(main_thread).is_mouse_pointer_event)(event) }
}

/// Sets `event`'s touch target list to `touch_targets`, and has a TouchEvent's touch lists follow it.
/// https://dom.spec.whatwg.org/#event-touch-target-list
///
/// Allocates. Runs no script, and leaves the tree as it is.
fn set_touch_target_list(main_thread: &mut MainThread<'_>, event: EventRef, touch_targets: &[EventTargetMember]) {
    event.core().touch_target_list().set(
        touch_targets
            .iter()
            // SAFETY: The event's path keeps the touch targets alive.
            .map(|touch_target| unsafe { EventTargetRef::from_member(touch_target) }),
    );
    // SAFETY: The callback is called on the main thread with a live event.
    unsafe { (hooks(main_thread).retarget_touch_lists)(event) }
}

/// Gives the coalesced events of `event`, a trusted PointerEvent, its target.
///
/// Runs no script, and leaves the tree as it is.
fn set_target_of_coalesced_events(main_thread: &mut MainThread<'_>, event: EventRef) {
    // SAFETY: The callback is called on the main thread with a live event.
    unsafe { (hooks(main_thread).set_target_of_coalesced_events)(event) }
}

/// An activation target of an event, with the activation behavior that Rust has for its class, if any, which the
/// dispatch runs without asking C++ of the target's activation behavior: an element of such a class has the
/// legacy-pre-activation and legacy-canceled-activation behaviors that Rust has for its class, if any.
#[derive(Clone, Copy)]
struct ActivationTarget {
    target: EventTargetRef,
    rust_activation_behavior: Option<ActivationBehaviorStep>,
}

/// `target` as an activation target, if it has activation behavior, asking C++ only for a node whose class can have it,
/// and does not have it in Rust.
// OPTIMIZATION: The dispatch asks this of every target in an event path until one has activation behavior, and of most
//               only the bit of their class, which is checked inline.
#[inline(always)]
fn as_activation_target(main_thread: &mut MainThread<'_>, target: EventTargetRef) -> Option<ActivationTarget> {
    if target.class_id().steps() & NODE_CLASS_HAS_ACTIVATION_BEHAVIOR == 0 {
        return None;
    }
    as_activation_target_of_class_with_activation_behavior(main_thread, target)
}

/// `target`, whose class can have activation behavior, as an activation target, if it has activation behavior.
#[inline(never)]
fn as_activation_target_of_class_with_activation_behavior(
    main_thread: &mut MainThread<'_>,
    target: EventTargetRef,
) -> Option<ActivationTarget> {
    if element_steps::activation_behavior(target.class_id()).is_none() {
        return has_activation_behavior(main_thread, target).then_some(ActivationTarget {
            target,
            rust_activation_behavior: None,
        });
    }
    let node = target.as_node().expect("only a node has activation behavior in Rust");
    element_steps::activation_behavior_of(main_thread, node).map(|activation_behavior| ActivationTarget {
        target,
        rust_activation_behavior: Some(activation_behavior),
    })
}

/// Step 6.12 of dispatching `event`: runs `activation_target`'s legacy-pre-activation behavior, if it has one. Before
/// that, answers whether the clicked target, `activation_event_target`, is an interactive descendant of an activation
/// target that is a label, which the label's activation behavior needs after listeners may have moved it.
///
/// Can run script, allocate and change the tree.
fn run_legacy_pre_activation_behavior(
    main_thread: &mut MainThread<'_>,
    activation_target: ActivationTarget,
    activation_event_target: EventTargetRef,
) -> bool {
    if activation_target.rust_activation_behavior.is_some() {
        if let Some((legacy_pre_activation_behavior, _)) =
            element_steps::legacy_activation_behaviors(activation_target.target.class_id())
        {
            let node = activation_target
                .target
                .as_node()
                .expect("only a node has activation behavior in Rust");
            legacy_pre_activation_behavior(main_thread, node);
            return false;
        }
        // NB: Keep the original interactive ancestry if listeners remove or reparent the clicked node.
        let Some(label) = activation_target
            .target
            .as_node()
            .filter(|node| node.class_id() == NodeClassId::HTMLLabelElement)
        else {
            return false;
        };
        return label::is_interactive_descendant_event_target(main_thread, label, activation_event_target.as_node());
    }
    // NB: No class with activation behavior in C++ has a legacy-pre-activation behavior.
    false
}

/// Whether `button` has a form owner that it submits or resets as it is activated.
fn button_submits_or_resets_its_form(main_thread: &MainThread<'_>, button: NodeRef) -> bool {
    form_owner(button).is_some() && (is_submit_button(main_thread, button) || is_reset_button(button))
}

/// Whether `button` is a button element in the Reset state or an input element in the Reset Button state.
fn is_reset_button(button: NodeRef) -> bool {
    let state = button.element_core().expect("a button is an element").class_state();
    match button.class_id() {
        NodeClassId::HTMLButtonElement => state == BUTTON_TYPE_STATE_RESET,
        NodeClassId::HTMLInputElement => state == INPUT_TYPE_STATE_RESET_BUTTON,
        _ => false,
    }
}

/// The link above `button` in the path of `event`, as the activation target that the button leaves
/// the activation to, if any: the link, or an enabled button between them that submits or resets its form.
///
/// Runs no script, and leaves the tree as it is.
fn link_activation_target_above_button(
    main_thread: &mut MainThread<'_>,
    event: EventRef,
    button: NodeRef,
) -> Option<ActivationTarget> {
    // SAFETY: The event's path keeps the targets of its items alive.
    let targets: Vec<EventTargetRef> = event
        .core()
        .path()
        .items()
        .iter()
        .map(|item| unsafe { item.invocation_target() })
        .collect();
    let mut passed_button = false;
    let mut intervening_activation_target = None;
    for invocation_target in targets {
        let node = invocation_target.as_node();
        if node == Some(button) {
            passed_button = true;
            continue;
        }
        if !passed_button {
            continue;
        }
        let Some(activation_target) = as_activation_target(main_thread, invocation_target) else {
            continue;
        };

        // INTEROP: An intervening form-associated submit or reset button consumes activation before it can reach the
        //          link, even when its form action is canceled.
        if let Some(ancestor_button) = node.filter(|node| node.class_id() == NodeClassId::HTMLButtonElement)
            && !is_disabled_form_control_element(main_thread, ancestor_button)
            && button_submits_or_resets_its_form(main_thread, ancestor_button)
        {
            intervening_activation_target.get_or_insert(activation_target);
            continue;
        }

        if node.is_some_and(|node| node.class_id() == NodeClassId::HTMLAnchorElement) {
            return Some(intervening_activation_target.unwrap_or(activation_target));
        }

        // NB: Keep other intervening activation behaviors, such as labels, as boundaries. The link fallback must not
        //     bypass them just because the clicked button is plain.
        return None;
    }
    None
}

/// The activation target of `event` once its listeners have run, for `activation_target`: a link that contains a
/// button that neither submits nor resets a form as the activation target is, as other browsers have it.
///
/// Runs no script, and leaves the tree as it is.
fn activation_target_after_listeners(
    main_thread: &mut MainThread<'_>,
    event: EventRef,
    activation_target: ActivationTarget,
) -> ActivationTarget {
    let Some(button) = activation_target.target.as_node().filter(|node| is_button(*node)) else {
        return activation_target;
    };
    if !event.core().bubbles() {
        return activation_target;
    }
    let Some(link_activation_target) = link_activation_target_above_button(main_thread, event, button) else {
        return activation_target;
    };
    if is_disabled_form_control_element(main_thread, button)
        || button_submits_or_resets_its_form(main_thread, button)
        || (button.class_id() == NodeClassId::HTMLButtonElement
            && get_the_attr_associated_element(
                main_thread,
                button,
                ReflectedTarget::Element,
                ReflectedElementAttribute::CommandFor,
            )
            .is_some())
        || popover_target_element(main_thread, button).is_some()
    {
        return activation_target;
    }
    link_activation_target
}

/// Step 12.1 of dispatching `event`: runs `activation_target`'s activation behavior with `event`.
///
/// Can run script, allocate and change the tree.
fn run_activation_behavior(
    main_thread: &mut MainThread<'_>,
    event: EventRef,
    activation_target: ActivationTarget,
    is_interactive_label_descendant: bool,
) {
    if let Some(activation_behavior) = activation_target.rust_activation_behavior {
        let node = activation_target
            .target
            .as_node()
            .expect("only a node has activation behavior in Rust");
        activation_behavior(main_thread, node, event, is_interactive_label_descendant);
        return;
    }
    // SAFETY: The callback is called on the main thread with a live event and target.
    unsafe { (hooks(main_thread).run_activation_behavior)(event, activation_target.target) };
}

/// Step 12.2 of dispatching an event: runs `activation_target`'s legacy-canceled-activation behavior, if it has one.
///
/// Can run script, allocate and change the tree.
fn run_legacy_canceled_activation_behavior(main_thread: &mut MainThread<'_>, activation_target: ActivationTarget) {
    if activation_target.rust_activation_behavior.is_some()
        && let Some((_, legacy_canceled_activation_behavior)) =
            element_steps::legacy_activation_behaviors(activation_target.target.class_id())
    {
        let node = activation_target
            .target
            .as_node()
            .expect("only a node has activation behavior in Rust");
        legacy_canceled_activation_behavior(main_thread, node);
    }
    // NB: No class with activation behavior in C++ has a legacy-canceled-activation behavior.
}

/// What dispatch reads of the event that does not change while its path is built.
#[derive(Clone, Copy)]
struct PathFacts {
    composed: bool,
    type_is_load: bool,
}

/// How dispatch reached the next invocation target.
#[derive(Clone, Copy, PartialEq)]
enum EventParent {
    TreeParent(EventTargetRef),
    AssignedSlot(NodeRef),
    Other(EventTargetRef),
}

impl EventParent {
    fn target(self) -> EventTargetRef {
        match self {
            Self::AssignedSlot(slot) => slot.into(),
            Self::TreeParent(target) | Self::Other(target) => target,
        }
    }
}

/// https://dom.spec.whatwg.org/#get-the-parent
///
/// `first_invocation_target` is the invocation target of the first item of the event's path.
// Let the listener check walk the path without materializing the kind of parent at each step.
#[inline(always)]
fn get_the_parent(
    main_thread: &mut MainThread<'_>,
    event: EventRef,
    facts: PathFacts,
    target: EventTargetRef,
    first_invocation_target: EventTargetRef,
) -> Option<EventParent> {
    let Some(node) = target.as_node() else {
        // NB: Only an object whose class has a "get the parent" of its own can answer anything but null.
        if target.core().flags() & EVENT_TARGET_HAS_GET_THE_PARENT == 0 {
            return None;
        }
        return get_the_parent_of_object(main_thread, target, event).map(EventParent::Other);
    };

    if node.node_type() == NodeType::DOCUMENT_NODE {
        // A document's get the parent algorithm, given an event, returns null if event's type attribute value is
        // "load" or document does not have a browsing context; otherwise the document's relevant global object.
        // NB: The document's Window is its relevant global object, and it has none without a browsing context.
        if facts.type_is_load {
            return None;
        }
        return node.window().map(EventParent::Other);
    }

    if node.is_shadow_root() {
        // A shadow root's get the parent algorithm, given an event, returns null if event's composed flag is unset and
        // shadow root is the root of event's path's first event path item's invocation target; otherwise shadow root's
        // host.
        if !facts.composed
            && first_invocation_target
                .as_node()
                .is_some_and(|first| first.root() == node)
        {
            return None;
        }
        return node.host().map(|host| EventParent::Other(host.into()));
    }

    // A node's get the parent algorithm, given an event, returns the node's assigned slot, if node is assigned;
    // otherwise node's parent.
    if let Some(slot) = node.assigned_slot() {
        return Some(EventParent::AssignedSlot(slot));
    }
    node.parent().map(|parent| EventParent::TreeParent(parent.into()))
}

/// Whether `root`, the root of a tree, is a shadow-including inclusive ancestor of `node`.
/// https://dom.spec.whatwg.org/#concept-shadow-including-inclusive-ancestor
fn root_is_shadow_including_inclusive_ancestor_of(root: NodeRef, node: NodeRef) -> bool {
    // NB: A root is an inclusive ancestor of exactly the nodes of its tree. Beyond that, the ancestors of a shadow root's
    //     host are its shadow-including ancestors.
    let mut node_root = node.root();
    loop {
        if node_root == root {
            return true;
        }
        if !node_root.is_shadow_root() {
            return false;
        }
        let Some(host) = node_root.host() else {
            return false;
        };
        node_root = host.root();
    }
}

/// https://dom.spec.whatwg.org/#retarget
pub(super) fn retarget(a: Option<EventTargetRef>, b: Option<EventTargetRef>) -> Option<EventTargetRef> {
    let mut a = a?;
    // To retarget an object A against an object B, repeat these steps until they return an object:
    loop {
        // 1. If one of the following is true
        //    - A is not a node
        //    - A's root is not a shadow root
        //    - B is a node and A's root is a shadow-including inclusive ancestor of B
        //    then return A.
        let Some(a_node) = a.as_node() else {
            return Some(a);
        };
        let a_root = a_node.root();
        if !a_root.is_shadow_root() {
            return Some(a);
        }
        if b.and_then(EventTargetRef::as_node)
            .is_some_and(|b_node| root_is_shadow_including_inclusive_ancestor_of(a_root, b_node))
        {
            return Some(a);
        }

        // 2. Set A to A's root's host.
        a = EventTargetRef::from(a_root.host()?);
    }
}

/// https://dom.spec.whatwg.org/#retarget, for a node against a node.
pub(crate) fn retarget_node(a: NodeRef, b: NodeRef) -> NodeRef {
    retarget(Some(EventTargetRef::from(a)), Some(EventTargetRef::from(b)))
        .and_then(EventTargetRef::as_node)
        .expect("retargeting a node returns a node")
}

/// Whether `target` is a node whose root is a shadow root.
fn is_node_in_shadow_tree(target: Option<EventTargetRef>) -> bool {
    target
        .and_then(EventTargetRef::as_node)
        .is_some_and(|node| node.root().is_shadow_root())
}

/// https://dom.spec.whatwg.org/#concept-event-path-append
fn append_to_an_event_path(
    event: EventRef,
    invocation_target: EventTargetRef,
    shadow_adjusted_target: Option<EventTargetRef>,
    related_target: Option<EventTargetRef>,
    touch_targets: impl ExactSizeIterator<Item = Option<EventTargetRef>>,
    slot_in_closed_tree: bool,
) {
    // 1. Let invocationTargetInShadowTree be false.
    // 2. If invocationTarget is a node and its root is a shadow root, then set invocationTargetInShadowTree to true.
    let invocation_target_in_shadow_tree = is_node_in_shadow_tree(Some(invocation_target));

    // 3. Let rootOfClosedTree be false.
    // 4. If invocationTarget is a shadow root whose mode is "closed", then set rootOfClosedTree to true.
    let root_of_closed_tree = invocation_target.as_node().is_some_and(NodeRef::is_closed_shadow_root);

    // 5. Append a new event path item to event's path whose invocation target is invocationTarget,
    //    invocation-target-in-shadow-tree is invocationTargetInShadowTree, shadow-adjusted target is
    //    shadowAdjustedTarget, relatedTarget is relatedTarget, touch target list is touchTargets, root-of-closed-tree is
    //    rootOfClosedTree, and slot-in-closed-tree is slotInClosedTree.
    event.core().path().append(
        EventPathItem::new(
            invocation_target,
            shadow_adjusted_target,
            related_target,
            invocation_target_in_shadow_tree,
            root_of_closed_tree,
            slot_in_closed_tree,
        ),
        touch_targets,
    );
}

/// Whether `target` is an element that is a disabled form control.
fn target_is_disabled_form_control(main_thread: &mut MainThread<'_>, target: EventTargetRef) -> bool {
    target.as_node().is_some_and(NodeRef::is_element) && is_disabled_form_control(main_thread, target)
}

/// Dispatches `event` to `target`, with `target_override`, which is `target` unless the legacy target override flag is
/// given. `types` are the event's type and legacy type, and their bits in the listener type
/// summaries of the targets' cores, and `flags` are DISPATCH_* flags. Returns the event's target as its listeners last
/// saw it, before dispatch may clear it, and whether the event went through its path.
/// https://dom.spec.whatwg.org/#concept-event-dispatch
pub(crate) fn dispatch(
    main_thread: &mut MainThread<'_>,
    event: EventRef,
    mut target: EventTargetRef,
    target_override: EventTargetRef,
    types: EventTypes,
    flags: u8,
    legacy_output_did_listeners_throw: &mut bool,
) -> Dispatched {
    // 1. Set event's dispatch flag.
    event.core().set_dispatch(true);

    // 2. Let targetOverride be target, if legacy target override flag is not given, and target's associated Document
    //    otherwise.
    // NB: C++ works out targetOverride.

    // 3. Let activationTarget be null.
    let mut activation_target: Option<ActivationTarget> = None;
    // NB: Labels need the click target relative to their tree, even after dispatch retargets or clears event.target.
    let mut activation_event_target = target;
    let mut is_interactive_label_descendant = false;

    // 4. Let relatedTarget be the result of retargeting event's relatedTarget against target.
    // SAFETY: The caller keeps the event alive, and so its targets.
    let event_related_target = unsafe { event.core().related_target() };
    let mut related_target = retarget(event_related_target, Some(target));

    // 5. Let clearTargets be false.
    let mut clear_targets = false;

    let facts = PathFacts {
        composed: event.core().composed(),
        type_is_load: flags & DISPATCH_TYPE_IS_LOAD != 0,
    };
    let is_trusted = event.core().is_trusted();
    let had_touch_targets = event.core().touch_target_list().len() != 0;
    let is_activation_event = flags & DISPATCH_IS_ACTIVATION_EVENT != 0;
    let path_ends_below_disabled_form_control = flags & DISPATCH_PATH_ENDS_BELOW_DISABLED_FORM_CONTROL != 0;

    // OPTIMIZATION: A node with no listeners on its event path can skip dispatch unless we need to run
    //               activation behavior or work out which targets script can see afterwards.
    let mut should_dispatch = is_activation_event
        || target.as_node().is_none_or(|node| {
            let needs_retargeting =
                !is_trusted && (had_touch_targets || event_related_target.is_some() || node.root().is_shadow_root());
            needs_retargeting || has_listener_on_event_path(main_thread, event, facts, target, types.bits)
        });
    if !should_dispatch && !is_trusted {
        // NB: Script can still read the target of an event it dispatched. Outside a shadow tree and with no
        //     related target or touch targets, dispatch would leave targetOverride on the event.
        event.core().set_target(Some(target_override));
    }

    // AD-HOC: The spec only has a disabled form control prevent the click events queued on the user interaction task
    //         source from being dispatched on it:
    //         https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#enabling-and-disabling-form-controls:-the-disabled-attribute
    //         But no mousedown, mouseup, click, or dblclick from the user reaches a disabled form control, or anything
    //         above it: The path of such an event ends below the control, so a press on the control's own box
    //         dispatches nothing. Every other event (pointer events, mouseover, mousemove, wheel, ...) reaches it as
    //         usual. See https://github.com/whatwg/html/issues/2368.
    if path_ends_below_disabled_form_control && target_is_disabled_form_control(main_thread, target) {
        should_dispatch = false;
    }

    // 6. If target is not relatedTarget or target is event's relatedTarget, then:
    if should_dispatch && (related_target != Some(target) || event_related_target == Some(target)) {
        // 1. Let touchTargets be a new list.
        // 2. For each touchTarget of event's touch target list, append the result of retargeting touchTarget against
        //    target to touchTargets.
        // SAFETY: The list is unchanged until a listener runs, after the last use of this view of it.
        let touch_target_list = unsafe { event.core().touch_target_list().as_slice() };
        event.core().path().begin(touch_target_list.len());
        let touch_targets_against = |against: EventTargetRef| {
            touch_target_list
                .iter()
                // SAFETY: The event keeps its touch targets alive.
                .map(move |touch_target| retarget(unsafe { EventTargetRef::from_member(touch_target) }, Some(against)))
        };

        // 3. Append to an event path with event, target, targetOverride, relatedTarget, touchTargets, and false.
        append_to_an_event_path(
            event,
            target,
            Some(target_override),
            related_target,
            touch_targets_against(target),
            false,
        );
        let first_invocation_target = target;
        // Remember the last item with a shadow-adjusted target for clearTargets and the first capture.
        let mut target_item_index = 0;

        // 4. Let isActivationEvent be true, if event is a MouseEvent object and event's type attribute is "click";
        //    otherwise false.
        // NB: C++ tells whether it is, see DISPATCH_IS_ACTIVATION_EVENT.

        // 5. If isActivationEvent is true and target has activation behavior, then set activationTarget to target.
        if is_activation_event && let Some(target_as_activation_target) = as_activation_target(main_thread, target) {
            activation_target = Some(target_as_activation_target);
            activation_event_target = target;
        }

        // 6. Let slottable be target, if target is a slottable and is assigned, and null otherwise.
        // 7. Let slotInClosedTree be false.
        // 8. Let parent be the result of invoking target's get the parent with event.
        // NB: Get the parent already checks for an assigned slot. Keep that information for steps 9.1 and 9.2.
        let mut parent = get_the_parent(main_thread, event, facts, target, first_invocation_target);

        // 9. While parent is non-null:
        while let Some(event_parent) = parent {
            let current_parent = event_parent.target();
            if path_ends_below_disabled_form_control && target_is_disabled_form_control(main_thread, current_parent) {
                break;
            }

            // 1. If slottable is non-null:
            //    1. Assert: parent is a slot.
            //    2. Set slottable to null.
            //    3. If parent's root is a shadow root whose mode is "closed", then set slotInClosedTree to true.
            let slot_in_closed_tree =
                matches!(event_parent, EventParent::AssignedSlot(slot) if slot.root().is_closed_shadow_root());

            // 2. If parent is a slottable and is assigned, then set slottable to parent.
            // NB: Done by get_the_parent in step 9.

            // 3. Let relatedTarget be the result of retargeting event's relatedTarget against parent.
            related_target = retarget(event_related_target, Some(current_parent));

            // 4. Let touchTargets be a new list.
            // 5. For each touchTarget of event's touch target list, append the result of retargeting touchTarget
            //    against parent to touchTargets.
            let touch_targets = touch_targets_against(current_parent);

            // 6. If parent is a Window object, or parent is a node and target's root is a shadow-including inclusive
            //    ancestor of parent, then:
            // INTEROP: A parent that is neither a Window object nor a node, such as the transaction and the connection
            //          an IndexedDB request propagates its events to, is handled like a Window object too. This keeps
            //          the event's target as it propagates, as other browsers do.
            // OPTIMIZATION: The previous invocation target is in scope, since we made it the target if it wasn't.
            //               Its ordinary tree parent has the same root. Check again across slots and shadow hosts.
            let parent_is_in_scope = matches!(event_parent, EventParent::TreeParent(_))
                || match (current_parent.as_node(), target.as_node()) {
                    (Some(parent_node), Some(target_node)) => {
                        root_is_shadow_including_inclusive_ancestor_of(target_node.root(), parent_node)
                    }
                    _ => true,
                };
            let shadow_adjusted_target = if parent_is_in_scope {
                None
            } else {
                // 7. Otherwise, if parent is relatedTarget, then set parent to null.
                if related_target == Some(current_parent) {
                    break;
                }
                // 1. Set target to parent.
                target = current_parent;
                Some(target)
            };

            // NB: A new target can activate even for an event that does not bubble.
            if is_activation_event
                && activation_target.is_none()
                && (shadow_adjusted_target.is_some() || event.core().bubbles())
                && let Some(parent_as_activation_target) = as_activation_target(main_thread, current_parent)
            {
                activation_target = Some(parent_as_activation_target);
                activation_event_target = target;
            }

            // NB: Only a change of target sets the shadow-adjusted target on this path entry.
            if shadow_adjusted_target.is_some() {
                target_item_index = event.core().path().items().len();
            }
            append_to_an_event_path(
                event,
                current_parent,
                shadow_adjusted_target,
                related_target,
                touch_targets,
                slot_in_closed_tree,
            );

            // 9. If parent is non-null, then set parent to the result of invoking parent's get the parent with event.
            parent = get_the_parent(main_thread, event, facts, current_parent, first_invocation_target);

            // 10. Set slotInClosedTree to false.
            // NB: Computed afresh on each iteration.
        }

        // 10. Let clearTargetsItem be the last event path item in event's path whose shadow-adjusted target is
        //     non-null.
        // 11. If clearTargetsItem's shadow-adjusted target, clearTargetsItem's relatedTarget, or an EventTarget object
        //     in clearTargetsItem's touch target list is a node whose root is a shadow root: set clearTargets to true.
        {
            let path = event.core().path();
            let clear_targets_item = &path.items()[target_item_index];
            // SAFETY: The event's path keeps the targets of its items alive.
            unsafe {
                clear_targets = is_node_in_shadow_tree(clear_targets_item.shadow_adjusted_target())
                    || is_node_in_shadow_tree(clear_targets_item.related_target())
                    || path
                        .touch_targets(target_item_index)
                        .iter()
                        .any(|touch_target| is_node_in_shadow_tree(EventTargetRef::from_member(touch_target)));
            }
        }

        // 12. If activationTarget is non-null and activationTarget has legacy-pre-activation behavior, then run
        //     activationTarget's legacy-pre-activation behavior.
        if let Some(activation_target) = activation_target {
            is_interactive_label_descendant =
                run_legacy_pre_activation_behavior(main_thread, activation_target, activation_event_target);
        }

        // 13. For each item of event's path, in reverse order:
        // NB: The path holds its items for as long as the dispatch takes, and only the dispatch writes them, but each is
        //     read anew after listeners ran, as is the event's state.
        // NB: The target item of an item is the last item at or before it whose shadow-adjusted target is non-null,
        //     which is never after the target item of a later item, so the loops find each by looking at every item
        //     at most once.
        // OPTIMIZATION: An invocation that runs no listener only updates the event's state. The next invocation
        //               sets it all again, and the target always gets a bubbling invocation, even for an event
        //               that doesn't bubble. Leave touch and trusted pointer events to invoke(), since they can
        //               also retarget touches and coalesced events.
        let can_skip_empty_captures = !had_touch_targets && flags & DISPATCH_IS_TRUSTED_POINTER_EVENT == 0;
        let mut item_index = event.core().path().items().len();
        while item_index > 0 {
            item_index -= 1;
            let Some(item) = event.core().path().item(item_index) else {
                break;
            };
            if can_skip_empty_captures {
                // NB: An earlier listener may have added a capturing listener, so check each target as we reach it.
                // SAFETY: The event's path keeps the targets of its items alive.
                let invocation_target = unsafe { item.invocation_target() };
                if !invocation_target.core().may_have_listeners(types.bits, true) {
                    continue;
                }
            }

            // 1. If item's shadow-adjusted target is non-null, then set event's eventPhase attribute to AT_TARGET.
            // 2. Otherwise, set event's eventPhase attribute to CAPTURING_PHASE.
            event.core().set_event_phase(match item.has_shadow_adjusted_target() {
                true => EVENT_PHASE_AT_TARGET,
                false => EVENT_PHASE_CAPTURING,
            });

            // 3. Invoke with item, event, "capturing", and legacyOutputDidListenersThrowFlag if given.
            if target_item_index > item_index {
                let items = event.core().path().items();
                target_item_index = (0..=item_index)
                    .rev()
                    .find(|&index| items[index].has_shadow_adjusted_target())
                    .expect("the first event path item has a shadow-adjusted target");
            }
            invoke(
                main_thread,
                event,
                item_index,
                target_item_index,
                InvocationPhase::Capturing,
                types,
                flags,
                legacy_output_did_listeners_throw,
            );
        }

        // 14. For each item of event's path:
        // OPTIMIZATION: Check for listeners as we reach each ancestor. Always invoke at targets, since even an
        //               empty invocation there can change the target that survives dispatch.
        let can_skip_empty_ancestors = can_skip_empty_captures && event_related_target.is_none();
        let mut item_index = 0;
        let mut target_item = 0;
        while let Some(item) = event.core().path().item(item_index) {
            // 1. If item's shadow-adjusted target is non-null, then set event's eventPhase attribute to AT_TARGET.
            if item.has_shadow_adjusted_target() {
                target_item = item_index;
                event.core().set_event_phase(EVENT_PHASE_AT_TARGET);
            }
            // 2. Otherwise:
            else {
                // 1. If event's bubbles attribute is false, then continue.
                if !event.core().bubbles() {
                    item_index += 1;
                    continue;
                }

                if can_skip_empty_ancestors {
                    // SAFETY: The event's path keeps the invocation target alive.
                    let invocation_target = unsafe { item.invocation_target() };
                    if !invocation_target.core().may_have_listeners(types.bits, false) {
                        item_index += 1;
                        continue;
                    }
                }

                // 2. Set event's eventPhase attribute to BUBBLING_PHASE.
                event.core().set_event_phase(EVENT_PHASE_BUBBLING);
            }

            // 3. Invoke with item, event, "bubbling", and legacyOutputDidListenersThrowFlag if given.
            invoke(
                main_thread,
                event,
                item_index,
                target_item,
                InvocationPhase::Bubbling,
                types,
                flags,
                legacy_output_did_listeners_throw,
            );
            item_index += 1;
        }
    }

    // INTEROP: Buttons inside links that neither submit nor reset a form allow the link's default action. Check after
    //          event listeners have run, since a click listener can give the button a submit, reset, command, or
    //          popover action.
    if let Some(current_activation_target) = activation_target {
        let new_activation_target = activation_target_after_listeners(main_thread, event, current_activation_target);
        // NB: An input that leaves its activation to the link runs neither its activation behavior nor its
        //     legacy-canceled-activation behavior, so what its legacy-pre-activation behavior saved is forgotten here.
        if new_activation_target.target != current_activation_target.target
            && let Some(input) = current_activation_target
                .target
                .as_node()
                .filter(|node| node.class_id() == NodeClassId::HTMLInputElement)
        {
            forget_legacy_pre_activation_state(input);
        }
        activation_target = Some(new_activation_target);
    }

    // NB: The last target of the event, which finalizing event timing uses, is cleared by the next steps.
    // SAFETY: The caller keeps the event alive, and so its targets.
    let last_target = unsafe { event.core().target() }.unwrap_or(target);

    // 7. Set event's eventPhase attribute to NONE.
    event.core().set_event_phase(EVENT_PHASE_NONE);

    // 8. Set event's currentTarget attribute to null.
    event.core().set_current_target(None);

    // 9. Set event's path to the empty list.
    event.core().path().clear();

    // 10. Unset event's dispatch flag, stop propagation flag, and stop immediate propagation flag.
    event.core().set_dispatch(false);
    event.core().unset_propagation_flags();

    // 11. If clearTargets is true:
    if clear_targets {
        // 1. Set event's target to null.
        event.core().set_target(None);

        // 2. Set event's relatedTarget to null.
        event.core().set_related_target(None);

        // 3. Set event's touch target list to the empty list.
        if had_touch_targets {
            set_touch_target_list(main_thread, event, &[]);
        }
    }

    // AD-HOC: The coalesced events of a trusted pointer event keep its final target, also when script dispatches the
    //         event again.
    if flags & DISPATCH_IS_TRUSTED_POINTER_EVENT != 0 {
        set_target_of_coalesced_events(main_thread, event);
    }

    // 12. If activationTarget is non-null:
    if let Some(activation_target) = activation_target {
        // 1. If event's canceled flag is unset, then run activationTarget's activation behavior with event.
        if !event.core().canceled() {
            run_activation_behavior(main_thread, event, activation_target, is_interactive_label_descendant);
        }
        // 2. Otherwise, if activationTarget has legacy-canceled-activation behavior, then run activationTarget's
        //    legacy-canceled-activation behavior.
        else {
            run_legacy_canceled_activation_behavior(main_thread, activation_target);
        }
    }

    // 13. Return false if event's canceled flag is set; otherwise true.
    // NB: The caller reads the canceled flag.
    Dispatched {
        last_target,
        went_through_path: should_dispatch,
    }
}

/// What dispatching an event did, besides what it left on the event.
pub(crate) struct Dispatched {
    /// The event's target as its listeners last saw it, before dispatch may clear it.
    last_target: EventTargetRef,
    /// Whether the event went through its path, where its listeners and activation behavior can run. An event that
    /// did not ran no script, and changed nothing but itself.
    went_through_path: bool,
}

/// What dispatching a trusted event answers: whether its canceled flag is unset, and whether it went through its path,
/// see [`Dispatched`].
#[derive(Clone, Copy)]
pub(crate) struct DispatchOutcome {
    pub not_canceled: bool,
    pub went_through_path: bool,
}

/// Whether a target on the path `event` takes from `target` may have a listener for the event, see
/// DOM::EventDispatcher::dispatch(). The path is not built yet.
fn has_listener_on_event_path(
    main_thread: &mut MainThread<'_>,
    event: EventRef,
    facts: PathFacts,
    target: EventTargetRef,
    type_bits: u16,
) -> bool {
    let mut ancestor = Some(target);
    while let Some(current) = ancestor {
        if current.core().may_have_any_listeners(type_bits) {
            return true;
        }
        ancestor = get_the_parent(main_thread, event, facts, current, target).map(EventParent::target);
    }
    false
}

/// Whether a target on the path `event`, which is not being dispatched, would take from `target` has a listener of its
/// type that is not passive.
pub(super) fn event_path_has_non_passive_listener(
    main_thread: &mut MainThread<'_>,
    event: EventRef,
    target: EventTargetRef,
) -> bool {
    let type_raw = event.type_raw();
    let facts = PathFacts {
        composed: event.core().composed(),
        type_is_load: type_raw == ak::fly_string_raw!("load"),
    };
    let mut ancestor = Some(target);
    while let Some(current) = ancestor {
        if event_listeners::has_non_passive_listener(&current, type_raw) {
            return true;
        }
        ancestor = get_the_parent(main_thread, event, facts, current, target).map(EventParent::target);
    }
    false
}

/// https://dom.spec.whatwg.org/#concept-event-listener-invoke
#[allow(clippy::too_many_arguments)]
fn invoke(
    main_thread: &mut MainThread<'_>,
    event: EventRef,
    item_index: usize,
    target_item_index: usize,
    phase: InvocationPhase,
    types: EventTypes,
    flags: u8,
    legacy_output_did_listeners_throw: &mut bool,
) {
    let core = event.core();
    let path = core.path();
    let item = &path.items()[item_index];

    // 1. Let targetItem be pathItem.
    // 2. While targetItem's shadow-adjusted target is null: set targetItem to the event path item preceding
    //    targetItem in event's path.
    let target_item = &path.items()[target_item_index];

    // 3. Set event's target to targetItem's shadow-adjusted target.
    // SAFETY: The event's path keeps the targets of its items alive.
    let target = unsafe { target_item.shadow_adjusted_target() };
    // AD-HOC: Coalesced events have the same target as the trusted pointer event they were coalesced into.
    // SAFETY: The caller keeps the event alive, and so its targets.
    let target_changed = unsafe { core.target() } != target;
    core.set_target(target);

    // 4. Set event's relatedTarget to pathItem's relatedTarget.
    // SAFETY: The event's path keeps the targets of its items alive.
    core.set_related_target(unsafe { item.related_target() });

    // 5. Set event's touch target list to pathItem's touch target list.
    // OPTIMIZATION: Every path item has the same touch target count. Ordinary events keep their empty list.
    let has_touch_targets = path.touch_target_count() != 0;

    // 6. If event's stop propagation flag is set, then return.
    let stop_propagation = core.stop_propagation();

    // 7. Initialize event's currentTarget attribute to pathItem's invocation target.
    // SAFETY: The event's path keeps the targets of its items alive.
    let invocation_target = unsafe { item.invocation_target() };
    let invocation_target_in_shadow_tree = item.invocation_target_in_shadow_tree();

    if target_changed && flags & DISPATCH_IS_TRUSTED_POINTER_EVENT != 0 {
        set_target_of_coalesced_events(main_thread, event);
    }
    if has_touch_targets {
        let path = event.core().path();
        set_touch_target_list(main_thread, event, path.touch_targets(item_index));
    }
    if stop_propagation {
        return;
    }
    event.core().set_current_target(Some(invocation_target));

    // OPTIMIZATION: Inner invoke runs no listener of another type, so a target whose core says it has no listener of the
    //               event's type, or of its legacy type, for this phase has nothing to run.
    if !invocation_target
        .core()
        .may_have_listeners(types.bits, phase == InvocationPhase::Capturing)
    {
        return;
    }

    // 8. Let listeners be a clone of event's currentTarget attribute value's event listener list.
    // NOTE: This avoids event listeners added after this point from being run. Note that removal still has an effect
    //       due to the removed field.
    // OPTIMIZATION: Inner invoke runs no listener registered for another type, so leave those out of the clone. If the
    //               event is trusted, step 11 renames the event and runs inner invoke again, so the clone includes the
    //               listeners of the legacy event type as well.
    with_cloned_listeners(
        invocation_target,
        types.event_type,
        types.legacy_event_type,
        None,
        0,
        &mut |listeners| {
            // 9. Let invocationTargetInShadowTree be pathItem's invocation-target-in-shadow-tree.
            // 10. Let found be the result of running inner invoke with event, listeners, phase,
            //     invocationTargetInShadowTree, and legacyOutputDidListenersThrowFlag if given.
            let found = inner_invoke(
                main_thread,
                event,
                invocation_target,
                listeners,
                types.event_type,
                phase,
                invocation_target_in_shadow_tree,
                legacy_output_did_listeners_throw,
            );

            // 11. If found is false and event's isTrusted attribute is true:
            if !found && event.core().is_trusted() {
                // 1. Let originalEventType be event's type attribute value.
                let original_event_type = types.event_type;

                // 2. If event's type attribute value is a match for any of the strings in the first column in the
                //    following table, set event's type attribute value to the string in the second column on the same
                //    row as the matching string, and return otherwise.
                if types.legacy_event_type == 0 {
                    return;
                }
                set_event_type(event, types.legacy_event_type);

                // 3. Inner invoke with event, listeners, phase, invocationTargetInShadowTree, and
                //    legacyOutputDidListenersThrowFlag if given.
                inner_invoke(
                    main_thread,
                    event,
                    invocation_target,
                    listeners,
                    types.legacy_event_type,
                    phase,
                    invocation_target_in_shadow_tree,
                    legacy_output_did_listeners_throw,
                );

                // 4. Set event's type attribute value to originalEventType.
                set_event_type(event, original_event_type);
            }
        },
    );
}

/// Inner invoke with `event`, whose type attribute value is the interned string whose raw word is `event_type` and
/// whose currentTarget is `current_target`, `listeners`, `phase`, `invocation_target_in_shadow_tree`, and
/// `legacy_output_did_listeners_throw`. Answers found.
/// https://dom.spec.whatwg.org/#concept-event-listener-inner-invoke
#[allow(clippy::too_many_arguments)]
fn inner_invoke(
    main_thread: &mut MainThread<'_>,
    event: EventRef,
    current_target: EventTargetRef,
    listeners: &ClonedListeners<'_>,
    event_type: usize,
    phase: InvocationPhase,
    invocation_target_in_shadow_tree: bool,
    legacy_output_did_listeners_throw: &mut bool,
) -> bool {
    // 1. Let found be false.
    let mut found = false;

    // 2. For each listener of listeners, whose removed is false:
    let _ = listeners.try_for_each(&mut |listener| {
        let fields = listener.fields();
        if fields.removed() {
            return ControlFlow::Continue(());
        }

        // 1. If event's type attribute value is not listener's type, then continue.
        if fields.type_raw() != event_type {
            return ControlFlow::Continue(());
        }

        // NB: An event that reports an exception or a promise rejection of script of one wrapper world is not
        //     dispatched to the listeners of any other world, so that script of a world never sees what script of
        //     another world threw or rejected with. Such a listener is skipped as one of another type would be, before
        //     anything of invoking it happens, such as removing a listener whose once is true.
        if event.core().is_for_one_world() && !listener_is_of_world_of_event(main_thread, event, listener) {
            return ControlFlow::Continue(());
        }

        // 2. Set found to true.
        found = true;

        // 3. If phase is "capturing" and listener's capture is false, then continue.
        if phase == InvocationPhase::Capturing && !fields.capture() {
            return ControlFlow::Continue(());
        }

        // 4. If phase is "bubbling" and listener's capture is true, then continue.
        if phase == InvocationPhase::Bubbling && fields.capture() {
            return ControlFlow::Continue(());
        }

        // 5. If listener's once is true, then remove an event listener given event's currentTarget attribute value and
        //    listener.
        if fields.once() && remove_an_event_listener(current_target, listener) {
            event_listeners::event_listener_list_changed(main_thread, current_target, listener, false);
        }

        // 6. Let targetGlobal be event's currentTarget's node document's relevant global object if event's
        //    currentTarget is a node; otherwise event's currentTarget's relevant global object.
        // ...
        // 15. If listenerGlobal is a Window object, then set listenerGlobal's current event to currentEvent.
        run_listener(
            main_thread,
            event,
            listener,
            invocation_target_in_shadow_tree,
            legacy_output_did_listeners_throw,
        );

        // 16. If event's stop immediate propagation flag is set, then break.
        if event.core().stop_immediate_propagation() {
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    });

    // 3. Return found.
    found
}

/// The raw word of the interned string "click".
const CLICK: usize = ak::fly_string_raw!("click");
/// The raw word of the interned string "load".
pub(crate) const LOAD: usize = ak::fly_string_raw!("load");
/// The raw word of the interned string "error".
pub(crate) const ERROR: usize = ak::fly_string_raw!("error");
/// The raw word of the interned string "change".
pub(crate) const CHANGE: usize = ak::fly_string_raw!("change");
/// The raw word of the interned string "input".
pub(crate) const INPUT: usize = ak::fly_string_raw!("input");
/// The raw word of the interned string "reset".
pub(crate) const RESET: usize = ak::fly_string_raw!("reset");
/// The raw word of the interned string "invalid".
pub(crate) const INVALID: usize = ak::fly_string_raw!("invalid");
/// The raw word of the interned string "scroll".
pub(crate) const SCROLL: usize = ak::fly_string_raw!("scroll");
/// The raw word of the interned string "resize".
pub(crate) const RESIZE: usize = ak::fly_string_raw!("resize");
/// The raw word of the interned string "cancel".
pub(crate) const CANCEL: usize = ak::fly_string_raw!("cancel");

/// Defines EVENT_TYPES_CONSIDERED_FOR_EVENT_TIMING, the types of the events that are considered for Event Timing, and
/// is_event_type_considered_for_event_timing(), which tells whether an event type is one of them.
macro_rules! event_types_considered_for_event_timing {
    ($($event_type:tt,)*) => {
        /// The types of the events that are considered for Event Timing, in the order the spec lists them.
        /// https://w3c.github.io/event-timing/#considered-for-event-timing
        pub const EVENT_TYPES_CONSIDERED_FOR_EVENT_TIMING: [&str; [$($event_type),*].len()] = [$($event_type),*];

        /// Whether `event_type` is the type of the events that are considered for Event Timing.
        fn is_event_type_considered_for_event_timing(event_type: usize) -> bool {
            matches!(event_type, $(ak::fly_string_raw!($event_type))|*)
        }
    };
}

event_types_considered_for_event_timing! {
    // MouseEvents
    "auxclick",
    "click",
    "contextmenu",
    "dblclick",
    "mousedown",
    "mouseenter",
    "mouseleave",
    "mouseout",
    "mouseover",
    "mouseup",
    // PointerEvents
    "pointerover",
    "pointerenter",
    "pointerdown",
    "pointerup",
    "pointercancel",
    "pointerout",
    "pointerleave",
    "gotpointercapture",
    "lostpointercapture",
    // TouchEvents
    "touchstart",
    "touchend",
    "touchcancel",
    // KeyboardEvents
    "keydown",
    "keypress",
    "keyup",
    // InputEvents
    "beforeinput",
    "input",
    // CompositionEvents
    "compositionstart",
    "compositionupdate",
    "compositionend",
    // Drag and Drop
    "dragstart",
    "dragend",
    "dragenter",
    "dragleave",
    "dragover",
    "drop",
}

/// https://w3c.github.io/event-timing/#considered-for-event-timing
fn is_considered_for_event_timing(event: EventRef) -> bool {
    // 1. If event's isTrusted attribute value is set to false, return false.
    if !event.is_trusted() {
        return false;
    }

    // 2. If event's type is one of the following: auxclick, click, contextmenu, dblclick, mousedown, mouseenter,
    //    mouseleave, mouseout, mouseover, mouseup, pointerover, pointerenter, pointerdown, pointerup, pointercancel,
    //    pointerout, pointerleave, gotpointercapture, lostpointercapture, touchstart, touchend, touchcancel, keydown,
    //    keypress, keyup, beforeinput, input, compositionstart, compositionupdate, compositionend, dragstart, dragend,
    //    dragenter, dragleave, dragover, drop, return true.
    // 3. Return false.
    is_event_type_considered_for_event_timing(event.type_raw())
}

/// The legacy event type of a trusted event whose type is `event_type`, or 0 if it has none.
/// https://dom.spec.whatwg.org/#concept-event-listener-invoke
fn legacy_event_type(main_thread: &mut MainThread<'_>, event_type: usize) -> usize {
    // INTEROP: Other browsers use mousewheel as the legacy event type for trusted wheel events.
    if !matches!(
        event_type,
        ak::fly_string_raw!("animationend")
            | ak::fly_string_raw!("animationiteration")
            | ak::fly_string_raw!("animationstart")
            | ak::fly_string_raw!("transitionend")
            | ak::fly_string_raw!("wheel")
    ) {
        return 0;
    }
    // NB: C++ interns the legacy types, as webkitAnimationEnd for animationend.
    // SAFETY: The event's type is an interned string.
    unsafe { (hooks(main_thread).legacy_event_type)(event_type) }
}

/// Dispatches `event` to `target`, with `target_override` as targetOverride, and returns false if the event's canceled
/// flag is set, and true otherwise.
/// https://dom.spec.whatwg.org/#concept-event-dispatch
pub(crate) fn dispatch_event(
    main_thread: &mut MainThread<'_>,
    event: EventRef,
    target: EventTargetRef,
    target_override: EventTargetRef,
    legacy_output_did_listeners_throw: &mut bool,
) -> DispatchOutcome {
    let event_type = event.type_raw();
    let is_trusted = event.is_trusted();

    // https://w3c.github.io/largest-contentful-paint/#sec-modifications-DOM
    // If target's relevant global object is a Window object, event's type is scroll and its isTrusted is true, set
    // target's relevant global object's has dispatched scroll event to true.
    if is_trusted && event_type == SCROLL {
        // SAFETY: The caller keeps the target alive.
        unsafe { (hooks(main_thread).note_dispatched_scroll_event)(target) };
    }

    // https://w3c.github.io/event-timing/#sec-modifications-DOM
    // NB: The timing entry and its Window stay on the stack while listeners run, which keeps them alive.
    let mut timing: Option<(NonNull<c_void>, EventTargetRef)> = None;
    if is_considered_for_event_timing(event) {
        let mut window = NullableEventTargetRef::from(None);
        // SAFETY: The caller keeps the target alive.
        let now = unsafe { (hooks(main_thread).event_timing_clock)(target, None.into(), &mut window) };
        if let Some(timing_window) = Option::<EventTargetRef>::from(window) {
            // 1. Let interactionId be the result of computing interactionId given event.
            // 2. Let timingEntry be the result of initializing event timing given event, the current high resolution
            //    time, and interactionId.
            // SAFETY: The event and the Window are live.
            let timing_entry = unsafe { (hooks(main_thread).initialize_event_timing)(event, timing_window, now) };
            timing = NonNull::new(timing_entry).map(|timing_entry| (timing_entry, timing_window));
        }
    }

    // NB: The dispatch tells which targets may have listeners for the event by the bit of its type in their listener
    //     type summaries, and by that of its legacy type, as a trusted event's listeners of that type run where none of
    //     its own type do.
    let mut bits = event_listeners::event_type_summary_bit(event_type);
    let legacy_event_type = if is_trusted {
        legacy_event_type(main_thread, event_type)
    } else {
        0
    };
    if legacy_event_type != 0 {
        bits |= event_listeners::event_type_summary_bit(legacy_event_type);
    }

    let mut flags = 0;
    // 4. Let isActivationEvent be true, if event is a MouseEvent object and event's type attribute is "click";
    //    otherwise false.
    if event_type == CLICK && event.is_mouse_event() {
        flags |= DISPATCH_IS_ACTIVATION_EVENT;
    }
    if event_type == LOAD {
        flags |= DISPATCH_TYPE_IS_LOAD;
    }
    if is_trusted && event.is_mouse_event() {
        if matches!(
            event_type,
            ak::fly_string_raw!("click")
                | ak::fly_string_raw!("mousedown")
                | ak::fly_string_raw!("mouseup")
                | ak::fly_string_raw!("dblclick")
        ) {
            flags |= DISPATCH_PATH_ENDS_BELOW_DISABLED_FORM_CONTROL;
        }
        if event.core().kind() == EventKind::PointerEvent {
            flags |= DISPATCH_IS_TRUSTED_POINTER_EVENT;
        }
    }

    let Dispatched {
        last_target,
        went_through_path,
    } = dispatch(
        main_thread,
        event,
        target,
        target_override,
        EventTypes {
            bits,
            event_type,
            legacy_event_type,
        },
        flags,
        legacy_output_did_listeners_throw,
    );

    // https://w3c.github.io/event-timing/#sec-modifications-DOM
    // 1. Finalize event timing passing timingEntry, event, target, and the current high resolution time as inputs.
    if let Some((timing_entry, timing_window)) = timing {
        // https://w3c.github.io/event-timing/#finalize-event-timing
        // 1. If timingEntry is null, then return.
        // 2. Let relevantGlobal be target's relevant global object.
        let mut window = NullableEventTargetRef::from(None);
        // SAFETY: The event keeps its last target alive, and the Window is on the stack.
        let now =
            unsafe { (hooks(main_thread).event_timing_clock)(last_target, Some(timing_window).into(), &mut window) };
        // 3. If relevantGlobal does not implement Window, return.
        if let Some(relevant_global) = Option::<EventTargetRef>::from(window) {
            // SAFETY: As above, and the timing entry is on the stack.
            unsafe {
                (hooks(main_thread).finalize_event_timing)(
                    timing_entry.as_ptr(),
                    event,
                    relevant_global,
                    last_target,
                    now,
                );
            }
        }
    }

    // 13. Return false if event's canceled flag is set; otherwise true.
    DispatchOutcome {
        not_canceled: !event.core().canceled(),
        went_through_path,
    }
}

/// Dispatches `event`, whose isTrusted attribute is false, to `target`, as dispatching does without the legacy target
/// override flag, and returns false if the event's canceled flag is set, and true otherwise.
/// https://dom.spec.whatwg.org/#concept-event-dispatch
pub(crate) fn dispatch_untrusted_event(
    main_thread: &mut MainThread<'_>,
    event: EventRef,
    target: EventTargetRef,
) -> bool {
    debug_assert!(!event.is_trusted());
    let event_type = event.type_raw();

    // NB: An event that is not trusted is neither timed by event timing, nor has a legacy type, nor has a scroll that
    //     largest contentful paint notes, nor does it activate anything as user input does, so only these steps of
    //     dispatch_event() apply to it.
    let mut flags = 0;
    // 4. Let isActivationEvent be true, if event is a MouseEvent object and event's type attribute is "click";
    //    otherwise false.
    if event_type == CLICK && event.is_mouse_event() {
        flags |= DISPATCH_IS_ACTIVATION_EVENT;
    }
    if event_type == LOAD {
        flags |= DISPATCH_TYPE_IS_LOAD;
    }

    // 2. Let targetOverride be target, if legacy target override flag is not given, and target's associated Document
    //    otherwise.
    let target_override = target;

    let mut legacy_output_did_listeners_throw = false;
    dispatch(
        main_thread,
        event,
        target,
        target_override,
        EventTypes {
            bits: event_listeners::event_type_summary_bit(event_type),
            event_type,
            legacy_event_type: 0,
        },
        flags,
        &mut legacy_output_did_listeners_throw,
    );

    // 13. Return false if event's canceled flag is set; otherwise true.
    !event.core().canceled()
}

/// Dispatches `event` to `target`, for DOM::EventDispatcher, see [`dispatch_event`].
///
/// # Safety
///
/// The event and the targets must be live, which the caller keeps them for as long as the call takes, and the call
/// must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_dispatch(
    event: &EventCell,
    target: &EventTargetCell,
    target_override: &EventTargetCell,
    legacy_output_did_listeners_throw: &mut bool,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The event and the targets are live.
    let (event, target, target_override) = unsafe {
        (
            EventRef::from_cell(event, &main_thread),
            EventTargetRef::from_cell(target, &main_thread),
            EventTargetRef::from_cell(target_override, &main_thread),
        )
    };
    dispatch_event(
        &mut main_thread,
        event,
        target,
        target_override,
        legacy_output_did_listeners_throw,
    )
    .not_canceled
}

/// Where a target goes in the composed path of an event: before or after the targets it already has.
#[derive(Clone, Copy)]
enum ComposedPathPosition {
    Prepend,
    Append,
}

/// The composed path of `event`, whose targets the event keeps alive for as long as it is not dispatched anew.
/// https://dom.spec.whatwg.org/#dom-event-composedpath
pub(crate) fn event_composed_path(event: &EventCore) -> VecDeque<EventTargetRef> {
    // 1. Let composedPath be an empty list.
    let mut composed_path = VecDeque::new();
    let mut add = |target: EventTargetRef, position: ComposedPathPosition| match position {
        ComposedPathPosition::Prepend => composed_path.push_front(target),
        ComposedPathPosition::Append => composed_path.push_back(target),
    };
    // SAFETY: The event is alive, which keeps the targets of its path alive.
    let invocation_target = |index: usize| unsafe { event.path().items()[index].invocation_target() };

    // 2. Let path be this’s path.
    let path_size = event.path().items().len();

    // 3. If path is empty, then return composedPath.
    if path_size == 0 {
        return composed_path;
    }

    // 4. Let currentTarget be this’s currentTarget attribute value.
    // 5. Assert: currentTarget is an EventTarget object.
    // NB: If path is not empty, then the event is being dispatched and will have a currentTarget.
    // SAFETY: The event is alive, which keeps its currentTarget alive.
    let current_target = unsafe { event.current_target() }.expect("an event with a path has a currentTarget");

    // 6. Append currentTarget to composedPath.
    add(current_target, ComposedPathPosition::Append);

    // 7. Let currentTargetIndex be 0.
    let mut current_target_index = 0;

    // 8. Let currentTargetHiddenSubtreeLevel be 0.
    // NB: The levels wrap as C++'s size_t did.
    let mut current_target_hidden_subtree_level: usize = 0;

    // 9. Let index be path’s size − 1.
    // 10. While index is greater than or equal to 0:
    for index in (0..path_size).rev() {
        let (root_of_closed_tree, slot_in_closed_tree) = {
            let item = &event.path().items()[index];
            (item.root_of_closed_tree(), item.slot_in_closed_tree())
        };

        // 1. If path[index]'s root-of-closed-tree is true, then increase currentTargetHiddenSubtreeLevel by 1.
        if root_of_closed_tree {
            current_target_hidden_subtree_level = current_target_hidden_subtree_level.wrapping_add(1);
        }

        // 2. If path[index]'s invocation target is currentTarget, then set currentTargetIndex to index and break.
        if invocation_target(index).as_ptr() == current_target.as_ptr() {
            current_target_index = index;
            break;
        }

        // 3. If path[index]'s slot-in-closed-tree is true, then decrease currentTargetHiddenSubtreeLevel by 1.
        if slot_in_closed_tree {
            current_target_hidden_subtree_level = current_target_hidden_subtree_level.wrapping_sub(1);
        }

        // 4. Decrease index by 1.
    }

    // 11. Let currentHiddenLevel and maxHiddenLevel be currentTargetHiddenSubtreeLevel.
    let mut current_hidden_level = current_target_hidden_subtree_level;
    let mut max_hidden_level = current_target_hidden_subtree_level;

    // 12. Set index to currentTargetIndex − 1.
    // 13. While index is greater than or equal to 0:
    for index in (0..current_target_index).rev() {
        let (root_of_closed_tree, slot_in_closed_tree) = {
            let item = &event.path().items()[index];
            (item.root_of_closed_tree(), item.slot_in_closed_tree())
        };

        // 1. If path[index]'s root-of-closed-tree is true, then increase currentHiddenLevel by 1.
        if root_of_closed_tree {
            current_hidden_level = current_hidden_level.wrapping_add(1);
        }

        // 2. If currentHiddenLevel is less than or equal to maxHiddenLevel, then prepend path[index]'s invocation
        //    target to composedPath.
        if current_hidden_level <= max_hidden_level {
            add(invocation_target(index), ComposedPathPosition::Prepend);
        }

        // 3. If path[index]'s slot-in-closed-tree is true, then:
        if slot_in_closed_tree {
            // 1. Decrease currentHiddenLevel by 1.
            current_hidden_level = current_hidden_level.wrapping_sub(1);

            // 2. If currentHiddenLevel is less than maxHiddenLevel, then set maxHiddenLevel to currentHiddenLevel.
            if current_hidden_level < max_hidden_level {
                max_hidden_level = current_hidden_level;
            }
        }

        // 4. Decrease index by 1.
    }

    // 14. Set currentHiddenLevel and maxHiddenLevel to currentTargetHiddenSubtreeLevel.
    current_hidden_level = current_target_hidden_subtree_level;
    max_hidden_level = current_target_hidden_subtree_level;

    // 15. Set index to currentTargetIndex + 1.
    // 16. While index is less than path’s size:
    for index in current_target_index + 1..path_size {
        let (root_of_closed_tree, slot_in_closed_tree) = {
            let item = &event.path().items()[index];
            (item.root_of_closed_tree(), item.slot_in_closed_tree())
        };

        // 1. If path[index]'s slot-in-closed-tree is true, then increase currentHiddenLevel by 1.
        if slot_in_closed_tree {
            current_hidden_level = current_hidden_level.wrapping_add(1);
        }

        // 2. If currentHiddenLevel is less than or equal to maxHiddenLevel, then append path[index]'s invocation
        //    target to composedPath.
        if current_hidden_level <= max_hidden_level {
            add(invocation_target(index), ComposedPathPosition::Append);
        }

        // 3. If path[index]'s root-of-closed-tree is true, then:
        if root_of_closed_tree {
            // 1. Decrease currentHiddenLevel by 1.
            current_hidden_level = current_hidden_level.wrapping_sub(1);

            // 2. If currentHiddenLevel is less than maxHiddenLevel, then set maxHiddenLevel to currentHiddenLevel.
            if current_hidden_level < max_hidden_level {
                max_hidden_level = current_hidden_level;
            }
        }

        // 4. Increase index by 1.
    }

    // 17. Return composedPath.
    composed_path
}

/// The "get the parent" of `target` given an event that is not being dispatched, whose path's first invocation target
/// would be `origin`, for the C++ code that walks the path an event would take before it dispatches it.
///
/// # Safety
///
/// The event and the targets must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_get_the_parent(
    event: &EventCell,
    target: &EventTargetCell,
    origin: &EventTargetCell,
    type_is_load: bool,
) -> *const EventTargetCell {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The event and the targets are live.
    let (event, target, origin) = unsafe {
        (
            EventRef::from_cell(event, &main_thread),
            EventTargetRef::from_cell(target, &main_thread),
            EventTargetRef::from_cell(origin, &main_thread),
        )
    };
    let facts = PathFacts {
        composed: event.core().composed(),
        type_is_load,
    };
    get_the_parent(&mut main_thread, event, facts, target, origin)
        .map_or(core::ptr::null(), |parent| parent.target().as_ptr())
}

/// The result of retargeting `a` against `b`, either of which may be null, for C++.
/// https://dom.spec.whatwg.org/#retarget
///
/// # Safety
///
/// The targets must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_retarget(
    a: Option<&EventTargetCell>,
    b: Option<&EventTargetCell>,
) -> *const EventTargetCell {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The targets are live.
    let [a, b] = [a, b].map(|cell| cell.map(|cell| unsafe { EventTargetRef::from_cell(cell, &main_thread) }));
    retarget(a, b).map_or(core::ptr::null(), EventTargetRef::as_ptr)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::test_tree;

    #[repr(C, align(8))]
    struct TestEvent {
        header: [u8; crate::dom::event::EVENT_CORE_OFFSET],
        core: EventCore,
    }

    fn test_event(composed: bool) -> Box<TestEvent> {
        Box::new(TestEvent {
            header: [0; crate::dom::event::EVENT_CORE_OFFSET],
            core: EventCore::new(
                EventKind::Other,
                ak::Utf16FlyString::from_utf8(""),
                true,
                false,
                composed,
                0.0,
            ),
        })
    }

    fn event_ref(event: &TestEvent, main_thread: &MainThread<'_>) -> EventRef {
        // SAFETY: A test event starts with its cell, and outlives the reference.
        unsafe { EventRef::from_cell(&*(event as *const TestEvent as *const EventCell), main_thread) }
    }

    fn target(node: crate::dom::node::Node<'_>) -> EventTargetRef {
        EventTargetRef::from(NodeRef::from(node))
    }

    const FACTS: PathFacts = PathFacts {
        composed: false,
        type_is_load: false,
    };

    #[test]
    fn a_node_in_a_shadow_tree_is_retargeted_to_the_host_outside_it() {
        let main_thread = MainThread::for_test();
        let document_element = test_tree::node(&main_thread, NodeType::ELEMENT_NODE);
        let host = test_tree::node(&main_thread, NodeType::ELEMENT_NODE);
        let outside = test_tree::node(&main_thread, NodeType::ELEMENT_NODE);
        test_tree::append_child(document_element, host);
        test_tree::append_child(document_element, outside);
        let shadow_root = test_tree::shadow_root(&main_thread, host);
        let inside = test_tree::node(&main_thread, NodeType::ELEMENT_NODE);
        let inside_sibling = test_tree::node(&main_thread, NodeType::ELEMENT_NODE);
        test_tree::append_child(shadow_root, inside);
        test_tree::append_child(shadow_root, inside_sibling);

        assert!(retarget(Some(target(inside)), Some(target(outside))) == Some(target(host)));
        assert!(retarget(Some(target(inside)), Some(target(inside_sibling))) == Some(target(inside)));
        assert!(retarget(Some(target(outside)), Some(target(inside))) == Some(target(outside)));
        assert!(retarget(None, Some(target(inside))).is_none());
    }

    #[test]
    fn a_root_is_a_shadow_including_ancestor_of_the_nodes_of_the_shadow_trees_below_it() {
        let main_thread = MainThread::for_test();
        let root = test_tree::node(&main_thread, NodeType::DOCUMENT_FRAGMENT_NODE);
        let host = test_tree::node(&main_thread, NodeType::ELEMENT_NODE);
        test_tree::append_child(root, host);
        let shadow_root = test_tree::shadow_root(&main_thread, host);
        let inner_host = test_tree::node(&main_thread, NodeType::ELEMENT_NODE);
        test_tree::append_child(shadow_root, inner_host);
        let inner_shadow_root = test_tree::closed_shadow_root(&main_thread, inner_host);
        let deepest = test_tree::node(&main_thread, NodeType::TEXT_NODE);
        test_tree::append_child(inner_shadow_root, deepest);

        let (root, shadow_root, deepest) = (NodeRef::from(root), NodeRef::from(shadow_root), NodeRef::from(deepest));
        assert!(root_is_shadow_including_inclusive_ancestor_of(root, deepest));
        assert!(root_is_shadow_including_inclusive_ancestor_of(shadow_root, deepest));
        assert!(!root_is_shadow_including_inclusive_ancestor_of(shadow_root, root));
        assert!(NodeRef::from(inner_shadow_root).is_closed_shadow_root());
        assert!(!shadow_root.is_closed_shadow_root());
    }

    #[test]
    fn the_parent_of_an_assigned_slottable_is_its_slot() {
        let main_thread = MainThread::for_test();
        let host = test_tree::node(&main_thread, NodeType::ELEMENT_NODE);
        let text = test_tree::node(&main_thread, NodeType::TEXT_NODE);
        let child = test_tree::node(&main_thread, NodeType::ELEMENT_NODE);
        test_tree::append_child(host, text);
        test_tree::append_child(host, child);
        let shadow_root = test_tree::shadow_root(&main_thread, host);
        let slot = test_tree::node(&main_thread, NodeType::ELEMENT_NODE);
        test_tree::append_child(shadow_root, slot);
        test_tree::set_assigned_slot(text, slot);
        test_tree::set_assigned_slot(child, slot);

        let event = test_event(false);
        let assigned = EventParent::AssignedSlot(slot.into());
        let (host, text, child, shadow_root, slot) = (
            target(host),
            target(text),
            target(child),
            target(shadow_root),
            target(slot),
        );
        let mut main_thread = main_thread;
        let event = event_ref(&event, &main_thread);
        assert!(get_the_parent(&mut main_thread, event, FACTS, text, text) == Some(assigned));
        assert!(get_the_parent(&mut main_thread, event, FACTS, child, child) == Some(assigned));
        assert!(
            get_the_parent(&mut main_thread, event, FACTS, slot, text) == Some(EventParent::TreeParent(shadow_root))
        );
        // A shadow root is the end of the path of an event that is not composed and was dispatched inside it.
        assert!(get_the_parent(&mut main_thread, event, FACTS, shadow_root, slot).is_none());
        assert!(get_the_parent(&mut main_thread, event, FACTS, shadow_root, text) == Some(EventParent::Other(host)));
        let composed = PathFacts {
            composed: true,
            ..FACTS
        };
        assert!(get_the_parent(&mut main_thread, event, composed, shadow_root, slot) == Some(EventParent::Other(host)));
    }

    #[test]
    fn a_document_without_a_window_is_the_end_of_an_event_path() {
        let main_thread = MainThread::for_test();
        let document = test_tree::node(&main_thread, NodeType::DOCUMENT_NODE);
        let event = test_event(false);
        let document = target(document);
        let mut main_thread = main_thread;
        let event = event_ref(&event, &main_thread);
        assert!(get_the_parent(&mut main_thread, event, FACTS, document, document).is_none());
    }

    #[test]
    fn an_event_path_holds_its_items_and_their_touch_targets_until_it_is_emptied() {
        let main_thread = MainThread::for_test();
        let nodes: Vec<EventTargetRef> = (0..40)
            .map(|_| target(test_tree::node(&main_thread, NodeType::ELEMENT_NODE)))
            .collect();
        let event = test_event(false);
        let event = event_ref(&event, &main_thread);
        let path = event.core().path();
        path.begin(2);
        for (index, &node) in nodes.iter().enumerate() {
            let shadow_adjusted_target = (index == 0).then_some(node);
            let touch_targets = [Some(node), None];
            append_to_an_event_path(
                event,
                node,
                shadow_adjusted_target,
                None,
                touch_targets.into_iter(),
                false,
            );
        }

        assert_eq!(path.items().len(), nodes.len());
        for (index, &node) in nodes.iter().enumerate() {
            let item = path.item(index).unwrap();
            // SAFETY: The test keeps every node alive.
            unsafe {
                assert!(item.invocation_target() == node);
                assert_eq!(item.has_shadow_adjusted_target(), index == 0);
                assert!(item.related_target().is_none());
                let touch_targets = path.touch_targets(index);
                assert_eq!(touch_targets.len(), 2);
                assert!(EventTargetRef::from_member(&touch_targets[0]) == Some(node));
                assert!(EventTargetRef::from_member(&touch_targets[1]).is_none());
            }
            assert!(!item.invocation_target_in_shadow_tree());
        }

        path.clear();
        assert!(path.items().is_empty());
        assert!(path.touch_targets(0).is_empty());
    }
}
