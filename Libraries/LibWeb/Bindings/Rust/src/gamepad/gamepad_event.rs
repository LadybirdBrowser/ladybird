/*
 * Copyright (c) 2025, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! GamepadEvent, https://w3c.github.io/gamepad/#dom-gamepadevent

use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::{Event, EventInit};
use crate::gamepad::gamepad::Gamepad;

/// The dictionary GamepadEventInit of Gamepad/GamepadEvent.idl.
pub(crate) struct GamepadEventInit {
    pub(crate) parent: EventInit,
    pub(crate) gamepad: Option<Ref<Gamepad>>,
}

// https://w3c.github.io/gamepad/#dom-gamepadevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct GamepadEvent {
    event: Event,
    gamepad: Option<Ref<Gamepad>>,
}

impl Inherits<Event> for GamepadEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for GamepadEvent {}

impl GamepadEvent {
    pub(crate) fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        event_name: &Utf16String,
        event_init: GamepadEventInit,
    ) -> Ref<GamepadEvent> {
        let event = Event::new::<GamepadEvent>(realm, event_name, &event_init.parent);
        allocate(vm, |_| GamepadEvent {
            event,
            gamepad: event_init.gamepad,
        })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: GamepadEventInit,
    ) -> WebIdlResult<Ref<GamepadEvent>> {
        Ok(Self::create(cx.vm(), cx.realm(), &r#type, event_init_dict))
    }

    pub(crate) fn gamepad(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<Gamepad>>> {
        Ok(self.gamepad)
    }
}
