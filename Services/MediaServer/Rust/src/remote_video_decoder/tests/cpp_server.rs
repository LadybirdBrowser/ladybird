/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::producers::decoded_video_producer::DecodedVideoProducer;
use crate::tests::read_test_file;
use libipc_rust::TransportHandle;
use libipc_rust::transport_handle_ffi::{FfiTransportHandle, with_transport_handle_for_cpp};
use libmedia_rust::containers::matroska::matroska_demuxer::MatroskaDemuxer;
use libmedia_rust::incrementally_populated_stream::IncrementallyPopulatedStream;
use libmedia_rust::invalidate_held_data::InvalidateHeldData;
use libmedia_rust::media_stream::MediaStream;
use libmedia_rust::pipeline_status::PipelineStatus;
use libmedia_rust::producers::video_producer::VideoProducer;
use libmediadecoders_rust::decoder_registrations::ffmpeg_video_decoders;
use libmediadecoders_rust::ffi::load_bundled_ffmpeg;
use libmediadecoders_rust::test_support::read_vp9_frames;

// The functions of Tests/LibMedia/VideoDecoderServerTestHook.cpp, which hosts the C++ VideoDecoderServerConnection
// with FFmpeg's decoders.
unsafe extern "C" {
    fn ladybird_media_test_launch_video_decoder_server(handle: FfiTransportHandle) -> bool;
    fn ladybird_media_test_close_video_decoder_servers_after_decoded_frames(frame_count: u32);
    fn ladybird_media_test_stall_video_decoder_servers_after_decoded_frames(frame_count: u32);
    fn ladybird_media_test_withhold_outputs_of_new_decoders();
    fn ladybird_media_test_stop_withholding_outputs_of_new_decoders();
    fn ladybird_media_test_maximum_withheld_output_count() -> usize;
    fn ladybird_media_test_wait_until_withheld_output_count_reaches(count: usize, timeout_in_milliseconds: i64)
    -> bool;
    fn ladybird_media_test_release_next_withheld_output() -> bool;
}

pub(super) fn launch_in_process_cpp_server() -> ErrorOr<Transport> {
    let (local_transport, remote_handle) = Transport::create_paired()?;
    SERVER_LAUNCH_COUNT.fetch_add(1, Ordering::SeqCst);

    let mut was_launched = false;
    with_transport_handle_for_cpp(TransportHandle(remote_handle), |handle| {
        // SAFETY: The server takes over the end of the connection that it is handed.
        was_launched = unsafe { ladybird_media_test_launch_video_decoder_server(handle) };
    });
    if !was_launched {
        return Err(Error::from_string_literal(
            "The C++ video decoder server could not be launched",
        ));
    }
    Ok(local_transport)
}

fn close_cpp_servers_after_decoded_frames(frame_count: u32) {
    // SAFETY: The function only takes the count.
    unsafe { ladybird_media_test_close_video_decoder_servers_after_decoded_frames(frame_count) };
}

fn use_remote_ffmpeg_decoders() {
    install_video_decoders(vec![
        VideoDecoderSet::Delegated(remote_video_decoders()),
        VideoDecoderSet::Registrations(ffmpeg_video_decoders()),
    ]);
}

fn use_local_ffmpeg_decoders() {
    install_video_decoders(vec![VideoDecoderSet::Registrations(ffmpeg_video_decoders())]);
}

fn set_up_with_the_cpp_server() -> MutexGuard<'static, ()> {
    let guard = set_up();
    load_bundled_ffmpeg().unwrap();
    launch_servers_of_kind(true);
    use_remote_ffmpeg_decoders();
    close_cpp_servers_after_decoded_frames(0);
    // SAFETY: The functions only take what they are given.
    unsafe {
        ladybird_media_test_stall_video_decoder_servers_after_decoded_frames(0);
        ladybird_media_test_stop_withholding_outputs_of_new_decoders();
    }
    guard
}

fn vp9() -> ParsedCodec {
    ParsedCodec::new(CodecID::VP9)
}

fn vp9_stream() -> Vec<CodedFrame> {
    let mut stream = read_vp9_frames("./vp9_in_webm.webm");
    stream[0].set_new_codec_configuration(Box::default());
    stream
}

fn create_remote_vp9_decoder() -> VideoDecoderInSet {
    RemoteVideoDecoder::try_create(&vp9(), &[], 0, DecoderSearch::FromIndexOnward).unwrap()
}

fn decode_every_frame_locally_with_ffmpeg(stream: &[CodedFrame]) -> Vec<FrameDigest> {
    use_local_ffmpeg_decoders();
    let digests = decode_every_frame_of_codec_while(&vp9(), stream, || {});
    use_remote_ffmpeg_decoders();
    digests
}

