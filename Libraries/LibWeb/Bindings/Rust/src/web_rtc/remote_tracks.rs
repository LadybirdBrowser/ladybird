/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What becomes of the tracks and the streams of a peer connection as the remote end starts and stops sending,
//! https://w3c.github.io/webrtc-pc/#set-the-session-description

use ak::Utf16String;
use libjs_rust::api::{MarkedVec, Trace, Vm};

use super::rtc_peer_connection::RTCPeerConnection;
use super::rtc_rtp_receiver::RTCRtpReceiver;
use super::rtc_rtp_transceiver::{RTCRtpTransceiver, RTCRtpTransceiverDirection};
use super::rtc_track_event::RTCTrackEvent;
use crate::bindings::interface::Ref;
use crate::dom::event::EventInit;
use crate::media_capture::media_stream::MediaStream;
use crate::media_capture::media_stream_track::AnyMediaStreamTrack;

/// One of the "(stream, track) pairs" of addList and removeList.
#[derive(Clone, Copy, Trace)]
struct StreamAndTrack {
    stream: Ref<MediaStream>,
    track: AnyMediaStreamTrack,
}

/// An entry of trackEventInits.
#[derive(Clone, Trace)]
struct TrackEventInit {
    receiver: Ref<RTCRtpReceiver>,
    track: AnyMediaStreamTrack,
    streams: Vec<Ref<MediaStream>>,
    transceiver: Ref<RTCRtpTransceiver>,
}

/// What processing remote tracks leaves to be done.
pub(super) struct RemoteTrackChanges<'vm> {
    vm: &'vm Vm,
    add_list: MarkedVec<'vm, StreamAndTrack>,
    remove_list: MarkedVec<'vm, StreamAndTrack>,
    track_event_inits: MarkedVec<'vm, TrackEventInit>,
    mute_tracks: MarkedVec<'vm, AnyMediaStreamTrack>,
}

impl<'vm> RemoteTrackChanges<'vm> {
    pub(super) fn new(vm: &'vm Vm) -> Self {
        Self {
            vm,
            add_list: MarkedVec::new(vm),
            remove_list: MarkedVec::new(vm),
            track_event_inits: MarkedVec::new(vm),
            mute_tracks: MarkedVec::new(vm),
        }
    }

    /// https://w3c.github.io/webrtc-pc/#process-remote-tracks
    pub(super) fn process_remote_tracks(
        &self,
        connection: Ref<RTCPeerConnection>,
        transceiver: Ref<RTCRtpTransceiver>,
        direction: RTCRtpTransceiverDirection,
        msids: &[Utf16String],
    ) {
        // 1. Set the associated remote streams with transceiver.[[Receiver]], msids, addList, and removeList.
        let add_list_length_before = self.add_list.len();
        self.set_the_associated_remote_streams(connection, transceiver.receiver_value(), msids);
        let add_list_grew = self.add_list.len() > add_list_length_before;

        let fired_direction_receives = transceiver
            .fired_direction()
            .is_some_and(RTCRtpTransceiverDirection::receives);

        // 2. If direction is "sendrecv" or "recvonly" and transceiver.[[FiredDirection]] is neither "sendrecv" nor
        //    "recvonly", or the previous step increased the length of addList, process the addition of a remote track
        //    with transceiver and trackEventInits.
        if (direction.receives() && !fired_direction_receives) || add_list_grew {
            self.process_the_addition_of_a_remote_track(transceiver);
        }

        if matches!(
            direction,
            RTCRtpTransceiverDirection::Sendonly | RTCRtpTransceiverDirection::Inactive
        ) {
            // 3. If direction is "sendonly" or "inactive", set transceiver.[[Receptive]] to false.
            transceiver.set_receptive(false);

            // 4. If direction is "sendonly" or "inactive", and transceiver.[[FiredDirection]] is either "sendrecv" or
            //    "recvonly", process the removal of a remote track for the media description, with transceiver and
            //    muteTracks.
            if fired_direction_receives {
                self.process_the_removal_of_a_remote_track(transceiver);
            }
        }

        // 5. Set transceiver.[[FiredDirection]] to direction.
        transceiver.set_fired_direction(direction);
    }

