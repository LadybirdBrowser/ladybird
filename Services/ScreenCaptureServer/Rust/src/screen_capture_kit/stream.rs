/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The streams of a selected source, each an SCStream of its content filter, which is only messaged on the main thread.
// Each frame is copied out of its surface on the stream's serial queue, which lets the surface go back to the system.

use super::ScreenCaptureKitSource;
use super::frameworks::{CMTime, Frameworks};
use super::stream_driver::{
    FrameStatus, OutputConfiguration, StreamDriver, StreamPlatform, source_end_for_error, source_size_of_frame,
};
use crate::backend::{CaptureStream, FRAME_STORAGE_PER_STREAM, OpenStreamError, StreamConfiguration, StreamSink};
use crate::pixels::copy_nv12;
use ak::time::{Duration, MonotonicTime};
use ladybird_objc::{
    AutoreleasePool, Block, Class, ClassDefinition, DefinedClass, DispatchQueue, Id, ObjcBool, RawId, ThreadSafeId,
    sel, send,
};
use libmedia_rust::gfx::Size;
use libmedia_rust::picture_feed::frame_storage::{FrameBuffer, FrameStorage};
use libmedia_rust::picture_feed::picture_format::PictureFormat;
use libmedia_rust::video_surface::{IOSurfaceHandle, validate_video_surface};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

// The surface that a stream copies a frame out of, and two for the system to fill meanwhile.
const QUEUE_DEPTH: usize = 3;

// `kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange`, '420v', of <CoreVideo/CVPixelBuffer.h>: 8-bit luma and chroma by
// the matrix that the stream asks for, in limited range, with chroma at half the size each way and interleaved.
const PIXEL_FORMAT_420V: u32 = u32::from_be_bytes(*b"420v");

// SCStreamOutputTypeScreen of <ScreenCaptureKit/SCStream.h>.
const OUTPUT_TYPE_SCREEN: isize = 0;

// kIOSurfaceLockReadOnly of <IOSurface/IOSurfaceTypes.h>.
const IO_SURFACE_LOCK_READ_ONLY: u32 = 1;

#[link(name = "IOSurface", kind = "framework")]
unsafe extern "C" {
    fn IOSurfaceLock(surface: *mut c_void, options: u32, seed: *mut u32) -> i32;
    fn IOSurfaceUnlock(surface: *mut c_void, options: u32, seed: *mut u32) -> i32;
}

#[repr(C)]
#[derive(Default)]
struct MachTimebaseInfo {
    numerator: u32,
    denominator: u32,
}

unsafe extern "C" {
    fn mach_absolute_time() -> u64;
    fn mach_timebase_info(info: *mut MachTimebaseInfo) -> i32;
}

/// The nanoseconds of a span of `mach_absolute_time()` ticks.
pub fn host_ticks_to_nanoseconds(ticks: u64, numerator: u32, denominator: u32) -> i64 {
    let nanoseconds = u128::from(ticks)
        .saturating_mul(u128::from(numerator))
        .checked_div(u128::from(denominator))
        .unwrap_or(0);
    i64::try_from(nanoseconds).unwrap_or(i64::MAX)
}

/// When a frame that the window server showed at the host time was captured, on the monotonic clock that the processes
/// share. The two clocks differ by the time that the machine slept, but not across the age of a frame.
fn captured_at(display_time: Option<u64>) -> MonotonicTime {
    let now = MonotonicTime::now();
    let Some(display_time) = display_time else {
        return now;
    };
    let mut timebase = MachTimebaseInfo::default();
    // SAFETY: The call writes the timebase of the host clock to the struct that it is given, and the clock is read.
    let host_now = unsafe {
        if mach_timebase_info(&raw mut timebase) != 0 {
            return now;
        }
        mach_absolute_time()
    };
    let age = host_ticks_to_nanoseconds(
        host_now.saturating_sub(display_time),
        timebase.numerator,
        timebase.denominator,
    );
    now - Duration::from_nanoseconds(age)
}

