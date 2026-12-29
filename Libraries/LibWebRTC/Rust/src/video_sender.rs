/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Outgoing RTP tracks for audio and video encoded by the renderer.

use std::sync::Arc;
use std::time::{Duration, Instant};

use rtc::media::Sample;
use rtc::media_stream::MediaStreamTrack;
use rtc::rtp::packetizer::{Packetizer, new_packetizer};
use rtc::rtp::sequence::{Sequencer, new_random_sequencer};
use rtc::rtp_transceiver::rtp_sender::{
    RTCRtpCodec, RTCRtpCodecParameters, RTCRtpCodingParameters, RTCRtpEncodingParameters, RtpCodecKind,
};
use tokio::sync::Mutex as AsyncMutex;
use webrtc::error::Result;
use webrtc::media_stream::track_local::static_rtp::TrackLocalStaticRTP;
use webrtc::media_stream::track_local::{TrackLocal, TrackLocalEvent};
use webrtc::rtp_transceiver::RtpSender;

use crate::video::VideoCodec;

const RTP_OUTBOUND_MTU: usize = 1200;

/// The codec a sender's video goes out in, and the payload type that stands for it in the session.
pub type SentCodec = (VideoCodec, u8);

struct Packetizing {
    payload_type: u8,
    clock_rate: u32,
    packetizer: Box<dyn Packetizer + Send + Sync>,
}

/// Packetizes encoded frames from the renderer. Leave the initial track's codec unspecified because
/// webrtc-rs would restrict negotiation to that codec. Replacement tracks name the selected codec
/// and keep the same SSRC.
pub struct PacketizingTrack {
    kind: RtpCodecKind,
    id: String,
    stream_id: String,
    // Write packets to the track currently bound to the sender.
    track: std::sync::Mutex<Arc<TrackLocalStaticRTP>>,
    described_codec: AsyncMutex<Option<RTCRtpCodec>>,
    ssrc: u32,
    sequencer: Box<dyn Sequencer>,
    packetizing: AsyncMutex<Option<Packetizing>>,
}

impl PacketizingTrack {
    pub fn new(kind: RtpCodecKind, id: &str, stream_id: &str) -> Self {
        let ssrc = rand::random();
        Self {
            kind,
            id: id.to_owned(),
            stream_id: stream_id.to_owned(),
            track: std::sync::Mutex::new(Arc::new(TrackLocalStaticRTP::new(describe_track(
                kind,
                id,
                stream_id,
                RTCRtpCodingParameters {
                    ssrc: Some(ssrc),
                    ..Default::default()
                },
                RTCRtpCodec::default(),
            )))),
            described_codec: AsyncMutex::new(None),
            ssrc,
            sequencer: Box::new(new_random_sequencer()),
            packetizing: AsyncMutex::new(None),
        }
    }

    pub fn ssrc(&self) -> u32 {
        self.ssrc
    }

    fn current(&self) -> Arc<TrackLocalStaticRTP> {
        self.track.lock().unwrap_or_else(|error| error.into_inner()).clone()
    }

    /// The track to create the sender with.
    pub fn track(&self) -> Arc<dyn TrackLocal> {
        self.current()
    }

    /// Set the track codec before applying a description that may start the sender. At that point,
    /// webrtc-rs binds the retransmission and reporting interceptors if the codec was negotiated.
    pub async fn describe_codec(&self, sender: &Arc<dyn RtpSender>, codec: RTCRtpCodec) -> Result<()> {
        let mut described_codec = self.described_codec.lock().await;
        if described_codec.as_ref() == Some(&codec) {
            return Ok(());
        }
        let coding = sender
            .get_parameters()
            .await?
            .encodings
            .into_iter()
            .next()
            .map(|encoding| encoding.rtp_coding_parameters)
            .unwrap_or_default();
        if coding.ssrc != Some(self.ssrc) {
            return Ok(());
        }
        let track = Arc::new(TrackLocalStaticRTP::new(describe_track(
            self.kind,
            &self.id,
            &self.stream_id,
            coding,
            codec.clone(),
        )));
        sender.replace_track(track.clone()).await?;
        *self.track.lock().unwrap_or_else(|error| error.into_inner()) = track;
        *described_codec = Some(codec);
        Ok(())
    }

