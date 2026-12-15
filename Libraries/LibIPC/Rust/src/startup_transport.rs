/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![allow(unsafe_code)]

use crate::transport::Transport;
#[cfg(all(unix, not(target_vendor = "apple")))]
use std::os::fd::{FromRawFd, OwnedFd, RawFd};

#[cfg(all(unix, not(target_vendor = "apple")))]
fn startup_socket_fd(handles: &str) -> Result<RawFd, String> {
    let fd: RawFd = handles
        .split(';')
        .find_map(|entry| entry.strip_prefix("ipc:socket:"))
        .and_then(|fd| fd.parse().ok())
        .ok_or_else(|| format!("INHERITED_HANDLES has no ipc:socket:<fd> entry: '{handles}'"))?;
    // As in Core::take_inherited_socket, verify that this is an open socket before adopting it.
    let mut status = std::mem::MaybeUninit::uninit();
    // SAFETY: fstat fills in status on success.
    if unsafe { libc::fstat(fd, status.as_mut_ptr()) } < 0 {
        return Err(format!(
            "could not inspect the inherited socket: {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: fstat succeeded.
    if unsafe { status.assume_init() }.st_mode & libc::S_IFMT != libc::S_IFSOCK {
        return Err("the handle inherited as a socket is not a socket".to_owned());
    }
    Ok(fd)
}

/// A process that needs to initialize its application before starting IPC can hold the socket until then.
///
/// # Safety
///
/// The launcher must transfer ownership of the socket named by INHERITED_HANDLES. Take it on the main thread
/// before starting any other threads, since this removes the variable from the environment.
#[cfg(all(unix, not(target_vendor = "apple")))]
pub unsafe fn take_over_startup_socket() -> Result<OwnedFd, String> {
    const INHERITED_HANDLES: &str = "INHERITED_HANDLES";
    let handles = std::env::var(INHERITED_HANDLES).map_err(|_| format!("{INHERITED_HANDLES} is not set"))?;
    let fd = startup_socket_fd(&handles)?;
    // Our children must not think that they were handed this socket too.
    // SAFETY: No other thread is running yet, so nothing reads the environment meanwhile.
    unsafe { std::env::remove_var(INHERITED_HANDLES) };
    // SAFETY: The launching process gave this process its end of a connected socket, which nothing else here owns.
    let socket = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: F_SETFD only changes the flags of the open descriptor.
    if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
        return Err(format!(
            "could not keep the socket from children: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(socket)
}

#[cfg(all(unix, not(target_vendor = "apple")))]
pub fn take_over_startup_transport(_: &str) -> Result<Transport, String> {
    // SAFETY: The launched service takes its inherited socket at startup, before starting its threads.
    let socket = unsafe { take_over_startup_socket()? };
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

#[cfg(all(test, unix, not(target_vendor = "apple")))]
mod tests {
    use super::*;
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixStream;

    #[test]
    fn only_a_socket_can_be_taken_over_for_ipc() {
        let (socket, _peer) = UnixStream::pair().unwrap();
        let fd = socket.as_raw_fd();
        let file = std::fs::File::open("/dev/null").unwrap();
        assert_eq!(startup_socket_fd(&format!("other:socket:1;ipc:socket:{fd}")), Ok(fd));
        assert!(startup_socket_fd(&format!("ipc:socket:{}", file.as_raw_fd())).is_err());
        assert!(startup_socket_fd(&format!("other:socket:{fd}")).is_err());
        assert!(startup_socket_fd("ipc:socket:-1").is_err());
    }
}
