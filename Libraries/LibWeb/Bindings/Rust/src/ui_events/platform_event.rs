/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The mouse, pointer, wheel and touch events that the user agent creates, from what the platform tells of its pointing
//! devices, or from the options of an event that no device stands behind.

use core::f64::consts::PI;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::{Utf16FlyString, fly_string, fly_string_raw};
use libcompositing_rust::css_pixels::FfiCssPixelPoint;
use libjs_rust::api::{MarkedVec, Vm};
use libweb_rust::dom::bindings::{self as dom_bindings, EventTargetCell};
use libweb_rust::dom::event::EventKind;
use libweb_rust::dom::node::NodeCell;

use super::mouse_event::{MODIFIER_ALT, MODIFIER_CTRL, MODIFIER_META, MODIFIER_SHIFT, MouseEvent, MouseEventData};
use super::pointer_event::{MOUSE_POINTER_ID, PointerEvent, PointerEventData};
use super::touch::{Touch, TouchData};
use super::touch_event::{TouchEvent, TouchEventModifiers};
use super::ui_event::{UIEvent, UIEventData};
use super::wheel_event::WheelEvent;
use crate::bindings::event_target::{
    CppEventTarget, current_high_resolution_time_of_node_document, web_bindings_dispatch_event,
};
use crate::bindings::interface::{InterfaceCell, Ref, allocate, cell_from_abi, cell_into_abi};
use crate::bindings::lent_string::LentUtf16FlyString;
use crate::bindings::world::on_main_thread;
use crate::dom::event::EventInterface;

/// The UIEvents::KeyModifier flags of PlatformPointerInput::modifiers.
const KEY_MODIFIER_ALT: u32 = 1 << 0;
const KEY_MODIFIER_CTRL: u32 = 1 << 1;
const KEY_MODIFIER_SHIFT: u32 = 1 << 2;
const KEY_MODIFIER_SUPER: u32 = 1 << 3;

/// UIEvents::MouseButton::Primary.
const PRIMARY_BUTTON: u32 = 1;

/// https://w3c.github.io/pointerevents/#dom-pointerevent-pressure
/// For hardware and platforms that do not support pressure, the value MUST be 0.5 when in the active buttons state and 0
/// otherwise.
const ACTIVE_PRESSURE_DEFAULT_IN_ACTIVE_BUTTON_STATE: f32 = 0.5;

/// What the platform tells of a pointing device as an event of it is created, with the coordinates of the event. Laid
/// out as UIEvents::PlatformPointerInput.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct PlatformPointerInput {
    screen: FfiCssPixelPoint,
    page: FfiCssPixelPoint,
    client: FfiCssPixelPoint,
    offset: FfiCssPixelPoint,
    movement: FfiCssPixelPoint,
    /// A UIEvents::MouseButton.
    button: u32,
    /// UIEvents::MouseButton flags.
    buttons: u32,
    /// UIEvents::KeyModifier flags.
    modifiers: u32,
    detail: i32,
}

impl PlatformPointerInput {
    /// The state of a mouse event with `button` as the value of its button attribute.
    fn mouse_event_data_with_button(&self, button: i16) -> MouseEventData {
        let modifiers = [
            (KEY_MODIFIER_CTRL, MODIFIER_CTRL),
            (KEY_MODIFIER_SHIFT, MODIFIER_SHIFT),
            (KEY_MODIFIER_ALT, MODIFIER_ALT),
            (KEY_MODIFIER_SUPER, MODIFIER_META),
        ]
        .iter()
        .filter(|(key_modifier, _)| self.modifiers & key_modifier != 0)
        .fold(0, |modifiers, (_, modifier)| modifiers | modifier);
        MouseEventData {
            screen_x: self.screen.x.to_double(),
            screen_y: self.screen.y.to_double(),
            page_x: self.page.x.to_double(),
            page_y: self.page.y.to_double(),
            client_x: self.client.x.to_double(),
            client_y: self.client.y.to_double(),
            offset_x: self.offset.x.to_double(),
            offset_y: self.offset.y.to_double(),
            movement_x: self.movement.x.to_double(),
            movement_y: self.movement.y.to_double(),
            button,
            buttons: self.buttons as u16,
            modifiers,
            created_in_isolated_world: false,
        }
    }

