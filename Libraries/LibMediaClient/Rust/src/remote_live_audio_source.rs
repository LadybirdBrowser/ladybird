/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::client::Client;
use crate::ipc_types::media_server::messages;
use ak::time::{Duration, MonotonicTime};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

pub struct RemoteLiveAudioSource {
    pub(crate) client: Rc<Client>,
    pub(crate) id: u64,
    pending_duration: Cell<Duration>,
    block_durations: RefCell<VecDeque<Duration>>,
    on_connection_lost: Box<dyn Fn()>,
}

impl RemoteLiveAudioSource {
    pub fn create(client: Rc<Client>, on_connection_lost: Box<dyn Fn()>) -> Rc<Self> {
        let id = client.allocate_id();
        let source = Rc::new(Self {
            client,
            id,
            pending_duration: Cell::default(),
            block_durations: RefCell::default(),
            on_connection_lost,
        });
        source.client.register_live_audio_source(&source);
        source
            .client
            .post(messages::CreateLiveAudioSource { audio_source_id: id });
        source
    }

    pub(crate) fn connection_lost(&self) {
        (self.on_connection_lost)();
    }

    pub(crate) fn samples_taken(&self) {
        if let Some(duration) = self.block_durations.borrow_mut().pop_front() {
            self.pending_duration.update(|pending| pending - duration);
        }
    }

    pub fn add_samples(
        &self,
        captured_at: MonotonicTime,
        start_time_ns: i64,
        sample_rate: u32,
        channel_count: u8,
        interleaved_samples: &[u8],
    ) {
        if !self.client.is_open() || channel_count == 0 || sample_rate == 0 {
            return;
        }

        // A Web Audio burst can contain many small quanta before the first acknowledgement arrives.
        let frame_size = usize::from(channel_count).wrapping_mul(size_of::<f32>());
        let frames = interleaved_samples.len().checked_div(frame_size).unwrap();
        let duration = Duration::from_time_units(frames as i64, 1, sample_rate);
        let pending = self.pending_duration.get();
        if duration.is_zero() || (!pending.is_zero() && pending + duration > Duration::from_milliseconds(100)) {
            return;
        }
        let message = messages::AddSamplesToLiveAudioSource {
            audio_source_id: self.id,
            captured_at,
            start_time_ns,
            sample_rate,
            channel_count,
            interleaved_samples: interleaved_samples.to_vec(),
        };
        if self.client.try_post(message).is_ok() {
            self.pending_duration.set(pending + duration);
            self.block_durations.borrow_mut().push_back(duration);
        }
    }
}

impl Drop for RemoteLiveAudioSource {
    fn drop(&mut self) {
        self.client.unregister_live_audio_source(self.id);
        if self.client.is_open() {
            self.client.post(messages::DestroyLiveAudioSource {
                audio_source_id: self.id,
            });
        }
    }
}
