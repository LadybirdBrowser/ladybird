/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::pipeline_status::PipelineWakeHandler;
use std::sync::{Mutex, MutexGuard};
use std::thread::ThreadId;

// Replacing the handler waits for a dispatch on another thread to finish; the mutex asserts on the same thread.
#[derive(Default)]
pub struct SynchronizedWakeHandler {
    handler: Mutex<Option<PipelineWakeHandler>>,
    handler_holding_thread: Mutex<Option<ThreadId>>,
}

struct LockedHandler<'a> {
    handler: MutexGuard<'a, Option<PipelineWakeHandler>>,
    handler_holding_thread: &'a Mutex<Option<ThreadId>>,
}

impl Drop for LockedHandler<'_> {
    fn drop(&mut self) {
        *self.handler_holding_thread.lock().unwrap() = None;
    }
}

impl SynchronizedWakeHandler {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> LockedHandler<'_> {
        let current_thread = std::thread::current().id();
        let handler_holding_thread = *self.handler_holding_thread.lock().unwrap();
        assert!(
            handler_holding_thread != Some(current_thread),
            "SynchronizedWakeHandler was locked again by the thread holding it"
        );
        let handler = self.handler.lock().unwrap();
        *self.handler_holding_thread.lock().unwrap() = Some(current_thread);
        LockedHandler {
            handler,
            handler_holding_thread: &self.handler_holding_thread,
        }
    }

    pub fn set(&self, handler: Option<PipelineWakeHandler>) {
        let mut locked_handler = self.lock();
        *locked_handler.handler = handler;
    }

    pub fn dispatch(&self) {
        let mut locked_handler = self.lock();
        if let Some(handler) = locked_handler.handler.as_mut() {
            handler();
        }
    }
}

struct HandlerSlotState<Handler> {
    handler: Option<Handler>,
    handler_generation: u64,
    handler_is_being_called: bool,
}

// The handler may replace or clear itself while it is called. Calls must not overlap, on one thread or across threads.
pub struct HandlerSlot<Handler> {
    state: Mutex<HandlerSlotState<Handler>>,
}

impl<Handler> Default for HandlerSlot<Handler> {
    fn default() -> Self {
        Self {
            state: Mutex::new(HandlerSlotState {
                handler: None,
                handler_generation: 0,
                handler_is_being_called: false,
            }),
        }
    }
}