    /// Selects a payload type or disables packetization. Returns whether the selection changed.
    pub async fn use_codec(&self, codec: Option<&RTCRtpCodecParameters>) -> Result<bool> {
        let mut packetizing = self.packetizing.lock().await;
        let current = packetizing.as_ref().map(|packetizing| packetizing.payload_type);
        if current == codec.map(|codec| codec.payload_type) {
            return Ok(false);
        }
        *packetizing = match codec {
            Some(codec) => Some(Packetizing {
                payload_type: codec.payload_type,
                clock_rate: codec.rtp_codec.clock_rate,
                packetizer: Box::new(new_packetizer(
                    Instant::now(),
                    RTP_OUTBOUND_MTU,
                    codec.payload_type,
                    self.ssrc,
                    codec.rtp_codec.payloader()?,
                    self.sequencer.clone(),
                    codec.rtp_codec.clock_rate,
                )),
            }),
            None => None,
        };
        Ok(true)
    }

    /// Silently drops frames until a codec is selected.
    pub async fn write_sample(&self, sample: &Sample) -> Result<()> {
        let packets = {
            let mut packetizing = self.packetizing.lock().await;
            let Some(packetizing) = packetizing.as_mut() else {
                return Ok(());
            };
            let samples = (sample.duration.as_secs_f64() * f64::from(packetizing.clock_rate)) as u32;
            packetizing
                .packetizer
                .packetize(sample.timestamp, &sample.data, samples)?
        };
        let track = self.current();
        for packet in packets {
            track.write_rtp(packet).await?;
        }
        Ok(())
    }

    /// Forwards key frame requests across track replacements without keeping `PacketizingTrack` alive.
    pub fn read_feedback(self: &Arc<Self>, on_key_frame_request: Arc<dyn Fn() + Send + Sync>) {
        let weak_self = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let Some(this) = weak_self.upgrade() else {
                    return;
                };
                let track = this.current();
                drop(this);
                match track.poll().await {
                    Some(TrackLocalEvent::OnRtcpPacket(packets)) => {
                        if packets
                            .iter()
                            .any(|packet| crate::peer::asks_for_key_frame(packet.as_ref()))
                        {
                            on_key_frame_request();
                        }
                    }
                    Some(_) => {}
                    // Not bound yet, or replaced.
                    None => tokio::time::sleep(Duration::from_millis(100)).await,
                }
            }
        });
    }
}

fn describe_track(
    kind: RtpCodecKind,
    id: &str,
    stream_id: &str,
    coding: RTCRtpCodingParameters,
    codec: RTCRtpCodec,
) -> MediaStreamTrack {
    MediaStreamTrack::new(
        stream_id.to_owned(),
        id.to_owned(),
        id.to_owned(),
        kind,
        vec![RTCRtpEncodingParameters {
            rtp_coding_parameters: coding,
            codec,
            ..Default::default()
        }],
    )
}

/// Uses the first negotiated video codec the renderer can encode.
pub struct NegotiatedVideoTrack {
    sent: Arc<PacketizingTrack>,
    /// The codecs the renderer can encode, which it says once it has something to send. Until then, any will do.
    sendable_codecs: std::sync::Mutex<Option<Vec<VideoCodec>>>,
    /// Reports codec changes, including loss of a usable codec.
    on_codec: Box<dyn Fn(Option<SentCodec>) + Send + Sync>,
}

impl NegotiatedVideoTrack {
    pub fn new(
        id: String,
        stream_id: String,
        on_codec: Box<dyn Fn(Option<SentCodec>) + Send + Sync>,
        on_key_frame_request: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let sent = Arc::new(PacketizingTrack::new(RtpCodecKind::Video, &id, &stream_id));
        sent.read_feedback(on_key_frame_request);
        Self {
            sent,
            sendable_codecs: std::sync::Mutex::new(None),
            on_codec,
        }
    }

    pub fn ssrc(&self) -> u32 {
        self.sent.ssrc()
    }

    /// The track to create the sender with.
    pub fn track(&self) -> Arc<dyn TrackLocal> {
        self.sent.track()
    }

