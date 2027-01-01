/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// Continues a playback with another media server, once the one that it had is lost. The new server opens the media
// again. Once it reports the same tracks, it is told what the lost one was told, and seeks to where the playback was.

use super::*;
use ak::time::MonotonicTime;

// Media that no server survives must not take down one after another for ever. So a playback has to last for this long
// before it continues a second time, and twice as long as before each further time.
const TIME_BEFORE_SECOND_REPLACEMENT: Duration = Duration::from_seconds(10);

// What a playback session in the media server is told apart from its media and its position.
pub(super) struct SessionSettings {
    pub(super) audio_group: Cell<PlaybackGroupId>,
    pub(super) volume: Cell<f64>,
    pub(super) playback_rate: Cell<f32>,
    pub(super) is_started: Cell<bool>,
    pub(super) is_asked_to_play: Cell<bool>,
}

impl SessionSettings {
    pub(super) fn new(audio_group: PlaybackGroupId) -> Self {
        Self {
            audio_group: Cell::new(audio_group),
            volume: Cell::new(1.0),
            playback_rate: Cell::new(1.0),
            is_started: Cell::new(false),
            is_asked_to_play: Cell::new(false),
        }
    }
}

pub(super) struct ServerReplacement {
    time_of_latest: Cell<Option<MonotonicTime>>,
    time_before_next: Cell<Duration>,
    // Set until the new server has been told of the tracks and the position.
    is_reopening_media: Cell<bool>,
    // Set until the new server knows of media up to there. It learns the duration of some media only as it scans them.
    duration_before_loss: Cell<Option<Duration>>,
    // The element has seen the end already, whatever the new server makes of the position there.
    stays_ended_until_next_seek: Cell<bool>,
}

impl ServerReplacement {
    pub(super) fn new() -> Self {
        Self {
            time_of_latest: Cell::new(None),
            time_before_next: Cell::new(TIME_BEFORE_SECOND_REPLACEMENT),
            is_reopening_media: Cell::new(false),
            duration_before_loss: Cell::new(None),
            stays_ended_until_next_seek: Cell::new(false),
        }
    }

    pub(super) fn is_reopening_media(&self) -> bool {
        self.is_reopening_media.get()
    }

    pub(super) fn stays_ended_until_next_seek(&self) -> bool {
        self.stays_ended_until_next_seek.get()
    }

    pub(super) fn seek_was_requested(&self) {
        self.stays_ended_until_next_seek.set(false);
    }

    pub(super) fn was_given_up(&self) {
        self.is_reopening_media.set(false);
        self.duration_before_loss.set(None);
    }

    fn try_begin(&self) -> bool {
        let now = MonotonicTime::now();
        if let Some(time_of_latest) = self.time_of_latest.get() {
            let time_before_next = self.time_before_next.get();
            if now - time_of_latest < time_before_next {
                return false;
            }
            self.time_before_next.set(time_before_next + time_before_next);
        }
        self.time_of_latest.set(Some(now));
        true
    }
}

impl RemotePlaybackManager {
    pub(super) fn continue_with_another_server(self: &Rc<Self>) -> bool {
        let Some(streams) = self.streams_to_reopen() else {
            return false;
        };
        if !self.server_replacement.try_begin() {
            return false;
        }
        let Ok(client) = Client::acquire() else {
            return false;
        };
        let was_settled = self.playback_state_is_settled();
        let position = self.current_time();
        let has_ended = self.state() == PlaybackState::Ended;

        let lost_client = self.client.borrow_mut().replace(Rc::clone(&client));
        drop(lost_client);
        self.create_session(&client);
        for stream in &streams {
            stream.open_on(&client);
            client.post(media_server::messages::AddMediaStreamSource {
                session_id: self.session_id,
                stream_id: stream.id(),
            });
        }

        let has_tracks = !self.media_stream_sources.borrow().is_empty();
        if has_tracks {
            self.server_replacement.is_reopening_media.set(true);
            self.server_replacement.duration_before_loss.set(Some(self.duration()));
            for source in self.media_stream_sources.borrow_mut().values_mut() {
                source.is_open = false;
            }
            self.is_playing.set(false);
            if has_ended {
                self.server_replacement.stays_ended_until_next_seek.set(true);
            } else {
                self.seek_timestamp.set(position);
                self.state.set(PlaybackState::Seeking);
                self.available_data.set(AvailableData::None);
            }
        } else {
            self.send_settings();
        }
        // NB: What the lost server answers, or reported, is stale from here on.
        self.advance_seek_request_id();
        self.request_id_of_latest_seek.set(self.latest_seek_request_id.get());
        self.dispatch_playback_state_settled_change_if_changed(was_settled);
        if has_tracks && !has_ended {
            self.dispatch_state_change();
        }

        for stream in streams {
            stream.server_was_replaced();
        }
        true
    }

    pub(super) fn create_session(self: &Rc<Self>, client: &Client) {
        client.register_playback_manager(self);
        client.post(media_server::messages::CreatePlaybackSession {
            session_id: self.session_id,
            audio_group: self.settings.audio_group.get(),
            mode: self.mode.get(),
        });
    }

