/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![allow(unsafe_code)]

use crate::TransportHandle;
use crate::transport::Transport;
use core::ffi::c_void;

// One end of a connection as C++ hands it over, declared as LibIPC/TransportHandleFFI.h declares it. Whatever it is
// passed to owns it, and the bytes and the attachments are only read during the call.
#[cfg(target_vendor = "apple")]
#[repr(C)]
pub struct FfiTransportHandle {
    receive_right: u32,
    send_right: u32,
}

#[cfg(windows)]
#[repr(C)]
pub struct FfiTransportHandle {
    pipe: *mut c_void,
    unprocessed_bytes: *const u8,
    unprocessed_bytes_size: usize,
}

#[cfg(all(unix, not(target_vendor = "apple")))]
#[repr(C)]
pub struct FfiTransportHandle {
    socket: i32,
    unprocessed_bytes: *const u8,
    unprocessed_bytes_size: usize,
    unprocessed_attachments: *const i32,
    unprocessed_attachment_count: usize,
}

// The caller hands over the handle and lends its bytes and attachments for the call.
#[allow(clippy::missing_safety_doc)]
pub unsafe fn transport_from_ffi(handle: FfiTransportHandle) -> std::io::Result<Transport> {
    // SAFETY: The caller hands over what the handle owns.
    Transport::from_handle(unsafe { transport_handle_from_ffi(handle) }.0)
}

// The handle must own the rights it names.
#[cfg(target_vendor = "apple")]
#[allow(clippy::missing_safety_doc)]
pub unsafe fn transport_handle_from_ffi(handle: FfiTransportHandle) -> TransportHandle {
    use crate::mach::{MachPort, PortRight};
    use crate::transport::MachPortPair;

    TransportHandle(MachPortPair {
        receive_right: MachPort::adopt(handle.receive_right, PortRight::Receive),
        send_right: MachPort::adopt(handle.send_right, PortRight::Send),
    })
}

// The handle must own the pipe, and its bytes must be readable for the call.
#[cfg(windows)]
#[allow(clippy::missing_safety_doc)]
pub unsafe fn transport_handle_from_ffi(handle: FfiTransportHandle) -> TransportHandle {
    use crate::transport_windows::{OwnedDescriptor, PipeHandle};
    use std::os::windows::io::{FromRawHandle, OwnedHandle};

    // SAFETY: The caller hands over the bytes, which stay readable for the call.
    let unprocessed_bytes = unsafe { bytes_of(handle.unprocessed_bytes, handle.unprocessed_bytes_size) }.to_vec();
    TransportHandle(PipeHandle {
        // SAFETY: The caller hands over the pipe, which nothing else owns.
        descriptor: OwnedDescriptor::from_overlapped_handle(unsafe { OwnedHandle::from_raw_handle(handle.pipe) }),
        unprocessed_bytes,
    })
}

// The handle must own the socket and the attachments, and its arrays must be readable for the call.
#[cfg(all(unix, not(target_vendor = "apple")))]
#[allow(clippy::missing_safety_doc)]
pub unsafe fn transport_handle_from_ffi(handle: FfiTransportHandle) -> TransportHandle {
    use crate::Attachment;
    use crate::transport::SocketHandle;
    use std::os::fd::{FromRawFd, OwnedFd};

    // SAFETY: The caller hands over the socket, which nothing else owns.
    let socket = unsafe { OwnedFd::from_raw_fd(handle.socket) };
    // SAFETY: The caller lends the bytes for the call.
    let unprocessed_bytes = unsafe { bytes_of(handle.unprocessed_bytes, handle.unprocessed_bytes_size) }.to_vec();
    let attachment_fds = if handle.unprocessed_attachment_count == 0 {
        &[][..]
    } else {
        // SAFETY: The caller lends the array of descriptors for the call.
        unsafe { ak::slice_from_raw_parts(handle.unprocessed_attachments, handle.unprocessed_attachment_count) }
    };
    let unprocessed_attachments = attachment_fds
        .iter()
        // SAFETY: The caller hands over each descriptor, which nothing else owns.
        .map(|fd| Attachment::from(unsafe { OwnedFd::from_raw_fd(*fd) }))
        .collect();
    TransportHandle(SocketHandle {
        socket,
        unprocessed_bytes,
        unprocessed_attachments,
    })
}

