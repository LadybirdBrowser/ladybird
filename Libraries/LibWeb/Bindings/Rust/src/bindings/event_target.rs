/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The EventTarget or Event that an object of an interface implemented in Rust owns when its interface inherits from
//! one of them, which LibWeb implements in C++ (Libraries/LibWeb/Bindings/RustEventTarget.h). The object's wrappers
//! hold it as their wrappable, so that the C++ bindings of EventTarget and Event run on it, and its wrappers are the
//! object's.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{FunctionObject, Gc, Realm, Trace, Value, Vm};
use libweb_rust::dom::bindings::{
    self as dom_bindings, EventBoolean, EventCell, EventState, EventSteps, InputType, UserInputEventType,
};
use libweb_rust::dom::event_handlers;
use libweb_rust::dom::event_target::EventTargetCell;
use libweb_rust::dom::node::NodeCell;

use crate::bindings::callback::{CallbackInterface, event_handler_value};
use crate::bindings::conversions::{CppInterface, window_proxy_cell};
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::{relevant_settings_object, settings_object_of_realm};
use crate::bindings::interface::{Interface, InterfaceCell, Ref, Wrappable, cell_from_abi, cell_into_abi};
use crate::bindings::services::web_bindings_relevant_settings_object_of_node_document;
use crate::bindings::world::BrandedCallContext;
use crate::dom::event_handlers::{event_handler_idl_attribute_value, other_world_of_running_script};

/// Where the owner of a RustEvent and of a RustUIEvent is in the event's cell, as offsets in bytes, which C++ lays out.
#[repr(C)]
struct RustEventOwnerLayout {
    /// The RustEventOwner of a RustEvent.
    event_owner: usize,
    /// The RustEventOwner of a RustUIEvent.
    ui_event_owner: usize,
    /// The function that answers the which attribute of the owner of a RustUIEvent, or null.
    ui_event_which: usize,
    /// The InterfaceName of the owner, a u16, in a RustEventOwner.
    owner_interface_name: usize,
    /// The owner, a pointer to its cell, in a RustEventOwner.
    owner_cell: usize,
}