impl<Handler> HandlerSlot<Handler> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&self, handler: Option<Handler>) {
        let previous_handler = {
            let mut state = self.state.lock().unwrap();
            state.handler_generation = state.handler_generation.wrapping_add(1);
            std::mem::replace(&mut state.handler, handler)
        };
        drop(previous_handler);
    }

    // The handler is called without the lock held, so that it may replace itself.
    pub fn call(&self, call: impl FnOnce(&mut Handler)) {
        let (mut handler, handler_generation) = {
            let mut state = self.state.lock().unwrap();
            assert!(
                !state.handler_is_being_called,
                "HandlerSlot was called during another call"
            );
            let Some(handler) = state.handler.take() else {
                return;
            };
            state.handler_is_being_called = true;
            (handler, state.handler_generation)
        };
        call(&mut handler);
        let replaced_handler = {
            let mut state = self.state.lock().unwrap();
            state.handler_is_being_called = false;
            if state.handler_generation == handler_generation {
                state.handler = Some(handler);
                None
            } else {
                Some(handler)
            }
        };
        drop(replaced_handler);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Weak, mpsc};

    #[test]
    fn the_handler_that_is_set_is_the_one_dispatched() {
        let wake_handler = SynchronizedWakeHandler::new();
        wake_handler.dispatch();

        let wakes = Arc::new(AtomicUsize::new(0));
        let counted_wakes = wakes.clone();
        wake_handler.set(Some(Box::new(move || {
            counted_wakes.fetch_add(1, Ordering::SeqCst);
        })));
        wake_handler.dispatch();
        wake_handler.dispatch();
        assert_eq!(wakes.load(Ordering::SeqCst), 2);

        wake_handler.set(None);
        wake_handler.dispatch();
        assert_eq!(wakes.load(Ordering::SeqCst), 2);
    }

    #[test]
    #[should_panic(expected = "SynchronizedWakeHandler was locked again by the thread holding it")]
    fn dispatching_from_inside_the_handler_asserts() {
        let wake_handler = Arc::new(SynchronizedWakeHandler::new());
        let weak_wake_handler = Arc::downgrade(&wake_handler);
        wake_handler.set(Some(Box::new(move || {
            if let Some(wake_handler) = weak_wake_handler.upgrade() {
                wake_handler.dispatch();
            }
        })));
        wake_handler.dispatch();
    }

    #[test]
    fn replacing_the_handler_waits_for_a_dispatch_on_another_thread() {
        let wake_handler = SynchronizedWakeHandler::new();
        let dispatch_started = Arc::new(AtomicBool::new(false));
        let dispatch_finished = Arc::new(AtomicBool::new(false));
        let started = dispatch_started.clone();
        let finished = dispatch_finished.clone();
        wake_handler.set(Some(Box::new(move || {
            started.store(true, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(50));
            finished.store(true, Ordering::SeqCst);
        })));

        std::thread::scope(|scope| {
            scope.spawn(|| wake_handler.dispatch());
            while !dispatch_started.load(Ordering::SeqCst) {
                std::hint::spin_loop();
            }
            wake_handler.set(None);
            assert!(dispatch_finished.load(Ordering::SeqCst));
        });
    }

    type SlotHandler = Box<dyn FnMut() + Send>;

    fn counting_handler(calls: &Arc<AtomicUsize>) -> SlotHandler {
        let calls = calls.clone();
        Box::new(move || {
            calls.fetch_add(1, Ordering::SeqCst);
        })
    }

    // Counts its drops, each of which has to happen while the slot it was in is unlocked.
    struct DroppedOutsideTheLock {
        slot: Weak<HandlerSlot<SlotHandler>>,
        drops: Arc<AtomicUsize>,
    }

    impl Drop for DroppedOutsideTheLock {
        fn drop(&mut self) {
            if let Some(slot) = self.slot.upgrade() {
                assert!(slot.state.try_lock().is_ok());
            }
            self.drops.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn handler_counting_its_drop(
        slot: &Arc<HandlerSlot<SlotHandler>>,
        drops: &Arc<AtomicUsize>,
        mut handler: SlotHandler,
    ) -> SlotHandler {
        let dropped_outside_the_lock = DroppedOutsideTheLock {
            slot: Arc::downgrade(slot),
            drops: drops.clone(),
        };
        Box::new(move || {
            let _ = &dropped_outside_the_lock;
            handler();
        })
    }

    #[test]
    fn the_handler_set_in_a_slot_is_the_one_called() {
        let slot = HandlerSlot::<SlotHandler>::new();
        slot.call(|handler| handler());

        let calls = Arc::new(AtomicUsize::new(0));
        slot.set(Some(counting_handler(&calls)));
        slot.call(|handler| handler());
        slot.call(|handler| handler());
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        slot.set(None);
        slot.call(|handler| handler());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_handler_in_a_slot_may_replace_itself_while_it_is_called() {
        let slot = Arc::new(HandlerSlot::<SlotHandler>::new());
        let drops = Arc::new(AtomicUsize::new(0));
        let calls_of_the_replacement = Arc::new(AtomicUsize::new(0));

        let weak_slot = Arc::downgrade(&slot);
        let replacement_calls = calls_of_the_replacement.clone();
        let drops_seen_by_the_handler = drops.clone();
        let replacing_handler: SlotHandler = Box::new(move || {
            let slot = weak_slot.upgrade().unwrap();
            slot.set(Some(counting_handler(&replacement_calls)));
            assert_eq!(drops_seen_by_the_handler.load(Ordering::SeqCst), 0);
        });
        slot.set(Some(handler_counting_its_drop(&slot, &drops, replacing_handler)));

        slot.call(|handler| handler());
        assert_eq!(drops.load(Ordering::SeqCst), 1);
        assert_eq!(calls_of_the_replacement.load(Ordering::SeqCst), 0);

        slot.call(|handler| handler());
        assert_eq!(calls_of_the_replacement.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_handler_in_a_slot_may_clear_itself_while_it_is_called() {
        let slot = Arc::new(HandlerSlot::<SlotHandler>::new());
        let drops = Arc::new(AtomicUsize::new(0));
        let calls = Arc::new(AtomicUsize::new(0));

        let weak_slot = Arc::downgrade(&slot);
        let counted_calls = calls.clone();
        let clearing_handler: SlotHandler = Box::new(move || {
            counted_calls.fetch_add(1, Ordering::SeqCst);
            weak_slot.upgrade().unwrap().set(None);
        });
        slot.set(Some(handler_counting_its_drop(&slot, &drops, clearing_handler)));

        slot.call(|handler| handler());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(drops.load(Ordering::SeqCst), 1);

        slot.call(|handler| handler());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_handler_set_in_a_slot_from_another_thread_during_a_call_stays_set() {
        let slot = Arc::new(HandlerSlot::<SlotHandler>::new());
        let drops = Arc::new(AtomicUsize::new(0));
        let calls_of_the_replacement = Arc::new(AtomicUsize::new(0));

        let (call_started_sender, call_started_receiver) = mpsc::channel();
        let (handler_was_set_sender, handler_was_set_receiver) = mpsc::channel::<()>();
        let waiting_handler: SlotHandler = Box::new(move || {
            call_started_sender.send(()).unwrap();
            handler_was_set_receiver.recv().unwrap();
        });
        slot.set(Some(handler_counting_its_drop(&slot, &drops, waiting_handler)));

        std::thread::scope(|scope| {
            scope.spawn(|| slot.call(|handler| handler()));
            call_started_receiver.recv().unwrap();
            slot.set(Some(counting_handler(&calls_of_the_replacement)));
            assert_eq!(drops.load(Ordering::SeqCst), 0);
            handler_was_set_sender.send(()).unwrap();
        });
        assert_eq!(drops.load(Ordering::SeqCst), 1);

        slot.call(|handler| handler());
        assert_eq!(calls_of_the_replacement.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_handler_replaced_in_a_slot_is_dropped_outside_the_lock() {
        let slot = Arc::new(HandlerSlot::<SlotHandler>::new());
        let drops = Arc::new(AtomicUsize::new(0));

        slot.set(Some(handler_counting_its_drop(&slot, &drops, Box::new(|| {}))));
        slot.set(Some(handler_counting_its_drop(&slot, &drops, Box::new(|| {}))));
        assert_eq!(drops.load(Ordering::SeqCst), 1);
        slot.set(None);
        assert_eq!(drops.load(Ordering::SeqCst), 2);
    }

    #[test]
    #[should_panic(expected = "HandlerSlot was called during another call")]
    fn a_call_made_from_inside_a_slots_handler_asserts() {
        let slot = Arc::new(HandlerSlot::<SlotHandler>::new());
        let weak_slot = Arc::downgrade(&slot);
        slot.set(Some(Box::new(move || {
            weak_slot.upgrade().unwrap().call(|handler| handler());
        })));
        slot.call(|handler| handler());
    }
}
