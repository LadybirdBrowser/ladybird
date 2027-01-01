/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::time::{Duration, MonotonicTime};
use std::cell::Cell;
use std::mem::ManuallyDrop;
use std::rc::Rc;
use std::sync::{Arc, Mutex, Weak};
use std::thread::ThreadId;

pub type EventLoopTask = Box<dyn FnOnce() + Send>;

// An event loop runs every task on its one thread, and runs the tasks that were posted to it in the order they were
// posted in. A task posted with a delay runs once the delay has passed, after the tasks that were due before it.
pub trait EventLoop: Send + Sync {
    // Returns false if the loop is gone and will never run the task.
    fn post(&self, task: EventLoopTask) -> bool;
    fn post_after(&self, delay: Duration, task: EventLoopTask);
    fn thread(&self) -> ThreadId;
}

// Having a drop makes try_with() fail once the thread-local is destroyed, rather than make it again.
struct CurrentThread(Cell<Option<ThreadId>>);
impl Drop for CurrentThread {
    fn drop(&mut self) {}
}
thread_local! {
    static CURRENT_THREAD: CurrentThread = const { CurrentThread(Cell::new(None)) };
}

pub(crate) fn current_thread() -> Option<ThreadId> {
    CURRENT_THREAD
        .try_with(|current_thread| {
            let thread = current_thread.0.get().unwrap_or_else(|| std::thread::current().id());
            current_thread.0.set(Some(thread));
            thread
        })
        .ok()
}

// Unlike current_thread(), never calls thread::current(), which panics during thread teardown.
fn current_thread_if_known() -> Option<ThreadId> {
    CURRENT_THREAD
        .try_with(|current_thread| current_thread.0.get())
        .ok()
        .flatten()
}

pub(crate) fn rust_thread_locals_are_destroyed() -> bool {
    CURRENT_THREAD.try_with(|_| ()).is_err()
}

// A value that only the thread it is bound to reaches. Another thread that drops it, or the thread it is bound to once
// its Rust thread-locals are gone, leaks the value instead.
pub struct ThreadBound<T> {
    value: ManuallyDrop<T>,
    thread: ThreadId,
}

// SAFETY: The value is only reached, and only dropped, on the thread it is bound to, which get() and drop() check.
unsafe impl<T> Send for ThreadBound<T> {}
// SAFETY: As above.
unsafe impl<T> Sync for ThreadBound<T> {}

impl<T> ThreadBound<T> {
    pub fn new(value: T) -> Self {
        Self {
            value: ManuallyDrop::new(value),
            thread: current_thread().unwrap(),
        }
    }

    pub fn new_for(value: T, thread: ThreadId) -> Self
    where
        T: Send,
    {
        Self {
            value: ManuallyDrop::new(value),
            thread,
        }
    }

    pub fn get(&self) -> &T {
        assert!(current_thread() == Some(self.thread));
        &self.value
    }

    pub fn into_inner(self) -> T {
        assert!(current_thread() == Some(self.thread));
        let mut this = ManuallyDrop::new(self);
        // SAFETY: The value is taken once, and this is not dropped afterwards.
        unsafe { ManuallyDrop::take(&mut this.value) }
    }
}

impl<T> Drop for ThreadBound<T> {
    fn drop(&mut self) {
        if current_thread_if_known() != Some(self.thread) {
            return;
        }
        // SAFETY: The value is dropped once, here, on the thread it is bound to.
        unsafe { ManuallyDrop::drop(&mut self.value) };
    }
}

#[derive(Clone)]
pub struct EventLoopHandle {
    event_loop: Arc<dyn EventLoop>,
}

impl EventLoopHandle {
    pub fn new(event_loop: Arc<dyn EventLoop>) -> Self {
        Self { event_loop }
    }

    pub fn post(&self, task: EventLoopTask) -> bool {
        self.event_loop.post(task)
    }

    pub fn deferred_invoke(&self, invokee: impl FnOnce() + Send + 'static) -> bool {
        self.post(Box::new(invokee))
    }

