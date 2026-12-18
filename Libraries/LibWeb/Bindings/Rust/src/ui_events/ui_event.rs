/*
 * Copyright (c) 2020-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! UIEvent, https://w3c.github.io/uievents/#uievent

use core::cell::Cell;
use core::ffi::c_void;
use core::mem::offset_of;
use core::ptr::NonNull;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{ForeignCellSlot, Gc, Realm, Trace, Vm};
use libweb_rust::dom::bindings::{InputType, UserInputEventType};
use libweb_rust::dom::direct_getters::{Field, FieldKind};
use libweb_rust::dom::event::EventKind;
use libweb_rust::dom::node::NodeCell;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::{CppInterface, window_proxy_cell, window_proxy_object};
use crate::bindings::event_target::current_high_resolution_time;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::{Event, EventInit, EventInterface};

/// The dictionary UIEventInit of UIEvents/UIEvent.idl.
#[derive(Default)]
pub(crate) struct UIEventInit {
    pub(crate) parent: EventInit,
    pub(crate) view: Option<CppInterface>,
    pub(crate) detail: i32,
}

/// Laid out as UIEvents::UIEventData.
#[repr(C)]
pub(crate) struct UIEventData {
    /// The raw word of the interned string of the type.
    pub(crate) r#type: usize,
    pub(crate) time_stamp: f64,
    /// An HTML::WindowProxy, or null.
    pub(crate) view: *mut c_void,
    pub(crate) detail: i32,
    pub(crate) bubbles: bool,
    pub(crate) cancelable: bool,
    pub(crate) composed: bool,
}

impl UIEventData {
    pub(crate) fn without_default_flags(&self) -> Self {
        Self {
            bubbles: false,
            cancelable: false,
            ..*self
        }
    }
}

/// Laid out as UIEvents::UserInputEventData.
#[repr(C)]
pub(crate) struct UserInputEventData {
    ui_event: UIEventData,
    /// The raw word of the interned name of the input type of a beforeinput event, which lives as long as the process.
    pub(crate) input_type_name: usize,
    pub(crate) is_input_method_composing: bool,
}

unsafe extern "C" {
    fn web_ui_events_prepare_user_input_event(
        target: &NodeCell,
        r#type: UserInputEventType,
        input_type: InputType,
        is_activation_triggering_input_event: bool,
        data: *mut UserInputEventData,
    );
}

// https://w3c.github.io/uievents/#uievent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct UIEvent {
    event: Event,
    detail: Cell<i32>,
    which: Cell<u32>,
    /// An HTML::WindowProxy.
    view: ForeignCellSlot,
}

impl Inherits<Event> for UIEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for UIEvent {}

impl UIEvent {
    pub(crate) const DETAIL_GETTER: Field = Field::new(offset_of!(Self, detail), FieldKind::Int32);

    /// https://dom.spec.whatwg.org/#concept-event-create
    pub(crate) fn new<T: EventInterface>(realm: Gc<Realm>, r#type: &Utf16String, init: &UIEventInit) -> Self {
        Self::new_of_kind::<T>(EventKind::Other, realm, r#type, init)
    }

    /// https://dom.spec.whatwg.org/#concept-event-create
    pub(crate) fn new_of_kind<T: EventInterface>(
        kind: EventKind,
        realm: Gc<Realm>,
        r#type: &Utf16String,
        init: &UIEventInit,
    ) -> Self {
        let r#type = Utf16FlyString::from_utf16_string(r#type);
        let event = Event::new_of_kind::<T>(kind, r#type, &init.parent, current_high_resolution_time(realm));
        let this = Self::from_event(event, init.detail);
        this.set_view(init.view);
        this
    }

    pub(crate) fn new_for_create_event<T: EventInterface>(kind: EventKind, time_stamp: f64) -> Self {
        let init = EventInit::default();
        let event = Event::new_of_kind::<T>(kind, Utf16FlyString::from_utf8(""), &init, time_stamp);
        Self::from_event(event, 0)
    }

    /// # Safety
    ///
    /// The type must be live, and the view null or live.
    pub(crate) unsafe fn from_data<T: EventInterface>(kind: EventKind, data: &UIEventData) -> Self {
        let init = EventInit {
            bubbles: data.bubbles,
            cancelable: data.cancelable,
            composed: data.composed,
        };
        // SAFETY: Guaranteed by the caller.
        let r#type = unsafe { Utf16FlyString::from_raw_borrowed(data.r#type) };
        let this = Self::from_event(
            Event::new_of_kind::<T>(kind, r#type, &init, data.time_stamp),
            data.detail,
        );
        // SAFETY: Guaranteed by the caller.
        unsafe { this.view.set(NonNull::new(data.view)) };
        this
    }

    pub(crate) fn new_for_user_input<T: EventInterface>(
        target: &NodeCell,
        r#type: UserInputEventType,
        input_type: InputType,
        is_activation_triggering_input_event: bool,
    ) -> (Self, UserInputEventData) {
        let mut data = core::mem::MaybeUninit::uninit();
        // SAFETY: The target is live, and C++ writes the data, whose type is an interned string that lives as long as
        //         the process and whose view is null or live.
        unsafe {
            web_ui_events_prepare_user_input_event(
                target,
                r#type,
                input_type,
                is_activation_triggering_input_event,
                data.as_mut_ptr(),
            );
            let data = data.assume_init();
            (Self::from_data::<T>(EventKind::Other, &data.ui_event), data)
        }
    }

    pub(crate) fn clone_as<T: EventInterface>(&self, kind: EventKind, time_stamp: f64) -> Self {
        let r#type = self.event.core().r#type();
        let event = Event::new_of_kind::<T>(kind, r#type, &EventInit::default(), time_stamp);
        let clone = Self::from_event(event, self.detail.get());
        // SAFETY: This keeps its view alive.
        unsafe { clone.view.set(self.view.get()) };
        clone
    }

    fn from_event(event: Event, detail: i32) -> Self {
        Self {
            event,
            detail: Cell::new(detail),
            which: Cell::new(0),
            view: ForeignCellSlot::empty(),
        }
    }

    pub(crate) fn create_for_create_event(vm: &Vm, time_stamp: f64) -> Ref<Self> {
        allocate(vm, |_| Self::new_for_create_event::<Self>(EventKind::Other, time_stamp))
    }

    /// https://dom.spec.whatwg.org/#concept-event-constructor
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: UIEventInit,
    ) -> WebIdlResult<Self> {
        // 1. Let event be the result of running the inner event creation steps with this interface, null, now, and
        //    eventInitDict.
        // 2. Initialize event’s type attribute to type.
        // 3. Return event.
        Ok(Self::new::<Self>(cx.realm(), &r#type, &event_init_dict))
    }

    pub(crate) fn set_view(&self, view: Option<CppInterface>) {
        // SAFETY: The WindowProxy of a live object is live.
        unsafe {
            self.view
                .set(view.and_then(|view| NonNull::new(window_proxy_cell(view))));
        };
    }

    pub(crate) fn detail_value(&self) -> i32 {
        self.detail.get()
    }

    pub(crate) fn set_detail(&self, detail: i32) {
        self.detail.set(detail);
    }

    pub(crate) fn set_which(&self, which: u32) {
        self.which.set(which);
    }

    /// https://w3c.github.io/uievents/#dom-uievent-view
    pub(crate) fn view(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
        // The view attribute identifies the Window from which the event was generated.
        // NB: The bindings convert the view to the WindowProxy of the realm of the call.
        // SAFETY: The event keeps its view alive.
        Ok(unsafe { window_proxy_object(self.view.as_ptr()) })
    }

    /// https://w3c.github.io/uievents/#dom-uievent-detail
    pub(crate) fn detail(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
        Ok(self.detail.get())
    }

    /// https://w3c.github.io/uievents/#dom-uievent-which
    pub(crate) fn which(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(self.which.get())
    }

    /// https://w3c.github.io/uievents/#dom-uievent-inituievent
    pub(crate) fn init_ui_event(
        &self,
        _: &BrandedCallContext<'_>,
        type_arg: Utf16String,
        bubbles_arg: bool,
        cancelable_arg: bool,
        view_arg: Option<CppInterface>,
        detail_arg: i32,
    ) -> WebIdlResult<()> {
        // Initializes attributes of an UIEvent object. This method has the same behavior as initEvent().

        // 1. If this’s dispatch flag is set, then return.
        if self.event.core().dispatch() {
            return Ok(());
        }

        // 2. Initialize this with type, bubbles, and cancelable.
        self.event.initialize(&type_arg, bubbles_arg, cancelable_arg);
        self.set_view(view_arg);
        self.set_detail(detail_arg);
        Ok(())
    }
}
