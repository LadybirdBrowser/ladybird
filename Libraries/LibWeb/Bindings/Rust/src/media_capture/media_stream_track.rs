/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! MediaStreamTrack, https://w3c.github.io/mediacapture-main/#mediastreamtrack
//!
//! NB: C++ carries the media of a track from its source to its sinks, see MediaCapture/TrackMedia.h.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ops::Deref;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{self as raw, Gc, GcWeak, Realm, RecordedCell, ThrowCompletionOr, Trace, Vm};
use libweb_rust::crypto::crypto::generate_random_uuid;

use super::canvas_capture_media_stream_track::CanvasCaptureMediaStreamTrack;
use super::media_stream_constraints::{MediaTrackCapabilities, MediaTrackConstraints, MediaTrackSettings};
use crate::bindings::WebIdlResult;
use crate::bindings::conversions::ToJs;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::event_target::{CppEventTarget, EventListenerListChanged, GetTheParent};
use crate::bindings::interface::{Inherits, InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::world::{BrandedCallContext, StoredPromise, Value};
use crate::dom::event::Event;
use crate::html::html_canvas_element;

unsafe extern "C" {
    fn web_track_media_create() -> *mut c_void;
    fn web_track_media_set_track(media: *mut c_void, track: *mut c_void);
    fn web_track_media_set_silenced(media: *mut c_void, silenced: bool);
    fn web_track_media_notify_video_sinks_of_output_change(media: *mut c_void);
    fn web_track_media_leave_source(media: *mut c_void);
    fn web_track_media_run_ended_callbacks(media: *mut c_void);
    fn web_track_media_share_source_with_clone(media: *mut c_void, clone: *mut c_void);
}

// https://w3c.github.io/mediacapture-main/#dom-mediastreamtrackstate
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MediaStreamTrackState {
    Live,
    Ended,
}

// https://w3c.github.io/mediacapture-main/#dom-mediastreamtrack-kind
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MediaStreamTrackKind {
    Audio,
    Video,
}

// The kind of display that a track of getDisplayMedia() captures, as C++ has it in ScreenCapture::SurfaceKind.
// https://w3c.github.io/mediacapture-screen-share/#dom-displaycapturesurfacetype
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(dead_code, reason = "C++ makes the values")]
pub(crate) enum DisplayCaptureSurface {
    Monitor,
    Window,
}

impl DisplayCaptureSurface {
    fn name(self) -> &'static str {
        match self {
            Self::Monitor => "monitor",
            Self::Window => "window",
        }
    }
}

// https://w3c.github.io/mediacapture-main/#mediastreamtrack
#[derive(Trace)]
pub(crate) struct MediaStreamTrack {
    event_target: CppEventTarget,
    this: RecordedCell<Option<AnyMediaStreamTrack>>,
    media: CppCell,
    // The realm of the MediaDevices that the track's source is tied to, which can end or mute the track.
    realm_of_source: RecordedCell<Option<Gc<Realm>>>,

    // [[Kind]]
    #[gc(untraced)]
    kind: MediaStreamTrackKind,

    // [[Id]]
    #[gc(untraced)]
    id: Utf16String,

    // [[Label]]
    #[gc(untraced)]
    label: Utf16String,

    // [[ReadyState]]
    #[gc(untraced)]
    ready_state: Cell<MediaStreamTrackState>,

    // [[Enabled]]
    enabled: Cell<bool>,

    // [[Muted]]
    muted: Cell<bool>,

    // [[Capabilities]]
    #[gc(untraced)]
    capabilities: RefCell<MediaTrackCapabilities>,

    // [[Constraints]]
    #[gc(untraced)]
    constraints: RefCell<MediaTrackConstraints>,

    // [[Settings]]
    #[gc(untraced)]
    settings: RefCell<MediaTrackSettings>,
}