    pub fn post_after(&self, delay: Duration, task: EventLoopTask) {
        self.event_loop.post_after(delay, task);
    }

    // Posts an invokee that need not be Send to the queue that deferred_invoke() posts to. It must be called on the
    // thread of the loop. If the loop lets go of the invokee without running it, the invokee is dropped when that
    // happens on the thread of the loop. Otherwise, it is leaked.
    pub fn deferred_invoke_local(&self, invokee: impl FnOnce() + 'static) {
        assert!(self.is_current());
        let invokee = ThreadBound::new(invokee);
        self.deferred_invoke(move || (invokee.into_inner())());
    }

    pub fn is_same_event_loop(&self, other: &EventLoopHandle) -> bool {
        std::ptr::addr_eq(Arc::as_ptr(&self.event_loop), Arc::as_ptr(&other.event_loop))
    }

    pub fn thread(&self) -> ThreadId {
        self.event_loop.thread()
    }

    pub fn is_current(&self) -> bool {
        self.thread() == std::thread::current().id()
    }
}

// A weak reference to a value that lives on the thread of an event loop. Any thread may hold it and post through it.
// Only the thread of the loop reaches the value.
pub struct LoopBoundWeak<T> {
    event_loop: EventLoopHandle,
    target: Arc<ThreadBound<std::rc::Weak<T>>>,
}

impl<T> Clone for LoopBoundWeak<T> {
    fn clone(&self) -> Self {
        Self {
            event_loop: self.event_loop.clone(),
            target: self.target.clone(),
        }
    }
}

impl<T: 'static> LoopBoundWeak<T> {
    pub fn new(event_loop: EventLoopHandle, target: std::rc::Weak<T>) -> Self {
        assert!(event_loop.is_current());
        Self {
            event_loop,
            target: Arc::new(ThreadBound::new(target)),
        }
    }

    pub fn upgrade(&self) -> Option<Rc<T>> {
        self.target.get().upgrade()
    }

    // Runs the task on the loop with the value, unless the value is gone by then.
    pub fn post(&self, task: impl FnOnce(Rc<T>) + Send + 'static) {
        let target = self.target.clone();
        self.event_loop.deferred_invoke(move || {
            if let Some(target) = target.get().upgrade() {
                task(target);
            }
        });
    }
}

// The longest delay that a timer posts an event with. The loop keeps an event until it comes, even if the timer is gone
// by then, so a timer with a later deadline posts another event each time one comes.
const LONGEST_EVENT_DELAY: Duration = Duration::from_seconds(60);

struct TimerState {
    active: bool,
    interval: Duration,
    // When the timer times out, if it is active.
    deadline: MonotonicTime,
    // The number of the last event that was posted, and when it comes if it is still to come. One that comes before the
    // deadline of a timer that was restarted posts the next, so that restarting a timer over and over posts no events.
    last_event: u64,
    pending_event_time: Option<MonotonicTime>,
}

struct TimerShared {
    event_loop: EventLoopHandle,
    single_shot: bool,
    on_timeout: Box<dyn Fn() + Send + Sync>,
    state: Mutex<TimerState>,
}

// Calls its handler on the event loop's thread. The timer may be started and stopped from any thread, and stops when
// it is dropped.
pub struct Timer {
    shared: Arc<TimerShared>,
}

impl Timer {
    pub fn create_repeating(
        event_loop: EventLoopHandle,
        interval: Duration,
        timeout_handler: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self::create(event_loop, interval, false, Box::new(timeout_handler))
    }

    pub fn create_single_shot(
        event_loop: EventLoopHandle,
        interval: Duration,
        timeout_handler: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self::create(event_loop, interval, true, Box::new(timeout_handler))
    }

