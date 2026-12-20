/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::producers::decoded_video_producer::DecodedVideoProducer;
use crate::tests::read_test_file;
use libcore_rust::test_support::ManuallyPumpedEventLoop;
use libmedia_rust::containers::matroska::matroska_demuxer::MatroskaDemuxer;
use libmedia_rust::incrementally_populated_stream::IncrementallyPopulatedStream;
use libmedia_rust::invalidate_held_data::InvalidateHeldData;
use libmedia_rust::media_stream::MediaStream;
use libmedia_rust::pipeline_status::PipelineStatus;
use libmedia_rust::producers::video_producer::VideoProducer;
use libmediadecoders_rust::decoder_registrations::ffmpeg_video_decoders;
use libmediadecoders_rust::ffi::load_bundled_ffmpeg;
use libmediadecoders_rust::ffmpeg::ffmpeg_video_decoder::FFmpegVideoDecoder;
use libmediadecoders_rust::test_support::read_vp9_frames;
use videodecoderserver_service::video_decoder_server_connection::VideoDecoderServerConnection;

fn hosted_decoders() -> &'static [VideoDecoderRegistration] {
    // The withholding decoder answers only while a test is withholding outputs, and the failing one only when it is
    // asked for by its index.
    static DECODERS: OnceLock<[VideoDecoderRegistration; 3]> = OnceLock::new();
    DECODERS.get_or_init(|| {
        [
            WithholdingVideoDecoder::registrations()[0],
            VideoDecoderRegistration::Functions {
                capabilities: FFmpegVideoDecoder::capabilities,
                create: FFmpegVideoDecoder::try_create,
            },
            VideoDecoderRegistration::Functions {
                capabilities: FFmpegVideoDecoder::capabilities,
                create: FailingVideoDecoder::create,
            },
        ]
    })
}

const FAILING_DECODER_INDEX: u32 = 2;
static FAILING_TIMESTAMPS: Mutex<Vec<Duration>> = Mutex::new(Vec::new());

// Decodes with FFmpeg, but fails the frames at the chosen timestamps after FFmpeg has decoded them, so that the frames
// after them decode as they would have otherwise.
struct FailingVideoDecoder {
    inner: Box<dyn VideoDecoder>,
}

impl FailingVideoDecoder {
    fn create(codec_id: CodecID, codec_initialization_data: &[u8]) -> DecoderErrorOr<Box<dyn VideoDecoder>> {
        Ok(Box::new(FailingVideoDecoder {
            inner: FFmpegVideoDecoder::try_create(codec_id, codec_initialization_data)?,
        }))
    }
}

impl VideoDecoder for FailingVideoDecoder {
    fn set_storage_freed_callback(&mut self, callback: Option<StorageFreedCallback>) {
        self.inner.set_storage_freed_callback(callback);
    }

    fn set_decode_completed_callback(&mut self, callback: Option<DecodeCompletedCallback>) {
        self.inner.set_decode_completed_callback(callback);
    }

    fn has_any_decode_in_progress(&self) -> bool {
        self.inner.has_any_decode_in_progress()
    }

    fn receive_coded_data(&mut self, coded_frame: &CodedFrame, intent: DecodeIntent) -> DecoderErrorOr<()> {
        self.inner.receive_coded_data(coded_frame, intent)?;
        if FAILING_TIMESTAMPS
            .lock()
            .unwrap()
            .contains(&coded_frame.presentation_timestamp())
        {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::Corrupted,
                "This frame is made to fail",
            ));
        }
        Ok(())
    }

    fn signal_end_of_stream(&mut self) {
        self.inner.signal_end_of_stream();
    }

    fn take_next_output(
        &mut self,
        container_color_metadata: &ColorMetadata,
        target: Option<Duration>,
    ) -> DecoderErrorOr<Arc<VideoFrame>> {
        self.inner.take_next_output(container_color_metadata, target)
    }

    fn flush(&mut self) {
        self.inner.flush();
    }

    fn name(&self) -> String {
        "FailingVideoDecoder".to_string()
    }
}

