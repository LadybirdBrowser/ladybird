/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLMediaElement that are implemented in Rust.

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{Date, Object, Value, Vm};
use libweb_rust::dom::bindings::{
    self as dom_bindings, MEDIA_ERR_SRC_NOT_SUPPORTED, MediaException, MediaFlag, MediaNumber, MediaObject,
    MediaProviderKind, MediaSteps,
};
use libweb_rust::dom::node::NodeCell;

use crate::bindings::conversions::UsvString;
use crate::bindings::dom_node::{DomNode, dom_exception};
use crate::bindings::interface::{Ref, cell_from_abi, cell_into_abi, interface_object_ref};
use crate::bindings::promise::promise_from_abi;
use crate::bindings::world::{self, BrandedCallContext, StoredPromise, ToWorldValue};
use crate::bindings::{Exception, WebIdlResult};
use crate::file_api::blob::AnyBlob;
use crate::html::audio_track_list::AudioTrackList;
use crate::html::media_error::MediaError;
use crate::html::text_track::{TextTrack, TextTrackKind};
use crate::html::text_track_list::{self, TextTrackList};
use crate::html::time_ranges::{TimeRange, TimeRanges};
use crate::html::video_track_list::VideoTrackList;
use crate::media_capture::media_stream::MediaStream;
use crate::media_source_extensions::media_source::{AnyMediaSource, TrackListKind, media_element_track_list};

/// https://html.spec.whatwg.org/multipage/media.html#mediaprovider
pub(crate) enum MediaProvider {
    MediaStream(Ref<MediaStream>),
    MediaSource(AnyMediaSource),
    Blob(AnyBlob),
}

/// https://html.spec.whatwg.org/multipage/media.html#canplaytyperesult
#[derive(Clone, Copy)]
pub(crate) enum CanPlayTypeResult {
    Empty,
    Maybe,
    Probably,
}

