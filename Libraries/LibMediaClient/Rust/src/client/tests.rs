/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::connection::scripted_peer::{encode, take_posted, take_posted_message_ids, with_peer};
use crate::event_loop::testing::pump;
use libaudio_rust::playback_group_id::PlaybackGroupId;
use libipc_rust::wire::EndpointMessage;
use libmedia_rust::media_support::MediaSupport;
use libmedia_rust::playback_mode::PlaybackMode;

fn dispatch_from_server<M: EndpointMessage>(client: &Rc<Client>, message: M) {
    let (bytes, attachments) = message.encode_message().unwrap();
    let mut stub = MessagesFromServer { client };
    media_client::dispatch(&mut stub, &bytes, attachments).unwrap();
}

fn support_report(request_id: u64, support: MediaSupport) -> media_client::messages::FileMediaSupportReported {
    media_client::messages::FileMediaSupportReported {
        request_id,
        info: MediaSupportInfo {
            support,
            capabilities: DecoderCapabilities {
                smooth: true,
                power_efficient: false,
            },
        },
    }
}

#[test]
fn a_thread_reuses_its_client_until_the_client_is_forgotten() {
    let client = Client::acquire().unwrap();
    assert!(Rc::ptr_eq(&client, &Client::acquire().unwrap()));
    assert_eq!(with_peer(|peer| peer.connections_made), 1);

    Client::forget_client_of_this_thread();
    let replacement = Client::acquire().unwrap();
    assert!(!Rc::ptr_eq(&client, &replacement));
    assert!(replacement.generation() > client.generation());
    assert_eq!(with_peer(|peer| peer.connections_made), 2);
}

#[test]
fn acquiring_fails_with_the_reason_of_the_transport_factory() {
    with_peer(|peer| peer.factory_error = Some("No media server transport factory is installed".to_string()));
    assert_eq!(
        Client::acquire().err().as_deref(),
        Some("No media server transport factory is installed")
    );
    assert!(Client::current_client_of_this_thread().is_none());
}

#[test]
fn a_synchronous_query_takes_the_reply_to_its_own_request_and_defers_the_others() {
    let client = Client::acquire().unwrap();
    let earlier_request = client.request_file_media_support("video", "webm", None);
    let earlier_request_id = take_posted::<media_server::messages::RequestFileMediaSupport>()[0].request_id;

    let reported = Rc::new(RefCell::new(None));
    let reported_by_handler = Rc::clone(&reported);
    earlier_request.when_resolved(move |info| *reported_by_handler.borrow_mut() = Some(info.support));

    // The reply to the earlier request arrives before the reply that the query waits for.
    with_peer(|peer| {
        peer.unprocessed_messages
            .push_back(encode(support_report(earlier_request_id, MediaSupport::Maybe)));
        peer.unprocessed_messages.push_back(encode(support_report(
            earlier_request_id.wrapping_add(1),
            MediaSupport::Probably,
        )));
    });
    let info = client.query_file_media_support("video", "mp4", Some("avc1.42E01E".to_string()));
    assert_eq!(info.support, MediaSupport::Probably);
    assert!(info.capabilities.smooth);

    let queries = take_posted::<media_server::messages::RequestFileMediaSupport>();
    assert_eq!(queries.len(), 1);
    assert_eq!(queries[0].request_id, earlier_request_id.wrapping_add(1));
    assert_eq!(
        queries[0].codecs_parameter.as_ref().unwrap().as_str(),
        Ok("avc1.42E01E")
    );

    // The other reply is handled from the event loop, as it would have been without the query.
    assert!(reported.borrow().is_none());
    pump();
    assert_eq!(*reported.borrow(), Some(MediaSupport::Maybe));
}

#[test]
fn a_synchronous_query_answers_nothing_once_the_server_is_gone() {
    let client = Client::acquire().unwrap();
    assert_eq!(client.query_decoder_capabilities("vp09.00.10.08"), None);
    with_peer(|peer| peer.is_open = false);
    assert_eq!(client.query_decoder_capabilities("vp09.00.10.08"), None);
    assert_eq!(
        client.query_file_media_support("video", "webm", None).support,
        MediaSupportInfo::default().support
    );
}

