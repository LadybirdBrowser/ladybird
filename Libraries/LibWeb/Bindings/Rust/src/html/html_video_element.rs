/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2026, Gregory Bertilson <gregory@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLVideoElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/media.html#htmlvideoelement

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libfetch_rust::infrastructure::http::request::CredentialsMode;
use libjs_rust::api::{Gc, MarkedVec, PropertyKey, Realm, Trace, Value, Vm};
use liburl_rust::Url;
use libweb_rust::dom::bindings::{self as dom_bindings, HAVE_NOTHING, VideoFrameCallbackMetadata};
use libweb_rust::dom::node::NodeCell;

use crate::bindings::callback::CallbackFunction;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, WeakCppCell, cpp_class};
use crate::bindings::dom_node::{DomNode, dom_exception};
use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::bindings::global_object::window_from_global_object;
use crate::bindings::interface::{
    Ref, cell_from_abi, create_dictionary_object, realm_of_node_document, report_an_exception,
};
use crate::bindings::promise::promise_from_abi;
use crate::bindings::world::{BrandedCallContext, StoredPromise, with_call_context};
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::document::document_of;
use crate::fetch::body::{ProcessBody, fully_read};
use crate::fetch::infrastructure::http::requests::{
    Destination, InfrastructureRequest, InitiatorType, destination_to_record, materialize,
};
use crate::fetch::infrastructure::http::response_view::CppResponseView;
use crate::html::fetch_client::FetchClient;
use crate::html::html_media_element::has_video_track;
use crate::html::video_playback_quality::VideoPlaybackQuality;
use crate::permissions_policy::permissions_policy::PolicyControlledFeature;
use crate::picture_in_picture::picture_in_picture_window::PictureInPictureWindow;

/// The current high resolution time of the relevant global object of a video element and its video frame counts since
/// it last loaded, as HTMLVideoElement.cpp has them.
#[repr(C)]
struct PlaybackQualityValues {
    current_time: f64,
    presented_frames: u64,
    dropped_frames: u64,
}

