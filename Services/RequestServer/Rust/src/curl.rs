/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A libcurl multi handle that the runtime of the thread drives: it watches the sockets that libcurl asks it to and
//! keeps the timer that libcurl asks it for.

use core::ffi::{c_int, c_long, c_void};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::os::fd::{AsRawFd, BorrowedFd, OwnedFd, RawFd};
use std::rc::{Rc, Weak};
use std::time::Duration;

use tokio::io::Interest;
use tokio::io::unix::AsyncFd;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::curl_sys::*;

/// What libcurl tells its callbacks, which the multi handle acts on once libcurl has returned.
#[derive(Default)]
struct CallbackState {
    /// The sockets to watch from now on, each with what to watch it for.
    socket_updates: RefCell<Vec<(RawFd, c_int)>>,
    /// When to next tell libcurl that its timer went off, if at all.
    deadline: Cell<Option<Instant>>,
    deadline_changed: Notify,
}

type OnDone = Rc<dyn Fn(*mut CURL, c_int)>;

pub struct Multi {
    handle: *mut CURLM,
    callback_state: Box<CallbackState>,
    watches: RefCell<HashMap<RawFd, JoinHandle<()>>>,
    timer: RefCell<Option<JoinHandle<()>>>,
    /// Called with each transfer that is done, and its result.
    on_done: RefCell<Option<OnDone>>,
    this: Weak<Multi>,
}

unsafe extern "C" fn on_socket(
    _: *mut CURL,
    socket: curl_socket_t,
    what: c_int,
    user_data: *mut c_void,
    _: *mut c_void,
) -> c_int {
    // SAFETY: The multi handle passes the callback state that it keeps alive.
    let state = unsafe { &*user_data.cast::<CallbackState>() };
    state.socket_updates.borrow_mut().push((socket, what));
    0
}

unsafe extern "C" fn on_timeout(_: *mut CURLM, timeout_in_milliseconds: c_long, user_data: *mut c_void) -> c_int {
    // SAFETY: The multi handle passes the callback state that it keeps alive.
    let state = unsafe { &*user_data.cast::<CallbackState>() };
    // NB: A negative timeout means that libcurl wants no timer.
    state.deadline.set(
        u64::try_from(timeout_in_milliseconds)
            .ok()
            .map(|timeout| Instant::now() + Duration::from_millis(timeout)),
    );
    state.deadline_changed.notify_one();
    0
}

pub fn error_string(result: c_int) -> String {
    // SAFETY: libcurl returns a string that lives as long as the process for any result.
    unsafe { std::ffi::CStr::from_ptr(curl_easy_strerror(result)) }
        .to_string_lossy()
        .into_owned()
}

/// Whether the socket is ready for what it is watched for, without waiting.
fn is_still_ready(socket: RawFd, events: libc::c_short) -> bool {
    let mut poll_fd = libc::pollfd {
        fd: socket,
        events,
        revents: 0,
    };
    // SAFETY: This polls the one descriptor that `poll_fd` describes.
    unsafe { libc::poll(&raw mut poll_fd, 1, 0) > 0 }
}

impl Multi {
    /// Makes a multi handle, which must be made and used inside a `tokio::task::LocalSet`.
    pub fn new(maximum_connections_per_host: c_long) -> Rc<Self> {
        let multi = Rc::new_cyclic(|this| {
            // SAFETY: libcurl was initialized before the service started.
            let handle = unsafe { curl_multi_init() };
            assert!(!handle.is_null(), "libcurl makes a multi handle");
            Self {
                handle,
                callback_state: Box::default(),
                watches: RefCell::default(),
                timer: RefCell::default(),
                on_done: RefCell::default(),
                this: this.clone(),
            }
        });

        let callback_state = (&raw const *multi.callback_state).cast_mut().cast::<c_void>();
        // SAFETY: The options take a callback and a pointer for it, and the callback state outlives the handle.
        unsafe {
            curl_multi_setopt(multi.handle, CURLMOPT_SOCKETFUNCTION, on_socket as curl_socket_callback);
            curl_multi_setopt(multi.handle, CURLMOPT_SOCKETDATA, callback_state);
            curl_multi_setopt(
                multi.handle,
                CURLMOPT_TIMERFUNCTION,
                on_timeout as curl_multi_timer_callback,
            );
            curl_multi_setopt(multi.handle, CURLMOPT_TIMERDATA, callback_state);
            curl_multi_setopt(
                multi.handle,
                CURLMOPT_MAX_HOST_CONNECTIONS,
                maximum_connections_per_host,
            );
        }

        let weak_multi = Rc::downgrade(&multi);
        *multi.timer.borrow_mut() = Some(tokio::task::spawn_local(async move {
            loop {
                let Some(multi) = weak_multi.upgrade() else {
                    return;
                };
                let state = &multi.callback_state;
                match state.deadline.get() {
                    None => state.deadline_changed.notified().await,
                    Some(deadline) => {
                        if tokio::time::timeout_at(deadline, state.deadline_changed.notified())
                            .await
                            .is_err()
                        {
                            state.deadline.set(None);
                            multi.socket_action(CURL_SOCKET_TIMEOUT, 0);
                        }
                    }
                }
            }
        }));

        multi
    }

    pub fn set_on_done(&self, on_done: impl Fn(*mut CURL, c_int) + 'static) {
        *self.on_done.borrow_mut() = Some(Rc::new(on_done));
    }