#[test]
fn losing_the_connection_forgets_the_client_and_fails_what_waits_on_it() {
    let client = Client::acquire().unwrap();

    let decode_results = Rc::new(RefCell::new(Vec::new()));
    let decode_results_of_callback = Rc::clone(&decode_results);
    client.decode_audio_data(
        &[1, 2, 3, 4],
        48000,
        Box::new(move |result| {
            decode_results_of_callback
                .borrow_mut()
                .push(result.err().map(|error| error.description().to_string()));
        }),
    );
    let support_request = client.request_file_media_support("audio", "ogg", None);
    let capabilities_request = client.request_decoder_capabilities("opus");

    let playback_manager = RemotePlaybackManager::create(PlaybackGroupId::new(1), PlaybackMode::Default);
    let errors = Rc::new(RefCell::new(Vec::new()));
    let errors_of_handler = Rc::clone(&errors);
    playback_manager.set_on_error(Some(Rc::new(move |error: DecoderError| {
        errors_of_handler.borrow_mut().push(error.description().to_string());
    })));

    with_peer(|peer| peer.is_open = false);
    client.die();

    assert!(Client::current_client_of_this_thread().is_none());
    assert_eq!(*decode_results.borrow(), [Some("The media server is gone".to_string())]);
    assert!(support_request.is_rejected());
    assert!(capabilities_request.is_rejected());
    assert_eq!(*errors.borrow(), ["The media server is gone"]);
    assert!(playback_manager.client().is_none());
    assert!(playback_manager.playback_state_is_settled());

    // The playback manager reports one error, however often it learns of the loss.
    playback_manager.connection_lost();
    assert_eq!(errors.borrow().len(), 1);
}

#[test]
fn decoded_audio_that_does_not_fit_its_buffer_is_refused() {
    let client = Client::acquire().unwrap();
    let results = Rc::new(RefCell::new(Vec::new()));
    for _ in 0..2 {
        let results_of_callback = Rc::clone(&results);
        client.decode_audio_data(
            &[0; 8],
            44100,
            Box::new(move |result| {
                results_of_callback.borrow_mut().push(match result {
                    Ok(decoded) => Ok((decoded.channel_count, decoded.frame_count)),
                    Err(error) => Err(error.category()),
                });
            }),
        );
    }
    let requests = take_posted::<media_server::messages::DecodeAudioData>();
    assert_eq!(requests.len(), 2);

    let undersized_samples = AnonymousBuffer::create(4).unwrap();
    dispatch_from_server(
        &client,
        media_client::messages::AudioDataDecoded {
            request_id: requests[0].request_id,
            sample_rate: 44100,
            channel_count: 2,
            frame_count: 4,
            planar_samples: undersized_samples,
        },
    );
    let samples = AnonymousBuffer::create(32).unwrap();
    dispatch_from_server(
        &client,
        media_client::messages::AudioDataDecoded {
            request_id: requests[1].request_id,
            sample_rate: 44100,
            channel_count: 2,
            frame_count: 4,
            planar_samples: samples,
        },
    );
    assert_eq!(*results.borrow(), [Err(DecoderErrorCategory::Corrupted), Ok((2, 4))]);
}

#[test]
fn messages_reach_the_playback_manager_of_their_session() {
    let client = Client::acquire().unwrap();
    let playback_manager = RemotePlaybackManager::create(PlaybackGroupId::new(3), PlaybackMode::Default);
    let other_playback_manager = RemotePlaybackManager::create(PlaybackGroupId::new(3), PlaybackMode::Default);
    assert_ne!(playback_manager.session_id(), other_playback_manager.session_id());
    take_posted_message_ids();

    dispatch_from_server(
        &client,
        media_client::messages::PlaybackSessionDurationChanged {
            session_id: other_playback_manager.session_id(),
            duration: Duration::from_seconds(12),
        },
    );
    assert_eq!(other_playback_manager.duration(), Duration::from_seconds(12));
    assert_eq!(playback_manager.duration(), Duration::zero());

    // A session that is gone is not reported to.
    let session_id = playback_manager.session_id();
    drop(playback_manager);
    assert_eq!(
        take_posted::<media_server::messages::DestroyPlaybackSession>()[0].session_id,
        session_id
    );
    dispatch_from_server(
        &client,
        media_client::messages::PlaybackSessionDurationChanged {
            session_id,
            duration: Duration::from_seconds(5),
        },
    );
}

