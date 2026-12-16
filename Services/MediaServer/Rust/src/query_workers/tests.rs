/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::tests::TimeLimit;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;

fn worker_count(workers: &QueryWorkers) -> usize {
    workers.state.lock().unwrap().worker_count
}

fn queued_query_count(workers: &QueryWorkers) -> usize {
    workers.state.lock().unwrap().queued_queries.len()
}

fn wait_until(mut condition: impl FnMut() -> bool) {
    let time_limit = TimeLimit::start();
    while !condition() {
        assert!(!time_limit.has_passed());
        std::thread::yield_now();
    }
}

#[test]
fn queries_beyond_the_worker_limit_wait_for_a_worker_and_each_runs_once() {
    let workers = QueryWorkers::new(4, Box::new(spawn_worker_thread));
    let (release_sender, release_receiver) = mpsc::channel::<()>();
    let release_receiver = Arc::new(Mutex::new(release_receiver));
    let (started_sender, started_receiver) = mpsc::channel::<()>();
    let answered: Arc<Mutex<Vec<usize>>> = Arc::default();

    for index in 0..4 {
        let release_receiver = release_receiver.clone();
        let started_sender = started_sender.clone();
        let answered = answered.clone();
        assert!(
            workers
                .submit(
                    Box::new(|| true),
                    Box::new(move || {
                        started_sender.send(()).unwrap();
                        let _ = release_receiver.lock().unwrap().recv();
                        answered.lock().unwrap().push(index);
                    })
                )
                .is_ok()
        );
    }
    for _ in 0..4 {
        started_receiver.recv().unwrap();
    }
    for index in 4..10 {
        let answered = answered.clone();
        assert!(
            workers
                .submit(
                    Box::new(|| true),
                    Box::new(move || answered.lock().unwrap().push(index))
                )
                .is_ok()
        );
    }
    assert_eq!(worker_count(&workers), 4);
    assert_eq!(queued_query_count(&workers), 6);

    drop(release_sender);
    wait_until(|| worker_count(&workers) == 0);
    let mut answered = answered.lock().unwrap().clone();
    answered.sort_unstable();
    assert_eq!(answered, (0..10).collect::<Vec<_>>());
    assert_eq!(queued_query_count(&workers), 0);

    // A query that arrives after the workers have exited starts one again.
    let (answer_sender, answer_receiver) = mpsc::channel::<()>();
    assert!(
        workers
            .submit(Box::new(|| true), Box::new(move || answer_sender.send(()).unwrap()))
            .is_ok()
    );
    answer_receiver.recv().unwrap();
    wait_until(|| worker_count(&workers) == 0);
}

#[test]
fn a_query_is_given_back_only_if_no_worker_can_take_it() {
    // Only the first worker starts.
    let allowed_spawn_count = AtomicUsize::new(1);
    let workers = QueryWorkers::new(
        4,
        Box::new(move |worker| {
            let allowed =
                allowed_spawn_count.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |count| count.checked_sub(1));
            if allowed.is_err() {
                return Err(std::io::Error::other("Unable to start a worker"));
            }
            spawn_worker_thread(worker)
        }),
    );

    let (release_sender, release_receiver) = mpsc::channel::<()>();
    let (started_sender, started_receiver) = mpsc::channel::<()>();
    assert!(
        workers
            .submit(
                Box::new(|| true),
                Box::new(move || {
                    started_sender.send(()).unwrap();
                    let _ = release_receiver.recv();
                })
            )
            .is_ok()
    );
    started_receiver.recv().unwrap();

    // The running worker takes the query once it is done with the first.
    let (answer_sender, answer_receiver) = mpsc::channel::<()>();
    assert!(
        workers
            .submit(Box::new(|| true), Box::new(move || answer_sender.send(()).unwrap()))
            .is_ok()
    );
    assert_eq!(worker_count(&workers), 1);
    drop(release_sender);
    answer_receiver.recv().unwrap();
    wait_until(|| worker_count(&workers) == 0);

    let ran = Arc::new(AtomicUsize::new(0));
    let refused = workers.submit(
        Box::new(|| true),
        Box::new({
            let ran = ran.clone();
            move || {
                ran.fetch_add(1, Ordering::Relaxed);
            }
        }),
    );
    let Err(refused) = refused else {
        panic!("A query that no worker can take was not given back");
    };
    assert_eq!(queued_query_count(&workers), 0);
    refused();
    assert_eq!(ran.load(Ordering::Relaxed), 1);
}

#[test]
fn a_query_that_is_no_longer_wanted_when_a_worker_takes_it_does_not_run() {
    let workers = QueryWorkers::new(1, Box::new(spawn_worker_thread));
    let (release_sender, release_receiver) = mpsc::channel::<()>();
    let (started_sender, started_receiver) = mpsc::channel::<()>();
    assert!(
        workers
            .submit(
                Box::new(|| true),
                Box::new(move || {
                    started_sender.send(()).unwrap();
                    let _ = release_receiver.recv();
                })
            )
            .is_ok()
    );
    started_receiver.recv().unwrap();

    // The query was wanted when it was queued, and stops being wanted while it waits.
    let is_wanted = Arc::new(AtomicBool::new(true));
    let ran = Arc::new(AtomicBool::new(false));
    assert!(
        workers
            .submit(
                Box::new({
                    let is_wanted = is_wanted.clone();
                    move || is_wanted.load(Ordering::Relaxed)
                }),
                Box::new({
                    let ran = ran.clone();
                    move || ran.store(true, Ordering::Relaxed)
                })
            )
            .is_ok()
    );
    is_wanted.store(false, Ordering::Relaxed);
    drop(release_sender);
    wait_until(|| worker_count(&workers) == 0);
    assert!(!ran.load(Ordering::Relaxed));
}
