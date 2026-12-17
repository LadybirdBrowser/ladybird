/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The threads style and layout passes run on besides the calling thread. The owner of every document's render state
//! holds one pool for the process and hands it to each document's style engine, so the documents of a process share
//! these threads, and the heaps those threads warm.

use std::sync::{Arc, Mutex, OnceLock, PoisonError};

/// The most threads a pass runs on, however many are asked for.
pub(crate) const MAX_THREAD_COUNT: usize = 16;

/// The most threads a pass runs on where none are asked for. Beyond this many, passes over
/// a thousand elements take no less time, while each thread more faults in pages of its own and
/// keeps a stack and an allocator heap.
const DEFAULT_MAX_THREAD_COUNT: usize = 8;

/// How many threads a pass runs on where none are asked for: three of every four logical
/// processors, leaving the others to the main thread and the rest of the process, and at least one.
pub(crate) fn default_thread_count() -> usize {
    // NB: Each pass asks, and the answer takes system calls and reading files of the control groups.
    static THREAD_COUNT: OnceLock<usize> = OnceLock::new();
    *THREAD_COUNT.get_or_init(|| {
        std::thread::available_parallelism().map_or(1, |count| (count.get() * 3 / 4).clamp(1, DEFAULT_MAX_THREAD_COUNT))
    })
}

/// The pool of threads style and layout passes run on besides the calling thread.
pub(crate) enum StyleLayoutPool {
    /// The threads of the process, started once a pass first asks for them, so that small processes (such as hidden
    /// iframes) do not pay for worker stacks and per-thread allocator heaps. How many there are never changes after
    /// that. There are none where a pass runs on the calling thread alone.
    OfProcess(OnceLock<Option<Arc<rayon::ThreadPool>>>),
    /// The threads of an engine no render state holds, such as a test's, started once a pass first asks for them.
    OfEngine(Mutex<EnginePool>),
}

pub(crate) enum EnginePool {
    Unstarted,
    Running(Arc<rayon::ThreadPool>),
    Failed,
}

impl StyleLayoutPool {
    /// The threads of the process, which the first pass to ask for them starts: as many as `LIBWEB_STYLE_THREADS` asks
    /// for, or the default number for the machine where it names no number of them.
    pub(crate) fn of_process() -> Self {
        Self::OfProcess(OnceLock::new())
    }

    /// The threads of an engine, which the first pass to ask for them starts.
    pub(crate) fn of_engine() -> Self {
        Self::OfEngine(Mutex::new(EnginePool::Unstarted))
    }

    /// A pass runs on the calling thread alone if it asks for one thread or the pool couldn't start.
    /// The threads of the process stay as they are, however many a pass asks for.
    pub(crate) fn for_threads(&self, threads: u32) -> Option<Arc<rayon::ThreadPool>> {
        self.for_threads_with(threads, rayon::ThreadPoolBuilder::build)
    }

    pub(crate) fn for_threads_with(
        &self,
        threads: u32,
        build: impl FnOnce(rayon::ThreadPoolBuilder) -> Result<rayon::ThreadPool, rayon::ThreadPoolBuildError>,
    ) -> Option<Arc<rayon::ThreadPool>> {
        let workers = workers_for_threads(threads)?;
        let start_threads = |workers| {
            build(thread_pool_builder(workers))
                .inspect_err(|error| {
                    ak::warnln!("Couldn't start the style and layout thread pool: {error}. Using the calling thread.");
                })
                .ok()
                .map(Arc::new)
        };
        match self {
            Self::OfProcess(pool) => pool
                .get_or_init(|| workers_for_threads(threads_from_environment()).and_then(start_threads))
                .clone(),
            Self::OfEngine(pool) => {
                let mut state = pool.lock().unwrap_or_else(PoisonError::into_inner);
                match &*state {
                    EnginePool::Failed => return None,
                    EnginePool::Running(pool) if pool.current_num_threads() == workers => return Some(pool.clone()),
                    EnginePool::Unstarted | EnginePool::Running(_) => {}
                }
                let started = start_threads(workers);
                *state = started.clone().map_or(EnginePool::Failed, EnginePool::Running);
                started
            }
        }
    }

    /// The threads of the pool, whatever their number, where they have started.
    pub(crate) fn started(&self) -> Option<Arc<rayon::ThreadPool>> {
        match self {
            Self::OfProcess(pool) => pool.get().cloned().flatten(),
            Self::OfEngine(pool) => match &*pool.lock().unwrap_or_else(PoisonError::into_inner) {
                EnginePool::Running(pool) => Some(pool.clone()),
                EnginePool::Unstarted | EnginePool::Failed => None,
            },
        }
    }
}

/// How many threads `LIBWEB_STYLE_THREADS` asks passes to run on, or 0 where it names no number of them.
pub(crate) fn threads_from_environment() -> u32 {
    std::env::var("LIBWEB_STYLE_THREADS")
        .ok()
        .and_then(|threads| threads.parse().ok())
        .unwrap_or(0)
}

/// How many threads a pass on `threads` threads runs on besides the calling thread, which is one of them: on the default
/// number for the machine for none.
fn workers_for_threads(threads: u32) -> Option<usize> {
    let threads = match threads {
        0 => default_thread_count(),
        threads => (threads as usize).min(MAX_THREAD_COUNT),
    };
    let workers = threads.saturating_sub(1);
    (workers > 0).then_some(workers)
}

fn thread_pool_builder(workers: usize) -> rayon::ThreadPoolBuilder {
    rayon::ThreadPoolBuilder::new()
        .num_threads(workers)
        .stack_size(crate::stage_thread::STAGE_THREAD_STACK_SIZE)
        .thread_name(|index| format!("StyleLayout {index}"))
        .start_handler(|_| crate::stage_thread::run_thread_setup())
}
