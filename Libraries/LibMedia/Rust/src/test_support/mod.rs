/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2022-2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::color::color_metadata::ColorMetadata;
use crate::gfx::{IntSize, Size};
use crate::invalidate_held_data::InvalidateHeldData;
use crate::media_pipeline_node::MediaPipelineNode;
use crate::media_time::{MediaTimeProgression, MediaTimeReader, MediaTimeWriter};
use crate::pipeline_status::{PipelineCheckpoint, PipelineStatus, PipelineWakeHandler};
use crate::producers::video_producer::{VideoProducer, VideoProducerOutput};
use crate::subsampling::Subsampling;
use crate::video_frame::{VideoFrame, VideoFramePixels};
use crate::video_frame_metadata::frame_plane_layout;
use crate::video_frame_pool::{VideoFrameReleaseCallback, VideoFrameStorage};
use ak::time::{Duration, MonotonicTime};
use libcore_rust::anonymous_buffer::AnonymousBuffer;
use libcore_rust::test_support::ManuallyPumpedEventLoop;
pub use libcore_rust::test_support::{TEST_TIME_LIMIT, TimeLimit};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub mod demuxed_frames;
#[cfg(target_os = "macos")]
pub mod io_surface;
pub mod picture_feed;
// The helpers that load test media into a stream and create its demuxer.
pub mod streams;

pub fn test_media_directory() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../Tests/LibMedia")
}

// The path of a test media file named relative to the test media directory.
pub fn test_media_path(path: &str) -> PathBuf {
    test_media_directory().join(path.strip_prefix("./").unwrap_or(path))
}

pub fn read_test_file(path: &str) -> Vec<u8> {
    let path = test_media_path(path);
    std::fs::read(&path).unwrap_or_else(|error| panic!("Reading {}: {error}", path.display()))
}

// For a test that cannot run without a hardware or system decoder that this machine lacks. Machines that must have
// every such decoder set LADYBIRD_REQUIRE_SYSTEM_DECODERS, which makes this fail the test.
pub fn skip_unless_decoders_are_required(reason: impl std::fmt::Display) {
    let decoders_are_required =
        std::env::var_os("LADYBIRD_REQUIRE_SYSTEM_DECODERS").is_some_and(|value| !value.is_empty());
    assert!(
        !decoders_are_required,
        "{reason}, and LADYBIRD_REQUIRE_SYSTEM_DECODERS is set"
    );
    eprintln!("{reason}, skipping");
}