    pub fn set_sendable_codecs(&self, codecs: Vec<VideoCodec>) {
        *self.sendable_codecs.lock().unwrap() = Some(codecs);
    }

    /// Chooses the first negotiated codec the renderer can encode, in peer preference order.
    /// Falls back to the first available codec to keep the sender in the session without sending.
    fn choose<'a>(&self, negotiated: &'a [RTCRtpCodecParameters]) -> Option<(&'a RTCRtpCodecParameters, bool)> {
        let sendable = self.sendable_codecs.lock().unwrap().clone();
        let video_codec =
            |parameters: &RTCRtpCodecParameters| VideoCodec::from_mime_type(&parameters.rtp_codec.mime_type);
        let is_sendable = |codec: VideoCodec| sendable.as_ref().is_none_or(|sendable| sendable.contains(&codec));
        negotiated
            .iter()
            .find(|parameters| video_codec(parameters).is_some_and(is_sendable))
            .map(|parameters| (parameters, true))
            .or_else(|| {
                negotiated
                    .iter()
                    .find(|parameters| video_codec(parameters).is_some())
                    .map(|parameters| (parameters, false))
            })
    }

    /// Updates packetization and notifies the renderer if the selected payload type changes.
    pub async fn follow_negotiation(&self, sender: &Arc<dyn RtpSender>) -> Result<()> {
        let negotiated = sender.get_parameters().await?.rtp_parameters.codecs;
        let Some((parameters, is_sendable)) = self.choose(&negotiated) else {
            return Ok(());
        };
        let codec = VideoCodec::from_mime_type(&parameters.rtp_codec.mime_type).filter(|_| is_sendable);
        if self.sent.use_codec(codec.map(|_| parameters)).await? {
            (self.on_codec)(codec.map(|codec| (codec, parameters.payload_type)));
        }
        Ok(())
    }

    pub async fn write_sample(&self, sample: &Sample) -> Result<()> {
        self.sent.write_sample(sample).await
    }

    /// Selects the track codec from the pending description.
    pub async fn describe_codec_from(
        &self,
        sender: &Arc<dyn RtpSender>,
        codecs: &[RTCRtpCodecParameters],
    ) -> Result<()> {
        match self.choose(codecs) {
            Some((parameters, _)) => self.sent.describe_codec(sender, parameters.rtp_codec.clone()).await,
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parameters(mime_type: &str, payload_type: u8) -> RTCRtpCodecParameters {
        RTCRtpCodecParameters {
            rtp_codec: RTCRtpCodec {
                mime_type: mime_type.to_owned(),
                clock_rate: 90000,
                ..Default::default()
            },
            payload_type,
        }
    }

    fn track() -> NegotiatedVideoTrack {
        NegotiatedVideoTrack::new(
            "video".to_owned(),
            "stream".to_owned(),
            Box::new(|_| {}),
            Arc::new(|| {}),
        )
    }

    #[tokio::test]
    async fn takes_the_first_negotiated_codec_that_can_be_encoded() {
        let negotiated = [
            parameters("video/H264", 102),
            parameters("video/rtx", 103),
            parameters("video/VP8", 96),
            parameters("video/VP9", 98),
        ];
        let track = track();

        // Before the renderer has said what it encodes, the other end's first choice stands.
        let (chosen, is_sendable) = track.choose(&negotiated).unwrap();
        assert_eq!((chosen.payload_type, is_sendable), (102, true));

        track.set_sendable_codecs(vec![VideoCodec::Vp9, VideoCodec::Vp8]);
        let (chosen, is_sendable) = track.choose(&negotiated).unwrap();
        assert_eq!((chosen.payload_type, is_sendable), (96, true));
    }

    #[tokio::test]
    async fn stays_in_a_session_that_has_nothing_it_can_encode() {
        let negotiated = [parameters("video/rtx", 103), parameters("video/H264", 102)];
        let track = track();
        track.set_sendable_codecs(vec![VideoCodec::Vp8]);
        let (chosen, is_sendable) = track.choose(&negotiated).unwrap();
        assert_eq!((chosen.payload_type, is_sendable), (102, false));

        assert!(track.choose(&[parameters("video/rtx", 103)]).is_none());
    }
}
