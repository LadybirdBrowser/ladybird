/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::connection::Connection;
use libcore_rust::event_loop_handle::EventLoopHandle;
use libcore_rust::process::terminate_immediately;
use libimagedecoders_rust::memory::Budget;
use libipc_rust::transport::Transport;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// What the connections of the process share. They all live on the thread of the event loop.
pub struct Server {
    pub event_loop: EventLoopHandle,
    /// The clients that the Browser connected.
    connections: RefCell<Vec<Rc<Connection>>>,
    is_held_open_by_browser: Cell<bool>,
    /// What the memory budget of each client follows from.
    physical_memory_bytes: u64,
}

impl Server {
    pub fn new(event_loop: EventLoopHandle, physical_memory_bytes: u64) -> Rc<Self> {
        Rc::new(Self {
            event_loop,
            connections: RefCell::new(Vec::new()),
            is_held_open_by_browser: Cell::new(true),
            physical_memory_bytes,
        })
    }

    /// Serves a client until it is gone.
    pub fn serve(self: &Rc<Self>, transport: Transport) {
        let memory_budget = Budget::for_client(self.physical_memory_bytes);
        let connection = Connection::construct(self.clone(), transport, memory_budget);
        self.connections.borrow_mut().push(connection);
    }

    pub fn connection_died(&self, connection: &Rc<Connection>) {
        self.connections
            .borrow_mut()
            .retain(|other| !Rc::ptr_eq(other, connection));
        self.exit_if_no_longer_needed();
    }

    pub fn browser_let_go(&self) {
        self.is_held_open_by_browser.set(false);
        self.exit_if_no_longer_needed();
    }

    /// The process ends once the Browser has let go of it and the last of the clients that the Browser connected is gone.
    fn exit_if_no_longer_needed(&self) {
        if self.connections.borrow().is_empty() && !self.is_held_open_by_browser.get() {
            terminate_immediately(0);
        }
    }
}
