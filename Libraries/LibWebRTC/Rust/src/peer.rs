/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! PeerConnection helpers built on top of the `webrtc` crate.

use std::sync::Arc;

use anyhow::Result;
use webrtc::api::API;
use webrtc::api::APIBuilder;
use webrtc::api::interceptor_registry::{configure_rtcp_reports, configure_twcc_receiver_only};
use webrtc::api::media_engine::MediaEngine;
use webrtc::api::setting_engine::SettingEngine;
use webrtc::ice::mdns::MulticastDnsMode;
use webrtc::ice::network_type::NetworkType;
use webrtc::interceptor::nack::generator::Generator;
use webrtc::interceptor::nack::responder::Responder;
use webrtc::interceptor::registry::Registry;
use webrtc::interceptor::{Interceptor, InterceptorBuilder};
use webrtc::peer_connection::RTCPeerConnection;
use webrtc::peer_connection::configuration::RTCConfiguration;
use webrtc::rtp_transceiver::rtp_codec::{RTCRtpHeaderExtensionCapability, RTCRtpParameters, RTPCodecType};
use webrtc::rtp_transceiver::rtp_sender::RTCRtpSender;
use webrtc::track::track_local::TrackLocal;

use crate::retransmissions::RetransmissionReceiverBuilder;
use crate::video::MAX_LATE_PACKETS;

/// What a peer connection's ICE agent may reveal about, and do on, the local network.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalNetwork {
    /// Host candidates carry the interfaces' addresses.
    Exposed,
    /// Host candidates carry random mDNS names instead, so pages can't learn local addresses.
    /// https://datatracker.ietf.org/doc/html/draft-ietf-mmusic-mdns-ice-candidates
    Obfuscated,
    /// Nothing touches the network, for a helper that has no network access.
    Unavailable,
}

pub fn build_default_api() -> Result<API> {
    build_api(LocalNetwork::Exposed)
}

/// Offers the audio codecs that the renderer can decode, which are those that webrtc-rs does by default except for G722,
/// and the video codecs whose frames [`crate::video::FrameAssembler`] can put together for the renderer to decode.
fn register_codecs(media_engine: &mut MediaEngine) -> Result<()> {
    use webrtc::api::media_engine::{
        MIME_TYPE_H264, MIME_TYPE_OPUS, MIME_TYPE_PCMA, MIME_TYPE_PCMU, MIME_TYPE_VP8, MIME_TYPE_VP9,
    };
    use webrtc::rtp_transceiver::RTCPFeedback;
    use webrtc::rtp_transceiver::rtp_codec::{RTCRtpCodecCapability, RTCRtpCodecParameters};

    const MIME_TYPE_RTX: &str = "video/rtx";

    let audio_codecs = [
        (MIME_TYPE_OPUS, 48000, 2, "minptime=10;useinbandfec=1", 111),
        (MIME_TYPE_PCMU, 8000, 0, "", 0),
        (MIME_TYPE_PCMA, 8000, 0, "", 8),
    ];
    for (mime_type, clock_rate, channels, sdp_fmtp_line, payload_type) in audio_codecs {
        media_engine.register_codec(
            RTCRtpCodecParameters {
                capability: RTCRtpCodecCapability {
                    mime_type: mime_type.to_owned(),
                    clock_rate,
                    channels,
                    sdp_fmtp_line: sdp_fmtp_line.to_owned(),
                    rtcp_feedback: vec![],
                },
                payload_type,
                ..Default::default()
            },
            RTPCodecType::Audio,
        )?;
    }

    let video_rtcp_feedback: Vec<RTCPFeedback> = [("goog-remb", ""), ("ccm", "fir"), ("nack", ""), ("nack", "pli")]
        .into_iter()
        .map(|(typ, parameter)| RTCPFeedback {
            typ: typ.to_owned(),
            parameter: parameter.to_owned(),
        })
        .collect();
    let video_codecs = [
        (MIME_TYPE_VP8, "", 96, 97),
        (MIME_TYPE_VP9, "profile-id=0", 98, 99),
        (
            MIME_TYPE_H264,
            "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42001f",
            102,
            121,
        ),
        (
            MIME_TYPE_H264,
            "level-asymmetry-allowed=1;packetization-mode=0;profile-level-id=42001f",
            127,
            120,
        ),
        (
            MIME_TYPE_H264,
            "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f",
            125,
            107,
        ),
        (
            MIME_TYPE_H264,
            "level-asymmetry-allowed=1;packetization-mode=0;profile-level-id=42e01f",
            108,
            109,
        ),
        (
            MIME_TYPE_H264,
            "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=640032",
            123,
            118,
        ),
    ];
    for (mime_type, sdp_fmtp_line, payload_type, rtx_payload_type) in video_codecs {
        media_engine.register_codec(
            RTCRtpCodecParameters {
                capability: RTCRtpCodecCapability {
                    mime_type: mime_type.to_owned(),
                    clock_rate: 90000,
                    channels: 0,
                    sdp_fmtp_line: sdp_fmtp_line.to_owned(),
                    rtcp_feedback: video_rtcp_feedback.clone(),
                },
                payload_type,
                ..Default::default()
            },
            RTPCodecType::Video,
        )?;
        // Associate each codec with its RFC 4588 retransmission payload type.
        media_engine.register_codec(
            RTCRtpCodecParameters {
                capability: RTCRtpCodecCapability {
                    mime_type: MIME_TYPE_RTX.to_owned(),
                    clock_rate: 90000,
                    channels: 0,
                    sdp_fmtp_line: format!("apt={payload_type}"),
                    rtcp_feedback: vec![],
                },
                payload_type: rtx_payload_type,
                ..Default::default()
            },
            RTPCodecType::Video,
        )?;
    }
    Ok(())
}

