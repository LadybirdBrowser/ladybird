/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2020-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Event, https://dom.spec.whatwg.org/#interface-event

use core::any::TypeId;
use core::ffi::c_void;
use core::mem::offset_of;
use core::ops::Deref;
use core::ptr::NonNull;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::snapshot::RealmWriter;
use libjs_rust::api::{
    Array, Gc, MarkedVec, Object, ThrowCompletionOr, Trace, Value, Vm, host_data_of, is_host_instance_of,
};
use libsnapshot_rust::{Field as SavedField, Loader, Refusal, SnapshotField, Wire, Writer};
use libweb_rust::dom::bindings::{self as dom_bindings, EventCell, EventTargetCell, OnMainThreadByContract};
use libweb_rust::dom::direct_getters::Field;
use libweb_rust::dom::event::{EVENT_CORE_OFFSET, EventCore, EventKind};
use libwebcommon_rust::high_resolution_time::clocks::unsafe_shared_current_time;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::{CppInterface, ToJs, window_proxy_in_realm};
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::dom_node::{DomNode, wrap_wrappable};
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, settings_object_of_realm};
use crate::bindings::interface::{
    Inherits, InlineParent, Interface, InterfaceWrapper, Ref, Wrappable, Wrapped, allocate, cell_into_abi,
};
use crate::bindings::world::BrandedCallContext;
use crate::high_resolution_time::relative_high_resolution_time;
use crate::ui_events::mouse_event::MouseEvent;
use crate::ui_events::pointer_event::PointerEvent;
use libweb_rust::dom::bindings::EventRef;
use libweb_rust::dom::dispatch::{EVENT_INIT_BUBBLES, EVENT_INIT_CANCELABLE, EVENT_INIT_COMPOSED};

/// https://dom.spec.whatwg.org/#dictdef-eventinit
#[derive(Clone, Copy, Default)]
pub(crate) struct EventInit {
    pub(crate) bubbles: bool,
    pub(crate) cancelable: bool,
    pub(crate) composed: bool,
}

/// The values of an event that web_dom_event_window_proxy() finds the WindowProxy of a Window for.
#[derive(Clone, Copy)]
#[repr(u8)]
enum EventWindowValue {
    TargetOrComposedPath = 0,
    CurrentTarget = 1,
}

unsafe extern "C" {
    fn web_dom_event_window_proxy(window: *mut c_void, which: EventWindowValue) -> *mut c_void;
}

pub(crate) trait EventInterface: Interface + InlineParent<Self::BaseEvent> {
    type BaseEvent: EventInterface;

    fn event(&self) -> &Event;
}

impl Inherits<Event> for Event {
    fn parent(&self) -> &Event {
        self
    }
}

// SAFETY: Event is the root of the event hierarchy.
unsafe impl InlineParent<Event> for Event {}

impl EventInterface for Event {
    type BaseEvent = Event;

    fn event(&self) -> &Event {
        self
    }
}

macro_rules! inherits_event {
    ($child:ty, $parent:ty, $field:ident) => {
        $crate::bindings::interface::inherits!($child, $parent, $field);

        impl $crate::dom::event::EventInterface for $child {
            type BaseEvent = $parent;

            fn event(&self) -> &$crate::dom::event::Event {
                <$parent as $crate::dom::event::EventInterface>::event(&self.$field)
            }
        }
    };
}

pub(crate) use inherits_event;

// https://dom.spec.whatwg.org/#interface-event
#[derive(Trace)]
#[repr(C)]
pub(crate) struct Event {
    core: EventCore,
    /// The uncoarsened moment on the monotonic clock, in milliseconds. The event of a page that was saved has its
    /// timeStamp here, see EventCore.
    unsafe_creation_time: f64,
    #[gc(untraced)]
    interface_wrapper: InterfaceWrapper,
}

const _: () = assert!(Wrapped::<Event>::IMPLEMENTATION_OFFSET_IN_CELL + offset_of!(Event, core) == EVENT_CORE_OFFSET);

