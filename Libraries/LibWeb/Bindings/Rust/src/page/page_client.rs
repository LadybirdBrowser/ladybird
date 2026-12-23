/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;

use ak::Span;
use libjs_rust::api::Trace;

use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};

/// Gamepad::ReceivedDualRumbleEffect.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct ReceivedDualRumbleEffect {
    pub(crate) low_frequency_rumble: u16,
    pub(crate) high_frequency_rumble: u16,
}

/// Gamepad::ReceivedTriggerRumbleEffect.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct ReceivedTriggerRumbleEffect {
    pub(crate) left_rumble: u16,
    pub(crate) right_rumble: u16,
}

#[derive(Default)]
pub(crate) struct ReceivedRumbleEffects {
    pub(crate) dual_rumble_effects: Vec<ReceivedDualRumbleEffect>,
    pub(crate) trigger_rumble_effects: Vec<ReceivedTriggerRumbleEffect>,
}

type ReceiveRumbleEffects =
    unsafe extern "C" fn(*mut c_void, Span<'_, ReceivedDualRumbleEffect>, Span<'_, ReceivedTriggerRumbleEffect>);

unsafe extern "C" {
    fn web_page_client_id(page_client: *mut c_void) -> u64;
    fn web_page_client_set_virtual_gamepad_button(page_client: *mut c_void, handle: u32, button: i32, down: bool);
    fn web_page_client_set_virtual_gamepad_axis(page_client: *mut c_void, handle: u32, axis: i32, value: i16);
    fn web_page_client_disconnect_virtual_gamepad(page_client: *mut c_void, handle: u32);
    fn web_page_client_virtual_gamepad_received_rumble_effects(
        page_client: *mut c_void,
        handle: u32,
        context: *mut c_void,
        receive: ReceiveRumbleEffects,
    );
}

#[derive(Clone, Trace)]
pub(crate) struct CppPageClient(CppCell);

impl CppPageClient {
    pub(crate) fn from_lent(page_client: &LentCppCell<cpp_class::PageClient>) -> Self {
        Self(CppCell::from_lent(page_client))
    }

    /// # Safety
    ///
    /// `page_client` must be a live PageClient.
    pub(crate) unsafe fn from_raw(page_client: *mut c_void) -> Self {
        // SAFETY: The caller passes a live PageClient.
        Self(unsafe { CppCell::from_raw(page_client) })
    }

    pub(crate) fn id(&self) -> u64 {
        // SAFETY: The page client is live.
        unsafe { web_page_client_id(self.0.as_ptr()) }
    }

    pub(crate) fn set_virtual_gamepad_button(&self, handle: u32, button: i32, down: bool) {
        // SAFETY: The page client is live.
        unsafe { web_page_client_set_virtual_gamepad_button(self.0.as_ptr(), handle, button, down) };
    }

    pub(crate) fn set_virtual_gamepad_axis(&self, handle: u32, axis: i32, value: i16) {
        // SAFETY: The page client is live.
        unsafe { web_page_client_set_virtual_gamepad_axis(self.0.as_ptr(), handle, axis, value) };
    }

    pub(crate) fn disconnect_virtual_gamepad(&self, handle: u32) {
        // SAFETY: The page client is live.
        unsafe { web_page_client_disconnect_virtual_gamepad(self.0.as_ptr(), handle) };
    }

    pub(crate) fn virtual_gamepad_received_rumble_effects(&self, handle: u32) -> ReceivedRumbleEffects {
        unsafe extern "C" fn receive(
            context: *mut c_void,
            dual_rumble_effects: Span<'_, ReceivedDualRumbleEffect>,
            trigger_rumble_effects: Span<'_, ReceivedTriggerRumbleEffect>,
        ) {
            // SAFETY: The context is the effects below, which nothing else refers to during the call.
            let effects = unsafe { &mut *context.cast::<ReceivedRumbleEffects>() };
            effects.dual_rumble_effects = dual_rumble_effects.as_slice().to_vec();
            effects.trigger_rumble_effects = trigger_rumble_effects.as_slice().to_vec();
        }

        let mut effects = ReceivedRumbleEffects::default();
        // SAFETY: The page client is live, and the effects outlive the call.
        unsafe {
            web_page_client_virtual_gamepad_received_rumble_effects(
                self.0.as_ptr(),
                handle,
                (&raw mut effects).cast(),
                receive,
            );
        }
        effects
    }
}
