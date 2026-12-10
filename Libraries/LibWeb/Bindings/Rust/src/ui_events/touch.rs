/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Touch, https://w3c.github.io/touch-events/#touch-interface
//!
//! C++ creates the Touch objects of the platform's touch points with UIEvents::Touch::create() of UIEvents/Touch.h,
//! which calls into this module, and reads them back through it.

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::wrap_wrappable;
use crate::bindings::event_target::CppEventTarget;
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::world::BrandedCallContext;

/// The dictionary TouchInit of UIEvents/Touch.idl.
pub(crate) struct TouchInit {
    pub(crate) client_x: f64,
    pub(crate) client_y: f64,
    pub(crate) force: f32,
    pub(crate) identifier: i32,
    pub(crate) page_x: f64,
    pub(crate) page_y: f64,
    pub(crate) radius_x: f32,
    pub(crate) radius_y: f32,
    pub(crate) rotation_angle: f32,
    pub(crate) screen_x: f64,
    pub(crate) screen_y: f64,
    pub(crate) target: CppInterface,
}

/// The state of a Touch other than its target, which C++ passes when it creates one and receives when it reads one.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct TouchData {
    identifier: i32,
    screen_x: f64,
    screen_y: f64,
    client_x: f64,
    client_y: f64,
    page_x: f64,
    page_y: f64,
    radius_x: f32,
    radius_y: f32,
    rotation_angle: f32,
    force: f32,
}

// https://w3c.github.io/touch-events/#touch-interface
// Touch objects are immutable; after one is created, its attributes must not change.
#[derive(Trace)]
pub(crate) struct Touch {
    target: CppEventTarget,
    #[gc(untraced)]
    data: TouchData,
}

impl Wrappable for Touch {}

impl Touch {
    fn create(vm: &Vm, target: CppEventTarget, data: TouchData) -> Ref<Self> {
        allocate(vm, |_| Self { target, data })
    }

    pub(crate) fn construct(cx: &BrandedCallContext<'_>, touch_init_dict: TouchInit) -> WebIdlResult<Ref<Self>> {
        let data = TouchData {
            identifier: touch_init_dict.identifier,
            screen_x: touch_init_dict.screen_x,
            screen_y: touch_init_dict.screen_y,
            client_x: touch_init_dict.client_x,
            client_y: touch_init_dict.client_y,
            page_x: touch_init_dict.page_x,
            page_y: touch_init_dict.page_y,
            radius_x: touch_init_dict.radius_x,
            radius_y: touch_init_dict.radius_y,
            rotation_angle: touch_init_dict.rotation_angle,
            force: touch_init_dict.force,
        };
        // SAFETY: The IDL makes the target an EventTarget, whose cell its wrapper keeps alive.
        let target = unsafe { CppEventTarget::from_raw(touch_init_dict.target.cell().as_ptr()) };
        Ok(Self::create(cx.vm(), target, data))
    }

    /// A Touch with the state of this one and another target.
    pub(crate) fn clone_with_target(&self, vm: &Vm, target: CppEventTarget) -> Ref<Self> {
        Self::create(vm, target, self.data)
    }

    pub(crate) fn target_cell(&self) -> &CppEventTarget {
        &self.target
    }

    pub(crate) fn identifier(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
        Ok(self.data.identifier)
    }

    pub(crate) fn target(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
        let target = NonNull::new(self.target.as_ptr()).expect("an EventTarget is a cell");
        // SAFETY: The Touch keeps its target alive, an EventTarget, which is a Bindings::GCAllocatedWrappable.
        Ok(unsafe { CppInterface::from_wrapper(wrap_wrappable(cx, target)) })
    }

    pub(crate) fn screen_x(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.data.screen_x)
    }

    pub(crate) fn screen_y(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.data.screen_y)
    }

    pub(crate) fn client_x(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.data.client_x)
    }

    pub(crate) fn client_y(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.data.client_y)
    }

    pub(crate) fn page_x(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.data.page_x)
    }

    pub(crate) fn page_y(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.data.page_y)
    }

    pub(crate) fn radius_x(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f32> {
        Ok(self.data.radius_x)
    }

    pub(crate) fn radius_y(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f32> {
        Ok(self.data.radius_y)
    }

    pub(crate) fn rotation_angle(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f32> {
        Ok(self.data.rotation_angle)
    }

    pub(crate) fn force(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f32> {
        Ok(self.data.force)
    }
}

/// A new Touch with the target, a live EventTarget, and the state.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_ui_events_create_touch(target: NonNull<c_void>, data: &TouchData) -> *mut c_void {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ passes a live EventTarget.
    let target = unsafe { CppEventTarget::from_raw(target.as_ptr()) };
    cell_into_abi(Touch::create(vm, target, *data))
}

/// The target of the Touch, which it keeps alive.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_ui_events_touch_target(touch: &InterfaceCell) -> *mut c_void {
    touch.implementation::<Touch>().target.as_ptr()
}

/// The state of the Touch other than its target.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_ui_events_touch_data(touch: &InterfaceCell, data: &mut TouchData) {
    *data = touch.implementation::<Touch>().data;
}
