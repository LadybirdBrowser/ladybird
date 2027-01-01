/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! One serial preparation queue per WebContent connection, serviced by a fixed pool.

use crate::crash_note::WorkForClient;
use crate::host::WebContentClientId;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle, Thread};
use std::time::{Duration, Instant};

enum Job<T> {
    Ordered {
        submitted_at: Instant,
        run: Box<dyn FnOnce() -> T + Send>,
    },
    Detached(Box<dyn FnOnce() + Send>),
}

struct WorkQueue<T> {
    jobs: VecDeque<Job<T>>,
    completed: VecDeque<Completed<T>>,
    scheduled: bool,
}

impl<T> Default for WorkQueue<T> {
    fn default() -> Self {
        Self {
            jobs: VecDeque::new(),
            completed: VecDeque::new(),
            scheduled: false,
        }
    }
}

pub struct Completed<T> {
    pub result: T,
    pub submitted_at: Instant,
    pub prepare_time: Duration,
}

struct PoolState<T> {
    queues: HashMap<WebContentClientId, WorkQueue<T>>,
    ready: VecDeque<WebContentClientId>,
    idle_workers: Vec<Thread>,
    stopping: bool,
}

struct Pool<T> {
    state: Mutex<PoolState<T>>,
}

pub struct ClientWorkQueues<T> {
    pool: Arc<Pool<T>>,
    threads: Vec<JoinHandle<()>>,
}

impl<T: Send + 'static> ClientWorkQueues<T> {
    pub fn new(
        thread_count: usize,
        wake_client: impl Fn(WebContentClientId) + Send + Sync + 'static,
        worker_started: extern "C" fn(),
    ) -> Self {
        Self::start(thread_count, move |pool| {
            worker_started();
            pool.work(
                &wake_client,
                Duration::from_secs(1),
                BUSY_MEMORY_RELEASE_INTERVAL,
                ak::release_unused_allocator_memory,
                park,
            );
        })
    }

    fn start(thread_count: usize, worker: impl Fn(&Pool<T>) + Send + Sync + 'static) -> Self {
        let pool = Arc::new(Pool {
            state: Mutex::new(PoolState {
                queues: HashMap::new(),
                ready: VecDeque::new(),
                idle_workers: Vec::with_capacity(thread_count),
                stopping: false,
            }),
        });
        let worker = Arc::new(worker);
        let threads = (0..thread_count)
            .map(|index| {
                let pool = pool.clone();
                let worker = worker.clone();
                thread::Builder::new()
                    .name(format!("client-work-{index}"))
                    .spawn(move || worker(&pool))
                    .expect("start a compositor client worker")
            })
            .collect();
        Self { pool, threads }
    }

    /// What any thread submits jobs of the client through.
    pub fn submitter(&self, client: WebContentClientId) -> impl Fn(Box<dyn FnOnce() -> T + Send>) + Send + use<T> {
        let pool = self.pool.clone();
        move |run| {
            let submitted_at = Instant::now();
            pool.enqueue(client, Job::Ordered { submitted_at, run });
        }
    }

    /// Runs in submission order for the client and delivers its own result.
    pub fn submit_detached(&self, client: WebContentClientId, job: impl FnOnce() + Send + 'static) {
        self.pool.enqueue(client, Job::Detached(Box::new(job)));
    }

    pub fn has_completed(&self, client: WebContentClientId) -> bool {
        self.pool
            .state
            .lock()
            .unwrap()
            .queues
            .get(&client)
            .is_some_and(|queue| !queue.completed.is_empty())
    }

    pub fn take_completed(&self, client: WebContentClientId) -> Option<Completed<T>> {
        self.pool
            .state
            .lock()
            .unwrap()
            .queues
            .get_mut(&client)?
            .completed
            .pop_front()
    }

    pub fn forget_client(&self, client: WebContentClientId) {
        let removed = {
            let mut state = self.pool.state.lock().unwrap();
            state.ready.retain(|&ready| ready != client);
            state.queues.remove(&client)
        };
        drop(removed);
    }
}

