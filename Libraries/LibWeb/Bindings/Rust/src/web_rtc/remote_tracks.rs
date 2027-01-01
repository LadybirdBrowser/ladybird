/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What becomes of the tracks and the streams of a peer connection as the remote end starts and stops sending,
//! https://w3c.github.io/webrtc-pc/#set-the-session-description

use ak::Utf16String;
use libjs_rust::api::{MarkedVec, Trace, Vm};
use libwebrtcclient_rust::TransceiverState;

use super::rtc_peer_connection::RTCPeerConnection;
use super::rtc_rtp_receiver::RTCRtpReceiver;
use super::rtc_rtp_transceiver::{RTCRtpTransceiver, RTCRtpTransceiverDirection};
use super::rtc_session_description::RTCSdpType;
use super::rtc_track_event::RTCTrackEvent;
use crate::bindings::interface::Ref;
use crate::dom::event::EventInit;
use crate::media_capture::media_stream::MediaStream;
use crate::media_capture::media_stream_track::{AnyMediaStreamTrack, MediaStreamTrackKind};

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
    mute_tracks: MarkedVec<'vm, Ref<RTCRtpReceiver>>,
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

    // https://w3c.github.io/webrtc-pc/#set-description
    pub(super) fn process_description(
        &self,
        connection: Ref<RTCPeerConnection>,
        local: bool,
        r#type: RTCSdpType,
        sdp: &Utf16String,
        states: &[TransceiverState],
    ) {
        use RTCRtpTransceiverDirection as Direction;
        let answer = matches!(r#type, RTCSdpType::Answer | RTCSdpType::Pranswer);
        let text = String::from_utf16_lossy(&sdp.to_utf16());
        let lines: Vec<_> = text.lines().collect();
        for section in media_sections(&lines) {
            let Some(state) = states.iter().find(|state| {
                state
                    .mid
                    .as_ref()
                    .is_some_and(|mid| mid.as_bytes() == section.mid.as_bytes())
            }) else {
                continue;
            };
            let id = state.transceiver_id;
            let transceiver = if let Some(t) = connection.find_transceiver(|t| t.transceiver_id() == id) {
                t
            } else if !local && r#type == RTCSdpType::Offer {
                // 7. If no suitable transceiver was found (transceiver is unset), run the following steps:
                let t = RTCPeerConnection::create_transceiver(
                    &connection,
                    self.vm,
                    section.kind,
                    Direction::Recvonly,
                    Some(id),
                );
                // 4. Add transceiver to the connection's set of transceivers.
                connection.transceivers.borrow_mut(self.vm).push(t);
                t
            } else {
                continue;
            };
            if transceiver.is_stopped() {
                continue;
            }
            // 9. Set transceiver.[[Mid]] to transceiver.[[JsepMid]].
            transceiver.set_mid(Utf16String::from_utf8(section.mid));
            if local {
                // 4. Let direction be an RTCRtpTransceiverDirection value representing the direction from the media
                //    description.
                let direction = section.direction;
                // 5. If direction is "sendrecv" or "recvonly", set transceiver.[[Receptive]] to true, otherwise
                //    set it to false.
                transceiver.set_receptive(direction.receives());
                if answer {
                    if !direction.receives() && transceiver.fired_direction().is_some_and(Direction::receives) {
                        self.set_the_associated_remote_streams(connection, transceiver.receiver_value(), &[]);
                        self.process_the_removal_of_a_remote_track(transceiver);
                    }
                    // 4. Set transceiver.[[CurrentDirection]] and transceiver.[[FiredDirection]] to direction.
                    transceiver.set_current_direction(direction);
                    transceiver.set_fired_direction(direction);
                }
            } else {
                // 10. Let direction be an RTCRtpTransceiverDirection value representing the direction from the media
                //     description, but with the send and receive directions reversed to represent this peer's point of
                //     view. If the media description is rejected, set direction to "inactive".
                let direction = match section.direction {
                    Direction::Sendonly => Direction::Recvonly,
                    Direction::Recvonly => Direction::Sendonly,
                    other => other,
                };
                // 11. If direction is "sendrecv" or "recvonly", let msids be a list of the MSIDs that the media description
                //     indicates transceiver.[[Receiver]].[[ReceiverTrack]] is to be associated with. Otherwise, let msids be
                //     an empty list.
                let msids = if direction.receives() {
                    section.stream_ids(&connection.default_remote_stream_id)
                } else {
                    Vec::new()
                };
                // 12. Process remote tracks with transceiver, direction, msids, addList, removeList, and trackEventInits.
                self.process_remote_tracks(connection, transceiver, direction, &msids);
                if answer {
                    // 2. Set transceiver.[[CurrentDirection]] to direction.
                    transceiver.set_current_direction(direction);
                }
            }
            // 15. If the media description is rejected, and transceiver.[[Stopped]] is false, then stop the
            //     RTCRtpTransceiver transceiver.
            // AD-HOC: The spec does this only for a remote description, but a local answer that rejects the media
            //         description stops the transceiver too. Otherwise, it would never leave the set of transceivers.
            if section.rejected && !transceiver.is_stopped() {
                transceiver.stop_the_transceiver(false);
            }
        }
    }

    /// https://w3c.github.io/webrtc-pc/#process-remote-tracks
    fn process_remote_tracks(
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
        if !track.is_muted() || !track.is_live() {
            self.mute_tracks.push(transceiver.receiver_value());
        }
    }

    // https://w3c.github.io/webrtc-pc/#set-description
    pub(super) fn apply(self, connection: Ref<RTCPeerConnection>) {
        // 17. For each track in muteTracks, set the muted state of track to the value true.
        for &receiver in self.mute_tracks.values().iter() {
            RTCRtpReceiver::set_muted(receiver, true);
        }

        // 18. For each stream and track pair in removeList, remove the track track from stream.
        for pair in self.remove_list.values().iter() {
            pair.stream.remove_a_track(self.vm, pair.track);
        }

        // 19. For each stream and track pair in addList, add the track track to stream.
        for pair in self.add_list.values().iter() {
            pair.stream.add_a_track(self.vm, pair.track);
        }

        // 20. For each entry entry in trackEventInits, fire an event named track using the RTCTrackEvent interface
        //     with its receiver attribute initialized to entry.receiver, its track attribute initialized to entry.track,
        //     its streams attribute initialized to entry.streams and its transceiver attribute initialized to
        //     entry.transceiver at the connection object.
        for init in self.track_event_inits.values().iter() {
            let event = RTCTrackEvent::create(
                self.vm,
                &Utf16String::from_ascii(b"track"),
                &EventInit::default(),
                init.receiver,
                init.track,
                &init.streams,
                init.transceiver,
            );
            connection.dispatch_event(event);
        }
    }
}

