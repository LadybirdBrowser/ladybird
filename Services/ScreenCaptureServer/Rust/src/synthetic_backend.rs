/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// Sources that need no screen, which a headless browser and the tests capture, each filled with a colour of its own.
// A source that the user chose elsewhere is the synthetic one of its kind, by the label that it was chosen by.

use crate::backend::{
    Backend, CancelledSelection, CaptureStream, ChosenSource, CompletedSelection, FRAME_STORAGE_PER_STREAM,
    OpenStreamError, PendingSelection, SelectedSource, Selection, SelectionCompletion, SelectionError,
    SelectionOptions, SelectionResult, SourceEnd, StreamConfiguration, StreamSink, SurfaceKind, SyntheticSelection,
    TestHooks,
};
use crate::frame_rate::frame_interval;
use crate::scaling::scaled_frame_size;
use ak::time::MonotonicTime;
use libipc_rust::wire::File;
use libmedia_rust::gfx::Size;
use libmedia_rust::picture_feed::frame_storage::{FrameStorage, WeakFrameStorage};
use libmedia_rust::picture_feed::picture_format::PictureFormat;
use std::any::Any;
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::thread::JoinHandle;

pub const MONITOR_SIZE: Size<u32> = Size::new(1280, 720);
pub const WINDOW_SIZE: Size<u32> = Size::new(800, 600);
pub const MONITOR_LABEL: &str = "Synthetic monitor";
pub const WINDOW_LABEL: &str = "Synthetic window";

/// A colour as 8-bit luma and chroma by the matrix of ITU-R BT.601, in limited range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Yuv {
    pub y: u8,
    pub u: u8,
    pub v: u8,
}

/// sRGB (0, 120, 215).
pub const MONITOR_COLOR: Yuv = Yuv { y: 97, u: 187, v: 69 };
/// sRGB (215, 120, 0).
pub const WINDOW_COLOR: Yuv = Yuv { y: 132, u: 61, v: 178 };

#[derive(Clone)]
enum FrameClock {
    // Each stream makes its frames on a thread of its own, at its frame rate.
    RealTime,
    // A SyntheticFrameTicker makes the frames.
    Manual(Arc<ManualFrames>),
}

#[derive(Default)]
struct ManualFrames {
    streams: Mutex<Vec<Weak<StreamShared>>>,
    storages: Mutex<Vec<WeakFrameStorage>>,
}

/// Makes the frames of the streams of a backend that with_manual_frames() made, in place of a clock.
pub struct SyntheticFrameTicker(Arc<ManualFrames>);

impl SyntheticFrameTicker {
    /// Makes a frame of each stream that is open, unless its source is muted or ended, and returns when the frames were
    /// captured.
    pub fn tick(&self) -> MonotonicTime {
        let captured_at = MonotonicTime::now();
        let streams: Vec<_> = {
            let mut streams = self.0.streams.lock().unwrap();
            streams.retain(|stream| stream.strong_count() > 0);
            streams.iter().filter_map(Weak::upgrade).collect()
        };
        for stream in streams {
            stream.produce_frame(captured_at);
        }
        captured_at
    }

    /// How many frames the streams made whose storage they have not got back, including streams that are stopped.
    pub fn frames_out(&self) -> usize {
        let mut frames_out: usize = 0;
        self.0.storages.lock().unwrap().retain(|storage| {
            let Some(storage) = storage.upgrade() else {
                return false;
            };
            frames_out = frames_out.saturating_add(storage.frames_out());
            true
        });
        frames_out
    }
}

pub struct SyntheticBackend {
    // Taken by the next selection, which otherwise yields the monitor if it is offered and the window if not.
    next_selection: Option<SyntheticSelection>,
    clock: FrameClock,
}

impl Default for SyntheticBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl SyntheticBackend {
    pub fn new() -> Self {
        Self {
            next_selection: None,
            clock: FrameClock::RealTime,
        }
    }

    pub fn with_manual_frames() -> (Self, SyntheticFrameTicker) {
        let frames = Arc::new(ManualFrames::default());
        let backend = Self {
            next_selection: None,
            clock: FrameClock::Manual(frames.clone()),
        };
        (backend, SyntheticFrameTicker(frames))
    }

    fn selected(&self, kind: SurfaceKind, label: String) -> Selection {
        Selection {
            kind,
            label,
            source: Box::new(SyntheticSource::new(kind, self.clock.clone())),
        }
    }
}

struct SyntheticPendingSelection(Option<SelectionCompletion>);

impl PendingSelection for SyntheticPendingSelection {
    fn cancel(&mut self) -> CancelledSelection {
        drop(self.0.take());
        CancelledSelection::Over
    }
}