unsafe extern "C" {
    fn web_html_media_element_can_play_type(element: *mut c_void, r#type: usize) -> u8;
    fn web_html_media_element_timeline_offset(element: *mut c_void) -> f64;
}

fn flag(this: &DomNode, flag: MediaFlag) -> bool {
    dom_bindings::media_flag(this.on_main_thread(), this.cell(), flag)
}

fn number(this: &DomNode, number: MediaNumber) -> f64 {
    dom_bindings::media_number(this.on_main_thread(), this.cell(), number)
}

fn steps(this: &DomNode, steps: MediaSteps, value: f64) -> WebIdlResult<()> {
    media_result(dom_bindings::media_steps(
        this.on_main_thread(),
        this.cell(),
        steps,
        value,
    ))
}

fn media_result(exception: MediaException) -> WebIdlResult<()> {
    match exception {
        MediaException::None => Ok(()),
        MediaException::IndexSizeError => Err(Exception::Dom(
            "IndexSizeError",
            Utf16String::from_utf8("Volume must be in the range 0.0 to 1.0, inclusive"),
        )),
        MediaException::NotSupportedError => Err(Exception::Dom(
            "NotSupportedError",
            Utf16String::from_utf8("Playback rate is outside of the supported range."),
        )),
    }
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-error
pub(crate) fn error(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<MediaError>>> {
    let error = dom_bindings::media_object(this.on_main_thread(), this.cell(), MediaObject::Error);
    // SAFETY: The object is the live cell of a MediaError.
    Ok(error.map(|error| unsafe { cell_from_abi(error.as_ptr()) }))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-srcobject
pub(crate) fn src_object(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<MediaProvider>> {
    // The srcObject IDL attribute, on getting, must return the element's assigned media provider object, if any, or
    // null otherwise.
    let Some((kind, provider)) = dom_bindings::media_src_object(this.on_main_thread(), this.cell()) else {
        return Ok(None);
    };
    let provider = provider.as_ptr();
    // SAFETY: The provider is the live cell of an object of its kind.
    Ok(unsafe {
        match kind {
            MediaProviderKind::None => None,
            MediaProviderKind::MediaStream => Some(MediaProvider::MediaStream(cell_from_abi(provider))),
            MediaProviderKind::MediaSource => Some(MediaProvider::MediaSource(AnyMediaSource::from_abi(provider))),
            MediaProviderKind::Blob => Some(MediaProvider::Blob(AnyBlob::from_abi(provider))),
        }
    })
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-srcobject
pub(crate) fn set_src_object(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    value: Option<MediaProvider>,
) -> WebIdlResult<()> {
    let (kind, provider) = match value {
        None => (MediaProviderKind::None, None),
        Some(MediaProvider::MediaStream(stream)) => {
            (MediaProviderKind::MediaStream, Some(interface_object_ref(stream)))
        }
        Some(MediaProvider::MediaSource(AnyMediaSource::MediaSource(source))) => {
            (MediaProviderKind::MediaSource, Some(interface_object_ref(source)))
        }
        Some(MediaProvider::MediaSource(AnyMediaSource::ManagedMediaSource(source))) => {
            (MediaProviderKind::MediaSource, Some(interface_object_ref(source)))
        }
        Some(MediaProvider::Blob(AnyBlob::Blob(blob))) => (MediaProviderKind::Blob, Some(interface_object_ref(blob))),
        Some(MediaProvider::Blob(AnyBlob::File(file))) => (MediaProviderKind::Blob, Some(interface_object_ref(file))),
    };
    media_result(dom_bindings::set_media_src_object(
        this.on_main_thread(),
        this.cell(),
        kind,
        provider,
    ))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-currentsrc
pub(crate) fn current_src(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
    let current_src = dom_bindings::media_current_src(this.on_main_thread(), this.cell());
    Ok(UsvString::from_utf16_string(&current_src))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-networkstate
pub(crate) fn network_state(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<u16> {
    Ok(dom_bindings::media_network_state(this.on_main_thread(), this.cell()))
}

fn create_time_ranges(vm: &Vm, ranges: impl IntoIterator<Item = (f64, f64)>) -> Ref<TimeRanges> {
    let ranges = ranges
        .into_iter()
        .map(|(start, end)| TimeRange { start, end })
        .collect();
    TimeRanges::create(vm, ranges)
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-buffered
pub(crate) fn buffered(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<TimeRanges>> {
    let ranges = dom_bindings::media_buffered_ranges(this.on_main_thread(), this.cell());
    Ok(create_time_ranges(cx.vm(), ranges))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-load
pub(crate) fn load(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    steps(this, MediaSteps::Load, 0.0)
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-navigator-canplaytype
pub(crate) fn can_play_type(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    r#type: Utf16String,
) -> WebIdlResult<CanPlayTypeResult> {
    // SAFETY: The node is a live media element, and the string is lent for the call.
    Ok(
        match unsafe { web_html_media_element_can_play_type(this.as_ptr(), r#type.raw_identity()) } {
            0 => CanPlayTypeResult::Empty,
            1 => CanPlayTypeResult::Maybe,
            _ => CanPlayTypeResult::Probably,
        },
    )
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-readystate
pub(crate) fn ready_state(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<u16> {
    Ok(dom_bindings::media_ready_state(this.on_main_thread(), this.cell()))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-seeking
pub(crate) fn seeking(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(flag(this, MediaFlag::Seeking))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-currenttime
pub(crate) fn current_time(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(number(this, MediaNumber::CurrentTime))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-currenttime
pub(crate) fn set_current_time(this: &DomNode, _: &BrandedCallContext<'_>, value: f64) -> WebIdlResult<()> {
    steps(this, MediaSteps::SetCurrentTime, value)
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-fastseek
pub(crate) fn fast_seek(this: &DomNode, _: &BrandedCallContext<'_>, time: f64) -> WebIdlResult<()> {
    steps(this, MediaSteps::FastSeek, time)
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-duration
pub(crate) fn duration(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(number(this, MediaNumber::Duration))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-getstartdate
pub(crate) fn get_start_date<'w>(this: &DomNode, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
    // The getStartDate() method must return a new Date object representing the current timeline offset.
    // SAFETY: The node is a live media element.
    let timeline_offset = unsafe { web_html_media_element_timeline_offset(this.as_ptr()) };
    Ok(Value::from_object(Date::create(cx.vm(), cx.realm(), timeline_offset).upcast::<Object>()).to_world_value(cx))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-paused
pub(crate) fn paused(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(flag(this, MediaFlag::Paused))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-defaultplaybackrate
pub(crate) fn default_playback_rate(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(number(this, MediaNumber::DefaultPlaybackRate))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-defaultplaybackrate
pub(crate) fn set_default_playback_rate(this: &DomNode, _: &BrandedCallContext<'_>, value: f64) -> WebIdlResult<()> {
    steps(this, MediaSteps::SetDefaultPlaybackRate, value)
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-playbackrate
pub(crate) fn playback_rate(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(number(this, MediaNumber::PlaybackRate))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-playbackrate
pub(crate) fn set_playback_rate(this: &DomNode, _: &BrandedCallContext<'_>, value: f64) -> WebIdlResult<()> {
    steps(this, MediaSteps::SetPlaybackRate, value)
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-played
pub(crate) fn played(_: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<TimeRanges>> {
    // The played attribute must return a new static normalized TimeRanges object that represents the ranges of points
    // on the media timeline of the media resource reached through the usual monotonic increase of the current playback
    // position during normal playback, if any, at the time the attribute is evaluated.
    // FIXME: Actually add the correct ranges
    Ok(create_time_ranges(cx.vm(), []))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-seekable
pub(crate) fn seekable(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<TimeRanges>> {
    let range = dom_bindings::media_seekable_range(this.on_main_thread(), this.cell());
    Ok(create_time_ranges(cx.vm(), range))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-ended
pub(crate) fn ended(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(flag(this, MediaFlag::Ended))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-play
pub(crate) fn play(this: &DomNode, cx: &BrandedCallContext<'_>, promise: StoredPromise) -> WebIdlResult<()> {
    play_with_promise(cx.vm(), this.cell(), promise);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-play
fn play_with_promise(vm: &Vm, this: &NodeCell, promise: StoredPromise) {
    let on_main_thread = world::on_main_thread(vm);

    // 1. If the media element is not allowed to play, then return a promise rejected with a "NotAllowedError"
    //    DOMException.
    if !dom_bindings::media_is_allowed_to_play(on_main_thread, this) {
        promise.reject_with_exception(
            vm,
            dom_exception(
                "NotAllowedError",
                "Media playback is not allowed without user interaction",
            ),
        );
        return;
    }

    // 2. If the media element's error attribute is not null and its code is MEDIA_ERR_SRC_NOT_SUPPORTED, then return a
    //    promise rejected with a "NotSupportedError" DOMException.
    if let Some(error) = dom_bindings::media_object(on_main_thread, this, MediaObject::Error) {
        // SAFETY: The object is the live cell of a MediaError.
        let error: Ref<MediaError> = unsafe { cell_from_abi(error.as_ptr()) };
        if error.code == u16::from(MEDIA_ERR_SRC_NOT_SUPPORTED) {
            promise.reject_with_exception(vm, Exception::Dom("NotSupportedError", error.message.clone()));
            return;
        }
    }

    // 3. Let promise be a new promise and append promise to the list of pending play promises.
    // SAFETY: The promise is live.
    unsafe {
        dom_bindings::append_media_pending_play_promise(on_main_thread, this, promise.raw().as_non_null().cast());
    }

    // 4. Run the internal play steps for the media element.
    dom_bindings::media_steps(on_main_thread, this, MediaSteps::InternalPlaySteps, 0.0);
}

/// The steps of play(), for C++, with a promise that it made.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_html_media_element_play(element: &NodeCell, promise: *mut c_void) {
    // SAFETY: C++ lends a live promise.
    let promise = unsafe { promise_from_abi(promise) };
    play_with_promise(Vm::of_this_thread(), element, promise.into());
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-pause
pub(crate) fn pause(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    steps(this, MediaSteps::Pause, 0.0)
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-volume
pub(crate) fn volume(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(number(this, MediaNumber::Volume))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-volume
pub(crate) fn set_volume(this: &DomNode, _: &BrandedCallContext<'_>, value: f64) -> WebIdlResult<()> {
    steps(this, MediaSteps::SetVolume, value)
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-muted
pub(crate) fn muted(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(flag(this, MediaFlag::Muted))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-muted
pub(crate) fn set_muted(this: &DomNode, _: &BrandedCallContext<'_>, value: bool) -> WebIdlResult<()> {
    steps(this, MediaSteps::SetMuted, f64::from(u8::from(value)))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-audiotracks
pub(crate) fn audio_tracks(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<AudioTrackList>> {
    // SAFETY: LibWeb returns the live cell of the AudioTrackList of the element, which the element keeps alive.
    Ok(unsafe { cell_from_abi(media_element_track_list(this.as_ptr(), TrackListKind::Audio)) })
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-videotracks
pub(crate) fn video_tracks(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<VideoTrackList>> {
    // SAFETY: LibWeb returns the live cell of the VideoTrackList of the element, which the element keeps alive.
    Ok(unsafe { cell_from_abi(media_element_track_list(this.as_ptr(), TrackListKind::Video)) })
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-texttracks
pub(crate) fn text_tracks(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<TextTrackList>> {
    // SAFETY: LibWeb returns the live cell of the TextTrackList of the element, which the element keeps alive.
    Ok(unsafe { cell_from_abi(media_element_track_list(this.as_ptr(), TrackListKind::Text)) })
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-addtexttrack
pub(crate) fn add_text_track(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    kind: TextTrackKind,
    label: Utf16String,
    language: Utf16String,
) -> WebIdlResult<Ref<TextTrack>> {
    let list = text_tracks(this, cx)?;
    Ok(text_track_list::add_text_track(cx.vm(), list, kind, label, language))
}

/// # Safety
///
/// The node must be a live media element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_html_media_element_buffered(element: &NodeCell) -> *mut c_void {
    let ranges = dom_bindings::media_buffered_ranges(world::on_main_thread(Vm::of_this_thread()), element);
    cell_into_abi(create_time_ranges(Vm::of_this_thread(), ranges))
}

/// # Safety
///
/// The node must be a live media element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_html_media_element_seekable(element: &NodeCell) -> *mut c_void {
    let range = dom_bindings::media_seekable_range(world::on_main_thread(Vm::of_this_thread()), element);
    cell_into_abi(create_time_ranges(Vm::of_this_thread(), range))
}
