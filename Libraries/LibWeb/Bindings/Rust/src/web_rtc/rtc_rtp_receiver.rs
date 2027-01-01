/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCRtpReceiver, https://w3c.github.io/webrtc-pc/#rtcrtpreceiver-interface
//!
//! NB: C++ gives the media of a receiver to its track, see WebRTC/PeerConnectionMedia.cpp for its video and
//!     WebRTC/IncomingAudioReceiver.cpp for its audio.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use std::sync::Arc;

use ak::Utf16String;
use libjs_rust::api::{GcRefCell, MarkedVec, RecordedCell, Trace, Vm};
use libwebcommon_rust::high_resolution_time::clocks::coarsen_time;

use super::encoded_streams::EncodedStreamsSlot;
use super::frame_source_log::{DeliveredSource, DeliveredSources, FrameSourceLog};
use super::rtc_rtp_capabilities::capabilities_for_receiving;
use super::rtc_rtp_script_transform::{RTCRtpReceiverTransform, RTCRtpScriptTransform};
use super::rtc_rtp_sender::RTCInsertableStreams;
use super::rtc_rtp_sender::RTCRtpCapabilities;
use crate::bindings::WebIdlResult;
use crate::bindings::environment_settings_object::relevant_settings_object;
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::media_capture::media_stream::MediaStream;
use crate::media_capture::media_stream_track::{AnyMediaStreamTrack, MediaStreamTrack, MediaStreamTrackKind};
use crate::navigation_timing::performance_timing::estimated_monotonic_time_of_the_unix_epoch;

unsafe extern "C" {
    /// The ID of the task that the main thread's event loop is running, or 0 if it is running none.
    safe fn web_rtc_rtp_receiver_currently_running_task() -> u64;
    /// Lets go of a reference to a MediaCapture::EncodedVideoSource.
    fn web_rtc_rtp_receiver_release_encoded_video_source(source: NonNull<c_void>);
    /// A reference to a new IncomingAudioReceiver, which takes audio to the track of the receiver.
    fn web_rtc_rtp_receiver_create_incoming_audio(receiver: *mut c_void) -> NonNull<c_void>;
    /// Lets go of a reference to an IncomingAudioReceiver.
    fn web_rtc_rtp_receiver_release_incoming_audio(incoming_audio: NonNull<c_void>);
    fn web_rtc_rtp_receiver_transform_changed(receiver: *mut c_void);
}

// https://w3c.github.io/webrtc-pc/#dom-rtcrtpcontributingsource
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

fn to_dictionaries(sources: &[DeliveredSource], cx: &BrandedCallContext<'_>) -> Vec<RTCRtpContributingSource> {
    let settings_object = relevant_settings_object(cx.realm().global_object());
    let time_origin = settings_object.time_origin();
    let time_origin_timestamp = time_origin - estimated_monotonic_time_of_the_unix_epoch();
    let cross_origin_isolated_capability = settings_object.cross_origin_isolated_capability();
    sources
        .iter()
        .map(|source| RTCRtpContributingSource {
            audio_level: source.audio_level,
            rtp_timestamp: source.rtp_timestamp,
            source: source.id,
            timestamp: time_origin_timestamp
                + (coarsen_time(source.delivered_at, cross_origin_isolated_capability) - time_origin),
        })
        .collect()
}

/// A reference to a MediaCapture::EncodedVideoSource, which this owns.
struct CppEncodedVideoSource(NonNull<c_void>);

impl Drop for CppEncodedVideoSource {
    fn drop(&mut self) {
        // SAFETY: This owns the reference.
        unsafe { web_rtc_rtp_receiver_release_encoded_video_source(self.0) };
    }
}

/// A reference to an IncomingAudioReceiver, which this owns.
struct CppIncomingAudioReceiver(NonNull<c_void>);

impl Drop for CppIncomingAudioReceiver {
    fn drop(&mut self) {
        // SAFETY: This owns the reference.
        unsafe { web_rtc_rtp_receiver_release_incoming_audio(self.0) };
    }
}

// https://w3c.github.io/webrtc-pc/#rtcrtpreceiver-interface
#[derive(Trace)]
pub(crate) struct RTCRtpReceiver {
    /// C++ tells the log of frames from whichever thread has them.
    #[gc(untraced)]
    frame_source_log: Arc<FrameSourceLog>,
    #[gc(untraced)]
    sources_at_last_query: RefCell<DeliveredSources>,
    /// The task that last asked for the sources, for the rest of which they stay the same.
    #[gc(untraced)]
    last_query_task: Cell<Option<u64>>,

    // [[ReceiverTrack]]
    track: AnyMediaStreamTrack,

    transform: RecordedCell<Option<RTCRtpReceiverTransform>>,

    /// An RTCRtpScriptTransform takes precedence over these streams.
    encoded_streams: EncodedStreamsSlot,

    // [[AssociatedRemoteMediaStreams]]
    associated_remote_streams: GcRefCell<Vec<Ref<MediaStream>>>,

    /// What the receiver receives video from, which its track and that track's clones share. It goes on giving the
    /// clones frames once the receiver's own track is stopped.
    #[gc(untraced)]
    encoded_video_source: RefCell<Option<CppEncodedVideoSource>>,

    /// What takes the audio that an audio receiver receives to its track.
    #[gc(untraced)]
    incoming_audio: RefCell<Option<CppIncomingAudioReceiver>>,
}

impl Wrappable for RTCRtpReceiver {}

