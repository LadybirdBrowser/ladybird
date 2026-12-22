/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// A stream of a source, with a capture session and frame pool of its own, whose frames the GPU converts as they arrive.
// Whatever the stream tells the sink, it tells under its lock, so that nothing reaches the sink once it is stopped.

use crate::backend::{FRAME_STORAGE_PER_STREAM, SourceEnd, StreamConfiguration, StreamSink};
use crate::frame_rate::frame_interval;
use crate::scaling::scaled_frame_size;
use crate::windows_graphics_capture::conversion::{Conversion, ConversionSizes, Readback, ReadbackError};
use crate::windows_graphics_capture::device::CaptureDevice;
use crate::windows_graphics_capture::pacing::{
    captured_at, frame_pool_size_after_frame, minimum_update_interval, shown_source_size,
};
use crate::windows_graphics_capture::source::SourceShared;
use crate::windows_graphics_capture::source_watch::SourceChange;
use ak::time::{Duration, MonotonicTime};
use libmedia_rust::gfx::Size;
use libmedia_rust::picture_feed::frame_pacing::FramePacer;
use libmedia_rust::picture_feed::frame_storage::{FrameBuffer, FrameStorage};
use libmedia_rust::picture_feed::picture_format::PictureFormat;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Graphics::Direct3D11::{D3D11_TEXTURE2D_DESC, ID3D11Texture2D};
use windows::Win32::System::WinRT::Direct3D11::IDirect3DDxgiInterfaceAccess;
use windows::core::{IInspectable, Interface};

/// The textures that the system captures into for a stream. One is the stream's while it converts a frame, and the
/// system captures into the other meanwhile.
const FRAME_POOL_BUFFERS: i32 = 2;

fn size_of(size: SizeInt32) -> Size<u32> {
    Size::new(
        u32::try_from(size.Width).unwrap_or(0),
        u32::try_from(size.Height).unwrap_or(0),
    )
}

fn size_int32_of(size: Size<u32>) -> SizeInt32 {
    SizeInt32 {
        Width: i32::try_from(size.width()).unwrap_or(i32::MAX),
        Height: i32::try_from(size.height()).unwrap_or(i32::MAX),
    }
}

fn time_span_of(duration: Duration) -> TimeSpan {
    TimeSpan {
        Duration: duration.to_nanoseconds().wrapping_div(100),
    }
}

// The GPU converts the frame, which the stream's thread then reads back into the buffer.
struct PendingFrame {
    readback: Readback,
    buffer: FrameBuffer,
    captured_at: MonotonicTime,
    send_at: MonotonicTime,
}

struct StreamState {
    configuration: StreamConfiguration,
    pacer: FramePacer,
    frame_pool_size: Size<u32>,
    conversion: Option<Conversion>,
    is_muted: bool,
    // Stopped by the service, or ended by the source or by a failure.
    is_over: bool,
}

struct PendingFrames {
    frames: VecDeque<PendingFrame>,
    should_stop: bool,
}

pub struct StreamShared {
    source: Arc<SourceShared>,
    device: Arc<CaptureDevice>,
    sink: Arc<dyn StreamSink>,
    state: Mutex<StreamState>,
    storage: FrameStorage,
    pending_frames: Mutex<PendingFrames>,
    frame_is_pending: Condvar,
}

