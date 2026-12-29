/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoder_error::DecoderErrorOr;
use crate::demuxer::ScanStateChangeHandler;
use crate::demuxer_scan_state::DemuxerScanState;
use crate::media_stream::{Availability, MediaStream};
use crate::time_ranges::TimeRanges;
use libcore_rust::event_loop_handle::EventLoopHandle;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::ThreadId;

pub type ScanFunction = Box<dyn FnMut(&Availability) -> DemuxerScanState + Send>;

struct State {
    rescan_requested: bool,
    exit_requested: bool,
    handler_event_loop: Option<EventLoopHandle>,
}

struct HandlerThreadState {
    handler_thread_id: Option<ThreadId>,
    main_thread_state: Arc<DemuxerScanState>,
    on_change: Option<Arc<ScanStateChangeHandler>>,
}

// Runs a demuxer's buffered scan on its own thread, rescanning whenever the stream's available data changes.
pub struct DemuxerScanThread {
    stream: Arc<dyn MediaStream>,

    mutex: Mutex<State>,
    condition: Condvar,

    handler_thread_state: Mutex<HandlerThreadState>,
}

impl DemuxerScanThread {
    pub fn start(
        stream: Arc<dyn MediaStream>,
        initial_state: DemuxerScanState,
        scan: ScanFunction,
    ) -> DecoderErrorOr<Arc<Self>> {
        let scan_thread = Arc::new(Self {
            stream,
            mutex: Mutex::new(State {
                rescan_requested: true,
                exit_requested: false,
                handler_event_loop: None,
            }),
            condition: Condvar::new(),
            handler_thread_state: Mutex::new(HandlerThreadState {
                handler_thread_id: None,
                main_thread_state: Arc::new(initial_state),
                on_change: None,
            }),
        });

        let observed_scan_thread = scan_thread.clone();
        scan_thread
            .stream
            .set_available_ranges_change_observer(Some(Box::new(move || {
                let mut state = observed_scan_thread.mutex.lock().unwrap();
                state.rescan_requested = true;
                observed_scan_thread.condition.notify_all();
            })));

        let running_scan_thread = scan_thread.clone();
        let thread = std::thread::Builder::new()
            .name("Buffered Scan".into())
            .spawn(move || running_scan_thread.run(scan));
        if thread.is_err() {
            scan_thread.stream.set_available_ranges_change_observer(None);
        }
        drop(crate::decoder_try_alloc!(thread));

        Ok(scan_thread)
    }

    pub fn shutdown(&self) {
        self.stream.set_available_ranges_change_observer(None);
        let mut state = self.mutex.lock().unwrap();
        state.exit_requested = true;
        self.condition.notify_all();
    }

    pub fn main_thread_state(&self) -> Arc<DemuxerScanState> {
        let handler_thread_state = self.handler_thread_state.lock().unwrap();
        if let Some(handler_thread_id) = handler_thread_state.handler_thread_id {
            assert!(handler_thread_id == std::thread::current().id());
        }
        handler_thread_state.main_thread_state.clone()
    }

    pub fn set_change_handler(&self, event_loop: EventLoopHandle, handler: Option<ScanStateChangeHandler>) {
        {
            let mut handler_thread_state = self.handler_thread_state.lock().unwrap();
            if let Some(handler_thread_id) = handler_thread_state.handler_thread_id {
                assert!(handler_thread_id == std::thread::current().id());
            }
            handler_thread_state.handler_thread_id = Some(std::thread::current().id());
            handler_thread_state.on_change = handler.map(Arc::new);
        }

        let mut state = self.mutex.lock().unwrap();
        state.handler_event_loop = Some(event_loop);

        // Deliver any state that was scanned before a home event loop existed.
        state.rescan_requested = true;
        self.condition.notify_all();
    }

