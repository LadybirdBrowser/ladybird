/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A stream of a source, which is a stream of PipeWire of its own on the source's node, so that it takes frames at the
//! rate that its own configuration says. PipeWire calls the stream on the thread of the process's loop with the loop
//! locked, and the stream converts the newest frame there as it arrives.

use crate::backend::{CaptureStream, StreamConfiguration, StreamSink};
use crate::pipewire::library::{
    PW_DIRECTION_INPUT, PW_STREAM_FLAG_AUTOCONNECT, PW_STREAM_FLAG_DONT_RECONNECT, PW_STREAM_FLAG_MAP_BUFFERS,
    PW_VERSION_STREAM_EVENTS, PipeWire, PwBuffer, PwStream, PwStreamEvents, SpaHook, SpaMetaHeader, SpaMetaRegion,
    SpaPod, find_metadata, remove_hook,
};
use crate::pipewire::pods::{META_HEADER, META_VIDEO_CROP, PARAM_FORMAT, Pod};
use crate::pipewire::source::SourceConnection;
use crate::pipewire::stream_driver::{ArrivedBuffer, BufferHeader, Chunk, CropRegion, StreamDriver, StreamState};
use crate::rust_panic::abort_on_panic;
use ak::time::MonotonicTime;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::io;
use std::ptr::null_mut;
use std::sync::Arc;
use std::sync::atomic::{AtomicPtr, Ordering};

static STREAM_EVENTS: PwStreamEvents = PwStreamEvents {
    version: PW_VERSION_STREAM_EVENTS,
    destroy: None,
    state_changed: Some(state_changed),
    control_info: None,
    io_changed: None,
    param_changed: Some(param_changed),
    add_buffer: None,
    remove_buffer: None,
    process: Some(process),
    drained: None,
    command: None,
    trigger_done: None,
};

struct StreamShared {
    driver: StreamDriver,
    pipewire: &'static PipeWire,
    // Set as the stream is made, and taken as it is destroyed, both with the loop locked.
    stream: AtomicPtr<PwStream>,
}

impl StreamShared {
    /// # Safety
    ///
    /// The loop must be locked.
    unsafe fn update_params(&self, params: &[Pod]) {
        let stream = self.stream.load(Ordering::Acquire);
        if stream.is_null() {
            return;
        }
        let mut pods: Vec<*const SpaPod> = params.iter().map(|param| param.as_ptr().cast()).collect();
        // SAFETY: The caller locked the loop, and the stream copies the params.
        unsafe {
            (self.pipewire.stream_update_params)(stream, pods.as_mut_ptr(), u32::try_from(pods.len()).unwrap_or(0));
        }
    }
}

/// # Safety
///
/// The data must be that of a listener that is added, which PipeWire calls with it.
unsafe fn shared_of<'a>(data: *mut c_void) -> &'a StreamShared {
    // SAFETY: The stream added its listener with its shared state, which it holds until the listener is removed.
    unsafe { &*data.cast_const().cast::<StreamShared>() }
}

unsafe extern "C" fn state_changed(data: *mut c_void, _: c_int, state: c_int, error: *const c_char) {
    abort_on_panic(|| {
        // SAFETY: PipeWire calls this with the data of the listener.
        let shared = unsafe { shared_of(data) };
        // SAFETY: The error is null or a C string that lives for the call.
        let error = (!error.is_null()).then(|| unsafe { CStr::from_ptr(error) }.to_string_lossy());
        if let Some(state) = StreamState::from_raw(state) {
            shared.driver.state_changed(state, error.as_deref());
        }
    });
}

/// The bytes of a pod, which are its size and type, and then a body of that size.
///
/// # Safety
///
/// The pod must live for as long as the bytes.
unsafe fn bytes_of_pod<'a>(pod: *const SpaPod) -> &'a [u8] {
    // SAFETY: The caller passes a pod, whose first four bytes are the size of its body.
    unsafe {
        let body_size = pod.cast::<u32>().read_unaligned();
        let size = usize::try_from(body_size).unwrap_or(0).saturating_add(8);
        ak::slice_from_raw_parts(pod.cast::<u8>(), size)
    }
}

unsafe extern "C" fn param_changed(data: *mut c_void, id: u32, param: *const SpaPod) {
    if id != PARAM_FORMAT {
        return;
    }
    abort_on_panic(|| {
        // SAFETY: PipeWire calls this with the data of the listener.
        let shared = unsafe { shared_of(data) };
        // SAFETY: A param that is not null is a pod that lives for the call.
        let format = (!param.is_null()).then(|| unsafe { bytes_of_pod(param) });
        if let Some(params) = shared.driver.format_changed(format) {
            // SAFETY: PipeWire calls this with the loop locked.
            unsafe { shared.update_params(&params) };
        }
    });
}

