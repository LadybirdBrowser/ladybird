/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::collections::HashMap;
use std::collections::hash_map::Entry;
#[cfg(all(test, unix))]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use crate::connection::CallError;
use crate::receive_queue::ReceivedMessage;
use crate::transport::{lock, time_remaining_until, wait, wait_for};
use crate::wire::{ABANDONED_REQUEST_MESSAGE_ID, DecodeError, EndpointMessage, MessageHeader};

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
        MessageHeader::read(bytes).map(Self::of_header)
    }

    fn of_header(header: MessageHeader) -> Self {
        Self {
            endpoint_magic: header.endpoint_magic,
            message_id: header.message_id,
        }
    }
}

enum SlotState {
    Waiting,
    Filled(ReceivedMessage),
    Failed,
    Abandoned,
    Cancelled,
    Taken,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum WaitError {
    Disconnected,
    /// The peer let go of the request without answering it.
    Abandoned,
    TimedOut,
    Cancelled,
}

/// Where the response to one synchronous request arrives.
pub(crate) struct ResponseSlot {
    request_id: u64,
    key: ResponseKey,
    state: Mutex<SlotState>,
    settled: Condvar,
    #[cfg(all(test, unix))]
    is_waited_on: AtomicBool,
}

impl ResponseSlot {
    fn new(request_id: u64, key: ResponseKey) -> Self {
        Self {
            request_id,
            key,
            state: Mutex::new(SlotState::Waiting),
            settled: Condvar::new(),
            #[cfg(all(test, unix))]
            is_waited_on: AtomicBool::new(false),
        }
    }

    /// The number the request has to be sent with.
    pub(crate) fn request_id(&self) -> u64 {
        self.request_id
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
            SlotState::Abandoned => Some(Err(WaitError::Abandoned)),
            SlotState::Cancelled => Some(Err(WaitError::Cancelled)),
            SlotState::Waiting => {
                *state = SlotState::Waiting;
                None
            }
        }
    }

    /// Blocks until the response arrives, the connection is over, or the wait is cancelled.
    pub(crate) fn wait(&self) -> Result<ReceivedMessage, WaitError> {
        self.wait_until(None)
    }

    pub(crate) fn wait_until(&self, deadline: Option<ak::time::MonotonicTime>) -> Result<ReceivedMessage, WaitError> {
        let mut state = lock(&self.state);
        loop {
            if let Some(outcome) = Self::take_outcome(&mut state) {
                return outcome;
            }
            #[cfg(all(test, unix))]
            self.is_waited_on.store(true, Ordering::Release);
            state = match deadline {
                Some(deadline) => {
                    let Some(remaining) = time_remaining_until(deadline) else {
                        *state = SlotState::Cancelled;
                        return Err(WaitError::TimedOut);
                    };
                    wait_for(&self.settled, state, remaining).0
                }
                None => wait(&self.settled, state),
            };
        }
    }

    // Whether a thread is blocked in wait(), which sets the flag under the lock that it only gives up to block.
    #[cfg(all(test, unix))]
    fn is_waited_on(&self) -> bool {
        let _state = lock(&self.state);
        self.is_waited_on.load(Ordering::Acquire)
    }

    /// Ends the wait of whatever waits on the slot, or will, unless it has taken the response already. Any thread may
    /// call this. The router keeps the slot, so the response is dropped when it arrives, as is one that arrived and was
    /// not taken yet.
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

/// Gets the response to an asynchronous request, or why there is none, and answers whether the response decoded.
pub(crate) type ResponseCallback =
    Box<dyn FnOnce(Result<ReceivedMessage, CallError>) -> Result<(), DecodeError> + Send>;

/// An asynchronous request whose response has not come.
pub(crate) struct PendingCall {
    key: ResponseKey,
    // None once the request was cancelled. The peer still answers it, or lets go of it.
    pub(crate) on_response: Option<ResponseCallback>,
}

enum Waiting {
    Thread(Arc<ResponseSlot>),
    Call(PendingCall),
}

impl Waiting {
    fn expects(&self, response: MessageHeader) -> bool {
        let key = match self {
            Self::Thread(slot) => slot.key,
            Self::Call(call) => call.key,
        };
        key.endpoint_magic == response.endpoint_magic
            && [key.message_id, ABANDONED_REQUEST_MESSAGE_ID].contains(&response.message_id)
    }
}

#[derive(Default)]
struct Slots {
    by_request: HashMap<u64, Waiting>,
    last_request_id: u64,
    is_over: bool,
}

/// Takes the responses to synchronous requests out of what arrives on a transport, before the transport's owner sees
/// it. A response carries the number of its request, which names what waits for it. It also keeps the callbacks of the
/// asynchronous requests, whose responses it leaves for the dispatcher to take there.
#[derive(Default)]
pub(crate) struct ResponseRouter {
    slots: Mutex<Slots>,
}

impl ResponseRouter {
    /// None once the connection is over.
    pub(crate) fn expect_response(&self, key: ResponseKey) -> Option<Arc<ResponseSlot>> {
        let mut slots = lock(&self.slots);
        if slots.is_over {
            return None;
        }
        slots.last_request_id += 1;
        let slot = Arc::new(ResponseSlot::new(slots.last_request_id, key));
        slots
            .by_request
            .insert(slot.request_id, Waiting::Thread(Arc::clone(&slot)));
        Some(slot)
    }

