/*
 * Copyright (c) 2024, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! PointerEvent, https://w3c.github.io/pointerevents/#pointerevent-interface
//!
//! A PointerEvent holds the MouseEvent it inherits from, whose RustUIEvent is of the pointer event kind. C++ creates
//! the pointer events it fires with the free functions of UIEvents/MouseEvent.h, which call into this module.

use core::f64::consts::PI;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{MarkedVec, Trace, Vm};

use super::mouse_event::{MouseEvent, MouseEventData, MouseEventInit};
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::event_target::{CppEvent, UIEventKind};
use crate::bindings::interface::{Inherits, InterfaceCell, Ref, Wrappable, allocate};
use crate::bindings::lent_string::LentUtf16FlyString;
use crate::bindings::{CallContext, WebIdlResult};

unsafe extern "C" {
    /// The PointerEvent that owns the event, if it is the UIEvent of one.
    fn web_ui_events_pointer_event_of_event(event: *mut c_void) -> *mut c_void;
}

pub(crate) const MOUSE_POINTER_ID: i32 = 0;

/// The dictionary PointerEventInit of UIEvents/PointerEvent.idl.
pub(crate) struct PointerEventInit<'vm> {
    pub(crate) parent: MouseEventInit,
    pub(crate) pointer_id: i32,
    pub(crate) width: f64,
    pub(crate) height: f64,
    pub(crate) pressure: f32,
    pub(crate) tangential_pressure: f32,
    pub(crate) tilt_x: Option<i32>,
    pub(crate) tilt_y: Option<i32>,
    pub(crate) twist: i32,
    pub(crate) altitude_angle: Option<f64>,
    pub(crate) azimuth_angle: Option<f64>,
    pub(crate) pointer_type: Utf16String,
    pub(crate) is_primary: bool,
    pub(crate) persistent_device_id: i32,
    pub(crate) coalesced_events: MarkedVec<'vm, Ref<PointerEvent>>,
    pub(crate) predicted_events: MarkedVec<'vm, Ref<PointerEvent>>,
}

/// The state of a PointerEvent other than its MouseEvent and its pointerType, which C++ passes as
/// UIEvents::PointerEventData when it creates one.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct PointerEventData {
    pointer_id: i32,
    width: f64,
    height: f64,
    pressure: f32,
    tangential_pressure: f32,
    tilt_x: i32,
    tilt_y: i32,
    twist: i32,
    altitude_angle: f64,
    azimuth_angle: f64,
    is_primary: bool,
    persistent_device_id: i32,
}

// https://w3c.github.io/pointerevents/#pointerevent-interface
#[derive(Trace)]
pub(crate) struct PointerEvent {
    mouse_event: MouseEvent,
    #[gc(untraced)]
    data: PointerEventData,
    #[gc(untraced)]
    pointer_type: Utf16FlyString,
    // https://w3c.github.io/pointerevents/#dom-pointerevent-getcoalescedevents
    coalesced_events: Vec<Ref<PointerEvent>>,
    // https://w3c.github.io/pointerevents/#dom-pointerevent-getpredictedevents
    predicted_events: Vec<Ref<PointerEvent>>,
}

impl Inherits<MouseEvent> for PointerEvent {
    fn parent(&self) -> &MouseEvent {
        &self.mouse_event
    }
}

impl Wrappable for PointerEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.mouse_event.cpp_parent()
    }
}

fn to_degrees(radians: f64) -> f64 {
    radians * 180.0 / PI
}

fn to_radians(degrees: f64) -> f64 {
    degrees * PI / 180.0
}

// https://w3c.github.io/pointerevents/#converting-between-tiltx-tilty-and-altitudeangle-azimuthangle
// User agents MUST use the following algorithm for converting these values.
fn spherical2tilt(altitude_angle: f64, azimuth_angle: f64) -> (i32, i32) {
    let mut tilt_x_radians = 0.0;
    let mut tilt_y_radians = 0.0;

    if altitude_angle == 0.0 {
        // the pen is in the X-Y plane
        if azimuth_angle == 0.0 || azimuth_angle == 2.0 * PI {
            // pen is on positive X axis
            tilt_x_radians = PI / 2.0;
        }
        if azimuth_angle == PI / 2.0 {
            // pen is on positive Y axis
            tilt_y_radians = PI / 2.0;
        }
        if azimuth_angle == PI {
            // pen is on negative X axis
            tilt_x_radians = -PI / 2.0;
        }
        if azimuth_angle == 3.0 * PI / 2.0 {
            // pen is on negative Y axis
            tilt_y_radians = -PI / 2.0;
        }
        if azimuth_angle > 0.0 && azimuth_angle < PI / 2.0 {
            tilt_x_radians = PI / 2.0;
            tilt_y_radians = PI / 2.0;
        }
        if azimuth_angle > PI / 2.0 && azimuth_angle < PI {
            tilt_x_radians = -PI / 2.0;
            tilt_y_radians = PI / 2.0;
        }
        if azimuth_angle > PI && azimuth_angle < 3.0 * PI / 2.0 {
            tilt_x_radians = -PI / 2.0;
            tilt_y_radians = -PI / 2.0;
        }
        if azimuth_angle > 3.0 * PI / 2.0 && azimuth_angle < 2.0 * PI {
            tilt_x_radians = PI / 2.0;
            tilt_y_radians = -PI / 2.0;
        }
    }

    if altitude_angle != 0.0 {
        let tan_altitude = ak::math::tan(altitude_angle);

        tilt_x_radians = ak::math::atan(ak::math::cos(azimuth_angle) / tan_altitude);
        tilt_y_radians = ak::math::atan(ak::math::sin(azimuth_angle) / tan_altitude);
    }

    // When the user agent calculates tiltX / tiltY from azimuthAngle / altitudeAngle it SHOULD round the final
    // integer values using Math.round [ECMASCRIPT] rules.
    let round = |value: f64| (value + 0.5).floor() as i32;
    (round(to_degrees(tilt_x_radians)), round(to_degrees(tilt_y_radians)))
}

// https://w3c.github.io/pointerevents/#converting-between-tiltx-tilty-and-altitudeangle-azimuthangle
fn tilt2spherical(tilt_x: i32, tilt_y: i32) -> (f64, f64) {
    let tilt_x_radians = to_radians(f64::from(tilt_x));
    let tilt_y_radians = to_radians(f64::from(tilt_y));

    // calculate azimuth angle
    let mut azimuth_angle = 0.0;

    if tilt_x == 0 {
        if tilt_y > 0 {
            azimuth_angle = PI / 2.0;
        } else if tilt_y < 0 {
            azimuth_angle = 3.0 * PI / 2.0;
        }
    } else if tilt_y == 0 {
        if tilt_x < 0 {
            azimuth_angle = PI;
        }
    } else if tilt_x.abs() == 90 || tilt_y.abs() == 90 {
        // not enough information to calculate azimuth
        azimuth_angle = 0.0;
    } else {
        // Non-boundary case: neither tiltX nor tiltY is equal to 0 or +-90
        let tan_x = ak::math::tan(tilt_x_radians);
        let tan_y = ak::math::tan(tilt_y_radians);

        azimuth_angle = ak::math::atan2(tan_y, tan_x);
        if azimuth_angle < 0.0 {
            azimuth_angle += 2.0 * PI;
        }
    }

    // calculate altitude angle
    let altitude_angle = if tilt_x.abs() == 90 || tilt_y.abs() == 90 {
        0.0
    } else if tilt_x == 0 {
        PI / 2.0 - tilt_y_radians.abs()
    } else if tilt_y == 0 {
        PI / 2.0 - tilt_x_radians.abs()
    } else {
        // Non-boundary case: neither tiltX nor tiltY is equal to 0 or +-90
        let tan_x = ak::math::tan(tilt_x_radians);
        let tan_y = ak::math::tan(tilt_y_radians);
        ak::math::atan(1.0 / (tan_x * tan_x + tan_y * tan_y).sqrt())
    };

    (altitude_angle, azimuth_angle)
}

impl PointerEventInit<'_> {
    /// The tiltX, tiltY, altitudeAngle and azimuthAngle of a new PointerEvent that the dictionary describes.
    fn orientation(&self) -> (i32, i32, f64, f64) {
        let tilt_x = self.tilt_x.unwrap_or(0);
        let tilt_y = self.tilt_y.unwrap_or(0);
        let altitude_angle = self.altitude_angle.unwrap_or(PI / 2.0);
        let azimuth_angle = self.azimuth_angle.unwrap_or(0.0);

        let has_tilt = self.tilt_x.is_some() || self.tilt_y.is_some();
        let has_spherical_angles = self.altitude_angle.is_some() || self.azimuth_angle.is_some();

        // NB: Only one representation can be derived from the other. When both or neither are supplied, the values are
        //     used as given.
        if has_tilt == has_spherical_angles {
            return (tilt_x, tilt_y, altitude_angle, azimuth_angle);
        }

        if has_tilt {
            // INTEROP: Other browsers reduce tilt values to [-90, 90] before converting them, without changing the
            //          tiltX and tiltY attributes.
            let normalize_tilt = |tilt: i32| {
                let normalized = tilt % 180;
                if normalized > 90 {
                    normalized - 180
                } else if normalized < -90 {
                    normalized + 180
                } else {
                    normalized
                }
            };
            let (altitude_angle, azimuth_angle) = tilt2spherical(normalize_tilt(tilt_x), normalize_tilt(tilt_y));
            return (tilt_x, tilt_y, altitude_angle, azimuth_angle);
        }

        // INTEROP: Other browsers reduce azimuthAngle to [0, 2π] before converting it, without changing the
        //          azimuthAngle attribute.
        let mut reduced_azimuth_angle = azimuth_angle;
        if !(0.0..=2.0 * PI).contains(&reduced_azimuth_angle) {
            reduced_azimuth_angle %= 2.0 * PI;
            if reduced_azimuth_angle < 0.0 {
                reduced_azimuth_angle += 2.0 * PI;
            }
        }
        let (tilt_x, tilt_y) = spherical2tilt(altitude_angle, reduced_azimuth_angle);
        (tilt_x, tilt_y, altitude_angle, azimuth_angle)
    }
}

impl PointerEvent {
    fn create(
        vm: &Vm,
        event: CppEvent,
        mouse_data: MouseEventData,
        data: PointerEventData,
        pointer_type: Utf16FlyString,
        coalesced_events: &[Ref<PointerEvent>],
        predicted_events: &[Ref<PointerEvent>],
    ) -> Ref<Self> {
        let object = allocate(vm, |_| Self {
            mouse_event: MouseEvent::new(event, mouse_data, true),
            data,
            pointer_type,
            coalesced_events: coalesced_events.to_vec(),
            predicted_events: predicted_events.to_vec(),
        });
        MouseEvent::set_owner(object, &object.mouse_event);
        object
    }

    pub(crate) fn construct(
        cx: &mut CallContext,
        r#type: Utf16String,
        event_init_dict: PointerEventInit<'_>,
    ) -> WebIdlResult<Ref<Self>> {
        let (tilt_x, tilt_y, altitude_angle, azimuth_angle) = event_init_dict.orientation();
        let data = PointerEventData {
            pointer_id: event_init_dict.pointer_id,
            width: event_init_dict.width,
            height: event_init_dict.height,
            pressure: event_init_dict.pressure,
            tangential_pressure: event_init_dict.tangential_pressure,
            tilt_x,
            tilt_y,
            twist: event_init_dict.twist,
            altitude_angle,
            azimuth_angle,
            is_primary: event_init_dict.is_primary,
            persistent_device_id: event_init_dict.persistent_device_id,
        };
        let mouse = &event_init_dict.parent;
        let event = mouse.create_event(cx.realm(), &r#type, UIEventKind::PointerEvent);
        Ok(Self::create(
            cx.vm(),
            event,
            MouseEvent::data_from_init(mouse),
            data,
            Utf16FlyString::from_utf16_string(&event_init_dict.pointer_type),
            &event_init_dict.coalesced_events.values(),
            &event_init_dict.predicted_events.values(),
        ))
    }

    pub(crate) fn event(&self) -> &CppEvent {
        self.mouse_event.event()
    }

    /// The PointerEvent that owns the event, if it is the UIEvent of one.
    pub(crate) fn of_event(event: &CppEvent) -> Option<Ref<Self>> {
        // SAFETY: The event is live.
        let owner = unsafe { web_ui_events_pointer_event_of_event(event.as_ptr()) };
        if owner.is_null() {
            return None;
        }
        // SAFETY: LibWeb returns the live PointerEvent that owns the event.
        Some(unsafe { InterfaceCell::from_raw(owner) }.object::<Self>())
    }

    /// https://w3c.github.io/pointerevents/#dom-pointerevent-pointerid
    pub(crate) fn pointer_id_value(&self) -> i32 {
        self.data.pointer_id
    }

    pub(crate) fn pointer_id(&self, _: &mut CallContext) -> WebIdlResult<i32> {
        Ok(self.data.pointer_id)
    }

    pub(crate) fn width(&self, _: &mut CallContext) -> WebIdlResult<f64> {
        Ok(self.data.width)
    }

    pub(crate) fn height(&self, _: &mut CallContext) -> WebIdlResult<f64> {
        Ok(self.data.height)
    }

    pub(crate) fn pressure(&self, _: &mut CallContext) -> WebIdlResult<f32> {
        Ok(self.data.pressure)
    }

    pub(crate) fn tangential_pressure(&self, _: &mut CallContext) -> WebIdlResult<f32> {
        Ok(self.data.tangential_pressure)
    }

    pub(crate) fn tilt_x(&self, _: &mut CallContext) -> WebIdlResult<i32> {
        Ok(self.data.tilt_x)
    }

    pub(crate) fn tilt_y(&self, _: &mut CallContext) -> WebIdlResult<i32> {
        Ok(self.data.tilt_y)
    }

    pub(crate) fn twist(&self, _: &mut CallContext) -> WebIdlResult<i32> {
        Ok(self.data.twist)
    }

    pub(crate) fn altitude_angle(&self, _: &mut CallContext) -> WebIdlResult<f64> {
        Ok(self.data.altitude_angle)
    }

    pub(crate) fn azimuth_angle(&self, _: &mut CallContext) -> WebIdlResult<f64> {
        Ok(self.data.azimuth_angle)
    }

    pub(crate) fn pointer_type(&self, _: &mut CallContext) -> WebIdlResult<Utf16FlyString> {
        Ok(self.pointer_type.clone())
    }

    pub(crate) fn is_primary(&self, _: &mut CallContext) -> WebIdlResult<bool> {
        Ok(self.data.is_primary)
    }

    pub(crate) fn persistent_device_id(&self, _: &mut CallContext) -> WebIdlResult<i32> {
        Ok(self.data.persistent_device_id)
    }

    pub(crate) fn get_coalesced_events<'vm>(
        &self,
        cx: &mut CallContext<'vm>,
    ) -> WebIdlResult<MarkedVec<'vm, Ref<PointerEvent>>> {
        let events = MarkedVec::with_capacity(cx.vm(), self.coalesced_events.len());
        events.extend_from_slice(&self.coalesced_events);
        Ok(events)
    }

    pub(crate) fn get_predicted_events<'vm>(
        &self,
        cx: &mut CallContext<'vm>,
    ) -> WebIdlResult<MarkedVec<'vm, Ref<PointerEvent>>> {
        let events = MarkedVec::with_capacity(cx.vm(), self.predicted_events.len());
        events.extend_from_slice(&self.predicted_events);
        Ok(events)
    }
}

/// Makes the RustUIEvent a PointerEvent with the state. A pointermove or pointerrawupdate event from the platform
/// passes the RustUIEvent of its coalesced event as well, which becomes a PointerEvent with the same state.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_ui_events_initialize_pointer_event(
    event: &LentCppCell<cpp_class::Event>,
    coalesced_event: Option<&LentCppCell<cpp_class::Event>>,
    mouse_data: &MouseEventData,
    data: &PointerEventData,
    pointer_type: LentUtf16FlyString<'_>,
) {
    let vm = event.vm();
    let pointer_type = pointer_type.to_utf16_fly_string();
    let coalesced_event = coalesced_event.map(|coalesced_event| {
        PointerEvent::create(
            vm,
            CppEvent::from_lent(coalesced_event),
            *mouse_data,
            *data,
            pointer_type.clone(),
            &[],
            &[],
        )
    });
    PointerEvent::create(
        vm,
        CppEvent::from_lent(event),
        *mouse_data,
        *data,
        pointer_type,
        coalesced_event.as_slice(),
        &[],
    );
}

/// The pointerType of the pointer event that `owner` owns, with a reference of its own.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_ui_events_pointer_event_pointer_type(owner: &InterfaceCell) -> usize {
    owner.implementation::<PointerEvent>().pointer_type.clone().into_raw()
}

/// Sets the target of the coalesced events of the pointer event that `owner` owns to `target`, an EventTarget or null.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_ui_events_pointer_event_set_target_of_coalesced_events(
    owner: &InterfaceCell,
    target: *mut c_void,
) {
    for coalesced_event in &owner.implementation::<PointerEvent>().coalesced_events {
        // SAFETY: The coalesced event is live, and the target is an EventTarget or null.
        unsafe { coalesced_event.event().set_target(target) };
    }
}