    fn create(
        event_loop: EventLoopHandle,
        interval: Duration,
        single_shot: bool,
        on_timeout: Box<dyn Fn() + Send + Sync>,
    ) -> Self {
        Self {
            shared: Arc::new(TimerShared {
                event_loop,
                single_shot,
                on_timeout,
                state: Mutex::new(TimerState {
                    active: false,
                    interval,
                    deadline: MonotonicTime::now(),
                    last_event: 0,
                    pending_event_time: None,
                }),
            }),
        }
    }

    pub fn start(&self) {
        let mut state = self.shared.state.lock().unwrap();
        let interval = state.interval;
        TimerShared::start_while_locked(&self.shared, &mut state, interval);
    }

    pub fn start_with_interval(&self, interval: Duration) {
        let mut state = self.shared.state.lock().unwrap();
        TimerShared::start_while_locked(&self.shared, &mut state, interval);
    }

    pub fn restart(&self) {
        let mut state = self.shared.state.lock().unwrap();
        let interval = state.interval;
        TimerShared::restart_while_locked(&self.shared, &mut state, interval);
    }

    pub fn restart_with_interval(&self, interval: Duration) {
        let mut state = self.shared.state.lock().unwrap();
        TimerShared::restart_while_locked(&self.shared, &mut state, interval);
    }

    pub fn is_active(&self) -> bool {
        self.shared.state.lock().unwrap().active
    }

    pub fn stop(&self) {
        self.shared.state.lock().unwrap().active = false;
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        self.stop();
    }
}

impl TimerShared {
    fn start_while_locked(shared: &Arc<Self>, state: &mut TimerState, interval: Duration) {
        if !state.active {
            Self::restart_while_locked(shared, state, interval);
        }
    }

    fn restart_while_locked(shared: &Arc<Self>, state: &mut TimerState, interval: Duration) {
        state.active = true;
        state.interval = interval;
        state.deadline = MonotonicTime::now() + interval;
        Self::post_event_while_locked(shared, state, interval);
    }

    fn post_event_while_locked(shared: &Arc<Self>, state: &mut TimerState, delay: Duration) {
        if state.pending_event_time.is_some_and(|time| time <= state.deadline) {
            return;
        }
        let delay = delay.min(LONGEST_EVENT_DELAY);
        state.pending_event_time = Some(MonotonicTime::now() + delay);
        state.last_event = state.last_event.wrapping_add(1);
        let event = state.last_event;
        let weak_shared = Arc::downgrade(shared);
        shared
            .event_loop
            .post_after(delay, Box::new(move || Self::timer_event(&weak_shared, event)));
    }

    fn timer_event(weak_shared: &Weak<Self>, event: u64) {
        let Some(shared) = weak_shared.upgrade() else {
            return;
        };
        {
            let mut state = shared.state.lock().unwrap();
            if state.last_event != event {
                return;
            }
            state.pending_event_time = None;
            if !state.active {
                return;
            }
            let now = MonotonicTime::now();
            if now < state.deadline {
                let delay = state.deadline - now;
                Self::post_event_while_locked(&shared, &mut state, delay);
                return;
            }
            state.active = false;
            if !shared.single_shot {
                let interval = state.interval;
                Self::restart_while_locked(&shared, &mut state, interval);
            }
        }

        (shared.on_timeout)();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{ManuallyPumpedEventLoop, TEST_TIME_LIMIT};
    use std::cell::{Cell, RefCell};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    fn record(log: &Arc<Mutex<Vec<u32>>>, value: u32) -> impl FnOnce() + Send + 'static {
        let log = log.clone();
        move || log.lock().unwrap().push(value)
    }

    #[test]
    fn tasks_run_in_the_order_they_were_posted_in() {
        let event_loop = ManuallyPumpedEventLoop::create();
        let handle = event_loop.handle();
        let log = Arc::new(Mutex::new(Vec::new()));

        handle.deferred_invoke(record(&log, 1));
        handle.post(Box::new(record(&log, 2)));
        std::thread::scope(|scope| {
            scope.spawn(|| handle.deferred_invoke(record(&log, 3)));
        });
        assert!(log.lock().unwrap().is_empty());
        assert_eq!(event_loop.pump(), 3);
        assert_eq!(*log.lock().unwrap(), [1, 2, 3]);
        assert_eq!(event_loop.pump(), 0);
    }

