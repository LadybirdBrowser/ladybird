/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A window or monitor that the user chose, which is captured through the capture item that Hub made of it, and what
//! becomes of it, which a thread of the source looks for now and then.

use crate::backend::{
    CaptureStream, OpenStreamError, SelectedSource, SourceEnd, StreamConfiguration, StreamSink, SurfaceKind,
};
use crate::windows_graphics_capture::device::CaptureDevice;
use crate::windows_graphics_capture::listed_monitors::is_listed_monitor;
use crate::windows_graphics_capture::source_watch::{Sighting, SourceChange, SourceWatch};
use crate::windows_graphics_capture::stream::{StreamShared, WindowsGraphicsCaptureStream};
use std::ffi::c_void;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::thread::JoinHandle;
use std::time::Duration;
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::GraphicsCaptureItem;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindow, IsWindowVisible};
use windows::core::IInspectable;

/// How often a source is looked at, which bounds how late its streams learn that it was minimized or is gone.
const TIME_BETWEEN_LOOKS: Duration = Duration::from_millis(250);

/// The handle of a source, as the system names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeSource {
    Window(usize),
    Monitor(usize),
}

impl NativeSource {
    pub fn new(kind: SurfaceKind, handle: u64) -> Option<Self> {
        let handle = usize::try_from(handle).ok()?;
        Some(match kind {
            SurfaceKind::Window => Self::Window(handle),
            SurfaceKind::Monitor => Self::Monitor(handle),
        })
    }

    pub fn sight(self) -> Sighting {
        match self {
            Self::Window(handle) => {
                let window = HWND(handle as *mut c_void);
                // SAFETY: These take any handle, and say no to one that is no window.
                unsafe {
                    if !IsWindow(Some(window)).as_bool() {
                        Sighting::Gone
                    } else if IsIconic(window).as_bool() || !IsWindowVisible(window).as_bool() {
                        Sighting::Hidden
                    } else {
                        Sighting::Shown
                    }
                }
            }
            Self::Monitor(handle) => {
                if is_listed_monitor(HMONITOR(handle as *mut c_void)) {
                    Sighting::Shown
                } else {
                    Sighting::Gone
                }
            }
        }
    }
}

struct SourceState {
    watch: SourceWatch,
    streams: Vec<Weak<StreamShared>>,
    should_stop_looking: bool,
}

pub struct SourceShared {
    native: NativeSource,
    state: Mutex<SourceState>,
    look_again: Condvar,
}

impl SourceShared {
    fn lock(&self) -> MutexGuard<'_, SourceState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    // NB: The streams are told under the lock of the source, so that they are told of its changes in their order.
    fn tell_streams(state: &mut SourceState, change: Option<SourceChange>) {
        let Some(change) = change else {
            return;
        };
        state.streams.retain(|stream| stream.strong_count() > 0);
        for stream in state.streams.iter().filter_map(Weak::upgrade) {
            stream.source_changed(change);
        }
    }

    fn look_while_locked(&self, state: &mut SourceState) {
        let change = state.watch.sighted(self.native.sight());
        Self::tell_streams(state, change);
    }

    /// Looks at the source now, rather than when its thread next does.
    pub fn look(&self) {
        let mut state = self.lock();
        self.look_while_locked(&mut state);
    }

    pub fn end(&self, end: SourceEnd) {
        let mut state = self.lock();
        let change = state.watch.ended(end);
        Self::tell_streams(&mut state, change);
    }

    /// Adds a stream that is told of what becomes of the source from now on, along with whether the source is muted,
    /// unless the source ended.
    fn add_stream(&self, stream: &Arc<StreamShared>) -> Result<(), SourceEnd> {
        let mut state = self.lock();
        if let Some(end) = state.watch.end() {
            return Err(end);
        }
        state.streams.push(Arc::downgrade(stream));
        if state.watch.is_muted() {
            stream.source_changed(SourceChange::Muted);
        }
        Ok(())
    }

    fn keep_looking(&self) {
        let mut state = self.lock();
        loop {
            state = self
                .look_again
                .wait_timeout(state, TIME_BETWEEN_LOOKS)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
            if state.should_stop_looking {
                return;
            }
            self.look_while_locked(&mut state);
            if state.watch.end().is_some() {
                return;
            }
        }
    }
}

pub struct WindowsGraphicsCaptureSource {
    item: GraphicsCaptureItem,
    device: Arc<CaptureDevice>,
    shared: Arc<SourceShared>,
    looker: Option<JoinHandle<()>>,
    closed_token: Option<i64>,
}

impl WindowsGraphicsCaptureSource {
    pub fn new(native: NativeSource, item: GraphicsCaptureItem, device: Arc<CaptureDevice>) -> Result<Self, String> {
        let shared = Arc::new(SourceShared {
            native,
            state: Mutex::new(SourceState {
                watch: SourceWatch::default(),
                streams: Vec::new(),
                should_stop_looking: false,
            }),
            look_again: Condvar::new(),
        });
        shared.look();

        let looking_source = shared.clone();
        let looker = std::thread::Builder::new()
            .name("Screen Capture Source".to_string())
            .spawn(move || looking_source.keep_looking())
            .map_err(|error| format!("Could not start a source's thread: {error}"))?;

        // NB: The system does not say this of every source that goes, which is why the source is looked at as well.
        let closing_source = Arc::downgrade(&shared);
        let closed_token = item
            .Closed(&TypedEventHandler::<GraphicsCaptureItem, IInspectable>::new(
                move |_, _| {
                    if let Some(source) = closing_source.upgrade() {
                        source.end(SourceEnd::Gone);
                    }
                    Ok(())
                },
            ))
            .ok();

        Ok(Self {
            item,
            device,
            shared,
            looker: Some(looker),
            closed_token,
        })
    }
}

impl Drop for WindowsGraphicsCaptureSource {
    fn drop(&mut self) {
        if let Some(token) = self.closed_token.take() {
            let _ = self.item.RemoveClosed(token);
        }
        self.shared.lock().should_stop_looking = true;
        self.shared.look_again.notify_all();
        if let Some(looker) = self.looker.take() {
            let _ = looker.join();
        }
    }
}

impl SelectedSource for WindowsGraphicsCaptureSource {
    fn open_stream(
        &mut self,
        configuration: &StreamConfiguration,
        sink: Arc<dyn StreamSink>,
    ) -> Result<Box<dyn CaptureStream>, OpenStreamError> {
        if let Some(end) = self.shared.lock().watch.end() {
            return Err(OpenStreamError::SourceEnded(end));
        }
        let stream = WindowsGraphicsCaptureStream::open(
            &self.item,
            self.device.clone(),
            self.shared.clone(),
            configuration,
            sink,
        )
        .map_err(|error| OpenStreamError::Failed(format!("Could not capture the source: {error}")))?;
        if let Err(end) = self.shared.add_stream(stream.shared()) {
            return Err(OpenStreamError::SourceEnded(end));
        }
        stream
            .start()
            .map_err(|error| OpenStreamError::Failed(format!("Could not start capturing: {error}")))?;
        Ok(Box::new(stream))
    }
}
