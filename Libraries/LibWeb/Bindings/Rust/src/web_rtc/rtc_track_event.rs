/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCTrackEvent, https://w3c.github.io/webrtc-pc/#rtctrackevent

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Gc, MarkedVec, Object, Realm, Trace, Vm};

use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::event_target::CppEvent;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::{CallContext, Exception, WebIdlResult};
use crate::dom::event::EventInit;

unsafe extern "C" {
    fn web_rtc_rtp_receiver_wrap(realm: *mut c_void, receiver: *mut c_void) -> *mut c_void;
    fn web_rtc_rtp_transceiver_wrap(realm: *mut c_void, transceiver: *mut c_void) -> *mut c_void;
    fn web_media_capture_media_stream_track_wrap(realm: *mut c_void, track: *mut c_void) -> *mut c_void;
    fn web_audio_media_source_stream_wrap(realm: *mut c_void, stream: *mut c_void) -> *mut c_void;
    fn web_rtc_rtp_receiver_from_wrapper(wrapper: *mut c_void) -> *mut c_void;
    fn web_rtc_rtp_transceiver_from_wrapper(wrapper: *mut c_void) -> *mut c_void;
    fn web_media_capture_media_stream_track_from_wrapper(wrapper: *mut c_void) -> *mut c_void;
    fn web_audio_media_source_stream_from_wrapper(wrapper: *mut c_void) -> *mut c_void;
}

/// The dictionary RTCTrackEventInit of WebRTC/RTCTrackEvent.idl.
pub(crate) struct RTCTrackEventInit<'vm> {
    pub(crate) parent: EventInit,
    pub(crate) receiver: Gc<Object>,
    pub(crate) track: Gc<Object>,
    pub(crate) streams: MarkedVec<'vm, Gc<Object>>,
    pub(crate) transceiver: Gc<Object>,
}

// https://w3c.github.io/webrtc-pc/#rtctrackevent
#[derive(Trace)]
pub(crate) struct RTCTrackEvent {
    event: CppEvent,
    receiver: CppCell,
    track: CppCell,
    streams: Vec<CppCell>,
    transceiver: CppCell,
}

impl Wrappable for RTCTrackEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event.as_cpp_parent()
    }
}

/// The wrapper in the realm of a C++ object, which the function makes.
fn wrap_cpp_object(
    cx: &CallContext,
    object: &CppCell,
    wrap: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void,
) -> CppInterface {
    // SAFETY: The realm and the object are live, and LibWeb returns the wrapper of the object.
    let wrapper = unsafe { wrap(cx.realm().as_ptr().cast(), object.as_ptr()) };
    // SAFETY: The wrapper is one of the object.
    unsafe { CppInterface::from_wrapper(Gc::<Object>::from_non_null(NonNull::new(wrapper.cast()).unwrap())) }
}

/// The C++ object that the wrapper wraps, if it wraps one of the class that the function unwraps.
fn unwrap_cpp_object(
    wrapper: Gc<Object>,
    from_wrapper: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
) -> Option<CppCell> {
    // SAFETY: The wrapper is live, and LibWeb returns the object that it wraps, or null.
    let object = unsafe { from_wrapper(wrapper.as_ptr().cast()) };
    // SAFETY: LibWeb returned a live object.
    (!object.is_null()).then(|| unsafe { CppCell::from_raw(object) })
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
        streams: &MarkedVec<'_, CppCell>,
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
        cx: &mut CallContext,
        r#type: Utf16String,
        event_init_dict: RTCTrackEventInit<'_>,
    ) -> WebIdlResult<Ref<RTCTrackEvent>> {
        // NB: The init dictionary members are typed `object` (see RTCTrackEvent.idl); unwrap them to their actual
        //     interface types here and reject anything else.
        let Some(receiver) = unwrap_cpp_object(event_init_dict.receiver, web_rtc_rtp_receiver_from_wrapper) else {
            return Err(Exception::type_error("receiver is not an RTCRtpReceiver"));
        };
        let Some(track) = unwrap_cpp_object(event_init_dict.track, web_media_capture_media_stream_track_from_wrapper)
        else {
            return Err(Exception::type_error("track is not a MediaStreamTrack"));
        };
        let Some(transceiver) = unwrap_cpp_object(event_init_dict.transceiver, web_rtc_rtp_transceiver_from_wrapper)
        else {
            return Err(Exception::type_error("transceiver is not an RTCRtpTransceiver"));
        };
        let streams = MarkedVec::with_capacity(cx.vm(), event_init_dict.streams.len());
        for stream in event_init_dict.streams.values().iter() {
            let Some(stream) = unwrap_cpp_object(*stream, web_audio_media_source_stream_from_wrapper) else {
                return Err(Exception::type_error("streams contains a non-MediaStream object"));
            };
            streams.push(stream);
        }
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
    pub(crate) fn receiver(&self, cx: &mut CallContext) -> WebIdlResult<CppInterface> {
        Ok(wrap_cpp_object(cx, &self.receiver, web_rtc_rtp_receiver_wrap))
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtctrackevent-track
    pub(crate) fn track(&self, cx: &mut CallContext) -> WebIdlResult<CppInterface> {
        Ok(wrap_cpp_object(
            cx,
            &self.track,
            web_media_capture_media_stream_track_wrap,
        ))
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtctrackevent-streams
    pub(crate) fn streams<'vm>(&self, cx: &mut CallContext<'vm>) -> WebIdlResult<MarkedVec<'vm, CppInterface>> {
        let streams = MarkedVec::with_capacity(cx.vm(), self.streams.len());
        for stream in &self.streams {
            streams.push(wrap_cpp_object(cx, stream, web_audio_media_source_stream_wrap));
        }
        Ok(streams)
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtctrackevent-transceiver
    pub(crate) fn transceiver(&self, cx: &mut CallContext) -> WebIdlResult<CppInterface> {
        Ok(wrap_cpp_object(cx, &self.transceiver, web_rtc_rtp_transceiver_wrap))
    }
}

/// The Event of a new track event in the realm, for an RTCPeerConnection to fire, of the receiver, the track, the
/// streams and the transceiver.
///
/// # Safety
///
/// The receiver, the track, the transceiver and the `stream_count` streams at `streams` must be live cells of their
/// classes, which the caller keeps alive for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_rtc_track_event_create(
    vm: &Vm,
    realm: Gc<Realm>,
    receiver: *mut c_void,
    track: *mut c_void,
    streams: *const *mut c_void,
    stream_count: usize,
    transceiver: *mut c_void,
) -> *mut c_void {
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
        stream_cells.push(unsafe { CppCell::from_raw(stream) });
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
