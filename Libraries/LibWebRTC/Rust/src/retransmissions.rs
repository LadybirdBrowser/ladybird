/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Puts the packets that arrive on a retransmission stream (RFC 4588) back among those of the video that they repeat.
//! The `webrtc` crate negotiates such streams, but reads their packets only to throw them away.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio::sync::mpsc;
use webrtc::interceptor::stream_info::StreamInfo;
use webrtc::interceptor::{
    Attributes, Error, Interceptor, InterceptorBuilder, RTCPReader, RTCPWriter, RTPReader, RTPWriter,
};
use webrtc::rtp::header::Header;
use webrtc::rtp::packet::Packet;

const MAXIMUM_PACKET_SIZE: usize = 1500;
const MAXIMUM_UNREAD_PACKETS: usize = 64;

type ReadResult = Result<(Packet, Attributes), Error>;

struct VideoStream {
    arrivals: mpsc::Sender<ReadResult>,
    payload_type: Option<u8>,
}

type VideoStreamsBySsrc = Arc<Mutex<HashMap<u32, VideoStream>>>;

pub struct RetransmissionReceiverBuilder;

impl InterceptorBuilder for RetransmissionReceiverBuilder {
    fn build(&self, _id: &str) -> Result<Arc<dyn Interceptor + Send + Sync>, Error> {
        Ok(Arc::new(RetransmissionReceiver::default()))
    }
}

#[derive(Default)]
struct RetransmissionReceiver {
    video_streams: VideoStreamsBySsrc,
}

/// Reads a video stream together with what is retransmitted of it.
struct VideoReader {
    arrivals: tokio::sync::Mutex<mpsc::Receiver<ReadResult>>,
}

#[async_trait]
impl RTPReader for VideoReader {
    async fn read(&self, _buffer: &mut [u8], _attributes: &Attributes) -> ReadResult {
        self.arrivals.lock().await.recv().await.unwrap_or(Err(Error::ErrIoEOF))
    }
}

async fn read_video_until_it_ends(
    ssrc: u32,
    reader: Arc<dyn RTPReader + Send + Sync>,
    arrivals: mpsc::Sender<ReadResult>,
    video_streams: VideoStreamsBySsrc,
) {
    let mut buffer = vec![0; MAXIMUM_PACKET_SIZE];
    loop {
        let result = reader.read(&mut buffer, &Attributes::new()).await;
        let has_ended = result.is_err();
        if let Ok((packet, _)) = &result
            && let Some(stream) = video_streams.lock().unwrap().get_mut(&ssrc)
        {
            stream.payload_type = Some(packet.header.payload_type);
        }
        if arrivals.send(result).await.is_err() || has_ended {
            break;
        }
    }
    let mut video_streams = video_streams.lock().unwrap();
    let ssrc_is_still_of_this_stream = video_streams
        .get(&ssrc)
        .is_some_and(|stream| stream.arrivals.same_channel(&arrivals));
    if ssrc_is_still_of_this_stream {
        video_streams.remove(&ssrc);
    }
}

struct RetransmissionReader {
    video_ssrc: u32,
    reader: Arc<dyn RTPReader + Send + Sync>,
    video_streams: VideoStreamsBySsrc,
}

/// RFC 4588, 4: The payload of a retransmission starts with the sequence number of the packet that it repeats, and the
/// rest is that packet's payload. There is nothing else in one that is only sent as padding.
fn repeated_packet(retransmission: &Packet, ssrc: u32, payload_type: u8) -> Option<Packet> {
    let (sequence_number, _) = retransmission.payload.split_first_chunk::<2>()?;
    Some(Packet {
        header: Header {
            // The extensions tell of the retransmission itself, such as its place among all packets of the transport.
            padding: false,
            extension: false,
            extension_profile: 0,
            extensions: Vec::new(),
            extensions_padding: 0,
            payload_type,
            sequence_number: u16::from_be_bytes(*sequence_number),
            ssrc,
            ..retransmission.header.clone()
        },
        payload: retransmission.payload.slice(2..),
    })
}

