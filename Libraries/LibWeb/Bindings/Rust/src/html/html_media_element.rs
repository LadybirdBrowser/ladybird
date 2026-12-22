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
    self as dom_bindings, HookException, MediaException, MediaFlag, MediaNumber, MediaSteps,
};
use libweb_rust::dom::node::NodeCell;

use crate::bindings::conversions::UsvString;
use crate::bindings::dom_node::{DomNode, hook_exception};
use crate::bindings::interface::{Ref, cell_from_abi, cell_into_abi};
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

/// What the assigned media provider object of a media element is, as web_html_media_element_src_object() returns it.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum MediaProviderKind {
    None = 0,
    MediaStream = 1,
    MediaSource = 2,
    Blob = 3,
}

unsafe extern "C" {
    fn web_html_media_element_current_time(element: *mut c_void) -> f64;
    fn web_html_media_element_can_play_type(element: *mut c_void, r#type: usize) -> u8;
    fn web_html_media_element_timeline_offset(element: *mut c_void) -> f64;
    fn web_html_media_element_play(element: *mut c_void, promise: *mut c_void);
    fn web_html_media_element_src_object(element: *mut c_void, provider: *mut *mut c_void) -> MediaProviderKind;
    fn web_html_media_element_set_src_object(
        exception: *mut HookException,
        element: *mut c_void,
        kind: MediaProviderKind,
        provider: *mut c_void,
    ) -> bool;
    fn web_html_media_element_error(element: *mut c_void) -> *mut c_void;
}

fn flag(this: &DomNode, flag: MediaFlag) -> bool {
    // SAFETY: The node is a live media element, and the bindings run on the main thread.
    unsafe { dom_bindings::media_flag(this.cell(), flag) }
}

fn number(this: &DomNode, number: MediaNumber) -> f64 {
    // SAFETY: The node is a live media element, and the bindings run on the main thread.
    unsafe { dom_bindings::media_number(this.cell(), number) }
}

fn steps(this: &DomNode, steps: MediaSteps, value: f64) -> WebIdlResult<()> {
    // SAFETY: The node is a live media element, and the bindings run on the main thread.
    match unsafe { dom_bindings::media_steps(this.cell(), steps, value) } {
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
    // SAFETY: The node is a live media element.
    let error = unsafe { web_html_media_element_error(this.as_ptr()) };
    // SAFETY: LibWeb returns null or the live cell of the MediaError of the element, which the element keeps alive.
    Ok((!error.is_null()).then(|| unsafe { cell_from_abi(error) }))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-srcobject
pub(crate) fn src_object(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<MediaProvider>> {
    // The srcObject IDL attribute, on getting, must return the element's assigned media provider object, if any, or
    // null otherwise.
    let mut provider = core::ptr::null_mut();
    // SAFETY: The node is a live media element.
    let kind = unsafe { web_html_media_element_src_object(this.as_ptr(), &raw mut provider) };
    // SAFETY: LibWeb returns the live cell of the assigned media provider object, of the kind it returns, which the
    //         element keeps alive.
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
    cx: &BrandedCallContext<'_>,
    value: Option<MediaProvider>,
) -> WebIdlResult<()> {
    let (kind, provider) = match value {
        None => (MediaProviderKind::None, core::ptr::null_mut()),
        Some(MediaProvider::MediaStream(stream)) => (MediaProviderKind::MediaStream, cell_into_abi(stream)),
        Some(MediaProvider::MediaSource(source)) => (MediaProviderKind::MediaSource, source.cell_into_abi()),
        Some(MediaProvider::Blob(blob)) => (MediaProviderKind::Blob, blob.cell_into_abi()),
    };
    let mut exception = HookException::new();
    // SAFETY: The slot holds no exception, the node is a live media element, and the provider is null or the live cell
    //         of an object of its kind.
    if !unsafe { web_html_media_element_set_src_object(&raw mut exception, this.as_ptr(), kind, provider) } {
        return Err(hook_exception(cx.vm(), &mut exception));
    }
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-currentsrc
pub(crate) fn current_src(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
    // SAFETY: The node is a live media element, and the bindings run on the main thread.
    Ok(UsvString::from_utf16_string(&unsafe {
        dom_bindings::media_current_src(this.cell())
    }))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-networkstate
pub(crate) fn network_state(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<u16> {
    // SAFETY: The node is a live media element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::media_network_state(this.cell()) })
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
    // SAFETY: The node is a live media element, and the bindings run on the main thread.
    let ranges = unsafe { dom_bindings::media_buffered_ranges(this.cell()) };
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
    // SAFETY: The node is a live media element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::media_ready_state(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-seeking
pub(crate) fn seeking(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(flag(this, MediaFlag::Seeking))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-currenttime
pub(crate) fn current_time(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    // SAFETY: The node is a live media element.
    Ok(unsafe { web_html_media_element_current_time(this.as_ptr()) })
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
    // SAFETY: The node is a live media element, and the bindings run on the main thread.
    let range = unsafe { dom_bindings::media_seekable_range(this.cell()) };
    Ok(create_time_ranges(cx.vm(), range))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-ended
pub(crate) fn ended(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(flag(this, MediaFlag::Ended))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-play
pub(crate) fn play(this: &DomNode, _: &BrandedCallContext<'_>, promise: StoredPromise) -> WebIdlResult<()> {
    let promise = promise.raw();
    // SAFETY: The node is a live media element, and the promise is live.
    unsafe { web_html_media_element_play(this.as_ptr(), promise.as_ptr().cast()) };
    Ok(())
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
    // SAFETY: Guaranteed by the caller.
    let ranges = unsafe { dom_bindings::media_buffered_ranges(element) };
    cell_into_abi(create_time_ranges(Vm::of_this_thread(), ranges))
}

/// # Safety
///
/// The node must be a live media element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_html_media_element_seekable(element: &NodeCell) -> *mut c_void {
    // SAFETY: Guaranteed by the caller.
    let range = unsafe { dom_bindings::media_seekable_range(element) };
    cell_into_abi(create_time_ranges(Vm::of_this_thread(), range))
}
