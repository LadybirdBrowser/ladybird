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
use windows_sys::Win32::Networking::WinSock::{SOCKET, WSADATA, WSAGetLastError, WSAStartup, closesocket};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

pub(crate) fn handle_of(descriptor: usize) -> HANDLE {
    descriptor as HANDLE
}

pub(crate) fn socket_of(descriptor: usize) -> SOCKET {
    descriptor as SOCKET
}

pub(crate) fn descriptor_of_handle(handle: HANDLE) -> usize {
    handle as usize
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

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DescriptorKind {
    Handle = 0,
    Socket = 1,
    OverlappedHandle = 2,
}

impl DescriptorKind {
    pub fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            0 => Some(Self::Handle),
            1 => Some(Self::Socket),
            2 => Some(Self::OverlappedHandle),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub struct OwnedDescriptor {
    descriptor: usize,
    kind: DescriptorKind,
}

impl OwnedDescriptor {
    /// # Safety
    /// The caller transfers sole ownership of a valid handle or socket of the given kind.
    pub unsafe fn from_raw(descriptor: usize, kind: DescriptorKind) -> Self {
        Self { descriptor, kind }
    }

    pub fn into_raw(self) -> (usize, DescriptorKind) {
        let raw = (self.descriptor, self.kind);
        std::mem::forget(self);
        raw
    }

    pub fn as_raw(&self) -> usize {
        self.descriptor
    }

    pub fn kind(&self) -> DescriptorKind {
        self.kind
    }

    pub fn is_socket(&self) -> bool {
        self.kind == DescriptorKind::Socket
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        // NB: Winsock has a call of its own for copying a socket, which opens the process that the copy is for by its
        //     ID. A process in a sandbox may be kept from opening anything that way, itself included. A socket is a
        //     handle like any other, though, and Winsock takes up a handle to a socket that it has not seen before the
        //     first time it is used. Core::SocketHandle::duplicate() copies a socket the same way.
        let mut duplicate: HANDLE = std::ptr::null_mut();
        let duplicated = unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                handle_of(self.descriptor),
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
        Ok(Self {
            descriptor: descriptor_of_handle(duplicate),
            kind: self.kind,
        })
    }

    pub fn from_overlapped_handle(handle: std::os::windows::io::OwnedHandle) -> Self {
        use std::os::windows::io::IntoRawHandle;
        Self {
            descriptor: descriptor_of_handle(handle.into_raw_handle()),
            kind: DescriptorKind::OverlappedHandle,
        }
    }
}

impl Drop for OwnedDescriptor {
    fn drop(&mut self) {
        match self.kind {
            DescriptorKind::Socket => unsafe {
                closesocket(socket_of(self.descriptor));
            },
            DescriptorKind::Handle | DescriptorKind::OverlappedHandle => unsafe {
                CloseHandle(handle_of(self.descriptor));
            },
        }
    }
}

impl From<OwnedDescriptor> for std::fs::File {
    fn from(descriptor: OwnedDescriptor) -> Self {
        use std::os::windows::io::FromRawHandle;
        let (raw, _) = descriptor.into_raw();
        unsafe { Self::from_raw_handle(raw as *mut c_void) }
    }
}

impl From<std::os::windows::io::OwnedSocket> for OwnedDescriptor {
    fn from(socket: std::os::windows::io::OwnedSocket) -> Self {
        use std::os::windows::io::IntoRawSocket;
        Self {
            descriptor: socket.into_raw_socket() as usize,
            kind: DescriptorKind::Socket,
        }
    }
}

impl From<std::os::windows::io::OwnedHandle> for OwnedDescriptor {
    fn from(handle: std::os::windows::io::OwnedHandle) -> Self {
        use std::os::windows::io::IntoRawHandle;
        Self {
            descriptor: descriptor_of_handle(handle.into_raw_handle()),
            kind: DescriptorKind::Handle,
        }
    }
}

impl From<std::fs::File> for OwnedDescriptor {
    fn from(file: std::fs::File) -> Self {
        std::os::windows::io::OwnedHandle::from(file).into()
    }
}
