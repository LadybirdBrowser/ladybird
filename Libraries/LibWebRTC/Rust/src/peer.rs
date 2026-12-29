/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! PeerConnection helpers built on top of the `webrtc` crate.

use std::sync::Arc;
use std::task::{Context, Poll};

use anyhow::Result;
use rtc::ice::mdns::MulticastDnsMode;
use rtc::ice::network_type::NetworkType;
use rtc::interceptor::{
    Attribute, Interceptor, NackGeneratorBuilder, NackResponderBuilder, Packet as InterceptorPacket, Slot, StreamInfo,
    TaggedPacket,
};
use rtc::rtp_transceiver::RTCRtpTransceiverDirection;
use rtc::rtp_transceiver::rtp_sender::{
    RTCPFeedback, RTCRtpCodec, RTCRtpCodecParameters, RTCRtpHeaderExtensionCapability, RtpCodecKind,
};
use rtc::sansio::Protocol;
use webrtc::peer_connection::transport::udp_mux::{UDPMux, UDPMuxConnHandle};
use webrtc::peer_connection::{
    MediaEngine, PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler, RTCConfiguration, Registry,
    SettingEngine, SettingEngineBuilder, configure_rtcp_reports, configure_simulcast_extension_headers,
    configure_twcc_receiver_only,
};
use webrtc::runtime::{AsyncUdpSocket, RecvMeta, Transmit};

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

/// The renderer can decode the default webrtc-rs audio codecs except G722 and the video codecs that
/// [`crate::video::FrameAssembler`] can assemble. Registering an RFC 4588 retransmission codec for each
/// video codec gives senders a retransmission stream.
pub fn codecs(kind: RtpCodecKind) -> Vec<RTCRtpCodecParameters> {
    use rtc::peer_connection::configuration::media_engine::{
        MIME_TYPE_H264, MIME_TYPE_OPUS, MIME_TYPE_PCMA, MIME_TYPE_PCMU, MIME_TYPE_RTX, MIME_TYPE_VP8, MIME_TYPE_VP9,
    };

    let codec = |mime_type: &str, clock_rate, channels, sdp_fmtp_line: &str, rtcp_feedback, payload_type| {
        RTCRtpCodecParameters {
            rtp_codec: RTCRtpCodec {
                mime_type: mime_type.to_owned(),
                clock_rate,
                channels,
                sdp_fmtp_line: sdp_fmtp_line.to_owned(),
                rtcp_feedback,
            },
            payload_type,
        }
    };
    if kind == RtpCodecKind::Audio {
        return [
            (MIME_TYPE_OPUS, 48000, 2, "minptime=10;useinbandfec=1", 111),
            (MIME_TYPE_PCMU, 8000, 0, "", 0),
            (MIME_TYPE_PCMA, 8000, 0, "", 8),
        ]
        .into_iter()
        .map(|(mime_type, clock_rate, channels, sdp_fmtp_line, payload_type)| {
            codec(mime_type, clock_rate, channels, sdp_fmtp_line, vec![], payload_type)
        })
        .collect();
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
    let mut codecs = Vec::new();
    for (mime_type, sdp_fmtp_line, payload_type, rtx_payload_type) in video_codecs {
        codecs.push(codec(
            mime_type,
            90000,
            0,
            sdp_fmtp_line,
            video_rtcp_feedback.clone(),
            payload_type,
        ));
        codecs.push(codec(
            MIME_TYPE_RTX,
            90000,
            0,
            &format!("apt={payload_type}"),
            vec![],
            rtx_payload_type,
        ));
    }
    codecs
}

fn media_engine() -> Result<MediaEngine> {
    let mut media_engine = MediaEngine::default();
    for kind in [RtpCodecKind::Audio, RtpCodecKind::Video] {
        for codec in codecs(kind) {
            media_engine.register_codec(codec, kind)?;
        }
    }
    // Required for routing bundled RTP streams to the right transceiver — without these
    // webrtc-rs falls back to "needs simulcast probing" and drops every speech packet.
    for uri in [
        "urn:ietf:params:rtp-hdrext:sdes:mid",
        "urn:ietf:params:rtp-hdrext:sdes:rtp-stream-id",
        "urn:ietf:params:rtp-hdrext:sdes:repaired-rtp-stream-id",
    ] {
        for kind in [RtpCodecKind::Audio, RtpCodecKind::Video] {
            media_engine.register_header_extension(
                RTCRtpHeaderExtensionCapability { uri: uri.to_owned() },
                kind,
                None,
            )?;
        }
    }
    for uri in [
        "urn:ietf:params:rtp-hdrext:ssrc-audio-level",
        "urn:ietf:params:rtp-hdrext:csrc-audio-level",
    ] {
        media_engine.register_header_extension(
            RTCRtpHeaderExtensionCapability { uri: uri.to_owned() },
            RtpCodecKind::Audio,
            Some(RTCRtpTransceiverDirection::Recvonly),
        )?;
    }
    Ok(media_engine)
}

/// Connecting a UDP socket selects the outbound IPv4 address without sending a packet.
fn default_ipv4_address() -> Option<std::net::Ipv4Addr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect(NOWHERE).ok()?;
    match socket.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(address) if !address.is_unspecified() && !address.is_loopback() => Some(address),
        _ => None,
    }
}

