/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::ThreadId;

struct ThreadRecordingTarget {
    dropped_on: Arc<Mutex<Option<ThreadId>>>,
}

impl Drop for ThreadRecordingTarget {
    fn drop(&mut self) {
        *self.dropped_on.lock().unwrap() = Some(std::thread::current().id());
    }
}

#[test]
fn a_weak_ref_never_drops_its_target_and_reaches_nothing_once_revoked() {
    let dropped_on = Arc::new(Mutex::new(None));
    let target = Arc::new(ThreadRecordingTarget {
        dropped_on: dropped_on.clone(),
    });
    let weakable = ThreadSafeWeakable::new(target);
    let weak_ref = weakable.make_weak_ref();

    let was_reached = Arc::new(AtomicBool::new(false));
    std::thread::scope(|scope| {
        let weak_ref = weak_ref.clone();
        let was_reached = was_reached.clone();
        scope.spawn(move || {
            weak_ref.with_target(|_| was_reached.store(true, Ordering::SeqCst));
            drop(weak_ref);
        });
    });
    assert!(was_reached.load(Ordering::SeqCst));
    assert!(dropped_on.lock().unwrap().is_none());

    weakable.revoke_weak_refs();
    assert_eq!(*dropped_on.lock().unwrap(), Some(std::thread::current().id()));
    weak_ref.with_target(|_| panic!("A revoked reference reached its target"));
}

#[test]
fn revoking_weak_refs_waits_for_a_call_on_another_thread() {
    let weakable = ThreadSafeWeakable::new(Arc::new(()));
    let weak_ref = weakable.make_weak_ref();
    let call_started = AtomicBool::new(false);
    let call_finished = AtomicBool::new(false);

    std::thread::scope(|scope| {
        scope.spawn(|| {
            weak_ref.with_target(|()| {
                call_started.store(true, Ordering::SeqCst);
                std::thread::sleep(std::time::Duration::from_millis(50));
                call_finished.store(true, Ordering::SeqCst);
            });
        });
        while !call_started.load(Ordering::SeqCst) {
            std::hint::spin_loop();
        }
        weakable.revoke_weak_refs();
        assert!(call_finished.load(Ordering::SeqCst));
    });
}

#[test]
fn dropping_the_weakable_revokes_and_a_default_weak_ref_reaches_nothing() {
    let dropped_on = Arc::new(Mutex::new(None));
    let weakable = ThreadSafeWeakable::new(Arc::new(ThreadRecordingTarget {
        dropped_on: dropped_on.clone(),
    }));
    let weak_ref = weakable.make_weak_ref();
    drop(weakable);
    assert_eq!(*dropped_on.lock().unwrap(), Some(std::thread::current().id()));
    weak_ref.with_target(|_| panic!("A revoked reference reached its target"));

    ThreadSafeWeakRef::<()>::default().with_target(|()| panic!("A reference to nothing reached a target"));
}
