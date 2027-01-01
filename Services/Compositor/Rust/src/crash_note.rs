/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Tells the Browser which client the Compositor was working for when it crashed. Each thread knows the client that it
//! works for, and the thread that crashes writes that down in memory that the Browser shares. Where that is not certain,
//! it writes nothing.

use crate::host::WebContentClientId;
use libcore_rust::anonymous_buffer::{AnonymousBuffer, WritableSharedMemoryMapping};
use std::cell::Cell;
use std::marker::PhantomData;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};

thread_local! {
    static CLIENT_WORKED_FOR: Cell<Option<WebContentClientId>> = const { Cell::new(None) };
}

static NOTE: AtomicPtr<AtomicU64> = AtomicPtr::new(null_mut());

/// The work of this thread is for the client, or for nobody, until this is dropped.
///
/// Work on what belongs to one client can come up during the work for another, as when a page draws a frame of another
/// process, so whatever goes from one client's things to another's says whose work that is. A scroll step is nobody's, since
/// it can go on from one client's context into that of another.
#[must_use]
pub struct WorkForClient {
    client_before: Option<WebContentClientId>,
    _stays_on_thread: PhantomData<*const ()>,
}

impl WorkForClient {
    pub fn begin(client: WebContentClientId) -> Self {
        Self::replace(Some(client))
    }

    pub fn begin_for_nobody() -> Self {
        Self::replace(None)
    }

    fn replace(client: Option<WebContentClientId>) -> Self {
        Self {
            client_before: CLIENT_WORKED_FOR.replace(client),
            _stays_on_thread: PhantomData,
        }
    }
}

impl Drop for WorkForClient {
    fn drop(&mut self) {
        // Where a panic unwinds, as in debug builds, it gets here before the process aborts and the crash is noted.
        if !std::thread::panicking() {
            CLIENT_WORKED_FOR.set(self.client_before);
        }
    }
}

/// Takes the memory that the note goes to, which stays mapped for as long as the process lives.
pub fn set_note(buffer: &AnonymousBuffer) {
    let Ok(memory) = buffer.map_read_write() else {
        return;
    };
    if memory.len() < size_of::<AtomicU64>() {
        return;
    }
    let memory: &'static WritableSharedMemoryMapping = Box::leak(Box::new(memory));
    NOTE.store(memory.as_mut_ptr().cast(), Ordering::Release);
}

/// Called on the thread that crashes, from its signal handler, and where a panic may be the end of the process.
#[unsafe(no_mangle)]
pub extern "C" fn compositor_note_client_of_crash() {
    let note = NOTE.load(Ordering::Acquire);
    if note.is_null() {
        return;
    }
    // Zero stands for nobody, which the memory also starts out as.
    let client = CLIENT_WORKED_FOR.get().map_or(0, |client| client.0 + 1);
    // SAFETY: The memory is mapped for good, holds as much, and starts at a page boundary.
    unsafe { &*note }.store(client, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: WebContentClientId = WebContentClientId(0);
    const FRAME: WebContentClientId = WebContentClientId(1);

    fn client_worked_for() -> Option<WebContentClientId> {
        CLIENT_WORKED_FOR.get()
    }

    #[test]
    fn work_is_for_nobody_before_and_after_that_of_a_client() {
        assert_eq!(client_worked_for(), None);
        let work = WorkForClient::begin(PAGE);
        assert_eq!(client_worked_for(), Some(PAGE));
        drop(work);
        assert_eq!(client_worked_for(), None);
    }

    #[test]
    fn work_in_between_ends_where_it_began() {
        let _work_for_page = WorkForClient::begin(PAGE);
        let work_for_page_again = WorkForClient::begin(PAGE);
        let work_for_frame = WorkForClient::begin(FRAME);
        assert_eq!(client_worked_for(), Some(FRAME));
        let work_for_nobody = WorkForClient::begin_for_nobody();
        assert_eq!(client_worked_for(), None);
        drop(work_for_nobody);
        assert_eq!(client_worked_for(), Some(FRAME));
        drop(work_for_frame);
        assert_eq!(client_worked_for(), Some(PAGE));
        drop(work_for_page_again);
        assert_eq!(client_worked_for(), Some(PAGE));
    }

    #[cfg(panic = "unwind")]
    #[test]
    fn work_that_a_panic_ends_is_still_known() {
        let client = std::thread::spawn(|| {
            let result = std::panic::catch_unwind(|| {
                let _work = WorkForClient::begin(PAGE);
                panic!("the work fails");
            });
            assert!(result.is_err());
            client_worked_for()
        });
        assert_eq!(client.join().unwrap(), Some(PAGE));
    }

    #[test]
    fn threads_work_for_clients_of_their_own() {
        let _work = WorkForClient::begin(PAGE);
        std::thread::spawn(|| assert_eq!(client_worked_for(), None))
            .join()
            .unwrap();
    }

    #[test]
    fn a_crash_notes_whom_the_thread_worked_for() {
        let buffer = AnonymousBuffer::create(size_of::<u64>()).unwrap();
        set_note(&buffer);
        let mapping = buffer.map_read_write().unwrap();
        // SAFETY: The memory holds as much, and starts at a page boundary.
        let note = unsafe { &*mapping.as_mut_ptr().cast::<AtomicU64>() };

        compositor_note_client_of_crash();
        assert_eq!(note.load(Ordering::Acquire), 0);

        let _work = WorkForClient::begin(FRAME);
        compositor_note_client_of_crash();
        assert_eq!(note.load(Ordering::Acquire), FRAME.0 + 1);

        let _work = WorkForClient::begin_for_nobody();
        compositor_note_client_of_crash();
        assert_eq!(note.load(Ordering::Acquire), 0);
    }
}