fn setting_engine(local_network: LocalNetwork, mdns_address: Option<std::net::Ipv4Addr>) -> SettingEngine {
    SettingEngineBuilder::new()
        .with_multicast_dns_local_ip(mdns_address.map(std::net::IpAddr::V4))
        .with_network_types(vec![NetworkType::Udp4, NetworkType::Udp6])
        // Resolve remote mDNS names even when local addresses are exposed. Peers that cannot resolve
        // our names can still learn our address from connectivity checks.
        .with_multicast_dns_mode(match local_network {
            LocalNetwork::Exposed => MulticastDnsMode::QueryOnly,
            LocalNetwork::Obfuscated => MulticastDnsMode::QueryAndGather,
            LocalNetwork::Unavailable => MulticastDnsMode::Disabled,
        })
        .build()
}

pub fn asks_for_key_frame(packet: &dyn rtc::rtcp::Packet) -> bool {
    use rtc::rtcp::payload_feedbacks::full_intra_request::FullIntraRequest;
    use rtc::rtcp::payload_feedbacks::picture_loss_indication::PictureLossIndication;
    let packet = packet.as_any();
    packet.is::<PictureLossIndication>() || packet.is::<FullIntraRequest>()
}

/// webrtc-rs only delivers RTCP to the application if an interceptor marks it for delivery.
/// Forward key frame requests to the sender after the other interceptors have processed the packet.
#[derive(Default)]
struct KeyFrameRequestForwarder {
    read_queue: std::collections::VecDeque<TaggedPacket>,
    write_queue: std::collections::VecDeque<TaggedPacket>,
}

impl Protocol<TaggedPacket, TaggedPacket, ()> for KeyFrameRequestForwarder {
    type Rout = TaggedPacket;
    type Wout = TaggedPacket;
    type Eout = ();
    type Error = rtc::shared::error::Error;
    type Time = std::time::Instant;

    fn handle_read(&mut self, mut message: TaggedPacket) -> Result<(), Self::Error> {
        if let InterceptorPacket::Rtcp(packets) = &message.message.packet {
            let requests: Vec<_> = packets
                .iter()
                .filter(|packet| asks_for_key_frame(packet.as_ref()))
                .cloned()
                .collect();
            if requests.is_empty() {
                return Ok(());
            }
            message.message.packet = InterceptorPacket::Rtcp(requests);
            message.message.add(Attribute::DeliverToApplication);
        }
        self.read_queue.push_back(message);
        Ok(())
    }

    fn poll_read(&mut self) -> Option<Self::Rout> {
        self.read_queue.pop_front()
    }

    fn handle_write(&mut self, message: TaggedPacket) -> Result<(), Self::Error> {
        self.write_queue.push_back(message);
        Ok(())
    }

    fn poll_write(&mut self) -> Option<Self::Wout> {
        self.write_queue.pop_front()
    }
}

impl Interceptor for KeyFrameRequestForwarder {
    fn bind_local_stream(&mut self, _: &StreamInfo) {}
    fn unbind_local_stream(&mut self, _: &StreamInfo) {}
    fn bind_remote_stream(&mut self, _: &StreamInfo) {}
    fn unbind_remote_stream(&mut self, _: &StreamInfo) {}
}