    /// The state of a wheel or drag event.
    // NB: Their button is the UIEvents::MouseButton, not the value that stands for it in other events.
    pub(crate) fn mouse_event_data_with_platform_button(&self) -> MouseEventData {
        self.mouse_event_data_with_button(self.button as i16)
    }

    /// The state of a mouse or pointer event.
    fn mouse_event_data(&self) -> MouseEventData {
        self.mouse_event_data_with_button(button_code(self.button))
    }

    pub(crate) fn client_position(&self) -> (f64, f64) {
        (self.client.x.to_double(), self.client.y.to_double())
    }

    /// The UIEvent of an event of the user agent, which bubbles and is composed.
    ///
    /// # Safety
    ///
    /// The interned string of the type must be live, and the view null or live.
    unsafe fn ui_event<T: EventInterface>(
        &self,
        kind: EventKind,
        view: *mut c_void,
        r#type: usize,
        cancelable: bool,
        time_stamp: f64,
    ) -> UIEvent {
        // SAFETY: Guaranteed by the caller.
        unsafe { UIEvent::from_data::<T>(kind, &self.ui_event_data(view, r#type, cancelable, time_stamp)) }
    }

    fn ui_event_data(&self, view: *mut c_void, r#type: usize, cancelable: bool, time_stamp: f64) -> UIEventData {
        UIEventData {
            r#type,
            time_stamp,
            view,
            detail: self.detail,
            bubbles: true,
            cancelable,
            composed: true,
        }
    }
}

/// The time stamp of an event created for `node` now.
fn time_stamp_for(node: &NodeCell) -> f64 {
    // SAFETY: The node is live.
    unsafe { current_high_resolution_time_of_node_document(core::ptr::from_ref(node).cast_mut().cast()) }
}

/// The value of the button attribute that stands for a UIEvents::MouseButton.
/// https://w3c.github.io/pointerevents/#the-button-property
fn button_code(button: u32) -> i16 {
    match button {
        0 => -1,
        PRIMARY_BUTTON => 0,
        4 => 1,
        2 => 2,
        8 => 3,
        16 => 4,
        _ => unreachable!("an event is of one button"),
    }
}

/// Laid out as Web::PointerType.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(dead_code, reason = "C++ constructs the variants")]
enum PointerType {
    Mouse,
    Pen,
    Touch,
}

/// What the platform tells of a pointer other than the mouse. Laid out as Web::PointerProperties.
#[repr(C)]
pub(crate) struct PointerProperties {
    pointer_id: i32,
    pointer_type: PointerType,
    width: f64,
    height: f64,
    pressure: f64,
    tangential_pressure: f64,
    tilt_x: i32,
    tilt_y: i32,
    twist: i32,
    altitude_angle: f64,
    azimuth_angle: f64,
}

/// The state of the events that no pointer is behind, with the default values of the attributes.
const DEFAULT_POINTER_EVENT_DATA: PointerEventData = PointerEventData {
    width: 1.0,
    height: 1.0,
    altitude_angle: PI / 2.0,
    azimuth_angle: 0.0,
    pointer_id: MOUSE_POINTER_ID,
    pressure: 0.0,
    tangential_pressure: 0.0,
    tilt_x: 0,
    tilt_y: 0,
    twist: 0,
    persistent_device_id: 0,
    is_primary: false,
};

/// The options of a mouse event that C++ describes. Laid out as UIEvents::MouseEventOptions.
#[repr(C)]
pub(crate) struct MouseEventOptions {
    bubbles: bool,
    cancelable: bool,
    composed: bool,
    /// An HTML::WindowProxy, or null.
    view: *mut c_void,
    detail: i32,
    ctrl_key: bool,
    shift_key: bool,
    alt_key: bool,
    meta_key: bool,
    screen_x: f64,
    screen_y: f64,
    client_x: f64,
    client_y: f64,
    movement_x: f64,
    movement_y: f64,
    button: i16,
    buttons: u16,
    /// A DOM::EventTarget, or null.
    related_target: *const EventTargetCell,
}

impl MouseEventOptions {
    /// The MouseEvent the options describe.
    ///
    /// # Safety
    ///
    /// The interned string of the type must be live, and the view null or live.
    unsafe fn mouse_event<T: EventInterface>(
        &self,
        kind: EventKind,
        r#type: usize,
        page: (f64, f64),
        offset: (f64, f64),
        time_stamp: f64,
    ) -> MouseEvent {
        let event = UIEventData {
            r#type,
            time_stamp,
            view: self.view,
            detail: self.detail,
            bubbles: self.bubbles,
            cancelable: self.cancelable,
            composed: self.composed,
        };
        let modifiers = [
            (self.ctrl_key, MODIFIER_CTRL),
            (self.shift_key, MODIFIER_SHIFT),
            (self.alt_key, MODIFIER_ALT),
            (self.meta_key, MODIFIER_META),
        ]
        .iter()
        .filter(|(set, _)| *set)
        .fold(0, |modifiers, (_, modifier)| modifiers | modifier);
        let data = MouseEventData {
            screen_x: self.screen_x,
            screen_y: self.screen_y,
            page_x: page.0,
            page_y: page.1,
            client_x: self.client_x,
            client_y: self.client_y,
            offset_x: offset.0,
            offset_y: offset.1,
            movement_x: self.movement_x,
            movement_y: self.movement_y,
            button: self.button,
            buttons: self.buttons,
            modifiers,
            created_in_isolated_world: false,
        };
        // SAFETY: Guaranteed by the caller.
        MouseEvent::new(unsafe { UIEvent::from_data::<T>(kind, &event) }, data)
    }

    fn related_target(&self) -> Option<&EventTargetCell> {
        // SAFETY: The related target is null or live, and C++ holds it for the call.
        unsafe { self.related_target.as_ref() }
    }
}

/// The options of a pointer event that C++ describes. Laid out as UIEvents::PointerEventOptions.
#[repr(C)]
pub(crate) struct PointerEventOptions<'a> {
    mouse: MouseEventOptions,
    pointer_id: i32,
    pressure: f32,
    pointer_type: LentUtf16FlyString<'a>,
    is_primary: bool,
}

/// # Safety
///
/// The view and the related target of the options must be null or live.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_ui_events_create_mouse_event(
    r#type: LentUtf16FlyString<'_>,
    options: &MouseEventOptions,
    page_x: f64,
    page_y: f64,
    offset_x: f64,
    offset_y: f64,
    time_stamp: f64,
) -> *mut c_void {
    // SAFETY: Guaranteed by the caller.
    let mouse_event = unsafe {
        options.mouse_event::<MouseEvent>(
            EventKind::MouseEvent,
            r#type.raw_identity(),
            (page_x, page_y),
            (offset_x, offset_y),
            time_stamp,
        )
    };
    let object = allocate(Vm::of_this_thread(), |_| mouse_event);
    object.event().set_related_target(options.related_target());
    cell_into_abi(object)
}

/// # Safety
///
/// The view and the related target of the options must be null or live.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_ui_events_create_pointer_event(
    r#type: LentUtf16FlyString<'_>,
    options: &PointerEventOptions<'_>,
    page_x: f64,
    page_y: f64,
    offset_x: f64,
    offset_y: f64,
    time_stamp: f64,
) -> *mut c_void {
    // SAFETY: Guaranteed by the caller.
    let mouse_event = unsafe {
        options.mouse.mouse_event::<PointerEvent>(
            EventKind::PointerEvent,
            r#type.raw_identity(),
            (page_x, page_y),
            (offset_x, offset_y),
            time_stamp,
        )
    };
    let data = PointerEventData {
        pointer_id: options.pointer_id,
        pressure: options.pressure,
        is_primary: options.is_primary,
        ..DEFAULT_POINTER_EVENT_DATA
    };
    let pointer_type = options.pointer_type.to_utf16_fly_string();
    let object = PointerEvent::create(Vm::of_this_thread(), mouse_event, data, pointer_type, &[], &[]);
    object.event().set_related_target(options.mouse.related_target());
    cell_into_abi(object)
}