struct SurfaceLockedForReading<'surface>(&'surface IOSurfaceHandle);

impl<'surface> SurfaceLockedForReading<'surface> {
    fn lock(surface: &'surface IOSurfaceHandle) -> Option<Self> {
        // SAFETY: The handle holds the surface, and the lock takes no seed.
        let result = unsafe {
            IOSurfaceLock(
                surface.core_foundation_pointer(),
                IO_SURFACE_LOCK_READ_ONLY,
                std::ptr::null_mut(),
            )
        };
        (result == 0).then_some(Self(surface))
    }

    // Every row of the plane, which validate_video_surface() found to lie within the surface.
    fn plane(&self, plane: usize) -> Option<&[u8]> {
        let start = self.0.data_of_plane(plane).cast::<u8>().cast_const();
        if start.is_null() {
            return None;
        }
        let byte_count = self
            .0
            .bytes_per_row_of_plane(plane)
            .checked_mul(self.0.plane_height(plane))?;
        // SAFETY: The surface is locked, so its planes stay where they are and the system writes none of them.
        Some(unsafe { ak::slice_from_raw_parts(start, byte_count) })
    }
}

impl Drop for SurfaceLockedForReading<'_> {
    fn drop(&mut self) {
        // SAFETY: This locked the surface for reading, which the handle still holds.
        unsafe {
            IOSurfaceUnlock(
                self.0.core_foundation_pointer(),
                IO_SURFACE_LOCK_READ_ONLY,
                std::ptr::null_mut(),
            );
        }
    }
}

// The caller passes a live sample buffer.
unsafe fn copy_sample_into_frame(
    frameworks: &Frameworks,
    sample: NonNull<c_void>,
    storage: &FrameStorage,
    has_warned_of_pixel_format: &AtomicBool,
) -> Option<FrameBuffer> {
    // SAFETY: The caller passes a live sample buffer, whose pixel buffer and surface live as long as it does.
    let (surface, pixel_format, width, height) = unsafe {
        let pixel_buffer = frameworks.pixel_buffer_of(sample.as_ptr());
        if pixel_buffer.is_null() {
            return None;
        }
        frameworks.describe_pixel_buffer(pixel_buffer)
    };
    let surface = NonNull::new(surface)?;
    if pixel_format != PIXEL_FORMAT_420V {
        if !has_warned_of_pixel_format.swap(true, Ordering::Relaxed) {
            ak::warnln!(
                "ScreenCaptureServer: ScreenCaptureKit made frames of pixel format {:#010x}, not '420v'",
                pixel_format
            );
        }
        return None;
    }
    let size = Size::new(u32::try_from(width).ok()?, u32::try_from(height).ok()?);
    let mut buffer = storage.take(size)?;

    // SAFETY: The surface is the one behind the sample buffer's pixel buffer, and the handle retains it.
    let surface_handle = unsafe { IOSurfaceHandle::from_ref(surface.as_ptr()) };
    let locked_surface = SurfaceLockedForReading::lock(&surface_handle)?;
    if validate_video_surface(&surface_handle).is_err() {
        return None;
    }
    let surface_size = (surface_handle.plane_width(0), surface_handle.plane_height(0));
    if width > surface_size.0 || height > surface_size.1 {
        return None;
    }
    let mut planes = buffer.planes()?;
    let is_copied = copy_nv12(
        locked_surface.plane(0)?,
        surface_handle.bytes_per_row_of_plane(0),
        locked_surface.plane(1)?,
        surface_handle.bytes_per_row_of_plane(1),
        &mut planes,
    );
    drop(locked_surface);
    is_copied.then_some(buffer)
}

/// An SCStream, which is only messaged on the main thread, for as long as its stream has not stopped.
type StreamHandle = Arc<Mutex<Option<ThreadSafeId>>>;

