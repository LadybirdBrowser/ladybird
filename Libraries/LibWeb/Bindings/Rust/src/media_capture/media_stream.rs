/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! MediaStream, https://w3c.github.io/mediacapture-main/#mediastream

use core::cell::RefCell;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::rc::Rc;

use ak::Utf16String;
use libjs_rust::api::{GcRefCell, MarkedVec, Trace, Vm};
use libweb_rust::crypto::crypto::generate_random_uuid;

use super::media_stream_track::{AnyMediaStreamTrack, MediaStreamTrackKind};
use super::media_stream_track_event::MediaStreamTrackEvent;
use crate::bindings::WebIdlResult;
use crate::bindings::event_target::{CppEventTarget, GetTheParent};
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::EventInit;

unsafe extern "C" {
    fn web_media_stream_observer_notify(observer: *mut c_void);
    fn web_media_stream_observer_is_gone_or(observer: *mut c_void, target: *mut c_void) -> bool;
    fn web_media_stream_observer_destroy(observer: *mut c_void);
}

/// A weak reference to an observer that C++ told the stream about, which C++ allocated and the stream owns.
struct CppObserver(NonNull<c_void>);

impl Drop for CppObserver {
    fn drop(&mut self) {
        // SAFETY: The stream owns the reference, which C++ allocated.
        unsafe { web_media_stream_observer_destroy(self.0.as_ptr()) };
    }
}

// https://w3c.github.io/mediacapture-main/#mediastream
#[derive(Trace)]
pub(crate) struct MediaStream {
    event_target: CppEventTarget,
    // https://w3c.github.io/mediacapture-main/#dom-mediastream-id
    #[gc(untraced)]
    id: Utf16String,
    /// The track set of the stream, in the order that the tracks were added.
    tracks: GcRefCell<Vec<AnyMediaStreamTrack>>,
    /// What renders the stream, which is told when tracks join or leave it.
    #[gc(untraced)]
    observers: RefCell<Vec<Rc<CppObserver>>>,
}

impl Wrappable for MediaStream {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

impl GetTheParent for MediaStream {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}

impl MediaStream {
    /// A new MediaStream with the ID and no tracks.
    pub(crate) fn create_with_id(vm: &Vm, id: Utf16String) -> Ref<MediaStream> {
        let stream = allocate(vm, |_| MediaStream {
            event_target: CppEventTarget::new(),
            id,
            tracks: GcRefCell::new(Vec::new()),
            observers: RefCell::new(Vec::new()),
        });
        stream.event_target.set_owner(stream);
        stream
    }

    /// A new MediaStream with a newly generated ID and no tracks.
    pub(crate) fn create(vm: &Vm) -> Ref<MediaStream> {
        // https://w3c.github.io/mediacapture-main/#dom-mediastream-id
        Self::create_with_id(vm, generate_random_uuid())
    }

    // https://w3c.github.io/mediacapture-main/#mediastream
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        tracks: MarkedVec<'_, AnyMediaStreamTrack>,
    ) -> WebIdlResult<Ref<Self>> {
        // 1. Let stream be a newly constructed MediaStream object.
        // 2. Initialize stream.id attribute to a newly generated value.
        let stream = Self::create(cx.vm());

        // 3. If the constructor's argument is present, run the following steps:
        // 3.1. Construct a set of tracks tracks based on the type of argument.
        // 3.2. For each MediaStreamTrack, track, in tracks:
        for &track in tracks.values().iter() {
            // 3.2.1. If track is already in stream's track set, skip track.
            // 3.2.2. Otherwise, add track to stream's track set.
            stream.add_track_steps(cx.vm(), track);
        }

        // 4. Return stream.
        Ok(stream)
    }

