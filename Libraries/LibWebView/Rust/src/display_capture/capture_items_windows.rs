/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The capture item of a source that the user chose, which Windows makes only for a process of medium integrity, and
//! which Hub therefore makes and hands the server through COM.

use std::ffi::c_void;

use windows::Graphics::Capture::GraphicsCaptureItem;
use windows::Win32::Foundation::{HGLOBAL, HWND};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::Com::Marshal::{CoGetStandardMarshal, CoMarshalInterface};
use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
use windows::Win32::System::Com::{MSHCTX_LOCAL, MSHLFLAGS_NORMAL, STREAM_SEEK_CUR, STREAM_SEEK_SET};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, IsWindow, IsWindowVisible};
use windows::core::{Interface, factory};

use super::SurfaceKind;
use super::chosen_sources::ChosenSourceError;
use super::listed_monitors::is_listed_monitor;

/// A capture item that a server may hold. Dropping it cuts the server off from it, which keeps the server from starting
/// another capture of the source, though not from going on with one that is running.
pub struct HandedOutCaptureItem {
    item: GraphicsCaptureItem,
}

impl Drop for HandedOutCaptureItem {
    fn drop(&mut self) {
        // NB: The item marshals itself with the free-threaded marshaler, which leaves marshalling for another process
        //     to the standard marshaler and does nothing when asked to disconnect, so the standard marshaler is asked.
        // SAFETY: The item is a COM object of this process, which lives for the calls.
        unsafe {
            if let Ok(marshaler) = CoGetStandardMarshal(
                &GraphicsCaptureItem::IID,
                &self.item,
                MSHCTX_LOCAL.0 as u32,
                None,
                MSHLFLAGS_NORMAL.0 as u32,
            ) {
                let _ = marshaler.DisconnectObject(0);
            }
        }
    }
}

fn window_of(native_handle: u64) -> HWND {
    HWND(native_handle as usize as *mut c_void)
}

fn monitor_of(native_handle: u64) -> HMONITOR {
    HMONITOR(native_handle as usize as *mut c_void)
}

/// Whether the handle is that of a window that the picker could have offered: one that exists, is shown and has no
/// parent.
fn is_capturable_window(window: HWND) -> bool {
    // SAFETY: These take any handle, and say no to one that is no window.
    unsafe {
        IsWindow(Some(window)).as_bool() && IsWindowVisible(window).as_bool() && GetAncestor(window, GA_ROOT) == window
    }
}

/// Makes the capture item of a source that the picker offered, and marshals it for a process of this machine to take
/// once, which COM lets only the callers that this process admits do. Returns the item, to keep for as long as the
/// process that takes it may start capturing the source, and its marshalled bytes.
pub fn hand_out_capture_item(
    kind: SurfaceKind,
    native_handle: u64,
) -> Result<(HandedOutCaptureItem, Vec<u8>), ChosenSourceError> {
    let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
    let item: GraphicsCaptureItem = match kind {
        SurfaceKind::Window => {
            let window = window_of(native_handle);
            if !is_capturable_window(window) {
                return Err(ChosenSourceError::SourceIsGone);
            }
            // SAFETY: The window exists, and an item holds no reference to it that outlives the window.
            unsafe { interop.CreateForWindow(window)? }
        }
        SurfaceKind::Monitor => {
            let monitor = monitor_of(native_handle);
            if !is_listed_monitor(monitor) {
                return Err(ChosenSourceError::SourceIsGone);
            }
            // SAFETY: As for a window.
            unsafe { interop.CreateForMonitor(monitor)? }
        }
    };
    let handed_out = HandedOutCaptureItem { item };

    // SAFETY: These take the stream that this makes and the item, both of which live for the calls.
    let marshalled = unsafe {
        let stream = CreateStreamOnHGlobal(HGLOBAL::default(), true)?;
        CoMarshalInterface(
            &stream,
            &GraphicsCaptureItem::IID,
            &handed_out.item,
            MSHCTX_LOCAL.0 as u32,
            None,
            MSHLFLAGS_NORMAL.0 as u32,
        )?;
        let mut length = 0u64;
        stream.Seek(0, STREAM_SEEK_CUR, Some(&raw mut length))?;
        stream.Seek(0, STREAM_SEEK_SET, None)?;
        let mut bytes = vec![0u8; length as usize];
        let mut read = 0u32;
        stream
            .Read(bytes.as_mut_ptr().cast(), length as u32, Some(&raw mut read))
            .ok()?;
        bytes.truncate(read as usize);
        bytes
    };
    Ok((handed_out, marshalled))
}
