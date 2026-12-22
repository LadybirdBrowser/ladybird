/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A Rust endpoint that TestRustEchoServer speaks with over the platform's transport, using code that the IPC compiler
//! generated for both languages from RustEchoServer.ipc.

#[path = "../../../../Libraries/RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../../Libraries/RustPanic.rs"]
mod rust_panic;

use std::io::Write;

#[cfg(target_vendor = "apple")]
use libipc_rust::mach::{MachPort, PortRight};
use libipc_rust::transport::Transport;
#[cfg(windows)]
use libipc_rust::transport_windows::OwnedDescriptor;
use libipc_rust::{EndpointMessage, MessageHeader, set_request_id};

// NB: The generated code names the types RustEchoServer.ipc declares as crate::ipc_types::Namespace_Name.
mod ipc_types {
    include!(env!("RUST_ECHO_SERVER_ENDPOINT"));
    include!(concat!(env!("OUT_DIR"), "/RustConnectionClientEndpoint.rs"));
    include!(concat!(env!("OUT_DIR"), "/RustConnectionServerEndpoint.rs"));
}

use ipc_types::rust_echo_server;
use rust_echo_server::{
    Message,
    messages::{EchoFilesResponse, EchoResponse, EchoUtf8Response, EchoValueResponse, WriteToFileResponse},
};

mod connection_peer;
#[cfg(all(test, unix))]
mod connection_peer_tests;
#[cfg(all(test, unix))]
mod dispatcher_slot_tests;
#[cfg(all(test, unix))]
mod tests;

fn reply(transport: &Transport, request_id: u64, message: impl EndpointMessage) -> std::io::Result<()> {
    let (mut bytes, attachments) = message.encode_message().expect("the reply encodes");
    set_request_id(&mut bytes, request_id);
    transport.post_message(bytes, attachments)
}

fn serve(transport: Transport) {
    while let Some(received) = transport.receive() {
        let (bytes, attachments) = received.into_parts();
        let request_id = MessageHeader::read(bytes.as_ref()).map_or(0, |header| header.request_id);
        let message = match Message::decode(bytes.as_ref(), attachments) {
            Ok(message) => message,
            Err(error) => {
                eprintln!("RustEchoServer: Refusing a message: {error:?}");
                break;
            }
        };
        let replied = match message {
            Message::Echo(echo) => reply(
                &transport,
                request_id,
                EchoResponse {
                    number: echo.number,
                    text: echo.text,
                    utf16_text: echo.utf16_text,
                    values: echo.values,
                    bytes: echo.bytes,
                },
            ),
            Message::WriteToFile(request) => {
                let mut file = std::fs::File::from(request.file.0);
                file.write_all(&request.contents.0).expect("the file is writable");
                reply(&transport, request_id, WriteToFileResponse)
            }
            Message::EchoFiles(request) => reply(&transport, request_id, EchoFilesResponse { files: request.files }),
            Message::EchoUtf8(request) => reply(
                &transport,
                request_id,
                EchoUtf8Response {
                    text: request.text,
                    bytes: request.bytes,
                },
            ),
            Message::EchoValue(request) => reply(&transport, request_id, EchoValueResponse { value: request.value }),
            Message::Stop(_) => break,
            Message::EchoResponse(_)
            | Message::WriteToFileResponse(_)
            | Message::EchoFilesResponse(_)
            | Message::EchoUtf8Response(_)
            | Message::EchoValueResponse(_) => {
                eprintln!("RustEchoServer: Refusing a response sent to it");
                break;
            }
        };
        if let Err(error) = replied {
            eprintln!("RustEchoServer: Could not reply: {error}");
            break;
        }
    }
    transport.flush();
}

/// Serves the endpoint on a thread of its own, taking over a receive right and a send right that this task holds.
#[cfg(target_vendor = "apple")]
#[unsafe(no_mangle)]
pub extern "C" fn rust_echo_server_serve(receive_right: u32, send_right: u32) {
    let receive_right = MachPort::adopt(receive_right, PortRight::Receive);
    let send_right = MachPort::adopt(send_right, PortRight::Send);
    let transport = Transport::new(receive_right, send_right).expect("the transport starts");
    std::thread::spawn(move || serve(transport));
}

/// Serves the endpoint on a thread of its own, taking over a connected Unix domain socket.
#[cfg(all(unix, not(target_vendor = "apple")))]
#[unsafe(no_mangle)]
pub extern "C" fn rust_echo_server_serve(socket_fd: std::os::fd::RawFd) {
    use std::os::fd::FromRawFd;
    // NB: The caller gives up its descriptor of a connected socket, which nothing else owns.
    let socket = unsafe { std::os::unix::net::UnixStream::from_raw_fd(socket_fd) };
    let transport = Transport::new(socket.into()).expect("the transport starts");
    std::thread::spawn(move || serve(transport));
}

/// Serves the endpoint on a thread of its own, taking ownership of a pipe handle opened for overlapped I/O.
///
/// # Safety
/// The caller transfers sole ownership of a connected pipe handle.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_echo_server_serve(handle: std::os::windows::io::RawHandle) {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    // SAFETY: The C++ caller transfers the server end of a newly created pipe.
    let descriptor = OwnedDescriptor::from_overlapped_handle(unsafe { OwnedHandle::from_raw_handle(handle) });
    let transport = Transport::new(descriptor).expect("the transport starts");
    std::thread::spawn(move || serve(transport));
}
