/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::control_connection::ControlConnection;
use crate::rust_panic::abort_on_panic;
use crate::server::Server;
use libcore_rust::core_event_loop::CoreEventLoop;
use libipc_rust::startup_transport::take_over_startup_transport;
use std::cell::RefCell;
use std::rc::Rc;

thread_local! {
    static CONTROL_CONNECTION: RefCell<Option<Rc<ControlConnection>>> = const { RefCell::new(None) };
}

fn initialize(mach_server_name: &str, physical_memory_bytes: u64) -> Result<(), String> {
    let transport = take_over_startup_transport(mach_server_name)?;
    let server = Server::new(CoreEventLoop::current(), physical_memory_bytes);
    let control_connection = ControlConnection::construct(server, transport);
    CONTROL_CONNECTION.set(Some(control_connection));
    Ok(())
}

/// Serves the Browser's control connection, and the clients it connects, on the Core::EventLoop of the calling thread,
/// which the caller runs once this returns 0.
#[unsafe(no_mangle)]
pub extern "C" fn image_decoder_initialize(mach_server_name: ak::Span<'_, u8>, physical_memory_bytes: u64) -> i32 {
    abort_on_panic(|| {
        let mach_server_name = String::from_utf8_lossy(mach_server_name.as_slice());
        match initialize(&mach_server_name, physical_memory_bytes) {
            Ok(()) => 0,
            Err(error) => {
                ak::warnln!("ImageDecoder: {error}");
                ak::report_main_returned_error(&error);
                1
            }
        }
    })
}