#[test]
fn frames_decoded_by_the_cpp_server_match_local_decoding() {
    let _guard = set_up_with_the_cpp_server();
    let stream = vp9_stream();
    let expected = decode_every_frame_locally_with_ffmpeg(&stream);
    assert!(expected.len() > 10);
    assert_eq!(expected.len(), stream.len());

    let launches_before = SERVER_LAUNCH_COUNT.load(Ordering::SeqCst);
    let actual = decode_every_frame_of_codec_while(&vp9(), &stream, || {});
    assert_eq!(actual, expected);
    assert_eq!(SERVER_LAUNCH_COUNT.load(Ordering::SeqCst) - launches_before, 1);
}

#[test]
fn a_lost_cpp_server_is_relaunched_and_decoding_resumes_where_it_left_off() {
    let _guard = set_up_with_the_cpp_server();
    let stream = vp9_stream();
    let expected = decode_every_frame_locally_with_ffmpeg(&stream);

    let launches_before = SERVER_LAUNCH_COUNT.load(Ordering::SeqCst);
    close_cpp_servers_after_decoded_frames(7);
    let actual = decode_every_frame_of_codec_while(&vp9(), &stream, || {
        // Only the first server is lost.
        if SERVER_LAUNCH_COUNT.load(Ordering::SeqCst) > launches_before.wrapping_add(1) {
            close_cpp_servers_after_decoded_frames(0);
        }
    });
    close_cpp_servers_after_decoded_frames(0);
    assert_eq!(actual, expected);
    assert!(SERVER_LAUNCH_COUNT.load(Ordering::SeqCst) > launches_before.wrapping_add(1));
}

// The server decodes into a real VideoFramePool, whose slots are the limit.
#[test]
fn a_cpp_server_out_of_slots_is_waited_for_until_a_frame_is_released() {
    let _guard = set_up_with_the_cpp_server();
    let stream = vp9_stream();
    let mut decoder = create_remote_vp9_decoder().decoder;
    let storage_freed_count = Arc::new(AtomicUsize::new(0));
    decoder.set_storage_freed_callback(Some(Box::new({
        let storage_freed_count = storage_freed_count.clone();
        move || {
            storage_freed_count.fetch_add(1, Ordering::SeqCst);
        }
    })));
    decoder.set_decode_completed_callback(Some(Box::new(|_| {})));

    let mut held_frames = Vec::new();
    let mut server_ran_out_of_slots = false;
    for coded_frame in &stream {
        decoder.receive_coded_data(coded_frame, DecodeIntent::Output).unwrap();
        loop {
            let error = match take_next_output(decoder.as_mut()) {
                Ok(frame) => {
                    held_frames.push(frame);
                    continue;
                }
                Err(error) => error,
            };
            if error.category() == DecoderErrorCategory::TryAgain {
                server_ran_out_of_slots = true;
                break;
            }
            if error.category() == DecoderErrorCategory::NeedsMoreInput {
                break;
            }
            panic!("Unexpected decoder error: {}", error.description());
        }
        if server_ran_out_of_slots {
            break;
        }
    }
    assert!(server_ran_out_of_slots);
    assert_eq!(held_frames.len(), VideoFramePool::MAX_SLOT_COUNT as usize);
    assert_eq!(storage_freed_count.load(Ordering::SeqCst), 0);

    // Nothing has changed for the server, so the answer is the same without waiting.
    let result = take_next_output(decoder.as_mut());
    assert_eq!(category_of(&result), Some(DecoderErrorCategory::TryAgain));

    let last_held_timestamp = held_frames.last().unwrap().timestamp();
    held_frames.remove(0);
    assert_eq!(storage_freed_count.load(Ordering::SeqCst), 1);

    let frame = take_next_output(decoder.as_mut()).unwrap();
    assert!(frame.timestamp() > last_held_timestamp);
    assert_eq!(storage_freed_count.load(Ordering::SeqCst), 1);
}

#[test]
fn a_remote_decoder_is_named_after_the_cpp_server_decoder_it_decodes_with() {
    let _guard = set_up_with_the_cpp_server();
    let created = create_remote_vp9_decoder();
    let local_decoder = ffmpeg_video_decoders()[0].create(CodecID::VP9, &[]).unwrap();
    assert_eq!(created.decoder.name(), local_decoder.name());
    // The server hosts a decoder that withholds outputs before FFmpeg's, which no test is having it create here.
    assert_eq!(created.index, 1);
}