    // None if the position in the media means nothing to another server, or if the media cannot be had again.
    fn streams_to_reopen(&self) -> Option<Vec<Rc<RemoteMediaStream>>> {
        if self.is_in_error_state.get()
            || self.mode.get() == PlaybackMode::Live
            || self.duration() == Duration::max()
            || !self.live_sources.borrow().is_empty()
            || !self.source_buffers.borrow().is_empty()
        {
            return None;
        }
        let streams: Vec<_> = self.streams.borrow().iter().map(Weak::upgrade).collect::<Option<_>>()?;
        let sources = self.media_stream_sources.borrow();
        let can_be_reopened = |stream: &Rc<RemoteMediaStream>| {
            stream.can_be_fetched_again() && (stream.has_known_end() || !sources.contains_key(&stream.id()))
        };
        (!streams.is_empty() && streams.iter().all(can_be_reopened)).then_some(streams)
    }

    pub(super) fn media_source_reopened(
        self: &Rc<Self>,
        stream_id: u64,
        audio_tracks: &[Track],
        video_tracks: &[Track],
        scan_state: DemuxerScanState,
    ) {
        let has_same_tracks = {
            let mut sources = self.media_stream_sources.borrow_mut();
            let source = sources.get_mut(&stream_id).expect("the source was open before");
            source.is_open = true;
            source.audio_tracks == audio_tracks && source.video_tracks == video_tracks
        };
        if !has_same_tracks {
            self.session_refused(media_server_gone_error());
            return;
        }
        self.media_stream_scan_state_changed(stream_id, scan_state);
    }

    pub(super) fn media_were_scanned(self: &Rc<Self>) {
        if self.server_replacement.duration_before_loss.get().is_none() && !self.server_replacement.is_reopening_media()
        {
            return;
        }
        let (all_are_open, is_complete, duration) = {
            let sources = self.media_stream_sources.borrow();
            (
                sources.values().all(|source| source.is_open),
                sources.values().all(|source| source.scan_state.resource_is_complete),
                sources
                    .values()
                    .map(|source| source.scan_state.duration)
                    .max()
                    .unwrap_or_default(),
            )
        };
        if !all_are_open {
            return;
        }
        if is_complete && self.server_replacement.duration_before_loss.take().is_some() && duration != self.duration() {
            self.duration_changed(duration);
        }
        // NB: The server cuts a seek short at the end of the media that it knows of.
        if self.server_replacement.is_reopening_media.get() && (is_complete || duration >= self.current_time()) {
            self.server_replacement.is_reopening_media.set(false);
            self.restore_playback();
        }
    }

    // Whether the new server has yet to scan the media up to the duration that they are known to have.
    pub(super) fn duration_is_known_to_be_longer_than(&self, duration: Duration) -> bool {
        let Some(duration_before_loss) = self.server_replacement.duration_before_loss.get() else {
            return false;
        };
        if duration < duration_before_loss {
            return true;
        }
        self.server_replacement.duration_before_loss.set(None);
        duration == duration_before_loss
    }

    fn send_settings(&self) {
        self.set_audio_group(self.settings.audio_group.get());
        self.set_volume(self.settings.volume.get());
        self.set_playback_rate(self.settings.playback_rate.get());
        if self.debug_info_reporter.is_set() {
            self.send(media_server::messages::SetPlaybackSessionReportsDebugInfo {
                session_id: self.session_id,
                reports: true,
            });
        }
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "script can run when a message of the media server arrives"
    )]
    fn restore_playback(self: &Rc<Self>) {
        self.send_settings();
        // NB: This has the tracks start at the position, so that no frame from the start of the media is presented. The
        //     seek that counts comes after them, as it has to wait for what they have there.
        self.advance_seek_request_id();
        self.send_seek(self.current_time(), SeekMode::Accurate, |_| {});
        self.send_enabled_tracks();
        self.seek_to_position_before_loss();
        if self.settings.is_started.get() {
            self.start();
        }
        if self.settings.is_asked_to_play.get() {
            self.play();
        }
    }

    fn send_enabled_tracks(&self) {
        let seek_request_id = self.latest_seek_request_id.get();
        for &track_identifier in self.enabled_audio_tracks.borrow().iter() {
            self.send(media_server::messages::SetAudioTrackEnabled {
                session_id: self.session_id,
                seek_request_id,
                track_identifier,
                enabled: true,
                resume_ended_playback: false,
            });
        }
        for (&handle, sink) in self.video_sinks.borrow().iter() {
            self.send(media_server::messages::ReserveVideoSink {
                session_id: self.session_id,
                seek_request_id,
                track_identifier: sink.track_identifier,
                handle,
                resume_ended_playback: false,
            });
            if let Some(ticking) = sink.ticking {
                self.send(media_server::messages::SetVideoSinkTicking {
                    session_id: self.session_id,
                    handle,
                    ticking,
                });
            }
        }
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "script can run when a message of the media server arrives"
    )]
    fn seek_to_position_before_loss(self: &Rc<Self>) {
        let position = self.current_time();
        if self.seek_is_beginning.get() {
            // NB: The lost server never said whether this seek goes ahead.
            self.seek(position, SeekMode::Accurate);
            return;
        }
        self.advance_seek_request_id();
        let manager = Rc::downgrade(self);
        self.send_seek(position, SeekMode::Accurate, move |decision| {
            if decision == SeekDecision::Skip
                && let Some(manager) = manager.upgrade()
            {
                manager.session_refused(media_server_gone_error());
            }
        });
    }
}
