/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Which functions the latest runs of scripts called early on, so that a script that loads again has them compiled off
//! the main thread, before they are called. Like the JIT hints, this outlives the scripts, is found by the partition and
//! the content of a script (see `jit_hints::script_key()`), and is never written to disk.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use ak::thread_qos::ThreadQoS;

use crate::jit_compile_pool::{CompilePool, Task};
use crate::parser::FunctionRow;

/// How many scripts have their latest run remembered.
const MAX_RUNS: usize = 64;

/// How many functions of a script can be remembered, the first ones in its source, which takes 8 KiB at most.
const MAX_FUNCTIONS: usize = 1 << 16;

/// How many functions of a run are remembered, the first ones that it called. This bounds the work that is done ahead
/// for a page that was used for long, most of whose functions the next page may not need any time soon.
const MAX_CALLED_FUNCTIONS: u32 = 4096;

/// The functions that one run of a script called first, as one bit for each function of its source.
pub(crate) struct CalledFunctions {
    bits: Box<[AtomicU64]>,
    count: AtomicU32,
}

impl CalledFunctions {
    pub(crate) fn of_script_with(function_count: usize) -> Self {
        let words = function_count.min(MAX_FUNCTIONS).div_ceil(u64::BITS as usize);
        Self {
            bits: (0..words).map(|_| AtomicU64::new(0)).collect(),
            count: AtomicU32::new(0),
        }
    }

    /// Notes a call of the function `row` in this run of the script with the key `script_key`. The run is remembered from
    /// its first call on, so a program that never runs leaves the run before it in place.
    pub(crate) fn note_call(self: &Arc<Self>, script_key: u64, row: FunctionRow) {
        if self.count.load(Ordering::Relaxed) >= MAX_CALLED_FUNCTIONS {
            return;
        }
        let Some(word) = self.bits.get((row.0 / u64::BITS) as usize) else {
            return;
        };
        let bit = 1 << (row.0 % u64::BITS);
        if word.fetch_or(bit, Ordering::Relaxed) & bit == 0 && self.count.fetch_add(1, Ordering::Relaxed) == 0 {
            remember_run(script_key, self);
        }
    }

    pub(crate) fn contains(&self, row: FunctionRow) -> bool {
        self.bits
            .get((row.0 / u64::BITS) as usize)
            .is_some_and(|word| word.load(Ordering::Relaxed) & (1 << (row.0 % u64::BITS)) != 0)
    }
}

/// How long the thread that compiles ahead waits for another task before it drops the code that nothing called, which is
/// how long functions that ran keep their bytecode without running again.
const IDLE_DELAY: Duration = Duration::from_secs(20);

/// Runs `task` on the thread that compiles functions ahead of their calls. Neither the start of a script nor the JIT
/// waits for that thread, and nothing needs the task to run.
pub(crate) fn run_ahead(task: Task) {
    static POOL: OnceLock<Arc<CompilePool>> = OnceLock::new();
    POOL.get_or_init(|| {
        CompilePool::new(1, "LibJS Ahead", ThreadQoS::Default, IDLE_DELAY, || {
            crate::compile::drop_uncalled_code();
            ak::release_idle_thread_memory();
            ak::release_unused_allocator_memory();
        })
    })
    .run_unowned_if_possible(task);
}

/// The latest run of each script, by the key of the script. The script that started to run the longest time ago comes
/// first.
static LATEST_RUNS: Mutex<VecDeque<(u64, Arc<CalledFunctions>)>> = Mutex::new(VecDeque::new());

fn latest_runs() -> MutexGuard<'static, VecDeque<(u64, Arc<CalledFunctions>)>> {
    LATEST_RUNS.lock().expect("nothing panics with the latest runs")
}

/// The latest run of the script with the key `script_key`, if it is remembered.
pub(crate) fn latest_run(script_key: u64) -> Option<Arc<CalledFunctions>> {
    let runs = latest_runs();
    let (_, run) = runs.iter().find(|(key, _)| *key == script_key)?;
    Some(run.clone())
}

/// Remembers `run` as the latest run of the script with the key `script_key`.
fn remember_run(script_key: u64, run: &Arc<CalledFunctions>) {
    let mut runs = latest_runs();
    if let Some(index) = runs.iter().position(|(key, _)| *key == script_key) {
        runs.remove(index);
    } else if runs.len() == MAX_RUNS {
        runs.pop_front();
    }
    runs.push_back((script_key, run.clone()));
}

/// Forgets the latest run of every script.
pub(crate) fn clear() {
    latest_runs().clear();
}
