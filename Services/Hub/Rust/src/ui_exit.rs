/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Losing the connection to the UI normally ends the Hub. While starting up, or if the main thread is stuck, the
//! Hub might never notice. A Hub left behind keeps the profile locked and its helpers running, so a separate thread
//! gives it time to shut down, then ends the process even if the main thread is still waiting.

#[cfg(unix)]
use std::io;
use std::thread;
use std::time::Duration;

const TIME_TO_OUTLIVE_THE_UI: Duration = Duration::from_secs(10);

fn grace_period(headless: bool) -> Duration {
    // A headless browser on Windows has a launcher but no UI connection to give it time to close.
    if cfg!(windows) && headless {
        return Duration::ZERO;
    }
    TIME_TO_OUTLIVE_THE_UI
}

pub fn end_with_ui_process(pid: i32, headless: bool) {
    if pid <= 0 {
        return;
    }
    let grace_period = grace_period(headless);
    #[cfg(unix)]
    let wait_for_exit = move || wait_for_process_to_exit(pid);
    #[cfg(windows)]
    let wait_for_exit = {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::Foundation::{ERROR_INVALID_PARAMETER, GetLastError};
        use windows_sys::Win32::System::Threading::{INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};

        // SAFETY: OpenProcess takes the positive ID of the launching process and returns an owned handle.
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid as u32) };
        let process = if handle.is_null() {
            // SAFETY: The error belongs to the OpenProcess call on this thread. The UI may have exited already.
            if unsafe { GetLastError() } != ERROR_INVALID_PARAMETER {
                return;
            }
            None
        } else {
            // SAFETY: Only this watcher owns the newly opened handle.
            Some(unsafe { OwnedHandle::from_raw_handle(handle) })
        };
        move || {
            if let Some(process) = process {
                // SAFETY: The process handle stays open for the entire wait.
                unsafe { WaitForSingleObject(process.as_raw_handle(), INFINITE) };
            }
        }
    };

    thread::Builder::new()
        .name("UIExitWatcher".into())
        .spawn(move || {
            wait_for_exit();
            thread::sleep(grace_period);
            // NB: Logging could block on the very output that the main thread is stuck writing.
            libcore_rust::process::terminate_immediately(1);
        })
        .expect("could not start the UI exit watcher");
}

#[cfg(unix)]
fn wait_for_process_to_exit(pid: i32) {
    match watch_process(pid) {
        Ok(()) => return,
        Err(error) if error.raw_os_error() == Some(libc::ESRCH) => return,
        Err(_) => {}
    }

    // Without a way to be notified, look for the process now and then.
    // SAFETY: Signal zero only checks for the process.
    while unsafe { libc::kill(pid, 0) } == 0 || io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH) {
        thread::sleep(Duration::from_secs(1));
    }
}

#[cfg(target_os = "linux")]
fn watch_process(pid: i32) -> io::Result<()> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    // SAFETY: pidfd_open takes the PID and flags, and returns a new descriptor on success.
    let descriptor = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if descriptor < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: The successful call hands us the descriptor.
    let process = unsafe { OwnedFd::from_raw_fd(descriptor as i32) };
    let mut poll_fd = libc::pollfd {
        fd: process.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        // SAFETY: poll_fd is the one entry. A process descriptor becomes readable upon exit.
        if unsafe { libc::poll(&raw mut poll_fd, 1, -1) } > 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

#[cfg(any(
    target_os = "macos",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
fn watch_process(pid: i32) -> io::Result<()> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    // SAFETY: kqueue takes no arguments and returns a new descriptor on success.
    let descriptor = unsafe { libc::kqueue() };
    if descriptor < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: The successful call hands us the descriptor.
    let queue = unsafe { OwnedFd::from_raw_fd(descriptor) };
    // SAFETY: All fields are integers or raw pointers. Some BSDs have additional fields that must be zero.
    let mut change: libc::kevent = unsafe { std::mem::zeroed() };
    change.ident = pid as _;
    change.filter = libc::EVFILT_PROC;
    change.flags = libc::EV_ADD | libc::EV_ONESHOT;
    change.fflags = libc::NOTE_EXIT;
    loop {
        let mut event = std::mem::MaybeUninit::uninit();
        // SAFETY: One change is supplied and there is room for one event. A null timeout waits indefinitely.
        let count = unsafe {
            libc::kevent(
                queue.as_raw_fd(),
                &raw const change,
                1,
                event.as_mut_ptr(),
                1,
                std::ptr::null(),
            )
        };
        if count > 0 {
            // SAFETY: kevent returned one event, which may report a failure to register the watch.
            let event = unsafe { event.assume_init() };
            if event.flags & libc::EV_ERROR != 0 {
                return Err(io::Error::from_raw_os_error(event.data as i32));
            }
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

#[cfg(all(
    unix,
    not(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    ))
))]
fn watch_process(_: i32) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_headless_windows_launcher_has_no_grace_period() {
        assert_eq!(grace_period(false), TIME_TO_OUTLIVE_THE_UI);
        if cfg!(windows) {
            assert_eq!(grace_period(true), Duration::ZERO);
        } else {
            assert_eq!(grace_period(true), TIME_TO_OUTLIVE_THE_UI);
        }
    }
}