impl StreamShared {
    fn lock(&self) -> MutexGuard<'_, StreamState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_pending_frames(&self) -> MutexGuard<'_, PendingFrames> {
        self.pending_frames.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn end(&self, state: &mut StreamState, end: SourceEnd) {
        if !state.is_over {
            state.is_over = true;
            self.sink.ended(end);
        }
    }

    // NB: A stream that went on without its frames would leave the page waiting for them.
    fn end_as_it_cannot_make_frames(&self, error: &windows::core::Error) {
        let mut state = self.lock();
        if !state.is_over {
            ak::warnln!("ScreenCaptureServer: Could not capture a frame: {error}");
            self.end(&mut state, SourceEnd::Failed);
        }
    }

    pub fn source_changed(&self, change: SourceChange) {
        let mut state = self.lock();
        if state.is_over {
            return;
        }
        match change {
            SourceChange::Muted | SourceChange::Unmuted => {
                let is_muted = change == SourceChange::Muted;
                if state.is_muted != is_muted {
                    state.is_muted = is_muted;
                    self.sink.muted_changed(is_muted);
                }
            }
            SourceChange::Ended(end) => self.end(&mut state, end),
        }
    }

    fn texture_of(frame: &Direct3D11CaptureFrame) -> windows::core::Result<(ID3D11Texture2D, Size<u32>)> {
        let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
        // SAFETY: The surface of a frame of a Direct3D frame pool is a texture.
        let texture: ID3D11Texture2D = unsafe { access.GetInterface()? };
        let mut description = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: The description is a local that the call writes to.
        unsafe { texture.GetDesc(&raw mut description) };
        Ok((texture, Size::new(description.Width, description.Height)))
    }

    fn frame_arrived(&self, frame_pool: &Direct3D11CaptureFramePool) {
        let arrived_at = MonotonicTime::now();
        let Ok(frame) = frame_pool.TryGetNextFrame() else {
            return;
        };
        // NB: A source that shows again shows it first by its frames. The frame that shows a restored window again
        //     shows it as it was while minimized, so it is not kept.
        if self.lock().is_muted {
            self.source.look();
            let _ = frame.Close();
            return;
        }
        let result = self.keep_frame(frame_pool, &frame, arrived_at);
        // NB: The texture goes back to the pool here, after which the GPU still reads it for the work that was asked
        //     of it before.
        let _ = frame.Close();
        if let Err(error) = result {
            self.end_as_it_cannot_make_frames(&error);
        }
    }

    fn keep_frame(
        &self,
        frame_pool: &Direct3D11CaptureFramePool,
        frame: &Direct3D11CaptureFrame,
        arrived_at: MonotonicTime,
    ) -> windows::core::Result<()> {
        let mut state = self.lock();
        if state.is_over || state.is_muted {
            return Ok(());
        }

        let content_size = size_of(frame.ContentSize()?);
        if let Some(new_size) = frame_pool_size_after_frame(content_size, state.frame_pool_size) {
            frame_pool.Recreate(
                &self.device.capture_device,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                FRAME_POOL_BUFFERS,
                size_int32_of(new_size),
            )?;
            state.frame_pool_size = new_size;
        }
        let (texture, texture_size) = Self::texture_of(frame)?;
        let Some(source_size) = shown_source_size(content_size, texture_size) else {
            return Ok(());
        };

        let frame_interval = frame_interval(&state.configuration);
        let send_at = state.pacer.send_time_of_frame_arriving_at(arrived_at, frame_interval);
        let frame_size = scaled_frame_size(source_size, &state.configuration);

        let sizes = ConversionSizes {
            texture: texture_size,
            source: source_size,
            frame: frame_size,
        };
        if state
            .conversion
            .as_ref()
            .is_none_or(|conversion| conversion.sizes() != sizes)
        {
            state.conversion = None;
            state.conversion = Some(Conversion::create(&self.device, sizes)?);
        }
        let Some(conversion) = &state.conversion else {
            return Ok(());
        };

        let captured_at = captured_at(frame.SystemRelativeTime()?.Duration, arrived_at);
        let Some(buffer) = self.storage.take(frame_size) else {
            return Ok(());
        };
        let Some(readback) = conversion.start(&self.device, &texture)? else {
            return Ok(());
        };
        self.lock_pending_frames().frames.push_back(PendingFrame {
            readback,
            buffer,
            captured_at,
            send_at,
        });
        self.frame_is_pending.notify_one();
        Ok(())
    }

    fn should_stop_reading_back(&self) -> bool {
        self.lock_pending_frames().should_stop
    }

    fn read_back(&self, pending: PendingFrame) {
        let PendingFrame {
            readback,
            mut buffer,
            captured_at,
            send_at,
        } = pending;
        let result = match buffer.planes() {
            Some(mut planes) => readback.read_into(&self.device, &mut planes, || self.should_stop_reading_back()),
            None => Err(ReadbackError::TooSmall),
        };
        drop(readback);
        if let Err(error) = result {
            drop(buffer);
            if let ReadbackError::Windows(error) = error {
                self.end_as_it_cannot_make_frames(&error);
            }
            return;
        }
        let state = self.lock();
        if !state.is_over && !state.is_muted {
            self.sink.frame_captured(buffer, captured_at, send_at);
        }
    }

    fn keep_reading_back(&self) {
        loop {
            let pending = {
                let mut pending_frames = self.lock_pending_frames();
                loop {
                    if pending_frames.should_stop {
                        return;
                    }
                    if let Some(pending) = pending_frames.frames.pop_front() {
                        break pending;
                    }
                    pending_frames = self
                        .frame_is_pending
                        .wait(pending_frames)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            };
            self.read_back(pending);
        }
    }
}

pub struct WindowsGraphicsCaptureStream {
    shared: Arc<StreamShared>,
    frame_pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    frame_arrived_token: Option<i64>,
    reader: Option<JoinHandle<()>>,
}

impl WindowsGraphicsCaptureStream {
    pub fn open(
        item: &GraphicsCaptureItem,
        device: Arc<CaptureDevice>,
        source: Arc<SourceShared>,
        configuration: &StreamConfiguration,
        sink: Arc<dyn StreamSink>,
    ) -> windows::core::Result<Self> {
        let frame_pool_size = size_of(item.Size()?);
        let frame_pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &device.capture_device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            FRAME_POOL_BUFFERS,
            size_int32_of(frame_pool_size),
        )?;
        let session = frame_pool.CreateCaptureSession(item)?;
        let shared = Arc::new(StreamShared {
            source,
            device,
            sink,
            state: Mutex::new(StreamState {
                configuration: configuration.clone(),
                pacer: FramePacer::default(),
                frame_pool_size,
                conversion: None,
                is_muted: false,
                is_over: false,
            }),
            storage: FrameStorage::new(PictureFormat::SRGB_I420, FRAME_STORAGE_PER_STREAM),
            pending_frames: Mutex::new(PendingFrames {
                frames: VecDeque::with_capacity(FRAME_STORAGE_PER_STREAM),
                should_stop: false,
            }),
            frame_is_pending: Condvar::new(),
        });
        let mut stream = Self {
            shared,
            frame_pool,
            session,
            frame_arrived_token: None,
            reader: None,
        };
        stream.apply_configuration(configuration);

        let reading_stream = stream.shared.clone();
        stream.reader = Some(
            std::thread::Builder::new()
                .name("Screen Capture Readback".to_string())
                .spawn(move || reading_stream.keep_reading_back())
                .map_err(|_| windows::core::Error::from(windows::Win32::Foundation::E_OUTOFMEMORY))?,
        );
        let arriving_stream = Arc::downgrade(&stream.shared);
        stream.frame_arrived_token = Some(stream.frame_pool.FrameArrived(&TypedEventHandler::<
            Direct3D11CaptureFramePool,
            IInspectable,
        >::new(move |frame_pool, _| {
            if let (Some(stream), Some(frame_pool)) = (arriving_stream.upgrade(), frame_pool.as_ref()) {
                stream.frame_arrived(frame_pool);
            }
            Ok(())
        }))?);
        Ok(stream)
    }

    pub fn shared(&self) -> &Arc<StreamShared> {
        &self.shared
    }

    pub fn start(&self) -> windows::core::Result<()> {
        self.session.StartCapture()
    }

    // NB: Each of these is only there on some versions of Windows, and the stream does without where it is not.
    fn apply_configuration(&self, configuration: &StreamConfiguration) {
        let _ = self.session.SetIsCursorCaptureEnabled(configuration.show_cursor);
        let _ = self
            .session
            .SetMinUpdateInterval(time_span_of(minimum_update_interval(frame_interval(configuration))));
    }
}

impl crate::backend::CaptureStream for WindowsGraphicsCaptureStream {
    fn stop(&mut self) {
        self.shared.lock().is_over = true;
        if let Some(token) = self.frame_arrived_token.take() {
            let _ = self.frame_pool.RemoveFrameArrived(token);
        }
        let _ = self.session.Close();
        let _ = self.frame_pool.Close();
        self.shared.lock_pending_frames().should_stop = true;
        self.shared.frame_is_pending.notify_all();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        // NB: Frames that were never read back go, and their buffers with them.
        let pending = std::mem::take(&mut self.shared.lock_pending_frames().frames);
        drop(pending);
    }
}

impl Drop for WindowsGraphicsCaptureStream {
    fn drop(&mut self) {
        crate::backend::CaptureStream::stop(self);
    }
}
