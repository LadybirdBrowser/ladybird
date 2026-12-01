/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![allow(unsafe_code, reason = "a LibCore descriptor is a native handle or a socket")]

use std::ffi::c_void;
use std::io;
use std::sync::Once;

use windows_sys::Win32::Foundation::{CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
use windows_sys::Win32::Networking::WinSock::{
    FROM_PROTOCOL_INFO, INVALID_SOCKET, SO_TYPE, SOCKET, SOL_SOCKET, WSA_FLAG_NO_HANDLE_INHERIT, WSA_FLAG_OVERLAPPED,
    WSADATA, WSADuplicateSocketW, WSAGetLastError, WSAPROTOCOL_INFOW, WSASocketW, WSAStartup, closesocket, getsockopt,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId};

pub(crate) fn handle_of(descriptor: i32) -> HANDLE {
    descriptor as isize as HANDLE
}

pub(crate) fn socket_of(descriptor: i32) -> SOCKET {
    descriptor as isize as SOCKET
}

pub(crate) fn descriptor_of_handle(handle: HANDLE) -> i32 {
    handle as isize as i32
}

pub(crate) fn start_winsock() {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        let mut data: WSADATA = unsafe { std::mem::zeroed() };
        let _ = unsafe { WSAStartup(0x0202, &raw mut data) };
    });
}

pub(crate) fn last_socket_error() -> io::Error {
    io::Error::from_raw_os_error(unsafe { WSAGetLastError() })
}

pub(crate) fn is_socket(descriptor: i32) -> bool {
    start_winsock();
    let mut socket_type: i32 = 0;
    let mut length = size_of::<i32>() as i32;
    unsafe {
        getsockopt(
            socket_of(descriptor),
            SOL_SOCKET,
            SO_TYPE,
            (&raw mut socket_type).cast(),
            &raw mut length,
        ) == 0
    }
}

#[derive(Debug)]
pub struct OwnedDescriptor(i32);

impl OwnedDescriptor {
    /// # Safety
    /// The caller transfers sole ownership of a valid LibCore descriptor.
    pub unsafe fn from_raw(descriptor: i32) -> Self {
        Self(descriptor)
    }

    pub fn into_raw(self) -> i32 {
        let descriptor = self.0;
        std::mem::forget(self);
        descriptor
    }

    pub fn as_raw(&self) -> i32 {
        self.0
    }

    pub fn is_socket(&self) -> bool {
        is_socket(self.0)
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        if self.is_socket() {
            let mut info: WSAPROTOCOL_INFOW = unsafe { std::mem::zeroed() };
            if unsafe { WSADuplicateSocketW(socket_of(self.0), GetCurrentProcessId(), &raw mut info) } != 0 {
                return Err(last_socket_error());
            }
            let socket = unsafe {
                WSASocketW(
                    FROM_PROTOCOL_INFO,
                    FROM_PROTOCOL_INFO,
                    FROM_PROTOCOL_INFO,
                    &raw const info,
                    0,
                    WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT,
                )
            };
            if socket == INVALID_SOCKET {
                return Err(last_socket_error());
            }
            return Ok(Self(socket as i32));
        }
        let mut duplicate: HANDLE = std::ptr::null_mut();
        let duplicated = unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                handle_of(self.0),
                GetCurrentProcess(),
                &raw mut duplicate,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        };
        if duplicated == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(descriptor_of_handle(duplicate)))
    }
}

impl Drop for OwnedDescriptor {
    fn drop(&mut self) {
        if self.is_socket() {
            unsafe { closesocket(socket_of(self.0)) };
        } else {
            unsafe { CloseHandle(handle_of(self.0)) };
        }
    }
}

impl From<OwnedDescriptor> for std::fs::File {
    fn from(descriptor: OwnedDescriptor) -> Self {
        use std::os::windows::io::FromRawHandle;
        unsafe { Self::from_raw_handle(descriptor.into_raw() as isize as *mut c_void) }
    }
}

impl From<std::os::windows::io::OwnedSocket> for OwnedDescriptor {
    fn from(socket: std::os::windows::io::OwnedSocket) -> Self {
        use std::os::windows::io::IntoRawSocket;
        Self(socket.into_raw_socket() as i32)
    }
}

impl From<std::os::windows::io::OwnedHandle> for OwnedDescriptor {
    fn from(handle: std::os::windows::io::OwnedHandle) -> Self {
        use std::os::windows::io::IntoRawHandle;
        Self(descriptor_of_handle(handle.into_raw_handle()))
    }
}