impl Wrappable for MediaStreamTrack {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

impl GetTheParent for MediaStreamTrack {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}

impl EventListenerListChanged for MediaStreamTrack {
    fn event_listener_list_changed(this: Ref<Self>) {
        this.update_pending_activity();
    }
}

impl MediaStreamTrack {
    /// https://w3c.github.io/mediacapture-main/#dfn-create-a-mediastreamtrack
    pub(crate) fn create(vm: &Vm, kind: MediaStreamTrackKind, label: Utf16String, muted: bool) -> Ref<Self> {
        // 1. Let track be a new object of type source's MediaStreamTrack source type.
        let track = allocate(vm, |_| Self::new(kind, label, muted));
        AnyMediaStreamTrack::MediaStreamTrack(track).initialize();

        // FIXME: 2. If mediaDevicesToTieSourceTo is not null, tie track source to MediaDevices with source and mediaDevicesToTieSourceTo.
        // FIXME: 3. Run source's MediaStreamTrack source-specific construction steps with track as parameter.

        // 4. Return track.
        track
    }

    pub(super) fn new(kind: MediaStreamTrackKind, label: Utf16String, muted: bool) -> Self {
        // Initialize track with the following internal slots:
        // NB: TrackMedia holds [[Source]], which whoever makes the track gives it.
        Self {
            event_target: CppEventTarget::new(),
            this: RecordedCell::new(None),
            // SAFETY: LibWeb returns a new, live TrackMedia.
            media: unsafe { CppCell::from_raw(web_track_media_create()) },
            realm_of_source: RecordedCell::new(None),

            // [[Id]]: See MediaStream.id attribute for guidelines on how to generate such an identifier.
            id: generate_random_uuid(),

            // [[Kind]]: "audio" if source is an audio source, or "video" if source is a video source.
            kind,

            // [[Label]]: source label or empty string.
            label,

            // [[ReadyState]]: "live".
            ready_state: Cell::new(MediaStreamTrackState::Live),

            // [[Enabled]]: true.
            enabled: Cell::new(true),

            // [[Muted]]: true if source is muted, false otherwise.
            muted: Cell::new(muted),

            // [[Capabilities]], [[Constraints]], and [[Settings]], all initialized as specified in the ConstrainablePattern.
            // NB: Only a track of a display has capabilities so far.
            capabilities: RefCell::default(),
            constraints: RefCell::default(),
            settings: RefCell::default(),
            // FIXME: [[Restrictable]], initialized to false.
        }
    }

    pub(crate) fn kind_value(&self) -> MediaStreamTrackKind {
        self.kind
    }

    pub(crate) fn id_value(&self) -> &Utf16String {
        &self.id
    }

    pub(crate) fn is_muted(&self) -> bool {
        self.muted.get()
    }

    pub(crate) fn label_value(&self) -> &Utf16String {
        &self.label
    }

    pub(crate) fn enabled_value(&self) -> bool {
        self.enabled.get()
    }

    pub(crate) fn is_live(&self) -> bool {
        self.ready_state.get() == MediaStreamTrackState::Live
    }

    pub(crate) fn channel_count(&self) -> Option<u32> {
        self.settings.borrow().channel_count
    }

    pub(crate) fn set_settings(&self, settings: MediaTrackSettings) {
        *self.settings.borrow_mut() = settings;
    }

    pub(crate) fn media(&self) -> &CppCell {
        &self.media
    }

    fn update_audio_silence_state(&self) {
        let silenced = !self.enabled.get() || self.muted.get() || !self.is_live();
        // SAFETY: The media is live.
        unsafe { web_track_media_set_silenced(self.media.as_ptr(), silenced) };
    }

    fn notify_video_sinks_of_output_change(&self) {
        if self.kind == MediaStreamTrackKind::Video {
            // SAFETY: The media is live.
            unsafe { web_track_media_notify_video_sinks_of_output_change(self.media.as_ptr()) };
        }
    }

