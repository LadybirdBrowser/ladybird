/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Work for the thread pool of the process, whose result comes back to the thread that asked for it.

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::mem::ManuallyDrop;

use libcore_rust::core_event_loop::CoreEventLoop;

type Completion = Box<dyn FnOnce(Box<dyn Any>)>;

/// What waits for work on the thread that asked for it. It stays on that thread, as it may hold roots of cells, and the
/// thread of the pool only knows its ID.
#[derive(Default)]
struct Completions {
    last_id: u64,
    waiting: HashMap<u64, Completion>,
}

thread_local! {
    // NB: Never destroyed, as the heap can be gone when the thread exits. An agent that goes away discards them before.
    static COMPLETIONS: ManuallyDrop<RefCell<Completions>> = ManuallyDrop::default();
}

/// Runs `work` on the thread pool and passes its result to `on_complete` on the event loop of this thread, unless that
/// event loop or the agent of this thread has gone away by then.
pub fn run_on_thread_pool<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
    on_complete: impl FnOnce(T) + 'static,
) {
    let id = COMPLETIONS.with(|completions| {
        let mut completions = completions.borrow_mut();
        completions.last_id += 1;
        let id = completions.last_id;
        completions.waiting.insert(
            id,
            Box::new(|result| on_complete(*result.downcast().expect("the result is that of the work"))),
        );
        id
    });
    let event_loop = CoreEventLoop::current();
    libcore_rust::thread_pool::submit(move || {
        libgc_api::forbid_heap_access_on_this_thread();
        let result = work();
        event_loop.deferred_invoke(move || {
            let completion = COMPLETIONS.with(|completions| completions.borrow_mut().waiting.remove(&id));
            if let Some(completion) = completion {
                completion(Box::new(result));
            }
        });
    });
}

/// Forgets what still waits for work on this thread. An agent that goes away does this, so that nothing keeps a root
/// into its heap, and work that finishes later finds nothing to run.
pub fn discard_completions() {
    // NB: Dropping the roots calls into C++, so nothing is borrowed meanwhile.
    let waiting = COMPLETIONS.with(|completions| std::mem::take(&mut completions.borrow_mut().waiting));
    drop(waiting);
}
