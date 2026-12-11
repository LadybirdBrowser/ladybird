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

use super::media_stream_track_event::MediaStreamTrackEvent;
use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::event_target::{CppEventTarget, GetTheParent};
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::crypto::crypto::generate_random_uuid;
use crate::css::css_rule::wrap_cpp_cell;
use crate::dom::event::EventInit;

unsafe extern "C" {
    pub(super) fn web_media_stream_track_kind_is(track: *mut c_void, kind: TrackKind) -> bool;
    pub(super) fn web_media_stream_track_id(track: *mut c_void) -> usize;
    pub(super) fn web_media_stream_track_has_ended(track: *mut c_void) -> bool;
    pub(super) fn web_media_stream_track_clone(track: *mut c_void) -> *mut c_void;
    fn web_media_stream_observer_notify(observer: *mut c_void);
    fn web_media_stream_observer_is_gone_or(observer: *mut c_void, target: *mut c_void) -> bool;
    fn web_media_stream_observer_destroy(observer: *mut c_void);
}

/// The kinds of tracks that C++ asks a stream for, as MediaStream.cpp numbers them.
#[repr(u8)]
#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum TrackKind {
    Any,
    Audio,
    Video,
}

fn track_is_of_kind(track: &CppCell, kind: TrackKind) -> bool {
    // SAFETY: The track is live.
    kind == TrackKind::Any || unsafe { web_media_stream_track_kind_is(track.as_ptr(), kind) }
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
    tracks: GcRefCell<Vec<CppCell>>,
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
        tracks: MarkedVec<'_, CppInterface>,
    ) -> WebIdlResult<Ref<Self>> {
        // 1. Let stream be a newly constructed MediaStream object.
        // 2. Initialize stream.id attribute to a newly generated value.
        let stream = Self::create(cx.vm());

        // 3. If the constructor's argument is present, run the following steps:
        // 3.1. Construct a set of tracks tracks based on the type of argument.
        // 3.2. For each MediaStreamTrack, track, in tracks:
        for track in tracks.values().iter() {
            // 3.2.1. If track is already in stream's track set, skip track.
            // 3.2.2. Otherwise, add track to stream's track set.
            stream.add_track_steps(cx.vm(), track.cell());
        }

        // 4. Return stream.
        Ok(stream)
    }

    /// The tracks of the kind in the track set of the stream.
    pub(crate) fn tracks_of_kind<'vm>(&self, vm: &'vm Vm, kind: TrackKind) -> MarkedVec<'vm, CppCell> {
        let result = MarkedVec::new(vm);
        for track in self.tracks.borrow().iter() {
            if track_is_of_kind(track, kind) {
                result.push(track.clone());
            }
        }
        result
    }

    fn contains(&self, track: &CppCell) -> bool {
        self.tracks
            .borrow()
            .iter()
            .any(|existing| existing.as_ptr() == track.as_ptr())
    }

    fn wrap_tracks<'vm>(&self, cx: &BrandedCallContext<'vm>, kind: TrackKind) -> MarkedVec<'vm, CppInterface> {
        let tracks = self.tracks_of_kind(cx.vm(), kind);
        let result = MarkedVec::with_capacity(cx.vm(), tracks.len());
        for track in tracks.values().iter() {
            result.push(cx.with_brand(|cx| wrap_cpp_cell(cx, track)));
        }
        result
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediastream-id
    pub(crate) fn id(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.id.clone())
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediastream-getaudiotracks
    pub(crate) fn get_audio_tracks<'vm>(
        &self,
        cx: &BrandedCallContext<'vm>,
    ) -> WebIdlResult<MarkedVec<'vm, CppInterface>> {
        // The getAudioTracks method MUST return a sequence that represents a snapshot of all the MediaStreamTrack objects in this stream's track set whose [[Kind]] is equal to "audio".
        Ok(self.wrap_tracks(cx, TrackKind::Audio))
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediastream-getvideotracks
    pub(crate) fn get_video_tracks<'vm>(
        &self,
        cx: &BrandedCallContext<'vm>,
    ) -> WebIdlResult<MarkedVec<'vm, CppInterface>> {
        // The getVideoTracks method MUST return a sequence that represents a snapshot of all the MediaStreamTrack objects in this stream's track set whose [[Kind]] is equal to "video".
        Ok(self.wrap_tracks(cx, TrackKind::Video))
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediastream-gettracks
    pub(crate) fn get_tracks<'vm>(&self, cx: &BrandedCallContext<'vm>) -> WebIdlResult<MarkedVec<'vm, CppInterface>> {
        // The getTracks method MUST return a sequence that represents a snapshot of all the MediaStreamTrack objects in this stream's track set, regardless of [[Kind]].
        Ok(self.wrap_tracks(cx, TrackKind::Any))
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediastream-gettrackbyid
    pub(crate) fn get_track_by_id(
        &self,
        cx: &BrandedCallContext<'_>,
        track_id: Utf16String,
    ) -> WebIdlResult<Option<CppInterface>> {
        // The getTrackById method MUST return either a MediaStreamTrack object from this stream's track set whose [[Id]] is equal to trackId, or null.
        let tracks = self.tracks_of_kind(cx.vm(), TrackKind::Any);
        for track in tracks.values().iter() {
            // SAFETY: The track is live, and LibWeb hands over its ID.
            let id = unsafe { Utf16String::from_raw_owned(web_media_stream_track_id(track.as_ptr())) };
            if id == track_id {
                return Ok(Some(wrap_cpp_cell(cx, track)));
            }
        }
        Ok(None)
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediastream-addtrack
    pub(crate) fn add_track(&self, cx: &BrandedCallContext<'_>, track: CppInterface) -> WebIdlResult<()> {
        self.add_track_steps(cx.vm(), track.cell());
        Ok(())
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediastream-addtrack
    pub(crate) fn add_track_steps(&self, vm: &Vm, track: CppCell) {
        // 1. Let track be the methods argument and stream the MediaStream object on which the method was called.
        // 2. If track is already in stream's track set, then abort these steps.
        if self.contains(&track) {
            return;
        }

        // 3. Add track to stream's track set.
        // AD-HOC: The spec links this step to "add a track", which fires an addtrack event, but addtrack is not fired
        //         when script modifies the tracks of a MediaStream.
        self.tracks.borrow_mut(vm).push(track);
        self.notify_observers();
    }

    // https://w3c.github.io/mediacapture-main/#dfn-add-a-track
    fn add_a_track(&self, vm: &Vm, track: CppCell) {
        // 1. If track is already in stream's track set, then abort these steps.
        if self.contains(&track) {
            return;
        }

        // 2. Add track to stream's track set.
        self.tracks.borrow_mut(vm).push(track.clone());
        self.notify_observers();

        // 3. Fire a track event named addtrack with track at stream.
        self.fire_track_event(vm, "addtrack", &track);
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediastream-removetrack
    pub(crate) fn remove_track(&self, cx: &BrandedCallContext<'_>, track: CppInterface) -> WebIdlResult<()> {
        // 1. Let track be the methods argument and stream the MediaStream object on which the method was called.
        // 2. If track is not in stream's track set, then abort these steps.
        // 3. Remove track from stream's track set.
        // AD-HOC: The spec links this step to "remove a track", which fires a removetrack event, but removetrack is not
        //         fired when script modifies the tracks of a MediaStream.
        if self.remove_from_track_set(cx.vm(), &track.cell()) {
            self.notify_observers();
        }
        Ok(())
    }

    // https://w3c.github.io/mediacapture-main/#dfn-remove-a-track
    fn remove_a_track(&self, vm: &Vm, track: CppCell) {
        // 1. If track is not in stream's track set, then abort these steps.
        // 2. Remove track from stream's track set.
        if !self.remove_from_track_set(vm, &track) {
            return;
        }
        self.notify_observers();

        // 3. Fire a track event named removetrack with track at stream.
        self.fire_track_event(vm, "removetrack", &track);
    }

    fn remove_from_track_set(&self, vm: &Vm, track: &CppCell) -> bool {
        let mut tracks = self.tracks.borrow_mut(vm);
        let Some(position) = tracks.iter().position(|existing| existing.as_ptr() == track.as_ptr()) else {
            return false;
        };
        tracks.remove(position);
        true
    }

    fn fire_track_event(&self, vm: &Vm, event_name: &str, track: &CppCell) {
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
            track.clone(),
        );
        self.event_target.dispatch_event(event.event());
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediastream-clone
    pub(crate) fn clone(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<MediaStream>> {
        // 1. Let streamClone be a newly constructed MediaStream object.
        let stream_clone = Self::create(cx.vm());

        // 3. Clone each track in this MediaStream object and add the result to streamClone's track set.
        let tracks = self.tracks_of_kind(cx.vm(), TrackKind::Any);
        for track in tracks.values().iter() {
            // SAFETY: The track is live, and LibWeb returns its live clone.
            let clone = unsafe { CppCell::from_raw(web_media_stream_track_clone(track.as_ptr())) };
            stream_clone.add_track_steps(cx.vm(), clone);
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
        self.tracks
            .borrow()
            .iter()
            // SAFETY: The track is live.
            .any(|track| !unsafe { web_media_stream_track_has_ended(track.as_ptr()) })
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

/// Calls `callback` with each track of the kind in the track set of the stream.
///
/// # Safety
///
/// `context` must be valid for `callback`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_media_stream_for_each_track(
    stream: &InterfaceCell,
    kind: TrackKind,
    context: *mut c_void,
    callback: unsafe extern "C" fn(*mut c_void, *mut c_void),
) {
    let vm = Vm::of_this_thread();
    let tracks = stream.implementation::<MediaStream>().tracks_of_kind(vm, kind);
    for track in tracks.values().iter() {
        // SAFETY: The caller passes a context that is valid for the callback, and the track is live.
        unsafe { callback(context, track.as_ptr()) };
    }
}

/// Runs the steps of addTrack(), or of "add a track" if `fire_event` is set, with the track.
///
/// # Safety
///
/// `track` must be a live MediaStreamTrack.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_media_stream_add_track(stream: &InterfaceCell, track: *mut c_void, fire_event: bool) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes a live track.
    let track = unsafe { CppCell::from_raw(track) };
    let stream = stream.implementation::<MediaStream>();
    if fire_event {
        stream.add_a_track(vm, track);
    } else {
        stream.add_track_steps(vm, track);
    }
}

/// Runs the steps of "remove a track" with the track.
///
/// # Safety
///
/// `track` must be a live MediaStreamTrack.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_media_stream_remove_a_track(stream: &InterfaceCell, track: *mut c_void) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes a live track.
    let track = unsafe { CppCell::from_raw(track) };
    stream.implementation::<MediaStream>().remove_a_track(vm, track);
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
