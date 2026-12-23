/*
 * Copyright (c) 2025, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! InternalGamepad, the virtual gamepad that tests drive.

use core::cell::Cell;
use core::ffi::c_void;

use ak::Span;
use libjs_rust::api::Trace;

use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::page::page_client::CppPageClient;
pub(crate) use crate::page::page_client::{ReceivedDualRumbleEffect, ReceivedTriggerRumbleEffect};

#[derive(Trace)]
pub(crate) struct InternalGamepad {
    page_client: CppPageClient,
    #[gc(untraced)]
    handle: u32,
    #[gc(untraced)]
    buttons: Box<[i32]>,
    #[gc(untraced)]
    axes: Box<[i32]>,
    #[gc(untraced)]
    triggers: Box<[i32]>,
    #[gc(untraced)]
    disconnected: Cell<bool>,
}

impl Wrappable for InternalGamepad {
    const FINALIZES: bool = true;

    fn finalize(object: Ref<Self>) {
        object.disconnect_if_connected();
    }
}

impl InternalGamepad {
    pub(crate) fn buttons(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Vec<i32>> {
        Ok(self.buttons.to_vec())
    }

    pub(crate) fn axes(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Vec<i32>> {
        Ok(self.axes.to_vec())
    }

    pub(crate) fn triggers(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Vec<i32>> {
        Ok(self.triggers.to_vec())
    }

    pub(crate) fn set_button(&self, _: &BrandedCallContext<'_>, button: i32, down: bool) -> WebIdlResult<()> {
        self.page_client.set_virtual_gamepad_button(self.handle, button, down);
        Ok(())
    }

    pub(crate) fn set_axis(&self, _: &BrandedCallContext<'_>, axis: i32, value: i16) -> WebIdlResult<()> {
        self.page_client.set_virtual_gamepad_axis(self.handle, axis, value);
        Ok(())
    }

    pub(crate) fn get_received_rumble_effects(
        &self,
        _: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Vec<ReceivedDualRumbleEffect>> {
        let effects = self.page_client.virtual_gamepad_received_rumble_effects(self.handle);
        Ok(effects.dual_rumble_effects)
    }

    pub(crate) fn get_received_rumble_trigger_effects(
        &self,
        _: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Vec<ReceivedTriggerRumbleEffect>> {
        let effects = self.page_client.virtual_gamepad_received_rumble_effects(self.handle);
        Ok(effects.trigger_rumble_effects)
    }

    pub(crate) fn disconnect(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        self.disconnect_if_connected();
        Ok(())
    }

    fn disconnect_if_connected(&self) {
        if !self.disconnected.replace(true) {
            self.page_client.disconnect_virtual_gamepad(self.handle);
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_internal_gamepad_create(
    page_client: &LentCppCell<cpp_class::PageClient>,
    handle: u32,
    buttons: Span<'_, i32>,
    axes: Span<'_, i32>,
    triggers: Span<'_, i32>,
) -> *mut c_void {
    cell_into_abi(allocate(page_client.vm(), |_| InternalGamepad {
        page_client: CppPageClient::from_lent(page_client),
        handle,
        buttons: buttons.as_slice().into(),
        axes: axes.as_slice().into(),
        triggers: triggers.as_slice().into(),
        disconnected: Cell::new(false),
    }))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_internal_gamepad_disconnect(gamepad: &InterfaceCell) {
    gamepad.implementation::<InternalGamepad>().disconnect_if_connected();
}
