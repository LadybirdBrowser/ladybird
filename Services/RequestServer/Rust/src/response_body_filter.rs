/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A filter of a response body: the UI process gets the body as it arrives, and writes what the client gets in its
//! place.

use crate::byte_queue::ByteQueue;
use std::cell::Cell;
use std::rc::Rc;

/// The most body bytes that go to the UI process in one message.
pub const CHUNK_SIZE: usize = 64 * 1024;
/// The most body bytes that the UI process has been sent and has yet to say it took. Also the most that wait to be
/// sent before the transfer pauses.
pub const WINDOW_SIZE: usize = 1024 * 1024;
/// The most of the original body that one filter keeps until it first writes.
pub const MAXIMUM_ORIGINAL_BODY_COPY_SIZE: usize = 16 * 1024 * 1024;
/// The most of the original bodies that all filters of the process keep together. No filter starts once they keep
/// this much.
pub const MAXIMUM_TOTAL_ORIGINAL_BODY_COPY_SIZE: usize = 256 * 1024 * 1024;
/// The most filtered bytes that may wait for the client to read them.
pub const MAXIMUM_BUFFERED_OUTPUT_SIZE: usize = 128 * 1024 * 1024;

/// Why a filter ended without the whole body, as response_body_filter_failed() of RequestServerControlClient.ipc
/// numbers it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FilterFailure {
    /// The response failed or stopped, or the filter could not start.
    Failed = 0,
    /// The response is a redirect, whose body goes to the client unfiltered.
    Redirected = 1,
    /// The filter kept as much of the body as it may without having written. The client gets the rest unfiltered.
    BodyTooLarge = 2,
    /// The filter wrote more than the client may be made to wait for, so the request failed.
    OutputTooLarge = 3,
}

/// How many bytes of original bodies the filters of the process keep, shared by all of them.
pub type OriginalBodyCopyBudget = Rc<Cell<usize>>;

pub struct ResponseBodyFilter {
    id: u64,
    budget: OriginalBodyCopyBudget,
    /// The body as it arrived, until the filter first writes. It is what the client gets if the filter goes away
    /// without having written, so that the client gets the response as if it had never been filtered. None once the
    /// filter wrote, or if the body grew past what may be kept.
    original_body: Option<Vec<u8>>,
    has_written: bool,
    /// What arrived and has yet to go to the UI process.
    pending_input: ByteQueue,
    /// What the UI process was sent and has yet to say it took. It goes to the client if the filter disconnects first.
    unacknowledged_input: ByteQueue,
    input_ended: bool,
    reported_end: bool,
}

