/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLVideoElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/media.html#htmlvideoelement

use core::ffi::c_void;
use core::ptr::null_mut;

use libjs_rust::api::{Gc, MarkedVec, PropertyKey, Realm, Value, Vm};

use crate::bindings::callback::CallbackFunction;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_node::DomNode;
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::{Ref, create_dictionary_object, report_an_exception};
use crate::bindings::world::{BrandedCallContext, StoredPromise, with_call_context};
use crate::bindings::{Exception, WebIdlResult};
use crate::html::video_playback_quality::VideoPlaybackQuality;

/// The current high resolution time of the relevant global object of a video element and its video frame counts since
/// it last loaded, as HTMLVideoElement.cpp has them.
#[repr(C)]
struct PlaybackQualityValues {
    current_time: f64,
    presented_frames: u64,
    dropped_frames: u64,
}

/// The VideoFrameCallbackMetadata dictionary of the latest presented frame of a video, as HTMLVideoElement.cpp has it,
/// https://wicg.github.io/video-rvfc/#dictdef-videoframecallbackmetadata
#[repr(C)]
pub struct VideoFrameCallbackMetadata {
    presentation_time: f64,
    expected_display_time: f64,
    width: u32,
    height: u32,
    media_time: f64,
    presented_frames: f64,
}

