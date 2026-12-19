/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::backend::{Backend, ChosenSource, Selection, SelectionError, SelectionResult};
use crate::chosen_source_payload::ChosenSourcePayload;
use crate::pipewire::library::{PipeWire, PwContext, PwThreadLoop};
use crate::pipewire::source::{PipeWireSource, SourceConnection};
use libipc_rust::wire::File;
use std::io;
use std::ptr::null;
use std::sync::Arc;

/// The thread that PipeWire calls the streams of the process on, and the context that their connections belong to,
/// which last as long as the process.
pub struct CaptureLoop {
    pipewire: &'static PipeWire,
    thread_loop: *mut PwThreadLoop,
    context: *mut PwContext,
}

// SAFETY: A thread loop is made to be locked from any thread, and the context is only used with it locked.
unsafe impl Send for CaptureLoop {}
// SAFETY: As above.
unsafe impl Sync for CaptureLoop {}

/// The loop, locked until this is dropped. The lock may be taken again on a thread that holds it.
pub struct LoopLock<'a>(&'a CaptureLoop);

impl Drop for LoopLock<'_> {
    fn drop(&mut self) {
        // SAFETY: The lock was taken as this was made.
        unsafe { (self.0.pipewire.thread_loop_unlock)(self.0.thread_loop) };
    }
}

impl CaptureLoop {
    fn start(pipewire: &'static PipeWire) -> Result<Self, String> {
        // SAFETY: The name is a C string, and the loop is destroyed below if it is not kept.
        let thread_loop = unsafe { (pipewire.thread_loop_new)(c"Screen Capture".as_ptr(), null()) };
        if thread_loop.is_null() {
            return Err(format!("Could not make a loop: {}", io::Error::last_os_error()));
        }
        // NB: Locked memory and real-time priority are of no use here, and the sandbox allows neither.
        let properties = pipewire.properties(&[(c"mem.allow-mlock", c"false"), (c"module.rt", c"false")]);
        // SAFETY: The loop's thread has not started, and the context takes the properties.
        let context = unsafe { (pipewire.context_new)((pipewire.thread_loop_get_loop)(thread_loop), properties, 0) };
        if context.is_null() {
            let error = io::Error::last_os_error();
            // SAFETY: Nothing else has the loop.
            unsafe { (pipewire.thread_loop_destroy)(thread_loop) };
            return Err(format!("Could not make a context: {error}"));
        }
        // SAFETY: The loop and its context are kept for as long as the process.
        let result = unsafe { (pipewire.thread_loop_start)(thread_loop) };
        if result < 0 {
            // SAFETY: The loop's thread did not start, so nothing else has the context or the loop.
            unsafe {
                (pipewire.context_destroy)(context);
                (pipewire.thread_loop_destroy)(thread_loop);
            }
            return Err(format!(
                "Could not start a loop: {}",
                io::Error::from_raw_os_error(result.wrapping_neg())
            ));
        }
        Ok(Self {
            pipewire,
            thread_loop,
            context,
        })
    }

    pub fn lock(&self) -> LoopLock<'_> {
        // SAFETY: The loop lives for as long as the process, and its lock may be taken from any thread.
        unsafe { (self.pipewire.thread_loop_lock)(self.thread_loop) };
        LoopLock(self)
    }

    pub fn pipewire(&self) -> &'static PipeWire {
        self.pipewire
    }

    pub fn context(&self) -> *mut PwContext {
        self.context
    }
}

/// The backend that captures what the user chose through the desktop's ScreenCast portal, which Hub asks. The portal
/// opens a connection to PipeWire for the source that reaches its node alone, which Hub hands the server with the node.
pub struct PipeWireBackend {
    pipewire: &'static PipeWire,
    capture_loop: Option<Arc<CaptureLoop>>,
}

impl PipeWireBackend {
    /// Called on the main thread before the sandbox applies, as PipeWire's library, its modules and the plugins that
    /// streams need are loaded here. The loop's thread starts once the first source is chosen.
    pub fn create() -> Result<Self, String> {
        let pipewire = PipeWire::load()?;
        pipewire.preload();
        Ok(Self {
            pipewire,
            capture_loop: None,
        })
    }

    fn capture_loop(&mut self) -> Result<Arc<CaptureLoop>, String> {
        if let Some(capture_loop) = &self.capture_loop {
            return Ok(capture_loop.clone());
        }
        let capture_loop = Arc::new(CaptureLoop::start(self.pipewire)?);
        self.capture_loop = Some(capture_loop.clone());
        Ok(capture_loop)
    }
}

impl Backend for PipeWireBackend {
    // NB: On Linux the user chooses through the desktop's portal, which Hub asks and hands this the choice of.
    fn use_chosen_source(&mut self, source: &ChosenSource, platform_file: Option<File>) -> SelectionResult {
        let payload = ChosenSourcePayload::decode(&source.platform_payload).ok_or(SelectionError::Failed)?;
        let node_id = u32::try_from(payload.native_handle).map_err(|_| SelectionError::Failed)?;
        // A source without the connection that the portal opened for it is no source to capture.
        let remote = platform_file.ok_or(SelectionError::Failed)?;
        let connection = self
            .capture_loop()
            .and_then(|capture_loop| SourceConnection::connect(capture_loop, remote.0))
            .map_err(|error| {
                ak::warnln!("ScreenCaptureServer: {error}");
                SelectionError::Failed
            })?;
        Ok(Selection {
            kind: source.kind,
            label: String::from_utf8_lossy(source.label.as_bytes()).into_owned(),
            source: Box::new(PipeWireSource::new(node_id, connection)),
        })
    }
}