    /// As `expect_response()`, for a response that the dispatcher takes to the callback. Answers with the number the
    /// request has to be sent with.
    pub(crate) fn expect_call(&self, key: ResponseKey, on_response: ResponseCallback) -> Result<u64, ResponseCallback> {
        let mut slots = lock(&self.slots);
        if slots.is_over {
            return Err(on_response);
        }
        slots.last_request_id += 1;
        let request_id = slots.last_request_id;
        let call = PendingCall {
            key,
            on_response: Some(on_response),
        };
        slots.by_request.insert(request_id, Waiting::Call(call));
        Ok(request_id)
    }

    /// The callback of an asynchronous request that was never sent, unless the end of the connection has taken it.
    pub(crate) fn take_back_call(&self, request_id: u64) -> Option<ResponseCallback> {
        match lock(&self.slots).by_request.remove(&request_id)? {
            Waiting::Call(call) => call.on_response,
            Waiting::Thread(_) => None,
        }
    }

    /// The callback of an asynchronous request that nothing waits for any longer, unless it is answered already.
    pub(crate) fn cancel_call(&self, request_id: u64) -> Option<ResponseCallback> {
        match lock(&self.slots).by_request.get_mut(&request_id)? {
            Waiting::Call(call) => call.on_response.take(),
            Waiting::Thread(_) => None,
        }
    }

    pub(crate) fn unanswered_request_count(&self) -> usize {
        lock(&self.slots).by_request.len()
    }

    /// Removes what waits for the response to a request that was never sent.
    pub(crate) fn forget(&self, request_id: u64) {
        let forgotten = lock(&self.slots).by_request.remove(&request_id);
        drop(forgotten);
    }

    /// The asynchronous request that a response with this header answers, if any.
    pub(crate) fn take_call(&self, response: MessageHeader) -> Option<PendingCall> {
        match lock(&self.slots).by_request.entry(response.request_id) {
            Entry::Occupied(waiting) if waiting.get().expects(response) => match waiting.remove() {
                Waiting::Call(call) => Some(call),
                Waiting::Thread(_) => None,
            },
            _ => None,
        }
    }

    /// The callbacks of the asynchronous requests that get no response as the connection is over, in the order the
    /// requests were made.
    pub(crate) fn take_all_calls(&self) -> Vec<ResponseCallback> {
        let mut slots = lock(&self.slots);
        slots.is_over = true;
        let mut calls: Vec<_> = slots
            .by_request
            .extract_if(|_, waiting| matches!(waiting, Waiting::Call(_)))
            .collect();
        calls.sort_unstable_by_key(|(request_id, _)| *request_id);
        calls
            .into_iter()
            .filter_map(|(_, waiting)| match waiting {
                Waiting::Call(call) => call.on_response,
                Waiting::Thread(_) => None,
            })
            .collect()
    }

    /// Gives the message back if no thread waits for it.
    pub(crate) fn claim(&self, message: ReceivedMessage) -> Option<ReceivedMessage> {
        let Some(header) = MessageHeader::read(message.bytes()) else {
            return Some(message);
        };
        // NB: The peer numbers its own requests, which can have the number of one of ours.
        let slot = match lock(&self.slots).by_request.entry(header.request_id) {
            Entry::Occupied(waiting)
                if matches!(waiting.get(), Waiting::Thread(_)) && waiting.get().expects(header) =>
            {
                waiting.remove()
            }
            _ => return Some(message),
        };
        if let Waiting::Thread(slot) = slot {
            slot.settle(if header.message_id == ABANDONED_REQUEST_MESSAGE_ID {
                SlotState::Abandoned
            } else {
                SlotState::Filled(message)
            });
        }
        None
    }

