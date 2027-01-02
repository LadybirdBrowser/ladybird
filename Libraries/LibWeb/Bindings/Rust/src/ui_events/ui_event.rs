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
use libjs_rust::api::{ForeignCellSlot, Trace, Vm};
use libsnapshot_rust::Snapshot;
use libweb_rust::dom::bindings::UserInputEventType;
use libweb_rust::dom::direct_getters::{Field, FieldKind};
use libweb_rust::dom::event::EventKind;
use libweb_rust::dom::node::NodeCell;
use libwebcommon_rust::high_resolution_time::clocks::unsafe_shared_current_time;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::{CppInterface, window_proxy_cell, window_proxy_object};
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::document::document_of;
use crate::dom::event::inherits_event;
use crate::dom::event::{Event, EventInit, EventInterface};
use crate::snapshot::fields::SavedWindowProxy;

/// The dictionary UIEventInit of UIEvents/UIEvent.idl.
#[derive(Default)]
pub(crate) struct UIEventInit {
    pub(crate) parent: EventInit,
    pub(crate) view: Option<CppInterface>,
    pub(crate) detail: i32,
}

/// What the constructor of an event initializes the attributes of a trusted UIEvent with.
pub(crate) struct UIEventData {
    /// The raw word of the interned string of the type.
    pub(crate) r#type: usize,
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

// https://w3c.github.io/uievents/#uievent
#[derive(Snapshot, Trace)]
#[repr(C)]
pub(crate) struct UIEvent {
    #[snapshot("Event")]
    event: Event,
    #[snapshot("detail")]
    detail: Cell<i32>,
    #[snapshot("which")]
    which: Cell<u32>,
    /// An HTML::WindowProxy.
    #[snapshot("view", with = SavedWindowProxy)]
    view: ForeignCellSlot,
}

inherits_event!(UIEvent, Event, event);

impl Wrappable for UIEvent {}

impl UIEvent {
    pub(crate) const DETAIL_GETTER: Field = Field::new(offset_of!(Self, detail), FieldKind::Int32);

    /// https://dom.spec.whatwg.org/#concept-event-create
    pub(crate) fn new<T: EventInterface>(r#type: &Utf16String, init: &UIEventInit) -> Self {
        Self::new_of_kind::<T>(EventKind::Other, r#type, init)
    }

    /// https://dom.spec.whatwg.org/#concept-event-create
    pub(crate) fn new_of_kind<T: EventInterface>(kind: EventKind, r#type: &Utf16String, init: &UIEventInit) -> Self {
        let r#type = Utf16FlyString::from_utf16_string(r#type);
        let event = Event::new_of_kind::<T>(kind, r#type, &init.parent);
        let this = Self::from_event(event, init.detail);
        this.set_view(init.view);
        this
    }

    pub(crate) fn new_for_create_event<T: EventInterface>(kind: EventKind) -> Self {
        let init = EventInit::default();
        let event = Event::new_of_kind::<T>(kind, ak::fly_string!(""), &init);
        Self::from_event(event, 0)
    }

    /// # Safety
    ///
    /// The type must be live, and the view null or live.
    pub(crate) unsafe fn from_data<T: EventInterface>(kind: EventKind, data: &UIEventData) -> Self {
        // SAFETY: Guaranteed by the caller.
        unsafe { Self::from_data_at::<T>(kind, data, unsafe_shared_current_time()) }
    }

    /// # Safety
    ///
    /// The type must be live, and the view null or live.
    pub(super) unsafe fn from_data_at<T: EventInterface>(
        kind: EventKind,
        data: &UIEventData,
        unsafe_creation_time: f64,
    ) -> Self {
        let init = EventInit {
            bubbles: data.bubbles,
            cancelable: data.cancelable,
            composed: data.composed,
        };
        // SAFETY: Guaranteed by the caller.
        let r#type = unsafe { Utf16FlyString::from_raw_borrowed(data.r#type) };
        let this = Self::from_event(
            Event::new_of_kind_at::<T>(kind, r#type, &init, unsafe_creation_time),
            data.detail,
        );
        // SAFETY: Guaranteed by the caller.
        unsafe { this.view.set(NonNull::new(data.view)) };
        this
    }

    /// A trusted UIEvent of user input of the type `r#type` that is to be fired at `target`.
    pub(crate) fn new_for_user_input<T: EventInterface>(target: &NodeCell, r#type: UserInputEventType) -> Self {
        Self::new_for_user_input_at::<T>(target, r#type, unsafe_shared_current_time())
    }

    fn user_input_data(target: &NodeCell, r#type: UserInputEventType) -> UIEventData {
        use UserInputEventType as Type;
        let type_name = match r#type {
            Type::Keydown => ak::fly_string_raw!("keydown"),
            Type::Keypress => ak::fly_string_raw!("keypress"),
            Type::Keyup => ak::fly_string_raw!("keyup"),
            Type::TextInput => ak::fly_string_raw!("textInput"),
            Type::BeforeInput => ak::fly_string_raw!("beforeinput"),
            Type::Input => ak::fly_string_raw!("input"),
            Type::CompositionStart => ak::fly_string_raw!("compositionstart"),
            Type::CompositionUpdate => ak::fly_string_raw!("compositionupdate"),
            Type::CompositionEnd => ak::fly_string_raw!("compositionend"),
        };
        let view = match r#type {
            Type::TextInput | Type::CompositionStart | Type::CompositionUpdate | Type::CompositionEnd => {
                document_of(Vm::of_this_thread(), target)
                    .navigable()
                    .expect("the document of a target of user input has a navigable")
                    .active_window_proxy()
            }
            _ => core::ptr::null_mut(),
        };
        UIEventData {
            r#type: type_name,
            view,
            detail: 0,
            bubbles: true,
            // https://w3c.github.io/uievents/#event-type-compositionstart
            //   Bubbles: Yes, Cancelable: Yes
            // https://w3c.github.io/uievents/#event-type-compositionupdate
            //   Bubbles: Yes, Cancelable: No
            // https://w3c.github.io/uievents/#event-type-compositionend
            //   Bubbles: Yes, Cancelable: No
            cancelable: !matches!(r#type, Type::Input | Type::CompositionUpdate | Type::CompositionEnd),
            // INTEROP: Other browsers also mark composition events as composed. So, they cross shadow boundaries, like
            //          the keyboard events they accompany.
            composed: true,
        }
    }

    pub(super) fn new_for_user_input_at<T: EventInterface>(
        target: &NodeCell,
        r#type: UserInputEventType,
        unsafe_creation_time: f64,
    ) -> Self {
        let data = Self::user_input_data(target, r#type);
        // SAFETY: The type is a constant, and the view is null or live.
        unsafe { Self::from_data_at::<T>(EventKind::Other, &data, unsafe_creation_time) }
    }

    fn from_event(event: Event, detail: i32) -> Self {
        Self {
            event,
            detail: Cell::new(detail),
            which: Cell::new(0),
            view: ForeignCellSlot::empty(),
        }
    }

    pub(crate) fn create_for_create_event(vm: &Vm) -> Ref<Self> {
        allocate(vm, |_| Self::new_for_create_event::<Self>(EventKind::Other))
    }

    /// https://dom.spec.whatwg.org/#concept-event-constructor
    pub(crate) fn construct(
        _: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: UIEventInit,
    ) -> WebIdlResult<Self> {
        // 1. Let event be the result of running the inner event creation steps with this interface, null, now, and
        //    eventInitDict.
        // 2. Initialize event’s type attribute to type.
        // 3. Return event.
        Ok(Self::new::<Self>(&r#type, &event_init_dict))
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