    /// Notes that the track's source is tied to the MediaDevices of the realm.
    pub(super) fn source_was_tied_to(&self, realm: Gc<Realm>) {
        self.realm_of_source.set(Some(realm));
        self.update_pending_activity();
    }

    // NB: A page can wait for an event of a track that it no longer refers to. The source tells the track of a change
    //     only while the track is there, so the track stays alive until the last event it can fire.
    fn update_pending_activity(&self) {
        let Some(realm) = self.realm_of_source.get() else {
            return;
        };
        let waits_for_event = ["ended", "mute", "unmute"]
            .into_iter()
            .any(|event_name| self.event_target.has_event_listener(event_name));
        self.event_target
            .set_has_pending_activity(realm, self.is_live() && waits_for_event);
    }

    fn fire_event(&self, event_name: &str) {
        self.event_target
            .dispatch_event(Event::create(event_name, false, false, false));
    }

    /// https://w3c.github.io/mediacapture-main/#dom-mediastreamtrack-kind
    pub(crate) fn kind(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<MediaStreamTrackKind> {
        Ok(self.kind)
    }

    /// https://w3c.github.io/mediacapture-main/#dom-mediastreamtrack-id
    pub(crate) fn id(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.id.clone())
    }

    /// https://w3c.github.io/mediacapture-main/#dom-mediastreamtrack-label
    pub(crate) fn label(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.label.clone())
    }