impl Backend for SyntheticBackend {
    fn select_source(
        &mut self,
        options: &SelectionOptions,
        completion: SelectionCompletion,
    ) -> Box<dyn PendingSelection> {
        let default_selection = if options.offer_monitors {
            SyntheticSelection::Monitor
        } else {
            SyntheticSelection::Window
        };
        let (kind, is_offered) = match self.next_selection.take().unwrap_or(default_selection) {
            SyntheticSelection::Monitor => (SurfaceKind::Monitor, options.offer_monitors),
            SyntheticSelection::Window => (SurfaceKind::Window, options.offer_windows),
            SyntheticSelection::CancelledByUser => {
                completion(Err(SelectionError::CancelledByUser));
                return Box::new(CompletedSelection);
            }
            SyntheticSelection::Failure => {
                completion(Err(SelectionError::Failed));
                return Box::new(CompletedSelection);
            }
            SyntheticSelection::WindowWhoseStreamsFailToOpen => {
                completion(if options.offer_windows {
                    Ok(Selection {
                        kind: SurfaceKind::Window,
                        label: WINDOW_LABEL.to_string(),
                        source: Box::new(WindowWhoseStreamsFailToOpen),
                    })
                } else {
                    Err(SelectionError::Failed)
                });
                return Box::new(CompletedSelection);
            }
            SyntheticSelection::StaysPending => return Box::new(SyntheticPendingSelection(Some(completion))),
        };
        if !is_offered {
            completion(Err(SelectionError::Failed));
            return Box::new(CompletedSelection);
        }
        let label = match kind {
            SurfaceKind::Monitor => MONITOR_LABEL,
            SurfaceKind::Window => WINDOW_LABEL,
        };
        completion(Ok(self.selected(kind, label.to_string())));
        Box::new(CompletedSelection)
    }

    // NB: The payload names a source of the platform, of which there is none here.
    fn use_chosen_source(&mut self, source: &ChosenSource, _: Option<File>) -> SelectionResult {
        let label = String::from_utf8_lossy(source.label.as_bytes()).into_owned();
        Ok(self.selected(source.kind, label))
    }

    fn test_hooks(&mut self) -> Option<&mut dyn TestHooks> {
        Some(self)
    }
}

// A window whose streams fail to open has no streams for a hook to act on.
fn synthetic_source(source: &mut dyn SelectedSource) -> Option<&SyntheticSource> {
    let source: &dyn Any = source;
    source.downcast_ref::<SyntheticSource>()
}

impl TestHooks for SyntheticBackend {
    fn set_next_selection(&mut self, selection: SyntheticSelection) {
        self.next_selection = Some(selection);
    }

    fn end_source(&mut self, source: &mut dyn SelectedSource, end: SourceEnd) {
        if let Some(source) = synthetic_source(source) {
            source.shared.end(end);
        }
    }

    fn set_source_muted(&mut self, source: &mut dyn SelectedSource, muted: bool) {
        if let Some(source) = synthetic_source(source) {
            source.shared.set_muted(muted);
        }
    }

    fn resize_source(&mut self, source: &mut dyn SelectedSource, width: u32, height: u32) {
        if let Some(source) = synthetic_source(source) {
            source.shared.state.lock().unwrap().size = Size::new(width, height);
        }
    }
}

struct WindowWhoseStreamsFailToOpen;

impl SelectedSource for WindowWhoseStreamsFailToOpen {
    fn open_stream(
        &mut self,
        _: &StreamConfiguration,
        _: Arc<dyn StreamSink>,
    ) -> Result<Box<dyn CaptureStream>, OpenStreamError> {
        Err(OpenStreamError::Failed(
            "The synthetic window cannot be captured".to_string(),
        ))
    }
}

struct SourceState {
    size: Size<u32>,
    muted: bool,
    end: Option<SourceEnd>,
    streams: Vec<Weak<StreamShared>>,
}

struct SourceShared {
    color: Yuv,
    state: Mutex<SourceState>,
}

impl SourceShared {
    fn live_streams(state: &mut SourceState) -> Vec<Arc<StreamShared>> {
        state.streams.retain(|stream| stream.strong_count() > 0);
        state.streams.iter().filter_map(Weak::upgrade).collect()
    }

    fn end(&self, end: SourceEnd) {
        let streams = {
            let mut state = self.state.lock().unwrap();
            if state.end.is_some() {
                return;
            }
            state.end = Some(end);
            Self::live_streams(&mut state)
        };
        for stream in streams {
            stream.sink.ended(end);
        }
    }

    fn set_muted(&self, muted: bool) {
        let streams = {
            let mut state = self.state.lock().unwrap();
            if state.muted == muted {
                return;
            }
            state.muted = muted;
            Self::live_streams(&mut state)
        };
        for stream in streams {
            stream.sink.muted_changed(muted);
        }
    }
}

