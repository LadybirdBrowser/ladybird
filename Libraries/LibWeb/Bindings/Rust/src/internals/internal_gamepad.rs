/*
 * Copyright (c) 2025, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! InternalGamepad, the virtual gamepad that tests drive.

use core::cell::Cell;

use libjs_rust::api::Trace;

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::internals::internals::{ask_test_client, tell_test_client};
use crate::ipc_types::Web_Gamepad_VirtualGamepad as VirtualGamepad;
use crate::ipc_types::web_content_test_client::messages::{
    CreateVirtualGamepad, DisconnectVirtualGamepad, GetVirtualGamepadReceivedRumbleEffects,
    GetVirtualGamepadReceivedRumbleEffectsResponse, SetVirtualGamepadAxis, SetVirtualGamepadButton,
};
pub(crate) use crate::ipc_types::{
    Web_Gamepad_ReceivedDualRumbleEffect as ReceivedDualRumbleEffect,
    Web_Gamepad_ReceivedTriggerRumbleEffect as ReceivedTriggerRumbleEffect,
};
use crate::page::page_client::CppPageClient;

#[derive(Trace)]
pub(crate) struct InternalGamepad {
    page_client: CppPageClient,
    #[gc(untraced = "it holds no GC cells")]
    gamepad: VirtualGamepad,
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
    pub(super) fn create(cx: &BrandedCallContext<'_>, page_client: CppPageClient) -> WebIdlResult<Ref<Self>> {
        let response = ask_test_client(cx, |_| CreateVirtualGamepad {})?;
        Ok(allocate(cx.vm(), |_| Self {
            page_client,
            gamepad: response.virtual_gamepad.expect("the Browser makes virtual gamepads"),
            disconnected: Cell::new(false),
        }))
    }

    pub(crate) fn buttons(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Vec<i32>> {
        Ok(self.gamepad.buttons.clone())
    }

    pub(crate) fn axes(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Vec<i32>> {
        Ok(self.gamepad.axes.clone())
    }

    pub(crate) fn triggers(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Vec<i32>> {
        Ok(self.gamepad.triggers.clone())
    }

    pub(crate) fn set_button(&self, cx: &BrandedCallContext<'_>, button: i32, down: bool) -> WebIdlResult<()> {
        let handle = self.gamepad.handle;
        tell_test_client(cx, |_| SetVirtualGamepadButton { handle, button, down })
    }

    pub(crate) fn set_axis(&self, cx: &BrandedCallContext<'_>, axis: i32, value: i16) -> WebIdlResult<()> {
        let handle = self.gamepad.handle;
        tell_test_client(cx, |_| SetVirtualGamepadAxis { handle, axis, value })
    }

    fn received_rumble_effects(
        &self,
        cx: &BrandedCallContext<'_>,
    ) -> WebIdlResult<GetVirtualGamepadReceivedRumbleEffectsResponse> {
        let handle = self.gamepad.handle;
        ask_test_client(cx, |_| GetVirtualGamepadReceivedRumbleEffects { handle })
    }

    pub(crate) fn get_received_rumble_effects(
        &self,
        cx: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Vec<ReceivedDualRumbleEffect>> {
        Ok(self.received_rumble_effects(cx)?.dual_rumble_effects)
    }

    pub(crate) fn get_received_rumble_trigger_effects(
        &self,
        cx: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Vec<ReceivedTriggerRumbleEffect>> {
        Ok(self.received_rumble_effects(cx)?.trigger_rumble_effects)
    }

    pub(crate) fn disconnect(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        self.disconnect_if_connected();
        Ok(())
    }

    pub(super) fn disconnect_if_connected(&self) {
        if self.disconnected.replace(true) {
            return;
        }
        if let Some(connection) = self.page_client.test_connection() {
            let handle = self.gamepad.handle;
            connection.post(DisconnectVirtualGamepad { handle });
        }
    }
}