impl Wrappable for Event {}

impl SnapshotField for Event {
    fn wire() -> Wire {
        Wire::Record(vec![
            SavedField::new(CORE, EventCore::wire()),
            SavedField::new(TIME_STAMP, f64::wire()),
        ])
    }

    fn write(&self, writer: &mut Writer<'_>) {
        let page = RealmWriter::of(writer);
        let time_stamp = self.time_stamp_for(&settings_object_of_realm(page.vm, page.realm));
        writer.write_inner_fields(|writer| {
            writer.enter_field(CORE);
            self.core.write(writer);
            writer.enter_field(TIME_STAMP);
            time_stamp.write(writer);
        });
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        Ok(Self {
            core: EventCore::read(loader)?,
            unsafe_creation_time: f64::read(loader)?,
            interface_wrapper: InterfaceWrapper::of::<Self>(),
        })
    }
}

const CORE: &str = "event";
const TIME_STAMP: &str = "timeStamp";

/// Tells an event that was read from a file its interface. The file has that as the kind of the object.
pub(crate) fn set_interface_of_event<T: EventInterface>(implementation: &mut T) {
    // SAFETY: InlineParent says that the implementation starts with that of the interface that it inherits from, and so
    //         with its Event.
    let event = unsafe { &mut *core::ptr::from_mut(implementation).cast::<Event>() };
    event.interface_wrapper = InterfaceWrapper::of::<T>();
    event
        .core
        .set_kind(match TypeId::of::<T>() == TypeId::of::<PointerEvent>() {
            true => EventKind::PointerEvent,
            false if is_or_inherits_from_mouse_event::<T>() => EventKind::MouseEvent,
            false => EventKind::Other,
        });
}

fn is_or_inherits_from_mouse_event<T: EventInterface>() -> bool {
    let is = |other| TypeId::of::<T>() == other;
    is(TypeId::of::<MouseEvent>()) || (!is(TypeId::of::<Event>()) && is_or_inherits_from_mouse_event::<T::BaseEvent>())
}

/// An event target as the bindings of Event convert it to a JS value in the realm of the call context: a Window
/// as the WindowProxy of its browsing context, which C++ finds, and every other event target, a Window without a
/// WindowProxy among them, as its wrapper.
///
/// # Safety
///
/// The event target must be live.
unsafe fn event_target_to_js(
    cx: &BrandedCallContext<'_>,
    target: NonNull<EventTargetCell>,
    which: EventWindowValue,
) -> Gc<Object> {
    // SAFETY: Guaranteed by the caller, and the bindings run on the main thread.
    if unsafe { dom_bindings::event_target_is_window(cx, target.as_ref()) } {
        // SAFETY: The Window is live, and LibWeb returns a live WindowProxy or null, which the object that scripts of
        //         the realm of the call see for it stands for.
        if let Some(window_proxy) =
            unsafe { window_proxy_in_realm(cx, web_dom_event_window_proxy(target.as_ptr().cast(), which)) }
        {
            return window_proxy.wrapper();
        }
    }
    // SAFETY: An event target is a live Bindings::Wrappable.
    unsafe { wrap_wrappable(cx, target.cast()) }
}

fn on_main_thread() -> OnMainThreadByContract {
    // SAFETY: The bindings of Event run on the main thread.
    unsafe { OnMainThreadByContract::new() }
}

impl Event {
    pub(crate) const EVENT_TARGET_GETTER: Field = EventCore::EVENT_TARGET_GETTER;
    pub(crate) const TARGET_GETTER: Field = EventCore::EVENT_TARGET_GETTER;
    pub(crate) const CURRENT_TARGET_GETTER: Field = EventCore::CURRENT_TARGET_GETTER;
    pub(crate) const EVENT_PHASE_GETTER: Field = EventCore::EVENT_PHASE_GETTER;
    pub(crate) const CANCEL_BUBBLE_GETTER: Field = EventCore::CANCEL_BUBBLE_GETTER;
    pub(crate) const BUBBLES_GETTER: Field = EventCore::BUBBLES_GETTER;
    pub(crate) const CANCELABLE_GETTER: Field = EventCore::CANCELABLE_GETTER;
    pub(crate) const DEFAULT_PREVENTED_GETTER: Field = EventCore::DEFAULT_PREVENTED_GETTER;
    pub(crate) const COMPOSED_GETTER: Field = EventCore::COMPOSED_GETTER;
    pub(crate) const IS_TRUSTED_GETTER: Field = EventCore::IS_TRUSTED_GETTER;