#[async_trait]
impl RTPReader for RetransmissionReader {
    async fn read(&self, buffer: &mut [u8], attributes: &Attributes) -> ReadResult {
        let (retransmission, attributes) = self.reader.read(buffer, attributes).await?;
        let video = self
            .video_streams
            .lock()
            .unwrap()
            .get(&self.video_ssrc)
            .and_then(|stream| Some((stream.arrivals.clone(), stream.payload_type?)));
        if let Some((arrivals, payload_type)) = video
            && let Some(packet) = repeated_packet(&retransmission, self.video_ssrc, payload_type)
        {
            let _ = arrivals.send(Ok((packet, Attributes::new()))).await;
        }
        Ok((retransmission, attributes))
    }
}

#[async_trait]
impl Interceptor for RetransmissionReceiver {
    async fn bind_rtcp_reader(&self, reader: Arc<dyn RTCPReader + Send + Sync>) -> Arc<dyn RTCPReader + Send + Sync> {
        reader
    }

    async fn bind_rtcp_writer(&self, writer: Arc<dyn RTCPWriter + Send + Sync>) -> Arc<dyn RTCPWriter + Send + Sync> {
        writer
    }

    async fn bind_local_stream(
        &self,
        _info: &StreamInfo,
        writer: Arc<dyn RTPWriter + Send + Sync>,
    ) -> Arc<dyn RTPWriter + Send + Sync> {
        writer
    }

    async fn unbind_local_stream(&self, _info: &StreamInfo) {}

    async fn bind_remote_stream(
        &self,
        info: &StreamInfo,
        reader: Arc<dyn RTPReader + Send + Sync>,
    ) -> Arc<dyn RTPReader + Send + Sync> {
        if let Some(video) = &info.associated_stream {
            return Arc::new(RetransmissionReader {
                video_ssrc: video.ssrc,
                reader,
                video_streams: Arc::clone(&self.video_streams),
            });
        }
        if !info.mime_type.to_ascii_lowercase().starts_with("video/") {
            return reader;
        }
        let (arrivals, unread_arrivals) = mpsc::channel(MAXIMUM_UNREAD_PACKETS);
        self.video_streams.lock().unwrap().insert(
            info.ssrc,
            VideoStream {
                arrivals: arrivals.clone(),
                payload_type: None,
            },
        );
        // A read of the video that is given up on halfway can lose a packet, so its packets and the retransmitted ones
        // aren't waited for with a select.
        tokio::spawn(read_video_until_it_ends(
            info.ssrc,
            reader,
            arrivals,
            Arc::clone(&self.video_streams),
        ));
        Arc::new(VideoReader {
            arrivals: tokio::sync::Mutex::new(unread_arrivals),
        })
    }

    async fn unbind_remote_stream(&self, info: &StreamInfo) {
        self.video_streams.lock().unwrap().remove(&info.ssrc);
    }