    #[test]
    fn tasks_posted_by_a_task_wait_for_the_next_pump() {
        let event_loop = ManuallyPumpedEventLoop::create();
        let handle = event_loop.handle();
        let log = Arc::new(Mutex::new(Vec::new()));

        let inner_handle = handle.clone();
        let inner_log = log.clone();
        handle.deferred_invoke(move || {
            inner_log.lock().unwrap().push(1);
            inner_handle.deferred_invoke(record(&inner_log, 2));
        });
        assert_eq!(event_loop.pump(), 1);
        assert_eq!(*log.lock().unwrap(), [1]);
        assert_eq!(event_loop.pump(), 1);
        assert_eq!(*log.lock().unwrap(), [1, 2]);
    }

    #[test]
    fn delayed_tasks_run_once_they_are_due() {
        let event_loop = ManuallyPumpedEventLoop::create();
        let handle = event_loop.handle();
        let log = Arc::new(Mutex::new(Vec::new()));

        handle.post_after(Duration::from_seconds(3600), Box::new(record(&log, 1)));
        handle.post_after(Duration::from_milliseconds(20), Box::new(record(&log, 2)));
        handle.post_after(Duration::zero(), Box::new(record(&log, 3)));
        assert_eq!(event_loop.pump(), 1);
        assert_eq!(*log.lock().unwrap(), [3]);
        assert_eq!(event_loop.pump_waiting_for_tasks(Duration::from_seconds(10)), 1);
        assert_eq!(*log.lock().unwrap(), [3, 2]);
        assert_eq!(event_loop.pump_waiting_for_tasks(Duration::from_milliseconds(1)), 0);
    }

    struct SetsFlagWhenDropped(Arc<AtomicBool>);

    impl Drop for SetsFlagWhenDropped {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[test]
    fn local_tasks_run_on_the_thread_of_the_loop_in_the_order_they_were_posted_in() {
        let event_loop = ManuallyPumpedEventLoop::create();
        let handle = event_loop.handle();
        assert!(handle.is_current());
        let log = Rc::new(RefCell::new(Vec::new()));
        let shared_log = Arc::new(Mutex::new(Vec::new()));

        let local_record = |value: u32| {
            let log = log.clone();
            move || log.borrow_mut().push((value, std::thread::current().id()))
        };
        handle.deferred_invoke_local(local_record(1));
        handle.deferred_invoke(record(&shared_log, 2));
        handle.deferred_invoke_local(local_record(3));
        std::thread::scope(|scope| {
            scope.spawn(|| handle.deferred_invoke(record(&shared_log, 4)));
        });
        handle.deferred_invoke_local({
            let local_log = log.clone();
            let shared_log = shared_log.clone();
            move || {
                local_log.borrow_mut().push((5, std::thread::current().id()));
                shared_log.lock().unwrap().push(5);
            }
        });
        assert!(log.borrow().is_empty());
        assert_eq!(event_loop.pump(), 5);

        let this_thread = std::thread::current().id();
        assert_eq!(*log.borrow(), [(1, this_thread), (3, this_thread), (5, this_thread)]);
        assert_eq!(*shared_log.lock().unwrap(), [2, 4, 5]);
    }

