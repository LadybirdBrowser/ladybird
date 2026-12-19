/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A monitor or window that the user chose through the desktop's portal, which is captured as the node that the portal
//! named, over the connection to PipeWire that the portal opened for it.

use crate::backend::{CaptureStream, OpenStreamError, SelectedSource, StreamConfiguration, StreamSink};
use crate::pipewire::capture_backend::CaptureLoop;
use crate::pipewire::library::PwCore;
use crate::pipewire::stream::PipeWireStream;
use crate::pipewire::stream_driver::SourceEndRecord;
use std::io;
use std::os::fd::{IntoRawFd, OwnedFd};
use std::ptr::null_mut;
use std::sync::Arc;

/// The connection to PipeWire that the portal opened for a source, which reaches the source's node alone. It closes
/// once the source and its streams are gone.
pub struct SourceConnection {
    capture_loop: Arc<CaptureLoop>,
    core: *mut PwCore,
    end: Arc<SourceEndRecord>,
}

// SAFETY: The core is only used with the loop locked, which PipeWire allows from any thread.
unsafe impl Send for SourceConnection {}
// SAFETY: As above.
unsafe impl Sync for SourceConnection {}

impl SourceConnection {
    /// Connects over the remote, which PipeWire takes and closes once the connection is gone or fails.
    pub fn connect(capture_loop: Arc<CaptureLoop>, remote: OwnedFd) -> Result<Arc<Self>, String> {
        let core = {
            let _lock = capture_loop.lock();
            // SAFETY: The loop is locked, and PipeWire takes the descriptor.
            let core = unsafe {
                (capture_loop.pipewire().context_connect_fd)(
                    capture_loop.context(),
                    remote.into_raw_fd(),
                    null_mut(),
                    0,
                )
            };
            if core.is_null() {
                return Err(format!("Could not connect to PipeWire: {}", io::Error::last_os_error()));
            }
            core
        };
        Ok(Arc::new(Self {
            capture_loop,
            core,
            end: Arc::default(),
        }))
    }

    pub fn capture_loop(&self) -> &CaptureLoop {
        &self.capture_loop
    }

    pub fn core(&self) -> *mut PwCore {
        self.core
    }

    pub fn end_record(&self) -> Arc<SourceEndRecord> {
        self.end.clone()
    }
}

impl Drop for SourceConnection {
    fn drop(&mut self) {
        let _lock = self.capture_loop.lock();
        // SAFETY: The loop is locked, and no stream of the core is left, as each holds the connection.
        unsafe { (self.capture_loop.pipewire().core_disconnect)(self.core) };
    }
}

pub struct PipeWireSource {
    node_id: u32,
    connection: Arc<SourceConnection>,
}

impl PipeWireSource {
    pub fn new(node_id: u32, connection: Arc<SourceConnection>) -> Self {
        Self { node_id, connection }
    }
}

impl SelectedSource for PipeWireSource {
    fn open_stream(
        &mut self,
        configuration: &StreamConfiguration,
        sink: Arc<dyn StreamSink>,
    ) -> Result<Box<dyn CaptureStream>, OpenStreamError> {
        if let Some(end) = self.connection.end.end() {
            return Err(OpenStreamError::SourceEnded(end));
        }
        let stream = PipeWireStream::open(&self.connection, self.node_id, configuration, sink)
            .map_err(|error| OpenStreamError::Failed(format!("Could not capture the source: {error}")))?;
        Ok(Box::new(stream))
    }
}
