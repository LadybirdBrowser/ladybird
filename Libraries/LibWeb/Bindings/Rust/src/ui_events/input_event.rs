/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! InputEvent, https://w3c.github.io/uievents/#inputevent

use core::ffi::c_void;
use core::mem::offset_of;
use core::ptr::NonNull;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{MarkedVec, Trace, Vm};

use super::ui_event::{UIEvent, UIEventData, UIEventInit};
use crate::bindings::WebIdlResult;
use libweb_rust::dom::bindings::{InputType, OnMainThreadByContract, PlatformInputEvent, UserInputEventType};
use libweb_rust::dom::direct_getters::Field;
use libweb_rust::dom::event::EventKind;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_ref::NodeRef;

use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate, cell_from_abi, cell_into_abi};
use crate::bindings::lent_string::LentUtf16FlyString;
use crate::bindings::world::BrandedCallContext;
use crate::dom::static_range::StaticRange;
use crate::html::data_transfer::DataTransfer;

/// The dictionary InputEventInit of UIEvents/InputEvent.idl.
pub(crate) struct InputEventInit<'vm> {
    pub(crate) parent: UIEventInit,
    pub(crate) data: Option<Utf16String>,
    pub(crate) data_transfer: Option<Ref<DataTransfer>>,
    pub(crate) input_type: Utf16String,
    pub(crate) is_composing: bool,
    pub(crate) target_ranges: MarkedVec<'vm, Ref<StaticRange>>,
}

// https://w3c.github.io/uievents/#inputevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct InputEvent {
    ui_event: UIEvent,
    data: Option<Utf16String>,
    #[gc(untraced)]
    is_composing: bool,
    input_type: Utf16FlyString,
    data_transfer: Option<Ref<DataTransfer>>,
    target_ranges: Vec<Ref<StaticRange>>,
}

impl Inherits<UIEvent> for InputEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, ui_event) == 0;

    fn parent(&self) -> &UIEvent {
        &self.ui_event
    }
}

impl Wrappable for InputEvent {}

impl InputEvent {
    pub(crate) const IS_COMPOSING_GETTER: Field = Field::flag(offset_of!(Self, is_composing), 1);

    fn create(
        vm: &Vm,
        ui_event: UIEvent,
        data: Option<Utf16String>,
        is_composing: bool,
        input_type: Utf16FlyString,
        data_transfer: Option<Ref<DataTransfer>>,
        target_ranges: impl Iterator<Item = Ref<StaticRange>>,
    ) -> Ref<Self> {
        allocate(vm, |_| Self {
            ui_event,
            data,
            is_composing,
            input_type,
            data_transfer,
            target_ranges: target_ranges.collect(),
        })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: InputEventInit<'_>,
    ) -> WebIdlResult<Ref<Self>> {
        let ui_event = UIEvent::new::<Self>(cx.realm(), &r#type, &event_init_dict.parent);
        let target_ranges = event_init_dict.target_ranges.values();
        Ok(Self::create(
            cx.vm(),
            ui_event,
            event_init_dict.data,
            event_init_dict.is_composing,
            Utf16FlyString::from_utf16_string(&event_init_dict.input_type),
            event_init_dict.data_transfer,
            target_ranges.iter().copied(),
        ))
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
    ) -> WebIdlResult<MarkedVec<'vm, Ref<StaticRange>>> {
        // getTargetRanges() returns an array of StaticRanges representing the content that the event will modify if it
        // is not canceled. The returned StaticRanges MUST cover only the code points that the browser would normally
        // replace, even if they are only part of a grapheme cluster.
        let ranges = MarkedVec::with_capacity(cx.vm(), self.target_ranges.len());
        ranges.extend_from_slice(&self.target_ranges);
        Ok(ranges)
    }
}

/// C++ hands over the data, and lends the target ranges, which are StaticRange objects.
///
/// # Safety
///
/// The type and the view of `event` must be live.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_ui_events_create_input_event(
    event: &UIEventData,
    has_data: bool,
    data: Utf16String,
    is_composing: bool,
    input_type: LentUtf16FlyString<'_>,
    target_ranges: ak::Span<'_, NonNull<c_void>>,
) -> *mut c_void {
    cell_into_abi(InputEvent::create(
        Vm::of_this_thread(),
        // SAFETY: Guaranteed by the caller.
        unsafe { UIEvent::from_data::<InputEvent>(EventKind::Other, event) },
        has_data.then_some(data),
        is_composing,
        input_type.to_utf16_fly_string(),
        None,
        target_ranges.as_slice().iter().map(|range| {
            // SAFETY: C++ lends live StaticRange objects.
            unsafe { cell_from_abi(range.as_ptr()) }
        }),
    ))
}

/// Creates the trusted input event of a user edit of `target`, a form control, whose inputType attribute is the
/// interned string whose raw word is `input_type`, and whose data attribute is the string whose raw word is `data`,
/// where `has_data`, and null otherwise, which the dispatch in libweb_rust calls through its event hooks.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_dom_create_input_event(
    target: &NodeCell,
    input_type: usize,
    has_data: bool,
    data: usize,
) -> NonNull<c_void> {
    let (ui_event, user_input) =
        UIEvent::new_for_user_input::<InputEvent>(target, UserInputEventType::Input, InputType::InsertText, false);
    let data = has_data.then(|| {
        // SAFETY: libweb_rust keeps the data alive for the call.
        unsafe { Utf16String::from_raw_borrowed(data) }
    });
    // SAFETY: libweb_rust keeps the interned string alive for the call.
    let input_type = unsafe { Utf16FlyString::from_raw_borrowed(input_type) };
    InputEvent::create(
        Vm::of_this_thread(),
        ui_event,
        data,
        // https://w3c.github.io/uievents/#dom-inputevent-iscomposing
        user_input.is_input_method_composing,
        input_type,
        None,
        core::iter::empty(),
    )
    .as_non_null()
    .cast()
}

/// Creates the trusted beforeinput event of user input `platform_event` that is to be fired at `target`, and sets the
/// raw word of the interned name of its input type in it, which the dispatch in libweb_rust calls through its event
/// hooks.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_dom_create_beforeinput_event(
    target: &NodeCell,
    platform_event: &mut PlatformInputEvent,
) -> NonNull<c_void> {
    let target_range = &platform_event.target_range;
    let target_range = match (
        Option::<NodeRef>::from(target_range.start_container),
        Option::<NodeRef>::from(target_range.end_container),
    ) {
        (Some(start_container), Some(end_container)) => Some(StaticRange::create(
            Vm::of_this_thread(),
            // SAFETY: libweb_rust dispatches events on the main thread.
            unsafe { OnMainThreadByContract::new() },
            (start_container.cell(), target_range.start_offset),
            (end_container.cell(), target_range.end_offset),
        )),
        _ => None,
    };
    let (ui_event, user_input) = UIEvent::new_for_user_input::<InputEvent>(
        target,
        UserInputEventType::BeforeInput,
        platform_event.input_type,
        false,
    );
    platform_event.input_type_name = user_input.input_type_name;
    let data = platform_event.has_data.then(|| {
        // SAFETY: libweb_rust keeps the data alive for the call.
        unsafe { Utf16String::from_raw_borrowed(platform_event.data) }
    });
    // SAFETY: The name of an input type lives as long as the process.
    let input_type = unsafe { Utf16FlyString::from_raw_borrowed(user_input.input_type_name) };
    InputEvent::create(
        Vm::of_this_thread(),
        ui_event,
        data,
        false,
        input_type,
        None,
        target_range.into_iter(),
    )
    .as_non_null()
    .cast()
}
