/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! InputEvent, https://w3c.github.io/uievents/#inputevent
//!
//! An InputEvent owns the UIEvent of the C++ code that it is, a Bindings::RustUIEvent. C++ creates the input events
//! that it fires with create_input_event_from_platform_event() of UIEvents/InputEvent.h, which calls into this module.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{MarkedVec, Trace, Vm};

use super::ui_event::UIEventInit;
use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::dom_node::wrap_wrappable;
use crate::bindings::event_target::{CppEvent, UIEventKind};
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate};
use crate::bindings::lent_string::LentUtf16FlyString;
use crate::bindings::world::BrandedCallContext;
use crate::html::data_transfer::DataTransfer;

unsafe extern "C" {
    fn web_ui_events_input_event_of_event(event: *mut c_void) -> *mut c_void;
}

/// The dictionary InputEventInit of UIEvents/InputEvent.idl.
pub(crate) struct InputEventInit<'vm> {
    pub(crate) parent: UIEventInit,
    pub(crate) data: Option<Utf16String>,
    pub(crate) data_transfer: Option<Ref<DataTransfer>>,
    pub(crate) input_type: Utf16String,
    pub(crate) is_composing: bool,
    pub(crate) target_ranges: MarkedVec<'vm, CppInterface>,
}

// https://w3c.github.io/uievents/#inputevent
#[derive(Trace)]
pub(crate) struct InputEvent {
    event: CppEvent,
    data: Option<Utf16String>,
    #[gc(untraced)]
    is_composing: bool,
    input_type: Utf16FlyString,
    data_transfer: Option<Ref<DataTransfer>>,
    // NB: The StaticRange objects.
    target_ranges: Vec<CppCell>,
}

impl Wrappable for InputEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event.as_cpp_parent()
    }
}

impl InputEvent {
    /// Makes the object of `event`, a RustUIEvent, an InputEvent.
    fn create(
        vm: &Vm,
        event: CppEvent,
        data: Option<Utf16String>,
        is_composing: bool,
        input_type: Utf16FlyString,
        data_transfer: Option<Ref<DataTransfer>>,
        target_ranges: impl Iterator<Item = CppCell>,
    ) -> Ref<Self> {
        let object = allocate(vm, |_| Self {
            event,
            data,
            is_composing,
            input_type,
            data_transfer,
            target_ranges: target_ranges.collect(),
        });
        // SAFETY: The event is the RustUIEvent of the object, whose which attribute is the one of UIEvent.
        unsafe { object.event.set_ui_event_owner(object, None) };
        object
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: InputEventInit<'_>,
    ) -> WebIdlResult<Ref<Self>> {
        let ui = &event_init_dict.parent;
        let event = CppEvent::create_ui_event_for_owner(
            cx.realm(),
            &r#type,
            ui.parent.bubbles,
            ui.parent.cancelable,
            ui.parent.composed,
            ui.view,
            ui.detail,
            UIEventKind::UIEvent,
        );
        let target_ranges = event_init_dict.target_ranges.values();
        Ok(Self::create(
            cx.vm(),
            event,
            event_init_dict.data,
            event_init_dict.is_composing,
            Utf16FlyString::from_utf16_string(&event_init_dict.input_type),
            event_init_dict.data_transfer,
            target_ranges.iter().map(|range| range.cell()),
        ))
    }

    pub(crate) fn event(&self) -> &CppEvent {
        &self.event
    }

    /// The InputEvent that owns the event, if it is the UIEvent of one.
    pub(crate) fn of_event(event: &CppEvent) -> Option<Ref<Self>> {
        // SAFETY: The event is live.
        let owner = unsafe { web_ui_events_input_event_of_event(event.as_ptr()) };
        if owner.is_null() {
            return None;
        }
        // SAFETY: LibWeb returns the live InputEvent that owns the event.
        Some(unsafe { InterfaceCell::from_raw(owner) }.object::<Self>())
    }

    /// https://w3c.github.io/uievents/#dom-inputevent-iscomposing
    pub(crate) fn is_composing_value(&self) -> bool {
        self.is_composing
    }

    // https://w3c.github.io/uievents/#dom-inputevent-data
    pub(crate) fn data(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
        Ok(self.data.clone())
    }

    // https://w3c.github.io/uievents/#dom-inputevent-iscomposing
    pub(crate) fn is_composing(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.is_composing)
    }

    // https://w3c.github.io/uievents/#dom-inputevent-inputtype
    pub(crate) fn input_type(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(Utf16String::from(&self.input_type))
    }

    pub(crate) fn data_transfer(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<DataTransfer>>> {
        Ok(self.data_transfer)
    }

    // https://w3c.github.io/input-events/#dom-inputevent-gettargetranges
    pub(crate) fn get_target_ranges<'vm>(
        &self,
        cx: &BrandedCallContext<'vm>,
    ) -> WebIdlResult<MarkedVec<'vm, CppInterface>> {
        // getTargetRanges() returns an array of StaticRanges representing the content that the event will modify if it
        // is not canceled. The returned StaticRanges MUST cover only the code points that the browser would normally
        // replace, even if they are only part of a grapheme cluster.
        let ranges = MarkedVec::with_capacity(cx.vm(), self.target_ranges.len());
        for range in &self.target_ranges {
            let Some(range) = NonNull::new(range.as_ptr()) else {
                continue;
            };
            // SAFETY: The InputEvent keeps the StaticRange alive, which is a Bindings::GCAllocatedWrappable.
            ranges.push(unsafe { CppInterface::from_wrapper(wrap_wrappable(cx, range)) });
        }
        Ok(ranges)
    }
}

/// Makes the RustUIEvent an InputEvent with the state, whose data C++ hands over if it has data, and whose target
/// ranges, StaticRange objects, C++ lends.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_ui_events_initialize_input_event(
    event: &LentCppCell<cpp_class::Event>,
    has_data: bool,
    data: Utf16String,
    is_composing: bool,
    input_type: LentUtf16FlyString<'_>,
    target_ranges: ak::Span<'_, NonNull<c_void>>,
) {
    let vm = event.vm();
    InputEvent::create(
        vm,
        CppEvent::from_lent(event),
        has_data.then_some(data),
        is_composing,
        input_type.to_utf16_fly_string(),
        None,
        target_ranges.as_slice().iter().map(|range| {
            // SAFETY: C++ lends live StaticRange objects.
            unsafe { CppCell::from_raw(range.as_ptr()) }
        }),
    );
}