impl ResponseBodyFilter {
    /// Returns None if the filters of the process already keep as much of the original bodies as they may.
    pub fn new(id: u64, budget: OriginalBodyCopyBudget) -> Option<Self> {
        if budget.get() >= MAXIMUM_TOTAL_ORIGINAL_BODY_COPY_SIZE {
            return None;
        }
        Some(Self {
            id,
            budget,
            original_body: Some(Vec::new()),
            has_written: false,
            pending_input: ByteQueue::default(),
            unacknowledged_input: ByteQueue::default(),
            input_ended: false,
            reported_end: false,
        })
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    /// Whether more of the body may arrive, or the transfer is to pause until the UI process takes some.
    pub fn wants_input(&self) -> bool {
        !self.input_ended && self.pending_input.len() < WINDOW_SIZE
    }

    /// Returns false, and takes nothing, if the filter has not written yet and the original body would grow past what
    /// may be kept. The filter then has to end, so that the client never gets a body whose start is missing.
    #[must_use]
    pub fn take_input(&mut self, bytes: &[u8]) -> bool {
        if self.input_ended || bytes.is_empty() {
            return true;
        }
        if let Some(original_body) = &mut self.original_body {
            let total = self.budget.get();
            if original_body.len() + bytes.len() > MAXIMUM_ORIGINAL_BODY_COPY_SIZE
                || total + bytes.len() > MAXIMUM_TOTAL_ORIGINAL_BODY_COPY_SIZE
            {
                return false;
            }
            original_body.extend_from_slice(bytes);
            self.budget.set(total + bytes.len());
        }
        self.pending_input.write(bytes);
        true
    }

    pub fn end_input(&mut self) {
        self.input_ended = true;
    }

    /// The next bytes to send to the UI process, if the window has room for any.
    pub fn next_chunk(&mut self) -> Option<Vec<u8>> {
        let room = WINDOW_SIZE - self.unacknowledged_input.len();
        let byte_count = self.pending_input.len().min(CHUNK_SIZE).min(room);
        if byte_count == 0 {
            return None;
        }
        let chunk = drain(&mut self.pending_input, byte_count);
        self.unacknowledged_input.write(&chunk);
        Some(chunk)
    }

    /// Whether the UI process is now to learn that it has been sent the whole body. True only once.
    pub fn should_report_end(&mut self) -> bool {
        if !self.input_ended || !self.pending_input.is_empty() || self.reported_end {
            return false;
        }
        self.reported_end = true;
        true
    }

    /// The UI process took bytes that it was sent. Returns false if it was not sent that many.
    pub fn acknowledge(&mut self, byte_count: usize) -> bool {
        if byte_count > self.unacknowledged_input.len() {
            return false;
        }
        drain(&mut self.unacknowledged_input, byte_count);
        true
    }

    /// The filter wrote, so what it writes is what the client gets from here on.
    pub fn did_write(&mut self) {
        self.has_written = true;
        self.drop_original_body();
    }

    /// Ends the filter so that the rest of the body flows to the client unchanged. Returns what the client gets right
    /// away: the original body if the filter never wrote, and otherwise what the UI process did not say it took, which
    /// it passes on itself, and what had yet to go to it.
    pub fn disconnect(mut self) -> Vec<u8> {
        if !self.has_written
            && let Some(original_body) = self.original_body.take()
        {
            self.budget.set(self.budget.get() - original_body.len());
            return original_body;
        }
        let byte_count = self.unacknowledged_input.len();
        let mut rest = drain(&mut self.unacknowledged_input, byte_count);
        let byte_count = self.pending_input.len();
        rest.extend(drain(&mut self.pending_input, byte_count));
        rest
    }

    fn drop_original_body(&mut self) {
        if let Some(original_body) = self.original_body.take() {
            self.budget.set(self.budget.get() - original_body.len());
        }
    }
}

fn drain(queue: &mut ByteQueue, byte_count: usize) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(byte_count);
    while bytes.len() < byte_count {
        let front = queue.front();
        let taken = front.len().min(byte_count - bytes.len());
        bytes.extend_from_slice(&front[..taken]);
        queue.consume(taken);
    }
    bytes
}