/// The answer with the MIDs of the offer in those of its media descriptions that have none.
pub(super) fn with_offered_mids(answer: &Utf16String, offer: &Utf16String) -> Utf16String {
    fn sections<'a>(lines: &'a [&'a str]) -> impl Iterator<Item = &'a [&'a str]> {
        lines.chunk_by(|_, next| !next.starts_with("m="))
    }
    fn mid_of<'a>(section: &[&'a str]) -> Option<&'a str> {
        section.iter().find_map(|line| line.strip_prefix("a=mid:"))
    }
    let (answer, offer) = (
        String::from_utf16_lossy(&answer.to_utf16()),
        String::from_utf16_lossy(&offer.to_utf16()),
    );
    let (answer_lines, offer_lines): (Vec<_>, Vec<_>) = (answer.lines().collect(), offer.lines().collect());
    let mut offered_mids = sections(&offer_lines).map(mid_of);
    let mut result = String::with_capacity(answer.len());
    for section in sections(&answer_lines) {
        for line in section {
            result.push_str(line);
            result.push_str("\r\n");
        }
        // https://www.rfc-editor.org/rfc/rfc9429#section-3.4.1
        // The associated "m=" section is determined using a mapping between transceivers and "m=" section indices,
        // formed when creating an offer or applying a remote offer.
        let offered_mid = offered_mids.next().flatten();
        if mid_of(section).is_none()
            && let Some(mid) = offered_mid
        {
            result.push_str(&format!("a=mid:{mid}\r\n"));
        }
    }
    Utf16String::from_utf8(&result)
}

struct MediaSection<'a> {
    lines: &'a [&'a str],
    mid: &'a str,
    kind: MediaStreamTrackKind,
    direction: RTCRtpTransceiverDirection,
    rejected: bool,
}

fn direction_of(lines: &[&str]) -> Option<RTCRtpTransceiverDirection> {
    use RTCRtpTransceiverDirection as Direction;
    lines.iter().find_map(|line| match *line {
        "a=sendrecv" => Some(Direction::Sendrecv),
        "a=sendonly" => Some(Direction::Sendonly),
        "a=recvonly" => Some(Direction::Recvonly),
        "a=inactive" => Some(Direction::Inactive),
        _ => None,
    })
}

fn media_sections<'a>(lines: &'a [&'a str]) -> impl Iterator<Item = MediaSection<'a>> {
    let mut sections = lines.chunk_by(|_, next| !next.starts_with("m="));
    let session_direction =
        direction_of(sections.next().unwrap_or_default()).unwrap_or(RTCRtpTransceiverDirection::Sendrecv);
    sections.filter_map(move |lines| {
        let mut fields = lines.first()?.split_ascii_whitespace();
        let kind = match fields.next()? {
            "m=audio" => MediaStreamTrackKind::Audio,
            "m=video" => MediaStreamTrackKind::Video,
            _ => return None,
        };
        let rejected = fields.next()? == "0" && !lines.contains(&"a=bundle-only");
        let mid = lines.iter().find_map(|line| line.strip_prefix("a=mid:"))?;
        let direction = if rejected {
            RTCRtpTransceiverDirection::Inactive
        } else {
            direction_of(lines).unwrap_or(session_direction)
        };
        Some(MediaSection {
            lines,
            mid,
            kind,
            direction,
            rejected,
        })
    })
}

impl MediaSection<'_> {
    // https://www.rfc-editor.org/rfc/rfc9429#section-5.10
    fn stream_ids(&self, default_id: &Utf16String) -> Vec<Utf16String> {
        let mut msids: Vec<_> = self
            .lines
            .iter()
            .filter_map(|line| line.strip_prefix("a=msid:"))
            .collect();
        if msids.is_empty() {
            msids.extend(self.lines.iter().filter_map(|line| {
                line.strip_prefix("a=ssrc:")?
                    .split_once(" msid:")
                    .map(|(_, value)| value)
            }));
        }
        if msids.is_empty() {
            return vec![default_id.clone()];
        }
        let mut ids = Vec::new();
        for msid in msids {
            if let Some(id) = msid.split_ascii_whitespace().next()
                && id != "-"
            {
                let id = Utf16String::from_utf8(id);
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        ids
    }
}