    /// The tracks of the kind in the track set of the stream, or all of them without a kind.
    pub(crate) fn tracks_of_kind<'vm>(
        &self,
        vm: &'vm Vm,
        kind: Option<MediaStreamTrackKind>,
    ) -> MarkedVec<'vm, AnyMediaStreamTrack> {
        let result = MarkedVec::new(vm);
        for &track in self.tracks.borrow().iter() {
            if kind.is_none_or(|kind| track.kind_value() == kind) {
                result.push(track);
            }
        }
        result
    }

    fn contains(&self, track: AnyMediaStreamTrack) -> bool {
        self.tracks.borrow().contains(&track)
    }

    pub(crate) fn id_value(&self) -> &Utf16String {
        &self.id
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediastream-id
    pub(crate) fn id(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.id.clone())
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediastream-getaudiotracks
    pub(crate) fn get_audio_tracks<'vm>(
        &self,
        cx: &BrandedCallContext<'vm>,
    ) -> WebIdlResult<MarkedVec<'vm, AnyMediaStreamTrack>> {
        // The getAudioTracks method MUST return a sequence that represents a snapshot of all the MediaStreamTrack objects in this stream's track set whose [[Kind]] is equal to "audio".
        Ok(self.tracks_of_kind(cx.vm(), Some(MediaStreamTrackKind::Audio)))
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediastream-getvideotracks
    pub(crate) fn get_video_tracks<'vm>(
        &self,
        cx: &BrandedCallContext<'vm>,
    ) -> WebIdlResult<MarkedVec<'vm, AnyMediaStreamTrack>> {
        // The getVideoTracks method MUST return a sequence that represents a snapshot of all the MediaStreamTrack objects in this stream's track set whose [[Kind]] is equal to "video".
        Ok(self.tracks_of_kind(cx.vm(), Some(MediaStreamTrackKind::Video)))
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediastream-gettracks
    pub(crate) fn get_tracks<'vm>(
        &self,
        cx: &BrandedCallContext<'vm>,
    ) -> WebIdlResult<MarkedVec<'vm, AnyMediaStreamTrack>> {
        // The getTracks method MUST return a sequence that represents a snapshot of all the MediaStreamTrack objects in this stream's track set, regardless of [[Kind]].
        Ok(self.tracks_of_kind(cx.vm(), None))
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediastream-gettrackbyid
    pub(crate) fn get_track_by_id(
        &self,
        _: &BrandedCallContext<'_>,
        track_id: Utf16String,
    ) -> WebIdlResult<Option<AnyMediaStreamTrack>> {
        // The getTrackById method MUST return either a MediaStreamTrack object from this stream's track set whose [[Id]] is equal to trackId, or null.
        Ok(self
            .tracks
            .borrow()
            .iter()
            .copied()
            .find(|track| *track.id_value() == track_id))
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediastream-addtrack
    pub(crate) fn add_track(&self, cx: &BrandedCallContext<'_>, track: AnyMediaStreamTrack) -> WebIdlResult<()> {
        self.add_track_steps(cx.vm(), track);
        Ok(())
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediastream-addtrack
    pub(crate) fn add_track_steps(&self, vm: &Vm, track: AnyMediaStreamTrack) {
        // 1. Let track be the methods argument and stream the MediaStream object on which the method was called.
        // 2. If track is already in stream's track set, then abort these steps.
        if self.contains(track) {
            return;
        }

        // 3. Add track to stream's track set.
        // AD-HOC: The spec links this step to "add a track", which fires an addtrack event, but addtrack is not fired
        //         when script modifies the tracks of a MediaStream.
        self.tracks.borrow_mut(vm).push(track);
        self.notify_observers();
    }

    // https://w3c.github.io/mediacapture-main/#dfn-add-a-track
    pub(crate) fn add_a_track(&self, vm: &Vm, track: AnyMediaStreamTrack) {
        // 1. If track is already in stream's track set, then abort these steps.
        if self.contains(track) {
            return;
        }

        // 2. Add track to stream's track set.
        self.tracks.borrow_mut(vm).push(track);
        self.notify_observers();

        // 3. Fire a track event named addtrack with track at stream.
        self.fire_track_event(vm, "addtrack", track);
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediastream-removetrack
    pub(crate) fn remove_track(&self, cx: &BrandedCallContext<'_>, track: AnyMediaStreamTrack) -> WebIdlResult<()> {
        // 1. Let track be the methods argument and stream the MediaStream object on which the method was called.
        // 2. If track is not in stream's track set, then abort these steps.
        // 3. Remove track from stream's track set.
        // AD-HOC: The spec links this step to "remove a track", which fires a removetrack event, but removetrack is not
        //         fired when script modifies the tracks of a MediaStream.
        if self.remove_from_track_set(cx.vm(), track) {
            self.notify_observers();
        }
        Ok(())
    }

    // https://w3c.github.io/mediacapture-main/#dfn-remove-a-track
    pub(crate) fn remove_a_track(&self, vm: &Vm, track: AnyMediaStreamTrack) {
        // 1. If track is not in stream's track set, then abort these steps.
        // 2. Remove track from stream's track set.
        if !self.remove_from_track_set(vm, track) {
            return;
        }
        self.notify_observers();

        // 3. Fire a track event named removetrack with track at stream.
        self.fire_track_event(vm, "removetrack", track);
    }

    fn remove_from_track_set(&self, vm: &Vm, track: AnyMediaStreamTrack) -> bool {
        let mut tracks = self.tracks.borrow_mut(vm);
        let Some(position) = tracks.iter().position(|existing| *existing == track) else {
            return false;
        };
        tracks.remove(position);
        true
    }

    fn fire_track_event(&self, vm: &Vm, event_name: &str, track: AnyMediaStreamTrack) {
        let realm = vm.current_realm().expect("a track event is fired in a realm");
        let event_init = EventInit {
            bubbles: false,
            cancelable: false,
            composed: false,
        };
        let event = MediaStreamTrackEvent::create(
            vm,
            realm,
            &Utf16String::from_ascii(event_name.as_bytes()),
            &event_init,
            track,
        );
        self.event_target.dispatch_event(event);
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediastream-clone
    pub(crate) fn clone(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<MediaStream>> {
        // 1. Let streamClone be a newly constructed MediaStream object.
        let stream_clone = Self::create(cx.vm());

        // 3. Clone each track in this MediaStream object and add the result to streamClone's track set.
        let tracks = self.tracks_of_kind(cx.vm(), None);
        for track in tracks.values().iter() {
            stream_clone.add_track_steps(cx.vm(), track.clone_a_track(cx.vm()));
        }

        // 4. Return streamClone.
        Ok(stream_clone)
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediastream-active
    pub(crate) fn active(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // The active attribute MUST return true if this MediaStream is active and false otherwise.
        Ok(self.is_active())
    }

    fn is_active(&self) -> bool {
        self.tracks.borrow().iter().any(|track| track.is_live())
    }

    fn notify_observers(&self) {
        // NB: An observer may stop observing while it is told.
        let observers = self.observers.borrow().clone();
        for observer in &observers {
            // SAFETY: The reference to the observer is live.
            unsafe { web_media_stream_observer_notify(observer.0.as_ptr()) };
        }
    }
}

/// A new MediaStream without tracks, with the ID if it is a string, or else a newly generated one.
///
/// # Safety
///
/// `id` must be 0 or a raw AK::Utf16String that the caller hands over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_media_stream_create(id: usize) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let stream = if id == 0 {
        MediaStream::create(vm)
    } else {
        // SAFETY: The caller hands over the ID.
        MediaStream::create_with_id(vm, unsafe { Utf16String::from_raw_owned(id) })
    };
    cell_into_abi(stream)
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_stream_id(stream: &InterfaceCell) -> usize {
    stream.implementation::<MediaStream>().id.clone().into_raw()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_stream_active(stream: &InterfaceCell) -> bool {
    stream.implementation::<MediaStream>().is_active()
}

/// Calls `callback` with each track in the track set of the stream.
///
/// # Safety
///
/// `context` must be valid for `callback`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_media_stream_for_each_track(
    stream: &InterfaceCell,
    context: *mut c_void,
    callback: unsafe extern "C" fn(*mut c_void, *mut c_void),
) {
    let vm = Vm::of_this_thread();
    let tracks = stream.implementation::<MediaStream>().tracks_of_kind(vm, None);
    for track in tracks.values().iter() {
        // SAFETY: The caller passes a context that is valid for the callback, and the track is live.
        unsafe { callback(context, track.as_abi()) };
    }
}

/// Runs the steps of addTrack(), or of "add a track" if `fire_event` is set, with the track.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_stream_add_track(stream: &InterfaceCell, track: &InterfaceCell, fire_event: bool) {
    let vm = Vm::of_this_thread();
    let track = AnyMediaStreamTrack::from_abi(track);
    let stream = stream.implementation::<MediaStream>();
    if fire_event {
        stream.add_a_track(vm, track);
    } else {
        stream.add_track_steps(vm, track);
    }
}

/// Runs the steps of "remove a track" with the track.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_stream_remove_a_track(stream: &InterfaceCell, track: &InterfaceCell) {
    stream
        .implementation::<MediaStream>()
        .remove_a_track(Vm::of_this_thread(), AnyMediaStreamTrack::from_abi(track));
}

/// Has the stream tell the observer when tracks join or leave it, through the weak reference that the stream takes
/// over.
///
/// # Safety
///
/// `observer` must be a weak reference to an observer that C++ allocated for the stream.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_media_stream_add_observer(stream: &InterfaceCell, observer: NonNull<c_void>) {
    stream
        .implementation::<MediaStream>()
        .observers
        .borrow_mut()
        .push(Rc::new(CppObserver(observer)));
}

/// Stops telling the observer, and lets go of the references to observers that are gone.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_stream_remove_observer(stream: &InterfaceCell, observer: *mut c_void) {
    stream
        .implementation::<MediaStream>()
        .observers
        .borrow_mut()
        // SAFETY: The reference to each observer is live.
        .retain(|existing| !unsafe { web_media_stream_observer_is_gone_or(existing.0.as_ptr(), observer) });
}
