/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![allow(unsafe_code)]

use crate::transport::Transport;

// Takes over the connection to the launching process, which is an inherited socket that INHERITED_HANDLES lists as
// ipc:socket:<fd>.
#[cfg(all(unix, not(target_vendor = "apple")))]
pub fn take_over_startup_transport(_: &str) -> Result<Transport, String> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

    const INHERITED_HANDLES: &str = "INHERITED_HANDLES";

    let handles = std::env::var(INHERITED_HANDLES).map_err(|_| format!("{INHERITED_HANDLES} is not set"))?;
    let fd: RawFd = handles
        .split(';')
        .find_map(|entry| entry.strip_prefix("ipc:socket:"))
        .and_then(|fd| fd.parse().ok())
        .ok_or_else(|| format!("{INHERITED_HANDLES} has no ipc:socket:<fd> entry: '{handles}'"))?;
    // Our children must not think that they were handed this socket too.
    // SAFETY: No other thread is running yet, so nothing reads the environment meanwhile.
    unsafe { std::env::remove_var(INHERITED_HANDLES) };
    // SAFETY: The launching process gave this process its end of a connected socket, which nothing else here owns.
    let socket = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: F_SETFD only changes the flags of the open descriptor.
    if unsafe { libc::fcntl(socket.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
        return Err(format!(
            "could not keep the socket from children: {}",
            std::io::Error::last_os_error()
        ));
    }
    Transport::new(socket).map_err(|error| format!("could not start the transport: {error}"))
}

// Takes over the connection to the launching process, which is an inherited pipe.
#[cfg(windows)]
pub fn take_over_startup_transport(_: &str) -> Result<Transport, String> {
    use crate::transport_windows::OwnedDescriptor;
    use std::os::windows::io::{FromRawHandle, OwnedHandle, RawHandle};

    unsafe extern "C" {
        fn ipc_windows_take_over_startup_descriptor(handle: *mut RawHandle) -> bool;
    }

    let mut handle: RawHandle = std::ptr::null_mut();
    // SAFETY: The call writes the handle that the launching process handed over to the place that it is given.
    if !unsafe { ipc_windows_take_over_startup_descriptor(&raw mut handle) } {
        return Err("the launching process handed this process no transport".to_owned());
    }
    // SAFETY: The launching process gave this process its end of a pipe, which nothing else here owns.
    let descriptor = OwnedDescriptor::from_overlapped_handle(unsafe { OwnedHandle::from_raw_handle(handle) });
    Transport::new(descriptor).map_err(|error| format!("could not start the transport: {error}"))
}

// Takes over the connection to the launching process, which hands it out through the Mach bootstrap server it
// registered as server_name.
#[cfg(target_vendor = "apple")]
pub fn take_over_startup_transport(server_name: &str) -> Result<Transport, String> {
    use crate::mach;

    if server_name.is_empty() {
        return Err("no --mach-server-name was given".to_owned());
    }
    let server_port = mach::look_up_from_bootstrap_server(server_name)
        .map_err(|error| format!("could not look up Mach server '{server_name}': {error}"))?;
    let (receive_right, send_right) =
        mach::bootstrap_transport_from_server_port(&server_port, mach::DEFAULT_BOOTSTRAP_REPLY_TIMEOUT_IN_MILLISECONDS)
            .map_err(|error| format!("could not bootstrap the transport: {error}"))?;
    Transport::new(receive_right, send_right).map_err(|error| format!("could not start the transport: {error}"))
}