impl<T> Drop for ClientWorkQueues<T> {
    fn drop(&mut self) {
        let queues = {
            let mut state = self.pool.state.lock().unwrap();
            state.stopping = true;
            for worker in state.idle_workers.drain(..) {
                worker.unpark();
            }
            std::mem::take(&mut state.queues)
        };
        drop(queues);
        for thread in self.threads.drain(..) {
            thread.join().expect("compositor client worker terminated");
        }
    }
}

/// How often a worker that keeps getting jobs gives back the memory it allocated and the main thread freed. The
/// allocator keeps it for the worker until then, and a worker that prepares a display list for every frame is never
/// idle long enough to give it back otherwise.
const BUSY_MEMORY_RELEASE_INTERVAL: Duration = Duration::from_millis(100);

fn park(timeout: Option<Duration>) {
    match timeout {
        Some(timeout) => thread::park_timeout(timeout),
        None => thread::park(),
    }
}

impl<T> Pool<T> {
    fn enqueue(&self, client: WebContentClientId, job: Job<T>) {
        let mut state = self.state.lock().unwrap();
        let queue = state.queues.entry(client).or_default();
        queue.jobs.push_back(job);
        if !queue.scheduled {
            queue.scheduled = true;
            state.ready.push_back(client);
            if let Some(worker) = state.idle_workers.pop() {
                worker.unpark();
            }
        }
    }

    fn work(
        &self,
        wake_client: &dyn Fn(WebContentClientId),
        idle_delay: Duration,
        busy_interval: Duration,
        release_memory: impl Fn(),
        mut park: impl FnMut(Option<Duration>),
    ) {
        let worker = thread::current();
        let mut release_when_idle = false;
        let mut collected_at = Instant::now();
        loop {
            let (client, job) = {
                let mut state = self.state.lock().unwrap();
                let mut idle_since = None;
                loop {
                    if state.stopping {
                        return;
                    }
                    if let Some(client) = state.ready.pop_front() {
                        let job = state.queues.get_mut(&client).unwrap().jobs.pop_front().unwrap();
                        break (client, job);
                    }
                    let timeout = release_when_idle
                        .then(|| idle_delay.saturating_sub(idle_since.get_or_insert_with(Instant::now).elapsed()));
                    if timeout == Some(Duration::ZERO) {
                        drop(state);
                        release_memory();
                        release_when_idle = false;
                        collected_at = Instant::now();
                        state = self.state.lock().unwrap();
                        continue;
                    }
                    // A shared condition variable can fail a timed wait on macOS. Register under the queue lock so
                    // an enqueue after we unlock leaves a wakeup for this worker even if it hasn't parked yet.
                    state.idle_workers.push(worker.clone());
                    drop(state);
                    park(timeout);
                    state = self.state.lock().unwrap();
                    state.idle_workers.retain(|idle| idle.id() != worker.id());
                }
            };
            let work_for_client = WorkForClient::begin(client);
            let completion = match job {
                Job::Ordered { submitted_at, run } => {
                    let started_at = Instant::now();
                    let result = run();
                    Some(Completed {
                        result,
                        submitted_at,
                        prepare_time: started_at.elapsed(),
                    })
                }
                Job::Detached(run) => {
                    run();
                    None
                }
            };
            drop(work_for_client);
            release_when_idle = true;

            let wake = {
                let mut state = self.state.lock().unwrap();
                let Some(queue) = state.queues.get_mut(&client) else {
                    // Client IDs do not come back.
                    continue;
                };
                let wake = completion.is_some_and(|completed| {
                    let wake = queue.completed.is_empty();
                    queue.completed.push_back(completed);
                    wake
                });
                queue.scheduled = !queue.jobs.is_empty();
                if queue.scheduled {
                    state.ready.push_back(client);
                }
                wake
            };
            if wake {
                wake_client(client);
            }
            // NB: What this job made is freed after this, so the worker still gives memory back once it is idle.
            if collected_at.elapsed() >= busy_interval {
                release_memory();
                collected_at = Instant::now();
            }
        }
    }
}

#[cfg(test)]
mod tests;