    pub(crate) fn fail_all(&self) {
        let failed = {
            let mut slots = lock(&self.slots);
            slots.is_over = true;
            // NB: The dispatcher fails the asynchronous ones, on its own thread.
            slots
                .by_request
                .extract_if(|_, waiting| matches!(waiting, Waiting::Thread(_)))
                .collect::<Vec<_>>()
        };
        for (_, waiting) in failed {
            if let Waiting::Thread(slot) = waiting {
                slot.settle(SlotState::Failed);
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::transport::Transport;
    use crate::wire::Encoder;
    use std::sync::mpsc;

    const RESPONSE: ResponseKey = ResponseKey {
        endpoint_magic: 7,
        message_id: 2,
    };

    fn message(key: ResponseKey, request_id: u64, payload: u8) -> Vec<u8> {
        let header = MessageHeader {
            endpoint_magic: key.endpoint_magic,
            message_id: key.message_id,
            request_id,
        };
        let mut encoder = Encoder::new();
        encoder.encode(&header).unwrap();
        encoder.encode(&payload).unwrap();
        encoder.finish().0
    }

    fn response_to(slot: &ResponseSlot, payload: u8) -> Vec<u8> {
        message(RESPONSE, slot.request_id(), payload)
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
    fn replies_must_match_the_connection_and_the_question_and_can_only_be_taken_once() {
        let first = ResponseRouter::default();
        let second = ResponseRouter::default();
        let (sender, receiver) = mpsc::channel::<()>();
        let callback = Box::new(move |_| {
            drop(sender);
            Ok(())
        });
        let response = MessageHeader {
            request_id: first.expect_call(RESPONSE, callback).ok().unwrap(),
            endpoint_magic: RESPONSE.endpoint_magic,
            message_id: RESPONSE.message_id,
        };
        assert!(second.take_call(response).is_none());
        assert!(
            first
                .take_call(MessageHeader {
                    message_id: 3,
                    ..response
                })
                .is_none()
        );
        let reply = first.take_call(response).unwrap();
        assert!(first.take_call(response).is_none());
        assert_eq!(receiver.try_recv(), Err(mpsc::TryRecvError::Empty));
        drop(reply);
        assert_eq!(receiver.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    }

    #[test]
    fn a_response_goes_to_its_slot_and_is_not_told_of() {
        let routed = routed();
        let slot = routed.router.expect_response(RESPONSE).unwrap();
        let other = ResponseKey {
            message_id: 3,
            ..RESPONSE
        };
        routed
            .peer
            .post_message(message(other, slot.request_id(), 1), vec![])
            .unwrap();
        routed.peer.post_message(response_to(&slot, 2), vec![]).unwrap();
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
    fn responses_go_to_the_slots_of_their_requests_in_any_order() {
        let routed = routed();
        let first = routed.router.expect_response(RESPONSE).unwrap();
        let second = routed.router.expect_response(RESPONSE).unwrap();
        routed.peer.post_message(response_to(&second, 2), vec![]).unwrap();
        routed.peer.post_message(response_to(&first, 1), vec![]).unwrap();
        assert_eq!(payload(&first.wait().unwrap()), 1);
        assert_eq!(payload(&second.wait().unwrap()), 2);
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
        for (slot, number) in [(&gave_up, 1), (&abandoned, 2), (&waiting, 3)] {
            routed.peer.post_message(response_to(slot, number), vec![]).unwrap();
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
        for (slot, number) in [(&cancelled, 1), (&waiting, 2)] {
            routed.peer.post_message(response_to(slot, number), vec![]).unwrap();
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
        for (slot, number) in [(&cancelled, 1), (&waiting, 2)] {
            routed.peer.post_message(response_to(slot, number), vec![]).unwrap();
        }
        assert_eq!(payload(&waiting.wait().unwrap()), 2);
        assert!(routed.transport.take_incoming().0.is_empty());
    }

    #[test]
    fn cancelling_drops_a_response_that_arrived_and_was_not_taken() {
        let routed = routed();
        let cancelled = routed.router.expect_response(RESPONSE).unwrap();
        let waiting = routed.router.expect_response(RESPONSE).unwrap();
        for (slot, number) in [(&cancelled, 1), (&waiting, 2)] {
            routed.peer.post_message(response_to(slot, number), vec![]).unwrap();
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
        routed.peer.post_message(response_to(&answered, 1), vec![]).unwrap();
        assert_eq!(payload(&answered.wait().unwrap()), 1);
        answered.cancel();
        let waiting = routed.router.expect_response(RESPONSE).unwrap();
        routed.peer.post_message(response_to(&waiting, 2), vec![]).unwrap();
        assert_eq!(payload(&waiting.wait().unwrap()), 2);
    }

    #[test]
    fn a_request_that_was_not_sent_leaves_no_slot() {
        let routed = routed();
        let unsent = routed.router.expect_response(RESPONSE).unwrap();
        routed.router.forget(unsent.request_id());
        let sent = routed.router.expect_response(RESPONSE).unwrap();
        assert_ne!(sent.request_id(), unsent.request_id());
        routed.peer.post_message(response_to(&sent, 1), vec![]).unwrap();
        assert_eq!(payload(&sent.wait().unwrap()), 1);
    }

    #[test]
    fn the_peer_leaving_fails_the_slots_that_its_last_messages_did_not_fill() {
        let routed = routed();
        let answered = routed.router.expect_response(RESPONSE).unwrap();
        let unanswered = routed.router.expect_response(RESPONSE).unwrap();
        routed.peer.post_message(response_to(&answered, 1), vec![]).unwrap();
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
        peer.post_message(message(RESPONSE, 1, 1), vec![]).unwrap();
        assert_eq!(payload(&transport.receive().unwrap()), 1);
    }
}
