/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCTrackEvent, https://w3c.github.io/webrtc-pc/#rtctrackevent

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Gc, MarkedVec, Realm, Trace, Vm};

use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::event_target::CppEvent;
use crate::bindings::interface::{Ref, Wrappable, allocate, cell_from_abi};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{CallContext, WebIdlResult};
use crate::css::css_rule::wrap_cpp_cell;
use crate::dom::event::EventInit;
use crate::media_capture::media_stream::MediaStream;

/// The dictionary RTCTrackEventInit of WebRTC/RTCTrackEvent.idl.
pub(crate) struct RTCTrackEventInit<'vm> {
    pub(crate) parent: EventInit,
    pub(crate) receiver: CppInterface,
    pub(crate) track: CppInterface,
    pub(crate) streams: MarkedVec<'vm, Ref<MediaStream>>,
    pub(crate) transceiver: CppInterface,
}

// https://w3c.github.io/webrtc-pc/#rtctrackevent
#[derive(Trace)]
pub(crate) struct RTCTrackEvent {
    event: CppEvent,
    receiver: CppCell,
    track: CppCell,
    streams: Vec<Ref<MediaStream>>,
    transceiver: CppCell,
}

impl Wrappable for RTCTrackEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event.as_cpp_parent()
    }
}

impl RTCTrackEvent {
    #[allow(clippy::too_many_arguments, reason = "the members of an RTCTrackEventInit")]
    fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        event_name: &Utf16String,
        event_init: &EventInit,
        receiver: CppCell,
        track: CppCell,
        streams: &MarkedVec<'_, Ref<MediaStream>>,
        transceiver: CppCell,
    ) -> Ref<RTCTrackEvent> {
        let event = CppEvent::create_for_owner(
            realm,
            event_name,
            event_init.bubbles,
            event_init.cancelable,
            event_init.composed,
        );
        let object = allocate(vm, |_| RTCTrackEvent {
            event,
            receiver,
            track,
            streams: streams.to_vec(),
            transceiver,
        });
        object.event.set_owner(object);
        object
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtctrackevent-constructor
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: RTCTrackEventInit<'_>,
    ) -> WebIdlResult<Ref<RTCTrackEvent>> {
        let receiver = event_init_dict.receiver.cell();
        let track = event_init_dict.track.cell();
        let transceiver = event_init_dict.transceiver.cell();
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

    pub(crate) fn event(&self) -> &CppEvent {
        &self.event
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtctrackevent-receiver
    pub(crate) fn receiver(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
        Ok(wrap_cpp_cell(cx, &self.receiver))
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtctrackevent-track
    pub(crate) fn track(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
        Ok(wrap_cpp_cell(cx, &self.track))
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtctrackevent-streams
    pub(crate) fn streams<'vm>(&self, cx: &CallContext<'vm>) -> WebIdlResult<MarkedVec<'vm, Ref<MediaStream>>> {
        let streams = MarkedVec::with_capacity(cx.vm(), self.streams.len());
        streams.extend_from_slice(&self.streams);
        Ok(streams)
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtctrackevent-transceiver
    pub(crate) fn transceiver(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
        Ok(wrap_cpp_cell(cx, &self.transceiver))
    }
}

/// The Event of a new track event in the realm of the settings object, for an RTCPeerConnection to fire, of the
/// receiver, the track, the streams and the transceiver.
///
/// # Safety
///
/// The receiver, the track, the transceiver and the `stream_count` streams at `streams` must be live cells of their
/// classes, which the caller keeps alive for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_rtc_track_event_create(
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    receiver: *mut c_void,
    track: *mut c_void,
    streams: *const *mut c_void,
    stream_count: usize,
    transceiver: *mut c_void,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let realm = CppEnvironmentSettingsObject::from_lent(settings).realm();
    // SAFETY: The caller passes live cells.
    let (receiver, track, transceiver) = unsafe {
        (
            CppCell::from_raw(receiver),
            CppCell::from_raw(track),
            CppCell::from_raw(transceiver),
        )
    };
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
        receiver,
        track,
        &stream_cells,
        transceiver,
    );
    event.event.as_ptr()
}
