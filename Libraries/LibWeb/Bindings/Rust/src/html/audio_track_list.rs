/*
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! AudioTrackList, https://html.spec.whatwg.org/multipage/media.html#audiotracklist

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{GcRefCell, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::event_target::{CppEventTarget, GetTheParent};
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::html::audio_track::AudioTrack;

// https://html.spec.whatwg.org/multipage/media.html#audiotracklist
#[derive(Trace)]
pub(crate) struct AudioTrackList {
    event_target: CppEventTarget,
    this: Cell<Option<Ref<AudioTrackList>>>,
    audio_tracks: GcRefCell<Vec<Ref<AudioTrack>>>,

    /// The media element whose list this is, if any.
    media_element: Option<CppCell>,
}

impl Wrappable for AudioTrackList {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

impl GetTheParent for AudioTrackList {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}

impl AudioTrackList {
    /// A new list, of the media element if any.
    pub(crate) fn create(vm: &Vm, media_element: Option<CppCell>) -> Ref<Self> {
        let list = allocate(vm, |_| Self {
            event_target: CppEventTarget::new(),
            this: Cell::new(None),
            audio_tracks: GcRefCell::new(Vec::new()),
            media_element,
        });
        list.event_target.set_owner(list);
        list.this.set(Some(list));
        list
    }

    pub(crate) fn event_target(&self) -> &CppEventTarget {
        &self.event_target
    }

    pub(crate) fn event_target_ptr(&self) -> *mut c_void {
        self.event_target.as_ptr()
    }

    /// Whether this is the list of the media element.
    pub(crate) fn is_list_of(&self, media_element: &CppCell) -> bool {
        self.media_element
            .as_ref()
            .is_some_and(|entry| entry.as_ptr() == media_element.as_ptr())
    }

    fn this(&self) -> Ref<AudioTrackList> {
        self.this.get().expect("a list knows itself once created")
    }

    pub(crate) fn add_track(&self, vm: &Vm, track: Ref<AudioTrack>) {
        self.audio_tracks.borrow_mut(vm).push(track);
        track.add_audio_track_list(vm, self.this());
    }

    pub(crate) fn remove_track(&self, vm: &Vm, track: Ref<AudioTrack>) -> bool {
        {
            let mut tracks = self.audio_tracks.borrow_mut(vm);
            let Some(index) = tracks.iter().position(|entry| entry.as_ptr() == track.as_ptr()) else {
                return false;
            };
            tracks.remove(index);
        }
        track.remove_audio_track_list(vm, self.this());
        true
    }

    fn remove_all_tracks(&self, vm: &Vm) {
        for track in self.audio_tracks.borrow().iter() {
            track.set_enabled_value(vm, false);
            track.remove_audio_track_list(vm, self.this());
        }
        self.audio_tracks.borrow_mut(vm).clear();
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-audiotracklist-length
    pub(crate) fn length(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(u32::try_from(self.audio_tracks.borrow().len()).expect("a list has fewer tracks than an index can name"))
    }

    pub(crate) fn item(&self, _: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<Ref<AudioTrack>> {
        // To determine the value of an indexed property for a given index index in an AudioTrackList or VideoTrackList
        // object list, the user agent must return the AudioTrack or VideoTrack object that represents the indexth
        // track in list.
        Ok(self.audio_tracks.borrow()[index as usize])
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-audiotracklist-gettrackbyid
    pub(crate) fn get_track_by_id(
        &self,
        _: &BrandedCallContext<'_>,
        id: Utf16String,
    ) -> WebIdlResult<Option<Ref<AudioTrack>>> {
        // The AudioTrackList getTrackById(id) and VideoTrackList getTrackById(id) methods must return the first
        // AudioTrack or VideoTrack object (respectively) in the AudioTrackList or VideoTrackList object (respectively)
        // whose identifier is equal to the value of the id argument (in the natural order of the list, as defined
        // above).
        // When no tracks match the given argument, the methods must return null.
        Ok(self
            .audio_tracks
            .borrow()
            .iter()
            .find(|track| track.base().id_equals(&id))
            .copied())
    }

    pub(crate) fn audio_tracks(&self) -> core::cell::Ref<'_, Vec<Ref<AudioTrack>>> {
        self.audio_tracks.borrow()
    }

    pub(crate) fn has_enabled_track(&self) -> bool {
        self.audio_tracks.borrow().iter().any(|track| track.enabled_value())
    }
}

/// A new AudioTrackList, of the media element if any.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_audio_track_list_create(
    media_element: Option<&LentCppCell<cpp_class::Cell>>,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    cell_into_abi(AudioTrackList::create(vm, media_element.map(CppCell::from_lent)))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_audio_track_list_event_target(list: &InterfaceCell) -> *mut c_void {
    list.implementation::<AudioTrackList>().event_target.as_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_audio_track_list_add_track(list: &InterfaceCell, track: &InterfaceCell) {
    let vm = list.vm();
    list.implementation::<AudioTrackList>()
        .add_track(vm, track.object::<AudioTrack>());
}

/// Removes the track from the list, and answers whether the list had it.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_audio_track_list_remove_track(list: &InterfaceCell, track: &InterfaceCell) -> bool {
    let vm = list.vm();
    list.implementation::<AudioTrackList>()
        .remove_track(vm, track.object::<AudioTrack>())
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_audio_track_list_remove_all_tracks(list: &InterfaceCell) {
    let vm = list.vm();
    list.implementation::<AudioTrackList>().remove_all_tracks(vm);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_audio_track_list_length(list: &InterfaceCell) -> usize {
    list.implementation::<AudioTrackList>().audio_tracks.borrow().len()
}

/// The cell of the track at the index of the list, which is less than its length.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_audio_track_list_item(list: &InterfaceCell, index: usize) -> *mut c_void {
    cell_into_abi(list.implementation::<AudioTrackList>().audio_tracks.borrow()[index])
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_audio_track_list_has_enabled_track(list: &InterfaceCell) -> bool {
    list.implementation::<AudioTrackList>().has_enabled_track()
}
