/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCRtpReceiver, https://w3c.github.io/webrtc-pc/#rtcrtpreceiver-interface
//!
//! NB: C++ decodes the media of a receiver and gives it to its track, see WebRTC/RTCPeerConnection.cpp.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::VecDeque;

use ak::Utf16String;
use libjs_rust::api::{GcRefCell, Trace, Vm};

use super::rtc_rtp_capabilities::capabilities_for_receiving;
use super::rtc_rtp_script_transform::{RTCRtpReceiverTransform, RTCRtpScriptTransform};
use super::rtc_rtp_sender::RTCRtpCapabilities;
use crate::bindings::WebIdlResult;
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_from_abi, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::html::timers::unsafe_shared_current_time;
use crate::media_capture::media_stream::MediaStream;
use crate::media_capture::media_stream_track::{AnyMediaStreamTrack, MediaStreamTrack, MediaStreamTrackKind};
use crate::navigation_timing::performance_timing::estimated_monotonic_time_of_the_unix_epoch;

unsafe extern "C" {
    /// The ID of the task that the main thread's event loop is running, or 0 if it is running none.
    safe fn web_rtc_rtp_receiver_currently_running_task() -> u64;
    /// Lets go of a reference to a MediaCapture::EncodedVideoSource.
    fn web_rtc_rtp_receiver_release_encoded_video_source(source: NonNull<c_void>);
}

/// How long a source stays listed after its last frame was delivered, in milliseconds.
const SOURCE_LIFETIME: f64 = 10_000.0;

const MAXIMUM_PENDING_FRAMES: usize = 256;

// https://w3c.github.io/webrtc-pc/#dom-rtcrtpcontributingsource
#[derive(Clone)]
pub(crate) struct RTCRtpContributingSource {
    pub(crate) audio_level: Option<f64>,
    pub(crate) rtp_timestamp: u32,
    pub(crate) source: u32,
    pub(crate) timestamp: f64,
}

// https://w3c.github.io/webrtc-pc/#dom-rtcrtpsynchronizationsource
pub(crate) struct RTCRtpSynchronizationSource {
    pub(crate) parent: RTCRtpContributingSource,
}

/// The sources of a frame that was received, but not delivered to the track yet.
struct FrameSources {
    ssrc: u32,
    rtp_timestamp: u32,
    csrcs: Vec<u32>,
    audio_level: Option<u8>,
    csrc_levels: Vec<u8>,
}

/// A reference to a MediaCapture::EncodedVideoSource, which this owns.
struct CppEncodedVideoSource(NonNull<c_void>);

impl Drop for CppEncodedVideoSource {
    fn drop(&mut self) {
        // SAFETY: This owns the reference.
        unsafe { web_rtc_rtp_receiver_release_encoded_video_source(self.0) };
    }
}

// https://w3c.github.io/webrtc-pc/#rtcrtpreceiver-interface
#[derive(Trace)]
pub(crate) struct RTCRtpReceiver {
    #[gc(untraced)]
    pending_frames: RefCell<VecDeque<FrameSources>>,
    #[gc(untraced)]
    contributing_sources: RefCell<Vec<RTCRtpContributingSource>>,
    #[gc(untraced)]
    synchronization_sources: RefCell<Vec<RTCRtpContributingSource>>,
    /// The task that last asked for the sources, for the rest of which they stay the same.
    #[gc(untraced)]
    last_query_task: Cell<Option<u64>>,

    // [[ReceiverTrack]]
    track: AnyMediaStreamTrack,

    transform: Cell<Option<RTCRtpReceiverTransform>>,

    // [[AssociatedRemoteMediaStreams]]
    associated_remote_streams: GcRefCell<Vec<Ref<MediaStream>>>,

    /// What the receiver receives video from, which its track and that track's clones share. It goes on giving the
    /// clones frames once the receiver's own track is stopped.
    #[gc(untraced)]
    encoded_video_source: RefCell<Option<CppEncodedVideoSource>>,
}

impl Wrappable for RTCRtpReceiver {}

impl RTCRtpReceiver {
    fn create(vm: &Vm, kind: MediaStreamTrackKind) -> Ref<Self> {
        let track = MediaStreamTrack::create(vm, kind, Utf16String::default(), false);
        allocate(vm, |_| Self {
            pending_frames: RefCell::default(),
            contributing_sources: RefCell::default(),
            synchronization_sources: RefCell::default(),
            last_query_task: Cell::new(None),
            track: AnyMediaStreamTrack::MediaStreamTrack(track),
            transform: Cell::new(None),
            associated_remote_streams: GcRefCell::default(),
            encoded_video_source: RefCell::new(None),
        })
    }

