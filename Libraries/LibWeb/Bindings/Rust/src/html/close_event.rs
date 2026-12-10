/*
 * Copyright (c) 2021, Dex♪ <dexes.ttp@gmail.com>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CloseEvent, https://websockets.spec.whatwg.org/#the-closeevent-interface

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::UsvString;
use crate::bindings::event_target::CppEvent;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::EventInit;

// https://websockets.spec.whatwg.org/#dictdef-closeeventinit
pub(crate) struct CloseEventInit {
    pub(crate) parent: EventInit,
    pub(crate) code: u16,
    pub(crate) reason: UsvString,
    pub(crate) was_clean: bool,
}

// https://websockets.spec.whatwg.org/#the-closeevent-interface
#[derive(Trace)]
pub(crate) struct CloseEvent {
    event: CppEvent,
    #[gc(untraced)]
    was_clean: bool,
    #[gc(untraced)]
    code: u16,
    reason: UsvString,
}

impl Wrappable for CloseEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event.as_cpp_parent()
    }
}

impl CloseEvent {
    /// A new CloseEvent in the realm, which is trusted unless the bindings construct it for script.
    pub(crate) fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        event_name: &Utf16String,
        event_init: CloseEventInit,
    ) -> Ref<CloseEvent> {
        let event = CppEvent::create_for_owner(
            realm,
            event_name,
            event_init.parent.bubbles,
            event_init.parent.cancelable,
            event_init.parent.composed,
        );
        let object = allocate(vm, |_| CloseEvent {
            event,
            was_clean: event_init.was_clean,
            code: event_init.code,
            reason: event_init.reason,
        });
        object.event.set_owner(object);
        object
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: CloseEventInit,
    ) -> WebIdlResult<Ref<CloseEvent>> {
        Ok(Self::create(cx.vm(), cx.realm(), &r#type, event_init_dict))
    }

    pub(crate) fn event(&self) -> &CppEvent {
        &self.event
    }

    // https://websockets.spec.whatwg.org/#dom-closeevent-wasclean
    pub(crate) fn was_clean(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.was_clean)
    }

    // https://websockets.spec.whatwg.org/#dom-closeevent-code
    pub(crate) fn code(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u16> {
        Ok(self.code)
    }

    // https://websockets.spec.whatwg.org/#dom-closeevent-reason
    pub(crate) fn reason(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        Ok(self.reason.clone())
    }
}
