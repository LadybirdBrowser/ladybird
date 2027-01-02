/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The media of a peer connection, which C++ carries between the tracks of its senders and receivers and the WebRTC
//! helper, see WebRTC/PeerConnectionMedia.cpp.

use core::ffi::c_void;

use libjs_rust::api::Trace;
use libwebrtcclient_rust::webrtc_client_client::messages;

use super::rtc_rtp_receiver::RTCRtpReceiver;
use super::rtc_rtp_sender::RTCRtpSender;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::{Ref, cell_from_abi, cell_into_abi};

unsafe extern "C" {
    fn web_rtc_peer_connection_media_create(settings_object: *mut c_void, pc_id: u64) -> *mut c_void;
    fn web_rtc_peer_connection_media_close(media: *mut c_void);
    fn web_rtc_peer_connection_media_on_sender_track_changed(media: *mut c_void, sender: *mut c_void);
    fn web_rtc_peer_connection_media_on_sender_transform_changed(media: *mut c_void, sender: *mut c_void);
    fn web_rtc_peer_connection_media_stop_sender(media: *mut c_void, sender: *mut c_void);
    fn web_rtc_peer_connection_media_request_key_frames_for_all_outgoing_video(media: *mut c_void);
    fn web_rtc_peer_connection_media_start_receiving(media: *mut c_void, receiver_id: u64, receiver: *mut c_void);
    /// The receiver if that leaves it with nothing to receive, or null.
    fn web_rtc_peer_connection_media_stop_receiving(media: *mut c_void, receiver_id: u64) -> *mut c_void;
    fn web_rtc_peer_connection_media_on_sender_track_ready(media: *mut c_void, sender_id: u64, ssrc: u32);
    fn web_rtc_peer_connection_media_on_video_sender_codec(
        media: *mut c_void,
        sender_id: u64,
        codec: ak::Span<'_, u8>,
        payload_type: u8,
    );
    fn web_rtc_peer_connection_media_on_key_frame_requested(media: *mut c_void, sender_id: u64);
    fn web_rtc_peer_connection_media_on_encoded_video_frame_received(
        media: *mut c_void,
        receiver_id: u64,
        ssrc: u32,
        csrcs: ak::Span<'_, u32>,
        rtp_timestamp: u32,
        payload_type: u8,
        codec: ak::Span<'_, u8>,
        is_key_frame: bool,
        payload: ak::Span<'_, u8>,
    );
    fn web_rtc_peer_connection_media_decoded_video_frames(
        media: *mut c_void,
        ssrc: u32,
        frames: *mut u64,
        key_frames: *mut u64,
    );
}

/// A WebRTC::PeerConnectionMedia, which this keeps alive.
#[derive(Clone, Trace)]
pub(super) struct CppPeerConnectionMedia(CppCell);

// SAFETY (of the calls below): The cell is live, as are the senders and receivers, and C++ keeps none of the spans.
impl CppPeerConnectionMedia {
    /// The media of the connection of the ID, whose relevant global object is that of the settings object.
    pub(super) fn create(settings_object: &CppEnvironmentSettingsObject, pc_id: u64) -> Self {
        // SAFETY: The settings object is live, and C++ returns a live cell.
        Self(unsafe { CppCell::from_raw(web_rtc_peer_connection_media_create(settings_object.as_ptr(), pc_id)) })
    }

    pub(super) fn close(&self) {
        // SAFETY: See above.
        unsafe { web_rtc_peer_connection_media_close(self.0.as_ptr()) };
    }

    pub(super) fn on_sender_track_changed(&self, sender: Ref<RTCRtpSender>) {
        // SAFETY: See above.
        unsafe { web_rtc_peer_connection_media_on_sender_track_changed(self.0.as_ptr(), cell_into_abi(sender)) };
    }

    pub(super) fn on_sender_transform_changed(&self, sender: Ref<RTCRtpSender>) {
        // SAFETY: See above.
        unsafe { web_rtc_peer_connection_media_on_sender_transform_changed(self.0.as_ptr(), cell_into_abi(sender)) };
    }

    pub(super) fn stop_sender(&self, sender: Ref<RTCRtpSender>) {
        // SAFETY: See above.
        unsafe { web_rtc_peer_connection_media_stop_sender(self.0.as_ptr(), cell_into_abi(sender)) };
    }

    pub(super) fn request_key_frames_for_all_outgoing_video(&self) {
        // SAFETY: See above.
        unsafe { web_rtc_peer_connection_media_request_key_frames_for_all_outgoing_video(self.0.as_ptr()) };
    }

    /// A receiver can be given another source, under another ID, before the one it had is over.
    pub(super) fn start_receiving(&self, receiver_id: u64, receiver: Ref<RTCRtpReceiver>) {
        // SAFETY: See above.
        unsafe {
            web_rtc_peer_connection_media_start_receiving(self.0.as_ptr(), receiver_id, cell_into_abi(receiver));
        }
    }

    /// Returns the receiver if that leaves it with nothing to receive.
    pub(super) fn stop_receiving(&self, receiver_id: u64) -> Option<Ref<RTCRtpReceiver>> {
        // SAFETY: See above.
        let receiver = unsafe { web_rtc_peer_connection_media_stop_receiving(self.0.as_ptr(), receiver_id) };
        // SAFETY: C++ returns a live receiver, or null.
        (!receiver.is_null()).then(|| unsafe { cell_from_abi(receiver) })
    }

    pub(super) fn on_sender_track_ready(&self, sender_id: u64, ssrc: u32) {
        // SAFETY: See above.
        unsafe { web_rtc_peer_connection_media_on_sender_track_ready(self.0.as_ptr(), sender_id, ssrc) };
    }

    pub(super) fn on_video_sender_codec(&self, message: &messages::OnVideoSenderCodec) {
        // SAFETY: See above.
        unsafe {
            web_rtc_peer_connection_media_on_video_sender_codec(
                self.0.as_ptr(),
                message.sender_id,
                ak::Span::new(message.codec.as_bytes()),
                message.payload_type,
            );
        }
    }

    pub(super) fn on_key_frame_requested(&self, sender_id: u64) {
        // SAFETY: See above.
        unsafe { web_rtc_peer_connection_media_on_key_frame_requested(self.0.as_ptr(), sender_id) };
    }

    pub(super) fn on_encoded_video_frame_received(&self, message: &messages::OnEncodedVideoFrame) {
        // SAFETY: See above.
        unsafe {
            web_rtc_peer_connection_media_on_encoded_video_frame_received(
                self.0.as_ptr(),
                message.receiver_id,
                message.ssrc,
                ak::Span::new(&message.csrcs),
                message.rtp_timestamp,
                message.payload_type,
                ak::Span::new(message.codec.as_bytes()),
                message.is_key_frame,
                ak::Span::new(&message.payload),
            );
        }
    }

    /// The frames, and the key frames among them, that the track of the receiver of the SSRC got.
    pub(super) fn decoded_video_frames(&self, ssrc: u32) -> (u64, u64) {
        let (mut frames, mut key_frames) = (0, 0);
        // SAFETY: See above.
        unsafe {
            web_rtc_peer_connection_media_decoded_video_frames(self.0.as_ptr(), ssrc, &mut frames, &mut key_frames)
        };
        (frames, key_frames)
    }
}