const LOG2_OF_MAX_LATE_PACKETS: u8 = MAX_LATE_PACKETS.ilog2() as u8;
const _: () = assert!(MAX_LATE_PACKETS.is_power_of_two());

pub fn build_api(local_network: LocalNetwork) -> Result<API> {
    let (builder, registry) = api_builder(local_network)?;
    Ok(builder.with_interceptor_registry(registry).build())
}

const SDES_MID_URI: &str = "urn:ietf:params:rtp-hdrext:sdes:mid";

type Interceptors = Arc<dyn Interceptor + Send + Sync>;

struct SharedInterceptors(Interceptors);

impl InterceptorBuilder for SharedInterceptors {
    fn build(&self, _: &str) -> Result<Interceptors, webrtc::interceptor::Error> {
        Ok(self.0.clone())
    }
}

pub(crate) struct SenderFactory {
    settings: Arc<SettingEngine>,
    interceptors: Interceptors,
}

impl SenderFactory {
    pub async fn create_peer(
        local_network: LocalNetwork,
        config: RTCConfiguration,
    ) -> Result<(Arc<RTCPeerConnection>, Arc<Self>)> {
        let (builder, registry) = api_builder(local_network)?;
        let interceptors = registry.build("")?;
        let mut shared = Registry::new();
        shared.add(Box::new(SharedInterceptors(interceptors.clone())));
        let api = builder.with_interceptor_registry(shared).build();
        let pc = api.new_peer_connection(config).await?;
        let factory = Self {
            settings: api.setting_engine(),
            interceptors,
        };
        Ok((Arc::new(pc), Arc::new(factory)))
    }

    pub async fn create_sender(
        &self,
        sender: &RTCRtpSender,
        track: Arc<dyn TrackLocal + Send + Sync>,
        negotiated: &RTCRtpParameters,
    ) -> Result<Arc<RTCRtpSender>> {
        let kind = track.kind();
        let mut media = MediaEngine::default();
        for codec in &negotiated.codecs {
            media.register_codec(codec.clone(), kind)?;
        }
        // A media engine numbers the extensions that it's given from 1 in order, so placeholders take the numbers below the
        // one that was negotiated for the MID. It's the only extension that a track adds to its packets.
        let mid = negotiated
            .header_extensions
            .iter()
            .find(|extension| extension.uri == SDES_MID_URI);
        if let Some(mid) = mid.filter(|extension| (1..15).contains(&extension.id)) {
            for id in 1..=mid.id {
                let uri = if id == mid.id {
                    mid.uri.clone()
                } else {
                    format!("urn:x-unused:{id}")
                };
                media.register_header_extension(RTCRtpHeaderExtensionCapability { uri }, kind, None)?;
            }
        }
        Ok(Arc::new(
            RTCRtpSender::new(
                Some(track),
                kind,
                sender.transport(),
                Arc::new(media),
                self.settings.clone(),
                self.interceptors.clone(),
                false,
            )
            .await,
        ))
    }
}

