/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::collections::{HashMap, VecDeque};
#[cfg(all(test, unix))]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use crate::receive_queue::ReceivedMessage;
use crate::transport::{lock, wait};
use crate::wire::EndpointMessage;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct ResponseKey {
    endpoint_magic: u32,
    message_id: i32,
}

impl ResponseKey {
    pub(crate) fn of<Response: EndpointMessage>() -> Self {
        Self {
            endpoint_magic: Response::ENDPOINT_MAGIC,
            message_id: Response::MESSAGE_ID,
        }
    }

    pub(crate) fn of_message(bytes: &[u8]) -> Option<Self> {
        let (endpoint_magic, rest) = bytes.split_first_chunk()?;
        let (message_id, _) = rest.split_first_chunk()?;
        Some(Self {
            endpoint_magic: u32::from_ne_bytes(*endpoint_magic),
            message_id: i32::from_ne_bytes(*message_id),
        })
    }
}

enum SlotState {
    Waiting,
    Filled(ReceivedMessage),
    Failed,
    Cancelled,
    Taken,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum WaitError {
    Disconnected,
    TimedOut,
    Cancelled,
}

/// Where the response to one synchronous request arrives.
pub(crate) struct ResponseSlot {
    state: Mutex<SlotState>,
    settled: Condvar,
    #[cfg(all(test, unix))]
    is_waited_on: AtomicBool,
}

impl ResponseSlot {
    fn new() -> Self {
        Self {
            state: Mutex::new(SlotState::Waiting),
            settled: Condvar::new(),
            #[cfg(all(test, unix))]
            is_waited_on: AtomicBool::new(false),
        }
    }

    fn settle(&self, outcome: SlotState) {
        let mut state = lock(&self.state);
        if !matches!(*state, SlotState::Waiting) {
            return;
        }
        *state = outcome;
        drop(state);
        self.settled.notify_all();
    }

    fn take_outcome(state: &mut SlotState) -> Option<Result<ReceivedMessage, WaitError>> {
        match std::mem::replace(state, SlotState::Taken) {
            SlotState::Filled(message) => Some(Ok(message)),
            SlotState::Failed | SlotState::Taken => Some(Err(WaitError::Disconnected)),
            SlotState::Cancelled => Some(Err(WaitError::Cancelled)),
            SlotState::Waiting => {
                *state = SlotState::Waiting;
                None
            }
        }
    }

    /// Blocks until the response arrives, the connection is over, or the wait is cancelled.
    pub(crate) fn wait(&self) -> Result<ReceivedMessage, WaitError> {
        let mut state = lock(&self.state);
        loop {
            if let Some(outcome) = Self::take_outcome(&mut state) {
                return outcome;
            }
            #[cfg(all(test, unix))]
            self.is_waited_on.store(true, Ordering::Release);
            state = wait(&self.settled, state);
        }
    }

    // Whether a thread is blocked in wait(), which sets the flag under the lock that it only gives up to block.
    #[cfg(all(test, unix))]
    fn is_waited_on(&self) -> bool {
        let _state = lock(&self.state);
        self.is_waited_on.load(Ordering::Acquire)
    }

    /// Ends the wait of whatever waits on the slot, or will, unless it has taken the response already. Any thread may
    /// call this. The slot keeps its place among those of its response type, so the response is dropped when it
    /// arrives, as is one that arrived and was not taken yet.
    pub(crate) fn cancel(&self) {
        let replaced = {
            let mut state = lock(&self.state);
            if !matches!(*state, SlotState::Waiting | SlotState::Filled(_)) {
                return;
            }
            std::mem::replace(&mut *state, SlotState::Cancelled)
        };
        self.settled.notify_all();
        drop(replaced);
    }
}

#[derive(Default)]
struct Slots {
    // Each queue holds the slots of the requests sent for a response type, in the order the requests were sent.
    by_response: HashMap<ResponseKey, VecDeque<Arc<ResponseSlot>>>,
    is_over: bool,
}

/// Takes the responses to synchronous requests out of what arrives on a transport, before the transport's owner sees
/// it. Responses carry no request ID, so the oldest slot of a response type gets the next response of that type.
#[derive(Default)]
pub(crate) struct ResponseRouter {
    slots: Mutex<Slots>,
}

impl ResponseRouter {
    /// None once the connection is over. The caller must post the request before any other caller makes a slot.
    pub(crate) fn expect_response(&self, key: ResponseKey) -> Option<Arc<ResponseSlot>> {
        let mut slots = lock(&self.slots);
        if slots.is_over {
            return None;
        }
        let slot = Arc::new(ResponseSlot::new());
        slots.by_response.entry(key).or_default().push_back(Arc::clone(&slot));
        Some(slot)
    }