    async fn close(&self) -> Result<(), Error> {
        self.video_streams.lock().unwrap().clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use webrtc::interceptor::stream_info::AssociatedStreamInfo;

    use super::*;

    const VIDEO_SSRC: u32 = 10;
    const RETRANSMISSION_SSRC: u32 = 11;
    const VIDEO_PAYLOAD_TYPE: u8 = 102;
    const RETRANSMISSION_PAYLOAD_TYPE: u8 = 121;

    struct ChannelReader(tokio::sync::Mutex<mpsc::Receiver<Packet>>);

    #[async_trait]
    impl RTPReader for ChannelReader {
        async fn read(&self, _buffer: &mut [u8], attributes: &Attributes) -> ReadResult {
            match self.0.lock().await.recv().await {
                Some(packet) => Ok((packet, attributes.clone())),
                None => Err(Error::ErrIoEOF),
            }
        }
    }

    struct Streams {
        video_sender: mpsc::Sender<Packet>,
        retransmission_sender: mpsc::Sender<Packet>,
        video: Arc<dyn RTPReader + Send + Sync>,
        retransmissions: Arc<dyn RTPReader + Send + Sync>,
    }

    async fn streams() -> Streams {
        let receiver = RetransmissionReceiver::default();
        let (video_sender, video) = mpsc::channel(8);
        let (retransmission_sender, retransmissions) = mpsc::channel(8);
        let video_info = StreamInfo {
            ssrc: VIDEO_SSRC,
            mime_type: "video/H264".to_owned(),
            ..Default::default()
        };
        let retransmission_info = StreamInfo {
            ssrc: RETRANSMISSION_SSRC,
            mime_type: "video/rtx".to_owned(),
            associated_stream: Some(AssociatedStreamInfo {
                ssrc: VIDEO_SSRC,
                payload_type: 0,
            }),
            ..Default::default()
        };
        Streams {
            video_sender,
            retransmission_sender,
            video: receiver
                .bind_remote_stream(&video_info, Arc::new(ChannelReader(tokio::sync::Mutex::new(video))))
                .await,
            retransmissions: receiver
                .bind_remote_stream(
                    &retransmission_info,
                    Arc::new(ChannelReader(tokio::sync::Mutex::new(retransmissions))),
                )
                .await,
        }
    }

    fn packet(ssrc: u32, payload_type: u8, sequence_number: u16, payload: &'static [u8]) -> Packet {
        Packet {
            header: Header {
                version: 2,
                marker: true,
                payload_type,
                sequence_number,
                timestamp: 9000,
                ssrc,
                ..Default::default()
            },
            payload: Bytes::from_static(payload),
        }
    }

    async fn read(reader: &Arc<dyn RTPReader + Send + Sync>) -> Result<Packet, Error> {
        reader.read(&mut [], &Attributes::new()).await.map(|(packet, _)| packet)
    }

    #[tokio::test]
    async fn a_retransmitted_packet_is_read_as_the_packet_it_repeats() {
        let streams = streams().await;
        let first = packet(VIDEO_SSRC, VIDEO_PAYLOAD_TYPE, 1, b"first");
        streams.video_sender.send(first.clone()).await.unwrap();
        assert_eq!(read(&streams.video).await.unwrap(), first);

        let mut retransmission = packet(RETRANSMISSION_SSRC, RETRANSMISSION_PAYLOAD_TYPE, 700, b"\x01\x02second");
        retransmission
            .header
            .set_extension(3, Bytes::from_static(&[0, 9]))
            .unwrap();
        streams.retransmission_sender.send(retransmission).await.unwrap();
        read(&streams.retransmissions).await.unwrap();
        assert_eq!(
            read(&streams.video).await.unwrap(),
            packet(VIDEO_SSRC, VIDEO_PAYLOAD_TYPE, 0x0102, b"second")
        );
    }

    #[tokio::test]
    async fn padding_on_the_retransmission_stream_is_passed_over() {
        let streams = streams().await;
        let first = packet(VIDEO_SSRC, VIDEO_PAYLOAD_TYPE, 1, b"first");
        streams.video_sender.send(first.clone()).await.unwrap();
        read(&streams.video).await.unwrap();

        let padding = packet(RETRANSMISSION_SSRC, RETRANSMISSION_PAYLOAD_TYPE, 700, b"");
        streams.retransmission_sender.send(padding).await.unwrap();
        read(&streams.retransmissions).await.unwrap();
        let second = packet(VIDEO_SSRC, VIDEO_PAYLOAD_TYPE, 2, b"second");
        streams.video_sender.send(second.clone()).await.unwrap();
        assert_eq!(read(&streams.video).await.unwrap(), second);
    }

    #[tokio::test]
    async fn reading_the_video_fails_once_it_has_ended() {
        let streams = streams().await;
        drop(streams.video_sender);
        assert!(read(&streams.video).await.is_err());
        assert!(read(&streams.video).await.is_err());
    }
}
