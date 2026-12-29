/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::color::color_metadata::ColorMetadata;
use crate::gfx::IntSize;
use crate::subsampling::Subsampling;
use crate::test_support::create_test_frame_pixels;
use crate::video_frame_metadata::VideoFrameMetadata;
use crate::video_frame_pool::{VideoFrameReleaseCallback, create_received_video_frame};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

// A frame as the consumer receives it, which counts its release.
pub(crate) fn create_received_frame(
    timestamp: Duration,
    on_release: Option<VideoFrameReleaseCallback>,
) -> Arc<VideoFrame> {
    let metadata = VideoFrameMetadata {
        timestamp,
        duration: Duration::from_milliseconds(100),
        size: IntSize::new(2, 2),
        bit_depth: 8,
        subsampling: Subsampling::yuv420(),
        color_metadata: ColorMetadata::default(),
        alpha_type: None,
        attached_alpha_bit_depth: None,
    };
    create_received_video_frame(&metadata, create_test_frame_pixels(), None, 1, on_release).unwrap()
}

pub(crate) fn make_consumer_delegates(upstream_seeks: &Arc<AtomicUsize>) -> Delegates {
    let upstream_seeks = upstream_seeks.clone();
    Delegates {
        request_start: Box::new(|| {}),
        request_suspend: Box::new(|| {}),
        request_seek: Box::new(move |_, _, _| {
            upstream_seeks.fetch_add(1, Ordering::SeqCst);
        }),
    }
}

// Gives a consumer four frames at 1.0s..1.3s under seek 0, to exercise the seek fast path deterministically. Each frame
// runs the given callback, which must outlive them, once it is released.
fn give_lookahead(consumer: &RemoteVideoProducer, on_release: Option<Arc<dyn Fn() + Send + Sync>>) {
    for i in 0..4u64 {
        let on_release = on_release.clone();
        consumer.receive_frame(
            i + 1,
            0,
            create_received_frame(
                Duration::from_milliseconds(1000 + (i as i64 * 100)),
                Some(Box::new(move || {
                    if let Some(on_release) = on_release {
                        on_release();
                    }
                })),
            ),
        );
    }
}

// A forward seek landing inside the received lookahead is resolved locally; a seek past it re-fetches.
#[test]
fn consumer_resolves_forward_seeks_within_the_lookahead() {
    let upstream_seeks = Arc::new(AtomicUsize::new(0));
    let consumer = RemoteVideoProducer::create(make_consumer_delegates(&upstream_seeks));
    give_lookahead(&consumer, None);

    consumer.seek(Duration::from_milliseconds(1200), InvalidateHeldData::No);
    assert_eq!(upstream_seeks.load(Ordering::SeqCst), 0);

    consumer.seek(Duration::from_milliseconds(3000), InvalidateHeldData::No);
    assert_eq!(upstream_seeks.load(Ordering::SeqCst), 1);
}

// A backward seek leaves the lookahead behind, so it must re-fetch upstream.
#[test]
fn consumer_sends_backward_seeks_upstream() {
    let upstream_seeks = Arc::new(AtomicUsize::new(0));
    let consumer = RemoteVideoProducer::create(make_consumer_delegates(&upstream_seeks));
    give_lookahead(&consumer, None);

    consumer.seek(Duration::from_milliseconds(500), InvalidateHeldData::No);
    assert_eq!(upstream_seeks.load(Ordering::SeqCst), 1);
}

// The seek must reach upstream before the stale frames are released, naming the newest frame received so far, and a
// frame of the new seek that arrives in between must be kept.
#[test]
fn consumer_requests_seeks_before_releasing_stale_frames() {
    let events: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
    let requested_newest_received_lend_id: Arc<Mutex<Option<u64>>> = Arc::new(Mutex::new(None));
    let consumer_slot: Arc<OnceLock<Arc<RemoteVideoProducer>>> = Arc::new(OnceLock::new());
    let delegates = Delegates {
        request_start: Box::new(|| {}),
        request_suspend: Box::new(|| {}),
        request_seek: {
            let events = events.clone();
            let requested_newest_received_lend_id = requested_newest_received_lend_id.clone();
            let consumer_slot = Arc::downgrade(&consumer_slot);
            Box::new(move |_, _, newest_received_lend_id| {
                events.lock().unwrap().push("seek");
                *requested_newest_received_lend_id.lock().unwrap() = Some(newest_received_lend_id);
                let consumer_slot = consumer_slot.upgrade().unwrap();
                consumer_slot.get().unwrap().receive_frame(
                    5,
                    1,
                    create_received_frame(Duration::from_milliseconds(500), None),
                );
            })
        },
    };
    let consumer = RemoteVideoProducer::create(delegates);
    assert!(consumer_slot.set(consumer.clone()).is_ok());
    let on_release: Arc<dyn Fn() + Send + Sync> = {
        let events = events.clone();
        Arc::new(move || events.lock().unwrap().push("release"))
    };
    give_lookahead(&consumer, Some(on_release));

    consumer.seek(Duration::from_milliseconds(500), InvalidateHeldData::No);

    assert_eq!(
        *events.lock().unwrap(),
        ["seek", "release", "release", "release", "release"]
    );
    assert_eq!(*requested_newest_received_lend_id.lock().unwrap(), Some(4));
    let output = consumer.peek();
    assert_eq!(output.status, PipelineStatus::HaveData);
    assert_eq!(output.frame.unwrap().timestamp(), Duration::from_milliseconds(500));
}