fn shared_buffer_holding(data: &[u8]) -> AnonymousBuffer {
    let buffer = AnonymousBuffer::create(data.len()).unwrap();
    buffer.map_read_write().unwrap().copy_from(0, data).unwrap();
    buffer
}

fn demux_reply(frame_sizes: Vec<u64>, frame_data: &[u8]) -> media_client::messages::VideoFramesDemuxed {
    let frame_count = frame_sizes.len();
    media_client::messages::VideoFramesDemuxed {
        request_id: 1,
        codec_id: CodecID::VP9,
        frame_sizes,
        frame_durations: vec![Duration::from_milliseconds(40); frame_count],
        frame_keyframe_flags: (0..frame_count).map(|index| index == 0).collect(),
        frame_data: shared_buffer_holding(frame_data),
    }
}

#[test]
fn demuxed_video_frames_are_cut_from_the_shared_data_in_order() {
    let demuxed = demuxed_video_frames_from_reply(demux_reply(vec![2, 3], b"abcde")).unwrap();
    assert_eq!(demuxed.codec_id, CodecID::VP9);
    assert_eq!(demuxed.frames.len(), 2);
    assert_eq!(demuxed.frames[0].data, b"ab");
    assert!(demuxed.frames[0].is_keyframe);
    assert_eq!(demuxed.frames[1].data, b"cde");
    assert!(!demuxed.frames[1].is_keyframe);
    assert_eq!(demuxed.frames[1].duration, Duration::from_milliseconds(40));
}

#[test]
fn a_demux_reply_that_does_not_add_up_gives_no_frames() {
    assert!(demuxed_video_frames_from_reply(demux_reply(vec![], b"")).is_none());
    assert!(demuxed_video_frames_from_reply(demux_reply(vec![2, 4], b"abcde")).is_none());
    assert!(demuxed_video_frames_from_reply(demux_reply(vec![u64::MAX, 2], b"abcde")).is_none());
    assert!(
        demuxed_video_frames_from_reply(demux_reply(vec![1; MAX_DEMUXED_VIDEO_FRAME_COUNT + 1], &[0; 2000])).is_none()
    );

    let mut audio = demux_reply(vec![2, 3], b"abcde");
    audio.codec_id = CodecID::Opus;
    assert!(demuxed_video_frames_from_reply(audio).is_none());

    let mut missing_durations = demux_reply(vec![2, 3], b"abcde");
    missing_durations.frame_durations.pop();
    assert!(demuxed_video_frames_from_reply(missing_durations).is_none());

    let mut missing_keyframe_flags = demux_reply(vec![2, 3], b"abcde");
    missing_keyframe_flags.frame_keyframe_flags.push(false);
    assert!(demuxed_video_frames_from_reply(missing_keyframe_flags).is_none());

    let mut missing_data = demux_reply(vec![2, 3], b"abcde");
    missing_data.frame_data = AnonymousBuffer::empty();
    assert!(demuxed_video_frames_from_reply(missing_data).is_none());

    let mut too_large = demux_reply(vec![MAXIMUM_MEDIA_DATA_BYTES, 1], b"");
    too_large.frame_data = AnonymousBuffer::create(usize::try_from(MAXIMUM_MEDIA_DATA_BYTES + 1).unwrap()).unwrap();
    assert!(demuxed_video_frames_from_reply(too_large).is_none());
}

#[test]
fn a_demux_sends_the_media_and_waits_for_the_reply_to_its_request() {
    let client = Client::acquire().unwrap();
    let request_id = client.allocate_id().wrapping_add(1);
    let reply_without_frames = |request_id| media_client::messages::VideoFramesDemuxed {
        request_id,
        codec_id: CodecID::Unknown,
        frame_sizes: Vec::new(),
        frame_durations: Vec::new(),
        frame_keyframe_flags: Vec::new(),
        frame_data: AnonymousBuffer::empty(),
    };
    with_peer(|peer| {
        peer.unprocessed_messages
            .push_back(encode(reply_without_frames(request_id.wrapping_add(1))));
        peer.unprocessed_messages
            .push_back(encode(reply_without_frames(request_id)));
    });
    assert!(client.demux_video_frames(b"media").is_none());
    assert!(with_peer(|peer| peer.unprocessed_messages.is_empty()));
    let requests = take_posted::<media_server::messages::DemuxVideoFrames>();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].request_id, request_id);
    assert_eq!(requests[0].media.size(), 5);
}
