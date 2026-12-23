/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ipc_types::live_audio_feed_reader::{self, messages::AddSamples};
use crate::ipc_types::live_audio_feed_writer;
use ak::time::{Duration, MonotonicTime};
use libipc_rust::{ChannelEnd, Connection, DispatcherSlot};
use std::sync::{Arc, Mutex};

type FeedConnection = Connection<live_audio_feed_writer::Endpoint, live_audio_feed_reader::Endpoint>;
type FeedDispatcher = DispatcherSlot<live_audio_feed_writer::Endpoint, live_audio_feed_reader::Endpoint>;

const MAXIMUM_PENDING_DURATION: Duration = Duration::from_milliseconds(100);

/// Gives the samples of a live audio source to the MediaServer, from any thread. It handles the answers of the
/// MediaServer as it adds samples, so it depends on no event loop.
pub struct LiveAudioFeed {
    connection: Arc<FeedConnection>,
    dispatcher: FeedDispatcher,
    // How long the samples last that the MediaServer has yet to take.
    pending_duration: Arc<Mutex<Duration>>,
}

struct NoMessages;

impl live_audio_feed_writer::Handler for NoMessages {}

impl LiveAudioFeed {
    pub(crate) fn create() -> std::io::Result<(Arc<Self>, ChannelEnd<{ live_audio_feed_reader::ENDPOINT_MAGIC }>)> {
        let (transport, reader) = ChannelEnd::with_transport_of_peer()?;
        let (connection, dispatcher) = FeedDispatcher::connect(transport, || {});
        let feed = Arc::new(Self {
            connection,
            dispatcher,
            pending_duration: Arc::default(),
        });
        Ok((feed, reader))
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

        self.dispatcher.dispatch_arrived(&mut NoMessages);

        // A Web Audio burst can contain many small quanta before the first acknowledgement arrives.
        let frame_size = usize::from(channel_count).wrapping_mul(size_of::<f32>());
        let frames = interleaved_samples.len().checked_div(frame_size).unwrap();
        let duration = Duration::from_time_units(frames as i64, 1, sample_rate);
        let mut pending = self.pending_duration.lock().unwrap();
        if duration.is_zero() || (!pending.is_zero() && *pending + duration > MAXIMUM_PENDING_DURATION) {
            return;
        }
        let message = AddSamples {
            captured_at,
            start_time_ns,
            sample_rate,
            channel_count,
            interleaved_samples: interleaved_samples.to_vec(),
        };
        let pending_duration = Arc::clone(&self.pending_duration);
        let sent = self
            .connection
            .call(message, move |_| *pending_duration.lock().unwrap() -= duration);
        if sent.is_ok() {
            *pending += duration;
        }
    }
}
