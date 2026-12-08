/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2023-2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use ak::error::ErrorOr;
use libcore_rust::event_loop_handle::Timer;
use libcore_rust::test_support::ManuallyPumpedEventLoop;
use libcore_rust::test_support::{TEST_TIME_LIMIT, TimeLimit};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Condvar, OnceLock, Weak};

// The completions run on the stream's thread, so they record whether they succeeded for the test to check.
#[derive(Clone, Default)]
struct CompletionResults(Arc<Mutex<Vec<bool>>>);

impl CompletionResults {
    fn record(&self, result: &ErrorOr<()>) {
        self.0.lock().unwrap().push(result.is_ok());
    }

    fn expect_no_rejection(&self) -> PlaybackStreamRequestCompletion {
        let results = self.clone();
        Box::new(move |result: ErrorOr<()>| results.record(&result))
    }

    fn count(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    fn assert_all_succeeded(&self, expected_count: usize) {
        let results = self.0.lock().unwrap();
        assert_eq!(results.len(), expected_count);
        assert!(results.iter().all(|succeeded| *succeeded));
    }
}

#[test]
fn null_playback_stream_completes_interleaved_controls_in_order() {
    let completions = Arc::new((Mutex::new(Vec::<(u32, bool)>::new()), Condvar::new()));
    let record_completion = {
        let completions = completions.clone();
        move |index: u32| -> PlaybackStreamRequestCompletion {
            let completions = completions.clone();
            Box::new(move |result: ErrorOr<()>| {
                completions.0.lock().unwrap().push((index, result.is_ok()));
                completions.1.notify_one();
            })
        }
    };
    let results = CompletionResults::default();

    let stream_for_callback: Arc<OnceLock<Weak<dyn PlaybackStream>>> = Arc::new(OnceLock::new());
    let stream = NullPlaybackStream::create(OutputState::Suspended, 10, {
        let stream_for_callback = stream_for_callback.clone();
        Box::new(move |_, _| {
            // Queue all controls from the data callback so the output thread cannot resolve any of them until the batch
            // is ready.
            let stream = stream_for_callback.get().unwrap().upgrade().unwrap();
            stream.drain_buffer_and_suspend(record_completion(0));
            stream.resume(record_completion(1));
            stream.set_volume(0.5, record_completion(2));
            stream.discard_buffer_and_suspend(record_completion(3));
            stream.resume(record_completion(4));
            stream.discard_buffer_and_suspend(record_completion(5));
            0
        })
    });
    assert!(stream_for_callback.set(Arc::downgrade(&stream)).is_ok());
    stream.resume(results.expect_no_rejection());

    let time_limit = TimeLimit::start();
    let mut recorded = completions.0.lock().unwrap();
    while recorded.len() < 6 {
        assert!(!time_limit.has_passed());
        recorded = completions
            .1
            .wait_timeout(recorded, std::time::Duration::from_millis(100))
            .unwrap()
            .0;
    }
    for (index, (completion, succeeded)) in recorded.iter().enumerate() {
        assert_eq!(*completion, index as u32);
        assert!(succeeded);
    }
    results.assert_all_succeeded(1);
}

#[test]
fn null_playback_stream_pulls_only_while_playing() {
    let event_loop = ManuallyPumpedEventLoop::create();

    let request_count = Arc::new(AtomicU32::new(0));
    let stream = NullPlaybackStream::create(OutputState::Suspended, 10, {
        let request_count = request_count.clone();
        Box::new(move |buffer, _| {
            request_count.fetch_add(1, Ordering::SeqCst);
            buffer.len()
        })
    });

    assert_eq!(request_count.load(Ordering::SeqCst), 0);
    assert_eq!(stream.sample_specification().sample_rate(), 44100);
    assert_eq!(*stream.sample_specification().channel_map(), ChannelMap::stereo());

    let results = CompletionResults::default();
    stream.resume(results.expect_no_rejection());
    assert!(event_loop.pump_until(|| request_count.load(Ordering::SeqCst) > 0, TEST_TIME_LIMIT));

    stream.discard_buffer_and_suspend(results.expect_no_rejection());
    assert!(event_loop.pump_until(|| results.count() == 2, TEST_TIME_LIMIT));
    results.assert_all_succeeded(2);
    let request_count_when_suspended = request_count.load(Ordering::SeqCst);

    let checked_suspension = Arc::new(AtomicBool::new(false));
    let timer = Timer::create_single_shot(event_loop.handle(), Duration::from_milliseconds(20), {
        let checked_suspension = checked_suspension.clone();
        move || {
            assert_eq!(request_count.load(Ordering::SeqCst), request_count_when_suspended);
            checked_suspension.store(true, Ordering::SeqCst);
        }
    });
    timer.start();
    assert!(event_loop.pump_until(|| checked_suspension.load(Ordering::SeqCst), TEST_TIME_LIMIT));
}

#[test]
fn null_playback_stream_dates_each_buffer_by_what_it_holds() {
    let event_loop = ManuallyPumpedEventLoop::create();

    let resumed_at = MonotonicTime::now();
    let request_count = Arc::new(AtomicU32::new(0));
    let every_buffer_dated_by_what_it_holds = Arc::new(AtomicBool::new(true));
    // Only the output thread reads and writes this.
    let mut previous_buffer_ends_at = resumed_at;
    let stream = NullPlaybackStream::create(OutputState::Suspended, 100, {
        let request_count = request_count.clone();
        let every_buffer_dated_by_what_it_holds = every_buffer_dated_by_what_it_holds.clone();
        Box::new(move |buffer, buffer_starts_playing_at| {
            // Each buffer starts where the one before it ends, or later after an underrun, and never more than the
            // target after it was requested, however late the output thread runs.
            let now = MonotonicTime::now();
            if buffer_starts_playing_at < previous_buffer_ends_at - Duration::from_milliseconds(1)
                || buffer_starts_playing_at > now + Duration::from_milliseconds(100)
            {
                every_buffer_dated_by_what_it_holds.store(false, Ordering::SeqCst);
            }
            previous_buffer_ends_at =
                buffer_starts_playing_at + Duration::from_time_units((buffer.len() / 2) as i64, 1, 44100);
            request_count.fetch_add(1, Ordering::SeqCst);
            buffer.len()
        })
    });

    let results = CompletionResults::default();
    stream.resume(results.expect_no_rejection());
    assert!(event_loop.pump_until(|| request_count.load(Ordering::SeqCst) > 2, TEST_TIME_LIMIT));
    assert!(every_buffer_dated_by_what_it_holds.load(Ordering::SeqCst));
    stream.discard_buffer_and_suspend(results.expect_no_rejection());
    assert!(event_loop.pump_until(|| results.count() == 2, TEST_TIME_LIMIT));
    results.assert_all_succeeded(2);
}

#[test]
fn null_playback_stream_recovers_from_underrun() {
    let event_loop = ManuallyPumpedEventLoop::create();

    let request_count = Arc::new(AtomicU32::new(0));
    let stream = NullPlaybackStream::create(OutputState::Suspended, 10, {
        let request_count = request_count.clone();
        Box::new(move |buffer, _| {
            if request_count.fetch_add(1, Ordering::SeqCst) == 0 {
                return 0;
            }
            buffer.len()
        })
    });
    let results = CompletionResults::default();
    stream.resume(results.expect_no_rejection());

    let poll_timer = Timer::create_repeating(event_loop.handle(), Duration::from_milliseconds(1), {
        let stream = stream.clone();
        move || stream.notify_data_available()
    });
    poll_timer.start();
    assert!(event_loop.pump_until(|| request_count.load(Ordering::SeqCst) > 1, TEST_TIME_LIMIT));
    poll_timer.stop();
    assert!(event_loop.pump_until(|| results.count() == 1, TEST_TIME_LIMIT));
    results.assert_all_succeeded(1);
}

#[test]
fn null_playback_stream_resume_completes_pending_drain() {
    let event_loop = ManuallyPumpedEventLoop::create();

    let request_count = Arc::new(AtomicU32::new(0));
    let stream = NullPlaybackStream::create(OutputState::Suspended, 1000, {
        let request_count = request_count.clone();
        Box::new(move |buffer, _| {
            request_count.fetch_add(1, Ordering::SeqCst);
            buffer.len()
        })
    });
    let results = CompletionResults::default();
    stream.resume(results.expect_no_rejection());

    assert!(event_loop.pump_until(|| request_count.load(Ordering::SeqCst) > 0, TEST_TIME_LIMIT));

    let drained = Arc::new(AtomicBool::new(false));
    stream.drain_buffer_and_suspend({
        let drained = drained.clone();
        let results = results.clone();
        Box::new(move |result| {
            results.record(&result);
            drained.store(true, Ordering::SeqCst);
        })
    });
    stream.resume(results.expect_no_rejection());

    let checked_drain = Arc::new(AtomicBool::new(false));
    let drained_when_checked = Arc::new(AtomicBool::new(false));
    let timer = Timer::create_single_shot(event_loop.handle(), Duration::from_milliseconds(50), {
        let checked_drain = checked_drain.clone();
        let drained_when_checked = drained_when_checked.clone();
        move || {
            drained_when_checked.store(drained.load(Ordering::SeqCst), Ordering::SeqCst);
            checked_drain.store(true, Ordering::SeqCst);
        }
    });
    timer.start();
    assert!(event_loop.pump_until(|| checked_drain.load(Ordering::SeqCst), TEST_TIME_LIMIT));
    assert!(drained_when_checked.load(Ordering::SeqCst));
    assert!(event_loop.pump_until(|| results.count() == 3, TEST_TIME_LIMIT));
    results.assert_all_succeeded(3);
}