impl Drop for ResponseBodyFilter {
    fn drop(&mut self) {
        self.drop_original_body();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filter(budget: &OriginalBodyCopyBudget) -> ResponseBodyFilter {
        ResponseBodyFilter::new(1, budget.clone()).expect("the budget has room")
    }

    fn drain(filter: &mut ResponseBodyFilter) -> Vec<u8> {
        let mut sent = Vec::new();
        while let Some(chunk) = filter.next_chunk() {
            assert!(chunk.len() <= CHUNK_SIZE);
            sent.extend(chunk);
        }
        sent
    }

    #[test]
    fn sends_input_in_chunks_within_the_window() {
        let budget = OriginalBodyCopyBudget::default();
        let mut filter = filter(&budget);
        let body = vec![7u8; 3 * WINDOW_SIZE / 2];
        assert!(filter.take_input(&body[..WINDOW_SIZE]));
        assert!(!filter.wants_input());
        let sent = drain(&mut filter);
        assert_eq!(sent.len(), WINDOW_SIZE);
        assert!(filter.wants_input());
        assert!(filter.take_input(&body[WINDOW_SIZE..]));
        assert!(filter.next_chunk().is_none());
        assert!(filter.acknowledge(CHUNK_SIZE));
        assert_eq!(filter.next_chunk().map(|chunk| chunk.len()), Some(CHUNK_SIZE));
        assert!(!filter.acknowledge(WINDOW_SIZE + 1));
    }

    #[test]
    fn reports_the_end_once_after_all_input_was_sent() {
        let budget = OriginalBodyCopyBudget::default();
        let mut filter = filter(&budget);
        assert!(filter.take_input(b"abc"));
        filter.end_input();
        assert!(!filter.wants_input());
        assert!(!filter.should_report_end());
        assert_eq!(drain(&mut filter), b"abc");
        assert!(filter.should_report_end());
        assert!(!filter.should_report_end());
    }

    #[test]
    fn disconnect_before_any_write_gives_the_whole_original_body() {
        let budget = OriginalBodyCopyBudget::default();
        let mut filter = filter(&budget);
        assert!(filter.take_input(b"hello "));
        assert_eq!(drain(&mut filter), b"hello ");
        assert!(filter.take_input(b"world"));
        assert_eq!(budget.get(), 11);
        assert_eq!(filter.disconnect(), b"hello world");
        assert_eq!(budget.get(), 0);
    }

    #[test]
    fn disconnect_after_a_write_gives_what_was_not_acknowledged_in_order() {
        let budget = OriginalBodyCopyBudget::default();
        let mut filter = filter(&budget);
        assert!(filter.take_input(b"hello "));
        assert!(filter.take_input(b"big "));
        assert_eq!(drain(&mut filter), b"hello big ");
        filter.did_write();
        assert_eq!(budget.get(), 0);
        assert!(filter.take_input(b"world"));
        assert_eq!(budget.get(), 0);
        // NB: The UI process took "hello " only. The rest that it was sent may still be on its way to it.
        assert!(filter.acknowledge(6));
        assert_eq!(filter.disconnect(), b"big world");
    }

    #[test]
    fn disconnect_after_a_write_gives_each_byte_that_was_not_acknowledged_once() {
        let body: Vec<u8> = (0..3 * CHUNK_SIZE + 5).map(|index| index as u8).collect();
        for acknowledged in [0, 1, CHUNK_SIZE, CHUNK_SIZE + 3, 3 * CHUNK_SIZE + 5] {
            for taken in [0, CHUNK_SIZE / 2, 3 * CHUNK_SIZE + 5] {
                let budget = OriginalBodyCopyBudget::default();
                let mut filter = filter(&budget);
                assert!(filter.take_input(&body[..taken]));
                let sent = drain(&mut filter);
                assert!(filter.take_input(&body[taken..]));
                filter.did_write();
                let acknowledged = acknowledged.min(sent.len());
                assert!(filter.acknowledge(acknowledged));
                assert_eq!(filter.disconnect(), &body[acknowledged..]);
            }
        }
    }

    #[test]
    fn refuses_input_past_the_cap_of_the_original_body_until_it_writes() {
        let budget = OriginalBodyCopyBudget::default();
        let mut filter = filter(&budget);
        let chunk = vec![1u8; WINDOW_SIZE];
        for _ in 0..MAXIMUM_ORIGINAL_BODY_COPY_SIZE / WINDOW_SIZE {
            assert!(filter.take_input(&chunk));
            drain(&mut filter);
            assert!(filter.acknowledge(WINDOW_SIZE));
        }
        assert_eq!(budget.get(), MAXIMUM_ORIGINAL_BODY_COPY_SIZE);
        assert!(!filter.take_input(b"x"));
        assert_eq!(budget.get(), MAXIMUM_ORIGINAL_BODY_COPY_SIZE);
        assert_eq!(filter.disconnect().len(), MAXIMUM_ORIGINAL_BODY_COPY_SIZE);
        assert_eq!(budget.get(), 0);

        let mut filter = self::filter(&budget);
        filter.did_write();
        for _ in 0..=MAXIMUM_ORIGINAL_BODY_COPY_SIZE / WINDOW_SIZE {
            assert!(filter.take_input(&chunk));
            drain(&mut filter);
            assert!(filter.acknowledge(WINDOW_SIZE));
        }
    }

    #[test]
    fn no_filter_starts_once_the_process_keeps_its_total() {
        let budget = OriginalBodyCopyBudget::default();
        budget.set(MAXIMUM_TOTAL_ORIGINAL_BODY_COPY_SIZE - 2);
        let mut filter = filter(&budget);
        assert!(!filter.take_input(b"abc"));
        assert_eq!(budget.get(), MAXIMUM_TOTAL_ORIGINAL_BODY_COPY_SIZE - 2);
        budget.set(MAXIMUM_TOTAL_ORIGINAL_BODY_COPY_SIZE);
        assert!(ResponseBodyFilter::new(2, budget.clone()).is_none());
    }

    #[test]
    fn dropping_a_filter_gives_back_its_copy() {
        let budget = OriginalBodyCopyBudget::default();
        let mut filter = filter(&budget);
        assert!(filter.take_input(b"abc"));
        assert_eq!(budget.get(), 3);
        drop(filter);
        assert_eq!(budget.get(), 0);
    }
}