    /// https://dom.spec.whatwg.org/#concept-event-create
    pub(crate) fn new<T: EventInterface>(r#type: &Utf16String, init: &EventInit) -> Self {
        Self::new_at::<T>(unsafe_shared_current_time(), r#type, init)
    }

    /// https://dom.spec.whatwg.org/#concept-event-create
    pub(crate) fn new_at<T: EventInterface>(unsafe_creation_time: f64, r#type: &Utf16String, init: &EventInit) -> Self {
        let r#type = Utf16FlyString::from_utf16_string(r#type);
        Self::new_of_kind_at::<T>(EventKind::Other, r#type, init, unsafe_creation_time)
    }

    /// https://dom.spec.whatwg.org/#concept-event-create
    pub(crate) fn new_of_kind<T: EventInterface>(kind: EventKind, r#type: Utf16FlyString, init: &EventInit) -> Self {
        Self::new_of_kind_at::<T>(kind, r#type, init, unsafe_shared_current_time())
    }

    /// https://dom.spec.whatwg.org/#concept-event-create
    pub(crate) fn new_of_kind_at<T: EventInterface>(
        kind: EventKind,
        r#type: Utf16FlyString,
        init: &EventInit,
        unsafe_creation_time: f64,
    ) -> Self {
        // 1. If realm is not given, then set it to null.
        // 2. Let dictionary be the result of converting the JavaScript value undefined to the dictionary type accepted
        //    by eventInterface’s constructor. (This dictionary type will either be EventInit or a dictionary that
        //    inherits from it.)
        // NB: The caller passes the dictionary.

        // 3. Let event be the result of running the inner event creation steps with eventInterface, realm, the time of
        //    the occurrence that the event is signaling, and dictionary.

        // https://dom.spec.whatwg.org/#inner-event-creation-steps
        // 1. Let event be the result of creating a new object using eventInterface. If realm is non-null, then use that
        //    realm; otherwise, use the default behavior defined in Web IDL.
        // 2. Set event’s initialized flag.
        // 3. Initialize event’s timeStamp attribute to the relative high resolution coarse time given time and event’s
        //    relevant global object.
        // OPTIMIZATION: Keep the moment of creation and only convert it to a relative time if timeStamp is read.
        // 4. For each member → value of dictionary: if event has an attribute whose identifier is member, then
        //    initialize that attribute to value.
        // 5. Run the event constructing steps with event and dictionary.
        // NB: PointerEvent runs its steps as it is constructed.

        // 6. Return event.
        let core = EventCore::new(kind, r#type, init.bubbles, init.cancelable, init.composed);
        core.set_initialized(true);

        // https://dom.spec.whatwg.org/#concept-event-create
        // 4. Initialize event’s isTrusted attribute to true.
        // NB: The bindings of the constructors, and createEvent(), initialize it to false again.
        core.set_is_trusted(true);

        // 5. Return event.
        Self {
            core,
            unsafe_creation_time,
            interface_wrapper: InterfaceWrapper::of::<T>(),
        }
    }

    /// https://dom.spec.whatwg.org/#concept-event-create
    pub(crate) fn create(r#type: &str, bubbles: bool, cancelable: bool, composed: bool) -> Ref<Self> {
        let init = EventInit {
            bubbles,
            cancelable,
            composed,
        };
        Self::create_with_interned_type(Utf16FlyString::from_utf8(r#type), &init)
    }

    fn create_with_interned_type(r#type: Utf16FlyString, init: &EventInit) -> Ref<Self> {
        allocate(Vm::of_this_thread(), |_| {
            Self::new_of_kind::<Self>(EventKind::Other, r#type, init)
        })
    }

    pub(crate) fn create_for_create_event() -> Ref<Self> {
        Self::create_with_interned_type(ak::fly_string!(""), &EventInit::default())
    }

    /// https://dom.spec.whatwg.org/#concept-event-constructor
    pub(crate) fn construct(
        _: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: EventInit,
    ) -> WebIdlResult<Self> {
        // 1. Let event be the result of running the inner event creation steps with this interface, null, now, and
        //    eventInitDict.
        // 2. Initialize event’s type attribute to type.
        // 3. Return event.
        Ok(Self::new::<Self>(&r#type, &event_init_dict))
    }

    pub(crate) fn core(&self) -> &EventCore {
        &self.core
    }

    /// https://dom.spec.whatwg.org/#dom-event-type
    pub(crate) fn r#type(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16FlyString> {
        Ok(self.core.r#type())
    }

    /// https://dom.spec.whatwg.org/#dom-event-target
    pub(crate) fn target(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
        let Some(target) = dom_bindings::target_of_event(cx, &self.core) else {
            return Ok(Value::NULL);
        };
        // SAFETY: The event keeps its target alive.
        Ok(Value::from_object(unsafe {
            event_target_to_js(cx, target, EventWindowValue::TargetOrComposedPath)
        }))
    }

    /// https://dom.spec.whatwg.org/#dom-event-srcelement
    pub(crate) fn src_element(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
        self.target(cx)
    }

    /// The event's currentTarget attribute value in the realm of the call context, which is None for null.
    pub(crate) fn current_target_wrapper(&self, cx: &BrandedCallContext<'_>) -> Option<Gc<Object>> {
        let current_target = dom_bindings::event_current_target(cx, &self.core)?;
        // SAFETY: The event keeps its current target alive.
        Some(unsafe { event_target_to_js(cx, current_target, EventWindowValue::CurrentTarget) })
    }

    /// https://dom.spec.whatwg.org/#dom-event-currenttarget
    pub(crate) fn current_target(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
        Ok(self.current_target_wrapper(cx).map_or(Value::NULL, Value::from_object))
    }

    /// https://dom.spec.whatwg.org/#dom-event-composedpath
    pub(crate) fn composed_path(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
        let composed_path = dom_bindings::event_composed_path(cx, &self.core);
        let values = MarkedVec::new(cx.vm());
        for target in composed_path {
            // SAFETY: The event keeps the targets of its composed path alive, and converting them runs no script.
            let value = unsafe { event_target_to_js(cx, target, EventWindowValue::TargetOrComposedPath) };
            values.push(Value::from_object(value));
        }
        Ok(Value::from_object(
            Array::create_from_list(cx.vm(), cx.realm(), &values).upcast::<Object>(),
        ))
    }

    /// https://dom.spec.whatwg.org/#dom-event-eventphase
    pub(crate) fn event_phase(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u16> {
        Ok(u16::from(self.core.event_phase()))
    }

    /// https://dom.spec.whatwg.org/#dom-event-stoppropagation
    pub(crate) fn stop_propagation(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // The stopPropagation() method steps are to set this’s stop propagation flag.
        self.core.set_stop_propagation();
        Ok(())
    }

    /// https://dom.spec.whatwg.org/#dom-event-cancelbubble
    pub(crate) fn cancel_bubble(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // The cancelBubble getter steps are to return true if this’s stop propagation flag is set; otherwise false.
        Ok(self.core.stop_propagation())
    }

    /// https://dom.spec.whatwg.org/#dom-event-cancelbubble
    pub(crate) fn set_cancel_bubble(&self, _: &BrandedCallContext<'_>, value: bool) -> WebIdlResult<()> {
        // The cancelBubble setter steps are to set this’s stop propagation flag if the given value is true; otherwise
        // do nothing.
        if value {
            self.core.set_stop_propagation();
        }
        Ok(())
    }

    /// https://dom.spec.whatwg.org/#dom-event-stopimmediatepropagation
    pub(crate) fn stop_immediate_propagation(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // The stopImmediatePropagation() method steps are to set this’s stop propagation flag and this’s stop immediate
        // propagation flag.
        self.core.set_stop_propagation();
        self.core.set_stop_immediate_propagation();
        Ok(())
    }

    /// https://dom.spec.whatwg.org/#dom-event-bubbles
    pub(crate) fn bubbles(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.core.bubbles())
    }

    /// https://dom.spec.whatwg.org/#dom-event-cancelable
    pub(crate) fn cancelable(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.core.cancelable())
    }

    /// https://dom.spec.whatwg.org/#dom-event-returnvalue
    pub(crate) fn return_value(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // The returnValue getter steps are to return false if this’s canceled flag is set; otherwise true.
        Ok(!self.core.canceled())
    }

    /// https://dom.spec.whatwg.org/#dom-event-returnvalue
    pub(crate) fn set_return_value(&self, _: &BrandedCallContext<'_>, value: bool) -> WebIdlResult<()> {
        // The returnValue setter steps are to set the canceled flag with this if the given value is false; otherwise do
        // nothing.
        if !value {
            self.core.set_the_canceled_flag();
        }
        Ok(())
    }

    /// https://dom.spec.whatwg.org/#dom-event-preventdefault
    pub(crate) fn prevent_default(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // The preventDefault() method steps are to set the canceled flag with this.
        self.core.set_the_canceled_flag();
        Ok(())
    }

    /// https://dom.spec.whatwg.org/#dom-event-defaultprevented
    pub(crate) fn default_prevented(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // The defaultPrevented getter steps are to return true if this’s canceled flag is set; otherwise false.
        Ok(self.core.canceled())
    }

    /// https://dom.spec.whatwg.org/#dom-event-composed
    pub(crate) fn composed(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // The composed getter steps are to return true if this’s composed flag is set; otherwise false.
        Ok(self.core.composed())
    }

    /// https://dom.spec.whatwg.org/#dom-event-istrusted
    pub(crate) fn is_trusted(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.core.is_trusted())
    }

    /// https://dom.spec.whatwg.org/#dom-event-timestamp
    pub(crate) fn time_stamp(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        // The timeStamp attribute must return the value it was initialized to.
        Ok(self.time_stamp_for(&settings_object_of_realm(cx.vm(), cx.realm())))
    }

    /// The original moment for another event signaling the same occurrence.
    pub(crate) fn unsafe_creation_time(&self) -> f64 {
        self.unsafe_creation_time
    }

    pub(crate) fn time_stamp_for(&self, settings: &CppEnvironmentSettingsObject) -> f64 {
        if self.core.has_time_stamp_of_loaded_page() {
            return self.unsafe_creation_time;
        }
        let (time_origin, cross_origin_isolated_capability) = match settings.initial_document_timing() {
            Some(initial)
                if self.unsafe_creation_time < initial.unsafe_replacement_time
                    && !self.core.uses_current_document_timing() =>
            {
                (initial.time_origin, initial.cross_origin_isolated_capability)
            }
            _ => (settings.time_origin(), settings.cross_origin_isolated_capability()),
        };
        // INTEROP: Like Blink and WebKit, clamp events that predate their global's time origin to zero.
        relative_high_resolution_time(self.unsafe_creation_time, time_origin, cross_origin_isolated_capability).max(0.0)
    }

    /// https://dom.spec.whatwg.org/#concept-event-initialize
    pub(crate) fn initialize(&self, r#type: &Utf16String, bubbles: bool, cancelable: bool) {
        // 1. Set event’s initialized flag.
        self.core.set_initialized(true);

        // 2. Unset event’s stop propagation flag, stop immediate propagation flag, and canceled flag.
        self.core.unset_propagation_flags();
        self.core.unset_canceled();

        // 3. Set event’s isTrusted attribute to false.
        self.core.set_is_trusted(false);

        // 4. Set event’s target to null.
        dom_bindings::set_event_target(on_main_thread(), &self.core, None);

        // 5. Set event’s type attribute to type.
        self.core.set_type(Utf16FlyString::from_utf16_string(r#type));

        // 6. Set event’s bubbles attribute to bubbles.
        self.core.set_bubbles(bubbles);

        // 7. Set event’s cancelable attribute to cancelable.
        self.core.set_cancelable(cancelable);
    }

    /// https://dom.spec.whatwg.org/#dom-event-initevent
    pub(crate) fn init_event(
        &self,
        _: &BrandedCallContext<'_>,
        r#type: Utf16String,
        bubbles: bool,
        cancelable: bool,
    ) -> WebIdlResult<()> {
        // 1. If this’s dispatch flag is set, then return.
        if self.core.dispatch() {
            return Ok(());
        }

        // 2. Initialize this with type, bubbles, and cancelable.
        self.initialize(&r#type, bubbles, cancelable);
        Ok(())
    }

    /// https://dom.spec.whatwg.org/#event-relatedtarget
    pub(crate) fn related_target(&self) -> Option<NonNull<EventTargetCell>> {
        dom_bindings::event_related_target(on_main_thread(), &self.core)
    }

    /// https://dom.spec.whatwg.org/#event-relatedtarget
    pub(crate) fn set_related_target(&self, related_target: Option<&EventTargetCell>) {
        dom_bindings::set_event_related_target(on_main_thread(), &self.core, related_target);
    }

    pub(crate) fn set_related_target_to_wrapped(&self, related_target: Option<CppInterface>) {
        let related_target = related_target.map(CppInterface::cell_ptr).filter(|cell| {
            // SAFETY: The wrapper keeps the object alive.
            unsafe { dom_bindings::wrappable_is_event_target(*cell) }
        });
        // SAFETY: The wrapper keeps the event target alive.
        self.set_related_target(related_target.map(|cell| unsafe { cell.cast::<EventTargetCell>().as_ref() }));
    }

    /// https://dom.spec.whatwg.org/#event-target
    pub(crate) fn set_target(&self, target: Option<&EventTargetCell>) {
        dom_bindings::set_event_target(on_main_thread(), &self.core, target);
    }

    /// https://dom.spec.whatwg.org/#retarget
    pub(crate) fn retarget_against_current_target(&self, object: &CppCell) -> CppCell {
        // SAFETY: The caller passes an EventTarget, and the target that it is retargeted to is live.
        unsafe {
            let target = &*object.as_ptr().cast::<EventTargetCell>();
            let target = dom_bindings::retarget_against_current_target(on_main_thread(), &self.core, target);
            CppCell::from_raw(target.as_ptr().cast())
        }
    }
}

/// # Safety
///
/// `wrapper` must be a wrapper of an object of `T` or of an interface that inherits from it.
#[inline(always)]
pub(crate) unsafe fn event_of_wrapper<T: EventInterface>(wrapper: Gc<Object>) -> Ref<T> {
    let event = host_data_of(&wrapper).expect("a wrapper holds the cell of its object");
    // SAFETY: The wrapper keeps the event alive, whose implementation starts with that of `T`.
    unsafe { Gc::from_non_null(event.cast()) }
}

#[derive(Clone, Copy, Trace)]
pub(crate) struct AnyEvent(Ref<Event>);

impl<T: EventInterface> From<Ref<T>> for AnyEvent {
    fn from(event: Ref<T>) -> Self {
        // SAFETY: The cell is live, and its implementation starts with its Event.
        Self(unsafe { Gc::from_non_null(event.as_non_null().cast()) })
    }
}

impl Deref for AnyEvent {
    type Target = Event;

    fn deref(&self) -> &Event {
        &self.0
    }
}

impl AnyEvent {
    pub(crate) fn of_cell(event: &EventCell) -> Self {
        // SAFETY: The reference keeps the cell alive, and the implementation in the cell of an event starts with its
        //         Event.
        Self(unsafe { Gc::from_non_null(NonNull::from(event).cast()) })
    }

    #[inline(always)]
    pub(crate) fn of_wrapper(wrapper: Gc<Object>) -> Self {
        debug_assert!(is_host_instance_of(&wrapper, Event::wrapper_class()));
        // SAFETY: The caller passes a wrapper of an event.
        Self(unsafe { event_of_wrapper(wrapper) })
    }

    #[inline(always)]
    pub(crate) fn of_value(value: Value) -> Option<Self> {
        if !value.is_object() {
            return None;
        }
        let object = value.as_object();
        is_host_instance_of(&object, Event::wrapper_class()).then(|| Self::of_wrapper(object))
    }

    /// The event as an object of the interface `T`, if it is one of exactly that interface.
    pub(crate) fn downcast<T: EventInterface>(self) -> Option<Ref<T>> {
        // SAFETY: The event is the live cell of an object of an interface implemented in Rust.
        unsafe { T::CELL_CLASS.downcast(self.0.as_non_null().cast()) }
    }

    /// The event as an object of the interface `T`, which its own interface may inherit from.
    ///
    /// # Safety
    ///
    /// The implementation of the event must be a `T`, or start with one.
    pub(crate) unsafe fn cast<T: EventInterface>(self) -> Ref<T> {
        // SAFETY: The cell is live, and the caller passes an event that is a `T`.
        unsafe { Gc::from_non_null(self.0.as_non_null().cast()) }
    }

    pub(crate) fn wrap(self, cx: &BrandedCallContext<'_>) -> Gc<Object> {
        // SAFETY: The event is live.
        unsafe { self.0.interface_wrapper.wrap(cx, self.as_ptr()) }
    }

    pub(crate) fn cell(&self) -> &EventCell {
        // SAFETY: The event is live.
        unsafe { self.0.as_non_null().cast().as_ref() }
    }

    /// The event as the dispatch in libweb_rust holds it.
    pub(crate) fn event_ref(&self) -> EventRef {
        EventRef::of(on_main_thread(), self.cell())
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        cell_into_abi(self.0)
    }
}

/// https://webidl.spec.whatwg.org/#js-interface
impl ToJs for AnyEvent {
    fn to_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        Ok(Value::from_object(self.wrap(cx)))
    }
}

/// https://dom.spec.whatwg.org/#concept-event-create
///
/// # Safety
///
/// `type` must be the raw word of a live interned string.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_dom_event_create(
    r#type: usize,
    bubbles: bool,
    cancelable: bool,
    composed: bool,
) -> *mut c_void {
    let init = EventInit {
        bubbles,
        cancelable,
        composed,
    };
    // SAFETY: Guaranteed by the caller.
    let r#type = unsafe { Utf16FlyString::from_raw_borrowed(r#type) };
    cell_into_abi(Event::create_with_interned_type(r#type, &init))
}

/// Creates a trusted event for the dispatch in libweb_rust, whose bubbles, cancelable and composed attributes are as
/// the EVENT_INIT_* bits `init` say. https://dom.spec.whatwg.org/#concept-event-create
pub(crate) fn create_trusted_event(event_type: Utf16FlyString, init: u8) -> EventRef {
    let init = EventInit {
        bubbles: init & EVENT_INIT_BUBBLES != 0,
        cancelable: init & EVENT_INIT_CANCELABLE != 0,
        composed: init & EVENT_INIT_COMPOSED != 0,
    };
    AnyEvent::from(Event::create_with_interned_type(event_type, &init)).event_ref()
}

/// Dispatches `event`, which must not be an activation triggering input event, to `target`, a node, and answers whether
/// it was not canceled. https://dom.spec.whatwg.org/#concept-event-dispatch
pub(crate) fn dispatch_an_event_of_the_user_agent(target: DomNode, event: impl Into<AnyEvent>) -> bool {
    let event = event.into();
    dom_bindings::dispatch_event(
        on_main_thread(),
        event.cell(),
        dom_bindings::event_target_of_node(target.cell()),
    )
}
