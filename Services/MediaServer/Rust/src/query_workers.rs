/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::collections::VecDeque;
use std::sync::{Arc, LazyLock, Mutex};

const MAXIMUM_WORKER_COUNT: usize = 4;

pub type Query = Box<dyn FnOnce() + Send>;
pub type IsWanted = Box<dyn Fn() -> bool + Send>;
type Worker = Box<dyn FnOnce() + Send>;
type SpawnWorker = Box<dyn Fn(Worker) -> std::io::Result<()> + Send + Sync>;

struct QueuedQuery {
    is_wanted: IsWanted,
    query: Query,
}

struct State {
    queued_queries: VecDeque<QueuedQuery>,
    worker_count: usize,
}

// For queries that can block for any length of time, which must not hold up the thread pool.
pub struct QueryWorkers {
    state: Mutex<State>,
    maximum_worker_count: usize,
    spawn_worker: SpawnWorker,
}

static QUERY_WORKERS: LazyLock<Arc<QueryWorkers>> =
    LazyLock::new(|| QueryWorkers::new(MAXIMUM_WORKER_COUNT, Box::new(spawn_worker_thread)));

pub fn query_workers() -> &'static Arc<QueryWorkers> {
    &QUERY_WORKERS
}

fn spawn_worker_thread(worker: Worker) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("MediaQuery".to_owned())
        .spawn(worker)
        .map(drop)
}

impl QueryWorkers {
    fn new(maximum_worker_count: usize, spawn_worker: SpawnWorker) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State {
                queued_queries: VecDeque::new(),
                worker_count: 0,
            }),
            maximum_worker_count,
            spawn_worker,
        })
    }

    // Gives the query back only if no worker is running and none could be started.
    pub fn submit(self: &Arc<Self>, is_wanted: IsWanted, query: Query) -> Result<(), Query> {
        let mut state = self.state.lock().unwrap();
        if state.worker_count < self.maximum_worker_count {
            let workers = self.clone();
            match (self.spawn_worker)(Box::new(move || workers.run_worker())) {
                Ok(()) => state.worker_count = state.worker_count.saturating_add(1),
                Err(_) if state.worker_count == 0 => return Err(query),
                Err(_) => {}
            }
        }
        state.queued_queries.push_back(QueuedQuery { is_wanted, query });
        Ok(())
    }

    fn run_worker(&self) {
        loop {
            let queued_query = {
                let mut state = self.state.lock().unwrap();
                let Some(queued_query) = state.queued_queries.pop_front() else {
                    state.worker_count = state.worker_count.saturating_sub(1);
                    return;
                };
                queued_query
            };
            if (queued_query.is_wanted)() {
                (queued_query.query)();
            }
        }
    }
}

#[cfg(test)]
mod tests;