unsafe extern "C" {
    fn web_html_video_element_playback_quality_values(video: *mut c_void) -> PlaybackQualityValues;
    fn web_html_video_element_running_video_frame_request_callback(
        video: *mut c_void,
        index: usize,
        callback: *mut *mut c_void,
    ) -> bool;
    fn web_html_video_element_video_width(video: *mut c_void) -> u32;
    fn web_html_video_element_video_height(video: *mut c_void) -> u32;
    fn web_html_video_element_request_video_frame_callback(video: *mut c_void, callback: *mut c_void) -> u32;
    fn web_html_video_element_cancel_video_frame_callback(video: *mut c_void, handle: u32);
    fn web_html_video_element_request_picture_in_picture(video: *mut c_void, promise: *mut c_void);
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-video-videowidth
pub(crate) fn video_width(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    // SAFETY: The node is a live video element.
    Ok(unsafe { web_html_video_element_video_width(this.as_ptr()) })
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-video-videoheight
pub(crate) fn video_height(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    // SAFETY: The node is a live video element.
    Ok(unsafe { web_html_video_element_video_height(this.as_ptr()) })
}

/// https://wicg.github.io/video-rvfc/#dom-htmlvideoelement-requestvideoframecallback
pub(crate) fn request_video_frame_callback(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    callback: CallbackFunction,
) -> WebIdlResult<u32> {
    // SAFETY: The node is a live video element, and the callback is live.
    Ok(unsafe { web_html_video_element_request_video_frame_callback(this.as_ptr(), callback.as_ptr()) })
}

/// https://wicg.github.io/video-rvfc/#dom-htmlvideoelement-cancelvideoframecallback
pub(crate) fn cancel_video_frame_callback(this: &DomNode, _: &BrandedCallContext<'_>, handle: u32) -> WebIdlResult<()> {
    // SAFETY: The node is a live video element.
    unsafe { web_html_video_element_cancel_video_frame_callback(this.as_ptr(), handle) };
    Ok(())
}

/// https://w3c.github.io/picture-in-picture/#dom-htmlvideoelement-requestpictureinpicture
pub(crate) fn request_picture_in_picture(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    promise: StoredPromise,
) -> WebIdlResult<()> {
    let promise = promise.raw();
    // SAFETY: The node is a live video element, and the promise is live.
    unsafe { web_html_video_element_request_picture_in_picture(this.as_ptr(), promise.as_ptr().cast()) };
    Ok(())
}

/// https://w3c.github.io/media-playback-quality/#dom-htmlvideoelement-getvideoplaybackquality
pub(crate) fn get_video_playback_quality(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
) -> WebIdlResult<Ref<VideoPlaybackQuality>> {
    // SAFETY: The node is a live video element.
    let values = unsafe { web_html_video_element_playback_quality_values(this.as_ptr()) };
    let clamp_count = |count: u64| u32::try_from(count).unwrap_or(u32::MAX);

    // 1. Let playbackQuality be a new instance of VideoPlaybackQuality.
    // 2. Set playbackQuality.creationTime to the current high resolution time.
    // 3. Set playbackQuality.totalVideoFrames to the current value of the total video frame count.
    // 4. Set playbackQuality.droppedVideoFrames to the current value of the dropped video frame count.
    // 5. [DEPRECATED] Set playbackQuality.corruptedVideoFrames to the current value of the corrupted video frame count.
    // 6. Return playbackQuality.
    Ok(VideoPlaybackQuality::create(
        cx.vm(),
        values.current_time,
        clamp_count(values.dropped_frames),
        clamp_count(values.presented_frames.wrapping_add(values.dropped_frames)),
    ))
}

/// Steps 8.1 and 8.2 of https://wicg.github.io/video-rvfc/#video-rvfc-procedures, for each callback that the video
/// runs, with the metadata as a dictionary object of the realm of the relevant settings object of the video, to whose
/// console what a callback throws is reported.
///
/// # Safety
///
/// `video` must be a live HTMLVideoElement that is running its video frame request callbacks.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_run_video_frame_request_callbacks(
    video: *mut c_void,
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    now: f64,
    metadata: &VideoFrameCallbackMetadata,
) {
    let vm = Vm::of_this_thread();
    let realm = CppEnvironmentSettingsObject::from_lent(settings).realm();
    let create_metadata_object = |realm: Gc<Realm>| {
        let metadata_object = with_call_context(vm, realm, create_dictionary_object);
        let members = [
            ("presentationTime", Value::from_f64(metadata.presentation_time)),
            ("expectedDisplayTime", Value::from_f64(metadata.expected_display_time)),
            ("width", Value::from_f64(f64::from(metadata.width))),
            ("height", Value::from_f64(f64::from(metadata.height))),
            ("mediaTime", Value::from_f64(metadata.media_time)),
            ("presentedFrames", Value::from_f64(metadata.presented_frames)),
        ];
        for (name, value) in members {
            // NB: Defining a data property of a new ordinary object cannot fail.
            let _ = metadata_object.create_data_property_or_throw(vm, &PropertyKey::from_utf8(name), value);
        }
        metadata_object
    };
    // NB: The callbacks share the metadata, but a callback of another world than the main one gets it as a dictionary
    //     object of its own realm, which the callbacks of that world share.
    let metadata_objects: MarkedVec<Value> = MarkedVec::new(vm);
    let metadata_object_for = |realm: Gc<Realm>| {
        let existing = metadata_objects
            .values()
            .iter()
            .find(|value: &&Value| value.as_object().shape().realm() == realm)
            .map(|value| value.as_object());
        existing.unwrap_or_else(|| {
            let metadata_object = create_metadata_object(realm);
            metadata_objects.push(Value::from_object(metadata_object));
            metadata_object
        })
    };

    // 8. For each entry of callbacks:
    let mut index = 0;
    let mut callback = null_mut();
    // SAFETY: Guaranteed by the caller.
    while unsafe { web_html_video_element_running_video_frame_request_callback(video, index, &raw mut callback) } {
        index += 1;

        // 1. If entry's canceled boolean is true, continue.
        if callback.is_null() {
            continue;
        }

        // 2. Invoke entry with « now, metadata » and "report".
        // SAFETY: The video holds the live callback function of the entry.
        let callback = unsafe { CallbackFunction::from_raw(callback) };
        let metadata_object = metadata_object_for(callback.callback_realm());
        if let Err(Exception::Thrown(error)) =
            callback.invoke_detached(vm, (), (now, Value::from_object(metadata_object)))
        {
            report_an_exception(realm, error.value());
        }
    }
}