    /// Starts the transfer of an easy handle, which must stay alive until it is removed.
    pub fn add(&self, easy: *mut CURL) {
        // SAFETY: Both handles are alive.
        let result = unsafe { curl_multi_add_handle(self.handle, easy) };
        assert_eq!(result, CURLM_OK, "libcurl adds an easy handle");
        self.update_watches();
    }

    /// Takes an easy handle out, whether its transfer is done or not.
    // NB: Neither this nor `add` reports the transfers that are done, as whoever calls them may be in the middle of
    //     handling one. They are reported the next time that libcurl runs.
    pub fn remove(&self, easy: *mut CURL) {
        // SAFETY: Both handles are alive.
        let result = unsafe { curl_multi_remove_handle(self.handle, easy) };
        assert_eq!(result, CURLM_OK, "libcurl removes an easy handle");
        self.update_watches();
    }

    /// Acts on what libcurl told its callbacks while something else called into it, such as unpausing a transfer.
    pub fn after_libcurl_ran(&self) {
        self.update_watches();
        self.report_done_transfers();
    }

    fn socket_action(&self, socket: curl_socket_t, event_bitmask: c_int) {
        let mut running_handles = 0;
        // SAFETY: The multi handle is alive, and `running_handles` is a place to write to.
        unsafe { curl_multi_socket_action(self.handle, socket, event_bitmask, &raw mut running_handles) };
        self.after_libcurl_ran();
    }

    fn update_watches(&self) {
        // NB: libcurl may close a socket and open another with the same number before it returns, so only the last
        //     thing it said about a socket still holds, and what it said then is about the socket as it is now.
        let updates = std::mem::take(&mut *self.callback_state.socket_updates.borrow_mut());
        for (index, &(socket, what)) in updates.iter().enumerate() {
            if updates[index + 1..]
                .iter()
                .any(|&(later_socket, _)| later_socket == socket)
            {
                continue;
            }
            if let Some(watch) = self.watches.borrow_mut().remove(&socket) {
                watch.abort();
            }
            let interest = match what {
                CURL_POLL_IN => Interest::READABLE,
                CURL_POLL_OUT => Interest::WRITABLE,
                CURL_POLL_INOUT => Interest::READABLE | Interest::WRITABLE,
                _ => continue,
            };
            // NB: The watch has a descriptor of its own for the socket, so that it is the watch that decides when what
            //     it watches goes away, whenever libcurl closes the socket.
            // SAFETY: libcurl asks for a socket to be watched while it has the socket open.
            let Ok(socket_to_watch) = unsafe { BorrowedFd::borrow_raw(socket) }.try_clone_to_owned() else {
                continue;
            };
            let watch = tokio::task::spawn_local(Self::watch(self.this.clone(), socket, socket_to_watch, interest));
            self.watches.borrow_mut().insert(socket, watch);
        }
    }

    async fn watch(multi: Weak<Multi>, socket: RawFd, socket_to_watch: OwnedFd, interest: Interest) {
        // SAFETY: The watch owns the descriptor that it registers.
        let Ok(watched_socket) = (unsafe { AsyncFd::register_with_interest(socket_to_watch, interest) }) else {
            return;
        };
        let mut poll_events = 0;
        if interest.is_readable() {
            poll_events |= libc::POLLIN;
        }
        if interest.is_writable() {
            poll_events |= libc::POLLOUT;
        }

        loop {
            let Ok(mut guard) = watched_socket.ready(interest).await else {
                return;
            };
            let ready = guard.ready();
            let mut event_bitmask = 0;
            if ready.is_readable() || ready.is_read_closed() {
                event_bitmask |= CURL_CSELECT_IN;
            }
            if ready.is_writable() || ready.is_write_closed() {
                event_bitmask |= CURL_CSELECT_OUT;
            }
            if ready.is_error() {
                event_bitmask |= CURL_CSELECT_ERR;
            }

            let Some(multi) = multi.upgrade() else {
                return;
            };
            // NB: If libcurl stops watching the socket in here, this task ends where it next waits.
            multi.socket_action(socket, event_bitmask);
            drop(multi);

            // NB: The runtime reports a socket once each time it becomes ready, but libcurl wants to hear of it for as
            //     long as it is ready, so only forget that it was once it no longer is.
            if is_still_ready(watched_socket.as_raw_fd(), poll_events) {
                drop(guard);
                tokio::task::yield_now().await;
            } else {
                guard.clear_ready();
            }
        }
    }

    fn report_done_transfers(&self) {
        let mut done = Vec::new();
        loop {
            let mut messages_in_queue = 0;
            // SAFETY: The multi handle is alive, and `messages_in_queue` is a place to write to.
            let message = unsafe { curl_multi_info_read(self.handle, &raw mut messages_in_queue) };
            if message.is_null() {
                break;
            }
            // SAFETY: libcurl returned a message, which stays valid until the next call into the multi handle. A
            //         message that says a transfer is done holds its result.
            unsafe {
                if (*message).msg == CURLMSG_DONE {
                    done.push(((*message).easy_handle, (*message).data.result));
                }
            }
        }

        if done.is_empty() {
            return;
        }
        let Some(on_done) = self.on_done.borrow().clone() else {
            return;
        };
        for (easy, result) in done {
            on_done(easy, result);
        }
    }
}

impl Drop for Multi {
    fn drop(&mut self) {
        if let Some(timer) = self.timer.borrow_mut().take() {
            timer.abort();
        }
        for (_, watch) in self.watches.borrow_mut().drain() {
            watch.abort();
        }
        // SAFETY: The handle is alive, and nothing uses it after this.
        unsafe { curl_multi_cleanup(self.handle) };
    }
}