/// A mouse event from the platform, which bubbles, is cancelable and is composed.
///
/// # Safety
///
/// The view must be null or live.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_ui_events_create_platform_mouse_event(
    view: *mut c_void,
    r#type: LentUtf16FlyString<'_>,
    input: &PlatformPointerInput,
    time_stamp: f64,
) -> *mut c_void {
    // SAFETY: Guaranteed by the caller.
    unsafe { create_platform_mouse_event(view, r#type.raw_identity(), input, time_stamp) }
}

/// # Safety
///
/// The interned string of the type must be live, and the view null or live.
unsafe fn create_platform_mouse_event(
    view: *mut c_void,
    r#type: usize,
    input: &PlatformPointerInput,
    time_stamp: f64,
) -> *mut c_void {
    // SAFETY: Guaranteed by the caller.
    let ui_event = unsafe { input.ui_event::<MouseEvent>(EventKind::MouseEvent, view, r#type, true, time_stamp) };
    cell_into_abi(allocate(Vm::of_this_thread(), |_| {
        MouseEvent::new(ui_event, input.mouse_event_data())
    }))
}

/// The state of a pointer event of the mouse other than its MouseEvent.
fn pointer_event_data_of_mouse(r#type: usize, input: &PlatformPointerInput) -> PointerEventData {
    // https://w3c.github.io/pointerevents/#click
    // For these events, all PointerEvent specific attributes (defined in this spec) other than pointerId and
    // pointerType MUST have their default values.
    if matches!(
        r#type,
        fly_string_raw!("click") | fly_string_raw!("auxclick") | fly_string_raw!("contextmenu")
    ) {
        return DEFAULT_POINTER_EVENT_DATA;
    }
    let is_active = r#type != fly_string_raw!("pointerup") && input.buttons != 0;
    PointerEventData {
        pressure: if is_active {
            ACTIVE_PRESSURE_DEFAULT_IN_ACTIVE_BUTTON_STATE
        } else {
            0.0
        },
        is_primary: true,
        ..DEFAULT_POINTER_EVENT_DATA
    }
}

/// A pointer event from the platform, which bubbles, is cancelable and is composed: one of the mouse, or one of
/// the pointer that `properties` tell of.
///
/// # Safety
///
/// The view must be null or live.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_ui_events_create_platform_pointer_event(
    view: *mut c_void,
    r#type: LentUtf16FlyString<'_>,
    input: &PlatformPointerInput,
    properties: Option<&PointerProperties>,
    is_primary: bool,
    time_stamp: f64,
) -> *mut c_void {
    let (data, pointer_type) = match properties {
        None => (
            pointer_event_data_of_mouse(r#type.raw_identity(), input),
            fly_string!("mouse"),
        ),
        Some(properties) => (
            PointerEventData {
                width: properties.width,
                height: properties.height,
                altitude_angle: properties.altitude_angle,
                azimuth_angle: properties.azimuth_angle,
                pointer_id: properties.pointer_id,
                pressure: properties.pressure as f32,
                tangential_pressure: properties.tangential_pressure as f32,
                tilt_x: properties.tilt_x,
                tilt_y: properties.tilt_y,
                twist: properties.twist,
                persistent_device_id: 0,
                is_primary,
            },
            match properties.pointer_type {
                PointerType::Touch => fly_string!("touch"),
                PointerType::Mouse | PointerType::Pen => fly_string!("pen"),
            },
        ),
    };
    // SAFETY: Guaranteed by the caller.
    unsafe { create_platform_pointer_event(view, r#type.raw_identity(), input, data, pointer_type, time_stamp) }
}

/// # Safety
///
/// The interned string of the type must be live, and the view null or live.
unsafe fn create_platform_pointer_event(
    view: *mut c_void,
    r#type: usize,
    input: &PlatformPointerInput,
    data: PointerEventData,
    pointer_type: Utf16FlyString,
    time_stamp: f64,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let event = input.ui_event_data(view, r#type, true, time_stamp);
    let create = |event: &UIEventData, coalesced_events: &[Ref<PointerEvent>]| {
        // SAFETY: Guaranteed by the caller.
        let ui_event = unsafe { UIEvent::from_data::<PointerEvent>(EventKind::PointerEvent, event) };
        let mouse_event = MouseEvent::new(ui_event, input.mouse_event_data());
        PointerEvent::create(vm, mouse_event, data, pointer_type.clone(), coalesced_events, &[])
    };
    // https://w3c.github.io/pointerevents/#coalesced-events
    // For trusted pointermove and pointerrawupdate events, the list is a sequence of all PointerEvents that were
    // coalesced into this event. [...] As a result, the coalesced events lists for these events always contain at
    // least one event. For all other trusted event types, it is an empty list.
    // NB: We do not coalesce platform events, so the only coalesced event is a copy of the dispatched event itself.
    let coalesced_event = matches!(
        r#type,
        fly_string_raw!("pointermove") | fly_string_raw!("pointerrawupdate")
    )
    .then(|| create(&event.without_default_flags(), &[]));
    cell_into_abi(create(&event, coalesced_event.as_slice()))
}

/// A wheel event from the platform, which bubbles and is composed. The deltas are in pixels.
///
/// # Safety
///
/// The view must be null or live.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments, reason = "the attributes of the event")]
pub(crate) unsafe extern "C" fn web_ui_events_create_platform_wheel_event(
    view: *mut c_void,
    r#type: LentUtf16FlyString<'_>,
    input: &PlatformPointerInput,
    delta_x: f64,
    delta_y: f64,
    wheel_tick_120ths_x: f64,
    wheel_tick_120ths_y: f64,
    cancelable: bool,
    time_stamp: f64,
) -> *mut c_void {
    // SAFETY: Guaranteed by the caller.
    let ui_event = unsafe {
        input.ui_event::<WheelEvent>(
            EventKind::MouseEvent,
            view,
            r#type.raw_identity(),
            cancelable,
            time_stamp,
        )
    };
    cell_into_abi(WheelEvent::create_for_pixel_deltas(
        Vm::of_this_thread(),
        MouseEvent::new(ui_event, input.mouse_event_data_with_platform_button()),
        (delta_x, delta_y),
        (wheel_tick_120ths_x, wheel_tick_120ths_y),
    ))
}

/// Fires the events of a click of the mouse at `node`. Answers whether the click may run its activation behavior.
///
/// # Safety
///
/// The node must be live, and the view null or live. Runs script.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_ui_events_fire_click_events(
    node: &NodeCell,
    view: *mut c_void,
    input: &PlatformPointerInput,
) -> bool {
    let target = core::ptr::from_ref(node).cast_mut().cast();
    let fire = |r#type: usize| {
        let data = pointer_event_data_of_mouse(r#type, input);
        // SAFETY: The strings of the types are static, and the caller guarantees the rest. The conservative scan finds
        //         the node on its stack.
        unsafe {
            let event =
                create_platform_pointer_event(view, r#type, input, data, fly_string!("mouse"), time_stamp_for(node));
            web_bindings_dispatch_event(target, event)
        }
    };
    if input.button != PRIMARY_BUTTON {
        // https://w3c.github.io/pointerevents/#auxclick
        return fire(fly_string_raw!("auxclick"));
    }

    // https://w3c.github.io/pointerevents/#click
    let run_activation_behavior = fire(fly_string_raw!("click"));

    // https://w3c.github.io/uievents/#event-type-dblclick
    // This event type MUST be dispatched after the event type click if a click and
    // double click occur simultaneously, and after the event type mouseup otherwise.
    if input.detail == 2 {
        // SAFETY: As above.
        unsafe {
            let event = create_platform_mouse_event(view, fly_string_raw!("dblclick"), input, time_stamp_for(node));
            web_bindings_dispatch_event(target, event);
        }
    }
    run_activation_behavior
}

/// The Touch of a contact at `target`, for a touch event of the type. `previous` is the contact's latest Touch, if any.
///
/// # Safety
///
/// The target and the previous Touch must be live.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_ui_events_create_platform_touch(
    target: &NodeCell,
    r#type: LentUtf16FlyString<'_>,
    input: &PlatformPointerInput,
    properties: &PointerProperties,
    previous: Option<&InterfaceCell>,
) -> *mut c_void {
    let mouse = input.mouse_event_data();
    let mut data = TouchData {
        identifier: properties.pointer_id,
        screen_x: mouse.screen_x,
        screen_y: mouse.screen_y,
        client_x: mouse.client_x,
        client_y: mouse.client_y,
        page_x: mouse.page_x,
        page_y: mouse.page_y,
        radius_x: (properties.width / 2.0) as f32,
        radius_y: (properties.height / 2.0) as f32,
        rotation_angle: 0.0,
        force: properties.pressure as f32,
    };
    // NB: A canceled contact stays where its last event told it was.
    if r#type.raw_identity() == fly_string_raw!("touchcancel")
        && let Some(previous) = previous
    {
        let previous = previous.implementation::<Touch>().data();
        data = TouchData {
            identifier: data.identifier,
            radius_x: data.radius_x,
            radius_y: data.radius_y,
            rotation_angle: data.rotation_angle,
            force: data.force,
            ..previous
        };
    }
    // SAFETY: The target is live.
    let target = unsafe { CppEventTarget::from_raw(core::ptr::from_ref(target).cast_mut().cast()) };
    cell_into_abi(Touch::create(Vm::of_this_thread(), target, data))
}

/// Fires a touch event from the platform at `target`, for the contact whose Touch is `changed_touch`. `touches` are those
/// of all contacts on the surface. Answers whether the event was not canceled.
/// https://w3c.github.io/touch-events/#touchevent-interface
///
/// # Safety
///
/// The target and the Touch objects must be live, and the view null or live. Runs script.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_ui_events_fire_touch_event(
    target: &NodeCell,
    view: *mut c_void,
    r#type: LentUtf16FlyString<'_>,
    input: &PlatformPointerInput,
    touches: ak::Span<'_, NonNull<c_void>>,
    changed_touch: NonNull<c_void>,
) -> bool {
    let vm = Vm::of_this_thread();
    let target_cell: *mut c_void = core::ptr::from_ref(target).cast_mut().cast();
    // SAFETY: C++ lends live Touch objects.
    let touch = |cell: NonNull<c_void>| unsafe { cell_from_abi::<Touch>(cell.as_ptr()) };
    let all_touches = MarkedVec::with_capacity(vm, touches.as_slice().len());
    let target_touches = MarkedVec::new(vm);
    for touch in touches.as_slice().iter().copied().map(touch) {
        all_touches.push(touch);
        if touch.target_cell().as_ptr() == target_cell {
            target_touches.push(touch);
        }
    }

    // SAFETY: Guaranteed by the caller.
    let ui_event = unsafe {
        let cancelable = r#type.raw_identity() != fly_string_raw!("touchcancel");
        input.ui_event::<TouchEvent>(
            EventKind::Other,
            view,
            r#type.raw_identity(),
            cancelable,
            time_stamp_for(target),
        )
    };
    let has_modifier = |modifier| input.modifiers & modifier != 0;
    let event = TouchEvent::create(
        vm,
        ui_event,
        &all_touches.values(),
        &target_touches.values(),
        &[touch(changed_touch)],
        TouchEventModifiers {
            alt_key: has_modifier(KEY_MODIFIER_ALT),
            meta_key: has_modifier(KEY_MODIFIER_SUPER),
            ctrl_key: has_modifier(KEY_MODIFIER_CTRL),
            shift_key: has_modifier(KEY_MODIFIER_SHIFT),
        },
    );

    // https://w3c.github.io/touch-events/#cancelability
    // In particular, a user agent should generate only uncancelable touch events when it observes that there are no
    // non-passive listeners for the event.
    let event_cell = cell_into_abi(event);
    if matches!(
        r#type.raw_identity(),
        fly_string_raw!("touchstart") | fly_string_raw!("touchmove")
    ) {
        let has_non_passive_listener = dom_bindings::event_path_has_non_passive_listener(
            on_main_thread(vm),
            // SAFETY: The event is live, and its cell is that of the DOM::Event it is.
            unsafe { &*event_cell.cast() },
            target,
        );
        event.event().core().set_cancelable(has_non_passive_listener);
    }
    // SAFETY: The target and the event are live.
    unsafe { web_bindings_dispatch_event(target_cell, event_cell) }
}
