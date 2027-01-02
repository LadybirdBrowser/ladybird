/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! WebRTC, https://w3c.github.io/webrtc-pc/, and WebRTC Encoded Transform,
//! https://w3c.github.io/webrtc-encoded-transform/

pub(crate) mod agent;
mod encoded_streams;
mod frame_source_log;
mod helper_connection;
pub(crate) mod key_frame_request_event;
mod peer_connection_events;
mod peer_connection_media;
mod remote_tracks;
pub(crate) mod rtc_certificate;
pub(crate) mod rtc_data_channel;
pub(crate) mod rtc_data_channel_event;
pub(crate) mod rtc_dtls_transport;
pub(crate) mod rtc_encoded_audio_frame;
pub(crate) mod rtc_encoded_video_frame;
pub(crate) mod rtc_error;
pub(crate) mod rtc_error_event;
pub(crate) mod rtc_ice_candidate;
pub(crate) mod rtc_ice_transport;
pub(crate) mod rtc_peer_connection;
pub(crate) mod rtc_peer_connection_ice_error_event;
pub(crate) mod rtc_peer_connection_ice_event;
mod rtc_rtp_capabilities;
pub(crate) mod rtc_rtp_receiver;
pub(crate) mod rtc_rtp_script_transform;
pub(crate) mod rtc_rtp_script_transformer;
pub(crate) mod rtc_rtp_sender;
pub(crate) mod rtc_rtp_transceiver;
pub(crate) mod rtc_sctp_transport;
pub(crate) mod rtc_session_description;
pub(crate) mod rtc_stats_report;
pub(crate) mod rtc_track_event;
pub(crate) mod rtc_transform_event;
pub(crate) mod rtcdtmf_sender;
pub(crate) mod rtcdtmf_tone_change_event;
pub(crate) mod rtcs_frame_receiver_transform;
pub(crate) mod rtcs_frame_sender_transform;
pub(crate) mod s_frame_decrypter_stream;
pub(crate) mod s_frame_encrypter_stream;
pub(crate) mod s_frame_transform_error_event;