/// What a buffer that PipeWire lent the stream holds, if it has a block of data that the stream mapped.
///
/// # Safety
///
/// The buffer must be lent to the stream for as long as what this answers lives.
unsafe fn arrived_buffer<'a>(buffer: *mut PwBuffer) -> Option<ArrivedBuffer<'a>> {
    // SAFETY: A buffer that PipeWire lends has its datas and metadata, which the desktop does not write to while the
    // stream holds the buffer.
    unsafe {
        let buffer = (*buffer).buffer;
        if buffer.is_null() || (*buffer).n_datas == 0 || (*buffer).datas.is_null() {
            return None;
        }
        let data = &*(*buffer).datas;
        if data.data.is_null() || data.chunk.is_null() || data.max_size == 0 {
            return None;
        }
        let chunk = data.chunk.read();
        let header = find_metadata::<SpaMetaHeader>(buffer, META_HEADER);
        let crop = find_metadata::<SpaMetaRegion>(buffer, META_VIDEO_CROP);
        Some(ArrivedBuffer {
            data: ak::slice_from_raw_parts(
                data.data.cast::<u8>().cast_const(),
                usize::try_from(data.max_size).ok()?,
            ),
            chunk: Chunk {
                offset: chunk.offset,
                size: chunk.size,
                stride: chunk.stride,
                flags: chunk.flags,
            },
            crop: crop.map(|region| CropRegion {
                x: region.x,
                y: region.y,
                width: region.width,
                height: region.height,
            }),
            header: header.map(|header| BufferHeader {
                flags: header.flags,
                pts: header.pts,
            }),
        })
    }
}

unsafe extern "C" fn process(data: *mut c_void) {
    abort_on_panic(|| {
        // SAFETY: PipeWire calls this with the data of the listener.
        let shared = unsafe { shared_of(data) };
        let stream = shared.stream.load(Ordering::Acquire);
        if stream.is_null() {
            return;
        }
        let pipewire = shared.pipewire;
        // SAFETY: PipeWire calls this with the loop locked, and lends the stream each buffer that it dequeues until the
        // stream queues it again.
        unsafe {
            // Only the newest buffer is of use, and the older go back unread.
            let mut newest: *mut PwBuffer = null_mut();
            loop {
                let next = (pipewire.stream_dequeue_buffer)(stream);
                if next.is_null() {
                    break;
                }
                if !newest.is_null() {
                    (pipewire.stream_queue_buffer)(stream, newest);
                }
                newest = next;
            }
            if newest.is_null() {
                return;
            }
            if let Some(buffer) = arrived_buffer(newest) {
                shared.driver.buffer_arrived(&buffer, MonotonicTime::now());
            }
            (pipewire.stream_queue_buffer)(stream, newest);
        }
    });
}

pub struct PipeWireStream {
    shared: Arc<StreamShared>,
    connection: Arc<SourceConnection>,
    // Linked into the listeners of the stream, from which it must not move.
    listener: Box<SpaHook>,
}

impl PipeWireStream {
    pub fn open(
        connection: &Arc<SourceConnection>,
        node_id: u32,
        configuration: &StreamConfiguration,
        sink: Arc<dyn StreamSink>,
    ) -> Result<Self, String> {
        let pipewire = connection.capture_loop().pipewire();
        let mut stream = Self {
            shared: Arc::new(StreamShared {
                driver: StreamDriver::new(configuration, sink, connection.end_record(), MonotonicTime::now()),
                pipewire,
                stream: AtomicPtr::new(null_mut()),
            }),
            connection: connection.clone(),
            listener: Box::default(),
        };

        let _lock = connection.capture_loop().lock();
        let properties = pipewire.properties(&[
            (c"media.type", c"Video"),
            (c"media.category", c"Capture"),
            (c"media.role", c"Screen"),
        ]);
        // SAFETY: The loop is locked, the core lives for as long as the connection, which the stream holds, and the
        // stream takes the properties.
        let pw_stream =
            unsafe { (pipewire.stream_new)(connection.core(), c"Ladybird screen capture".as_ptr(), properties) };
        if pw_stream.is_null() {
            return Err(format!("Could not make a stream: {}", io::Error::last_os_error()));
        }
        stream.shared.stream.store(pw_stream, Ordering::Release);

        let offered_formats = stream.shared.driver.offered_formats();
        let mut params = [offered_formats.as_ptr().cast::<SpaPod>()];
        // A stream takes its frames as the desktop made them, of the node that the portal named and of no other, and
        // ends when that node goes.
        let flags = PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS | PW_STREAM_FLAG_DONT_RECONNECT;
        // SAFETY: The loop is locked. The listener and the shared state live until stop() destroys the stream with the
        // loop locked, and the stream copies the params.
        let result = unsafe {
            (pipewire.stream_add_listener)(
                pw_stream,
                &raw mut *stream.listener,
                &raw const STREAM_EVENTS,
                Arc::as_ptr(&stream.shared).cast_mut().cast(),
            );
            // NB: The portal names the node by its id, which PipeWire still takes as the target of a stream for the
            //     clients of the portal.
            (pipewire.stream_connect)(pw_stream, PW_DIRECTION_INPUT, node_id, flags, params.as_mut_ptr(), 1)
        };
        if result < 0 {
            return Err(format!(
                "Could not connect a stream: {}",
                io::Error::from_raw_os_error(result.wrapping_neg())
            ));
        }
        Ok(stream)
    }
}

impl CaptureStream for PipeWireStream {
    fn stop(&mut self) {
        self.shared.driver.stop();
        let _lock = self.connection.capture_loop().lock();
        let stream = self.shared.stream.swap(null_mut(), Ordering::AcqRel);
        if stream.is_null() {
            return;
        }
        // SAFETY: With the loop locked, PipeWire calls the stream from nowhere, and calls it no more once its listener
        // is removed.
        unsafe {
            remove_hook(&raw mut *self.listener);
            (self.shared.pipewire.stream_destroy)(stream);
        }
    }
}

impl Drop for PipeWireStream {
    fn drop(&mut self) {
        self.stop();
    }
}