unsafe extern "C" {
    static web_bindings_rust_event_owner_layout: RustEventOwnerLayout;
    fn web_bindings_create_event_target() -> *mut c_void;
    fn web_bindings_set_event_target_owner(
        event_target: *mut c_void,
        interface_name: u16,
        owner: *mut c_void,
        get_the_parent: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    );
    fn web_bindings_set_event_listener_list_changed_steps(
        event_target: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void),
    );
    fn web_bindings_has_event_listener(event_target: *mut c_void, r#type: ak::Span<'_, u8>) -> bool;
    fn web_bindings_has_event_listeners(event_target: *mut c_void) -> bool;
    fn web_bindings_add_event_listener_without_options(
        event_target: *mut c_void,
        r#type: ak::Span<'_, u8>,
        callback: *mut c_void,
    );
    fn web_bindings_remove_event_listener_without_options(
        event_target: *mut c_void,
        r#type: ak::Span<'_, u8>,
        callback: *mut c_void,
    );
    fn web_bindings_create_event(
        r#type: ak::Span<'_, u8>,
        bubbles: bool,
        cancelable: bool,
        composed: bool,
        time_stamp: f64,
    ) -> *mut c_void;
    fn web_bindings_create_rust_event(
        r#type: usize,
        bubbles: bool,
        cancelable: bool,
        composed: bool,
        time_stamp: f64,
    ) -> *mut c_void;
    fn web_bindings_create_user_input_event(
        target: &NodeCell,
        r#type: UserInputEventType,
        input_type: InputType,
        input_type_name: *mut usize,
        is_input_method_composing: *mut bool,
        is_activation_triggering_input_event: bool,
    ) -> *mut c_void;
    fn web_high_resolution_time_current_high_resolution_time(settings_object: *mut c_void) -> f64;
    fn web_bindings_set_has_pending_activity(
        settings_object: *mut c_void,
        event_target: *mut c_void,
        has_pending_activity: bool,
    );
    fn web_bindings_create_rust_ui_event(
        r#type: usize,
        bubbles: bool,
        cancelable: bool,
        composed: bool,
        view: *mut c_void,
        detail: i32,
        kind: UIEventKind,
        time_stamp: f64,
    ) -> *mut c_void;
    fn web_bindings_ui_event_set_view(event: *mut c_void, view: *mut c_void);
    fn web_bindings_ui_event_set_view_and_detail(event: *mut c_void, view: *mut c_void, detail: i32);
    pub(crate) fn web_bindings_dispatch_event(target: *mut c_void, event: *mut c_void) -> bool;
    fn web_bindings_dispatch_event_with_legacy_output_did_listeners_throw_flag(
        target: *mut c_void,
        event: *mut c_void,
    ) -> bool;
    fn web_bindings_initialize_event(event: *mut c_void, r#type: usize, bubbles: bool, cancelable: bool);
    fn web_bindings_event_retarget_against_current_target(event: *mut c_void, object: *mut c_void) -> *mut c_void;
}

/// The current high resolution time of the global object of the realm, which is the time stamp of an event that is
/// created in the realm. https://w3c.github.io/hr-time/#dfn-current-high-resolution-time
pub(crate) fn current_high_resolution_time(realm: Gc<Realm>) -> f64 {
    // SAFETY: The realm and its global object are live.
    unsafe {
        web_high_resolution_time_current_high_resolution_time(relevant_settings_object(realm.global_object()).as_ptr())
    }
}

/// The current high resolution time of the relevant global object of the node document of `node`, which is the time
/// stamp of an event that the user agent creates for it. https://w3c.github.io/hr-time/#dfn-current-high-resolution-time
///
/// # Safety
///
/// `node` must be a live node.
pub(crate) unsafe fn current_high_resolution_time_of_node_document(node: *mut c_void) -> f64 {
    // SAFETY: The caller guarantees the node is live, and LibWeb returns a live settings object.
    unsafe {
        web_high_resolution_time_current_high_resolution_time(web_bindings_relevant_settings_object_of_node_document(
            node,
        ))
    }
}

/// The kind of a RustUIEvent, by which C++ tells mouse and pointer events apart, Bindings::RustUIEvent::Kind.
#[repr(u8)]
#[derive(Clone, Copy)]
#[allow(clippy::enum_variant_names, reason = "the variants are the names of the interfaces")]
pub(crate) enum UIEventKind {
    UIEvent,
    MouseEvent,
    PointerEvent,
}

/// The EventTarget that an object owns.
#[derive(Clone, Trace)]
pub(crate) struct CppEventTarget(CppCell);

/// https://dom.spec.whatwg.org/#get-the-parent
pub(crate) trait GetTheParent: Interface {
    fn get_the_parent(&self) -> Option<CppEventTarget>;
}

/// The steps that run whenever an event listener is added to or removed from the EventTarget of an owner.
pub(crate) trait EventListenerListChanged: Interface {
    fn event_listener_list_changed(this: Ref<Self>);
}

impl CppEventTarget {
    pub(crate) fn new() -> Self {
        // SAFETY: LibWeb returns a new, live EventTarget.
        Self(unsafe { CppCell::from_raw(web_bindings_create_event_target()) })
    }

    /// An EventTarget of LibWeb's C++ code, which this keeps alive.
    pub(crate) fn from_lent(event_target: &LentCppCell<cpp_class::EventTarget>) -> Self {
        Self(CppCell::from_lent(event_target))
    }

    /// An EventTarget of LibWeb's C++ code, which this keeps alive.
    ///
    /// # Safety
    ///
    /// `event_target` must be a live EventTarget.
    pub(crate) unsafe fn from_raw(event_target: *mut c_void) -> Self {
        // SAFETY: The caller passes a live EventTarget.
        Self(unsafe { CppCell::from_raw(event_target) })
    }

    pub(crate) fn set_owner<T: GetTheParent>(&self, owner: Ref<T>) {
        unsafe extern "C" fn get_the_parent<T: GetTheParent>(owner: *mut c_void) -> *mut c_void {
            // SAFETY: LibWeb passes the owner that set_owner() gave it, which is the live cell of an object of T.
            let owner = unsafe { cell_from_abi::<T>(owner) };
            owner
                .get_the_parent()
                .map_or(core::ptr::null_mut(), |parent| parent.as_ptr())
        }
        // SAFETY: The EventTarget and the owner are live, and the owner keeps the EventTarget alive.
        unsafe {
            web_bindings_set_event_target_owner(
                self.as_ptr(),
                T::INTERFACE_NAME,
                cell_into_abi(owner),
                get_the_parent::<T>,
            );
        }
    }

    /// Runs the owner's event_listener_list_changed() whenever the event listener list changes. The owner must be the
    /// one that set_owner() gave.
    pub(crate) fn set_event_listener_list_changed_steps<T: EventListenerListChanged>(&self) {
        unsafe extern "C" fn event_listener_list_changed<T: EventListenerListChanged>(owner: *mut c_void) {
            // SAFETY: LibWeb passes the owner that set_owner() gave it, which is the live cell of an object of T.
            T::event_listener_list_changed(unsafe { cell_from_abi::<T>(owner) });
        }
        // SAFETY: The EventTarget is live.
        unsafe { web_bindings_set_event_listener_list_changed_steps(self.as_ptr(), event_listener_list_changed::<T>) };
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    /// Whether the event listener list has a listener for the event type.
    pub(crate) fn has_event_listener(&self, event_type: &str) -> bool {
        // SAFETY: The EventTarget is live, and the type is lent for the call.
        unsafe { web_bindings_has_event_listener(self.as_ptr(), ak::Span::new(event_type.as_bytes())) }
    }

    pub(crate) fn has_event_listeners(&self) -> bool {
        // SAFETY: The EventTarget is live.
        unsafe { web_bindings_has_event_listeners(self.as_ptr()) }
    }

    /// Adds an event listener for the event type whose callback is the function, with no options,
    /// https://dom.spec.whatwg.org/#add-an-event-listener
    pub(crate) fn add_event_listener(
        &self,
        cx: &BrandedCallContext<'_>,
        event_type: &str,
        callback: Gc<FunctionObject>,
    ) {
        let settings_object = settings_object_of_realm(cx.vm(), cx.realm());
        // NB: The IDL callback interface type value of the function, with the settings object of the realm as its
        //     callback context.
        let callback = CallbackInterface::create(cx.vm(), callback.upcast(), &settings_object);
        // SAFETY: The EventTarget and the callback are live, and the type is lent for the call.
        unsafe {
            web_bindings_add_event_listener_without_options(
                self.as_ptr(),
                ak::Span::new(event_type.as_bytes()),
                callback.as_ptr(),
            );
        }
    }

    /// Adds an event listener for the event type whose callback is the EventListener, with no options,
    /// https://dom.spec.whatwg.org/#add-an-event-listener
    pub(crate) fn add_event_listener_without_options(&self, event_type: &str, callback: &CallbackInterface) {
        // SAFETY: The EventTarget and the callback are live, and the type is lent for the call.
        unsafe {
            web_bindings_add_event_listener_without_options(
                self.as_ptr(),
                ak::Span::new(event_type.as_bytes()),
                callback.as_ptr(),
            );
        }
    }

    /// Removes the event listener for the event type whose callback is the EventListener and whose capture is false,
    /// https://dom.spec.whatwg.org/#remove-an-event-listener
    pub(crate) fn remove_event_listener_without_options(&self, event_type: &str, callback: &CallbackInterface) {
        // SAFETY: The EventTarget and the callback are live, and the type is lent for the call.
        unsafe {
            web_bindings_remove_event_listener_without_options(
                self.as_ptr(),
                ak::Span::new(event_type.as_bytes()),
                callback.as_ptr(),
            );
        }
    }

    /// https://dom.spec.whatwg.org/#concept-event-dispatch
    pub(crate) fn dispatch_event(&self, event: &CppEvent) -> bool {
        // SAFETY: The EventTarget and the event are live.
        unsafe { web_bindings_dispatch_event(self.as_ptr(), event.as_ptr()) }
    }

    pub(crate) fn set_has_pending_activity(&self, realm: Gc<Realm>, has_pending_activity: bool) {
        let settings_object = settings_object_of_realm(Vm::of_this_thread(), realm);
        // SAFETY: The settings object and the EventTarget are live.
        unsafe { web_bindings_set_has_pending_activity(settings_object.as_ptr(), self.as_ptr(), has_pending_activity) };
    }

    /// Returns the legacyOutputDidListenersThrowFlag.
    pub(crate) fn dispatch_event_with_legacy_output_did_listeners_throw_flag(&self, event: &CppEvent) -> bool {
        // SAFETY: The EventTarget and the event are live.
        unsafe {
            web_bindings_dispatch_event_with_legacy_output_did_listeners_throw_flag(self.as_ptr(), event.as_ptr())
        }
    }
}

/// An Event: a plain one, or the one that an object owns.
#[derive(Clone, Trace)]
pub(crate) struct CppEvent(CppCell);

impl CppEvent {
    pub(crate) fn from_lent(event: &LentCppCell<cpp_class::Event>) -> Self {
        Self(CppCell::from_lent(event))
    }

    /// An Event of LibWeb's C++ code, which this keeps alive.
    ///
    /// # Safety
    ///
    /// `event` must be a live Event.
    pub(crate) unsafe fn from_raw(event: *mut c_void) -> Self {
        // SAFETY: The caller passes a live Event.
        Self(unsafe { CppCell::from_raw(event) })
    }

    pub(crate) fn create(realm: Gc<Realm>, r#type: &str, bubbles: bool, cancelable: bool, composed: bool) -> Self {
        let time_stamp = current_high_resolution_time(realm);
        // SAFETY: The type is lent for the call, and LibWeb returns a live event.
        Self(unsafe {
            CppCell::from_raw(web_bindings_create_event(
                ak::Span::new(r#type.as_bytes()),
                bubbles,
                cancelable,
                composed,
                time_stamp,
            ))
        })
    }

    pub(crate) fn create_for_owner(
        realm: Gc<Realm>,
        r#type: &Utf16String,
        bubbles: bool,
        cancelable: bool,
        composed: bool,
    ) -> Self {
        Self::create_for_owner_at(
            current_high_resolution_time(realm),
            r#type,
            bubbles,
            cancelable,
            composed,
        )
    }

    /// A new RustEvent whose time stamp is `time_stamp`, for an object of an interface that inherits from Event to
    /// own.
    pub(crate) fn create_for_owner_at(
        time_stamp: f64,
        r#type: &Utf16String,
        bubbles: bool,
        cancelable: bool,
        composed: bool,
    ) -> Self {
        // SAFETY: The type is lent for the call, and LibWeb returns a live event.
        Self(unsafe {
            CppCell::from_raw(web_bindings_create_rust_event(
                r#type.raw_identity(),
                bubbles,
                cancelable,
                composed,
                time_stamp,
            ))
        })
    }

    pub(crate) fn set_owner<T: Interface>(&self, owner: Ref<T>) {
        // SAFETY: The event is a live RustEvent, which create_for_owner() made, and the owner keeps it alive.
        unsafe { self.write_owner(web_bindings_rust_event_owner_layout.event_owner, owner) };
    }

    /// Writes `owner` as the owner of this event, a RustEvent or a RustUIEvent whose RustEventOwner is `owner_offset`
    /// bytes into its cell, in place, as the event's set_owner() did in C++.
    ///
    /// # Safety
    ///
    /// The event must be a live RustEvent or RustUIEvent, as `owner_offset` says, which has no owner yet.
    unsafe fn write_owner<T: Interface>(&self, owner_offset: usize, owner: Ref<T>) {
        // SAFETY: Guaranteed by the caller, and C++ lays out the owner at these offsets, as an InterfaceName and a
        //         GC::Ptr to the owner's cell.
        unsafe {
            let layout = &web_bindings_rust_event_owner_layout;
            let event_owner = self.as_ptr().cast::<u8>().add(owner_offset);
            let cell = event_owner.add(layout.owner_cell).cast::<*mut c_void>();
            debug_assert!(cell.read().is_null(), "an event gets its owner once");
            event_owner
                .add(layout.owner_interface_name)
                .cast::<u16>()
                .write(T::INTERFACE_NAME);
            cell.write(cell_into_abi(owner));
        }
    }

    /// The related target of the event, an EventTarget that the event keeps alive.
    pub(crate) fn related_target(&self) -> Option<NonNull<c_void>> {
        // SAFETY: The event is live, and the bindings run on the main thread.
        unsafe { dom_bindings::event_related_target(self.event_cell()) }.map(NonNull::cast)
    }

    /// Sets the related target of the event to the EventTarget whose cell starts at `related_target`, or to null.
    ///
    /// # Safety
    ///
    /// `related_target` must be null or the start of a live EventTarget.
    pub(crate) unsafe fn set_related_target_raw(&self, related_target: *mut c_void) {
        // SAFETY: The event is live, the caller passes null or a live EventTarget, and the bindings run on the main
        //         thread.
        unsafe {
            dom_bindings::set_event_related_target(
                self.event_cell(),
                related_target.cast::<EventTargetCell>().as_ref(),
            );
        }
    }

    /// Sets the related target of the event, which must be an EventTarget.
    pub(crate) fn set_related_target(&self, related_target: Option<CppInterface>) {
        // NB: An object that is no EventTarget sets the related target to null.
        let related_target = related_target.map(CppInterface::cell_ptr).filter(|cell| {
            // SAFETY: The object is live.
            unsafe { dom_bindings::wrappable_is_event_target(*cell) }
        });
        // SAFETY: The event and the related target are live, and the bindings run on the main thread.
        unsafe {
            dom_bindings::set_event_related_target(
                self.event_cell(),
                related_target.map(|cell| cell.cast::<EventTargetCell>().as_ref()),
            );
        }
    }

    /// A new RustUIEvent in the realm, for an object of an interface that inherits from UIEvent to own.
    #[allow(clippy::too_many_arguments, reason = "the members of a UIEventInit")]
    pub(crate) fn create_ui_event_for_owner(
        realm: Gc<Realm>,
        r#type: &Utf16String,
        bubbles: bool,
        cancelable: bool,
        composed: bool,
        view: Option<CppInterface>,
        detail: i32,
        kind: UIEventKind,
    ) -> Self {
        // SAFETY: The view is null or the WindowProxy of a live WindowProxy object.
        unsafe {
            Self::create_ui_event_for_owner_at(
                current_high_resolution_time(realm),
                r#type,
                bubbles,
                cancelable,
                composed,
                view.map_or(core::ptr::null_mut(), window_proxy_cell),
                detail,
                kind,
            )
        }
    }

    /// A new trusted RustUIEvent of user input of the type, which bubbles, is cancelable unless it is an input event,
    /// and is composed, and which is to be fired at `target`: one whose time stamp is the current high resolution time
    /// of the relevant settings object of the target's node document, and whose view is the active WindowProxy of that
    /// document's navigable, if it is a textInput event. For a beforeinput event, answers the raw word of the interned
    /// name of the input type too, which lives as long as the process, and for an input event, whether an input method
    /// is composing in the target's node document. Runs the activation notification steps for the target's node
    /// document if the event is an activation triggering input event, as they run before it is dispatched.
    /// https://html.spec.whatwg.org/multipage/interaction.html#user-activation-processing-model
    pub(crate) fn create_user_input_event(
        target: &NodeCell,
        r#type: UserInputEventType,
        input_type: InputType,
        is_activation_triggering_input_event: bool,
    ) -> (Self, usize, bool) {
        let mut input_type_name = 0;
        let mut is_input_method_composing = false;
        // SAFETY: The target is live, and LibWeb returns a live event.
        let event = Self(unsafe {
            CppCell::from_raw(web_bindings_create_user_input_event(
                target,
                r#type,
                input_type,
                &raw mut input_type_name,
                &raw mut is_input_method_composing,
                is_activation_triggering_input_event,
            ))
        });
        (event, input_type_name, is_input_method_composing)
    }

    /// A new RustUIEvent whose time stamp is `time_stamp` and whose view is the WindowProxy `view`, or none if it is
    /// null, for an object of an interface that inherits from UIEvent to own.
    ///
    /// # Safety
    ///
    /// `view` must be null or a live WindowProxy.
    #[allow(clippy::too_many_arguments, reason = "the members of a UIEventInit")]
    pub(crate) unsafe fn create_ui_event_for_owner_at(
        time_stamp: f64,
        r#type: &Utf16String,
        bubbles: bool,
        cancelable: bool,
        composed: bool,
        view: *mut c_void,
        detail: i32,
        kind: UIEventKind,
    ) -> Self {
        // SAFETY: The caller guarantees the view is null or a live WindowProxy, the type is lent for the call, and LibWeb
        //         returns a live event.
        Self(unsafe {
            CppCell::from_raw(web_bindings_create_rust_ui_event(
                r#type.raw_identity(),
                bubbles,
                cancelable,
                composed,
                view,
                detail,
                kind,
                time_stamp,
            ))
        })
    }

    /// # Safety
    ///
    /// This event must be a RustUIEvent, and `which` must answer the which attribute of an object of `T`, if it is
    /// not the one of UIEvent.
    pub(crate) unsafe fn set_ui_event_owner<T: Interface>(
        &self,
        owner: Ref<T>,
        which: Option<unsafe extern "C" fn(owner: &InterfaceCell) -> u32>,
    ) {
        // SAFETY: The event is a live RustUIEvent without an owner, as the caller guarantees, which keeps the function
        //         that answers its which attribute as a nullable function pointer at that offset.
        unsafe {
            let layout = &web_bindings_rust_event_owner_layout;
            self.write_owner(layout.ui_event_owner, owner);
            self.as_ptr()
                .cast::<u8>()
                .add(layout.ui_event_which)
                .cast::<Option<unsafe extern "C" fn(owner: &InterfaceCell) -> u32>>()
                .write(which);
        }
    }

    /// Sets the view of the UIEvent.
    ///
    /// # Safety
    ///
    /// This event must be a RustUIEvent.
    pub(crate) unsafe fn set_ui_event_view(&self, view: Option<CppInterface>) {
        // SAFETY: The RustUIEvent and the view are live.
        unsafe {
            web_bindings_ui_event_set_view(self.as_ptr(), view.map_or(core::ptr::null_mut(), window_proxy_cell));
        }
    }

    /// Sets the view and the detail of the UIEvent.
    ///
    /// # Safety
    ///
    /// This event must be a RustUIEvent.
    pub(crate) unsafe fn set_ui_event_view_and_detail(&self, view: Option<CppInterface>, detail: i32) {
        // SAFETY: The RustUIEvent and the view are live.
        unsafe {
            web_bindings_ui_event_set_view_and_detail(
                self.as_ptr(),
                view.map_or(core::ptr::null_mut(), window_proxy_cell),
                detail,
            );
        }
    }

    /// Sets the target of the event.
    ///
    /// # Safety
    ///
    /// `target` must be a live EventTarget or null.
    pub(crate) unsafe fn set_target(&self, target: *mut c_void) {
        // SAFETY: The event is live, the caller passes a live EventTarget or null, and the bindings run on the main
        //         thread.
        unsafe { dom_bindings::set_event_target(self.event_cell(), target.cast::<EventTargetCell>().as_ref()) };
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    fn event_cell(&self) -> &EventCell {
        // SAFETY: The cell is a live DOM::Event, which the reference keeps alive.
        unsafe { &*self.as_ptr().cast::<EventCell>() }
    }

    /// Makes the event one that is dispatched only to the listeners of one wrapper world, which the object that owns it
    /// knows, see crate::dom::event_listener_invocation.
    pub(crate) fn set_for_one_world(&self) {
        // SAFETY: The event is live, and the bindings run on the main thread.
        unsafe { dom_bindings::set_event_state(self.event_cell(), EventState::ForOneWorld) };
    }

    /// https://dom.spec.whatwg.org/#dom-event-istrusted
    pub(crate) fn set_is_trusted(&self, is_trusted: bool) {
        // SAFETY: The event is live, and the bindings run on the main thread.
        unsafe { dom_bindings::set_event_state(self.event_cell(), EventState::IsTrusted(is_trusted)) };
    }

    /// https://dom.spec.whatwg.org/#initialized-flag
    pub(crate) fn set_initialized(&self, initialized: bool) {
        // SAFETY: The event is live, and the bindings run on the main thread.
        unsafe { dom_bindings::set_event_state(self.event_cell(), EventState::Initialized(initialized)) };
    }

    /// https://dom.spec.whatwg.org/#dom-event-type
    pub(crate) fn r#type(&self) -> Utf16String {
        // SAFETY: The event is live, and the bindings run on the main thread.
        unsafe { dom_bindings::event_type(self.event_cell()) }.into()
    }

    /// https://dom.spec.whatwg.org/#dom-event-istrusted
    pub(crate) fn is_trusted(&self) -> bool {
        // SAFETY: The event is live, and the bindings run on the main thread.
        unsafe { dom_bindings::event_boolean(self.event_cell(), EventBoolean::IsTrusted) }
    }

    /// https://dom.spec.whatwg.org/#dom-event-timestamp
    pub(crate) fn time_stamp(&self) -> f64 {
        // SAFETY: The event is live, and the bindings run on the main thread.
        unsafe { dom_bindings::event_time_stamp(self.event_cell()) }
    }

    /// https://dom.spec.whatwg.org/#dom-event-cancelable
    pub(crate) fn cancelable(&self) -> bool {
        // SAFETY: The event is live, and the bindings run on the main thread.
        unsafe { dom_bindings::event_boolean(self.event_cell(), EventBoolean::Cancelable) }
    }

    /// The result of retargeting the object, an EventTarget, against the event's currentTarget,
    /// https://dom.spec.whatwg.org/#retarget
    pub(crate) fn retarget_against_current_target(&self, object: &CppCell) -> CppCell {
        // SAFETY: The event and the object are live, and LibWeb returns a live EventTarget.
        unsafe {
            CppCell::from_raw(web_bindings_event_retarget_against_current_target(
                self.as_ptr(),
                object.as_ptr(),
            ))
        }
    }

    /// Sets the event's stop propagation flag and stop immediate propagation flag.
    pub(crate) fn stop_immediate_propagation(&self) {
        // SAFETY: The event is live, and the bindings run on the main thread.
        unsafe { dom_bindings::run_event_steps(self.event_cell(), EventSteps::StopImmediatePropagation) };
    }

    /// https://dom.spec.whatwg.org/#canceled-flag
    pub(crate) fn canceled(&self) -> bool {
        // SAFETY: The event is live, and the bindings run on the main thread.
        unsafe { dom_bindings::event_boolean(self.event_cell(), EventBoolean::DefaultPrevented) }
    }

    /// Sets the canceled flag, https://dom.spec.whatwg.org/#canceled-flag
    pub(crate) fn set_canceled(&self) {
        // SAFETY: The event is live, and the bindings run on the main thread.
        unsafe { dom_bindings::set_event_state(self.event_cell(), EventState::Canceled) };
    }

    /// https://dom.spec.whatwg.org/#dispatch-flag
    pub(crate) fn dispatched(&self) -> bool {
        // SAFETY: The event is live, and the bindings run on the main thread.
        unsafe { dom_bindings::event_boolean(self.event_cell(), EventBoolean::Dispatch) }
    }

    /// https://dom.spec.whatwg.org/#concept-event-initialize
    pub(crate) fn initialize_event(&self, r#type: &Utf16String, bubbles: bool, cancelable: bool) {
        // SAFETY: The event is live, and the type is lent for the call.
        unsafe { web_bindings_initialize_event(self.as_ptr(), r#type.raw_identity(), bubbles, cancelable) };
    }
}

fn event_target_of(object: &impl Wrappable) -> *mut c_void {
    object
        .cpp_parent()
        .expect("an object with event handler IDL attributes owns an EventTarget")
        .as_ptr()
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-idl-attributes
/// NB: Script of a wrapper world other than the main one gets the event handler of its own world, see
///     dom::event_handlers.
pub(crate) fn event_handler_attribute(vm: &Vm, object: &impl Wrappable, event_type: &str) -> Value {
    let name = Utf16FlyString::from_utf8(event_type);
    // SAFETY: The EventTarget and the world are live, the name is held for the call, and the bindings run on the main
    //         thread.
    let value = unsafe {
        event_handlers::event_handler_attribute(
            &*event_target_of(object).cast::<EventTargetCell>(),
            name.raw_identity(),
            event_handlers::EventHandlerOwner::Object,
            other_world_of_running_script(vm),
        )
    };
    event_handler_idl_attribute_value(vm, value)
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-idl-attributes
/// NB: Script of a wrapper world other than the main one sets the event handler of its own world, see
///     dom::event_handlers.
pub(crate) fn set_event_handler_attribute(vm: &Vm, object: &impl Wrappable, event_type: &str, value: Value) {
    let value = NonNull::new(event_handler_value(vm, value));
    let name = Utf16FlyString::from_utf8(event_type);
    // SAFETY: The EventTarget, the world and the value are live, the name is held for the call, and the bindings run
    //         on the main thread.
    unsafe {
        event_handlers::set_event_handler_attribute_of(
            &*event_target_of(object).cast::<EventTargetCell>(),
            name.raw_identity(),
            event_handlers::EventHandlerOwner::Object,
            other_world_of_running_script(vm),
            value,
        );
    }
}

impl CppEventTarget {
    pub(crate) fn as_cpp_parent(&self) -> Option<NonNull<c_void>> {
        NonNull::new(self.as_ptr())
    }
}

impl CppEvent {
    pub(crate) fn as_cpp_parent(&self) -> Option<NonNull<c_void>> {
        NonNull::new(self.as_ptr())
    }
}
