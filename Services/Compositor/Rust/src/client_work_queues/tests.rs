/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Barrier, mpsc};

const TIMEOUT: Duration = Duration::from_secs(10);
const CLIENT: WebContentClientId = WebContentClientId(1);

fn wait_until(ready: impl Fn() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed() < TIMEOUT);
        thread::yield_now();
    }
}

fn queues<T: Send + 'static>(workers: usize) -> ClientWorkQueues<T> {
    ClientWorkQueues::start(workers, |pool| {
        pool.work(
            &|_| {},
            Duration::from_secs(1),
            BUSY_MEMORY_RELEASE_INTERVAL,
            || {},
            park,
        );
    })
}

#[test]
fn concurrent_submitters_keep_each_clients_jobs_in_order() {
    let queues = queues(4);
    let start = Barrier::new(8);
    let submitted = [const { Mutex::new(0) }; 4];
    let (finished, results) = mpsc::channel();
    thread::scope(|scope| {
        for submitter in 0..8 {
            let (queues, start, submitted, finished) = (&queues, &start, &submitted, &finished);
            scope.spawn(move || {
                start.wait();
                for job in 0..100 {
                    let index = (submitter + job) % submitted.len();
                    let client = WebContentClientId(index as u64);
                    let mut next = submitted[index].lock().unwrap();
                    let sequence = *next;
                    *next += 1;
                    let finished = finished.clone();
                    queues.submitter(client)(Box::new(move || {
                        thread::yield_now();
                        finished.send((index, sequence)).unwrap();
                        sequence
                    }));
                }
            });
        }
    });
    let mut expected = [0; 4];
    for _ in 0..800 {
        let (index, sequence) = results.recv_timeout(TIMEOUT).unwrap();
        assert_eq!(sequence, expected[index]);
        expected[index] += 1;
    }
    for (index, count) in expected.into_iter().enumerate() {
        let client = WebContentClientId(index as u64);
        for sequence in 0..count {
            wait_until(|| queues.has_completed(client));
            assert_eq!(queues.take_completed(client).unwrap().result, sequence);
        }
    }
}

#[test]
fn submission_before_workers_park_wakes_a_worker() {
    let waiting = Arc::new(AtomicUsize::new(0));
    let submitted = Arc::new(AtomicBool::new(false));
    let queues = ClientWorkQueues::<()>::start(4, {
        let waiting = waiting.clone();
        let submitted = submitted.clone();
        move |pool| {
            pool.work(
                &|_| {},
                TIMEOUT,
                TIMEOUT,
                || {},
                |timeout| {
                    waiting.fetch_add(1, Ordering::Relaxed);
                    wait_until(|| submitted.load(Ordering::Acquire));
                    park(timeout);
                },
            );
        }
    });
    wait_until(|| waiting.load(Ordering::Relaxed) == 4);
    let (done, result) = mpsc::channel();
    queues.submit_detached(CLIENT, move || done.send(()).unwrap());
    submitted.store(true, Ordering::Release);
    result.recv_timeout(TIMEOUT).unwrap();
}

#[test]
fn releases_memory_once_after_work_stops() {
    const DELAY: Duration = Duration::from_millis(200);
    const EARLY_WAKE: Duration = Duration::from_millis(10);
    let (released, releases) = mpsc::channel();
    let (parked, timeouts) = mpsc::channel();
    let queues = ClientWorkQueues::<()>::start(1, move |pool| {
        let mut wake_early = true;
        pool.work(
            &|_| {},
            DELAY,
            Duration::MAX,
            || released.send(Instant::now()).unwrap(),
            |timeout| {
                if timeout.is_some() && wake_early {
                    wake_early = false;
                    thread::sleep(EARLY_WAKE);
                    return;
                }
                if let Some(timeout) = timeout.filter(|_| !wake_early) {
                    parked.send(timeout).unwrap();
                }
                park(timeout);
            },
        );
    });
    let (start, ready) = mpsc::channel();
    queues.submit_detached(CLIENT, move || ready.recv_timeout(TIMEOUT).unwrap());
    for _ in 0..4 {
        queues.submit_detached(CLIENT, || thread::sleep(DELAY / 2));
    }
    let (done, finished) = mpsc::channel();
    queues.submit_detached(CLIENT, move || done.send(Instant::now()).unwrap());
    start.send(()).unwrap();
    let last_job = finished.recv_timeout(TIMEOUT).unwrap();
    assert!(releases.recv_timeout(TIMEOUT).unwrap() >= last_job + DELAY);
    let timeouts: Vec<_> = timeouts.try_iter().collect();
    assert!(!timeouts.is_empty());
    assert!(timeouts.iter().all(|&timeout| timeout <= DELAY - EARLY_WAKE));
    assert_eq!(releases.recv_timeout(DELAY * 2), Err(mpsc::RecvTimeoutError::Timeout));
}

#[test]
fn busy_release_does_not_skip_the_idle_release() {
    let (released, releases) = mpsc::channel();
    let queues = ClientWorkQueues::<()>::start(1, move |pool| {
        pool.work(
            &|_| {},
            Duration::from_millis(10),
            Duration::ZERO,
            || released.send(()).unwrap(),
            park,
        );
    });
    queues.submit_detached(CLIENT, || {});
    releases.recv_timeout(TIMEOUT).unwrap();
    releases.recv_timeout(TIMEOUT).unwrap();
}

#[test]
fn forget_client_discards_queued_work_and_in_flight_results() {
    let queues = queues(1);
    let (started, running) = mpsc::channel();
    let (finish, resume) = mpsc::channel();
    queues.submitter(CLIENT)(Box::new(move || {
        started.send(()).unwrap();
        resume.recv_timeout(TIMEOUT).unwrap();
    }));
    running.recv_timeout(TIMEOUT).unwrap();
    queues.submit_detached(CLIENT, || panic!("forgotten job ran"));
    queues.forget_client(CLIENT);
    finish.send(()).unwrap();
    let (done, result) = mpsc::channel();
    queues.submit_detached(WebContentClientId(2), move || done.send(()).unwrap());
    result.recv_timeout(TIMEOUT).unwrap();
    assert!(!queues.has_completed(CLIENT));
}

#[test]
fn drop_joins_idle_and_busy_workers() {
    let queues = queues::<()>(3);
    let pool = queues.pool.clone();
    let (started, running) = mpsc::channel();
    let (finish, resume) = mpsc::channel();
    queues.submit_detached(CLIENT, move || {
        started.send(()).unwrap();
        resume.recv_timeout(TIMEOUT).unwrap();
    });
    running.recv_timeout(TIMEOUT).unwrap();
    queues.submit_detached(CLIENT, || panic!("queued job ran during shutdown"));
    wait_until(|| pool.state.lock().unwrap().idle_workers.len() == 2);
    let (done, dropped) = mpsc::channel();
    let dropper = thread::spawn(move || {
        drop(queues);
        done.send(()).unwrap();
    });
    wait_until(|| pool.state.lock().unwrap().stopping);
    assert_eq!(
        dropped.recv_timeout(Duration::from_millis(50)),
        Err(mpsc::RecvTimeoutError::Timeout)
    );
    finish.send(()).unwrap();
    dropped.recv_timeout(TIMEOUT).unwrap();
    dropper.join().unwrap();
    assert_eq!(Arc::strong_count(&pool), 1);
}
