/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A Rust endpoint on a `libipc_rust::Connection`, which TestRustConnection speaks with from a C++ `IPC::Connection`.

use std::sync::Arc;
use std::sync::mpsc;

use libipc_rust::transport::Transport;
use libipc_rust::wire::File;
use libipc_rust::{Connection, DispatchStatus, Misbehavior};

use crate::ipc_types::rust_connection_client::messages::{DidDoubleThroughClient, DoubleNumber};
use crate::ipc_types::rust_connection_server::messages::{
    Add, AddAfterDoubling, AddAfterDoublingResponse, AddResponse, DoubleThroughClient, Note, OpenFiles,
    OpenFilesResponse, Stop,
};
use crate::ipc_types::{rust_connection_client, rust_connection_server};

pub type ServerConnection = Connection<rust_connection_server::Endpoint, rust_connection_client::Endpoint>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Note(u32),
    DoubledThroughClient { number: u32, doubled: u32 },
    PeerDisconnected,
}

pub struct Server {
    connection: Arc<ServerConnection>,
    pub events: Vec<Event>,
}

impl Server {
    pub const REFUSED_NOTE: u32 = u32::MAX;

    pub fn new(connection: Arc<ServerConnection>) -> Self {
        Self {
            connection,
            events: Vec::new(),
        }
    }

    fn ask_client_to_double(&self, number: u32) -> Result<u32, Misbehavior> {
        let response = self.connection.request(DoubleNumber { number });
        Ok(response
            .map_err(|_| Misbehavior("the client did not double a number"))?
            .doubled)
    }
}

impl rust_connection_server::Handler for Server {
    fn note(&mut self, message: Note) -> Result<(), Misbehavior> {
        if message.number == Self::REFUSED_NOTE {
            return Err(Misbehavior("a note the server refuses"));
        }
        self.events.push(Event::Note(message.number));
        Ok(())
    }

    fn add(&mut self, message: Add) -> Result<AddResponse, Misbehavior> {
        Ok(AddResponse {
            sum: message.a.wrapping_add(message.b),
        })
    }

    fn add_after_doubling(&mut self, message: AddAfterDoubling) -> Result<AddAfterDoublingResponse, Misbehavior> {
        let sum = self.ask_client_to_double(message.a)? + self.ask_client_to_double(message.b)?;
        Ok(AddAfterDoublingResponse { sum })
    }

    fn double_through_client(&mut self, message: DoubleThroughClient) -> Result<(), Misbehavior> {
        let number = message.number;
        let doubled = self.ask_client_to_double(number)?;
        self.events.push(Event::DoubledThroughClient { number, doubled });
        let _ = self.connection.post(DidDoubleThroughClient { number, doubled });
        Ok(())
    }

    fn open_files(&mut self, message: OpenFiles) -> Result<OpenFilesResponse, Misbehavior> {
        let path = std::env::current_exe().map_err(|_| Misbehavior("the server did not find a file"))?;
        let files: Result<Vec<_>, _> = (0..message.count)
            .map(|_| std::fs::File::open(&path).map(|file| File(file.into())))
            .collect();
        let files = files.map_err(|_| Misbehavior("the server did not open a file"))?;
        Ok(OpenFilesResponse { files })
    }

    fn stop(&mut self, _: Stop) -> Result<(), Misbehavior> {
        self.connection.close_after_sending_all_pending_messages();
        Ok(())
    }

    fn peer_disconnected(&mut self) {
        self.events.push(Event::PeerDisconnected);
    }
}

fn serve(transport: Transport) {
    let (arrival_sender, arrivals) = mpsc::channel();
    let (connection, mut dispatcher) = ServerConnection::new(transport, move |arrival| {
        let _ = arrival_sender.send(arrival);
    });
    let mut server = Server::new(connection);
    for arrival in arrivals {
        if dispatcher.dispatch(arrival, &mut server) == DispatchStatus::Closed {
            break;
        }
    }
}

/// Serves the endpoint on a thread of its own, taking over a receive right and a send right that this task holds.
#[cfg(target_vendor = "apple")]
#[unsafe(no_mangle)]
pub extern "C" fn rust_connection_peer_serve(receive_right: u32, send_right: u32) {
    use libipc_rust::mach::{MachPort, PortRight};
    let receive_right = MachPort::adopt(receive_right, PortRight::Receive);
    let send_right = MachPort::adopt(send_right, PortRight::Send);
    let transport = Transport::new(receive_right, send_right).expect("the transport starts");
    std::thread::spawn(move || serve(transport));
}

/// Serves the endpoint on a thread of its own, taking over a connected Unix domain socket.
#[cfg(all(unix, not(target_vendor = "apple")))]
#[unsafe(no_mangle)]
pub extern "C" fn rust_connection_peer_serve(socket_fd: std::os::fd::RawFd) {
    use std::os::fd::FromRawFd;
    // SAFETY: The caller gives up its descriptor of a connected socket, which nothing else owns.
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
pub unsafe extern "C" fn rust_connection_peer_serve(handle: std::os::windows::io::RawHandle) {
    use libipc_rust::transport_windows::OwnedDescriptor;
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    // SAFETY: The C++ caller transfers the server end of a newly created pipe.
    let descriptor = OwnedDescriptor::from_overlapped_handle(unsafe { OwnedHandle::from_raw_handle(handle) });
    let transport = Transport::new(descriptor).expect("the transport starts");
    std::thread::spawn(move || serve(transport));
}