impl RTCRtpReceiver {
    pub(super) fn create(vm: &Vm, kind: MediaStreamTrackKind) -> Ref<Self> {
        let track = MediaStreamTrack::create(vm, kind, Utf16String::default(), false);
        let receiver = allocate(vm, |_| Self {
            frame_source_log: Arc::default(),
            sources_at_last_query: RefCell::default(),
            last_query_task: Cell::new(None),
            track: AnyMediaStreamTrack::MediaStreamTrack(track),
            transform: RecordedCell::new(None),
            encoded_streams: EncodedStreamsSlot::default(),
            associated_remote_streams: GcRefCell::default(),
            encoded_video_source: RefCell::new(None),
            incoming_audio: RefCell::new(None),
        });
        if kind == MediaStreamTrackKind::Audio {
            // SAFETY: The receiver is live, and C++ hands over the reference that it returns.
            let incoming_audio = unsafe { web_rtc_rtp_receiver_create_incoming_audio(cell_into_abi(receiver)) };
            receiver
                .incoming_audio
                .replace(Some(CppIncomingAudioReceiver(incoming_audio)));
        }
        receiver
    }

    pub(super) fn associated_remote_streams<'vm>(&self, vm: &'vm Vm) -> MarkedVec<'vm, Ref<MediaStream>> {
        let streams = MarkedVec::new(vm);
        streams.extend_from_slice(&self.associated_remote_streams.borrow());
        streams
    }

    pub(super) fn set_associated_remote_streams(&self, vm: &Vm, streams: &[Ref<MediaStream>]) {
        let mut associated_remote_streams = self.associated_remote_streams.borrow_mut(vm);
        associated_remote_streams.clear();
        associated_remote_streams.extend_from_slice(streams);
    }

    pub(super) fn track_value(&self) -> AnyMediaStreamTrack {
        self.track
    }

    fn update_sources(&self) {
        let task = web_rtc_rtp_receiver_currently_running_task();
        let task = (task != 0).then_some(task);
        if task.is_some() && self.last_query_task.get() == task {
            return;
        }
        self.last_query_task.set(task);
        self.sources_at_last_query
            .replace(self.frame_source_log.recently_delivered_sources());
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
        this: &Ref<Self>,
        _: &BrandedCallContext<'_>,
        value: Option<RTCRtpReceiverTransform>,
    ) -> WebIdlResult<()> {
        if let Some(RTCRtpReceiverTransform::RTCRtpScriptTransform(new_script_transform)) = value {
            new_script_transform.take_owner()?;
        }
        if let Some(old_script_transform) = this.script_transform() {
            old_script_transform.detach();
        }
        this.transform.set(value);
        // SAFETY: The receiver is live.
        unsafe { web_rtc_rtp_receiver_transform_changed(cell_into_abi(*this)) };
        Ok(())
    }

    /// Chromium's createEncodedStreams(), see encoded_streams.rs.
    pub(crate) fn create_encoded_streams(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
    ) -> WebIdlResult<RTCInsertableStreams> {
        let streams = this.encoded_streams.create(cx)?;
        // SAFETY: The receiver is live.
        unsafe { web_rtc_rtp_receiver_transform_changed(cell_into_abi(*this)) };
        Ok(streams)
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
        cx: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Vec<RTCRtpContributingSource>> {
        self.update_sources();
        Ok(to_dictionaries(&self.sources_at_last_query.borrow().contributing, cx))
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcrtpreceiver-getsynchronizationsources
    pub(crate) fn get_synchronization_sources(
        &self,
        cx: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Vec<RTCRtpSynchronizationSource>> {
        self.update_sources();
        let sources = to_dictionaries(&self.sources_at_last_query.borrow().synchronization, cx);
        Ok(sources
            .into_iter()
            .map(|parent| RTCRtpSynchronizationSource { parent })
            .collect())
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_receiver_track(receiver: &InterfaceCell) -> *mut c_void {
    receiver.implementation::<RTCRtpReceiver>().track.as_abi()
}

/// A reference to the log of the receiver's frames, which web_rust_rtc_frame_source_log_release() lets go of.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_receiver_acquire_frame_source_log(
    receiver: &InterfaceCell,
) -> *const FrameSourceLog {
    Arc::into_raw(receiver.implementation::<RTCRtpReceiver>().frame_source_log.clone())
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_receiver_has_transform(receiver: &InterfaceCell) -> bool {
    let receiver = receiver.implementation::<RTCRtpReceiver>();
    receiver.transform.get().is_some() || receiver.encoded_streams.exists()
}

/// The transform of the receiver if it is an RTCRtpScriptTransform, or null.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_receiver_script_transform(receiver: &InterfaceCell) -> *mut c_void {
    let script_transform = receiver.implementation::<RTCRtpReceiver>().script_transform();
    script_transform.map_or(core::ptr::null_mut(), cell_into_abi)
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

/// The IncomingAudioReceiver of the receiver, or null if it receives video.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_receiver_incoming_audio(receiver: &InterfaceCell) -> *mut c_void {
    receiver
        .implementation::<RTCRtpReceiver>()
        .incoming_audio
        .borrow()
        .as_ref()
        .map_or(core::ptr::null_mut(), |incoming_audio| incoming_audio.0.as_ptr())
}

/// Returns null until the receiver creates its streams.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_receiver_encoded_streams(receiver: &InterfaceCell) -> *mut c_void {
    receiver.implementation::<RTCRtpReceiver>().encoded_streams.as_ptr()
}