    /// https://w3c.github.io/webrtc-pc/#set-associated-remote-streams
    fn set_the_associated_remote_streams(
        &self,
        // 1. Let connection be the RTCPeerConnection object associated with receiver.
        connection: Ref<RTCPeerConnection>,
        receiver: Ref<RTCRtpReceiver>,
        msids: &[Utf16String],
    ) {
        // 2. For each MSID in msids, unless a MediaStream object has previously been created with that id for this
        //    connection, create a MediaStream object with that id.
        // 3. Let streams be a list of the MediaStream objects created for this connection with the ids corresponding
        //    to msids.
        let streams = MarkedVec::with_capacity(self.vm, msids.len());
        for msid in msids {
            streams.push(connection.find_or_create_remote_stream(self.vm, msid));
        }

        // 4. Let track be receiver.[[ReceiverTrack]].
        let track = receiver.track_value();

        // 5. For each stream in receiver.[[AssociatedRemoteMediaStreams]] that is not present in streams, add stream
        //    and track as a pair to removeList.
        let previous_streams = receiver.associated_remote_streams(self.vm);
        for &stream in previous_streams.values().iter() {
            if !streams.values().contains(&stream) {
                self.remove_list.push(StreamAndTrack { stream, track });
            }
        }

        // 6. For each stream in streams that is not present in receiver.[[AssociatedRemoteMediaStreams]], add stream
        //    and track as a pair to addList.
        for &stream in streams.values().iter() {
            if !previous_streams.values().contains(&stream) {
                self.add_list.push(StreamAndTrack { stream, track });
            }
        }

        // 7. Set receiver.[[AssociatedRemoteMediaStreams]] to streams.
        receiver.set_associated_remote_streams(self.vm, &streams.values());
    }

    /// https://w3c.github.io/webrtc-pc/#process-remote-track-addition
    fn process_the_addition_of_a_remote_track(&self, transceiver: Ref<RTCRtpTransceiver>) {
        // 1. Let receiver be transceiver.[[Receiver]].
        let receiver = transceiver.receiver_value();
        // 2. Let track be receiver.[[ReceiverTrack]].
        let track = receiver.track_value();
        // 3. Let streams be receiver.[[AssociatedRemoteMediaStreams]].
        let streams = receiver.associated_remote_streams(self.vm);
        // 4. Create a new RTCTrackEventInit dictionary with receiver, track, streams and transceiver as members and
        //    add it to trackEventInits.
        self.track_event_inits.push(TrackEventInit {
            receiver,
            track,
            streams: streams.to_vec(),
            transceiver,
        });
    }

    /// https://w3c.github.io/webrtc-pc/#process-remote-track-removal
    fn process_the_removal_of_a_remote_track(&self, transceiver: Ref<RTCRtpTransceiver>) {
        // 1. Let receiver be transceiver.[[Receiver]].
        // 2. Let track be receiver.[[ReceiverTrack]].
        let track = transceiver.receiver_value().track_value();
        // 3. If track.muted is false, add track to muteTracks.
        if !track.is_muted() {
            self.mute_tracks.push(track);
        }
    }

    /// Does what applying a remote description follows up with. The current realm must be that of the connection.
    pub(super) fn apply(self, connection: Ref<RTCPeerConnection>) {
        // For each stream and track pair in addList, add the track track to stream, which fires addtrack.
        for pair in self.add_list.values().iter() {
            pair.stream.add_a_track(self.vm, pair.track);
        }

        // For each stream and track pair in removeList, remove the track track from stream, which fires removetrack.
        for pair in self.remove_list.values().iter() {
            pair.stream.remove_a_track(self.vm, pair.track);
        }

        // For each entry entry in trackEventInits, fire an event named track using RTCTrackEvent at connection.
        for init in self.track_event_inits.values().iter() {
            let event = RTCTrackEvent::create(
                self.vm,
                connection.realm(),
                &Utf16String::from_ascii(b"track"),
                &EventInit {
                    bubbles: false,
                    cancelable: false,
                    composed: false,
                },
                init.receiver,
                init.track,
                &init.streams,
                init.transceiver,
            );
            connection.dispatch_event(event);
        }

        // For each track in muteTracks, set the muted state of track to the value true.
        for track in self.mute_tracks.values().iter() {
            track.set_muted(self.vm, true);
        }
    }
}
