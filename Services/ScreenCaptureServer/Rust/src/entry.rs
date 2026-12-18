/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::backend::{Backend, create_platform_backend};
use crate::rust_panic::abort_on_panic;
use crate::service::Service;
use crate::synthetic_backend::SyntheticBackend;
use libcore_rust::core_event_loop::CoreEventLoop;
use libipc_rust::startup_transport::take_over_startup_transport;
use std::cell::RefCell;
use std::rc::Rc;

thread_local! {
    static SERVICE: RefCell<Option<Rc<Service>>> = const { RefCell::new(None) };
    static PLATFORM_BACKEND: RefCell<Option<Box<dyn Backend>>> = const { RefCell::new(None) };
}

fn terminate_immediately(status: i32) {
    libcore_rust::process::terminate_immediately(status)
}

fn initialize(mach_server_name: &str, use_synthetic_sources: bool) -> Result<(), String> {
    let backend: Box<dyn Backend> = if use_synthetic_sources {
        Box::new(SyntheticBackend::new())
    } else {
        PLATFORM_BACKEND.take().unwrap_or_else(create_platform_backend)
    };
    let service = Service::construct(
        take_over_startup_transport(mach_server_name)?,
        CoreEventLoop::current(),
        backend,
        terminate_immediately,
    );
    SERVICE.set(Some(service));
    Ok(())
}

// Makes the backend that captures the platform's sources, for screen_capture_server_initialize() to use. Called on the
// main thread before the sandbox applies, as making it loads frameworks and reaches services that the sandbox closes.
#[unsafe(no_mangle)]
pub extern "C" fn screen_capture_server_create_platform_backend() {
    abort_on_panic(|| PLATFORM_BACKEND.set(Some(create_platform_backend())));
}

// Serves Hub's control connection, and the renderer that Hub connects, on the Core::EventLoop of the calling thread,
// which the caller runs once this returns 0. The sources are synthetic ones if asked for, and the platform's otherwise.
#[unsafe(no_mangle)]
pub extern "C" fn screen_capture_server_initialize(
    mach_server_name: ak::Span<'_, u8>,
    use_synthetic_sources: bool,
) -> i32 {
    abort_on_panic(|| {
        let mach_server_name = String::from_utf8_lossy(mach_server_name.as_slice());
        match initialize(&mach_server_name, use_synthetic_sources) {
            Ok(()) => 0,
            Err(error) => {
                ak::warnln!("ScreenCaptureServer: {error}");
                ak::report_main_returned_error(&error);
                1
            }
        }
    })
}