    pub(super) fn track_value(&self) -> AnyMediaStreamTrack {
        self.track
    }

    fn received_frame(&self, frame: FrameSources) {
        // A script transform can discard frames or return them later.
        let mut pending_frames = self.pending_frames.borrow_mut();
        if pending_frames.len() >= MAXIMUM_PENDING_FRAMES {
            pending_frames.pop_front();
        }
        pending_frames.push_back(frame);
    }

    fn delivered_frame(&self, ssrc: u32, rtp_timestamp: u32, timestamp: f64) {
        let mut pending_frames = self.pending_frames.borrow_mut();
        let Some(index) = pending_frames
            .iter()
            .position(|frame| frame.ssrc == ssrc && frame.rtp_timestamp == rtp_timestamp)
        else {
            return;
        };
        let frame = pending_frames.remove(index).expect("the frame is at the index");

        let update = |sources: &RefCell<Vec<RTCRtpContributingSource>>, id: u32, level: Option<u8>| {
            let mut sources = sources.borrow_mut();
            sources.retain(|item| item.source != id && item.timestamp >= timestamp - SOURCE_LIFETIME);
            let audio_level = level.map(|level| match level {
                127 => 0.0,
                level => ak::math::pow(10.0, -f64::from(level) / 20.0),
            });
            let source = RTCRtpContributingSource {
                audio_level,
                rtp_timestamp,
                source: id,
                timestamp,
            };
            sources.insert(0, source);
        };
        update(&self.synchronization_sources, frame.ssrc, frame.audio_level);
        for (index, &csrc) in frame.csrcs.iter().enumerate() {
            update(&self.contributing_sources, csrc, frame.csrc_levels.get(index).copied());
        }
    }

    fn expire_sources(&self) {
        let task = web_rtc_rtp_receiver_currently_running_task();
        let task = (task != 0).then_some(task);
        if task.is_some() && self.last_query_task.get() == task {
            return;
        }
        self.last_query_task.set(task);

        let now = unsafe_shared_current_time() - estimated_monotonic_time_of_the_unix_epoch();
        let cutoff = now - SOURCE_LIFETIME;
        for sources in [&self.contributing_sources, &self.synchronization_sources] {
            sources.borrow_mut().retain(|item| item.timestamp >= cutoff);
        }
    }