// Hands a transport handle to a C++ function that takes ownership of what the handle owns, and that copies what it
// reads through the structure before it returns.
#[cfg(target_vendor = "apple")]
pub fn with_transport_handle_for_cpp(handle: TransportHandle, callback: impl FnOnce(FfiTransportHandle)) {
    let handle = handle.0;
    let ffi_handle = FfiTransportHandle {
        receive_right: handle.receive_right.name(),
        send_right: handle.send_right.name(),
    };
    // C++ owns the rights from here.
    std::mem::forget(handle);
    callback(ffi_handle);
}

#[cfg(all(unix, not(target_vendor = "apple")))]
pub fn with_transport_handle_for_cpp(handle: TransportHandle, callback: impl FnOnce(FfiTransportHandle)) {
    use std::os::fd::IntoRawFd;

    let handle = handle.0;
    let unprocessed_attachments: Vec<i32> = handle
        .unprocessed_attachments
        .into_iter()
        .map(|attachment| attachment.into_fd().unwrap().into_raw_fd())
        .collect();
    callback(FfiTransportHandle {
        socket: handle.socket.into_raw_fd(),
        unprocessed_bytes: handle.unprocessed_bytes.as_ptr(),
        unprocessed_bytes_size: handle.unprocessed_bytes.len(),
        unprocessed_attachments: unprocessed_attachments.as_ptr(),
        unprocessed_attachment_count: unprocessed_attachments.len(),
    });
}

#[cfg(windows)]
pub fn with_transport_handle_for_cpp(handle: TransportHandle, callback: impl FnOnce(FfiTransportHandle)) {
    let handle = handle.0;
    let (pipe, _) = handle.descriptor.into_raw();
    callback(FfiTransportHandle {
        pipe: pipe as *mut c_void,
        unprocessed_bytes: handle.unprocessed_bytes.as_ptr(),
        unprocessed_bytes_size: handle.unprocessed_bytes.len(),
    });
}

// A non-empty span must be readable for as long as the slice is used.
#[cfg(not(target_vendor = "apple"))]
unsafe fn bytes_of<'a>(data: *const u8, size: usize) -> &'a [u8] {
    if size == 0 {
        return &[];
    }
    // SAFETY: The caller lends the bytes.
    unsafe { ak::slice_from_raw_parts(data, size) }
}

pub type ReceiveTransport = unsafe extern "C" fn(receiver: *mut c_void, handle: FfiTransportHandle);

type ReceivedTransport = Option<std::io::Result<Transport>>;

unsafe extern "C" fn receive_transport(receiver: *mut c_void, handle: FfiTransportHandle) {
    // SAFETY: The receiver is the one that request_transport_from_cpp() lends for the call.
    let received_transport = unsafe { &mut *receiver.cast::<ReceivedTransport>() };
    // SAFETY: C++ hands over the handle, and lends its bytes and attachments for the call.
    *received_transport = Some(unsafe { transport_from_ffi(handle) });
}

// The receiver must be the one that request_transport_from_cpp() lends to the request under way.
#[allow(clippy::missing_safety_doc)]
pub unsafe fn fail_transport_request(receiver: *mut c_void, error: std::io::Error) {
    // SAFETY: The caller passes the receiver that is lent for the call.
    let received_transport = unsafe { &mut *receiver.cast::<ReceivedTransport>() };
    *received_transport = Some(Err(error));
}

// Lends the request a receiver, and the function that C++ hands a transport to with it, until the request returns.
pub fn request_transport_from_cpp(
    request: impl FnOnce(*mut c_void, ReceiveTransport),
) -> Option<std::io::Result<Transport>> {
    let mut received_transport: ReceivedTransport = None;
    request((&raw mut received_transport).cast(), receive_transport);
    received_transport
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_that_hands_nothing_over_gets_no_transport() {
        assert!(request_transport_from_cpp(|_, _| {}).is_none());
    }

    #[test]
    fn a_request_that_fails_gets_its_error() {
        let transport = request_transport_from_cpp(|receiver, _| {
            // SAFETY: The receiver is the one lent to this request.
            unsafe { fail_transport_request(receiver, std::io::Error::other("No server was launched")) };
        });
        assert_eq!(transport.unwrap().err().unwrap().to_string(), "No server was launched");
    }

    #[test]
    fn a_request_gets_the_transport_whose_handle_was_handed_over() {
        let (_peer, handle) = Transport::create_paired().unwrap();
        let transport = request_transport_from_cpp(|receiver, receive| {
            with_transport_handle_for_cpp(TransportHandle(handle), |handle| {
                // SAFETY: The receiver is the one lent to this request, and the handle owns what it names.
                unsafe { receive(receiver, handle) };
            });
        });
        assert!(transport.unwrap().is_ok());
    }
}
