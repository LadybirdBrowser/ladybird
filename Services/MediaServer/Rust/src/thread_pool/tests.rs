/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::tests::TimeLimit;
use std::sync::mpsc;

#[test]
fn work_beyond_the_limit_is_refused_until_earlier_work_is_done() {
    let limit = WorkLimit::new(2);
    let (release_sender, release_receiver) = mpsc::channel::<()>();
    let release_receiver = Arc::new(Mutex::new(release_receiver));
    let (started_sender, started_receiver) = mpsc::channel::<()>();
    for _ in 0..2 {
        let release_receiver = release_receiver.clone();
        let started_sender = started_sender.clone();
        assert!(limit.submit(Box::new(move || {
            started_sender.send(()).unwrap();
            release_receiver.lock().unwrap().recv().unwrap();
        })));
    }
    assert!(!limit.submit(Box::new(|| {})));

    // Work that is running counts as much as work that is queued.
    for _ in 0..2 {
        started_receiver.recv().unwrap();
    }
    assert!(!limit.submit(Box::new(|| {})));

    release_sender.send(()).unwrap();
    release_sender.send(()).unwrap();
    let time_limit = TimeLimit::start();
    let (finished_sender, finished_receiver) = mpsc::channel::<()>();
    loop {
        let finished_sender = finished_sender.clone();
        if limit.submit(Box::new(move || finished_sender.send(()).unwrap())) {
            break;
        }
        assert!(!time_limit.has_passed(), "The limit was never freed");
        std::thread::yield_now();
    }
    finished_receiver.recv().unwrap();
}