fn stream_of(handle: &StreamHandle) -> Option<ThreadSafeId> {
    handle.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

pub struct ScreenCaptureKitPlatform {
    stream: StreamHandle,
    frameworks: Arc<Frameworks>,
}

impl StreamPlatform for ScreenCaptureKitPlatform {
    fn request_output(&self, output: OutputConfiguration) {
        let stream = self.stream.clone();
        let frameworks = self.frameworks.clone();
        // NB: A stream that stops meanwhile is not reconfigured.
        DispatchQueue::main().run_async(move || {
            let Some(stream) = stream_of(&stream) else {
                return;
            };
            let _pool = AutoreleasePool::push();
            let Some(configuration) = stream_configuration(&frameworks, &output) else {
                return;
            };
            let completion = Block::<fn(RawId)>::once(move |error: RawId| {
                if !error.is_nil() {
                    let (_, _, description) = frameworks.describe_error(error.as_ptr());
                    ak::warnln!("ScreenCaptureServer: Could not reconfigure a stream: {description}");
                }
            });
            // SAFETY: A stream takes a configuration and a block that takes an error, which may be nil.
            unsafe {
                send::<_, ()>(
                    stream.as_ptr(),
                    sel!("updateConfiguration:completionHandler:"),
                    (configuration.as_ptr(), completion.as_ptr()),
                );
            }
        });
    }
}

/// What ScreenCaptureKit is configured to make the frames of a stream as.
fn stream_configuration(frameworks: &Frameworks, output: &OutputConfiguration) -> Option<Id> {
    let configuration = Class::named(c"SCStreamConfiguration")?.new_object();
    let set_flag_where_known = |setter, value: bool| {
        if configuration.responds_to(setter) {
            // SAFETY: The setter is that of a BOOL property.
            unsafe { send::<_, ()>(configuration.as_ptr(), setter, (ObjcBool::from(value),)) };
        }
    };
    // SAFETY: Each setter takes a value of the type of its property: sizes, a four-character code, strings that
    // CoreGraphics exports, a time, an integer and BOOLs.
    unsafe {
        let object = configuration.as_ptr();
        send::<_, ()>(object, sel!("setWidth:"), (output.size.width() as usize,));
        send::<_, ()>(object, sel!("setHeight:"), (output.size.height() as usize,));
        send::<_, ()>(object, sel!("setPixelFormat:"), (PIXEL_FORMAT_420V,));
        send::<_, ()>(object, sel!("setColorMatrix:"), (frameworks.bt601_matrix.as_ptr(),));
        send::<_, ()>(
            object,
            sel!("setColorSpaceName:"),
            (frameworks.srgb_color_space.as_ptr(),),
        );
        send::<_, ()>(
            object,
            sel!("setMinimumFrameInterval:"),
            (CMTime::frame_interval_at(output.frame_rate),),
        );
        send::<_, ()>(object, sel!("setQueueDepth:"), (QUEUE_DEPTH as isize,));
        send::<_, ()>(object, sel!("setShowsCursor:"), (ObjcBool::from(output.shows_cursor),));
        // NB: A source that grows or shrinks still fits whole until the stream is reconfigured for its new size.
        send::<_, ()>(object, sel!("setScalesToFit:"), (ObjcBool::from(true),));
    }
    set_flag_where_known(sel!("setPreservesAspectRatio:"), true);
    set_flag_where_known(sel!("setIgnoreShadowsSingleWindow:"), true);
    Some(configuration)
}

pub struct StreamOutput {
    driver: Arc<StreamDriver<ScreenCaptureKitPlatform>>,
    frameworks: Arc<Frameworks>,
    storage: FrameStorage,
    has_warned_of_pixel_format: AtomicBool,
}

pub type StreamOutputClass = DefinedClass<StreamOutput>;

pub fn register_stream_output_class() -> Option<StreamOutputClass> {
    ClassDefinition::<StreamOutput>::new(c"LadybirdScreenCaptureStreamOutput")
        .conforming_to(c"SCStreamOutput")
        .conforming_to(c"SCStreamDelegate")
        .with_method(
            sel!("stream:didOutputSampleBuffer:ofType:"),
            |output: &StreamOutput, _stream: RawId, sample: *mut c_void, output_type: isize| {
                output.sample_arrived(sample, output_type);
            },
        )
        .with_method(
            sel!("stream:didStopWithError:"),
            |output: &StreamOutput, _stream: RawId, error: RawId| {
                let (is_screen_capture_kit_error, code, description) = output.frameworks.describe_error(error.as_ptr());
                ak::warnln!("ScreenCaptureServer: ScreenCaptureKit stopped a stream: {description}");
                output
                    .driver
                    .source_ended(source_end_for_error(is_screen_capture_kit_error, code));
            },
        )
        .with_method(
            sel!("streamDidBecomeActive:"),
            |output: &StreamOutput, _stream: RawId| output.driver.activity_changed(true),
        )
        .with_method(
            sel!("streamDidBecomeInactive:"),
            |output: &StreamOutput, _stream: RawId| output.driver.activity_changed(false),
        )
        .register()
}

impl StreamOutput {
    fn sample_arrived(&self, sample: *mut c_void, output_type: isize) {
        if output_type != OUTPUT_TYPE_SCREEN {
            return;
        }
        let Some(sample) = NonNull::new(sample) else {
            return;
        };
        let _pool = AutoreleasePool::push();
        // SAFETY: ScreenCaptureKit passes a live sample buffer for the call, and a pool is in place.
        let Some(attachments) = (unsafe { self.frameworks.attachments_of(sample.as_ptr()) }) else {
            return;
        };
        let Some(status) = attachments.status.and_then(FrameStatus::from_raw) else {
            return;
        };
        let source_size = match (
            attachments.content_rect,
            attachments.content_scale,
            attachments.scale_factor,
        ) {
            (Some(content_rect), Some(content_scale), Some(scale_factor)) => {
                source_size_of_frame(content_rect.width, content_rect.height, content_scale, scale_factor)
            }
            _ => None,
        };
        self.driver
            .frame_arrived(status, source_size, captured_at(attachments.display_time), || {
                // SAFETY: The sample buffer is live for the call.
                unsafe {
                    copy_sample_into_frame(
                        &self.frameworks,
                        sample,
                        &self.storage,
                        &self.has_warned_of_pixel_format,
                    )
                }
            });
    }
}

pub struct ScreenCaptureKitStream {
    driver: Arc<StreamDriver<ScreenCaptureKitPlatform>>,
    // Kept until the stream has stopped, whether or not the stream holds its output and delegate itself.
    output: Option<ThreadSafeId>,
    _sample_queue: DispatchQueue,
}

/// Starts an SCStream of the source. Called on the main thread.
pub fn open(
    source: &ScreenCaptureKitSource,
    configuration: &StreamConfiguration,
    sink: Arc<dyn StreamSink>,
) -> Result<Box<dyn CaptureStream>, OpenStreamError> {
    let _pool = AutoreleasePool::push();
    let frameworks = source.frameworks.clone();
    let stream_handle: StreamHandle = Arc::default();
    let driver = Arc::new(StreamDriver::new(
        configuration,
        source.source_size,
        sink,
        ScreenCaptureKitPlatform {
            stream: stream_handle.clone(),
            frameworks: frameworks.clone(),
        },
    ));
    let stream_configuration = stream_configuration(&frameworks, &driver.requested_output())
        .ok_or_else(|| OpenStreamError::Failed("SCStreamConfiguration is missing".to_string()))?;
    let output = source.stream_output_class.new_object(StreamOutput {
        driver: driver.clone(),
        frameworks: frameworks.clone(),
        storage: FrameStorage::new(PictureFormat::SRGB_I420, FRAME_STORAGE_PER_STREAM),
        has_warned_of_pixel_format: AtomicBool::new(false),
    });
    let stream_class =
        Class::named(c"SCStream").ok_or_else(|| OpenStreamError::Failed("SCStream is missing".to_string()))?;
    // SAFETY: `-initWithFilter:configuration:delegate:` takes a content filter, a configuration and a delegate, and
    // answers a stream that the caller owns.
    let stream = unsafe {
        let allocated: *mut c_void = send(stream_class.as_ptr(), sel!("alloc"), ());
        Id::adopt(send(
            allocated,
            sel!("initWithFilter:configuration:delegate:"),
            (source.filter.as_ptr(), stream_configuration.as_ptr(), output.as_ptr()),
        ))
    }
    .ok_or_else(|| OpenStreamError::Failed("ScreenCaptureKit made no stream".to_string()))?;

    let sample_queue = DispatchQueue::new_serial(c"org.ladybird.ScreenCaptureServer.stream");
    let mut error: *mut c_void = std::ptr::null_mut();
    // SAFETY: `-addStreamOutput:type:sampleHandlerQueue:error:` takes an output, its type, a queue, and where to put an
    // error, and answers a BOOL.
    let added: ObjcBool = unsafe {
        send(
            stream.as_ptr(),
            sel!("addStreamOutput:type:sampleHandlerQueue:error:"),
            (
                output.as_ptr(),
                OUTPUT_TYPE_SCREEN,
                sample_queue.as_ptr(),
                &raw mut error,
            ),
        )
    };
    if added == 0 {
        return Err(OpenStreamError::Failed(format!(
            "Could not add an output to a stream: {}",
            frameworks.describe_error(error).2
        )));
    }

    // SAFETY: A stream may be retained and released on any thread, and it is only messaged on the main thread.
    let stream = unsafe { ThreadSafeId::new(stream) };
    *stream_handle.lock().unwrap_or_else(PoisonError::into_inner) = Some(stream.clone());

    let starting_driver: Weak<StreamDriver<ScreenCaptureKitPlatform>> = Arc::downgrade(&driver);
    let completion = Block::<fn(RawId)>::once(move |error: RawId| {
        if error.is_nil() {
            return;
        }
        let (is_screen_capture_kit_error, code, description) = frameworks.describe_error(error.as_ptr());
        ak::warnln!("ScreenCaptureServer: Could not start a stream: {description}");
        if let Some(driver) = starting_driver.upgrade() {
            driver.source_ended(source_end_for_error(is_screen_capture_kit_error, code));
        }
    });
    // SAFETY: `-startCaptureWithCompletionHandler:` takes a block that takes an error, which may be nil.
    unsafe {
        send::<_, ()>(
            stream.as_ptr(),
            sel!("startCaptureWithCompletionHandler:"),
            (completion.as_ptr(),),
        );
    }
    Ok(Box::new(ScreenCaptureKitStream {
        driver,
        output: Some(output),
        _sample_queue: sample_queue,
    }))
}

impl CaptureStream for ScreenCaptureKitStream {
    fn stop(&mut self) {
        self.driver.stop();
        let stream = self
            .driver
            .platform()
            .stream
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let Some(stream) = stream else {
            return;
        };
        let output = self.output.take();
        let _pool = AutoreleasePool::push();
        let stopping_stream = stream.clone();
        let completion = Block::<fn(RawId)>::once(move |_error: RawId| {
            drop(stopping_stream);
            drop(output);
        });
        // SAFETY: `-stopCaptureWithCompletionHandler:` takes a block that takes an error, which may be nil.
        unsafe {
            send::<_, ()>(
                stream.as_ptr(),
                sel!("stopCaptureWithCompletionHandler:"),
                (completion.as_ptr(),),
            );
        }
    }
}

impl Drop for ScreenCaptureKitStream {
    fn drop(&mut self) {
        self.stop();
    }
}