// With the end of stream received, no frames exist beyond the lookahead for the producer to
// re-emit, so a seek past the end must resolve locally instead of discarding the queued tail.
#[test]
fn consumer_resolves_seeks_past_the_end_of_stream_locally() {
    let upstream_seeks = Arc::new(AtomicUsize::new(0));
    let consumer = RemoteVideoProducer::create(make_consumer_delegates(&upstream_seeks));
    give_lookahead(&consumer, None);
    consumer.receive_status(PipelineStatus::EndOfStream, 0, 0);

    consumer.seek(Duration::from_milliseconds(3000), InvalidateHeldData::No);
    assert_eq!(upstream_seeks.load(Ordering::SeqCst), 0);

    // Backward seeks below the queued tail still re-fetch, end of stream or not.
    consumer.seek(Duration::from_milliseconds(500), InvalidateHeldData::No);
    assert_eq!(upstream_seeks.load(Ordering::SeqCst), 1);
}

// Observing a suspended edge must release every queued frame, so that the suspended producer's storage is actually
// reclaimed; resuming demand-seeks past those frames anyway.
#[test]
fn consumer_releases_queued_frames_on_suspension() {
    let upstream_seeks = Arc::new(AtomicUsize::new(0));
    let released_frames = Arc::new(AtomicUsize::new(0));
    let on_release: Arc<dyn Fn() + Send + Sync> = {
        let released_frames = released_frames.clone();
        Arc::new(move || {
            released_frames.fetch_add(1, Ordering::SeqCst);
        })
    };
    let consumer = RemoteVideoProducer::create(make_consumer_delegates(&upstream_seeks));
    give_lookahead(&consumer, Some(on_release));

    consumer.receive_status(PipelineStatus::Suspended, 0, 0);

    assert_eq!(released_frames.load(Ordering::SeqCst), 4);
    let output = consumer.peek();
    assert!(output.frame.is_none());
    assert_eq!(output.status, PipelineStatus::Suspended);
}

// Frames lent under a seek the consumer has moved past are released as they arrive, and so are frames past the
// queue's limit, so that a peer cannot make the consumer hold its storage without end.
#[test]
fn consumer_releases_frames_it_does_not_queue() {
    let upstream_seeks = Arc::new(AtomicUsize::new(0));
    let released_frames = Arc::new(AtomicUsize::new(0));
    let consumer = RemoteVideoProducer::create(make_consumer_delegates(&upstream_seeks));
    let counting_release = || -> Option<VideoFrameReleaseCallback> {
        let released_frames = released_frames.clone();
        Some(Box::new(move || {
            released_frames.fetch_add(1, Ordering::SeqCst);
        }))
    };

    consumer.seek(Duration::from_seconds(5), InvalidateHeldData::No);
    consumer.receive_frame(1, 0, create_received_frame(Duration::zero(), counting_release()));
    assert_eq!(released_frames.load(Ordering::SeqCst), 1);
    assert_eq!(consumer.peek().status, PipelineStatus::Pending);

    for i in 0..(RemoteVideoProducer::MAX_QUEUED_FRAME_COUNT as u64 + 2) {
        consumer.receive_frame(
            i + 2,
            1,
            create_received_frame(Duration::from_milliseconds(5000 + i as i64), counting_release()),
        );
    }
    assert_eq!(released_frames.load(Ordering::SeqCst), 3);
}

#[test]
fn a_consumer_that_stopped_consuming_holds_and_reports_nothing() {
    let upstream_seeks = Arc::new(AtomicUsize::new(0));
    let released_frames = Arc::new(AtomicUsize::new(0));
    let on_release: Arc<dyn Fn() + Send + Sync> = {
        let released_frames = released_frames.clone();
        Arc::new(move || {
            released_frames.fetch_add(1, Ordering::SeqCst);
        })
    };
    let consumer = RemoteVideoProducer::create(make_consumer_delegates(&upstream_seeks));
    let wakes = Arc::new(AtomicUsize::new(0));
    let counted_wakes = wakes.clone();
    consumer.set_wake_handler(Some(Box::new(move || {
        counted_wakes.fetch_add(1, Ordering::SeqCst);
    })));
    give_lookahead(&consumer, Some(on_release.clone()));
    consumer.receive_status(PipelineStatus::EndOfStream, 0, 9);
    assert_eq!(wakes.load(Ordering::SeqCst), 5);
    assert_eq!(consumer.peek().checkpoint, 9);

    consumer.stop_consuming();
    assert_eq!(released_frames.load(Ordering::SeqCst), 4);
    give_lookahead(&consumer, Some(on_release));
    assert_eq!(released_frames.load(Ordering::SeqCst), 8);
    consumer.receive_status(PipelineStatus::Error, 0, 10);
    consumer.notify_clock_resumed();
    consumer.seek(Duration::zero(), InvalidateHeldData::Yes);
    consumer.consume();
    assert_eq!(wakes.load(Ordering::SeqCst), 5);
    assert_eq!(upstream_seeks.load(Ordering::SeqCst), 0);
    let output = consumer.peek();
    assert!(output.frame.is_none());
    assert_eq!(output.status, PipelineStatus::Pending);
    assert_eq!(output.checkpoint, 9);
}