    /// https://w3c.github.io/mediacapture-main/#dom-mediastreamtrack-enabled
    pub(crate) fn enabled(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.enabled.get())
    }

    /// https://w3c.github.io/mediacapture-main/#dom-mediastreamtrack-enabled
    pub(crate) fn set_enabled(&self, _: &BrandedCallContext<'_>, value: bool) -> WebIdlResult<()> {
        // On setting, it must be set to the new value.
        let was_enabled = self.enabled.replace(value);

        // NB: The source of a disabled track keeps running, so that enabling the track again is cheap.
        self.update_audio_silence_state();
        if self.kind == MediaStreamTrackKind::Video && was_enabled != value {
            self.notify_video_sinks_of_output_change();
        }
        Ok(())
    }

    /// https://w3c.github.io/mediacapture-main/#dom-mediastreamtrack-muted
    pub(crate) fn muted(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.muted.get())
    }

    /// https://w3c.github.io/mediacapture-main/#set-track-muted
    pub(crate) fn set_muted(&self, muted: bool) {
        // 1. If track.[[Muted]] is already newState, then abort these steps.
        if self.muted.get() == muted {
            return;
        }

        // 2. Set track.[[Muted]] to newState.
        self.muted.set(muted);
        self.update_audio_silence_state();
        self.notify_video_sinks_of_output_change();

        // 3. If newState is true let eventName be mute, otherwise unmute.
        let event_name = if muted { "mute" } else { "unmute" };

        // 4. Fire an event named eventName on track.
        self.fire_event(event_name);
    }

    /// https://w3c.github.io/mediacapture-main/#dom-mediastreamtrack-readystate
    pub(crate) fn ready_state(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<MediaStreamTrackState> {
        Ok(self.ready_state.get())
    }

    /// https://w3c.github.io/mediacapture-main/#dom-mediastreamtrack-clone
    pub(crate) fn clone(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<AnyMediaStreamTrack> {
        // When the clone() method is invoked, the User Agent MUST return the result of clone a track with this.
        Ok(self.clone_a_track(cx.vm()))
    }

    /// https://w3c.github.io/mediacapture-main/#clone-a-track
    pub(super) fn clone_a_track(&self, vm: &Vm) -> AnyMediaStreamTrack {
        // 1. Let track be the MediaStreamTrack object to be cloned.
        // 2. Let source be track's [[Source]].
        // NB: The media of the track shares its source with the clone's in step 8.

        // 3. Let trackClone be the result of creating a MediaStreamTrack with source and null.
        let track_clone = match self.this.get().expect("a track knows itself after allocation") {
            AnyMediaStreamTrack::MediaStreamTrack(_) => {
                AnyMediaStreamTrack::MediaStreamTrack(Self::create(vm, self.kind, self.label.clone(), self.muted.get()))
            }
            AnyMediaStreamTrack::CanvasCaptureMediaStreamTrack(track) => {
                AnyMediaStreamTrack::CanvasCaptureMediaStreamTrack(CanvasCaptureMediaStreamTrack::create(
                    vm,
                    track.canvas_value(),
                    self.label.clone(),
                    self.muted.get(),
                ))
            }
        };

        // 4. Set trackClone's [[ReadyState]] to track's [[ReadyState]] value.
        track_clone.ready_state.set(self.ready_state.get());

        // 5. Set trackClone's [[Capabilities]] to a clone of track's [[Capabilities]].
        track_clone.capabilities.replace(self.capabilities.borrow().clone());

        // 6. Set trackClone's [[Constraints]] to a clone of track's [[Constraints]].
        track_clone.constraints.replace(self.constraints.borrow().clone());

        // 7. Set trackClone's [[Settings]] to a clone of track's [[Settings]].
        track_clone.settings.replace(self.settings.borrow().clone());

        track_clone.enabled.set(self.enabled.get());
        track_clone.update_audio_silence_state();

        // 8. Run source MediaStreamTrack source-specific clone steps with track and trackClone as parameters.
        // SAFETY: The media of both tracks is live.
        unsafe { web_track_media_share_source_with_clone(self.media.as_ptr(), track_clone.media.as_ptr()) };

        // 9. Return trackClone.
        track_clone
    }

    /// https://w3c.github.io/mediacapture-main/#dom-mediastreamtrack-stop
    pub(crate) fn stop(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        self.stop_steps();
        Ok(())
    }

    /// https://w3c.github.io/mediacapture-main/#dom-mediastreamtrack-stop
    pub(super) fn stop_steps(&self) {
        // 1. Let track be the current MediaStreamTrack object.
        // 2. If track's [[ReadyState]] is "ended", then abort these steps.
        if !self.is_live() {
            return;
        }

        // 3. Notify track's source that track is ended.
        // SAFETY: The media is live.
        unsafe { web_track_media_leave_source(self.media.as_ptr()) };

        // 4. Set track's [[ReadyState]] to "ended".
        self.ready_state.set(MediaStreamTrackState::Ended);
        self.update_pending_activity();

        self.update_audio_silence_state();
        // SAFETY: The media is live.
        unsafe { web_track_media_run_ended_callbacks(self.media.as_ptr()) };
        self.notify_video_sinks_of_output_change();
    }

    /// https://w3c.github.io/mediacapture-main/#track-ended
    pub(crate) fn end(&self) {
        // 1. If track's [[ReadyState]] has the value "ended" already, then abort these steps.
        if !self.is_live() {
            return;
        }

        // 2. Set track's [[ReadyState]] to "ended".
        // 3. Notify track's [[Source]] that track is ended so that the source may be stopped, unless other
        //    MediaStreamTrack objects depend on it.
        self.stop_steps();

        // 4. Fire an event named ended at the object.
        self.fire_event("ended");
    }

    /// https://w3c.github.io/mediacapture-main/#dom-mediastreamtrack-getcapabilities
    pub(crate) fn get_capabilities(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<MediaTrackCapabilities> {
        Ok(self.capabilities.borrow().clone())
    }

    /// https://w3c.github.io/mediacapture-main/#dom-mediastreamtrack-getconstraints
    pub(crate) fn get_constraints(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<MediaTrackConstraints> {
        Ok(self.constraints.borrow().clone())
    }

    /// https://w3c.github.io/mediacapture-main/#dom-mediastreamtrack-getsettings
    pub(crate) fn get_settings(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<MediaTrackSettings> {
        let mut settings = self.settings.borrow().clone();
        if let Some(AnyMediaStreamTrack::CanvasCaptureMediaStreamTrack(track)) = self.this.get() {
            let size = html_canvas_element::bitmap_size(&track.canvas_value());
            settings.width = Some(size.width.unsigned_abs());
            settings.height = Some(size.height.unsigned_abs());
        }
        Ok(settings)
    }

    /// https://w3c.github.io/mediacapture-main/#dom-mediastreamtrack-applyconstraints
    pub(crate) fn apply_constraints(
        &self,
        cx: &BrandedCallContext<'_>,
        promise: StoredPromise,
        constraints: MediaTrackConstraints,
    ) -> WebIdlResult<()> {
        *self.constraints.borrow_mut() = constraints;

        // FIXME: Apply constraints to the underlying source and update settings.

        promise.resolve(cx.vm(), Value::UNDEFINED);
        Ok(())
    }
}

/// An object of MediaStreamTrack or of an interface that inherits from it.
#[derive(Clone, Copy, PartialEq, Trace)]
pub(crate) enum AnyMediaStreamTrack {
    MediaStreamTrack(Ref<MediaStreamTrack>),
    CanvasCaptureMediaStreamTrack(Ref<CanvasCaptureMediaStreamTrack>),
}

impl Deref for AnyMediaStreamTrack {
    type Target = MediaStreamTrack;

    fn deref(&self) -> &MediaStreamTrack {
        match self {
            Self::MediaStreamTrack(track) => track,
            Self::CanvasCaptureMediaStreamTrack(track) => {
                let track: &CanvasCaptureMediaStreamTrack = track;
                track.parent()
            }
        }
    }
}

/// https://webidl.spec.whatwg.org/#js-interface
impl ToJs for AnyMediaStreamTrack {
    fn to_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<raw::Value> {
        match self {
            Self::MediaStreamTrack(track) => track.to_js(cx),
            Self::CanvasCaptureMediaStreamTrack(track) => track.to_js(cx),
        }
    }
}

impl AnyMediaStreamTrack {
    pub(crate) fn as_abi(self) -> *mut c_void {
        match self {
            Self::MediaStreamTrack(track) => cell_into_abi(track),
            Self::CanvasCaptureMediaStreamTrack(track) => cell_into_abi(track),
        }
    }

    pub(crate) fn from_abi(cell: &InterfaceCell) -> Self {
        match cell.object_if::<MediaStreamTrack>() {
            Some(track) => Self::MediaStreamTrack(track),
            None => Self::CanvasCaptureMediaStreamTrack(cell.object()),
        }
    }

    /// Finishes a newly allocated track, whose parts refer back to it.
    pub(super) fn initialize(self) {
        self.this.set(Some(self));
        match self {
            Self::MediaStreamTrack(track) => {
                self.event_target.set_owner(track);
                self.event_target
                    .set_event_listener_list_changed_steps::<MediaStreamTrack>();
            }
            Self::CanvasCaptureMediaStreamTrack(track) => self.event_target.set_owner(track),
        }
        // SAFETY: The media and the track are live.
        unsafe { web_track_media_set_track(self.media.as_ptr(), self.as_abi()) };
        self.update_audio_silence_state();
    }
}

pub(crate) struct WeakMediaStreamTrack(GcWeak<c_void>);

impl WeakMediaStreamTrack {
    pub(crate) fn new(vm: &Vm, track: AnyMediaStreamTrack) -> Self {
        let cell = NonNull::new(track.as_abi()).expect("a track has a cell");
        // SAFETY: The track is live.
        Self(GcWeak::new(vm.heap(), unsafe { Gc::from_non_null(cell) }))
    }

    pub(crate) fn get(&self) -> Option<AnyMediaStreamTrack> {
        let cell = self.0.get()?;
        // SAFETY: A cell that the weak reference still has is live, and it is that of a track.
        Some(AnyMediaStreamTrack::from_abi(unsafe {
            InterfaceCell::from_raw(cell.as_ptr())
        }))
    }
}

/// # Safety
///
/// `label` must be a raw AK::Utf16String that the caller hands over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_media_stream_track_create(
    kind: MediaStreamTrackKind,
    label: usize,
    muted: bool,
) -> *mut c_void {
    // SAFETY: The caller hands over the label.
    let label = unsafe { Utf16String::from_raw_owned(label) };
    cell_into_abi(MediaStreamTrack::create(Vm::of_this_thread(), kind, label, muted))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_stream_track_media(track: &InterfaceCell) -> *mut c_void {
    AnyMediaStreamTrack::from_abi(track).media.as_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_stream_track_kind(track: &InterfaceCell) -> MediaStreamTrackKind {
    AnyMediaStreamTrack::from_abi(track).kind
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_stream_track_id(track: &InterfaceCell) -> usize {
    AnyMediaStreamTrack::from_abi(track).id.clone().into_raw()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_stream_track_label(track: &InterfaceCell) -> usize {
    AnyMediaStreamTrack::from_abi(track).label.clone().into_raw()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_stream_track_ready_state(track: &InterfaceCell) -> MediaStreamTrackState {
    AnyMediaStreamTrack::from_abi(track).ready_state.get()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_stream_track_enabled(track: &InterfaceCell) -> bool {
    AnyMediaStreamTrack::from_abi(track).enabled.get()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_stream_track_muted(track: &InterfaceCell) -> bool {
    AnyMediaStreamTrack::from_abi(track).muted.get()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_stream_track_set_muted(track: &InterfaceCell, muted: bool) {
    AnyMediaStreamTrack::from_abi(track).set_muted(muted);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_stream_track_stop(track: &InterfaceCell) {
    AnyMediaStreamTrack::from_abi(track).stop_steps();
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_stream_track_end(track: &InterfaceCell) {
    AnyMediaStreamTrack::from_abi(track).end();
}

/// The settings and capabilities of a track of a display that the user selected, whose frames are of the size given,
/// at the rate given, if the track has had one.
/// https://w3c.github.io/mediacapture-screen-share/#extensions-to-mediatracksettings
///
/// # Safety
///
/// `device_id` must be a raw AK::Utf16String that the caller hands over.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn web_rust_media_stream_track_set_display_capture_settings(
    track: &InterfaceCell,
    device_id: usize,
    surface: DisplayCaptureSurface,
    has_frame_size: bool,
    width: u32,
    height: u32,
    has_frame_rate: bool,
    frame_rate: f64,
    shows_cursor: bool,
) {
    let track = AnyMediaStreamTrack::from_abi(track);
    // SAFETY: The caller hands over the ID.
    let device_id = unsafe { Utf16String::from_raw_owned(device_id) };
    let display_surface = Utf16String::from_utf8(surface.name());
    let cursor = Utf16String::from_utf8(if shows_cursor { "always" } else { "never" });
    let frame_size = (has_frame_size && width > 0 && height > 0).then_some((width, height));
    track.capabilities.replace(MediaTrackCapabilities {
        device_id: Some(device_id.clone()),
        display_surface: Some(display_surface.clone()),
        logical_surface: Some(true),
        cursor: Some(vec![Utf16String::from_utf8("never"), Utf16String::from_utf8("always")]),
        ..Default::default()
    });
    track.set_settings(MediaTrackSettings {
        device_id: Some(device_id),
        display_surface: Some(display_surface),
        logical_surface: Some(true),
        cursor: Some(cursor),
        width: frame_size.map(|(width, _)| width),
        height: frame_size.map(|(_, height)| height),
        aspect_ratio: frame_size.map(|(width, height)| f64::from(width) / f64::from(height)),
        frame_rate: has_frame_rate.then_some(frame_rate),
        ..Default::default()
    });
}