pub fn hexadecimal(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn assert_approximate(value: impl Into<f64>, expected: f64) {
    assert_approximate_with_error(value, expected, 0.0000005);
}

pub fn assert_approximate_with_error(value: impl Into<f64>, expected: f64, error: f64) {
    let value = value.into();
    assert!(
        (value - expected).abs() <= error,
        "{value} is not within {error} of {expected}"
    );
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExpectedScenePeak {
    pub milliseconds: i64,
    pub luminance: Option<f64>,
}

// The frames of these files were given scene peaks in decoding order, so a peak that does not follow its frame through
// reordering lands on a frame expecting another.
pub const HEVC_HDR10_PLUS_IN_SEI_SCENE_PEAKS: [ExpectedScenePeak; 6] = [
    ExpectedScenePeak {
        milliseconds: 0,
        luminance: Some(100.0),
    },
    ExpectedScenePeak {
        milliseconds: 33,
        luminance: Some(400.0),
    },
    ExpectedScenePeak {
        milliseconds: 67,
        luminance: Some(500.0),
    },
    ExpectedScenePeak {
        milliseconds: 100,
        luminance: Some(300.0),
    },
    ExpectedScenePeak {
        milliseconds: 133,
        luminance: Some(600.0),
    },
    ExpectedScenePeak {
        milliseconds: 167,
        luminance: Some(200.0),
    },
];
// Each frame's RPU takes another path through the syntax: a polynomial mapping, floating point coefficients, a reused
// mapping with compressed display management, nonlinear quantization, no display management at all, and MMR.
pub const HEVC_DOLBY_VISION_RPUS_SCENE_PEAKS: [ExpectedScenePeak; 6] = [
    ExpectedScenePeak {
        milliseconds: 0,
        luminance: Some(100.1),
    },
    ExpectedScenePeak {
        milliseconds: 33,
        luminance: Some(300.33),
    },
    ExpectedScenePeak {
        milliseconds: 67,
        luminance: Some(599.56),
    },
    ExpectedScenePeak {
        milliseconds: 100,
        luminance: Some(500.44),
    },
    ExpectedScenePeak {
        milliseconds: 133,
        luminance: None,
    },
    ExpectedScenePeak {
        milliseconds: 167,
        luminance: Some(399.72),
    },
];

// Each expected frame has to be checked exactly once, whatever order the frames come in.
pub struct ScenePeakChecker<'a> {
    expected_scene_peaks: &'a [ExpectedScenePeak],
    checked: Vec<bool>,
}

impl<'a> ScenePeakChecker<'a> {
    pub fn new(expected_scene_peaks: &'a [ExpectedScenePeak]) -> Self {
        Self {
            expected_scene_peaks,
            checked: vec![false; expected_scene_peaks.len()],
        }
    }

    pub fn check(&mut self, timestamp: Duration, maximum_scene_luminance: Option<f32>) {
        let mut expected_index = None;
        for (index, expected) in self.expected_scene_peaks.iter().enumerate() {
            if expected.milliseconds == timestamp.to_milliseconds() {
                expected_index = Some(index);
            }
        }
        assert!(expected_index.is_some());
        let expected_index = expected_index.unwrap();
        assert!(!self.checked[expected_index]);
        self.checked[expected_index] = true;

        let expected = &self.expected_scene_peaks[expected_index];
        assert_eq!(maximum_scene_luminance.is_some(), expected.luminance.is_some());
        let (Some(maximum_scene_luminance), Some(expected_luminance)) = (maximum_scene_luminance, expected.luminance)
        else {
            return;
        };
        assert!(maximum_scene_luminance.is_finite());
        assert!((f64::from(maximum_scene_luminance) - expected_luminance).abs() <= 0.5);
    }

    pub fn expect_every_frame_checked(&self) {
        for checked in &self.checked {
            assert!(checked);
        }
    }
}

pub fn milliseconds(count: i64) -> Duration {
    Duration::from_milliseconds(count)
}

// A clock that is at the given time at its anchor, and is either stopped there or advancing from there.
pub struct AnchoredClock {
    pub anchor: MonotonicTime,
    pub writer: MediaTimeWriter,
}

impl AnchoredClock {
    pub fn new(time: Duration, progression: MediaTimeProgression) -> Self {
        let anchor = MonotonicTime::now();
        let mut writer = MediaTimeWriter::create().unwrap();
        writer.publish_monotonic_anchor(anchor, time, 1.0, progression);
        Self { anchor, writer }
    }

    pub fn reader(&self) -> MediaTimeReader {
        MediaTimeReader::create(self.writer.duplicate_buffer().unwrap()).unwrap()
    }
}

pub const TEST_FRAME_SIZE: IntSize = IntSize::new(2, 2);
pub const TEST_FRAME_BIT_DEPTH: u8 = 8;

// The pixels of a 4:2:0 picture of the test frame size, in a buffer that holds zeros.
pub fn create_test_frame_pixels() -> VideoFramePixels {
    let layout = frame_plane_layout(TEST_FRAME_SIZE, TEST_FRAME_BIT_DEPTH, Subsampling::yuv420(), false).unwrap();
    VideoFramePixels::SharedMemory(AnonymousBuffer::create(layout.total_byte_count).unwrap())
}

pub fn create_test_frame_with_release_callback(
    timestamp: Duration,
    duration: Duration,
    on_release: Option<VideoFrameReleaseCallback>,
) -> Arc<VideoFrame> {
    let storage = Arc::new(VideoFrameStorage::new(create_test_frame_pixels(), 0, on_release));
    Arc::new(VideoFrame::new(
        timestamp,
        duration,
        Size::new(2, 2),
        TEST_FRAME_BIT_DEPTH,
        Subsampling::yuv420(),
        ColorMetadata::default(),
        storage,
        None,
    ))
}

pub fn create_test_frame(timestamp: Duration, duration: Duration) -> Arc<VideoFrame> {
    create_test_frame_with_release_callback(timestamp, duration, None)
}

#[derive(Default)]
struct ScriptedVideoProducerState {
    outputs: VecDeque<VideoProducerOutput>,
    seek_count: usize,
    last_seek_timestamp: Option<Duration>,
    start_count: usize,
    suspend_count: usize,
}

#[derive(Default)]
pub struct ScriptedVideoProducer {
    mutex: Mutex<ScriptedVideoProducerState>,
    wake_handler: Mutex<WakeHandlerState>,
}

#[derive(Default)]
struct WakeHandlerState {
    // Counts the times the handler was set.
    generation: u64,
    handler: Option<PipelineWakeHandler>,
    is_waking: bool,
    // A wake from inside the handler, which runs the handler again once it returns.
    wakes_again: bool,
}

impl ScriptedVideoProducer {
    pub fn create() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn append_frame(&self, frame: Arc<VideoFrame>) {
        self.append_output(Some(frame), PipelineStatus::HaveData, 0);
    }

    pub fn append_output(
        &self,
        frame: Option<Arc<VideoFrame>>,
        status: PipelineStatus,
        checkpoint: PipelineCheckpoint,
    ) {
        let mut state = self.mutex.lock().unwrap();
        state.outputs.push_back(VideoProducerOutput {
            frame,
            status,
            checkpoint,
        });
    }

    pub fn wake(&self) {
        // The handler is called without the lock held, so that it may replace itself, as a sink that disconnects does.
        let (generation, handler) = {
            let mut wake_handler = self.wake_handler.lock().unwrap();
            if wake_handler.is_waking {
                wake_handler.wakes_again = true;
                return;
            }
            let Some(handler) = wake_handler.handler.take() else {
                return;
            };
            wake_handler.is_waking = true;
            (wake_handler.generation, handler)
        };
        let mut handler = handler;
        loop {
            handler();
            let mut wake_handler = self.wake_handler.lock().unwrap();
            let wakes_again = std::mem::take(&mut wake_handler.wakes_again);
            if wake_handler.generation != generation {
                wake_handler.is_waking = false;
                drop(wake_handler);
                drop(handler);
                if wakes_again {
                    self.wake();
                }
                return;
            }
            if !wakes_again {
                wake_handler.handler = Some(handler);
                wake_handler.is_waking = false;
                return;
            }
        }
    }

    pub fn seek_count(&self) -> usize {
        self.mutex.lock().unwrap().seek_count
    }

    pub fn last_seek_timestamp(&self) -> Option<Duration> {
        self.mutex.lock().unwrap().last_seek_timestamp
    }

    pub fn start_count(&self) -> usize {
        self.mutex.lock().unwrap().start_count
    }

    pub fn suspend_count(&self) -> usize {
        self.mutex.lock().unwrap().suspend_count
    }
}

impl MediaPipelineNode for ScriptedVideoProducer {}

impl VideoProducer for ScriptedVideoProducer {
    fn start(&self) {
        let mut state = self.mutex.lock().unwrap();
        state.start_count += 1;
    }

    fn suspend(&self) {
        let mut state = self.mutex.lock().unwrap();
        state.suspend_count += 1;
    }

    fn peek(&self) -> VideoProducerOutput {
        let state = self.mutex.lock().unwrap();
        let Some(output) = state.outputs.front() else {
            return VideoProducerOutput {
                frame: None,
                status: PipelineStatus::Pending,
                checkpoint: 0,
            };
        };
        output.clone()
    }

    fn consume(&self) {
        let mut state = self.mutex.lock().unwrap();
        state.outputs.pop_front().unwrap();
    }

    fn set_wake_handler(&self, handler: Option<PipelineWakeHandler>) {
        let mut wake_handler = self.wake_handler.lock().unwrap();
        wake_handler.generation += 1;
        wake_handler.handler = handler;
    }

    fn seek(&self, timestamp: Duration, _: InvalidateHeldData) {
        let mut state = self.mutex.lock().unwrap();
        state.seek_count += 1;
        state.last_seek_timestamp = Some(timestamp);
    }
}

pub const SHORT_AUTO_SUSPEND_TIMEOUT: Duration = Duration::from_milliseconds(50);

pub fn sleep_past_the_idle_timeout() {
    std::thread::sleep(std::time::Duration::from_millis(
        (SHORT_AUTO_SUSPEND_TIMEOUT.to_milliseconds() * 4) as u64,
    ));
}

// A stalled test thread can leave the producer idle long enough to suspend before it is ever seen with data.
pub fn has_data_or_already_suspended(status: PipelineStatus) -> bool {
    status == PipelineStatus::HaveData || status == PipelineStatus::Suspended
}

#[test]
fn test_media_is_found_by_relative_paths() {
    assert!(test_media_path("./vp9_in_webm.webm").is_file());
    assert_eq!(&read_test_file("vp9_in_webm.webm")[..4], [0x1a, 0x45, 0xdf, 0xa3]);
}

#[test]
fn scene_peaks_are_checked_once_each() {
    let mut checker = ScenePeakChecker::new(&HEVC_DOLBY_VISION_RPUS_SCENE_PEAKS);
    for expected in HEVC_DOLBY_VISION_RPUS_SCENE_PEAKS.iter().rev() {
        checker.check(
            Duration::from_milliseconds(expected.milliseconds),
            expected.luminance.map(|luminance| luminance as f32),
        );
    }
    checker.expect_every_frame_checked();
}
