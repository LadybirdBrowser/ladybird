/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCTrackEvent, https://w3c.github.io/webrtc-pc/#rtctrackevent

use core::ffi::c_void;
use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::{Gc, MarkedVec, Realm, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::{Inherits, InterfaceCell, Ref, Wrappable, allocate, cell_from_abi, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::{Event, EventInit};
use crate::media_capture::media_stream::MediaStream;
use crate::media_capture::media_stream_track::AnyMediaStreamTrack;
use crate::web_rtc::rtc_rtp_receiver::RTCRtpReceiver;
use crate::web_rtc::rtc_rtp_transceiver::RTCRtpTransceiver;

/// The dictionary RTCTrackEventInit of WebRTC/RTCTrackEvent.idl.
pub(crate) struct RTCTrackEventInit<'vm> {
    pub(crate) parent: EventInit,
    pub(crate) receiver: Ref<RTCRtpReceiver>,
    pub(crate) track: AnyMediaStreamTrack,
    pub(crate) streams: MarkedVec<'vm, Ref<MediaStream>>,
    pub(crate) transceiver: Ref<RTCRtpTransceiver>,
}

// https://w3c.github.io/webrtc-pc/#rtctrackevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct RTCTrackEvent {
    event: Event,
    receiver: Ref<RTCRtpReceiver>,
    track: AnyMediaStreamTrack,
    streams: Vec<Ref<MediaStream>>,
    transceiver: Ref<RTCRtpTransceiver>,
}

impl Inherits<Event> for RTCTrackEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for RTCTrackEvent {}

impl RTCTrackEvent {
    #[allow(clippy::too_many_arguments, reason = "the members of an RTCTrackEventInit")]
    fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        event_name: &Utf16String,
        event_init: &EventInit,
        receiver: Ref<RTCRtpReceiver>,
        track: AnyMediaStreamTrack,
        streams: &MarkedVec<'_, Ref<MediaStream>>,
        transceiver: Ref<RTCRtpTransceiver>,
    ) -> Ref<RTCTrackEvent> {
        let event = Event::new::<RTCTrackEvent>(realm, event_name, event_init);
        allocate(vm, |_| RTCTrackEvent {
            event,
            receiver,
            track,
            streams: streams.to_vec(),
            transceiver,
        })
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtctrackevent-constructor
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: RTCTrackEventInit<'_>,
    ) -> WebIdlResult<Ref<RTCTrackEvent>> {
        let receiver = event_init_dict.receiver;
        let track = event_init_dict.track;
        let transceiver = event_init_dict.transceiver;
        let streams = event_init_dict.streams;
        Ok(Self::create(
            cx.vm(),
            cx.realm(),
            &r#type,
            &event_init_dict.parent,
            receiver,
            track,
            &streams,
            transceiver,
        ))
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtctrackevent-receiver
    pub(crate) fn receiver(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<RTCRtpReceiver>> {
        Ok(self.receiver)
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtctrackevent-track
    pub(crate) fn track(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<AnyMediaStreamTrack> {
        Ok(self.track)
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtctrackevent-streams
    pub(crate) fn streams<'vm>(&self, cx: &BrandedCallContext<'vm>) -> WebIdlResult<MarkedVec<'vm, Ref<MediaStream>>> {
        let streams = MarkedVec::with_capacity(cx.vm(), self.streams.len());
        streams.extend_from_slice(&self.streams);
        Ok(streams)
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtctrackevent-transceiver
    pub(crate) fn transceiver(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<RTCRtpTransceiver>> {
        Ok(self.transceiver)
    }
}

/// # Safety
///
/// The `stream_count` streams at `streams` must be live cells of MediaStreams, which the caller keeps alive for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_rtc_track_event_create(
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    receiver: &InterfaceCell,
    track: &InterfaceCell,
    streams: *const *mut c_void,
    stream_count: usize,
    transceiver: &InterfaceCell,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let realm = CppEnvironmentSettingsObject::from_lent(settings).realm();
    let stream_cells = MarkedVec::with_capacity(vm, stream_count);
    // SAFETY: The caller passes the streams.
    for &stream in unsafe { ak::slice_from_raw_parts(streams, stream_count) } {
        // SAFETY: The caller passes live cells.
        stream_cells.push(unsafe { cell_from_abi::<MediaStream>(stream) });
    }
    let event_init = EventInit {
        bubbles: false,
        cancelable: false,
        composed: false,
    };
    let event = RTCTrackEvent::create(
        vm,
        realm,
        &Utf16String::from_ascii(b"track"),
        &event_init,
        receiver.object(),
        AnyMediaStreamTrack::from_abi(track),
        &stream_cells,
        transceiver.object(),
    );
    cell_into_abi(event)
}
