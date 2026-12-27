/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::event_loop_handle::{EventLoop, EventLoopHandle, EventLoopTask, current_thread};
use ak::time::{Duration, MonotonicTime};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::ThreadId;

// Stands in for LibCore's counter, as the unit tests of some crates don't link LibCore.
#[unsafe(no_mangle)]
extern "C" fn ladybird_core_process_next_unique_id() -> u64 {
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

struct DelayedTask {
    deadline: MonotonicTime,
    task: EventLoopTask,
}

#[derive(Default)]
struct ManuallyPumpedEventLoopState {
    tasks: VecDeque<EventLoopTask>,
    // In the order they were posted in.
    delayed_tasks: Vec<DelayedTask>,
}

// An event loop for tests, whose thread is the one that creates it and pumps it.
pub struct ManuallyPumpedEventLoop {
    state: Mutex<ManuallyPumpedEventLoopState>,
    task_posted: Condvar,
    thread: ThreadId,
}

impl ManuallyPumpedEventLoop {
    pub fn create() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::default(),
            task_posted: Condvar::new(),
            thread: current_thread().unwrap(),
        })
    }

    pub fn handle(self: &Arc<Self>) -> EventLoopHandle {
        EventLoopHandle::new(self.clone())
    }

    // Runs the tasks that are due, but none of those that they post. Returns how many it ran.
    pub fn pump(&self) -> usize {
        assert!(self.thread == std::thread::current().id());
        let due_tasks = self.take_due_tasks();
        let task_count = due_tasks.len();
        for task in due_tasks {
            task();
        }
        task_count
    }

    // As pump(), after waiting for a task to be due for up to the timeout if none is.
    pub fn pump_waiting_for_tasks(&self, timeout: Duration) -> usize {
        let deadline = MonotonicTime::now() + timeout;
        {
            let mut state = self.state.lock().unwrap();
            loop {
                let now = MonotonicTime::now();
                if !state.tasks.is_empty() || now >= deadline {
                    break;
                }
                let mut wake_time = deadline;
                for delayed_task in &state.delayed_tasks {
                    wake_time = wake_time.min(delayed_task.deadline);
                }
                if wake_time <= now {
                    break;
                }
                let wait = (wake_time - now).to_std_duration();
                state = self.task_posted.wait_timeout(state, wait).unwrap().0;
            }
        }
        self.pump()
    }

    // Pumps until the condition holds or the timeout passes, then checks once more. Returns whether it came to hold.
    pub fn pump_until(&self, mut condition: impl FnMut() -> bool, timeout: Duration) -> bool {
        let time_limit = TimeLimit::start_with_limit(timeout);
        while !time_limit.has_passed() {
            if condition() {
                return true;
            }
            self.pump();
        }
        condition()
    }

    fn take_due_tasks(&self) -> Vec<EventLoopTask> {
        let mut state = self.state.lock().unwrap();
        let mut due_tasks: Vec<EventLoopTask> = state.tasks.drain(..).collect();

        let now = MonotonicTime::now();
        let mut due_delayed_tasks = Vec::new();
        let mut index = 0;
        while index < state.delayed_tasks.len() {
            if state.delayed_tasks[index].deadline <= now {
                due_delayed_tasks.push(state.delayed_tasks.remove(index));
            } else {
                index = index.wrapping_add(1);
            }
        }
        due_delayed_tasks.sort_by_key(|delayed_task| delayed_task.deadline);
        due_tasks.extend(due_delayed_tasks.into_iter().map(|delayed_task| delayed_task.task));
        due_tasks
    }
}

impl EventLoop for ManuallyPumpedEventLoop {
    fn post(&self, task: EventLoopTask) -> bool {
        self.state.lock().unwrap().tasks.push_back(task);
        self.task_posted.notify_all();
        true
    }

    fn post_after(&self, delay: Duration, task: EventLoopTask) {
        self.state.lock().unwrap().delayed_tasks.push(DelayedTask {
            deadline: MonotonicTime::now() + delay,
            task,
        });
        self.task_posted.notify_all();
    }

    fn thread(&self) -> ThreadId {
        self.thread
    }
}

// How long the tests wait for a condition before they fail.
pub const TEST_TIME_LIMIT: Duration = Duration::from_seconds(10);

// Fails a test that has run past the time limit since it started.
pub struct TimeLimit {
    start_time: MonotonicTime,
    time_limit: Duration,
}

impl TimeLimit {
    pub fn start() -> Self {
        Self::start_with_limit(TEST_TIME_LIMIT)
    }

    pub fn start_with_limit(time_limit: Duration) -> Self {
        Self {
            start_time: MonotonicTime::now(),
            time_limit,
        }
    }

    pub fn has_passed(&self) -> bool {
        MonotonicTime::now() - self.start_time >= self.time_limit
    }
}
