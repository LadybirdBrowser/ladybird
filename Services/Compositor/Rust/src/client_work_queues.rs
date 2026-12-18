/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! One serial preparation queue per WebContent connection, serviced by a fixed pool.

use crate::host::WebContentClientId;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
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
    stopping: bool,
}

struct Pool<T> {
    state: Mutex<PoolState<T>>,
    work_available: Condvar,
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
        let pool = Arc::new(Pool {
            state: Mutex::new(PoolState {
                queues: HashMap::new(),
                ready: VecDeque::new(),
                stopping: false,
            }),
            work_available: Condvar::new(),
        });
        let wake_client = Arc::new(wake_client);
        let threads = (0..thread_count)
            .map(|index| {
                let pool = pool.clone();
                let wake_client = wake_client.clone();
                thread::Builder::new()
                    .name(format!("client-work-{index}"))
                    .spawn(move || {
                        worker_started();
                        pool.work(&*wake_client);
                    })
                    .expect("start a compositor client worker")
            })
            .collect();
        Self { pool, threads }
    }

    pub fn submit(&self, client: WebContentClientId, job: impl FnOnce() -> T + Send + 'static) {
        self.enqueue(
            client,
            Job::Ordered {
                submitted_at: Instant::now(),
                run: Box::new(job),
            },
        );
    }

    /// Runs in submission order for the client and delivers its own result.
    pub fn submit_detached(&self, client: WebContentClientId, job: impl FnOnce() + Send + 'static) {
        self.enqueue(client, Job::Detached(Box::new(job)));
    }

    fn enqueue(&self, client: WebContentClientId, job: Job<T>) {
        let mut state = self.pool.state.lock().unwrap();
        let queue = state.queues.entry(client).or_default();
        queue.jobs.push_back(job);
        if !queue.scheduled {
            queue.scheduled = true;
            state.ready.push_back(client);
            self.pool.work_available.notify_one();
        }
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
            self.pool.work_available.notify_all();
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

impl<T> Pool<T> {
    fn work(&self, wake_client: &dyn Fn(WebContentClientId)) {
        let mut collected_since_last_job = true;
        let mut collected_at = Instant::now();
        loop {
            let (client, job) = {
                let mut state = self.state.lock().unwrap();
                loop {
                    if state.stopping {
                        return;
                    }
                    if let Some(client) = state.ready.pop_front() {
                        let job = state.queues.get_mut(&client).unwrap().jobs.pop_front().unwrap();
                        break (client, job);
                    }
                    if collected_since_last_job {
                        state = self.work_available.wait(state).unwrap();
                    } else {
                        let (after_wait, timeout) =
                            self.work_available.wait_timeout(state, Duration::from_secs(1)).unwrap();
                        state = after_wait;
                        if timeout.timed_out() && state.ready.is_empty() {
                            // The main thread frees what a worker allocated after committing it.
                            drop(state);
                            ak::release_unused_allocator_memory();
                            collected_since_last_job = true;
                            collected_at = Instant::now();
                            state = self.state.lock().unwrap();
                        }
                    }
                }
            };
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
            collected_since_last_job = false;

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
            if collected_at.elapsed() >= BUSY_MEMORY_RELEASE_INTERVAL {
                ak::release_unused_allocator_memory();
                collected_at = Instant::now();
            }
        }
    }
}
