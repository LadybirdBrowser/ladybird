/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! LibIPC's wire format, transports and message endpoints, for Rust processes and services that speak with C++ ones.
//!
//! Everything but the operating system interface of the transports is safe Rust.

#![deny(unsafe_code)]

extern crate self as libipc_rust;

#[cfg(feature = "allocator")]
extern crate ladybird_allocator;

#[cfg(feature = "cpp_transport")]
#[allow(unsafe_code)]
#[path = "../../../RustDemangle.rs"]
mod rust_demangle;

#[cfg(feature = "cpp_transport")]
#[allow(unsafe_code)]
#[path = "../../../RustPanic.rs"]
mod rust_panic;

mod anonymous_buffer;
pub mod attachment;
mod buffer_copied_on_receipt;
mod cancellable_wait;
mod channel_end;
pub mod connection;
pub mod cpp_connection;
#[cfg(all(target_os = "macos", feature = "cpp_transport"))]
pub mod cpp_mach_bootstrap;
#[cfg(feature = "cpp_transport")]
pub mod cpp_transport;
mod dispatcher_slot;
#[cfg(windows)]
mod handle_broker;
pub mod hosted_connection;
#[cfg(all(windows, feature = "cpp_transport"))]
mod immutable_file_ffi;
#[cfg(all(unix, not(target_vendor = "apple")))]
mod poller;
mod receive_queue;
mod reply;
mod response_router;
#[cfg(unix)]
mod shared_memory;
#[cfg(all(unix, not(target_vendor = "apple")))]
mod socket;
pub mod startup_transport;
pub mod transport;
mod transport_handle;
pub mod transport_handle_ffi;
#[cfg(target_vendor = "apple")]
mod transport_mach_port;
#[cfg(all(unix, not(target_vendor = "apple")))]
mod transport_socket;
#[cfg(windows)]
pub mod transport_windows;
pub mod url;
#[cfg(windows)]
mod windows_descriptor;
#[cfg(windows)]
mod windows_io;
#[cfg(windows)]
mod windows_section;
pub mod wire;

/// The most attachments a message may carry, as `IPC::MAX_MESSAGE_FD_COUNT`.
pub const MAX_MESSAGE_ATTACHMENT_COUNT: usize = 16000;

/// The largest payload a socket frame or Mach descriptor can represent.
pub const MAX_MESSAGE_PAYLOAD_SIZE: usize = u32::MAX as usize;

fn validate_message_size(payload_size: usize, attachment_count: usize) -> std::io::Result<()> {
    if payload_size > MAX_MESSAGE_PAYLOAD_SIZE || attachment_count > MAX_MESSAGE_ATTACHMENT_COUNT {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    Ok(())
}

#[cfg(target_vendor = "apple")]
pub mod mach;
#[cfg(target_os = "macos")]
pub mod mach_bootstrap;

pub use attachment::Attachment;
pub use buffer_copied_on_receipt::BufferCopiedOnReceipt;
pub use cancellable_wait::{CancellableWait, CancellableWaitStart};
pub use channel_end::ChannelEnd;
pub use connection::{
    Arrival, CallError, CallId, Connection, ConnectionClosed, DispatchStatus, Dispatcher, PostError,
    RequestCancellation, RequestError, UnsentCall,
};
pub use dispatcher_slot::{ArrivedMessages, DispatcherSlot};
#[cfg(unix)]
pub use libcore_rust::system::create_anonymous_file;
pub use reply::{CancellationCallback, Reply, ReplyPoster, ReplyTo};
pub use transport_handle::TransportHandle;
#[cfg(windows)]
pub use windows_section::{copy_payload_from_section, copy_payload_to_section};
pub use wire::{
    AsyncMessage, Decode, DecodeError, Decoder, DispatchError, Encode, EncodeError, EncodedMessage, Encoder, Endpoint,
    EndpointMessage, MessageHeader, Misbehavior, SyncMessage, set_request_id,
};

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use transport::Transport;

    #[test]
    fn outgoing_message_size_limits() {
        validate_message_size(MAX_MESSAGE_PAYLOAD_SIZE, MAX_MESSAGE_ATTACHMENT_COUNT).unwrap();
        for (payload_size, attachment_count) in
            [(MAX_MESSAGE_PAYLOAD_SIZE + 1, 0), (0, MAX_MESSAGE_ATTACHMENT_COUNT + 1)]
        {
            assert_eq!(
                validate_message_size(payload_size, attachment_count)
                    .unwrap_err()
                    .kind(),
                std::io::ErrorKind::InvalidInput
            );
        }
    }

    #[test]
    fn refusing_too_many_attachments_keeps_the_connection_open() {
        // NB: On sockets, every attachment holds a descriptor until the message is sent.
        #[cfg(all(unix, not(target_vendor = "apple")))]
        socket::raise_descriptor_limit();
        let (a, handle) = Transport::create_paired().unwrap();
        let b = Transport::from_handle(handle).unwrap();
        let (mut reader, writer) = std::io::pipe().unwrap();
        let attachments = (0..=MAX_MESSAGE_ATTACHMENT_COUNT)
            .map(|_| Attachment::from_fd(writer.try_clone().unwrap().into()).unwrap())
            .collect();
        drop(writer);
        assert_eq!(
            a.post_message(vec![1], attachments).unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput
        );
        assert_eq!(std::io::Read::read(&mut reader, &mut [0]).unwrap(), 0);
        assert!(a.is_open());
        assert!(b.is_open());
        a.post_message(vec![2], vec![]).unwrap();
        b.post_message(vec![3], vec![]).unwrap();
        a.flush();
        b.flush();
        assert_eq!(a.receive().unwrap().bytes(), [3]);
        assert_eq!(b.receive().unwrap().bytes(), [2]);
    }
}
