/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The Hub runs the browser on the application's event loop. It serves the UI through the HubServer
//! and HubClient IPC endpoints. A headless browser has no UI connection.
//!
//! The application owns the browser, and a UI connection holds another reference to it. Commands retain
//! their views across calls to LibWebView, which can run callbacks or close a tab before returning. Release
//! any borrows of the registries before calling out or dropping an object with a native destructor.
//!
//! Implement UI requests in `commands`. The build generates bindings for native operations and codecs from
//! the IPC definitions. Operations.cpp supplies the calls that need more than a direct method invocation.

// The unit tests link through it what the libraries that link the crate link it with.
#[cfg(test)]
use ladybird_test_links as _;

#[cfg(feature = "allocator")]
extern crate ladybird_allocator;

#[path = "../../../../Libraries/RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../../Libraries/RustPanic.rs"]
mod rust_panic;

mod browser;
mod commands;
mod connection;
mod geolocation;
mod ipc_types;
mod process;
mod prompts;
mod requests;
mod ui;
mod ui_exit;
mod view;
mod windows;
