/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCTrackEvent, https://w3c.github.io/webrtc-pc/#rtctrackevent

use ak::Utf16String;
use libjs_rust::api::{Gc, MarkedVec, Realm, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::{FrozenArray, WorldArrays};
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::inherits_event;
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
    streams_arrays: WorldArrays,
    transceiver: Ref<RTCRtpTransceiver>,
}

inherits_event!(RTCTrackEvent, Event, event);

impl Wrappable for RTCTrackEvent {}

impl RTCTrackEvent {
    #[allow(clippy::too_many_arguments, reason = "the members of an RTCTrackEventInit")]
    pub(super) fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        event_name: &Utf16String,
        event_init: &EventInit,
        receiver: Ref<RTCRtpReceiver>,
        track: AnyMediaStreamTrack,
        streams: &[Ref<MediaStream>],
        transceiver: Ref<RTCRtpTransceiver>,
    ) -> Ref<RTCTrackEvent> {
        let event = Event::new::<RTCTrackEvent>(realm, event_name, event_init);
        allocate(vm, |_| RTCTrackEvent {
            event,
            receiver,
            track,
            streams: streams.to_vec(),
            streams_arrays: WorldArrays::default(),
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
            &streams.values(),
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
    pub(crate) fn streams(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<FrozenArray> {
        self.streams_arrays.get_or_create(cx, || {
            let streams = MarkedVec::with_capacity(cx.vm(), self.streams.len());
            streams.extend_from_slice(&self.streams);
            FrozenArray::from_values(cx, streams)
        })
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtctrackevent-transceiver
    pub(crate) fn transceiver(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<RTCRtpTransceiver>> {
        Ok(self.transceiver)
    }
}