/// A documentation address (RFC 5737) for sockets without network access.
const NOWHERE: std::net::SocketAddr =
    std::net::SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 1)), 9);

/// Discards outgoing datagrams and never receives any.
#[derive(Debug)]
struct NowhereSocket;

impl AsyncUdpSocket for NowhereSocket {
    fn local_addr(&self) -> std::io::Result<std::net::SocketAddr> {
        Ok(NOWHERE)
    }

    fn poll_send(&self, _: &mut Context<'_>, transmit: &Transmit<'_>) -> Poll<std::io::Result<usize>> {
        Poll::Ready(Ok(transmit.contents.len()))
    }

    fn poll_recv(
        &self,
        _: &mut Context<'_>,
        _: &mut [std::io::IoSliceMut<'_>],
        _: &mut [RecvMeta],
    ) -> Poll<std::io::Result<usize>> {
        Poll::Pending
    }
}

/// webrtc-rs requires a socket even for connections without network access.
#[derive(Debug)]
struct NowhereMux;

impl UDPMux for NowhereMux {
    fn local_addr(&self) -> std::io::Result<std::net::SocketAddr> {
        Ok(NOWHERE)
    }

    fn register_conn(&self) -> std::io::Result<(UDPMuxConnHandle, Arc<dyn AsyncUdpSocket>)> {
        Ok((UDPMuxConnHandle::new(0), Arc::new(NowhereSocket)))
    }

    fn add_ufrag(&self, _: UDPMuxConnHandle, _: &str, _: &str) -> std::io::Result<()> {
        Ok(())
    }

    fn remove_ufrag(&self, _: &str) {}

    fn remove_conn(&self, _: UDPMuxConnHandle) {}

    fn close(&self) {}

    fn dropped_datagrams(&self, _: UDPMuxConnHandle) -> u64 {
        0
    }
}

pub type SharedPeerConnection = Arc<dyn PeerConnection>;

/// Exposed connections bind all interfaces. Obfuscated connections bind only the outbound IPv4
/// address, if available. Connections without network access use a dummy socket.
pub async fn new_peer_connection(
    local_network: LocalNetwork,
    configuration: RTCConfiguration,
    handler: Arc<dyn PeerConnectionEventHandler>,
) -> Result<SharedPeerConnection> {
    let mut media_engine = media_engine()?;
    // Match register_default_interceptors(), but limit NACKs to the frame assembler's reorder window.
    // Video codecs already advertise NACK support. Forward key frame requests last so all other
    // interceptors see the full RTCP packet.
    let registry = Registry::new()
        .with(Slot::NackResponder, NackResponderBuilder::new().build())
        .with(
            Slot::NackGenerator,
            NackGeneratorBuilder::new()
                .with_size(crate::video::MAX_LATE_PACKETS)
                .build(),
        );
    configure_simulcast_extension_headers(&mut media_engine)?;
    let registry = configure_twcc_receiver_only(registry, &mut media_engine)?;
    let registry = configure_rtcp_reports(registry).with(Slot::from(14_000), KeyFrameRequestForwarder::default());
    // webrtc-rs can hide only one address behind an mDNS name. Bind only that address.
    let mdns_address = match local_network {
        LocalNetwork::Obfuscated => default_ipv4_address(),
        LocalNetwork::Exposed | LocalNetwork::Unavailable => None,
    };
    let builder = PeerConnectionBuilder::new()
        .with_configuration(configuration)
        .with_media_engine(media_engine)
        .with_interceptor_registry(registry)
        .with_setting_engine(setting_engine(local_network, mdns_address))
        .with_handler(handler);
    let builder = match local_network {
        // The service filters out the candidate gathered for NowhereMux.
        LocalNetwork::Unavailable => builder.with_udp_mux(Arc::new(NowhereMux)),
        LocalNetwork::Exposed => builder.with_udp_addrs(vec!["0.0.0.0:0".to_owned(), "[::]:0".to_owned()]),
        LocalNetwork::Obfuscated => match mdns_address {
            Some(address) => builder.with_udp_addrs(vec![format!("{address}:0")]),
            // Without an outbound IPv4 address, there is no host candidate to obfuscate.
            None => builder.with_udp_mux(Arc::new(NowhereMux)),
        },
    };
    let pc = builder.build().await?;
    Ok(Arc::new(pc))
}