unsafe extern "C" {
    fn web_html_video_element_playback_quality_values(video: *mut c_void) -> PlaybackQualityValues;
    fn web_html_video_element_has_picture_in_picture_support(video: *mut c_void) -> bool;
    fn web_html_video_element_enqueue_picture_in_picture_request(video: *mut c_void, promise: *mut c_void);

    /// Returns the fetch controller. The response is given to web_rust_html_video_element_process_response().
    fn web_html_video_element_fetch_poster_frame(video: *mut c_void, request: *mut c_void) -> *mut c_void;

    /// Decodes the image data, whose first frame becomes the poster frame, and takes the raw string of the poster URL.
    fn web_html_video_element_decode_poster_frame(
        video: *mut c_void,
        image_data: *const u8,
        image_data_length: usize,
        poster_url: usize,
    );
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-video-videowidth
pub(crate) fn video_width(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    Ok(dom_bindings::video_width(cx, this.cell()))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-video-videoheight
pub(crate) fn video_height(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    Ok(dom_bindings::video_height(cx, this.cell()))
}

/// https://wicg.github.io/video-rvfc/#dom-htmlvideoelement-requestvideoframecallback
pub(crate) fn request_video_frame_callback(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    callback: CallbackFunction,
) -> WebIdlResult<u32> {
    let callback = NonNull::new(callback.as_ptr()).expect("a callback function is a cell");
    Ok(dom_bindings::request_video_frame_callback(cx, this.cell(), callback))
}

/// https://wicg.github.io/video-rvfc/#dom-htmlvideoelement-cancelvideoframecallback
pub(crate) fn cancel_video_frame_callback(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    handle: u32,
) -> WebIdlResult<()> {
    dom_bindings::cancel_video_frame_callback(cx, this.cell(), handle);
    Ok(())
}

/// https://w3c.github.io/picture-in-picture/#request-picture-in-picture
// NB: The bindings create the promise in the realm of the call, which is that of the world of the caller.
pub(crate) fn request_picture_in_picture(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    promise: StoredPromise,
) -> WebIdlResult<()> {
    run_request_picture_in_picture_steps(cx.vm(), this, promise);
    Ok(())
}

/// Requests Picture-in-Picture for the page's own controls.
///
/// # Safety
///
/// `promise` must be a live WebIDL::Promise.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_html_video_element_request_picture_in_picture(
    video: &NodeCell,
    promise: *mut c_void,
) {
    // SAFETY: Guaranteed by the caller.
    let promise = StoredPromise::from(unsafe { promise_from_abi(promise) });
    run_request_picture_in_picture_steps(Vm::of_this_thread(), &DomNode::from(video), promise);
}

/// https://w3c.github.io/picture-in-picture/#request-picture-in-picture
fn run_request_picture_in_picture_steps(vm: &Vm, this: &DomNode, promise: StoredPromise) {
    let reject = |name, message| promise.reject_with_exception(vm, dom_exception(name, message));

    // 1. If Picture-in-Picture support is false, return a promise rejected with NotSupportedError DOMException.
    // SAFETY: The node is a live video element.
    if !unsafe { web_html_video_element_has_picture_in_picture_support(this.as_ptr()) } {
        reject("NotSupportedError", "Picture-in-Picture is not supported");
        return;
    }

    // 2. Let doc be this's node document.
    let document = document_of(vm, this.cell());

    // 3. If doc is not allowed to use the policy-controlled feature named "picture-in-picture", return a promise
    //    rejected with NotAllowedError DOMException.
    if !document.is_allowed_to_use_feature(PolicyControlledFeature::PictureInPicture) {
        reject("NotAllowedError", "Picture-in-Picture is not allowed in this document");
        return;
    }

    // 4. If this's readyState attribute is HAVE_NOTHING, return a promise rejected with InvalidStateError DOMException.
    if dom_bindings::media_ready_state(this.on_main_thread(), this.cell()) == u16::from(HAVE_NOTHING) {
        reject("InvalidStateError", "The video has no data");
        return;
    }

    // 5. If this has no video track, return a promise rejected with InvalidStateError DOMException.
    if !has_video_track(this.cell()) {
        reject("InvalidStateError", "The video has no video track");
        return;
    }

    // 6. If this's disablePictureInPicture is true, user agent may return a promise rejected with InvalidStateError
    //    DOMException.
    if dom_bindings::has_attribute(
        this.on_main_thread(),
        this.cell(),
        &Utf16String::from_ascii(b"disablepictureinpicture"),
    ) {
        reject("InvalidStateError", "Picture-in-Picture is disabled for the video");
        return;
    }

    // 7. If doc's Picture-in-Picture element is null:
    let picture_in_picture_element =
        dom_bindings::picture_in_picture_element_of_document(this.on_main_thread(), this.cell());
    if picture_in_picture_element.is_none() {
        let global_object = realm_of_node_document(this.as_ptr()).global_object();
        let window = window_from_global_object(global_object).expect("a document of a page has a Window");

        // 1. If this's relevant global object does not have a transient activation, then return a promise rejected
        //    with NotAllowedError DOMException.
        if !window.has_transient_activation() {
            reject("NotAllowedError", "Picture-in-Picture requires a user gesture");
            return;
        }

        // 2. Consume user activation given this's relevant global object.
        window.consume_user_activation();
    }

    // 8. If this is doc's Picture-in-Picture element:
    if picture_in_picture_element.is_some_and(|element| core::ptr::eq(element.cell(), this.cell())) {
        // 1. Return a promise resolved with the Picture-in-Picture window associated with doc's Picture-in-Picture
        //    element.
        let window = dom_bindings::video_picture_in_picture_window(this.on_main_thread(), this.cell())
            .expect("the Picture-in-Picture element has a window");
        // SAFETY: The window is a live PictureInPictureWindow, which the element keeps alive.
        let window: Ref<PictureInPictureWindow> = unsafe { cell_from_abi(window.as_ptr()) };
        promise.resolve(vm, window);
        return;
    }

    // 9. Let global be this's relevant global object.
    // NB: The controller takes the global from this when it queues its tasks.

    // 10. Let p be a new promise created in this's relevant realm.
    let raw_promise = NonNull::new(promise.raw().as_ptr().cast()).expect("a promise is a cell");
    dom_bindings::append_pending_picture_in_picture_promise(this.on_main_thread(), this.cell(), raw_promise);

    // 11. Return p, and enqueue the following steps to doc's picture-in-picture parallel queue:
    // SAFETY: The node is a live video element, and the promise is live.
    unsafe { web_html_video_element_enqueue_picture_in_picture_request(this.as_ptr(), raw_promise.as_ptr()) };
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
pub(super) fn invoke_video_frame_request_callbacks(video: &NodeCell, now: f64, metadata: &VideoFrameCallbackMetadata) {
    let vm = Vm::of_this_thread();
    let video = DomNode::from(video);
    let realm = realm_of_node_document(video.as_ptr());
    let create_metadata_object = |realm: Gc<Realm>| {
        let metadata_object = with_call_context(vm, realm, create_dictionary_object);
        let members = [
            ("presentationTime", Value::from_f64(metadata.presentation_time)),
            ("expectedDisplayTime", Value::from_f64(metadata.expected_display_time)),
            ("width", Value::from_f64(f64::from(metadata.width))),
            ("height", Value::from_f64(f64::from(metadata.height))),
            ("mediaTime", Value::from_f64(metadata.media_time)),
            ("presentedFrames", Value::from_f64(metadata.presented_frames as f64)),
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
    while let Some(callback) =
        dom_bindings::running_video_frame_request_callback(video.on_main_thread(), video.cell(), index)
    {
        index += 1;

        // 1. If entry's canceled boolean is true, continue.
        let Some(callback) = callback else {
            continue;
        };

        // 2. Invoke entry with « now, metadata » and "report".
        // SAFETY: The video holds the live callback function of the entry.
        let callback = unsafe { CallbackFunction::from_raw(callback.as_ptr()) };
        let metadata_object = metadata_object_for(callback.callback_realm());
        if let Err(Exception::Thrown(error)) =
            callback.invoke_detached(vm, (), (now, Value::from_object(metadata_object)))
        {
            report_an_exception(realm, error.value());
        }
    }
}

/// https://html.spec.whatwg.org/multipage/media.html#attr-video-poster
pub(super) fn fetch_poster_frame(video: &NodeCell, url: &Url) -> NonNull<c_void> {
    let video = DomNode::from(video);

    // 5. Let request be a new request whose URL is the resulting URL record, client is the element's node document's
    //    relevant settings object, destination is "image", initiator type is "video", credentials mode is "include",
    //    and whose use-URL-credentials flag is set.
    let settings_object = settings_object_of_realm(Vm::of_this_thread(), realm_of_node_document(video.as_ptr()));
    let mut request = InfrastructureRequest::new(url.clone());
    request.client = Some(FetchClient::SettingsObject(settings_object));
    request.destination = Some(destination_to_record(Destination::Image));
    request.initiator_type = Some(InitiatorType::Video);
    request.credentials_mode = CredentialsMode::Include;
    request.use_url_credentials = true;

    // 6. Fetch request. This must delay the load event of the element's node document.
    let request = materialize(&request);
    // SAFETY: The element and the request are live, and LibWeb returns a live fetch controller.
    let fetch_controller = unsafe { web_html_video_element_fetch_poster_frame(video.as_ptr(), request.as_ptr()) };
    NonNull::new(fetch_controller).expect("LibWeb returns a fetch controller")
}

#[derive(Trace)]
struct PosterFrameBodySteps {
    video: WeakCppCell,
    #[gc(untraced)]
    poster_url: Utf16String,
}

impl PosterFrameBodySteps {
    /// The element, unless it was collected.
    fn video(&self) -> Option<DomNode> {
        // SAFETY: The cell is that of a live video element.
        unsafe { DomNode::from_ptr(self.video.get()?.as_ptr()) }
    }
}

impl ProcessBody for PosterFrameBodySteps {
    fn process_body(&self, _: &Vm, bytes: Vec<u8>) {
        let Some(video) = self.video() else {
            return;
        };
        // SAFETY: The element is live, the bytes outlive the call, and LibWeb takes the string.
        unsafe {
            web_html_video_element_decode_poster_frame(
                video.as_ptr(),
                bytes.as_ptr(),
                bytes.len(),
                self.poster_url.clone().into_raw(),
            );
        }
    }

    fn process_body_error(&self, _: &Vm, _: Value) {
        if let Some(video) = self.video() {
            dom_bindings::clear_video_poster_frame(video.on_main_thread(), video.cell());
        }
    }
}

/// https://html.spec.whatwg.org/multipage/media.html#attr-video-poster
///
/// # Safety
///
/// `poster_url` must be a raw string that LibWeb hands over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_html_video_element_process_response(
    video: &NodeCell,
    response: &LentCppCell<cpp_class::ResponseView>,
    poster_url: usize,
) {
    let vm = response.vm();
    let video = DomNode::from(video);
    // SAFETY: Guaranteed by the caller.
    let poster_url = unsafe { Utf16String::from_raw_owned(poster_url) };

    let response = CppResponseView::from_lent(response).describe();
    let body = if response.is_network_error() {
        None
    } else {
        response.unsafe_response().body.as_ref()
    };
    let Some(body) = body else {
        dom_bindings::clear_video_poster_frame(video.on_main_thread(), video.cell());
        return;
    };

    let steps = PosterFrameBodySteps {
        // SAFETY: The element is a live cell of LibWeb's C++ code.
        video: WeakCppCell::new(vm, &unsafe { CppCell::from_raw(video.as_ptr()) }),
        poster_url,
    };
    let realm = realm_of_node_document(video.as_ptr());
    fully_read(vm, realm, body, steps, realm);
}
