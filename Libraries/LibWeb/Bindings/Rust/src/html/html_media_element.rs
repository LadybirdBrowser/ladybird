/*
 * Copyright (c) 2023-2026, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2025-2026, Gregory Bertilson <gregory@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLMediaElement that are implemented in Rust.

use core::ffi::c_void;
use core::ptr::NonNull;
use std::rc::Rc;

<<<<<<< HEAD
use ak::Utf16String;
=======
use ak::{Generation, Utf16String};
use libfetch_rust::infrastructure::http::request::{Referrer, ResponseTainting, ServiceWorkersMode};
>>>>>>> 33e3437d2 (LibWeb+LibFetch: Verify the origin of each response with media data)
use libhttp_rust::header_list::{ExtractedHeaderListValues, ExtractedLength, HeaderListView};
use libjs_rust::api::{Date, Object, Trace, Value, Vm};
use libmedia_rust::media_support::MediaSupport;
use libmedia_rust::track::Track;
use libmedia_rust::track_type::TrackType;
use libmediaclient_rust::remote_playback_manager::RemotePlaybackManager;
use liburl_rust::origin::{OpaqueOriginKind, Origin};
use libweb_rust::dom::bindings::{
    self as dom_bindings, HAVE_NOTHING, InterfaceObjectRef, MEDIA_ERR_SRC_NOT_SUPPORTED, MediaElementOps,
<<<<<<< HEAD
    MediaException, MediaFlag, MediaNumber, MediaObject, MediaProviderKind, MediaStep, MediaSteps, RemoteFetchData,
    register_media_element_ops,
=======
    MediaException, MediaFlag, MediaNumber, MediaObject, MediaProviderKind, MediaResourceOrigin, MediaSteps,
    MediaTrackLists, RemoteFetchData, TaskRetention,
>>>>>>> 33e3437d2 (LibWeb+LibFetch: Verify the origin of each response with media data)
};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;
use libweb_rust::media_element_playback_manager;

use crate::bindings::conversions::UsvString;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, WeakCppCell, cpp_class};
use crate::bindings::dom_node::{DomNode, dom_exception};
use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::bindings::event_target::CppEventTarget;
use crate::bindings::interface::{
    Ref, cell_from_abi, cell_into_abi, interface_cell, interface_object_ref, realm_of_node_document,
};
use crate::bindings::promise::promise_from_abi;
use crate::bindings::world::{self, BrandedCallContext, StoredPromise, ToWorldValue};
use crate::bindings::{Exception, WebIdlResult};
use crate::fetch::body::{ProcessBodyIncrementally, incrementally_read};
use crate::fetch::infrastructure::http::requests::{Destination, InitiatorType, materialize};
use crate::fetch::infrastructure::http::response_view::{CppResponseView, InfrastructureResponse};
use crate::file_api::blob::AnyBlob;
use crate::html::audio_track::AudioTrack;
use crate::html::audio_track_list::AudioTrackList;
use crate::html::cors_setting_attribute::cors_setting_attribute_from_keyword;
use crate::html::fetch_client::FetchClient;
use crate::html::fetching::create_a_potential_cors_request;
use crate::html::html_video_element::{fetch_poster_frame, invoke_video_frame_request_callbacks};
use crate::html::media_error::MediaError;
use crate::html::media_stream_playback::{ActivityOf, MediaStreamPlayback};
use crate::html::media_track::MediaTrackBase;
use crate::html::text_track::{TextTrack, TextTrackKind};
use crate::html::text_track_list::{self, TextTrackList};
use crate::html::time_ranges::{TimeRange, TimeRanges};
use crate::html::track_event::{VideoTrackOrAudioTrackOrTextTrack, create_track_event};
use crate::html::video_track::VideoTrack;
use crate::html::video_track_list::VideoTrackList;
use crate::media_capture::media_stream::MediaStream;
use crate::media_source_extensions::media_source::{
    AnyMediaSource, TrackListKind, media_element_track_list, media_source_detach_from_media_element,
    media_source_ready_state_is_closed, media_source_set_assigned_to_media_element,
    media_source_set_has_ever_been_attached, media_source_set_ready_state_to_open_and_fire_sourceopen_event,
};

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
    /// Returns the fetch controller. The response is given to web_rust_html_media_element_process_response().
    fn web_html_media_element_fetch(
        element: *mut c_void,
        request: *mut c_void,
        first_byte: u64,
        fetch_generation: u32,
    ) -> *mut c_void;

    fn web_html_media_element_attach_selected_video_track_sink(element: *mut c_void, track_identifier: u64);

    /// Lets go of the video sink that the element shows, and answers whether there was one.
    fn web_html_media_element_release_active_video_sink(element: *mut c_void) -> bool;
}

/// Registers what these bindings do for media elements, which each agent does as it starts.
pub(crate) fn register() {
    register_media_element_ops(MediaElementOps {
        fetch_media_resource,
        media_source_ready_state_is_closed,
        media_source_set_has_ever_been_attached,
        media_source_set_assigned_to_media_element,
        media_source_set_ready_state_to_open_and_fire_sourceopen_event,
        media_source_detach_from_media_element,
        create_media_stream_playback,
        audio_track_added: |element, track| on_audio_track_added(Vm::of_this_thread(), &DomNode::from(element), track),
        video_track_added: |element, track| on_video_track_added(Vm::of_this_thread(), &DomNode::from(element), track),
        set_video_dimensions_from_selected_video_track,
        enable_an_audio_track_if_none_is_enabled,
        select_a_video_track_if_none_is_selected,
        has_video_track,
        remove_all_audio_and_video_tracks,
        time_marches_on: |element, reason| text_track_list(element).time_marches_on(Vm::of_this_thread(), reason),
        unset_active_flag_of_cues: |element| text_track_list(element).unset_active_flag_of_cues(),
        text_track_tasks_removed: |element| {
            TextTrackList::media_element_tasks_removed(Vm::of_this_thread(), text_track_list(element));
        },
        fetch_poster_frame,
        invoke_video_frame_request_callbacks,
    });
}

/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
fn fetch_media_resource(element: &NodeCell, first_byte: u64, fetch_generation: u32) -> NonNull<c_void> {
    let element = DomNode::from(element);
    let fetch_data = dom_bindings::media_remote_fetch_data(element.on_main_thread(), element.cell())
        .expect("the element fetches its media resource");

    // 2. Let destination be "audio" if the media element is an audio element, or "video" otherwise.
    let is_audio_element =
        dom_bindings::node_is_a(element.on_main_thread(), element.cell(), NodeClassId::HTMLAudioElement);
    let destination = if is_audio_element {
        Destination::Audio
    } else {
        Destination::Video
    };

    // 3. Let request be the result of creating a potential-CORS request given current media resource's URL record,
    //    destination, and the current state of the media element's crossorigin content attribute.
    let crossorigin = dom_bindings::get_attribute_ns(
        element.on_main_thread(),
        element.cell(),
        None,
        &Utf16String::from_ascii(b"crossorigin"),
    );
    let mut request = create_a_potential_cors_request(
        &fetch_data.url_record,
        Some(destination),
        cors_setting_attribute_from_keyword(crossorigin.as_ref()),
    );

    // AD-HOC: A server may redirect each request to a different origin. Once it did, continue from where it redirected
    //         an earlier request. Neither script nor a service worker sees the URL that it led to. The redirect may
    //         have changed the referrer policy, so send no referrer.
    if fetch_data.continues_after_redirect.get() {
        request.url_list = fetch_data.redirected_url_list.borrow().clone();
        request.redirect_count = 1;
        request.service_workers_mode = ServiceWorkersMode::None;
        request.referrer = Referrer::NoReferrer;
        if fetch_data.data_is_cors_cross_origin.get() {
            request.response_tainting = ResponseTainting::Opaque;
        }
    }

    // 4. Set request's client to the media element's node document's relevant settings object.
    let settings_object = settings_object_of_realm(Vm::of_this_thread(), realm_of_node_document(element.as_ptr()));
    request.client = Some(FetchClient::SettingsObject(settings_object));

    // 5. Set request's initiator type to destination.
    request.initiator_type = Some(if is_audio_element {
        InitiatorType::Audio
    } else {
        InitiatorType::Video
    });

    // 6. Let byteRange, which is "entire resource" or a (number, number or "until end") tuple, be the byte range
    //    required to satisfy missing data in media data. This value is implementation-defined and may rely on codec,
    //    network conditions or other heuristics. The user-agent may determine to fetch the resource in full, in which
    //    case byteRange would be "entire resource", to fetch from a byte offset until the end, in which case byteRange
    //    would be (number, "until end"), or to fetch a range between two byte offsets, in which case byteRange would be
    //    a (number, number) tuple representing the two offsets.

    // 7. If byteRange is not "entire resource", then:
    // NB: byteRange never "entire resource". We request a range even from the start of the resource, since some
    //     servers end the response early when it has no Range header.

    //    1. If byteRange[1] is "until end", then add a range header to request given byteRange[0].
    request.add_range_header(first_byte, None);
    fetch_data.offset.set(first_byte);

    //    2. Otherwise, add a range header to request given byteRange[0] and byteRange[1].
    //    NB: We don't currently have any need to request a range with a delimited end.

    // 8. Fetch request, with processResponse set to the following steps given response response:
    // NB: See web_rust_html_media_element_process_response().
    let request = materialize(&request);
    // SAFETY: The element and the request are live, and LibWeb returns a live fetch controller.
    let fetch_controller =
        unsafe { web_html_media_element_fetch(element.as_ptr(), request.as_ptr(), first_byte, fetch_generation) };
    NonNull::new(fetch_controller).expect("LibWeb returns a fetch controller")
}

/// The updateMedia, the processEndOfMedia and the error steps with which a media element reads the body of a response.
#[derive(Trace)]
struct ResponseBodySteps {
    element: WeakCppCell,
    #[gc(untraced)]
    first_byte: u64,
    #[gc(untraced)]
    fetch_generation: u32,
    #[gc(untraced)]
    response_is_cors_cross_origin: bool,
    #[gc(untraced)]
    response_is_partial: bool,
}

impl ResponseBodySteps {
    /// The element, unless it was collected or a later fetch replaced this one.
    fn element_if_current(&self) -> Option<DomNode> {
        // SAFETY: The cell is that of a live media element.
        let element = unsafe { DomNode::from_ptr(self.element.get()?.as_ptr()) }?;
        dom_bindings::media_is_current_fetch_generation(element.on_main_thread(), element.cell(), self.fetch_generation)
            .then_some(element)
    }
}

impl ProcessBodyIncrementally for ResponseBodySteps {
    fn process_body_chunk(&self, _: &Vm, bytes: &[u8]) {
        let Some(element) = self.element_if_current() else {
            return;
        };
        dom_bindings::update_media(
            element.on_main_thread(),
            element.cell(),
            self.first_byte,
            self.response_is_cors_cross_origin,
            bytes,
        );
    }

    fn process_end_of_body(&self, _: &Vm) {
        let Some(element) = self.element_if_current() else {
            return;
        };
        dom_bindings::process_end_of_remote_media(
            element.on_main_thread(),
            element.cell(),
            self.first_byte,
            self.response_is_partial,
        );
    }

    fn process_body_error(&self, _: &Vm) {
        let Some(element) = self.element_if_current() else {
            return;
        };
        dom_bindings::queue_media_interrupted_fetch_steps(element.on_main_thread(), element.cell());
    }
}

/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_html_media_element_process_response(
    element: &NodeCell,
    response: &LentCppCell<cpp_class::ResponseView>,
    first_byte: u64,
    fetch_generation: u32,
) {
<<<<<<< HEAD
    let vm = response.vm();
    let element = DomNode::from(element);
=======
    // NB: A response to a range fetch that a later one has replaced has nothing left to report.
    if !dom_bindings::media_is_current_fetch_generation(element.on_main_thread(), element.cell(), fetch_generation) {
        return;
    }

>>>>>>> 33e3437d2 (LibWeb+LibFetch: Verify the origin of each response with media data)
    let Some(fetch_data) = dom_bindings::media_remote_fetch_data(element.on_main_thread(), element.cell()) else {
        return;
    };

<<<<<<< HEAD
    let response = CppResponseView::from_lent(response).describe();
    let response_is_cors_cross_origin = response.is_cors_cross_origin();
=======
    let filtered_response = response.describe();
    let response_is_cors_cross_origin = filtered_response.is_cors_cross_origin();
>>>>>>> 33e3437d2 (LibWeb+LibFetch: Verify the origin of each response with media data)

    // FIXME: If the response is CORS cross-origin, we must use its internal response to query any of its data. See:
    //        https://github.com/whatwg/html/issues/9355
    let response = filtered_response.unsafe_response();

    // 1. Let global be the media element's node document's relevant global object.
    let global = realm_of_node_document(element.as_ptr());

    if let ExtractedHeaderListValues::Values(accept_ranges) = response
        .header_list
        .borrow()
        .extract_header_list_values(b"Accept-Ranges")
    {
        fetch_data
            .accepts_byte_ranges
            .set(accept_ranges.iter().any(|unit| unit == b"bytes"));
    }

    // 4. If the result of verifying response given the current media resource and byteRange is false, then abort these
    //    steps.
    // NB: We do this step before creating the updateMedia task so that we can run the failure steps.
    if let Err(failure) = verify_a_media_response(&filtered_response, &fetch_data, first_byte) {
        if matches!(failure, MediaResponseFailure::DifferentOrigin)
            && !fetch_data.continues_after_redirect.get()
            && !fetch_data.redirected_url_list.borrow().is_empty()
        {
            dom_bindings::fetch_media_again_after_redirect(element.on_main_thread(), element.cell(), first_byte);
            return;
        }

        // AD-HOC: A server answers 416 when no bytes exist from the start of the range, so the resource ends there.
        if response.status == 416 && !matches!(failure, MediaResponseFailure::DifferentOrigin) {
            fetch_data.clear_fetch_controller();
            fetch_data.stream.set_expected_size(first_byte);
            fetch_data.stream.close();
            return;
        }

        // -> If the media data cannot be fetched at all, due to network errors, causing the user agent to give up
        //    trying to fetch the resource
        if dom_bindings::media_ready_state(element.on_main_thread(), element.cell()) == u16::from(HAVE_NOTHING) {
            fetch_data.stream.close();
            dom_bindings::media_resource_fetch_failed(element.on_main_thread(), element.cell(), failure.message());
            return;
        }

        // -> If the connection is interrupted after some media data has been received, causing the user agent to give
        //    up trying to fetch the resource
        // NB: Once readyState is past HAVE_NOTHING, a failed response answers a refetch the playback manager asked for.
        //     So it's a fatal network error, not a candidate to fail over from. Gecko/WebKit/Blink do so too.
        dom_bindings::queue_media_interrupted_fetch_steps(element.on_main_thread(), element.cell());
        return;
    }

    if response.url_list.len() > 1 && !fetch_data.continues_after_redirect.get() {
        fetch_data.redirected_url_list.replace(response.url_list.clone());
    }

    // 2. Let updateMedia be to queue a media element task given the media element to run the first appropriate steps
    //    from the media data processing steps list below. (A new task is used for this so that the work described below
    //    occurs relative to the appropriate media element event task source rather than using the networking task
    //    source.)
    // 3. Let processEndOfMedia be the following step: If the fetching process has completes without errors, including
    //    decoding the media data, and if all of the data is available to the user agent without network access, then,
    //    the user agent must move on to the final step below. This might never happen, e.g. when streaming an infinite
    //    resource such as web radio, or if the resource is longer than the user agent's ability to cache data.
    // SAFETY: The element is a live cell of LibWeb's C++ code.
    let weak_element = WeakCppCell::new(vm, &unsafe { CppCell::from_raw(element.as_ptr()) });
    let steps = ResponseBodySteps {
        element: weak_element,
        first_byte,
        fetch_generation,
        response_is_cors_cross_origin,
        response_is_partial: response.status == 206,
    };

    // 5. Otherwise, incrementally read response's body given updateMedia, processEndOfMedia, an empty algorithm, and
    //    global.
    // AD-HOC: We need to pass a non-empty error algorithm in order to invoke the requisite steps.
    // AD-HOC: A response with a null body status (204, 205, 304) has nothing to read, so treat the resource as complete
    //         with no content, so that it fails to parse metadata.
    let Some(body) = &response.body else {
        steps.process_end_of_body(vm);
        return;
    };
    incrementally_read(vm, body, steps, global);
}

enum MediaResponseFailure {
    DifferentOrigin,
    Unusable(String),
}

impl MediaResponseFailure {
    fn message(&self) -> Utf16String {
        match self {
            Self::DifferentOrigin => Utf16String::from_ascii(b"Response is not of the same origin as the media data"),
            Self::Unusable(reason) => Utf16String::from_utf8(reason),
        }
    }
}

/// Returns why the response is not a media response where the result is false.
/// https://html.spec.whatwg.org/multipage/media.html#verify-a-media-response
fn verify_a_media_response(
    response: &InfrastructureResponse,
    fetch_data: &RemoteFetchData,
    first_byte: u64,
) -> Result<(), MediaResponseFailure> {
    use MediaResponseFailure::{DifferentOrigin, Unusable};

    // 1. If response is a network error, then return false.
    if response.is_network_error() {
        let message = response.network_error_message.clone();
        return Err(Unusable(message.expect("a network error has a message")));
    }

    // 2. If byteRange is "entire resource", then return true.
    // NB: We always fetch a range.

    // 3. Let internalResponse be response's unsafe response.
    let internal_response = response.unsafe_response();
    let header_list = internal_response.header_list.borrow();

    // AD-HOC: Run steps 7 to 9 before the steps that look at the status. A response with status 200 or 416 affects the
    //         media data of the other responses too.

    // 7. Let origin be "rewritten" if internalResponse's URL is null; otherwise internalResponse's URL's origin.
    // NB: Main fetch sets the URL list of a response that has none to the URL list of the request.
    let origin = match internal_response.url() {
        Some(url) if !internal_response.url_list_is_from_request => MediaResourceOrigin::Origin(url.origin()),
        _ => MediaResourceOrigin::Rewritten,
    };

    // 8. Let previousOrigin be resource's origin.
    let previous_origin = fetch_data.origin.borrow();

    // 9. If any of the following are true:
    let is_first_response = matches!(*previous_origin, MediaResourceOrigin::None);
    let is_same_origin = match (&origin, &*previous_origin) {
        // - previousOrigin is "none";
        (_, MediaResourceOrigin::None)
        // - origin and previousOrigin are "rewritten"; or
        | (MediaResourceOrigin::Rewritten, MediaResourceOrigin::Rewritten) => true,
        // AD-HOC: Every file: URL has an opaque origin of its own. Only documents from file: URLs can load them.
        (
            MediaResourceOrigin::Origin(Origin::Opaque { kind: OpaqueOriginKind::File, .. }),
            MediaResourceOrigin::Origin(Origin::Opaque { kind: OpaqueOriginKind::File, .. }),
        ) => true,
        // - origin and previousOrigin are origins, and origin is same origin with previousOrigin,
        (MediaResourceOrigin::Origin(origin), MediaResourceOrigin::Origin(previous_origin)) => {
            origin.is_same_origin(previous_origin)
        }
        _ => false,
    };
    drop(previous_origin);

    // AD-HOC: Return false if only one of the response and the media data is CORS-cross-origin.
    let response_is_cors_cross_origin = response.is_cors_cross_origin();
    if is_first_response {
        fetch_data.data_is_cors_cross_origin.set(response_is_cors_cross_origin);
    } else if response_is_cors_cross_origin != fetch_data.data_is_cors_cross_origin.get() {
        return Err(DifferentOrigin);
    }

    // then set resource's origin to origin.
    if is_same_origin {
        fetch_data.origin.replace(origin);
    }
    // Otherwise, if response is CORS-cross-origin, then return false.
    else if response_is_cors_cross_origin {
        return Err(DifferentOrigin);
    }
    // Otherwise, set resource's origin to "multiple".
    // NOTE: This ensures that opaque responses with range headers do not leak information by being patched together with
    //       other responses from different origins.
    else {
        fetch_data.origin.replace(MediaResourceOrigin::Multiple);
    }

    // 4. If internalResponse's status is 200, then return true.
    if internal_response.status == 200 {
        fetch_data.offset.set(0);
        fetch_data.range_end.set(None);
        if let ExtractedLength::Length(content_length) = header_list.extract_length() {
            fetch_data.stream.set_expected_size(content_length);
        }
        // NB: The server sent the entire resource for a range request, whatever its Accept-Ranges header says. So later
        //     requests for data wait for this fetch to reach it, rather than starting it over from the beginning.
        fetch_data.accepts_byte_ranges.set(false);
        return Ok(());
    }

    // 5. If internalResponse's status is not 206, then return false.
    if internal_response.status != 206 {
        return Err(Unusable(format!(
            "Unexpected status code: {}",
            internal_response.status
        )));
    }

    // 6. If the result of extracting content-range values from internalResponse is failure, then return false.
    let content_range_header = || {
        header_list.get(b"Content-Range").map_or_else(
            || "None".to_owned(),
            |content_range| String::from_utf8_lossy(&content_range).into_owned(),
        )
    };
    let Some(content_range) = header_list.extract_content_range_values() else {
        return Err(Unusable(format!(
            "Failed to extract values from Content-Range: {}",
            content_range_header()
        )));
    };

    // AD-HOC: The server chooses where its bytes land in the resource, so hold it to the range that was asked for.
    //         Otherwise a response could place bytes anywhere, including past the end of the representable resource.
    if content_range.last_byte_pos < content_range.first_byte_pos {
        return Err(Unusable(format!(
            "Content-Range ends before it begins: {}",
            content_range_header()
        )));
    }
    if content_range
        .complete_length
        .is_some_and(|complete_length| content_range.last_byte_pos >= complete_length)
    {
        return Err(Unusable(format!(
            "Content-Range extends past the complete length: {}",
            content_range_header()
        )));
    }
    if content_range.first_byte_pos != first_byte {
        return Err(Unusable(format!(
            "Content-Range does not begin at the requested byte {first_byte}: {}",
            content_range_header()
        )));
    }

    fetch_data.offset.set(content_range.first_byte_pos);
    fetch_data
        .range_end
        .set(Some(content_range.last_byte_pos.saturating_add(1)));
    if let Some(complete_length) = content_range.complete_length {
        fetch_data.resource_length.set(Some(complete_length));
        fetch_data.stream.set_expected_size(complete_length);
    }

    // 10. Return true.
    Ok(())
}

fn media_step(this: &DomNode, step: MediaStep) -> bool {
    dom_bindings::media_step(this.on_main_thread(), this.cell(), step)
}

pub(crate) fn update_representation(media_element: &CppCell) {
    // SAFETY: The cell is that of a live media element.
    let this = unsafe { DomNode::from_ptr(media_element.as_ptr()) }.expect("a CppCell holds a cell");
    dom_bindings::update_video_representation(this.on_main_thread(), this.cell());
}

fn playback_manager(this: &DomNode) -> Option<Rc<RemotePlaybackManager>> {
    media_element_playback_manager(this.on_main_thread(), this.cell())
}

fn audio_track_list(this: &DomNode) -> Ref<AudioTrackList> {
    // SAFETY: LibWeb returns the live cell of the AudioTrackList of the element, which the element keeps alive.
    unsafe { cell_from_abi(media_element_track_list(this.as_ptr(), TrackListKind::Audio)) }
}

fn video_track_list(this: &DomNode) -> Ref<VideoTrackList> {
    // SAFETY: LibWeb returns the live cell of the VideoTrackList of the element, which the element keeps alive.
    unsafe { cell_from_abi(media_element_track_list(this.as_ptr(), TrackListKind::Video)) }
}

pub(super) fn has_video_track(element: &NodeCell) -> bool {
    !video_track_list(&DomNode::from(element)).is_empty()
}

pub(crate) fn add_audio_track(vm: &Vm, this: &DomNode, audio_track: Ref<AudioTrack>) {
    audio_track_list(this).add_track(vm, audio_track);
    if audio_track.enabled_value() {
        update_playback_of_audio_track(this, &audio_track, true);
    }
}

pub(crate) fn remove_audio_track(vm: &Vm, this: &DomNode, audio_track: Ref<AudioTrack>) {
    if audio_track_list(this).remove_track(vm, audio_track) && audio_track.enabled_value() {
        update_playback_of_audio_track(this, &audio_track, false);
    }
}

pub(crate) fn update_playback_of_audio_track(this: &DomNode, audio_track: &AudioTrack, enabled: bool) {
    let Some(playback_manager) = playback_manager(this) else {
        return;
    };

    let track = audio_track.base().track_in_playback_manager();
    if playback_manager.audio_tracks().contains(track) {
        if enabled {
            playback_manager.enable_an_audio_track(track.identifier() as u64);
        } else {
            playback_manager.disable_an_audio_track(track.identifier() as u64);
        }
        dom_bindings::stop_suspending_media_download_after_a_track_change(this.on_main_thread(), this.cell());
    }

    media_step(this, MediaStep::UpdateAudioPlayState);
    media_step(this, MediaStep::UpdateScreenWakeLock);
}

pub(crate) fn add_video_track(vm: &Vm, this: &DomNode, video_track: Ref<VideoTrack>) {
    let video_tracks = video_track_list(this);
    video_tracks.add_track(vm, video_track);
    if !video_track.selected_value() {
        return;
    }
    // A SourceBuffer selects its first video track before the track is in this list, so another SourceBuffer's track
    // may be selected here already.
    video_track.unselect_the_other_tracks_in_the_media_element(vm, &video_tracks);
    select_video_track(this, Some(video_track));
}

pub(crate) fn remove_video_track(vm: &Vm, this: &DomNode, video_track: Ref<VideoTrack>) {
    if video_track_list(this).remove_track(vm, video_track)
        && selected_video_track(this).is_some_and(|selected| selected.as_ptr() == video_track.as_ptr())
    {
        select_video_track(this, None);
    }
}

fn selected_video_track(this: &DomNode) -> Option<Ref<VideoTrack>> {
    let video_track = dom_bindings::media_selected_video_track(this.on_main_thread(), this.cell())?;
    // SAFETY: The object is the live cell of a VideoTrack.
    Some(unsafe { cell_from_abi(video_track.as_ptr()) })
}

pub(crate) fn select_video_track(this: &DomNode, video_track: Option<Ref<VideoTrack>>) {
    let Some(playback_manager) = playback_manager(this) else {
        return;
    };

    if let Some(video_track) = &video_track
        && !playback_manager
            .video_tracks()
            .contains(video_track.base().track_in_playback_manager())
    {
        return;
    }

    dom_bindings::set_media_selected_video_track(
        this.on_main_thread(),
        this.cell(),
        video_track.map(interface_object_ref),
    );
    dom_bindings::stop_suspending_media_download_after_a_track_change(this.on_main_thread(), this.cell());
    if let Some(video_track) = video_track {
        let track = video_track.base().track_in_playback_manager();
        // SAFETY: The element is live.
        unsafe {
            web_html_media_element_attach_selected_video_track_sink(this.as_ptr(), track.identifier() as u64);
        }
        if track.video_data().pixel_width != 0 && track.video_data().pixel_height != 0 {
            set_intrinsic_video_dimensions(this, track);
        }
    } else {
        // SAFETY: The element is live.
        let had_video_sink = unsafe { web_html_media_element_release_active_video_sink(this.as_ptr()) };
        if had_video_sink {
            dom_bindings::set_intrinsic_video_dimensions(this.on_main_thread(), this.cell(), None);
        }
    }

    media_step(this, MediaStep::UpdateScreenWakeLock);
}

#[allow(clippy::cast_possible_truncation)]
fn set_intrinsic_video_dimensions(this: &DomNode, track: &Track) {
    let video_data = track.video_data();
    dom_bindings::set_intrinsic_video_dimensions(
        this.on_main_thread(),
        this.cell(),
        Some((video_data.pixel_width as u32, video_data.pixel_height as u32)),
    );
}

fn set_video_dimensions_from_selected_video_track(element: &NodeCell) {
    let this = DomNode::from(element);
    if let Some(video_track) = selected_video_track(&this) {
        set_intrinsic_video_dimensions(&this, video_track.base().track_in_playback_manager());
    }
}

fn enable_an_audio_track_if_none_is_enabled(element: &NodeCell) {
    let audio_tracks = audio_track_list(&DomNode::from(element));
    let first_track = audio_tracks.audio_tracks().first().copied();
    if !audio_tracks.has_enabled_track()
        && let Some(audio_track) = first_track
    {
        audio_track.set_enabled_value(Vm::of_this_thread(), true);
    }
}

fn select_a_video_track_if_none_is_selected(element: &NodeCell) {
    let video_tracks = video_track_list(&DomNode::from(element));
    let first_track = video_tracks.video_tracks().first().copied();
    if video_tracks.selected_index_value() == -1
        && let Some(video_track) = first_track
    {
        video_track.set_selected_value(Vm::of_this_thread(), true);
    }
}

fn remove_all_audio_and_video_tracks(element: &NodeCell) {
    let vm = Vm::of_this_thread();
    let this = DomNode::from(element);
    audio_track_list(&this).remove_all_tracks(vm);
    video_track_list(&this).remove_all_tracks(vm);
}

fn text_track_list(element: &NodeCell) -> Ref<TextTrackList> {
    let text_tracks = media_element_track_list(DomNode::from(element).as_ptr(), TrackListKind::Text);
    // SAFETY: LibWeb returns the live cell of the TextTrackList of the element, which the element keeps alive.
    unsafe { cell_from_abi(text_tracks) }
}

fn dispatch_track_event(vm: &Vm, list: &CppEventTarget, name: &'static str, track: VideoTrackOrAudioTrackOrTextTrack) {
    list.dispatch_event(create_track_event(vm, name, track));
}

/// https://html.spec.whatwg.org/multipage/media.html#media-data-processing-steps-list
fn on_audio_track_added(vm: &Vm, this: &DomNode, track: &Track) {
    // 1. Create an AudioTrack object to represent the audio track.
    let audio_track = AudioTrack::create(vm, this, track);

    // 2. Update the media element's audioTracks attribute's AudioTrackList object with the new AudioTrack object.
    let audio_tracks = audio_track_list(this);
    audio_tracks.add_track(vm, audio_track);

    // 3. Let enable be unknown.
    let mut enable = None;

    // 4. If either the media resource or the URL of the current media resource indicate a particular set of audio
    //    tracks to enable, or if the user agent has information that would facilitate the selection of specific audio
    //    tracks to improve the user's experience, then: if this audio track is one of the ones to enable, then set
    //    enable to true, otherwise, set enable to false.
    let preferred_audio_track = playback_manager(this)
        .expect("the element has a playback manager")
        .preferred_audio_track();
    if let Some(preferred_audio_track) = preferred_audio_track {
        if *track == preferred_audio_track && !flag(this, MediaFlag::HasEnabledPreferredAudioTrack) {
            enable = Some(true);
            set_flag(this, MediaFlag::HasEnabledPreferredAudioTrack, true);
        } else {
            enable = Some(false);
        }
    }

    // 5. If enable is still unknown, then, if the media element does not yet have an enabled audio track, then set
    //    enable to true, otherwise, set enable to false.
    let enable = enable.unwrap_or_else(|| !audio_tracks.has_enabled_track());

    // 6. If enable is true, then enable this audio track, otherwise, do not enable this audio track.
    if enable {
        audio_track.set_enabled_value(vm, true);
    }

    // 7. Fire an event named addtrack at this AudioTrackList object, using TrackEvent, with the track attribute
    //    initialized to the new AudioTrack object.
    dispatch_track_event(
        vm,
        audio_tracks.event_target(),
        "addtrack",
        VideoTrackOrAudioTrackOrTextTrack::AudioTrack(audio_track),
    );
}

/// https://html.spec.whatwg.org/multipage/media.html#media-data-processing-steps-list
fn on_video_track_added(vm: &Vm, this: &DomNode, track: &Track) {
    // 1. Create a VideoTrack object to represent the video track.
    let video_track = VideoTrack::create(vm, this, track);

    // 2. Update the media element's videoTracks attribute's VideoTrackList object with the new VideoTrack object.
    let video_tracks = video_track_list(this);
    video_tracks.add_track(vm, video_track);

    // 3. Let enable be unknown.
    let mut enable = None;

    // 4. If either the media resource or the URL of the current media resource indicate a particular set of video
    //    tracks to enable, or if the user agent has information that would facilitate the selection of specific video
    //    tracks to improve the user's experience, then: if this video track is the first such video track, then set
    //    enable to true, otherwise, set enable to false.
    let preferred_video_track = playback_manager(this)
        .expect("the element has a playback manager")
        .preferred_video_track();
    if let Some(preferred_video_track) = preferred_video_track {
        if *track == preferred_video_track && !flag(this, MediaFlag::HasSelectedPreferredVideoTrack) {
            enable = Some(true);
            set_flag(this, MediaFlag::HasSelectedPreferredVideoTrack, true);
        } else {
            enable = Some(false);
        }
    }

    // 5. If enable is still unknown, then, if the media element does not yet have a selected video track, then set
    //    enable to true, otherwise, set enable to false.
    let enable = enable.unwrap_or_else(|| video_tracks.selected_index_value() == -1);

    // 6. If enable is true, then select this track and unselect any previously selected video tracks, otherwise, do
    //    not select this video track. If other tracks are unselected, then a change event will be fired.
    if enable {
        video_track.set_selected_value(vm, true);
    }

    // 7. Fire an event named addtrack at this VideoTrackList object, using TrackEvent, with the track attribute
    //    initialized to the new VideoTrack object.
    dispatch_track_event(
        vm,
        video_tracks.event_target(),
        "addtrack",
        VideoTrackOrAudioTrackOrTextTrack::VideoTrack(video_track),
    );
}

/// https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
fn create_media_stream_playback(
    element: &NodeCell,
    stream: InterfaceObjectRef,
) -> Rc<dyn dom_bindings::MediaStreamPlayback> {
    let this = DomNode::from(element);
    // NB: An audio element has ended playback once the stream is inaudible, and a video element once it is inactive.
    let is_audio_element = dom_bindings::node_is_a(this.on_main_thread(), element, NodeClassId::HTMLAudioElement);
    let activity_of = if is_audio_element {
        ActivityOf::AudioTracks
    } else {
        ActivityOf::AnyTrack
    };
    MediaStreamPlayback::create(
        Vm::of_this_thread(),
        &this,
        playback_manager(&this).expect("the element has a playback manager"),
        interface_cell(&stream).object(),
        activity_of,
    )
}

/// https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
pub(crate) fn on_media_stream_track_added(vm: &Vm, this: &DomNode, track: &Track, media_stream_track_id: Utf16String) {
    if playback_manager(this).is_none() || !flag(this, MediaFlag::PlaysMediaStream) {
        return;
    }

    // Whenever an AudioTrack or a VideoTrack is created, the id and label attributes must be initialized to the
    // corresponding attributes of the MediaStreamTrack, the kind attribute must be initialized to "main" and the
    // language attribute to the empty string.
    // NB: The label and kind are the playback's track's already.
    if track.r#type() == TrackType::Video {
        let video_track = VideoTrack::create(vm, this, track);
        video_track.base().set_id(media_stream_track_id);
        let video_tracks = video_track_list(this);
        video_tracks.add_track(vm, video_track);
        // NB: The first video track of the stream is selected, which is whichever is added while none is. The playback
        //     manager's preferred track is not asked about, as a stream's tracks can leave before they are added.
        if video_tracks.selected_index_value() == -1 {
            video_track.set_selected_value(vm, true);
        }
        dispatch_track_event(
            vm,
            video_tracks.event_target(),
            "addtrack",
            VideoTrackOrAudioTrackOrTextTrack::VideoTrack(video_track),
        );
        dom_bindings::update_media_stream_ready_state(this.on_main_thread(), this.cell());
        return;
    }

    // All of the stream's audio tracks are enabled, and play mixed together.
    let audio_track = AudioTrack::create(vm, this, track);
    audio_track.base().set_id(media_stream_track_id);
    let audio_tracks = audio_track_list(this);
    audio_tracks.add_track(vm, audio_track);
    audio_track.set_enabled_value(vm, true);

    dispatch_track_event(
        vm,
        audio_tracks.event_target(),
        "addtrack",
        VideoTrackOrAudioTrackOrTextTrack::AudioTrack(audio_track),
    );
    dom_bindings::update_media_stream_ready_state(this.on_main_thread(), this.cell());
}

/// https://html.spec.whatwg.org/multipage/media.html#playing-the-media-resource
pub(crate) fn on_media_stream_track_removed(this: &DomNode, track_identifier: u64) {
    // NB: A MediaStreamTrack that leaves the stream, or ends while the stream goes on, ends the track that played it,
    //     all of whose media data is then before the earliest possible position, as a stream has only the present to
    //     play.
    // If at any time the user agent learns that an audio or video track has ended and all media data relating to that
    // track corresponds to parts of the media timeline that are before the earliest possible position, the user agent
    // may queue a media element task given the media element to run these steps:
    dom_bindings::queue_a_media_element_task_kept_until_runnable(this.on_main_thread(), this.cell(), move |element| {
        let vm = Vm::of_this_thread();
        let this = &DomNode::from(element);
        if !flag(this, MediaFlag::PlaysMediaStream) {
            return;
        }

        // 1. Remove the track from the audioTracks attribute's AudioTrackList object or the videoTracks attribute's
        //    VideoTrackList object as appropriate.
        let is_the_track =
            |track: &MediaTrackBase| track.track_in_playback_manager().identifier() as u64 == track_identifier;
        let video_tracks = video_track_list(this);
        let video_track = video_tracks
            .video_tracks()
            .iter()
            .find(|video_track| is_the_track(video_track.base()))
            .copied();
        if let Some(video_track) = video_track {
            let was_selected = video_track.selected_value();
            remove_video_track(vm, this, video_track);

            // 2. Fire an event named removetrack at the media element's aforementioned AudioTrackList or
            //    VideoTrackList object, using TrackEvent, with the track attribute initialized to the AudioTrack or
            //    VideoTrack object representing the track.
            dispatch_track_event(
                vm,
                video_tracks.event_target(),
                "removetrack",
                VideoTrackOrAudioTrackOrTextTrack::VideoTrack(video_track),
            );

            // NB: Like other browsers, the element goes on to show another of the stream's video tracks, rather than
            //     none.
            if was_selected {
                select_a_video_track_if_none_is_selected(element);
            }
            return;
        }

        let audio_tracks = audio_track_list(this);
        let audio_track = audio_tracks
            .audio_tracks()
            .iter()
            .find(|audio_track| is_the_track(audio_track.base()))
            .copied();
        let Some(audio_track) = audio_track else {
            // NB: The track may have left before it was added, while the element was waiting for it.
            dom_bindings::update_media_stream_ready_state(this.on_main_thread(), this.cell());
            return;
        };
        remove_audio_track(vm, this, audio_track);
        dispatch_track_event(
            vm,
            audio_tracks.event_target(),
            "removetrack",
            VideoTrackOrAudioTrackOrTextTrack::AudioTrack(audio_track),
        );
    });
}

fn flag(this: &DomNode, flag: MediaFlag) -> bool {
    dom_bindings::media_flag(this.on_main_thread(), this.cell(), flag)
}

fn set_flag(this: &DomNode, flag: MediaFlag, value: bool) {
    dom_bindings::set_media_flag(this.on_main_thread(), this.cell(), flag, value);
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
    _: &DomNode,
    _: &BrandedCallContext<'_>,
    r#type: Utf16String,
) -> WebIdlResult<CanPlayTypeResult> {
    Ok(match dom_bindings::media_can_play_type(r#type.as_units()) {
        MediaSupport::NotSupported => CanPlayTypeResult::Empty,
        MediaSupport::Maybe => CanPlayTypeResult::Maybe,
        MediaSupport::Probably => CanPlayTypeResult::Probably,
    })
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
    let timeline_offset = number(this, MediaNumber::TimelineOffset);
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
    if !dom_bindings::media_step(on_main_thread, this, MediaStep::IsAllowedToPlay) {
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
    Ok(audio_track_list(this))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-videotracks
pub(crate) fn video_tracks(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<VideoTrackList>> {
    Ok(video_track_list(this))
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
