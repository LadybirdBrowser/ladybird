/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::callback_slot::CallbackSlot;
use crate::client::{Client, media_server_gone_error};
use crate::ipc_types::media_server;
use crate::promise::Promise;
use crate::remote_live_audio_source::RemoteLiveAudioSource;
use crate::remote_live_picture_source::RemoteLivePictureSource;
use crate::remote_playback_manager::RemotePlaybackManager;
use ak::time::MonotonicTime;
use libipc_rust::wire::Utf16String;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory};
use libmedia_rust::track::Track;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub type AddedPromise = Promise<Track, DecoderError>;
pub type KeyframeNeededCallback = Rc<dyn Fn()>;

// One track of media that is handed to a playback as it is produced, such as a MediaStreamTrack. Its media plays at a
// fixed delay after it was captured. It stays in the playback until RemotePlaybackManager::remove_media_source() takes
// it out.
pub struct RemoteLiveSource {
    client: RefCell<Option<Rc<Client>>>,
    session_id: u64,
    id: u64,
    added: Rc<AddedPromise>,
    was_sent_to_server: Cell<bool>,

    // The video that the source is given can't be decoded until it includes a keyframe.
    on_keyframe_needed: CallbackSlot<KeyframeNeededCallback>,
}

impl RemoteLiveSource {
    pub fn create(playback_manager: &RemotePlaybackManager) -> Rc<Self> {
        let client = playback_manager.client();
        let id = client.as_ref().map_or(0, |client| client.allocate_id());
        let source = Rc::new(Self::new(client, playback_manager.session_id(), id));
        if !source.can_send() {
            source.added.reject(media_server_gone_error());
            return source;
        }
        playback_manager.add_live_source(Rc::clone(&source));
        source
    }

    pub fn create_for_video(playback_manager: &RemotePlaybackManager, label: Utf16String) -> Rc<Self> {
        let source = Self::create(playback_manager);
        if source.can_send() {
            source.send(media_server::messages::AddLiveVideoSource {
                session_id: source.session_id,
                source_id: source.id,
                label,
            });
            source.was_sent_to_server.set(true);
        }
        source
    }

    fn new(client: Option<Rc<Client>>, session_id: u64, id: u64) -> Self {
        Self {
            client: RefCell::new(client),
            session_id,
            id,
            added: AddedPromise::construct(),
            was_sent_to_server: Cell::new(false),
            on_keyframe_needed: CallbackSlot::new(),
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    // Settles once the playback has added the source's track, or has been unable to.
    pub fn added(&self) -> &Rc<AddedPromise> {
        &self.added
    }

    pub fn set_on_keyframe_needed(&self, callback: Option<KeyframeNeededCallback>) {
        let previous_callback = self.on_keyframe_needed.replace(callback);
        drop(previous_callback);
    }

    fn can_send(&self) -> bool {
        self.client.borrow().as_ref().is_some_and(|client| client.is_open())
    }

    fn send<M: libipc_rust::wire::EndpointMessage<Endpoint = media_server::Endpoint>>(&self, message: M) {
        let client = self.client.borrow().clone();
        if let Some(client) = client {
            client.post(message);
        }
    }

    pub fn push_video_frame(&self, codec_id: CodecID, is_keyframe: bool, captured_at: MonotonicTime, data: &[u8]) {
        if self.can_send() {
            self.send(media_server::messages::AddToLiveVideoSource {
                session_id: self.session_id,
                source_id: self.id,
                codec_id,
                is_keyframe,
                captured_at,
                data: data.to_vec(),
            });
        }
    }

    pub fn play_audio_source(
        &self,
        source: &RemoteLiveAudioSource,
        sample_rate: u32,
        channel_count: u8,
        label: Utf16String,
    ) {
        if self
            .client
            .borrow()
            .as_ref()
            .is_some_and(|client| Rc::ptr_eq(client, &source.client))
        {
            self.send(media_server::messages::PlayLiveAudioSource {
                session_id: self.session_id,
                source_id: self.id,
                audio_source_id: source.id,
                sample_rate,
                channel_count,
                label,
            });
            self.was_sent_to_server.set(true);
        }
    }

    pub fn play_picture_source(&self, source: &RemoteLivePictureSource) {
        if self
            .client
            .borrow()
            .as_ref()
            .is_some_and(|client| Rc::ptr_eq(client, &source.client))
        {
            self.send(media_server::messages::PlayLivePictureSource {
                session_id: self.session_id,
                source_id: self.id,
                picture_source_id: source.id,
            });
        }
    }

    // The track plays out what it has been given, and then has reached its end.
    pub fn end(&self) {
        // The server only hears of an audio track once there is a RemoteLiveAudioSource to play, so it can't answer for a
        // track that ends before then.
        if !self.was_sent_to_server.get() {
            if !self.added.is_resolved() && !self.added.is_rejected() {
                self.added.reject(DecoderError::with_description(
                    DecoderErrorCategory::EndOfStream,
                    "The live source ended before it was played",
                ));
            }
            return;
        }
        if self.can_send() {
            self.send(media_server::messages::EndLiveSource {
                session_id: self.session_id,
                source_id: self.id,
            });
        }
    }

    // A disabled video track shows black instead of what it is given, at the size of what it is given.
    pub fn set_enabled(&self, enabled: bool) {
        if self.can_send() {
            self.send(media_server::messages::SetLiveSourceEnabled {
                session_id: self.session_id,
                source_id: self.id,
                enabled,
            });
        }
    }

    pub(crate) fn connection_lost(&self) {
        let lost_client = self.client.borrow_mut().take();
        drop(lost_client);
        if !self.added.is_resolved() && !self.added.is_rejected() {
            self.added.reject(media_server_gone_error());
        }
    }

    pub(crate) fn removed(&self) {
        if !self.added.is_resolved() && !self.added.is_rejected() {
            self.added.reject(DecoderError::with_description(
                DecoderErrorCategory::Aborted,
                "The live source was removed",
            ));
        }
    }

    pub(crate) fn track_added(&self, track: Track) {
        self.added.resolve(track);
    }

    pub(crate) fn failed(&self, error: DecoderError) {
        self.added.reject(error);
    }

    pub(crate) fn keyframe_needed(&self) {
        if let Some(on_keyframe_needed) = self.on_keyframe_needed.get() {
            on_keyframe_needed();
        }
    }
}