    /// Removes the slot of a request that was never sent.
    pub(crate) fn forget(&self, key: ResponseKey, slot: &Arc<ResponseSlot>) {
        if let Some(queue) = lock(&self.slots).by_response.get_mut(&key) {
            queue.retain(|other| !Arc::ptr_eq(other, slot));
        }
    }

    /// Gives the message back if no request waits for it.
    pub(crate) fn claim(&self, message: ReceivedMessage) -> Option<ReceivedMessage> {
        let Some(key) = ResponseKey::of_message(message.bytes()) else {
            return Some(message);
        };
        let slot = lock(&self.slots)
            .by_response
            .get_mut(&key)
            .and_then(VecDeque::pop_front);
        let Some(slot) = slot else {
            return Some(message);
        };
        slot.settle(SlotState::Filled(message));
        None
    }

    pub(crate) fn fail_all(&self) {
        let failed = {
            let mut slots = lock(&self.slots);
            slots.is_over = true;
            std::mem::take(&mut slots.by_response)
        };
        for slot in failed.into_values().flatten() {
            slot.settle(SlotState::Failed);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::transport::Transport;
    use std::sync::mpsc;

    const RESPONSE: ResponseKey = ResponseKey {
        endpoint_magic: 7,
        message_id: 2,
    };

    fn message(key: ResponseKey, payload: u8) -> Vec<u8> {
        let mut bytes = key.endpoint_magic.to_ne_bytes().to_vec();
        bytes.extend(key.message_id.to_ne_bytes());
        bytes.push(payload);
        bytes
    }

    fn payload(message: &ReceivedMessage) -> u8 {
        *message.bytes().last().unwrap()
    }

    struct Routed {
        transport: Transport,
        router: Arc<ResponseRouter>,
        arrivals: mpsc::Receiver<(usize, bool)>,
        peer: Transport,
    }

    fn routed() -> Routed {
        let (transport, handle) = Transport::create_paired().unwrap();
        let peer = Transport::from_handle(handle).unwrap();
        let router = Arc::new(ResponseRouter::default());
        transport.set_response_router(Arc::clone(&router));
        let (sender, arrivals) = mpsc::channel();
        transport.set_arrival_listener(Box::new(move |message_count, is_over| {
            let _ = sender.send((message_count, is_over));
        }));
        Routed {
            transport,
            router,
            arrivals,
            peer,
        }
    }

    #[test]
    fn a_response_goes_to_its_slot_and_is_not_told_of() {
        let routed = routed();
        let slot = routed.router.expect_response(RESPONSE).unwrap();
        let other = ResponseKey {
            message_id: 3,
            ..RESPONSE
        };
        routed.peer.post_message(message(other, 1), vec![]).unwrap();
        routed.peer.post_message(message(RESPONSE, 2), vec![]).unwrap();
        routed.peer.post_message(vec![3], vec![]).unwrap();
        assert_eq!(payload(&slot.wait().unwrap()), 2);
        assert_eq!(payload(&routed.transport.receive().unwrap()), 1);
        assert_eq!(payload(&routed.transport.receive().unwrap()), 3);
        let mut message_count = 0;
        while message_count < 2 {
            let (count, is_over) = routed.arrivals.recv().unwrap();
            assert!(!is_over);
            message_count += count;
        }
        assert_eq!(message_count, 2);
        assert!(routed.transport.take_incoming().0.is_empty());
    }

    #[test]
    fn responses_of_one_type_go_to_their_slots_in_order() {
        let routed = routed();
        let first = routed.router.expect_response(RESPONSE).unwrap();
        let second = routed.router.expect_response(RESPONSE).unwrap();
        routed.peer.post_message(message(RESPONSE, 1), vec![]).unwrap();
        routed.peer.post_message(message(RESPONSE, 2), vec![]).unwrap();
        assert_eq!(payload(&second.wait().unwrap()), 2);
        assert_eq!(payload(&first.wait().unwrap()), 1);
    }

    #[test]
    fn the_response_to_an_abandoned_request_is_dropped() {
        let routed = routed();
        let gave_up = routed.router.expect_response(RESPONSE).unwrap();
        gave_up.cancel();
        assert_eq!(gave_up.wait().err(), Some(WaitError::Cancelled));
        let abandoned = routed.router.expect_response(RESPONSE).unwrap();
        abandoned.cancel();
        let waiting = routed.router.expect_response(RESPONSE).unwrap();
        for number in 1..=3 {
            routed.peer.post_message(message(RESPONSE, number), vec![]).unwrap();
        }
        assert_eq!(payload(&waiting.wait().unwrap()), 3);
        assert!(routed.transport.take_incoming().0.is_empty());
    }

    #[test]
    fn cancelling_before_the_wait_fails_it_and_drops_the_late_response() {
        let routed = routed();
        let cancelled = routed.router.expect_response(RESPONSE).unwrap();
        cancelled.cancel();
        assert_eq!(cancelled.wait().err(), Some(WaitError::Cancelled));
        let waiting = routed.router.expect_response(RESPONSE).unwrap();
        for number in 1..=2 {
            routed.peer.post_message(message(RESPONSE, number), vec![]).unwrap();
        }
        assert_eq!(payload(&waiting.wait().unwrap()), 2);
        assert!(routed.transport.take_incoming().0.is_empty());
    }

    #[test]
    fn cancelling_ends_a_wait_that_is_under_way_and_drops_the_late_response() {
        let routed = routed();
        let cancelled = routed.router.expect_response(RESPONSE).unwrap();
        let waiter = std::thread::spawn({
            let cancelled = Arc::clone(&cancelled);
            move || cancelled.wait().map(|_| ())
        });
        while !cancelled.is_waited_on() {
            std::thread::yield_now();
        }
        cancelled.cancel();
        assert_eq!(waiter.join().unwrap().unwrap_err(), WaitError::Cancelled);
        let waiting = routed.router.expect_response(RESPONSE).unwrap();
        for number in 1..=2 {
            routed.peer.post_message(message(RESPONSE, number), vec![]).unwrap();
        }
        assert_eq!(payload(&waiting.wait().unwrap()), 2);
        assert!(routed.transport.take_incoming().0.is_empty());
    }

    #[test]
    fn cancelling_drops_a_response_that_arrived_and_was_not_taken() {
        let routed = routed();
        let cancelled = routed.router.expect_response(RESPONSE).unwrap();
        let waiting = routed.router.expect_response(RESPONSE).unwrap();
        for number in 1..=2 {
            routed.peer.post_message(message(RESPONSE, number), vec![]).unwrap();
        }
        // The second response is only there once the first is.
        assert_eq!(payload(&waiting.wait().unwrap()), 2);
        cancelled.cancel();
        assert_eq!(cancelled.wait().err(), Some(WaitError::Cancelled));
    }

    #[test]
    fn cancelling_after_the_response_was_taken_changes_nothing() {
        let routed = routed();
        let answered = routed.router.expect_response(RESPONSE).unwrap();
        routed.peer.post_message(message(RESPONSE, 1), vec![]).unwrap();
        assert_eq!(payload(&answered.wait().unwrap()), 1);
        answered.cancel();
        let waiting = routed.router.expect_response(RESPONSE).unwrap();
        routed.peer.post_message(message(RESPONSE, 2), vec![]).unwrap();
        assert_eq!(payload(&waiting.wait().unwrap()), 2);
    }

    #[test]
    fn a_request_that_was_not_sent_leaves_no_slot() {
        let routed = routed();
        let unsent = routed.router.expect_response(RESPONSE).unwrap();
        routed.router.forget(RESPONSE, &unsent);
        let sent = routed.router.expect_response(RESPONSE).unwrap();
        routed.peer.post_message(message(RESPONSE, 1), vec![]).unwrap();
        assert_eq!(payload(&sent.wait().unwrap()), 1);
    }

    #[test]
    fn the_peer_leaving_fails_the_slots_that_its_last_messages_did_not_fill() {
        let routed = routed();
        let answered = routed.router.expect_response(RESPONSE).unwrap();
        let unanswered = routed.router.expect_response(RESPONSE).unwrap();
        routed.peer.post_message(message(RESPONSE, 1), vec![]).unwrap();
        routed.peer.close_after_sending_all_pending_messages();
        assert_eq!(unanswered.wait().err(), Some(WaitError::Disconnected));
        assert_eq!(payload(&answered.wait().unwrap()), 1);
        assert!(routed.router.expect_response(RESPONSE).is_none());
    }

    #[test]
    fn closing_fails_the_slots() {
        let routed = routed();
        let slot = routed.router.expect_response(RESPONSE).unwrap();
        let waiter = std::thread::spawn(move || slot.wait().map(|_| ()));
        routed.transport.close();
        assert_eq!(waiter.join().unwrap().unwrap_err(), WaitError::Disconnected);
        assert!(routed.router.expect_response(RESPONSE).is_none());
    }

    #[test]
    fn a_router_set_after_the_peer_left_expects_nothing() {
        let (transport, handle) = Transport::create_paired().unwrap();
        drop(Transport::from_handle(handle).unwrap());
        assert!(transport.receive().is_none());
        let router = Arc::new(ResponseRouter::default());
        transport.set_response_router(Arc::clone(&router));
        assert!(router.expect_response(RESPONSE).is_none());
    }

    #[test]
    fn a_transport_without_a_router_queues_responses_for_its_owner() {
        let (transport, handle) = Transport::create_paired().unwrap();
        let peer = Transport::from_handle(handle).unwrap();
        peer.post_message(message(RESPONSE, 1), vec![]).unwrap();
        assert_eq!(payload(&transport.receive().unwrap()), 1);
    }
}
