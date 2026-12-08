/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::tests::{SetsFlagWhenDropped, TimeLimit};
use ak::time::{Duration, MonotonicTime};
use libcore_rust::core_event_loop::{CoreEventLoop, OwnedCoreEventLoop};
use libcore_rust::event_loop_handle::Timer;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::ThreadId;

fn pump_until(event_loop: &OwnedCoreEventLoop, mut condition: impl FnMut() -> bool) {
    let time_limit = TimeLimit::start();
    while !condition() {
        assert!(!time_limit.has_passed());
        event_loop.pump();
        std::thread::yield_now();
    }
}

#[test]
fn tasks_posted_from_any_thread_run_in_order_on_the_thread_of_the_loop() {
    let event_loop = OwnedCoreEventLoop::create();
    let handle = event_loop.handle();
    assert!(handle.is_same_event_loop(&event_loop.handle()));
    assert!(!handle.is_same_event_loop(&CoreEventLoop::current()));

    let ran = Arc::new(Mutex::new(Vec::<(usize, ThreadId)>::new()));
    let post = |handle: &libcore_rust::event_loop_handle::EventLoopHandle, index: usize| {
        let ran = ran.clone();
        handle.deferred_invoke(move || ran.lock().unwrap().push((index, std::thread::current().id())));
    };
    post(&handle, 0);
    post(&handle, 1);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            post(&handle, 2);
            post(&handle, 3);
        });
    });
    post(&handle, 4);
    assert!(ran.lock().unwrap().is_empty());

    pump_until(&event_loop, || ran.lock().unwrap().len() == 5);
    let this_thread = std::thread::current().id();
    assert_eq!(
        *ran.lock().unwrap(),
        (0..5).map(|index| (index, this_thread)).collect::<Vec<_>>()
    );
}

#[test]
fn a_task_posted_with_a_delay_runs_once_the_delay_has_passed() {
    let event_loop = OwnedCoreEventLoop::create();
    let handle = event_loop.handle();

    let (sender, receiver) = mpsc::channel();
    let posted_at = MonotonicTime::now();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let sender = sender.clone();
            handle.post_after(
                Duration::from_nanoseconds(20_000_001),
                Box::new(move || sender.send(("delayed", MonotonicTime::now())).unwrap()),
            );
        });
    });
    handle.deferred_invoke({
        let sender = sender.clone();
        move || sender.send(("immediate", MonotonicTime::now())).unwrap()
    });

    let mut ran = Vec::new();
    pump_until(&event_loop, || {
        ran.extend(receiver.try_iter());
        ran.len() == 2
    });
    assert_eq!(ran[0].0, "immediate");
    assert_eq!(ran[1].0, "delayed");
    assert!(ran[1].1 - posted_at >= Duration::from_milliseconds(21));
}

#[test]
fn a_timer_runs_on_the_loop_until_it_is_stopped() {
    let event_loop = OwnedCoreEventLoop::create();
    let timeout_count = Arc::new(AtomicUsize::new(0));
    let timer = Timer::create_repeating(event_loop.handle(), Duration::from_milliseconds(2), {
        let timeout_count = timeout_count.clone();
        move || {
            timeout_count.fetch_add(1, Ordering::SeqCst);
        }
    });
    timer.start();
    pump_until(&event_loop, || timeout_count.load(Ordering::SeqCst) == 3);
    timer.stop();

    let ran_after_the_timer_stopped = Arc::new(AtomicBool::new(false));
    event_loop.handle().post_after(Duration::from_milliseconds(10), {
        let ran_after_the_timer_stopped = ran_after_the_timer_stopped.clone();
        Box::new(move || ran_after_the_timer_stopped.store(true, Ordering::SeqCst))
    });
    pump_until(&event_loop, || ran_after_the_timer_stopped.load(Ordering::SeqCst));
    assert_eq!(timeout_count.load(Ordering::SeqCst), 3);
}

#[test]
fn a_task_posted_to_a_loop_that_is_gone_is_dropped() {
    let handle = OwnedCoreEventLoop::create().handle();
    let ran = Arc::new(AtomicBool::new(false));
    let was_dropped = Arc::new(AtomicBool::new(false));
    handle.deferred_invoke({
        let ran = ran.clone();
        let sets_flag_when_dropped = SetsFlagWhenDropped(was_dropped.clone());
        move || {
            let _ = &sets_flag_when_dropped;
            ran.store(true, Ordering::SeqCst);
        }
    });
    assert!(was_dropped.load(Ordering::SeqCst));
    assert!(!ran.load(Ordering::SeqCst));
}

#[test]
fn local_tasks_run_in_order_with_the_other_tasks_of_the_loop() {
    let event_loop = OwnedCoreEventLoop::create();
    let handle = event_loop.handle();
    assert!(handle.is_current());

    let ran = Arc::new(Mutex::new(Vec::new()));
    let not_send = Rc::new(());
    let post_local = |index: usize| {
        let ran = ran.clone();
        let not_send = not_send.clone();
        handle.deferred_invoke_local(move || {
            let _ = &not_send;
            ran.lock().unwrap().push(index);
        });
    };
    post_local(0);
    handle.deferred_invoke({
        let ran = ran.clone();
        move || ran.lock().unwrap().push(1)
    });
    post_local(2);
    pump_until(&event_loop, || ran.lock().unwrap().len() == 3);
    assert_eq!(*ran.lock().unwrap(), [0, 1, 2]);
}

// The task stays queued on the thread of the loop until the thread exits, and it is never run.
#[test]
fn a_local_task_of_a_loop_that_is_gone_does_not_run() {
    let ran = Arc::new(AtomicBool::new(false));
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let event_loop = OwnedCoreEventLoop::create();
            let not_send = Rc::new(());
            event_loop.handle().deferred_invoke_local({
                let ran = ran.clone();
                move || {
                    let _ = &not_send;
                    ran.store(true, Ordering::SeqCst);
                }
            });
            drop(event_loop);
        });
    });
    assert!(!ran.load(Ordering::SeqCst));
}
