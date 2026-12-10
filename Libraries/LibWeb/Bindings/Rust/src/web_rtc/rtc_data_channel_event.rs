/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCDataChannelEvent, https://w3c.github.io/webrtc-pc/#rtcdatachannelevent

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::event_target::CppEvent;
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::EventInit;
use crate::web_rtc::rtc_data_channel::RTCDataChannel;

/// The dictionary RTCDataChannelEventInit of WebRTC/RTCDataChannelEvent.idl.
pub(crate) struct RTCDataChannelEventInit {
    pub(crate) parent: EventInit,
    pub(crate) channel: Ref<RTCDataChannel>,
}

// https://w3c.github.io/webrtc-pc/#rtcdatachannelevent
#[derive(Trace)]
pub(crate) struct RTCDataChannelEvent {
    event: CppEvent,
    channel: Ref<RTCDataChannel>,
}

impl Wrappable for RTCDataChannelEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event.as_cpp_parent()
    }
}

impl RTCDataChannelEvent {
    fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        event_name: &Utf16String,
        event_init: RTCDataChannelEventInit,
    ) -> Ref<RTCDataChannelEvent> {
        let event = CppEvent::create_for_owner(
            realm,
            event_name,
            event_init.parent.bubbles,
            event_init.parent.cancelable,
            event_init.parent.composed,
        );
        let object = allocate(vm, |_| RTCDataChannelEvent {
            event,
            channel: event_init.channel,
        });
        object.event.set_owner(object);
        object
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtcdatachannelevent-constructor
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: RTCDataChannelEventInit,
    ) -> WebIdlResult<Ref<RTCDataChannelEvent>> {
        Ok(Self::create(cx.vm(), cx.realm(), &r#type, event_init_dict))
    }

    pub(crate) fn event(&self) -> &CppEvent {
        &self.event
    }

    // https://w3c.github.io/webrtc-pc/#dom-datachannelevent-channel
    pub(crate) fn channel(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<RTCDataChannel>> {
        Ok(self.channel)
    }
}

/// The Event of a new datachannel event in the realm of the settings object, for an RTCPeerConnection to fire, of the
/// channel.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_data_channel_event_create(
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    channel: &InterfaceCell,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let realm = CppEnvironmentSettingsObject::from_lent(settings).realm();
    let event = RTCDataChannelEvent::create(
        vm,
        realm,
        &Utf16String::from_ascii(b"datachannel"),
        RTCDataChannelEventInit {
            parent: EventInit {
                bubbles: false,
                cancelable: false,
                composed: false,
            },
            channel: channel.object::<RTCDataChannel>(),
        },
    );
    event.event().as_ptr()
}
