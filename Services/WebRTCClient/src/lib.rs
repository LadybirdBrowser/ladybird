/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The WebRTCClient service, which owns the entire WebRTC stack via `ladybird_webrtc`.
//!
//! The C++ entry point in main.cpp sandboxes the process and then calls `webrtc_client_run`. The Browser hands the
//! other end of the transport to the WebContent process it serves: on Apple platforms through the Browser's Mach
//! bootstrap server, elsewhere as an inherited socket or Windows pipe that the process takes under the name `ipc`.

#[cfg(feature = "allocator")]
extern crate ladybird_allocator;

#[path = "../../../Libraries/RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../Libraries/RustPanic.rs"]
mod rust_panic;

use anyhow::Result;
use ladybird_webrtc::ipc::Transport;
use ladybird_webrtc::service::{self, NetworkAccess};
use std::time::Duration;

#[cfg(all(unix, not(target_vendor = "apple")))]
fn take_over_transport(_: &str, startup_socket: i32) -> Result<Transport> {
    use anyhow::anyhow;
    use std::os::fd::FromRawFd;
    use std::os::unix::net::UnixStream;

    if startup_socket < 0 {
        return Err(anyhow!("the Browser handed this process no transport"));
    }
    // NB: The Browser gave this process its end of a connected socket, which nothing else here owns.
    let socket = unsafe { UnixStream::from_raw_fd(startup_socket) };
    Ok(Transport::new(socket.into())?)
}

#[cfg(windows)]
fn take_over_transport(_: &str, _: i32) -> Result<Transport> {
    use anyhow::anyhow;
    use libipc_rust::transport_windows::OwnedDescriptor;
    use std::os::windows::io::{FromRawHandle, OwnedHandle, RawHandle};

    unsafe extern "C" {
        fn ipc_windows_take_over_startup_descriptor(handle: *mut RawHandle) -> bool;
    }

    let mut handle: RawHandle = std::ptr::null_mut();
    if !unsafe { ipc_windows_take_over_startup_descriptor(&raw mut handle) } {
        return Err(anyhow!("the Browser handed this process no transport"));
    }
    Ok(Transport::new(OwnedDescriptor::from_overlapped_handle(unsafe {
        OwnedHandle::from_raw_handle(handle)
    }))?)
}

#[cfg(target_vendor = "apple")]
fn take_over_transport(server_name: &str, _: i32) -> Result<Transport> {
    use anyhow::{Context, anyhow};
    use libipc_rust::mach;

    if server_name.is_empty() {
        return Err(anyhow!("no --mach-server-name was given"));
    }
    let server_port = mach::look_up_from_bootstrap_server(server_name)
        .with_context(|| format!("looking up Mach server '{server_name}'"))?;
    let (receive_right, send_right) =
        mach::bootstrap_transport_from_server_port(&server_port, mach::DEFAULT_BOOTSTRAP_REPLY_TIMEOUT_IN_MILLISECONDS)
            .context("bootstrapping the transport")?;
    Ok(Transport::new(receive_right, send_right)?)
}

fn run(mach_server_name: &str, startup_socket: i32, network_access: NetworkAccess) -> Result<()> {
    // webrtc-rs warns about plenty of ordinary connection setup and teardown, so only its errors are shown by default.
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("error,ladybird_webrtc=warn,webrtcclient_service=warn"),
    )
    .target(env_logger::Target::Stderr)
    .init();

    let transport = take_over_transport(mach_server_name, startup_socket)?;
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    log::info!("WebRTCClient running");
    let result = runtime.block_on(service::run(transport, network_access));
    // Dropping the runtime would wait for every blocking task, however long one takes.
    runtime.shutdown_timeout(Duration::from_secs(1));
    result
}

/// Runs the service until its client goes away, returning the process exit code.
///
/// # Safety
/// `mach_server_name` must point to `mach_server_name_length` readable bytes, or be null with a length of zero.
/// `startup_socket` must be a socket that nothing else in this process owns, or -1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webrtc_client_run(
    mach_server_name: *const u8,
    mach_server_name_length: usize,
    startup_socket: i32,
    network_access_allowed: bool,
) -> i32 {
    // SAFETY: The caller promises that the bytes are readable. They come from the command line, so they are UTF-8 in
    //         practice; anything else is no server name.
    let bytes = unsafe { ak::slice_from_raw_parts(mach_server_name, mach_server_name_length) };
    let mach_server_name = std::str::from_utf8(bytes).unwrap_or("");

    let network_access = if network_access_allowed {
        NetworkAccess::Allowed
    } else {
        NetworkAccess::Denied
    };
    match run(mach_server_name, startup_socket, network_access) {
        Ok(()) => 0,
        Err(error) => {
            ak::warnln!("WebRTCClient: {error:#}");
            1
        }
    }
}