    fn run(self: Arc<Self>, mut scan: ScanFunction) {
        let mut last_dispatched_state = DemuxerScanState::default();
        loop {
            {
                let state = self.mutex.lock().unwrap();
                let mut state = self
                    .condition
                    .wait_while(state, |state| !state.rescan_requested && !state.exit_requested)
                    .unwrap();
                if state.exit_requested {
                    return;
                }
                state.rescan_requested = false;
            }

            // Derive completeness from the same snapshot the scan uses, never from later stream state.
            // Changes during the scan request another pass through the availability observer.
            let availability = self.stream.availability();
            let mut new_state = scan(&availability);
            new_state.resource_is_complete = availability.is_closed && availability.all_bytes_are_available();

            if new_state == last_dispatched_state {
                continue;
            }

            let handler_event_loop = {
                let state = self.mutex.lock().unwrap();
                state.handler_event_loop.clone()
            };
            let Some(handler_event_loop) = handler_event_loop else {
                continue;
            };

            let scan_thread = self.clone();
            let dispatched_state = new_state.clone();
            let posted = handler_event_loop.deferred_invoke(move || {
                let on_change = {
                    let mut handler_thread_state = scan_thread.handler_thread_state.lock().unwrap();
                    handler_thread_state.main_thread_state = Arc::new(dispatched_state);
                    handler_thread_state.on_change.clone()
                };
                if let Some(on_change) = on_change {
                    // A scan only reports what is available. No data that was delivered is replaced by it.
                    on_change(&TimeRanges::default());
                }
            });
            if posted {
                last_dispatched_state = new_state;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media_stream::{AvailableRangesChangeObserver, ByteRange, MediaStreamCursor};
    use ak::time::Duration;
    use libcore_rust::event_loop_handle::{EventLoop, EventLoopTask};
    use libcore_rust::test_support::{ManuallyPumpedEventLoop, TEST_TIME_LIMIT, TimeLimit};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct ObservedStream {
        availability: Mutex<Availability>,
        observer: Mutex<Option<AvailableRangesChangeObserver>>,
    }

    impl ObservedStream {
        fn set_availability(&self, end: usize, is_closed: bool) {
            *self.availability.lock().unwrap() = Availability {
                byte_ranges: vec![ByteRange { start: 0, end }],
                expected_size: Some(100),
                is_closed,
            };
            if let Some(observer) = self.observer.lock().unwrap().as_ref() {
                observer();
            }
        }
    }

    impl MediaStream for ObservedStream {
        fn create_cursor(&self) -> Box<dyn MediaStreamCursor> {
            unreachable!()
        }

        fn availability(&self) -> Availability {
            self.availability.lock().unwrap().clone()
        }

        fn expected_size(&self) -> Option<u64> {
            self.availability.lock().unwrap().expected_size
        }

        fn is_closed(&self) -> bool {
            self.availability.lock().unwrap().is_closed
        }

        fn set_available_ranges_change_observer(&self, observer: Option<AvailableRangesChangeObserver>) {
            *self.observer.lock().unwrap() = observer;
        }
    }

    #[test]
    fn scans_are_delivered_to_the_handler_on_its_event_loop() {
        let event_loop = ManuallyPumpedEventLoop::create();
        let stream = Arc::new(ObservedStream::default());
        stream.set_availability(10, false);

        let scan_count = Arc::new(AtomicUsize::new(0));
        let counted_scans = scan_count.clone();
        let scan_thread = DemuxerScanThread::start(
            stream.clone(),
            DemuxerScanState::default(),
            Box::new(move |availability| {
                counted_scans.fetch_add(1, Ordering::SeqCst);
                DemuxerScanState {
                    duration: Duration::from_seconds(availability.byte_ranges[0].end as i64),
                    ..Default::default()
                }
            }),
        )
        .unwrap();
        assert_eq!(scan_thread.main_thread_state().duration, Duration::zero());

        // Nothing is delivered until there is an event loop to deliver it on.
        assert!(event_loop.pump_until(|| scan_count.load(Ordering::SeqCst) >= 1, TEST_TIME_LIMIT));
        assert_eq!(event_loop.pump(), 0);

        let change_count = Arc::new(AtomicUsize::new(0));
        let counted_changes = change_count.clone();
        scan_thread.set_change_handler(
            event_loop.handle(),
            Some(Box::new(move |_| {
                counted_changes.fetch_add(1, Ordering::SeqCst);
            })),
        );
        assert!(event_loop.pump_until(|| change_count.load(Ordering::SeqCst) == 1, TEST_TIME_LIMIT));
        let state = scan_thread.main_thread_state();
        assert_eq!(state.duration, Duration::from_seconds(10));
        assert!(!state.resource_is_complete);

        stream.set_availability(100, true);
        assert!(event_loop.pump_until(|| change_count.load(Ordering::SeqCst) == 2, TEST_TIME_LIMIT));
        let state = scan_thread.main_thread_state();
        assert_eq!(state.duration, Duration::from_seconds(100));
        assert!(state.resource_is_complete);

        // A scan that finds nothing new is not delivered.
        let scans_before = scan_count.load(Ordering::SeqCst);
        stream.set_availability(100, true);
        assert!(event_loop.pump_until(|| scan_count.load(Ordering::SeqCst) > scans_before, TEST_TIME_LIMIT));
        event_loop.pump_waiting_for_tasks(Duration::from_milliseconds(20));
        assert_eq!(change_count.load(Ordering::SeqCst), 2);

        scan_thread.shutdown();
        assert!(stream.observer.lock().unwrap().is_none());
    }

    // A loop that has gone away, which takes no task.
    struct GoneEventLoop {
        refused_post_count: AtomicUsize,
    }

    impl EventLoop for GoneEventLoop {
        fn post(&self, _: EventLoopTask) -> bool {
            self.refused_post_count.fetch_add(1, Ordering::SeqCst);
            false
        }

        fn post_after(&self, _: Duration, _: EventLoopTask) {}

        fn thread(&self) -> ThreadId {
            std::thread::current().id()
        }
    }

    #[test]
    fn a_scan_that_a_gone_event_loop_refused_is_delivered_to_the_next_one() {
        let stream = Arc::new(ObservedStream::default());
        stream.set_availability(10, false);
        let scan_thread = DemuxerScanThread::start(
            stream,
            DemuxerScanState::default(),
            Box::new(|availability| DemuxerScanState {
                duration: Duration::from_seconds(availability.byte_ranges[0].end as i64),
                ..Default::default()
            }),
        )
        .unwrap();

        let gone_event_loop = Arc::new(GoneEventLoop {
            refused_post_count: AtomicUsize::new(0),
        });
        scan_thread.set_change_handler(EventLoopHandle::new(gone_event_loop.clone()), Some(Box::new(|_| {})));
        let time_limit = TimeLimit::start();
        while gone_event_loop.refused_post_count.load(Ordering::SeqCst) == 0 {
            assert!(!time_limit.has_passed());
            std::thread::yield_now();
        }

        let event_loop = ManuallyPumpedEventLoop::create();
        let change_count = Arc::new(AtomicUsize::new(0));
        let counted_changes = change_count.clone();
        scan_thread.set_change_handler(
            event_loop.handle(),
            Some(Box::new(move |_| {
                counted_changes.fetch_add(1, Ordering::SeqCst);
            })),
        );
        assert!(event_loop.pump_until(|| change_count.load(Ordering::SeqCst) == 1, TEST_TIME_LIMIT));
        assert_eq!(scan_thread.main_thread_state().duration, Duration::from_seconds(10));

        scan_thread.shutdown();
    }
}