struct SyntheticSource {
    shared: Arc<SourceShared>,
    clock: FrameClock,
}

impl SyntheticSource {
    fn new(kind: SurfaceKind, clock: FrameClock) -> Self {
        let (size, color) = match kind {
            SurfaceKind::Monitor => (MONITOR_SIZE, MONITOR_COLOR),
            SurfaceKind::Window => (WINDOW_SIZE, WINDOW_COLOR),
        };
        Self {
            shared: Arc::new(SourceShared {
                color,
                state: Mutex::new(SourceState {
                    size,
                    muted: false,
                    end: None,
                    streams: Vec::new(),
                }),
            }),
            clock,
        }
    }
}

impl SelectedSource for SyntheticSource {
    fn open_stream(
        &mut self,
        configuration: &StreamConfiguration,
        sink: Arc<dyn StreamSink>,
    ) -> Result<Box<dyn CaptureStream>, OpenStreamError> {
        let stream = Arc::new(StreamShared {
            source: self.shared.clone(),
            sink,
            configuration: configuration.clone(),
            storage: FrameStorage::new(PictureFormat::SRGB_I420, FRAME_STORAGE_PER_STREAM),
            stopped: Mutex::new(false),
            wake: Condvar::new(),
        });
        let is_muted = {
            let mut state = self.shared.state.lock().unwrap();
            if let Some(end) = state.end {
                return Err(OpenStreamError::SourceEnded(end));
            }
            state.streams.push(Arc::downgrade(&stream));
            state.muted
        };
        if is_muted {
            stream.sink.muted_changed(true);
        }

        let thread = match &self.clock {
            FrameClock::RealTime => {
                let clocked_stream = stream.clone();
                let thread = std::thread::Builder::new()
                    .name("Screen Capture".to_string())
                    .spawn(move || clocked_stream.make_frames_on_clock())
                    .map_err(|error| OpenStreamError::Failed(format!("Could not start a stream's thread: {error}")))?;
                Some(thread)
            }
            FrameClock::Manual(frames) => {
                frames.streams.lock().unwrap().push(Arc::downgrade(&stream));
                frames.storages.lock().unwrap().push(stream.storage.downgrade());
                None
            }
        };
        Ok(Box::new(SyntheticStream { shared: stream, thread }))
    }
}

struct StreamShared {
    source: Arc<SourceShared>,
    sink: Arc<dyn StreamSink>,
    configuration: StreamConfiguration,
    storage: FrameStorage,
    stopped: Mutex<bool>,
    wake: Condvar,
}

impl StreamShared {
    fn produce_frame(&self, captured_at: MonotonicTime) {
        // Held until the frame is made, so that a stream that stops fills no buffer after, not even one the reader had.
        let stopped = self.stopped.lock().unwrap();
        if *stopped {
            return;
        }
        let source_size = {
            let state = self.source.state.lock().unwrap();
            if state.muted || state.end.is_some() {
                return;
            }
            state.size
        };
        let size = scaled_frame_size(source_size, &self.configuration);
        let Some(mut buffer) = self.storage.take(size) else {
            return;
        };
        let Some(mut planes) = buffer.planes() else {
            return;
        };
        let (y, u, v) = planes.planes_mut();
        y.fill(self.source.color.y);
        u.fill(self.source.color.u);
        v.fill(self.source.color.v);
        self.sink.frame_captured(buffer, captured_at, captured_at);
        drop(stopped);
    }

    fn make_frames_on_clock(&self) {
        let mut next_frame_at = MonotonicTime::now();
        loop {
            {
                let mut stopped = self.stopped.lock().unwrap();
                loop {
                    if *stopped {
                        return;
                    }
                    let now = MonotonicTime::now();
                    if now >= next_frame_at {
                        break;
                    }
                    stopped = self
                        .wake
                        .wait_timeout(stopped, (next_frame_at - now).to_std_duration())
                        .unwrap()
                        .0;
                }
            }
            let captured_at = MonotonicTime::now();
            self.produce_frame(captured_at);
            let interval = frame_interval(&self.configuration);
            next_frame_at += interval;
            // A stream that fell behind does not make up for the frames it missed.
            if next_frame_at < captured_at {
                next_frame_at = captured_at + interval;
            }
        }
    }
}

struct SyntheticStream {
    shared: Arc<StreamShared>,
    thread: Option<JoinHandle<()>>,
}

impl CaptureStream for SyntheticStream {
    fn stop(&mut self) {
        *self.shared.stopped.lock().unwrap() = true;
        self.shared.wake.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for SyntheticStream {
    fn drop(&mut self) {
        self.stop();
    }
}