// The server that is running, if any.
struct RunningRealServer {
    connection: Option<Arc<VideoDecoderServerConnection>>,
    close_every_server_after_frames: u32,
    stall_every_server_after_frames: u32,
}

static RUNNING_REAL_SERVER: Mutex<RunningRealServer> = Mutex::new(RunningRealServer {
    connection: None,
    close_every_server_after_frames: 0,
    stall_every_server_after_frames: 0,
});

static WITHHELD_OUTPUTS: Mutex<Option<Arc<WithheldOutputs>>> = Mutex::new(None);

fn withheld_outputs() -> Option<Arc<WithheldOutputs>> {
    WITHHELD_OUTPUTS.lock().unwrap().clone()
}

// Hosts the decoder server's connection on a thread of its own, as the VideoDecoderServer process would.
pub(super) fn launch_in_process_real_server() -> ErrorOr<Transport> {
    let (local_transport, remote_handle) = Transport::create_paired()?;
    SERVER_LAUNCH_COUNT.fetch_add(1, Ordering::SeqCst);

    std::thread::Builder::new()
        .name("Video Decoder Server".to_string())
        .spawn(move || {
            let event_loop = ManuallyPumpedEventLoop::create();
            let connection =
                VideoDecoderServerConnection::construct(local_transport, event_loop.handle(), hosted_decoders());
            {
                let mut running_server = RUNNING_REAL_SERVER.lock().unwrap();
                if running_server.close_every_server_after_frames > 0 {
                    connection.close_after_decoded_frame_count(running_server.close_every_server_after_frames);
                }
                if running_server.stall_every_server_after_frames > 0 {
                    connection.stall_after_decoded_frame_count(running_server.stall_every_server_after_frames);
                }
                running_server.connection = Some(connection.clone());
            }
            let died = Arc::new(AtomicBool::new(false));
            connection.set_on_death(Some(Box::new({
                let died = died.clone();
                let dying_connection = Arc::downgrade(&connection);
                move |_| {
                    let mut running_server = RUNNING_REAL_SERVER.lock().unwrap();
                    if running_server
                        .connection
                        .as_ref()
                        .is_some_and(|connection| std::ptr::eq(Arc::as_ptr(connection), dying_connection.as_ptr()))
                    {
                        running_server.connection = None;
                    }
                    died.store(true, Ordering::SeqCst);
                }
            })));
            while !died.load(Ordering::SeqCst) {
                event_loop.pump_waiting_for_tasks(Duration::from_milliseconds(100));
            }
        })?;
    Ok(Transport::from_handle(remote_handle)?)
}

// Applies to the running server, and to every one launched after it while the count is set.
fn close_real_servers_after_decoded_frames(frame_count: u32) {
    let mut running_server = RUNNING_REAL_SERVER.lock().unwrap();
    running_server.close_every_server_after_frames = frame_count;
    if let Some(connection) = &running_server.connection {
        connection.close_after_decoded_frame_count(frame_count);
    }
}

// Likewise, for servers whose decoders stop making progress.
fn stall_real_servers_after_decoded_frames(frame_count: u32) {
    let mut running_server = RUNNING_REAL_SERVER.lock().unwrap();
    running_server.stall_every_server_after_frames = frame_count;
    if let Some(connection) = &running_server.connection {
        connection.stall_after_decoded_frame_count(frame_count);
    }
}

// The decoders that the servers create from here on are WithholdingVideoDecoders, until the function after this one
// is called.
fn withhold_outputs_of_new_decoders() {
    let outputs = WithheldOutputs::create();
    *WITHHELD_OUTPUTS.lock().unwrap() = Some(outputs.clone());
    WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(Some(outputs));
}

fn stop_withholding_outputs_of_new_decoders() {
    WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(None);
}

fn wait_until_withheld_output_count_reaches(count: usize, timeout: Duration) -> bool {
    withheld_outputs().is_some_and(|outputs| outputs.wait_until_withheld_count_reaches(count, timeout))
}

