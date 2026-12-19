/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use std::sync::mpsc;

fn category_of<T>(result: DecoderErrorOr<T>) -> DecoderErrorCategory {
    result.err().unwrap().category()
}

#[test]
fn decodes_come_out_completed_in_the_order_they_were_submitted_in() {
    let mut queue = DecodeCompletionQueue::<u32, u32>::new();
    queue.start("Completion", Box::new(|pending| Ok(*pending * 2))).unwrap();
    assert_eq!(
        category_of(queue.take_completed(false)),
        DecoderErrorCategory::NeedsMoreInput
    );

    for pending in 1..=3 {
        queue.enqueue(pending);
    }
    queue.enqueue_end_of_stream();
    for pending in 1..=3 {
        assert_eq!(queue.take_completed(true).unwrap(), pending * 2);
    }
    assert_eq!(
        category_of(queue.take_completed(true)),
        DecoderErrorCategory::EndOfStream
    );
    assert!(!queue.has_any_decode_in_progress());
    queue.stop();
}

#[test]
fn a_failure_is_reported_once_in_its_place_among_the_decodes() {
    let mut queue = DecodeCompletionQueue::<u32, u32>::new();
    queue
        .start(
            "Completion",
            Box::new(|pending| {
                if *pending == 2 {
                    return Err(DecoderError::with_description(DecoderErrorCategory::Corrupted, "Bad"));
                }
                Ok(*pending)
            }),
        )
        .unwrap();
    for pending in 1..=3 {
        queue.enqueue(pending);
    }
    queue.wait_until_decodes_in_progress_are_fewer_than(1);
    assert_eq!(queue.take_completed(true).unwrap(), 1);
    assert_eq!(category_of(queue.take_completed(true)), DecoderErrorCategory::Corrupted);
    assert_eq!(queue.take_completed(true).unwrap(), 3);
    assert_eq!(
        category_of(queue.take_completed(false)),
        DecoderErrorCategory::NeedsMoreInput
    );
    queue.stop();
}

#[test]
fn a_recorded_failure_comes_out_after_the_decodes_enqueued_before_it() {
    let (started_sender, started) = mpsc::channel();
    let (finish, finish_receiver) = mpsc::channel::<()>();
    let mut queue = DecodeCompletionQueue::<u32, u32>::new();
    queue
        .start(
            "Completion",
            Box::new(move |pending| {
                started_sender.send(*pending).unwrap();
                finish_receiver.recv().unwrap();
                Ok(*pending)
            }),
        )
        .unwrap();

    queue.enqueue(1);
    assert_eq!(started.recv().unwrap(), 1);
    queue.record_failure(DecoderError::with_description(DecoderErrorCategory::Corrupted, "First"));
    queue.enqueue(2);
    queue.enqueue(3);
    queue.record_failure(DecoderError::with_description(DecoderErrorCategory::Invalid, "Second"));
    for _ in 1..=3 {
        finish.send(()).unwrap();
    }

    assert_eq!(queue.take_completed(true).unwrap(), 1);
    assert_eq!(category_of(queue.take_completed(true)), DecoderErrorCategory::Corrupted);
    assert_eq!(queue.take_completed(true).unwrap(), 2);
    assert_eq!(queue.take_completed(true).unwrap(), 3);
    assert_eq!(category_of(queue.take_completed(true)), DecoderErrorCategory::Invalid);
    assert_eq!(
        category_of(queue.take_completed(false)),
        DecoderErrorCategory::NeedsMoreInput
    );
    queue.stop();
}

#[test]
fn recorded_failures_are_not_counted_as_decodes() {
    let (finish, finish_receiver) = mpsc::channel::<()>();
    let mut queue = DecodeCompletionQueue::<u32, u32>::new();
    queue
        .start(
            "Completion",
            Box::new(move |pending| {
                finish_receiver.recv().unwrap();
                Ok(*pending)
            }),
        )
        .unwrap();

    queue.enqueue(1);
    queue.record_failure(DecoderError::with_description(
        DecoderErrorCategory::Corrupted,
        "Failure",
    ));
    assert_eq!(queue.uncollected_count(), 1);
    queue.wait_until_decodes_in_progress_are_fewer_than(2);
    finish.send(()).unwrap();
    queue.wait_until_decodes_in_progress_are_fewer_than(1);
    assert_eq!(queue.uncollected_count(), 1);

    assert_eq!(queue.take_completed(true).unwrap(), 1);
    assert_eq!(category_of(queue.take_completed(true)), DecoderErrorCategory::Corrupted);
    assert!(!queue.has_any_decode_in_progress());
    queue.stop();
}

#[test]
fn discarding_forgets_the_decode_being_completed() {
    let (started_sender, started) = mpsc::channel();
    let (finish, finish_receiver) = mpsc::channel::<()>();
    let (completion_sender, completions) = mpsc::channel();

    let mut queue = DecodeCompletionQueue::<u32, u32>::new();
    let completion_sender = Mutex::new(completion_sender);
    queue.set_decode_completed_callback(Some(Box::new(move |completion| {
        let _ = completion_sender.lock().unwrap().send(completion);
    })));
    queue
        .start(
            "Completion",
            Box::new(move |pending| {
                started_sender.send(*pending).unwrap();
                finish_receiver.recv().unwrap();
                Ok(*pending)
            }),
        )
        .unwrap();

    queue.enqueue(1);
    queue.enqueue(2);
    assert_eq!(started.recv().unwrap(), 1);
    assert_eq!(queue.uncollected_count(), 2);
    assert_eq!(queue.discard_all(), [2]);
    finish.send(()).unwrap();
    assert_eq!(completions.recv().unwrap(), DecodeCompletion::ProducedNothing);
    assert_eq!(
        category_of(queue.take_completed(false)),
        DecoderErrorCategory::NeedsMoreInput
    );
    assert!(!queue.has_any_decode_in_progress());

    queue.enqueue(3);
    assert_eq!(started.recv().unwrap(), 3);
    finish.send(()).unwrap();
    assert_eq!(completions.recv().unwrap(), DecodeCompletion::ProducedOutput);
    assert_eq!(queue.take_completed(false).unwrap(), 3);
    queue.stop();
}
