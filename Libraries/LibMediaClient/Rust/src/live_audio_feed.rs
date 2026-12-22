/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ipc_types::live_audio_feed_reader::{self, messages::AddSamples};
use crate::ipc_types::live_audio_feed_writer::{self, messages::SamplesTaken};
use ak::time::{Duration, MonotonicTime};
use libipc_rust::transport::Transport;
use libipc_rust::wire::Misbehavior;
use libipc_rust::{Connection, DispatcherSlot, TransportHandle};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

type FeedConnection = Connection<live_audio_feed_writer::Endpoint, live_audio_feed_reader::Endpoint>;
type FeedDispatcher = DispatcherSlot<live_audio_feed_writer::Endpoint, live_audio_feed_reader::Endpoint>;

const MAXIMUM_PENDING_DURATION: Duration = Duration::from_milliseconds(100);

/// Gives the samples of a live audio source to the MediaServer, from any thread. It handles the answers of the
/// MediaServer as it adds samples, so it depends on no event loop.
pub struct LiveAudioFeed {
    connection: Arc<FeedConnection>,
    dispatcher: FeedDispatcher,
    pending: Mutex<PendingSamples>,
}

#[derive(Default)]
struct PendingSamples {
    duration: Duration,
    block_durations: VecDeque<Duration>,
}

impl live_audio_feed_writer::Handler for PendingSamples {
    fn samples_taken(&mut self, _: SamplesTaken) -> Result<(), Misbehavior> {
        if let Some(duration) = self.block_durations.pop_front() {
            self.duration -= duration;
        }
        Ok(())
    }
}

impl LiveAudioFeed {
    pub(crate) fn create() -> std::io::Result<(Arc<Self>, TransportHandle)> {
        let (transport, reader) = Transport::create_paired()?;
        let (connection, dispatcher) = FeedDispatcher::connect(transport, || {});
        let feed = Arc::new(Self {
            connection,
            dispatcher,
            pending: Mutex::default(),
        });
        Ok((feed, TransportHandle(reader)))
    }

    pub fn add_samples(
        &self,
        captured_at: MonotonicTime,
        start_time_ns: i64,
        sample_rate: u32,
        channel_count: u8,
        interleaved_samples: &[u8],
    ) {
        if !self.connection.is_open() || channel_count == 0 || sample_rate == 0 {
            return;
        }

        let mut pending = self.pending.lock().unwrap();
        self.dispatcher.dispatch_arrived(&mut *pending);

        // A Web Audio burst can contain many small quanta before the first acknowledgement arrives.
        let frame_size = usize::from(channel_count).wrapping_mul(size_of::<f32>());
        let frames = interleaved_samples.len().checked_div(frame_size).unwrap();
        let duration = Duration::from_time_units(frames as i64, 1, sample_rate);
        if duration.is_zero() || (!pending.duration.is_zero() && pending.duration + duration > MAXIMUM_PENDING_DURATION)
        {
            return;
        }
        let message = AddSamples {
            captured_at,
            start_time_ns,
            sample_rate,
            channel_count,
            interleaved_samples: interleaved_samples.to_vec(),
        };
        if self.connection.post(message).is_ok() {
            pending.duration += duration;
            pending.block_durations.push_back(duration);
        }
    }
}
