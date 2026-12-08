/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

const THREAD_COUNT: usize = 4;
const THREAD_STACK_SIZE: usize = 8 * 1024 * 1024;

type Work = Box<dyn FnOnce() + Send>;

struct Pool {
    work_queue: VecDeque<Work>,
    threads: Vec<JoinHandle<()>>,
}

static POOL: Mutex<Pool> = Mutex::new(Pool {
    work_queue: VecDeque::new(),
    threads: Vec::new(),
});
static CONDITION: Condvar = Condvar::new();

fn worker_thread_func() {
    loop {
        let work = {
            let mut pool = POOL.lock().unwrap();
            loop {
                if let Some(work) = pool.work_queue.pop_front() {
                    break work;
                }
                pool = CONDITION.wait(pool).unwrap();
            }
        };
        work();
    }
}

// Bounds the work that one submitter has queued or running at once.
pub struct WorkLimit {
    pending_work_count: Arc<AtomicUsize>,
    maximum_pending_work_count: usize,
}

impl WorkLimit {
    pub fn new(maximum_pending_work_count: usize) -> Self {
        Self {
            pending_work_count: Arc::new(AtomicUsize::new(0)),
            maximum_pending_work_count,
        }
    }

    // Refuses the work if the limit is reached, or if no worker thread could be started.
    pub fn submit(&self, work: Work) -> bool {
        let maximum = self.maximum_pending_work_count;
        let reserved = self
            .pending_work_count
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                count.checked_add(1).filter(|count| *count <= maximum)
            });
        if reserved.is_err() {
            return false;
        }
        let pending_work = PendingWork(self.pending_work_count.clone());
        submit(Box::new(move || {
            work();
            drop(pending_work);
        }))
        .is_ok()
    }
}

// One piece of work that counts against its limit until it has run or was dropped unrun.
struct PendingWork(Arc<AtomicUsize>);

impl Drop for PendingWork {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

// Fails only if no worker thread could be started.
fn submit(work: Work) -> std::io::Result<()> {
    let mut pool = POOL.lock().unwrap();
    while pool.threads.len() < THREAD_COUNT {
        let thread = std::thread::Builder::new()
            .name(format!("Pool/{}", pool.threads.len()))
            .stack_size(THREAD_STACK_SIZE)
            .spawn(worker_thread_func);
        match thread {
            Ok(thread) => pool.threads.push(thread),
            Err(error) if pool.threads.is_empty() => return Err(error),
            Err(_) => break,
        }
    }
    pool.work_queue.push_back(work);
    CONDITION.notify_one();
    Ok(())
}

#[cfg(test)]
mod tests;