fn release_next_withheld_output() -> bool {
    withheld_outputs().is_some_and(|outputs| outputs.release_next())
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

fn set_up_with_the_real_server() -> MutexGuard<'static, ()> {
    let guard = set_up();
    load_bundled_ffmpeg().unwrap();
    launch_servers_of_kind(true);
    use_remote_ffmpeg_decoders();
    close_real_servers_after_decoded_frames(0);
    stall_real_servers_after_decoded_frames(0);
    stop_withholding_outputs_of_new_decoders();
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
fn frames_decoded_by_the_real_server_match_local_decoding() {
    let _guard = set_up_with_the_real_server();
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
fn a_lost_real_server_is_relaunched_and_decoding_resumes_where_it_left_off() {
    let _guard = set_up_with_the_real_server();
    let stream = vp9_stream();
    let expected = decode_every_frame_locally_with_ffmpeg(&stream);

    let launches_before = SERVER_LAUNCH_COUNT.load(Ordering::SeqCst);
    close_real_servers_after_decoded_frames(7);
    let actual = decode_every_frame_of_codec_while(&vp9(), &stream, || {
        // Only the first server is lost.
        if SERVER_LAUNCH_COUNT.load(Ordering::SeqCst) > launches_before.wrapping_add(1) {
            close_real_servers_after_decoded_frames(0);
        }
    });
    close_real_servers_after_decoded_frames(0);
    assert_eq!(actual, expected);
    assert!(SERVER_LAUNCH_COUNT.load(Ordering::SeqCst) > launches_before.wrapping_add(1));
}

// The server decodes into a real VideoFramePool, whose slots are the limit.
#[test]
fn a_real_server_out_of_slots_is_waited_for_until_a_frame_is_released() {
    let _guard = set_up_with_the_real_server();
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
fn a_remote_decoder_is_named_after_the_real_server_decoder_it_decodes_with() {
    let _guard = set_up_with_the_real_server();
    let created = create_remote_vp9_decoder();
    let local_decoder = ffmpeg_video_decoders()[0].create(CodecID::VP9, &[]).unwrap();
    assert_eq!(created.decoder.name(), local_decoder.name());
    // The server hosts a decoder that withholds outputs before FFmpeg's, which no test is having it create here.
    assert_eq!(created.index, 1);
}

// The server answers the submissions a flush supersedes only once its decoder lets it, so the frames submitted after
// the flush must not wait behind them.
#[test]
fn superseded_submissions_to_the_real_server_are_not_waited_for_after_a_flush() {
    let _guard = set_up_with_the_real_server();
    let stream = vp9_stream();

    withhold_outputs_of_new_decoders();
    let maximum_withheld_output_count = WithholdingVideoDecoder::MAXIMUM_WITHHELD_OUTPUTS;
    let created = create_remote_vp9_decoder();
    stop_withholding_outputs_of_new_decoders();
    assert_eq!(created.index, 0);
    let mut decoder = created.decoder;
    decoder.set_decode_completed_callback(Some(Box::new(|_| {})));

    for coded_frame in &stream[..maximum_withheld_output_count + RemoteVideoDecoder::MAXIMUM_FRAMES_IN_FLIGHT] {
        decoder.receive_coded_data(coded_frame, DecodeIntent::Output).unwrap();
    }
    assert!(wait_until_withheld_output_count_reaches(
        maximum_withheld_output_count,
        Duration::from_milliseconds(5000)
    ));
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
        while release_next_withheld_output() {}
        match answer {
            Ok(answer) => assert_eq!(answer, DecoderErrorCategory::NeedsMoreInput),
            Err(_) => panic!("The frames submitted before the flush were waited for"),
        }
    });
}

struct DecodedAndDrained {
    digests: Vec<FrameDigest>,
    failure_categories: Vec<DecoderErrorCategory>,
}

fn decode_and_drain(decoder: &mut dyn VideoDecoder, frames: &[CodedFrame]) -> DecodedAndDrained {
    let mut digests = Vec::new();
    let mut failure_categories = Vec::new();
    let mut take_outputs = |decoder: &mut dyn VideoDecoder, until: DecoderErrorCategory| {
        let time_limit = TimeLimit::start_with_limit(Duration::from_seconds(5));
        loop {
            assert!(!time_limit.has_passed(), "Timed out waiting for the decoder");
            match take_next_output(decoder) {
                Ok(frame) => digests.push(digest_frame(&frame)),
                Err(error) if error.category() == until => return,
                Err(error) => failure_categories.push(error.category()),
            }
        }
    };
    for frame in frames {
        // The server reports a failure when it answers the frame, so the remote decoder never refuses one at once.
        decoder.receive_coded_data(frame, DecodeIntent::Output).unwrap();
        take_outputs(decoder, DecoderErrorCategory::NeedsMoreInput);
    }
    decoder.signal_end_of_stream();
    take_outputs(decoder, DecoderErrorCategory::EndOfStream);
    DecodedAndDrained {
        digests,
        failure_categories,
    }
}

#[test]
fn the_real_server_decodes_on_after_a_frame_fails() {
    let _guard = set_up_with_the_real_server();
    let stream = vp9_stream();
    let expected = decode_every_frame_locally_with_ffmpeg(&stream);

    *FAILING_TIMESTAMPS.lock().unwrap() = vec![stream[3].presentation_timestamp()];
    let mut decoder = RemoteVideoDecoder::try_create(&vp9(), &[], FAILING_DECODER_INDEX, DecoderSearch::OnlyAtIndex)
        .unwrap()
        .decoder;
    decoder.set_decode_completed_callback(Some(Box::new(|_| {})));

    let decoded = decode_and_drain(decoder.as_mut(), &stream[..8]);
    assert_eq!(decoded.failure_categories, vec![DecoderErrorCategory::Corrupted]);
    assert_eq!(decoded.digests, expected[..8]);

    // A flush starts the decoder over, which decodes the stream from its keyframe as before.
    decoder.flush();
    let decoded = decode_and_drain(decoder.as_mut(), &stream);
    FAILING_TIMESTAMPS.lock().unwrap().clear();
    assert_eq!(decoded.failure_categories, vec![DecoderErrorCategory::Corrupted]);
    assert_eq!(decoded.digests, expected);
}

#[test]
fn the_real_server_reports_failures_in_their_place_among_its_frames() {
    let _guard = set_up_with_the_real_server();
    let stream = vp9_stream();
    let expected = decode_every_frame_locally_with_ffmpeg(&stream);

    *FAILING_TIMESTAMPS.lock().unwrap() = vec![stream[3].presentation_timestamp(), stream[5].presentation_timestamp()];
    let mut decoder = RemoteVideoDecoder::try_create(&vp9(), &[], FAILING_DECODER_INDEX, DecoderSearch::OnlyAtIndex)
        .unwrap()
        .decoder;
    decoder.set_decode_completed_callback(Some(Box::new(|_| {})));

    // Nothing is taken until every frame has been submitted, so the decoder holds the frames and failures together.
    for frame in &stream[..8] {
        decoder.receive_coded_data(frame, DecodeIntent::Output).unwrap();
    }
    decoder.signal_end_of_stream();
    let mut outputs = Vec::new();
    let time_limit = TimeLimit::start_with_limit(Duration::from_seconds(5));
    loop {
        assert!(!time_limit.has_passed(), "Timed out waiting for the decoder");
        match take_next_output(decoder.as_mut()) {
            Ok(frame) => outputs.push(Ok(digest_frame(&frame))),
            Err(error) if error.category() == DecoderErrorCategory::EndOfStream => break,
            // Every frame taken so far has been released, which lets the server go on.
            Err(error) if error.category() == DecoderErrorCategory::TryAgain => {}
            Err(error) => outputs.push(Err(error.category())),
        }
    }
    FAILING_TIMESTAMPS.lock().unwrap().clear();

    // The failing decoder fails a frame once it has decoded it, so each failure comes out just ahead of its frame.
    let mut expected_outputs = Vec::new();
    for (index, digest) in expected[..8].iter().enumerate() {
        if index == 3 || index == 5 {
            expected_outputs.push(Err(DecoderErrorCategory::Corrupted));
        }
        expected_outputs.push(Ok(*digest));
    }
    assert_eq!(outputs, expected_outputs);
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
fn a_seek_discards_the_frames_the_real_server_has_in_flight() {
    let _guard = set_up_with_the_real_server();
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
