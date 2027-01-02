/*
 * Copyright (c) 2022, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! WheelEvent, https://w3c.github.io/uievents/#interface-wheelevent

use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};
use libsnapshot_rust::Snapshot;
use libweb_rust::dom::direct_getters::{Field, FieldKind};
use libweb_rust::dom::event::EventKind;

use super::mouse_event::{MouseEvent, MouseEventInit};
use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::EventInterface;
use crate::dom::event::inherits_event;

/// https://w3c.github.io/uievents/#dom-wheelevent-dom_delta_pixel
const DOM_DELTA_PIXEL: u32 = 0;

/// The dictionary WheelEventInit of UIEvents/WheelEvent.idl.
pub(crate) struct WheelEventInit {
    pub(crate) parent: MouseEventInit,
    pub(crate) delta_x: f64,
    pub(crate) delta_y: f64,
    pub(crate) delta_z: f64,
    pub(crate) delta_mode: u32,
    pub(crate) wheel_delta_x: i32,
    pub(crate) wheel_delta_y: i32,
}

// https://w3c.github.io/uievents/#interface-wheelevent
#[derive(Snapshot, Trace)]
#[repr(C)]
pub(crate) struct WheelEvent {
    #[snapshot("MouseEvent")]
    mouse_event: MouseEvent,
    #[gc(untraced)]
    #[snapshot("deltaX")]
    delta_x: f64,
    #[gc(untraced)]
    #[snapshot("deltaY")]
    delta_y: f64,
    #[gc(untraced)]
    #[snapshot("deltaZ")]
    delta_z: f64,
    #[gc(untraced)]
    #[snapshot("deltaMode")]
    delta_mode: u32,
    #[gc(untraced)]
    #[snapshot("wheelDeltaX")]
    wheel_delta_x: i32,
    #[gc(untraced)]
    #[snapshot("wheelDeltaY")]
    wheel_delta_y: i32,
}

inherits_event!(WheelEvent, MouseEvent, mouse_event);

impl Wrappable for WheelEvent {}

/// The value rounded to the nearest integer with ties going to even, saturating, with NaN becoming zero, as
/// AK::clamp_to() rounds it.
fn clamp_to_i32(value: f64) -> i32 {
    if value >= f64::from(i32::MAX) {
        return i32::MAX;
    }
    if value <= f64::from(i32::MIN) {
        return i32::MIN;
    }
    if value.is_nan() {
        return 0;
    }
    value.round_ties_even() as i32
}

fn legacy_wheel_delta_from_delta(delta: f64) -> i32 {
    clamp_to_i32(-delta)
}

fn legacy_wheel_delta_from_wheel_tick_120ths(wheel_tick_120ths: f64) -> i32 {
    legacy_wheel_delta_from_delta(wheel_tick_120ths.trunc())
}

impl WheelEvent {
    pub(crate) const DELTA_X_GETTER: Field = Field::new(offset_of!(Self, delta_x), FieldKind::Float64);
    pub(crate) const DELTA_Y_GETTER: Field = Field::new(offset_of!(Self, delta_y), FieldKind::Float64);
    pub(crate) const DELTA_Z_GETTER: Field = Field::new(offset_of!(Self, delta_z), FieldKind::Float64);
    pub(crate) const DELTA_MODE_GETTER: Field = Field::new(offset_of!(Self, delta_mode), FieldKind::Uint32);
    pub(crate) const WHEEL_DELTA_X_GETTER: Field = Field::new(offset_of!(Self, wheel_delta_x), FieldKind::Int32);
    pub(crate) const WHEEL_DELTA_Y_GETTER: Field = Field::new(offset_of!(Self, wheel_delta_y), FieldKind::Int32);

    #[allow(clippy::too_many_arguments, reason = "the state of a WheelEvent")]
    fn create(
        vm: &Vm,
        mouse_event: MouseEvent,
        delta_x: f64,
        delta_y: f64,
        delta_z: f64,
        delta_mode: u32,
        wheel_delta_x: i32,
        wheel_delta_y: i32,
    ) -> Ref<Self> {
        allocate(vm, |_| Self {
            mouse_event,
            delta_x,
            delta_y,
            delta_z,
            delta_mode,
            wheel_delta_x: if wheel_delta_x != 0 {
                wheel_delta_x
            } else {
                legacy_wheel_delta_from_delta(delta_x)
            },
            wheel_delta_y: if wheel_delta_y != 0 {
                wheel_delta_y
            } else {
                legacy_wheel_delta_from_delta(delta_y)
            },
        })
    }

    /// A wheel event with deltas in pixels.
    pub(super) fn create_for_pixel_deltas(
        vm: &Vm,
        mouse_event: MouseEvent,
        (delta_x, delta_y): (f64, f64),
        (wheel_tick_120ths_x, wheel_tick_120ths_y): (f64, f64),
    ) -> Ref<Self> {
        Self::create(
            vm,
            mouse_event,
            delta_x,
            delta_y,
            0.0,
            DOM_DELTA_PIXEL,
            legacy_wheel_delta_from_wheel_tick_120ths(wheel_tick_120ths_x),
            legacy_wheel_delta_from_wheel_tick_120ths(wheel_tick_120ths_y),
        )
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: WheelEventInit,
    ) -> WebIdlResult<Ref<Self>> {
        let mouse = &event_init_dict.parent;
        let object = Self::create(
            cx.vm(),
            mouse.create_event::<Self>(&r#type, EventKind::MouseEvent),
            event_init_dict.delta_x,
            event_init_dict.delta_y,
            event_init_dict.delta_z,
            event_init_dict.delta_mode,
            event_init_dict.wheel_delta_x,
            event_init_dict.wheel_delta_y,
        );
        object.event().set_related_target_to_wrapped(mouse.related_target);
        Ok(object)
    }

    pub(crate) fn delta_x(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.delta_x)
    }

    pub(crate) fn delta_y(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.delta_y)
    }

    pub(crate) fn delta_z(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.delta_z)
    }

    pub(crate) fn delta_mode(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(self.delta_mode)
    }

    pub(crate) fn wheel_delta_x(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
        Ok(self.wheel_delta_x)
    }

    pub(crate) fn wheel_delta_y(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
        Ok(self.wheel_delta_y)
    }

    pub(crate) fn wheel_delta(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
        Ok(if self.wheel_delta_y != 0 {
            self.wheel_delta_y
        } else {
            self.wheel_delta_x
        })
    }
}