    // NB: What a rejected post leaves behind, which only a build that unwinds sees after the panic.
    #[cfg(panic = "unwind")]
    #[test]
    fn a_local_task_posted_off_the_thread_of_the_loop_is_not_queued() {
        let event_loop = ManuallyPumpedEventLoop::create();
        let handle = event_loop.handle();
        let posted = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    handle.deferred_invoke_local(|| {});
                })
                .join()
        });
        assert!(posted.is_err());
        assert_eq!(event_loop.pump(), 0);
    }

    #[test]
    #[should_panic]
    fn local_tasks_may_only_be_posted_on_the_thread_of_the_loop() {
        let event_loop = ManuallyPumpedEventLoop::create();
        let handle = event_loop.handle();
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    assert!(!handle.is_current());
                    handle.deferred_invoke_local(|| {});
                })
                .join()
                .unwrap();
        });
    }

    #[test]
    fn a_local_task_of_a_loop_that_is_gone_is_dropped_on_the_thread_of_the_loop() {
        let event_loop = ManuallyPumpedEventLoop::create();
        let ran = Rc::new(Cell::new(false));
        let was_dropped = Arc::new(AtomicBool::new(false));
        event_loop.handle().deferred_invoke_local({
            let ran = ran.clone();
            let sets_flag_when_dropped = SetsFlagWhenDropped(was_dropped.clone());
            move || {
                let _ = &sets_flag_when_dropped;
                ran.set(true);
            }
        });
        drop(event_loop);
        assert!(was_dropped.load(Ordering::SeqCst));
        assert!(!ran.get());
    }

    #[test]
    fn a_local_task_of_a_loop_that_another_thread_lets_go_of_is_leaked() {
        let event_loop = ManuallyPumpedEventLoop::create();
        let ran = Rc::new(Cell::new(false));
        let was_dropped = Arc::new(AtomicBool::new(false));
        event_loop.handle().deferred_invoke_local({
            let ran = ran.clone();
            let sets_flag_when_dropped = SetsFlagWhenDropped(was_dropped.clone());
            move || {
                let _ = &sets_flag_when_dropped;
                ran.set(true);
            }
        });
        std::thread::scope(|scope| {
            scope.spawn(move || drop(event_loop));
        });
        assert!(!was_dropped.load(Ordering::SeqCst));
        assert!(!ran.get());
    }

    #[test]
    fn a_thread_bound_value_is_reached_on_its_thread() {
        let value = ThreadBound::new(Rc::new(1));
        assert_eq!(**value.get(), 1);
        assert_eq!(*value.into_inner(), 1);
    }

    #[test]
    #[should_panic]
    fn a_thread_bound_value_is_reached_only_on_its_thread() {
        let value = ThreadBound::new(Rc::new(1));
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let _ = value.get();
                })
                .join()
                .unwrap();
        });
    }

    #[test]
    fn a_value_bound_to_a_thread_that_only_obtained_its_loop_handle_is_dropped_on_that_thread() {
        let was_dropped = Arc::new(AtomicBool::new(false));
        std::thread::scope(|scope| {
            let (handle_sender, handle_receiver) = std::sync::mpsc::channel();
            let loop_thread = scope.spawn(move || {
                let event_loop = ManuallyPumpedEventLoop::create();
                handle_sender.send(event_loop.handle()).unwrap();
                event_loop.pump_waiting_for_tasks(TEST_TIME_LIMIT)
            });
            let handle: EventLoopHandle = handle_receiver.recv().unwrap();
            let value = ThreadBound::new_for(SetsFlagWhenDropped(was_dropped.clone()), handle.thread());
            handle.deferred_invoke(move || drop(value));
            assert_eq!(loop_thread.join().unwrap(), 1);
        });
        assert!(was_dropped.load(Ordering::SeqCst));
    }

    #[test]
    fn a_task_posted_through_a_loop_bound_weak_runs_on_the_loop_with_the_value() {
        let event_loop = ManuallyPumpedEventLoop::create();
        let value = Rc::new(RefCell::new(Vec::new()));
        let weak = LoopBoundWeak::new(event_loop.handle(), Rc::downgrade(&value));
        weak.post(|value| value.borrow_mut().push((1, std::thread::current().id())));
        std::thread::scope(|scope| {
            let weak = weak.clone();
            scope.spawn(move || weak.post(|value| value.borrow_mut().push((2, std::thread::current().id()))));
        });
        assert!(value.borrow().is_empty());
        assert_eq!(event_loop.pump(), 2);
        let this_thread = std::thread::current().id();
        assert_eq!(*value.borrow(), [(1, this_thread), (2, this_thread)]);
        assert!(Rc::ptr_eq(&weak.upgrade().unwrap(), &value));
    }

    #[test]
    fn a_task_posted_through_a_loop_bound_weak_does_not_run_once_the_value_is_gone() {
        let event_loop = ManuallyPumpedEventLoop::create();
        let value = Rc::new(());
        let weak = LoopBoundWeak::new(event_loop.handle(), Rc::downgrade(&value));
        let ran = Arc::new(AtomicBool::new(false));
        weak.post({
            let ran = ran.clone();
            move |_| ran.store(true, Ordering::SeqCst)
        });
        drop(value);
        assert_eq!(event_loop.pump(), 1);
        assert!(!ran.load(Ordering::SeqCst));
        assert!(weak.upgrade().is_none());
    }

    #[test]
    #[should_panic]
    fn a_loop_bound_weak_reaches_its_value_only_on_the_thread_of_the_loop() {
        let event_loop = ManuallyPumpedEventLoop::create();
        let value = Rc::new(());
        let weak = LoopBoundWeak::new(event_loop.handle(), Rc::downgrade(&value));
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let _ = weak.upgrade();
                })
                .join()
                .unwrap();
        });
    }

    #[test]
    fn a_loop_bound_weak_that_another_thread_lets_go_of_last_is_leaked() {
        let event_loop = ManuallyPumpedEventLoop::create();
        let value = Rc::new(());
        let weak = LoopBoundWeak::new(event_loop.handle(), Rc::downgrade(&value));
        assert_eq!(Rc::weak_count(&value), 1);
        let posted = Arc::new(AtomicBool::new(false));
        weak.post({
            let posted = posted.clone();
            move |_| posted.store(true, Ordering::SeqCst)
        });
        // The task that the loop never ran holds the last reference, and goes with the loop on the other thread.
        drop(weak);
        std::thread::scope(|scope| {
            scope.spawn(move || drop(event_loop));
        });
        assert!(!posted.load(Ordering::SeqCst));
        assert_eq!(Rc::weak_count(&value), 1);
    }

    #[test]
    fn a_loop_bound_weak_that_its_thread_lets_go_of_last_is_dropped() {
        let event_loop = ManuallyPumpedEventLoop::create();
        let value = Rc::new(());
        let weak = LoopBoundWeak::new(event_loop.handle(), Rc::downgrade(&value));
        std::thread::scope(|scope| {
            let weak = weak.clone();
            scope.spawn(move || weak.post(|_| {}));
        });
        drop(weak);
        assert_eq!(Rc::weak_count(&value), 1);
        assert_eq!(event_loop.pump(), 1);
        assert_eq!(Rc::weak_count(&value), 0);
    }

    #[test]
    fn handles_know_their_event_loop() {
        let event_loop = ManuallyPumpedEventLoop::create();
        let other_event_loop = ManuallyPumpedEventLoop::create();
        assert!(event_loop.handle().is_same_event_loop(&event_loop.handle()));
        assert!(!event_loop.handle().is_same_event_loop(&other_event_loop.handle()));
    }

    fn counting_timer(
        event_loop: &Arc<ManuallyPumpedEventLoop>,
        single_shot: bool,
        interval: Duration,
    ) -> (Timer, Arc<AtomicUsize>) {
        let timeouts = Arc::new(AtomicUsize::new(0));
        let counted_timeouts = timeouts.clone();
        let handler = move || {
            counted_timeouts.fetch_add(1, Ordering::SeqCst);
        };
        let timer = if single_shot {
            Timer::create_single_shot(event_loop.handle(), interval, handler)
        } else {
            Timer::create_repeating(event_loop.handle(), interval, handler)
        };
        (timer, timeouts)
    }

    #[test]
    fn a_single_shot_timer_fires_once_each_time_it_is_started() {
        let event_loop = ManuallyPumpedEventLoop::create();
        let (timer, timeouts) = counting_timer(&event_loop, true, Duration::zero());
        event_loop.pump();
        assert_eq!(timeouts.load(Ordering::SeqCst), 0);

        timer.start();
        event_loop.pump();
        assert_eq!(timeouts.load(Ordering::SeqCst), 1);
        event_loop.pump();
        assert_eq!(timeouts.load(Ordering::SeqCst), 1);

        timer.start_with_interval(Duration::zero());
        event_loop.pump();
        assert_eq!(timeouts.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_stopped_or_restarted_timer_drops_the_timeout_it_was_waiting_for() {
        let event_loop = ManuallyPumpedEventLoop::create();
        let (timer, timeouts) = counting_timer(&event_loop, true, Duration::zero());

        timer.start();
        timer.stop();
        event_loop.pump();
        assert_eq!(timeouts.load(Ordering::SeqCst), 0);

        timer.start();
        timer.restart_with_interval(Duration::from_seconds(3600));
        event_loop.pump();
        assert_eq!(timeouts.load(Ordering::SeqCst), 0);

        // Starting a timer that is active does nothing.
        timer.start_with_interval(Duration::zero());
        event_loop.pump();
        assert_eq!(timeouts.load(Ordering::SeqCst), 0);

        timer.restart_with_interval(Duration::zero());
        event_loop.pump();
        assert_eq!(timeouts.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_timer_that_is_restarted_waits_with_one_event() {
        let event_loop = ManuallyPumpedEventLoop::create();
        let interval = Duration::from_milliseconds(30);
        let (timer, timeouts) = counting_timer(&event_loop, true, interval);

        let mut last_restart = MonotonicTime::now();
        let mut event_count = 0;
        for _ in 0..100 {
            last_restart = MonotonicTime::now();
            timer.restart();
            event_count += event_loop.pump();
        }
        while timeouts.load(Ordering::SeqCst) == 0 {
            event_count += event_loop.pump_waiting_for_tasks(TEST_TIME_LIMIT);
        }
        assert!(MonotonicTime::now() - last_restart >= interval);
        assert!(event_count < 50, "{event_count} events");
        assert!(!timer.is_active());
    }

    #[test]
    fn a_repeating_timer_fires_until_it_is_stopped_or_dropped() {
        let event_loop = ManuallyPumpedEventLoop::create();
        let (timer, timeouts) = counting_timer(&event_loop, false, Duration::zero());

        timer.start();
        for expected in 1..=3 {
            event_loop.pump();
            assert_eq!(timeouts.load(Ordering::SeqCst), expected);
        }
        timer.stop();
        event_loop.pump();
        assert_eq!(timeouts.load(Ordering::SeqCst), 3);

        timer.start();
        drop(timer);
        event_loop.pump();
        assert_eq!(timeouts.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn a_handler_may_start_and_stop_its_timer() {
        let event_loop = ManuallyPumpedEventLoop::create();
        let timer_slot: Arc<Mutex<Option<Timer>>> = Arc::new(Mutex::new(None));
        let timeouts = Arc::new(AtomicUsize::new(0));
        let handler_slot = Arc::downgrade(&timer_slot);
        let counted_timeouts = timeouts.clone();
        let timer = Timer::create_single_shot(event_loop.handle(), Duration::zero(), move || {
            let Some(timer_slot) = handler_slot.upgrade() else {
                return;
            };
            if counted_timeouts.fetch_add(1, Ordering::SeqCst) == 0 {
                timer_slot.lock().unwrap().as_ref().unwrap().start();
            }
        });
        timer.start();
        *timer_slot.lock().unwrap() = Some(timer);

        event_loop.pump();
        assert_eq!(timeouts.load(Ordering::SeqCst), 1);
        event_loop.pump();
        assert_eq!(timeouts.load(Ordering::SeqCst), 2);
        event_loop.pump();
        assert_eq!(timeouts.load(Ordering::SeqCst), 2);
    }
}