    fn script_transform(&self) -> Option<Ref<RTCRtpScriptTransform>> {
        match self.transform.get() {
            Some(RTCRtpReceiverTransform::RTCRtpScriptTransform(transform)) => Some(transform),
            Some(RTCRtpReceiverTransform::RTCSFrameReceiverTransform(_)) | None => None,
        }
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcrtpreceiver-track
    pub(crate) fn track(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<AnyMediaStreamTrack> {
        Ok(self.track)
    }

    /// https://w3c.github.io/webrtc-encoded-transform/#dom-rtcrtpreceiver-transform
    pub(crate) fn transform(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<RTCRtpReceiverTransform>> {
        Ok(self.transform.get())
    }

    /// https://w3c.github.io/webrtc-encoded-transform/#dom-rtcrtpreceiver-transform
    pub(crate) fn set_transform(
        &self,
        _: &BrandedCallContext<'_>,
        value: Option<RTCRtpReceiverTransform>,
    ) -> WebIdlResult<()> {
        if let Some(RTCRtpReceiverTransform::RTCRtpScriptTransform(new_script_transform)) = value {
            new_script_transform.take_owner()?;
        }
        if let Some(old_script_transform) = self.script_transform() {
            old_script_transform.detach();
        }
        self.transform.set(value);
        Ok(())
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcrtpreceiver-getcapabilities
    pub(crate) fn get_capabilities(
        _: &BrandedCallContext<'_>,
        kind: Utf16String,
    ) -> WebIdlResult<Option<RTCRtpCapabilities>> {
        Ok(capabilities_for_receiving(&kind))
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcrtpreceiver-getcontributingsources
    pub(crate) fn get_contributing_sources(
        &self,
        _: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Vec<RTCRtpContributingSource>> {
        self.expire_sources();
        Ok(self.contributing_sources.borrow().clone())
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcrtpreceiver-getsynchronizationsources
    pub(crate) fn get_synchronization_sources(
        &self,
        _: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Vec<RTCRtpSynchronizationSource>> {
        self.expire_sources();
        let sources = self.synchronization_sources.borrow();
        Ok(sources
            .iter()
            .cloned()
            .map(|parent| RTCRtpSynchronizationSource { parent })
            .collect())
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_receiver_create(kind: MediaStreamTrackKind) -> *mut c_void {
    cell_into_abi(RTCRtpReceiver::create(Vm::of_this_thread(), kind))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_receiver_track(receiver: &InterfaceCell) -> *mut c_void {
    receiver.implementation::<RTCRtpReceiver>().track.as_abi()
}

/// Notes the sources of a frame that the receiver received. A negative audio level stands for none.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_receiver_received_frame(
    receiver: &InterfaceCell,
    ssrc: u32,
    rtp_timestamp: u32,
    csrcs: ak::Span<'_, u32>,
    audio_level: i32,
    csrc_levels: ak::Span<'_, u8>,
) {
    receiver
        .implementation::<RTCRtpReceiver>()
        .received_frame(FrameSources {
            ssrc,
            rtp_timestamp,
            csrcs: csrcs.as_slice().to_vec(),
            audio_level: u8::try_from(audio_level).ok(),
            csrc_levels: csrc_levels.as_slice().to_vec(),
        });
}

/// Lists the sources of a frame that was delivered to the receiver's track at the time.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_receiver_delivered_frame(
    receiver: &InterfaceCell,
    ssrc: u32,
    rtp_timestamp: u32,
    timestamp: f64,
) {
    receiver
        .implementation::<RTCRtpReceiver>()
        .delivered_frame(ssrc, rtp_timestamp, timestamp);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_receiver_has_transform(receiver: &InterfaceCell) -> bool {
    receiver.implementation::<RTCRtpReceiver>().transform.get().is_some()
}

/// The transform of the receiver if it is an RTCRtpScriptTransform, or null.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_receiver_script_transform(receiver: &InterfaceCell) -> *mut c_void {
    let script_transform = receiver.implementation::<RTCRtpReceiver>().script_transform();
    script_transform.map_or(core::ptr::null_mut(), cell_into_abi)
}

/// Calls `callback` with each stream in [[AssociatedRemoteMediaStreams]].
///
/// # Safety
///
/// `context` must be valid for `callback`, which must not set the streams.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_rtc_rtp_receiver_for_each_associated_remote_stream(
    receiver: &InterfaceCell,
    context: *mut c_void,
    callback: unsafe extern "C" fn(*mut c_void, *mut c_void),
) {
    let receiver = receiver.implementation::<RTCRtpReceiver>();
    for &stream in receiver.associated_remote_streams.borrow().iter() {
        // SAFETY: The caller passes a context that is valid for the callback, and the stream is live.
        unsafe { callback(context, cell_into_abi(stream)) };
    }
}

/// # Safety
///
/// The streams must be live cells of MediaStreams.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_rtc_rtp_receiver_set_associated_remote_streams(
    receiver: &InterfaceCell,
    streams: ak::Span<'_, *mut c_void>,
) {
    let receiver = receiver.implementation::<RTCRtpReceiver>();
    let mut associated_remote_streams = receiver.associated_remote_streams.borrow_mut(Vm::of_this_thread());
    associated_remote_streams.clear();
    for &stream in streams.as_slice() {
        // SAFETY: The caller passes live cells.
        associated_remote_streams.push(unsafe { cell_from_abi::<MediaStream>(stream) });
    }
}

/// The MediaCapture::EncodedVideoSource that the receiver receives video from, or null.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_receiver_encoded_video_source(receiver: &InterfaceCell) -> *mut c_void {
    receiver
        .implementation::<RTCRtpReceiver>()
        .encoded_video_source
        .borrow()
        .as_ref()
        .map_or(core::ptr::null_mut(), |source| source.0.as_ptr())
}

/// # Safety
///
/// `source` must be a reference to a MediaCapture::EncodedVideoSource that the caller hands over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_rtc_rtp_receiver_set_encoded_video_source(
    receiver: &InterfaceCell,
    source: NonNull<c_void>,
) {
    receiver
        .implementation::<RTCRtpReceiver>()
        .encoded_video_source
        .replace(Some(CppEncodedVideoSource(source)));
}