fn api_builder(local_network: LocalNetwork) -> Result<(APIBuilder, Registry)> {
    let mut media_engine = MediaEngine::default();
    register_codecs(&mut media_engine)?;
    // Required for routing bundled RTP streams to the right transceiver — without these
    // webrtc-rs falls back to "needs simulcast probing" and drops every speech packet.
    for uri in [
        SDES_MID_URI,
        "urn:ietf:params:rtp-hdrext:sdes:rtp-stream-id",
        "urn:ietf:params:rtp-hdrext:sdes:repaired-rtp-stream-id",
    ] {
        media_engine.register_header_extension(
            RTCRtpHeaderExtensionCapability { uri: uri.to_owned() },
            RTPCodecType::Audio,
            None,
        )?;
        media_engine.register_header_extension(
            RTCRtpHeaderExtensionCapability { uri: uri.to_owned() },
            RTPCodecType::Video,
            None,
        )?;
    }
    for uri in [
        "urn:ietf:params:rtp-hdrext:ssrc-audio-level",
        "urn:ietf:params:rtp-hdrext:csrc-audio-level",
    ] {
        media_engine.register_header_extension(
            RTCRtpHeaderExtensionCapability { uri: uri.to_owned() },
            RTPCodecType::Audio,
            Some(webrtc::rtp_transceiver::rtp_transceiver_direction::RTCRtpTransceiverDirection::Recvonly),
        )?;
    }
    let mut registry = webrtc::interceptor::registry::Registry::new();
    // Each interceptor sees what the ones added before it let through. Retransmitted packets are put back among the ones
    // they repeat after the reports on what arrived, and before the generator asks for what is still missing.
    registry.add(Box::new(Responder::builder()));
    let registry = configure_rtcp_reports(registry);
    let mut registry = configure_twcc_receiver_only(registry, &mut media_engine)?;
    registry.add(Box::new(RetransmissionReceiverBuilder));
    registry.add(Box::new(
        Generator::builder().with_log2_size_minus_6(LOG2_OF_MAX_LATE_PACKETS - 6),
    ));
    let mut setting_engine = SettingEngine::default();
    // Restrict ICE to IPv4. Link-local IPv6 binds need a scope id that webrtc-rs
    // doesn't pass through, so any v6 host candidate fails to bind and we end up
    // with no candidate pairs at all.
    setting_engine.set_network_types(vec![NetworkType::Udp4]);
    // Include a retransmission stream and its SDP grouping for each sender.
    setting_engine.enable_sender_rtx(true);
    // Remote mDNS candidates are always resolved; local ones only replace the addresses when asked to. Peers that
    // can't resolve them still learn this side's address from its connectivity checks.
    setting_engine.set_ice_multicast_dns_mode(match local_network {
        LocalNetwork::Exposed => MulticastDnsMode::QueryOnly,
        LocalNetwork::Obfuscated => MulticastDnsMode::QueryAndGather,
        LocalNetwork::Unavailable => MulticastDnsMode::Disabled,
    });
    Ok((
        APIBuilder::new()
            .with_media_engine(media_engine)
            .with_setting_engine(setting_engine),
        registry,
    ))
}

pub async fn new_peer_connection(api: &API, config: RTCConfiguration) -> Result<Arc<RTCPeerConnection>> {
    let pc = api.new_peer_connection(config).await?;
    Ok(Arc::new(pc))
}