// The server answers the submissions a flush supersedes only once its decoder lets it, so the frames submitted after
// the flush must not wait behind them.
#[test]
fn superseded_submissions_to_the_cpp_server_are_not_waited_for_after_a_flush() {
    let _guard = set_up_with_the_cpp_server();
    let stream = vp9_stream();

    // SAFETY: The functions take nothing, or only what they are given.
    let maximum_withheld_output_count = unsafe {
        ladybird_media_test_withhold_outputs_of_new_decoders();
        ladybird_media_test_maximum_withheld_output_count()
    };
    let created = create_remote_vp9_decoder();
    // SAFETY: The function takes nothing.
    unsafe { ladybird_media_test_stop_withholding_outputs_of_new_decoders() };
    assert_eq!(created.index, 0);
    let mut decoder = created.decoder;
    decoder.set_decode_completed_callback(Some(Box::new(|_| {})));

    for coded_frame in &stream[..maximum_withheld_output_count + RemoteVideoDecoder::MAXIMUM_FRAMES_IN_FLIGHT] {
        decoder.receive_coded_data(coded_frame, DecodeIntent::Output).unwrap();
    }
    // SAFETY: The function only takes the count and the timeout.
    assert!(unsafe {
        ladybird_media_test_wait_until_withheld_output_count_reaches(maximum_withheld_output_count, 5000)
    });
    decoder.flush();

    let (answer_sender, answers) = mpsc::channel();
    std::thread::scope(|scope| {
        // Takes output on a thread of its own, so that a wait inside the call can be observed and ended from the test.
        let decoder = &mut decoder;
        scope.spawn(move || {
            let result = take_next_output(&mut **decoder);
            let _ = answer_sender.send(category_of(&result).unwrap_or(DecoderErrorCategory::Unknown));
        });

        let answer = answers.recv_timeout(std::time::Duration::from_secs(2));
        // Letting the server's decoder finish answers the superseded submissions and ends the taker either way.
        // SAFETY: The function takes nothing.
        while unsafe { ladybird_media_test_release_next_withheld_output() } {}
        match answer {
            Ok(answer) => assert_eq!(answer, DecoderErrorCategory::NeedsMoreInput),
            Err(_) => panic!("The frames submitted before the flush were waited for"),
        }
    });
}

fn create_started_producer(event_loop: &Arc<ManuallyPumpedEventLoop>, path: &str) -> Arc<DecodedVideoProducer> {
    let stream: Arc<dyn MediaStream> = IncrementallyPopulatedStream::create_from_data(&read_test_file(path));
    let demuxer = MatroskaDemuxer::from_stream(&stream).unwrap();
    let track = demuxer.get_preferred_track_for_type(TrackType::Video).unwrap().unwrap();
    let producer = DecodedVideoProducer::try_create(
        event_loop.handle(),
        &demuxer,
        &track,
        DecodedVideoProducer::DEFAULT_AUTO_SUSPEND_IDLE_TIMEOUT,
    )
    .unwrap();
    producer.set_error_handler(Some(Box::new(|error| {
        panic!("An error occurred while decoding: {}", error.description());
    })));
    producer.start();
    producer
}

fn take_produced_frame(producer: &DecodedVideoProducer, event_loop: &ManuallyPumpedEventLoop) -> Option<FrameDigest> {
    let time_limit = TimeLimit::start_with_limit(Duration::from_seconds(5));
    loop {
        assert!(!time_limit.has_passed(), "Timed out waiting for a frame");
        let output = producer.peek();
        if output.status == PipelineStatus::HaveData {
            let digest = digest_frame(output.frame.as_ref().unwrap());
            drop(output);
            producer.consume();
            return Some(digest);
        }
        if output.status == PipelineStatus::EndOfStream || output.status == PipelineStatus::Error {
            return None;
        }
        event_loop.pump();
        std::thread::yield_now();
    }
}

#[test]
fn a_seek_discards_the_frames_the_cpp_server_has_in_flight() {
    let _guard = set_up_with_the_cpp_server();
    let expected = decode_every_frame_locally_with_ffmpeg(&vp9_stream());
    assert!(expected.len() > 20);

    let event_loop = ManuallyPumpedEventLoop::create();
    let producer = create_started_producer(&event_loop, "./vp9_in_webm.webm");
    for expected_digest in &expected[..3] {
        assert_eq!(take_produced_frame(&producer, &event_loop), Some(*expected_digest));
    }

    // Seeking backward leaves the frames already submitted for later timestamps in flight.
    let target = expected[1];
    producer.seek(target.timestamp, InvalidateHeldData::Yes);
    assert_eq!(take_produced_frame(&producer, &event_loop), Some(target));
    assert_eq!(take_produced_frame(&producer, &event_loop), Some(expected[2]));
}
